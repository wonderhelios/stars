//! Incremental 1h kline/funding cache and async Binance USD-M market data fetcher.

use super::{
    binance::{parse_symbol_filter, SymbolFilter},
    classify_binance_contract, compute_indicators, live_exec, now_ms,
    signals::{build_btc_regime, closed_qv24_usd, parse_oi_hist_snapshot, parse_taker_ls_snapshot},
    Bar1h, LimitOcoState, OiMetricsSnapshot, TakerLsSnapshot, COLD_FETCH_LIMIT, COMMODITY_SYMBOLS,
    DAY_MS, FAPI_BASE_DEFAULT, HOUR_MS, MAX_BARS_CACHE,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

// ---------------------------------------------------------------------------
// 增量 K 线缓存 + 币安 USD-M 异步行情拉取（纯 Rust reqwest + tokio）
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub(crate) struct MarketDataCache {
    pub exchange_updated_ms: i64,
    pub eligible: HashMap<String, String>,
    #[serde(default)]
    pub filters: HashMap<String, SymbolFilter>,
    #[serde(default)]
    pub onboard_ms: HashMap<String, i64>,
    #[serde(default)]
    pub spot_syms: HashSet<String>,
    pub total_perps: usize,
    pub excluded_stocks: usize,
    pub bars: HashMap<String, Vec<Bar1h>>,
    pub funding: HashMap<String, Vec<(i64, f64)>>,
}

impl MarketDataCache {
    pub(crate) fn load(path: &Path) -> Self {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(c) = serde_json::from_slice::<Self>(&bytes) {
                return c;
            }
        }
        Self::default()
    }

    pub(crate) fn save(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        if let Ok(bytes) = serde_json::to_vec(self) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    pub(crate) fn merge_bars(&mut self, sym: &str, new_bars: Vec<Bar1h>) -> Vec<Bar1h> {
        let mut by_ts: BTreeMap<i64, Bar1h> = BTreeMap::new();
        if let Some(old) = self.bars.get(sym) {
            for b in old {
                by_ts.insert(b.open_time_ms, b.clone());
            }
        }
        for b in new_bars {
            by_ts.insert(b.open_time_ms, b);
        }
        let all: Vec<Bar1h> = by_ts.into_values().collect();
        let trimmed = if all.len() > MAX_BARS_CACHE {
            all[all.len() - MAX_BARS_CACHE..].to_vec()
        } else {
            all
        };
        self.bars.insert(sym.to_string(), trimmed.clone());
        trimmed
    }

    pub(crate) fn merge_funding(&mut self, sym: &str, events: Vec<(i64, f64)>) -> Vec<(i64, f64)> {
        let mut by_ts: BTreeMap<i64, f64> = BTreeMap::new();
        if let Some(old) = self.funding.get(sym) {
            for &(t, r) in old {
                by_ts.insert(t, r);
            }
        }
        for (t, r) in events {
            by_ts.insert(t, r);
        }
        let all: Vec<(i64, f64)> = by_ts.into_iter().collect();
        let trimmed = if all.len() > 240 {
            all[all.len() - 240..].to_vec()
        } else {
            all
        };
        self.funding.insert(sym.to_string(), trimmed.clone());
        trimmed
    }
}

pub(crate) fn build_binance_http(proxy_url: &str) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .pool_max_idle_per_host(16)
        .user_agent("stars-limitoco-rust/1.0");
    let proxy = if !proxy_url.trim().is_empty() {
        proxy_url.trim().to_string()
    } else {
        std::env::var("BINANCE_PROXY")
            .or_else(|_| std::env::var("HTTPS_PROXY"))
            .or_else(|_| std::env::var("https_proxy"))
            .unwrap_or_default()
    };
    if !proxy.is_empty() {
        builder = builder.proxy(reqwest::Proxy::all(&proxy).context("无效的代理地址")?);
    }
    builder.build().context("创建币安 HTTP 客户端失败")
}

pub(crate) fn fapi_base() -> String {
    std::env::var("BINANCE_FAPI_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| FAPI_BASE_DEFAULT.into())
        .trim_end_matches('/')
        .to_string()
}

async fn get_json_retry(client: &reqwest::Client, url: &str) -> Result<Value> {
    let mut last_err = None;
    for attempt in 0..3 {
        match client.get(url).send().await {
            Ok(resp) => {
                if resp.status().is_success() {
                    return resp.json::<Value>().await.context("解析 JSON 失败");
                }
                last_err = Some(anyhow::anyhow!("HTTP {} {}", resp.status(), url));
            }
            Err(e) => {
                last_err = Some(anyhow::anyhow!("{e}"));
            }
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_millis(450 * (attempt + 1))).await;
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("请求失败: {url}")))
}

fn parse_premium_marks(v: &Value) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    if let Some(arr) = v.as_array() {
        for item in arr {
            let sym = item.get("symbol").and_then(|x| x.as_str()).unwrap_or("").to_uppercase();
            let mp = item
                .get("markPrice")
                .and_then(|x| x.as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            if !sym.is_empty() && mp > 0.0 {
                out.insert(sym, mp);
            }
        }
    }
    out
}

pub async fn fetch_live_marks_fast(proxy_url: &str) -> Result<HashMap<String, f64>> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .user_agent("stars-limitoco-rust/1.0");
    let proxy = if !proxy_url.trim().is_empty() {
        proxy_url.trim().to_string()
    } else {
        std::env::var("BINANCE_PROXY")
            .or_else(|_| std::env::var("HTTPS_PROXY"))
            .or_else(|_| std::env::var("https_proxy"))
            .unwrap_or_default()
    };
    if !proxy.is_empty() {
        builder = builder.proxy(reqwest::Proxy::all(&proxy)?);
    }
    let client = builder.build()?;
    let base = fapi_base();
    let resp = client.get(format!("{base}/fapi/v1/premiumIndex")).send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {}", resp.status());
    }
    let v: Value = resp.json().await?;
    Ok(parse_premium_marks(&v))
}

pub(crate) async fn fetch_premium_marks(client: &reqwest::Client, base: &str) -> Result<HashMap<String, f64>> {
    let v = get_json_retry(client, &format!("{base}/fapi/v1/premiumIndex")).await?;
    Ok(parse_premium_marks(&v))
}

pub(crate) fn spot_api_bases() -> Vec<String> {
    if let Ok(custom) = std::env::var("BINANCE_SPOT_BASE") {
        let trimmed = custom.trim().trim_end_matches('/').to_string();
        if !trimmed.is_empty() {
            return vec![trimmed];
        }
    }
    vec![
        "https://api.binance.com".into(),
        "https://data-api.binance.vision".into(),
    ]
}

/// Parse Spot `/api/v3/ticker/bookTicker` JSON (~425 KB) and resolve every Perp symbol in `eligible`
/// that currently has an active (`bid > 0 && ask > 0`), price-parity-verified (`0.50 <= scaled_spot / perp_mark <= 2.0`)
/// Binance `*USDT` Spot market (covering both direct `FOOUSDT` and scaled `1000FOOUSDT`/`1000000FOOUSDT`/`1MFOOUSDT`).
pub(crate) fn resolve_active_spot_perp_symbols(
    book_ticker_json: &Value,
    eligible: &HashMap<String, String>,
    mark_prices: &HashMap<String, f64>,
) -> HashSet<String> {
    let mut spot_mids: HashMap<String, f64> = HashMap::new();
    if let Some(arr) = book_ticker_json.as_array() {
        for item in arr {
            let sym = item.get("symbol").and_then(|x| x.as_str()).unwrap_or("").to_uppercase();
            if !sym.ends_with("USDT") {
                continue;
            }
            let bid = item
                .get("bidPrice")
                .and_then(|x| x.as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let ask = item
                .get("askPrice")
                .and_then(|x| x.as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            if bid > 0.0 && ask > 0.0 {
                spot_mids.insert(sym, 0.5 * (bid + ask));
            }
        }
    }

    let mut matched_perps = HashSet::new();
    for sym in eligible.keys() {
        let p_mark = mark_prices.get(sym).copied().unwrap_or(0.0);
        // 1) Direct symbol match (e.g. `MOVEUSDT` or `1000CATUSDT` listed directly on Spot)
        if let Some(&s_mid) = spot_mids.get(sym) {
            if p_mark <= 0.0 || ((s_mid / p_mark) >= 0.50 && (s_mid / p_mark) <= 2.0) {
                matched_perps.insert(sym.clone());
                continue;
            }
        }
        // 2) Denomination-scaled match (`1000000FOOUSDT` -> `FOOUSDT` * 1e6, `1MFOOUSDT` -> * 1e6, `1000FOOUSDT` -> * 1e3)
        let scaled_cand = if let Some(rest) = sym.strip_prefix("1000000") {
            Some((rest, 1_000_000.0))
        } else if let Some(rest) = sym.strip_prefix("1M") {
            Some((rest, 1_000_000.0))
        } else {
            sym.strip_prefix("1000").map(|rest| (rest, 1_000.0))
        };
        if let Some((base_usdt, mult)) = scaled_cand {
            if let Some(&s_mid) = spot_mids.get(base_usdt) {
                if p_mark > 0.0 {
                    let ratio = (s_mid * mult) / p_mark;
                    if (0.50..=2.0).contains(&ratio) {
                        matched_perps.insert(sym.clone());
                    }
                }
            }
        }
    }
    matched_perps
}

pub(crate) async fn fetch_spot_usdt_symbols(
    client: &reqwest::Client,
    eligible: &HashMap<String, String>,
    mark_prices: &HashMap<String, f64>,
) -> Result<HashSet<String>> {
    let mut last_err = None;
    for base in spot_api_bases() {
        let url = format!("{base}/api/v3/ticker/bookTicker");
        match get_json_retry(client, &url).await {
            Ok(v) => {
                let resolved = resolve_active_spot_perp_symbols(&v, eligible, mark_prices);
                if !resolved.is_empty() {
                    return Ok(resolved);
                }
                last_err = Some(anyhow::anyhow!("Spot bookTicker 返回有效 USDT 现货为空 ({base})"));
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("Spot bookTicker 拉取失败")))
}

pub(crate) async fn fetch_exchange_universe(
    client: &reqwest::Client,
    base: &str,
) -> Result<(HashMap<String, String>, HashMap<String, SymbolFilter>, HashMap<String, i64>, usize, usize)> {
    let v = get_json_retry(client, &format!("{base}/fapi/v1/exchangeInfo")).await?;
    let mut eligible = HashMap::new();
    let mut filters = HashMap::new();
    let mut onboard_ms = HashMap::new();
    let mut total_perps = 0usize;
    let mut excluded_stocks = 0usize;
    if let Some(arr) = v.get("symbols").and_then(|x| x.as_array()) {
        for s in arr {
            if s.get("contractType").and_then(|x| x.as_str()) == Some("PERPETUAL")
                && s.get("quoteAsset").and_then(|x| x.as_str()) == Some("USDT")
                && s.get("status").and_then(|x| x.as_str()) == Some("TRADING")
            {
                total_perps += 1;
            }
            let cls = classify_binance_contract(s);
            if cls == "crypto" || cls == "commodity" {
                if let Some(sym) = s.get("symbol").and_then(|x| x.as_str()) {
                    let up = sym.to_uppercase();
                    let ob = s.get("onboardDate").and_then(|x| x.as_i64()).unwrap_or(0);
                    eligible.insert(up.clone(), cls.into());
                    filters.insert(up.clone(), parse_symbol_filter(s));
                    if ob > 0 {
                        onboard_ms.insert(up, ob);
                    }
                }
            } else if cls == "stock" {
                excluded_stocks += 1;
            }
        }
    }
    Ok((eligible, filters, onboard_ms, total_perps, excluded_stocks))
}

pub(crate) async fn fetch_24h_qv(client: &reqwest::Client, base: &str) -> Result<HashMap<String, f64>> {
    let v = get_json_retry(client, &format!("{base}/fapi/v1/ticker/24hr")).await?;
    let mut out = HashMap::new();
    if let Some(arr) = v.as_array() {
        for item in arr {
            let sym = item.get("symbol").and_then(|x| x.as_str()).unwrap_or("").to_uppercase();
            let qv = item
                .get("quoteVolume")
                .and_then(|x| x.as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            if !sym.is_empty() {
                out.insert(sym, qv);
            }
        }
    }
    Ok(out)
}

pub(crate) async fn fetch_closed_1h_bars(
    client: &reqwest::Client,
    base: &str,
    sym: &str,
    cur_hour_open: i64,
    limit: usize,
) -> Result<Vec<Bar1h>> {
    let url = format!("{base}/fapi/v1/klines?symbol={sym}&interval=1h&limit={limit}");
    let v = get_json_retry(client, &url).await?;
    let mut bars = Vec::new();
    if let Some(arr) = v.as_array() {
        for row in arr {
            let Some(r) = row.as_array() else { continue };
            if r.len() < 8 {
                continue;
            }
            let ot = r[0].as_i64().unwrap_or(0);
            if ot <= 0 || ot >= cur_hour_open {
                continue;
            }
            let p = |i: usize| -> f64 {
                r[i].as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| r[i].as_f64())
                    .unwrap_or(0.0)
            };
            bars.push(Bar1h {
                open_time_ms: ot,
                open: p(1),
                high: p(2),
                low: p(3),
                close: p(4),
                volume: p(5),
                quote_volume: p(7),
            });
        }
    }
    bars.sort_by_key(|b| b.open_time_ms);
    Ok(bars)
}

pub(crate) async fn fetch_funding_history(
    client: &reqwest::Client,
    base: &str,
    sym: &str,
    start_ms: i64,
    end_ms: i64,
    limit: usize,
) -> Result<Vec<(i64, f64)>> {
    let url = format!(
        "{base}/fapi/v1/fundingRate?symbol={sym}&startTime={start_ms}&endTime={end_ms}&limit={limit}"
    );
    let v = get_json_retry(client, &url).await?;
    let mut out = Vec::new();
    if let Some(arr) = v.as_array() {
        for item in arr {
            let ts = item.get("fundingTime").and_then(|x| x.as_i64()).unwrap_or(0);
            let rate = item
                .get("fundingRate")
                .and_then(|x| x.as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            if ts > 0 {
                out.push((ts, rate));
            }
        }
    }
    out.sort_by_key(|x| x.0);
    Ok(out)
}

/// Query `/futures/data/openInterestHist?period=5m&limit=84` once for a candidate symbol
/// and build a strictly causal `OiMetricsSnapshot` (`<= bar_close_ms - 5m`, matching backtest `t + 55min`).
/// Returns `None` cleanly on network/parsing errors so callers can fail open safely.
pub(crate) async fn fetch_symbol_oi_snapshot(
    client: &reqwest::Client,
    base: &str,
    sym: &str,
    bar_close_ms: i64,
    qv24_usd: f64,
) -> Option<OiMetricsSnapshot> {
    let url = format!("{base}/futures/data/openInterestHist?symbol={sym}&period=5m&limit=84");
    let v = get_json_retry(client, &url).await.ok()?;
    let arr = v.as_array()?;
    let mut rows = Vec::with_capacity(arr.len());
    for item in arr {
        let ts = item.get("timestamp").and_then(|x| x.as_i64()).unwrap_or(0);
        let oi_coin = item
            .get("sumOpenInterest")
            .and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()))
            .unwrap_or(0.0);
        let oi_usd = item
            .get("sumOpenInterestValue")
            .and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()))
            .unwrap_or(0.0);
        if ts > 0 && oi_coin > 0.0 {
            rows.push((ts, oi_coin, oi_usd));
        }
    }
    parse_oi_hist_snapshot(&rows, bar_close_ms, qv24_usd)
}

/// Query `/futures/data/takerlongshortRatio?period=5m&limit=12` once for a Sleeve A Short candidate
/// and build a strictly causal `TakerLsSnapshot` (`<= bar_close_ms - 5m`).
/// Returns `(snapshot, elapsed_ms)` cleanly so callers can log latency and fail open safely.
pub(crate) async fn fetch_symbol_taker_ls_snapshot(
    client: &reqwest::Client,
    base: &str,
    sym: &str,
    bar_close_ms: i64,
) -> (Option<TakerLsSnapshot>, u64) {
    let started = Instant::now();
    let url = format!("{base}/futures/data/takerlongshortRatio?symbol={sym}&period=5m&limit=12");
    let v = match get_json_retry(client, &url).await {
        Ok(val) => val,
        Err(_) => return (None, started.elapsed().as_millis() as u64),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let Some(arr) = v.as_array() else {
        return (None, elapsed_ms);
    };
    let mut rows = Vec::with_capacity(arr.len());
    for item in arr {
        let ts = item.get("timestamp").and_then(|x| x.as_i64()).unwrap_or(0);
        let ratio = item
            .get("buySellRatio")
            .and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()))
            .unwrap_or(0.0);
        if ts > 0 && ratio.is_finite() && ratio > 0.0 {
            rows.push((ts, ratio));
        }
    }
    (parse_taker_ls_snapshot(&rows, bar_close_ms, elapsed_ms), elapsed_ms)
}

#[allow(dead_code)]
pub async fn step_once(
    state: &mut LimitOcoState,
    state_path: &Path,
    force_scan: bool,
) {
    let empty = HashSet::new();
    step_once_with_peer_lock(state, state_path, force_scan, &empty).await;
}

/// 推进一步主策略引擎（由后台 tokio 定时任务或前端手动点击「启动/立即扫描」调用），
/// `peer_blocked` 为同账户并行的轧空实盘已持有标的集合，避免单向持仓串仓。
pub async fn step_once_with_peer_lock(
    state: &mut LimitOcoState,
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
            state.log_event(now, "ERROR", "", "", format!("HTTP 客户端初始化失败: {e}"));
            let _ = state.save(state_path);
            return;
        }
    };
    let base = fapi_base();
    let cache_path = state_path.with_file_name("limitoco_kline_cache.json");

    let step_res: Result<()> = async {
        let mark_prices = fetch_premium_marks(&client, &base).await?;
        let cur_hour_open = now.div_euclid(HOUR_MS) * HOUR_MS;
        let latest_closed_bar_ts = cur_hour_open - HOUR_MS;
        let need_hourly_scan = force_scan || latest_closed_bar_ts > state.last_bar_ms;

        if need_hourly_scan {
            let mut cache = MarketDataCache::load(&cache_path);
            let need_ex_refresh = now - cache.exchange_updated_ms > 6 * HOUR_MS
                || cache.eligible.is_empty()
                || cache.filters.is_empty()
                || cache.onboard_ms.is_empty();
            if need_ex_refresh {
                let (el, flts, ob_map, tot, ex_st) = fetch_exchange_universe(&client, &base).await?;
                cache.eligible = el;
                cache.filters = flts;
                cache.onboard_ms = ob_map;
                cache.total_perps = tot;
                cache.excluded_stocks = ex_st;
                cache.exchange_updated_ms = now;
            }
            if state.config.enabled_e && (need_ex_refresh || cache.spot_syms.is_empty()) {
                match fetch_spot_usdt_symbols(&client, &cache.eligible, &mark_prices).await {
                    Ok(spots) if !spots.is_empty() => {
                        cache.spot_syms = spots;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        state.log_event(
                            now,
                            "WARN",
                            "",
                            "E",
                            format!("[E] 拉取币安现货列表失败({e})，回退本地现货缓存 ({} 个)", cache.spot_syms.len()),
                        );
                    }
                }
            }
            state.onboard_by_sym = cache.onboard_ms.clone();
            state.spot_syms = cache.spot_syms.clone();
            state.universe.total_perps = cache.total_perps;
            state.universe.excluded_stocks = cache.excluded_stocks;
            state.universe.eligible_count = cache.eligible.len();

            let qv24 = fetch_24h_qv(&client, &base).await?;
            let mut ranked: Vec<(f64, String)> = cache
                .eligible
                .keys()
                .map(|s| (qv24.get(s).copied().unwrap_or(0.0), s.clone()))
                .collect();
            ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));

            let desired_top = state.config.top_n_liquid.max(if state.config.enabled_d {
                state.config.d_top_n_liquid
            } else {
                0
            });
            let n_fetch = ((desired_top as f64 * 1.25).round() as usize).clamp(110, 210);
            let mut targets: HashSet<String> = ranked.into_iter().take(n_fetch).map(|x| x.1).collect();
            targets.insert("BTCUSDT".into());
            for &c in COMMODITY_SYMBOLS {
                if cache.eligible.contains_key(c) {
                    targets.insert(c.into());
                }
            }
            for s in state.positions.keys() {
                targets.insert(s.clone());
            }
            for s in state.pending.keys() {
                targets.insert(s.clone());
            }
            if state.config.enabled_e {
                let max_age_ms = ((state.config.e_fc1_age_max_h.max(state.config.e_fc2_age_max_h) + 24.0) as i64) * HOUR_MS;
                let min_qv24_watch = (state.config.e_min_qv12_usd * 0.5).max(1_000_000.0);
                for (sym, cls) in &cache.eligible {
                    if cls == "crypto" && !matches!(sym.as_str(), "BTCUSDT" | "ETHUSDT") {
                        let ob = cache.onboard_ms.get(sym).copied().unwrap_or(0);
                        let qv = qv24.get(sym).copied().unwrap_or(0.0);
                        if ob > 0 && cur_hour_open >= ob && (cur_hour_open - ob) <= max_age_ms && qv >= min_qv24_watch {
                            targets.insert(sym.clone());
                        }
                    }
                }
            }

            let sem = Arc::new(Semaphore::new(6));
            let mut join_set = JoinSet::new();
            for sym in targets {
                let c = client.clone();
                let b_url = base.clone();
                let permit_sem = sem.clone();
                let cached_bars_len = cache.bars.get(&sym).map(|v| v.len()).unwrap_or(0);
                let cached_last_bar = cache.bars.get(&sym).and_then(|v| v.last()).map(|b| b.open_time_ms).unwrap_or(0);
                let cached_last_fund = cache.funding.get(&sym).and_then(|v| v.last()).map(|x| x.0).unwrap_or(0);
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
                    let nb = fetch_closed_1h_bars(&c, &b_url, &sym, cur_hour_open, k_lim).await.ok()?;
                    let (nf, fund_ok) = match fetch_funding_history(&c, &b_url, &sym, f_start, cur_hour_open + 5_000, f_lim).await {
                        Ok(v) => (v, true),
                        Err(_) => (Vec::new(), false),
                    };
                    if k_lim > 24 {
                        tokio::time::sleep(Duration::from_millis(60)).await;
                    }
                    Some((sym, nb, nf, fund_ok))
                });
            }

            let mut bars_by_sym: HashMap<String, Vec<Bar1h>> = HashMap::new();
            let mut funding_by_sym: HashMap<String, Vec<(i64, f64)>> = HashMap::new();
            let mut fund_err_syms: Vec<String> = Vec::new();
            while let Some(res) = join_set.join_next().await {
                if let Ok(Some((sym, nb, nf, fund_ok))) = res {
                    if !fund_ok {
                        fund_err_syms.push(sym.clone());
                    }
                    let mb = cache.merge_bars(&sym, nb);
                    let mf = cache.merge_funding(&sym, nf);
                    if !mb.is_empty() {
                        bars_by_sym.insert(sym.clone(), mb);
                        funding_by_sym.insert(sym, mf);
                    }
                }
            }
            if !fund_err_syms.is_empty() {
                fund_err_syms.sort();
                let preview: Vec<String> = fund_err_syms.iter().take(6).cloned().collect();
                state.log_event(
                    now,
                    "WARN",
                    "",
                    "",
                    format!(
                        "本小时 {} 个标的资金费率拉取失败，已自动回退本地缓存 ({}{})",
                        fund_err_syms.len(),
                        preview.join(","),
                        if fund_err_syms.len() > 6 { "…" } else { "" }
                    ),
                );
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
                // Already processed current closed hour; refresh BTC regime + live marks
                if let Some(btc_b) = bars_by_sym.get("BTCUSDT") {
                    let fev = funding_by_sym.get("BTCUSDT").map(|v| v.as_slice()).unwrap_or(&[]);
                    let ind = compute_indicators(btc_b, fev, state.config.split_jump_pct, state.config.split_block_hours);
                    let bi = btc_b.len() - 1;
                    state.btc_regime = build_btc_regime(btc_b, &ind, bi, btc_b[bi].open_time_ms, &state.config);
                }
                state.process_intrabar_marks(&mark_prices, &cache.eligible, now);
            } else {
                const LIVE_SIGNAL_WINDOW_MS: i64 = 10 * 60_000;
                let was_cold = state.last_bar_ms == 0;
                for &bts in &bars_to_run {
                    let age_since_close = now - (bts + HOUR_MS);
                    let is_latest = bts == latest_closed_bar_ts;
                    let allow_new = is_latest && age_since_close <= LIVE_SIGNAL_WINDOW_MS;
                    let need_enrich = allow_new
                        && (state.config.a_sniper_enabled
                            || state.config.b_oi_surge_chg6_pct > 0.0
                            || state.config.d_min_oi_to_vol24 > 0.0);
                    let (oi_by_sym, taker_by_sym) = if need_enrich {
                        let (oi_syms, a_short_syms) = state.preview_enrichment_symbols(
                            bts,
                            &bars_by_sym,
                            &funding_by_sym,
                            &cache.eligible,
                        );
                        let oi_map = if oi_syms.is_empty() {
                            None
                        } else {
                            let mut mp = HashMap::new();
                            for sym in oi_syms {
                                let qv24 = bars_by_sym
                                    .get(&sym)
                                    .map(|b| closed_qv24_usd(b, bts))
                                    .unwrap_or(0.0);
                                if let Some(snap) =
                                    fetch_symbol_oi_snapshot(&client, &base, &sym, bts + HOUR_MS, qv24)
                                        .await
                                {
                                    mp.insert(sym, snap);
                                }
                            }
                            Some(mp)
                        };
                        let taker_map = if a_short_syms.is_empty() {
                            None
                        } else {
                            let mut mp = HashMap::new();
                            for sym in a_short_syms {
                                let (snap, _lat) =
                                    fetch_symbol_taker_ls_snapshot(&client, &base, &sym, bts + HOUR_MS)
                                        .await;
                                if let Some(s) = snap {
                                    mp.insert(sym, s);
                                }
                            }
                            Some(mp)
                        };
                        (oi_map, taker_map)
                    } else {
                        (None, None)
                    };
                    state.process_closed_bar_with_enrichment(
                        bts,
                        &bars_by_sym,
                        &funding_by_sym,
                        &cache.eligible,
                        Some(&mark_prices),
                        allow_new,
                        oi_by_sym.as_ref(),
                        taker_by_sym.as_ref(),
                    );
                    if was_cold && is_latest && !allow_new {
                        let mins = (age_since_close / 60_000).max(1);
                        state.log_event(
                            now,
                            "INIT",
                            "",
                            "",
                            format!(
                                "冷启动行情与 Top-{} 标的池已同步（距上根 1h 收盘已 {} 分钟，跳过陈旧信号，等待下根整点收盘后挂新单）",
                                state.universe.liquid_count, mins
                            ),
                        );
                    }
                }
                state.process_intrabar_marks(&mark_prices, &cache.eligible, now);
            }
        } else {
            let cache = MarketDataCache::load(&cache_path);
            if state.config.mode == "live" {
                live_exec::step_live_intrabar(state, &client, &base, &cache.eligible, &cache.filters, &mark_prices, now).await?;
            } else {
                state.process_intrabar_marks(&mark_prices, &cache.eligible, now);
            }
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
        state.status_text = if state.config.mode == "live" { "实盘执行异常".into() } else { "行情连接异常".into() };
        state.log_event(now, "ERROR", "", "", format!("扫描/执行异常：{e}"));
    }

    state.scan_duration_ms = started.elapsed().as_millis() as u64;
    let _ = state.save(state_path);
}

