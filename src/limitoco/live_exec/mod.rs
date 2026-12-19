//! Binance USD-M Futures live execution orchestrator for Limit-OCO V3.3 (A + B + C + D).

mod exits;
mod fills;
mod reconcile;
mod submit;

use exits::{cancel_live_b_pending_on_evac, execute_live_closed_bar_exits};
use reconcile::reconcile_live;
use submit::submit_live_signals;

pub(crate) use fills::{
    closing_fills_vwap, is_algo_sl_triggered, live_target_leverage, select_closing_fills_for_qty,
};
#[cfg(test)]
pub(in crate::limitoco) use fills::{
    aggregate_closing_fills, apply_repaired_manual_trade, classify_d_live_exit_reason,
    classify_live_exit_reason, fill_commission_usd, mark_live_d_tp2_filled, mark_live_tp1_filled,
    should_skip_stale_position_reconcile, split_ladder_qtys, LIVE_TAKER_FEE,
};
#[cfg(test)]
pub(in crate::limitoco) use reconcile::{excess_live_pending_to_cancel, plan_live_pending_slot};

use crate::limitoco::binance::{
    make_client_oid, round_price, round_qty_floor, BinanceClient, BinanceCredentials,
    LivePreflightReport, RoundMode, SymbolFilter, CLIENT_OID_PREFIX,
};
use crate::limitoco::feed::{
    build_binance_http, fapi_base, fetch_symbol_oi_snapshot, fetch_symbol_taker_ls_snapshot,
};
use crate::limitoco::signals::{apply_a_sniper_4f, apply_oi_filter_and_scale, closed_qv24_usd};
use crate::limitoco::{Bar1h, LimitOcoState, SignalOrder, HOUR_MS};
use anyhow::Result;
use std::collections::{HashMap, HashSet};

fn build_live_client(http: &reqwest::Client, base: &str) -> Result<BinanceClient> {
    let creds = BinanceCredentials::from_env()
        .ok_or_else(|| anyhow::anyhow!("未配置币安 API 密钥（请设置环境变量 BINANCE_API_KEY 与 BINANCE_API_SECRET）"))?;
    Ok(BinanceClient::new(http.clone(), base.to_string(), creds))
}

pub async fn preflight_live(proxy_url: &str) -> LivePreflightReport {
    let Some(creds) = BinanceCredentials::from_env() else {
        return LivePreflightReport {
            ok: false,
            api_configured: false,
            message: "未检测到环境变量 BINANCE_API_KEY / BINANCE_API_SECRET（或 BINANCE_KEY_FILE）".into(),
            ..Default::default()
        };
    };
    let http = match build_binance_http(proxy_url) {
        Ok(c) => c,
        Err(e) => {
            return LivePreflightReport {
                ok: false,
                api_configured: true,
                masked_key: creds.masked_key(),
                message: format!("HTTP 客户端初始化失败: {e}"),
                ..Default::default()
            };
        }
    };
    let cli = BinanceClient::new(http, fapi_base(), creds);
    cli.preflight_check().await
}


/// Query `/futures/data/openInterestHist` (for A-Short / B / D) and
/// `/futures/data/takerlongshortRatio` (for A-Short) only for live candidates that already passed
/// K-line + funding rules, applying V3.3 A-Short `SNIPER_4F`, V3.2 B 6h-OI scaling, and D OI/24hVol
/// filtering (strictly fail-open on network errors).
async fn apply_live_oi_rules(
    state: &mut LimitOcoState,
    http: &reqwest::Client,
    base: &str,
    bar_ts: i64,
    bars_by_sym: &HashMap<String, Vec<Bar1h>>,
    signals: Vec<SignalOrder>,
    ts_ms: i64,
) -> Vec<SignalOrder> {
    let mut out = Vec::with_capacity(signals.len());
    let bar_close_ms = bar_ts + HOUR_MS;
    for mut sig in signals {
        let needs_a_short = sig.sleeve == "A" && sig.side == -1 && state.config.a_sniper_enabled;
        let needs_b = sig.sleeve == "B" && state.config.b_oi_surge_chg6_pct > 0.0;
        let needs_d = sig.sleeve == "D" && state.config.d_min_oi_to_vol24 > 0.0;
        if !needs_a_short && !needs_b && !needs_d {
            out.push(sig);
            continue;
        }
        let qv24 = bars_by_sym
            .get(&sig.symbol)
            .map(|b| closed_qv24_usd(b, bar_ts))
            .unwrap_or(0.0);
        let snap = fetch_symbol_oi_snapshot(http, base, &sig.symbol, bar_close_ms, qv24).await;
        if needs_a_short {
            let (taker_snap, taker_lat_ms) =
                fetch_symbol_taker_ls_snapshot(http, base, &sig.symbol, bar_close_ms).await;
            if snap.is_none() || taker_snap.is_none() {
                state.log_event(
                    ts_ms,
                    "WARN",
                    &sig.symbol,
                    &sig.sleeve,
                    format!(
                        "[A] {} SNIPER_4F 外部因子部分缺失 (OI={}, TkrLS={}, 耗时{}ms)，缺失项按 1.0x fail-open 执行",
                        sig.symbol,
                        if snap.is_some() { "OK" } else { "MISS" },
                        if taker_snap.is_some() { "OK" } else { "MISS" },
                        taker_lat_ms
                    ),
                );
            }
            if let Some(msg) = apply_a_sniper_4f(
                &state.config,
                &mut sig,
                snap.as_ref(),
                taker_snap.as_ref(),
                bar_close_ms,
            ) {
                state.log_event(ts_ms, "INFO", &sig.symbol, &sig.sleeve, msg);
            }
            out.push(sig);
            continue;
        }
        if snap.is_none() {
            state.log_event(
                ts_ms,
                "WARN",
                &sig.symbol,
                &sig.sleeve,
                format!("[{}] {} 无法取得币安 OI 历史，按安全默认放行/1.0x 执行", sig.sleeve, sig.symbol),
            );
            out.push(sig);
            continue;
        }
        match apply_oi_filter_and_scale(&state.config, &mut sig, snap.as_ref()) {
            Ok(Some(msg)) => {
                state.log_event(ts_ms, "INFO", &sig.symbol, &sig.sleeve, msg);
                out.push(sig);
            }
            Ok(None) => out.push(sig),
            Err(_) => {
                state.funnel.d_oi_blocked += 1;
                state.log_event(
                    ts_ms,
                    "INFO",
                    &sig.symbol,
                    &sig.sleeve,
                    format!(
                        "[D] 过滤 {} 实盘开仓：存量 OI/24h成交额 ({:.3}) < {:.2}（低存量伪突破）",
                        sig.symbol,
                        snap.as_ref().and_then(|s| s.oi_to_vol24).unwrap_or(0.0),
                        state.config.d_min_oi_to_vol24
                    ),
                );
            }
        }
    }
    out
}

pub(in crate::limitoco) async fn step_live_hourly(
    state: &mut LimitOcoState,
    http: &reqwest::Client,
    base: &str,
    latest_closed_bar_ts: i64,
    bars_by_sym: &HashMap<String, Vec<Bar1h>>,
    funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
    asset_class_by_sym: &HashMap<String, String>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    peer_blocked: &HashSet<String>,
    now: i64,
) -> Result<()> {
    let binance = build_live_client(http, base)?;
    let acct = reconcile_live(state, &binance, asset_class_by_sym, filters, mark_prices, now, true).await?;

    const LIVE_SIGNAL_WINDOW_MS: i64 = 10 * 60_000;
    let is_new_bar = latest_closed_bar_ts > state.last_bar_ms;
    let age_since_close = now - (latest_closed_bar_ts + HOUR_MS);
    let was_cold = state.last_bar_ms == 0;
    if is_new_bar {
        let allow_b_evac = !was_cold && age_since_close <= LIVE_SIGNAL_WINDOW_MS;
        let closed_exits =
            state.evaluate_live_closed_bar_exits(latest_closed_bar_ts, bars_by_sym, allow_b_evac);
        if !closed_exits.is_empty() {
            execute_live_closed_bar_exits(state, &binance, closed_exits, filters, mark_prices, now).await;
        }
        if allow_b_evac {
            let btc_ret3h = LimitOcoState::closed_bar_btc_ret3h(latest_closed_bar_ts, bars_by_sym);
            if state.config.b_evac_triggered(btc_ret3h) {
                cancel_live_b_pending_on_evac(state, &binance, btc_ret3h, now).await;
            }
        }
    }
    let allow_new = state.config.running && is_new_bar && age_since_close <= LIVE_SIGNAL_WINDOW_MS;

    let signals = state.scan_closed_bar_signals(
        latest_closed_bar_ts,
        bars_by_sym,
        funding_by_sym,
        asset_class_by_sym,
        allow_new,
    );
    let signals = if !signals.is_empty() {
        apply_live_oi_rules(state, http, base, latest_closed_bar_ts, bars_by_sym, signals, now).await
    } else {
        signals
    };
    state.last_bar_ms = latest_closed_bar_ts;

    if was_cold && !allow_new {
        let mins = (age_since_close / 60_000).max(1);
        state.log_event(
            now,
            "INIT",
            "",
            "",
            format!(
                "实盘行情与 Top-{} 已同步（距上根整点收盘 {} 分钟，等待下根整点挂新单）",
                state.universe.liquid_count, mins
            ),
        );
    } else if !signals.is_empty() {
        submit_live_signals(state, &binance, &acct, signals, peer_blocked, filters, mark_prices, now).await;
    }

    Ok(())
}

pub(in crate::limitoco) async fn step_live_intrabar(
    state: &mut LimitOcoState,
    http: &reqwest::Client,
    base: &str,
    asset_class_by_sym: &HashMap<String, String>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    now: i64,
) -> Result<()> {
    let binance = build_live_client(http, base)?;
    let _ = reconcile_live(state, &binance, asset_class_by_sym, filters, mark_prices, now, false).await?;
    Ok(())
}

/// Emergency flatten: pause engine, cancel all resting orders, and close all open positions.
pub async fn flatten_all(state: &mut LimitOcoState, state_path: &std::path::Path) -> Result<String> {
    let now = super::now_ms();
    state.config.running = false;
    state.running = false;
    state.status_text = "已平仓并暂停".into();

    if state.config.mode != "live" {
        let n_pend = state.pending.len();
        state.pending.clear();
        let syms: Vec<String> = state.positions.keys().cloned().collect();
        let n_pos = syms.len();
        for sym in syms {
            if let Some(pos) = state.positions.remove(&sym) {
                let px = pos.mark_px;
                let rem_pnl = pos.qty * if pos.side == 1 { px - pos.entry_px } else { pos.entry_px - px };
                let rem_fee = pos.qty * px * state.config.time_exit_cost;
                let (c_px, c_fee, c_pnl) = LimitOcoState::combine_exit_with_partial(&pos, px, rem_fee, rem_pnl);
                state.record_closed_trade(now, &pos, c_px, c_fee, c_pnl, "FLATTEN");
            }
        }
        state.recompute_stats(&HashMap::new(), now, true);
        let _ = state.save(state_path);
        return Ok(format!("影子模式已撤销 {n_pend} 笔挂单并平掉 {n_pos} 个持仓"));
    }

    let http = build_binance_http(&state.config.proxy_url)?;
    let base = fapi_base();
    let binance = build_live_client(&http, &base)?;
    let _ = binance.sync_time().await?;
    let cache = super::feed::MarketDataCache::load(&state_path.with_file_name("limitoco_kline_cache.json"));

    let mut canceled = 0usize;
    let mut closed = 0usize;

    // 1. Cancel all `stars_` / legacy `starsq_` standard & algo open orders on Binance
    if let Ok(orders) = binance.fetch_open_orders(None).await {
        for o in orders {
            if o.client_order_id.starts_with(CLIENT_OID_PREFIX)
                || o.client_order_id.starts_with("starsq_")
                || state.pending.contains_key(&o.symbol)
                || state.positions.contains_key(&o.symbol)
            {
                if binance.cancel_order(&o.symbol, o.order_id).await.unwrap_or(false) {
                    canceled += 1;
                }
            }
        }
    }
    if let Ok(algos) = binance.fetch_open_algo_orders(None).await {
        for o in algos {
            if o.client_order_id.starts_with(CLIENT_OID_PREFIX)
                || o.client_order_id.starts_with("starsq_")
                || state.positions.contains_key(&o.symbol)
            {
                if binance.cancel_algo_order(o.order_id).await.unwrap_or(false) {
                    canceled += 1;
                }
            }
        }
    }
    state.pending.clear();

    // 2. Market close all tracked live positions (NEVER drop tracking if market close fails!)
    let acct = binance.fetch_account().await?;
    let syms: Vec<String> = state.positions.keys().cloned().collect();
    let mut failed_syms: Vec<String> = Vec::new();
    for sym in syms {
        let Some(mut pos) = state.positions.remove(&sym) else { continue };
        let live_amt = acct.positions.get(&sym).map(|p| p.position_amt).unwrap_or(0.0);
        if live_amt.abs() > 1e-12 {
            let flt = cache.filters.get(&sym).cloned().unwrap_or_default();
            let (_, qty_str) = round_qty_floor(live_amt.abs(), &flt);
            let oid = make_client_oid("fl", &pos.sleeve, &sym, now);
            let side: i8 = if live_amt > 0.0 { 1 } else { -1 };
            match binance.place_market_close(&sym, side, &qty_str, &oid).await {
                Ok(o) => {
                    let ex_px = if o.avg_price > 0.0 { o.avg_price } else { pos.mark_px };
                    let rem_pnl = live_amt.abs() * if side == 1 { ex_px - pos.entry_px } else { pos.entry_px - ex_px };
                    let rem_fee = live_amt.abs() * ex_px * fills::LIVE_TAKER_FEE;
                    pos.qty = live_amt.abs();
                    let (c_px, c_fee, c_pnl) = LimitOcoState::combine_exit_with_partial(&pos, ex_px, rem_fee, rem_pnl);
                    state.record_closed_trade(now, &pos, c_px, c_fee, c_pnl, "FLATTEN");
                    closed += 1;
                }
                Err(e) => {
                    state.log_event(
                        now,
                        "ERROR",
                        &sym,
                        &pos.sleeve,
                        format!("[{}] {} 紧急全平市价平仓失败({e})，保留持仓跟踪并尝试恢复硬止损", pos.sleeve, sym),
                    );
                    let (_, sl_str) = round_price(pos.sl_px, &flt, RoundMode::Nearest);
                    let sl_oid = make_client_oid("sl", &pos.sleeve, &sym, now + 5);
                    pos.sl_order_id = binance
                        .place_stop_market_close(&sym, side, &sl_str, &sl_oid)
                        .await
                        .ok()
                        .map(|x| x.order_id);
                    pos.tp_order_id = None;
                    pos.tp2_order_id = None;
                    state.positions.insert(sym.clone(), pos);
                    failed_syms.push(sym);
                }
            }
        }
    }

    let summary = if failed_syms.is_empty() {
        format!("实盘已撤销 {canceled} 笔挂单并平掉 {closed} 个仓位，引擎已暂停")
    } else {
        format!(
            "实盘已撤销 {canceled} 笔挂单并平掉 {closed} 个仓位，但 {} 平仓失败（已保留跟踪并尝试补挂止损），引擎已暂停",
            failed_syms.join(",")
        )
    };
    state.log_event(now, "FLATTEN", "", "", summary.clone());
    let _ = state.save(state_path);
    Ok(summary)
}
