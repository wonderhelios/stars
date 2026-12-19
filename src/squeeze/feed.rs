//! Async Binance USD-M public market data feed & hourly step loop for Squeeze shadow strategy.

use super::{live_exec, SqueezeState};
use crate::limitoco::feed::{
    build_binance_http, fapi_base, fetch_24h_qv, fetch_closed_1h_bars, fetch_exchange_universe,
    fetch_funding_history, fetch_premium_marks, MarketDataCache,
};
use crate::limitoco::{now_ms, Bar1h, COLD_FETCH_LIMIT, DAY_MS, HOUR_MS};
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

#[allow(dead_code)]
pub async fn step_once(state: &mut SqueezeState, state_path: &Path, force_scan: bool) {
    let empty = HashSet::new();
    step_once_with_peer_lock(state, state_path, force_scan, &empty).await;
}

pub async fn step_once_with_peer_lock(
    state: &mut SqueezeState,
    state_path: &Path,
    force_scan: bool,
    peer_blocked: &HashSet<String>,
) {
    let started = Instant::now();
    let now = now_ms();
    if !state.config.running && !force_scan {
        state.running = false;
        state.status_text = "已暂停".into();
        let _ = state.save(state_path);
        return;
    }

    let client = match build_binance_http(&state.config.proxy_url) {
        Ok(c) => c,
        Err(e) => {
            state.last_error = Some(format!("{e}"));
            state.status_text = "代理配置异常".into();
            state.log_event(now, "ERROR", "", format!("HTTP 客户端初始化失败: {e}"));
            let _ = state.save(state_path);
            return;
        }
    };
    let base = fapi_base();
    let cache_path = state_path.with_file_name("squeeze_kline_cache.json");

    let step_res: Result<()> = async {
        let mark_prices = fetch_premium_marks(&client, &base).await?;
        let cur_hour_open = now.div_euclid(HOUR_MS) * HOUR_MS;
        let latest_closed_bar_ts = cur_hour_open - HOUR_MS;
        // Stagger automatic hourly scan by 15s past the hour so Limit-OCO live finishes first (zero IP weight collision).
        let need_hourly_scan =
            force_scan || (latest_closed_bar_ts > state.last_bar_ms && now - cur_hour_open >= 15_000);

        if need_hourly_scan {
            let mut cache = MarketDataCache::load(&cache_path);
            if now - cache.exchange_updated_ms > 6 * HOUR_MS || cache.eligible.is_empty() {
                let (el, flts, _ob, tot, ex_st) = fetch_exchange_universe(&client, &base).await?;
                cache.eligible = el;
                cache.filters = flts;
                cache.total_perps = tot;
                cache.excluded_stocks = ex_st;
                cache.exchange_updated_ms = now;
            }
            state.universe.total_perps = cache.total_perps;
            state.universe.crypto_eligible = cache
                .eligible
                .iter()
                .filter(|(sym, cls)| cls.as_str() == "crypto" && sym.as_str() != "BTCUSDT" && sym.as_str() != "ETHUSDT")
                .count();

            let qv24 = fetch_24h_qv(&client, &base).await?;
            let mut ranked: Vec<(f64, String)> = cache
                .eligible
                .iter()
                .filter(|(sym, cls)| cls.as_str() == "crypto" && sym.as_str() != "BTCUSDT" && sym.as_str() != "ETHUSDT")
                .map(|(s, _)| (qv24.get(s).copied().unwrap_or(0.0), s.clone()))
                .collect();
            ranked.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
            });

            let n_fetch = ((state.config.top_n_liquid as f64 * 1.35).round() as usize).clamp(95, 220);
            let mut targets: HashSet<String> = ranked.into_iter().take(n_fetch).map(|x| x.1).collect();
            for s in state.positions.keys() {
                targets.insert(s.clone());
            }

            let sem = Arc::new(Semaphore::new(4));
            let mut join_set = JoinSet::new();
            for sym in targets {
                let c = client.clone();
                let b_url = base.clone();
                let permit_sem = sem.clone();
                let cached_bars_len = cache.bars.get(&sym).map(|v| v.len()).unwrap_or(0);
                let cached_last_bar = cache
                    .bars
                    .get(&sym)
                    .and_then(|v| v.last())
                    .map(|b| b.open_time_ms)
                    .unwrap_or(0);
                let cached_last_fund = cache
                    .funding
                    .get(&sym)
                    .and_then(|v| v.last())
                    .map(|x| x.0)
                    .unwrap_or(0);
                let k_lim = if cached_bars_len >= 600 && cached_last_bar >= latest_closed_bar_ts - 6 * HOUR_MS {
                    8usize
                } else {
                    COLD_FETCH_LIMIT
                };
                let (f_start, f_lim) = if cached_last_fund >= cur_hour_open - 9 * HOUR_MS {
                    (cached_last_fund + 1, 12usize)
                } else {
                    (cur_hour_open - 7 * DAY_MS, 200usize)
                };

                join_set.spawn(async move {
                    let _permit = permit_sem.acquire_owned().await.ok()?;
                    let nb = fetch_closed_1h_bars(&c, &b_url, &sym, cur_hour_open, k_lim)
                        .await
                        .ok()?;
                    let nf = fetch_funding_history(&c, &b_url, &sym, f_start, cur_hour_open + 5_000, f_lim)
                        .await
                        .unwrap_or_default();
                    if k_lim > 24 {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    Some((sym, nb, nf))
                });
            }

            let mut bars_by_sym: HashMap<String, Vec<Bar1h>> = HashMap::new();
            let mut funding_by_sym: HashMap<String, Vec<(i64, f64)>> = HashMap::new();
            while let Some(res) = join_set.join_next().await {
                if let Ok(Some((sym, nb, nf))) = res {
                    let mb = cache.merge_bars(&sym, nb);
                    let mf = cache.merge_funding(&sym, nf);
                    if !mb.is_empty() {
                        bars_by_sym.insert(sym.clone(), mb);
                        funding_by_sym.insert(sym, mf);
                    }
                }
            }
            cache.save(&cache_path);

            let bars_to_run: Vec<i64> = if state.last_bar_ms == 0 {
                vec![latest_closed_bar_ts]
            } else {
                let start_bar = (state.last_bar_ms + HOUR_MS).max(latest_closed_bar_ts - 11 * HOUR_MS);
                let mut v = Vec::new();
                let mut t = start_bar;
                while t <= latest_closed_bar_ts {
                    v.push(t);
                    t += HOUR_MS;
                }
                v
            };

            if state.config.mode == "live" {
                live_exec::step_live_hourly(
                    state,
                    &client,
                    &base,
                    latest_closed_bar_ts,
                    &bars_by_sym,
                    &funding_by_sym,
                    &cache.eligible,
                    &cache.filters,
                    &mark_prices,
                    peer_blocked,
                    now,
                )
                .await?;
            } else if bars_to_run.is_empty() {
                // Re-evaluate latest bar preview without entering new trades
                state.process_closed_bar_with_opts(
                    latest_closed_bar_ts,
                    &bars_by_sym,
                    &funding_by_sym,
                    &cache.eligible,
                    Some(&mark_prices),
                    false,
                );
                state.process_intrabar_marks(&mark_prices, now);
            } else {
                const LIVE_SIGNAL_WINDOW_MS: i64 = 10 * 60_000;
                let was_cold = state.last_bar_ms == 0;
                for &bts in &bars_to_run {
                    let age_since_close = now - (bts + HOUR_MS);
                    let is_latest = bts == latest_closed_bar_ts;
                    let allow_new = is_latest && age_since_close <= LIVE_SIGNAL_WINDOW_MS;
                    state.process_closed_bar_with_opts(
                        bts,
                        &bars_by_sym,
                        &funding_by_sym,
                        &cache.eligible,
                        Some(&mark_prices),
                        allow_new,
                    );
                    if was_cold && is_latest && !allow_new {
                        let mins = (age_since_close / 60_000).max(1);
                        state.log_event(
                            now,
                            "INIT",
                            "",
                            format!(
                                "冷启动纯加密 Top-{} 池已同步（负费率 8h 候选 {} 个 · 距上根整点收盘已 {} 分钟，等待下根整点开新仓）",
                                state.universe.liquid_count, state.universe.neg_funding_8h_count, mins
                            ),
                        );
                    }
                }
                state.process_intrabar_marks(&mark_prices, now);
            }
        } else if state.config.mode == "live" {
            let cache = MarketDataCache::load(&cache_path);
            live_exec::step_live_intrabar(state, &client, &base, &cache.filters, &mark_prices, now).await?;
        } else {
            state.process_intrabar_marks(&mark_prices, now);
        }

        state.last_error = None;
        state.running = state.config.running;
        state.mode = state.config.mode.clone();
        state.refresh_credential_status();
        state.status_text = if state.config.running {
            if state.config.mode == "live" { "实盘运行中".into() } else { "影子运行中".into() }
        } else {
            "已暂停（手动扫描完成）".into()
        };
        Ok(())
    }
    .await;

    if let Err(e) = step_res {
        state.last_error = Some(format!("{e}"));
        state.status_text = if state.config.mode == "live" {
            "实盘执行异常".into()
        } else {
            "行情连接异常".into()
        };
        state.log_event(now, "ERROR", "", format!("扫描/执行异常：{e}"));
    }

    state.scan_duration_ms = started.elapsed().as_millis() as u64;
    let _ = state.save(state_path);
}
