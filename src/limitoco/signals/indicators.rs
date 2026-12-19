//! Contract classification, strictly causal technical indicators, funding alignment, and BTC regime.

use crate::limitoco::{
    Bar1h, BtcRegime, LimitOcoConfig, COMMODITY_SYMBOLS, HOUR_MS, STABLE_OR_FX_EXCLUDED,
    US_STOCK_SYMBOLS,
};
use serde_json::Value;

// ---------------------------------------------------------------------------
// 合约分类 + 严格因果技术指标（零未来函数）
// ---------------------------------------------------------------------------

pub fn classify_binance_contract(sym_info: &Value) -> &'static str {
    let symbol = sym_info
        .get("symbol")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_uppercase();
    if !symbol.ends_with("USDT") {
        return "excluded";
    }
    if sym_info.get("status").and_then(|v| v.as_str()) != Some("TRADING") {
        return "excluded";
    }
    if sym_info.get("contractType").and_then(|v| v.as_str()) != Some("PERPETUAL") {
        return "excluded";
    }
    if sym_info.get("quoteAsset").and_then(|v| v.as_str()) != Some("USDT") {
        return "excluded";
    }
    if STABLE_OR_FX_EXCLUDED.contains(&symbol.as_str()) {
        return "excluded";
    }
    if COMMODITY_SYMBOLS.contains(&symbol.as_str()) {
        return "commodity";
    }
    if US_STOCK_SYMBOLS.contains(&symbol.as_str()) {
        return "stock";
    }
    if let Some(arr) = sym_info.get("underlyingSubType").and_then(|v| v.as_array()) {
        for item in arr {
            let up = item.as_str().unwrap_or("").to_uppercase();
            if up.contains("COMMODITY") || up.contains("METAL") || up.contains("ENERGY") || up.contains("PRECIOUS") {
                return "commodity";
            }
            if up.contains("EQUITY") || up.contains("STOCK") || up.contains("TRADFI") || up.contains("ETF") {
                return "stock";
            }
        }
    }
    let utype = sym_info
        .get("underlyingType")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_uppercase();
    if utype == "STOCK" || utype == "EQUITY" || utype == "TRADFI" {
        return "stock";
    }
    "crypto"
}

pub struct SeriesIndicators {
    pub ema168: Vec<f64>,
    pub ema336: Vec<f64>,
    pub atr24: Vec<f64>,
    pub rsi2_d: Vec<f64>,
    pub avg_qv24: Vec<f64>,
    pub avg_daily_qv7: Vec<f64>,
    pub split_block: Vec<bool>,
    pub last_funding: Vec<f64>,
}

pub(crate) fn ema_vec(vals: &[f64], span: usize) -> Vec<f64> {
    let n = vals.len();
    if n == 0 {
        return Vec::new();
    }
    let mut out = vec![0.0; n];
    let alpha = 2.0 / (span as f64 + 1.0);
    let one_m = 1.0 - alpha;
    let mut prev = vals[0];
    out[0] = prev;
    for i in 1..n {
        prev = alpha * vals[i] + one_m * prev;
        out[i] = prev;
    }
    out
}

pub(crate) fn wilder_atr_vec(bars: &[Bar1h], period: usize) -> Vec<f64> {
    let n = bars.len();
    if n == 0 {
        return Vec::new();
    }
    let mut tr = vec![0.0; n];
    tr[0] = bars[0].high - bars[0].low;
    for i in 1..n {
        let pc = bars[i - 1].close;
        let b = &bars[i];
        tr[i] = (b.high - b.low).max((b.high - pc).abs()).max((b.low - pc).abs());
    }
    let mut atr = vec![0.0; n];
    let mut running = 0.0;
    let lim = n.min(period);
    for i in 0..lim {
        running += tr[i];
        atr[i] = running / ((i + 1) as f64);
    }
    if n > period {
        let inv = 1.0 / (period as f64);
        let keep = ((period - 1) as f64) * inv;
        let mut prev = atr[period - 1];
        for i in period..n {
            prev = prev * keep + tr[i] * inv;
            atr[i] = prev;
        }
    }
    atr
}

pub(crate) fn rolling_mean_vec(vals: &[f64], win: usize) -> Vec<f64> {
    let n = vals.len();
    let mut out = vec![0.0; n];
    let mut acc = 0.0;
    for i in 0..n {
        acc += vals[i];
        if i >= win {
            acc -= vals[i - win];
            out[i] = acc / (win as f64);
        } else {
            out[i] = acc / ((i + 1) as f64);
        }
    }
    out
}

fn daily_rsi2_causal_vec(closes: &[f64]) -> Vec<f64> {
    let n = closes.len();
    let mut out = vec![50.0; n];
    if n < 72 {
        return out;
    }
    for i in 48..n {
        let d1 = closes[i] - closes[i - 24];
        let d2 = closes[i - 24] - closes[i - 48];
        let up = d1.max(0.0) + d2.max(0.0);
        let dn = (-d1).max(0.0) + (-d2).max(0.0);
        let tot = up + dn;
        out[i] = if tot > 1e-12 { 100.0 * up / tot } else { 50.0 };
    }
    out
}

/// Tolerance for Binance funding settlement timestamp jitter (`HH:00:00.001..015`).
pub(crate) const FUNDING_JITTER_MS: i64 = 5_000;

/// Snap a millisecond timestamp to its nearest exact hour boundary (neutralizes Binance +1..15ms jitter).
pub(crate) fn snap_hour(ts_ms: i64) -> i64 {
    ((ts_ms + HOUR_MS / 2).div_euclid(HOUR_MS)) * HOUR_MS
}

/// Strictly causal funding settlement interval (in hours) using only settlements `<= bar_close + 5s`.
/// Returns `Some(8)` for standard 8h funding coins, `Some(4)`/`Some(2)`/`Some(1)` for Binance-escalated coins,
/// or `None` if fewer than 2 distinct settled hours exist before `bar_close + 5s`.
pub(crate) fn causal_funding_interval_hours(funding_events: &[(i64, f64)], bar_close: i64) -> Option<i64> {
    let cutoff = bar_close + FUNDING_JITTER_MS;
    let mut snapped: Vec<i64> = funding_events
        .iter()
        .filter(|&&(t, _)| t <= cutoff)
        .map(|&(t, _)| snap_hour(t))
        .collect();
    snapped.sort_unstable();
    snapped.dedup();
    if snapped.len() < 2 {
        return None;
    }
    let last = snapped[snapped.len() - 1];
    let prev = snapped[snapped.len() - 2];
    let diff_h = (last - prev) / HOUR_MS;
    if diff_h > 0 { Some(diff_h) } else { None }
}

/// Sum strictly settled funding rates whose hour-snapped settlement `sh` satisfies `from_h < sh <= to_h`.
/// Guarantees zero entry-bar jitter credit and zero post-SL credit.
pub(crate) fn strict_funding_sum(funding_events: &[(i64, f64)], from_h: i64, to_h: i64) -> f64 {
    if funding_events.is_empty() || to_h <= from_h {
        return 0.0;
    }
    let mut by_h: std::collections::HashMap<i64, f64> = std::collections::HashMap::new();
    for &(t, r) in funding_events {
        let sh = snap_hour(t);
        if sh > from_h && sh <= to_h {
            by_h.insert(sh, r);
        }
    }
    by_h.values().sum()
}

/// Strictly causal funding alignment: latest settled rate with `fund_ts <= bar_close + 5s`.
/// Captures Binance settlements stamped `+1..15ms` past the exact UTC hour boundary (e.g. `04:00:00.001`
/// settled before the `04:00:03` live scan) while strictly excluding any future-bar settlements.
pub(crate) fn align_last_funding_strict(open_times: &[i64], funding_events: &[(i64, f64)]) -> Vec<f64> {
    let n = open_times.len();
    let mut out = vec![0.0; n];
    if funding_events.is_empty() || n == 0 {
        return out;
    }
    let mut ev = funding_events.to_vec();
    ev.sort_by_key(|x| x.0);
    for (i, &ot) in open_times.iter().enumerate() {
        let cutoff = ot + HOUR_MS + FUNDING_JITTER_MS;
        let idx = ev.partition_point(|x| x.0 <= cutoff);
        if idx > 0 {
            out[i] = ev[idx - 1].1;
        }
    }
    out
}

/// Causal 12-bar simple-mean True Range (`ATR_12h`) at `idx`, matching Track C (`engine_track_c.py` L120-127).
pub(crate) fn atr12_simple_at(bars: &[Bar1h], idx: usize) -> f64 {
    if bars.is_empty() || idx >= bars.len() {
        return 0.0;
    }
    let w = (idx + 1).min(12);
    let start = idx + 1 - w;
    let mut sum = 0.0;
    for k in start..=idx {
        let b = &bars[k];
        let tr = if k == 0 {
            b.high - b.low
        } else {
            let pc = bars[k - 1].close;
            (b.high - b.low).max((b.high - pc).abs()).max((b.low - pc).abs())
        };
        sum += tr.max(0.0);
    }
    sum / (w as f64)
}

/// Causal trailing `win`-bar quote-volume sum ending at `idx` (`qv12` when `win = 12`).
pub(crate) fn trailing_qv_sum_at(bars: &[Bar1h], idx: usize, win: usize) -> f64 {
    if bars.is_empty() || idx >= bars.len() || win == 0 {
        return 0.0;
    }
    let w = (idx + 1).min(win);
    let start = idx + 1 - w;
    bars[start..=idx].iter().map(|b| b.quote_volume.max(0.0)).sum()
}

/// Strictly `< bar_close` hour-snapped settled funding rate (`snap_hour(fts) < bar_open_ms + HOUR_MS`),
/// matching `engine_track_c.py` (`last_fund_lt_close`). Returns `None` if no funding settled yet.
pub(crate) fn strict_last_funding_lt_close(bar_open_ms: i64, funding_events: &[(i64, f64)]) -> Option<f64> {
    if funding_events.is_empty() {
        return None;
    }
    let b_close = bar_open_ms + HOUR_MS;
    let mut latest_sh = i64::MIN;
    let mut by_h: std::collections::HashMap<i64, f64> = std::collections::HashMap::new();
    for &(t, r) in funding_events {
        if !r.is_finite() {
            continue;
        }
        let sh = snap_hour(t);
        if sh < b_close {
            *by_h.entry(sh).or_insert(0.0) += r;
            if sh > latest_sh {
                latest_sh = sh;
            }
        }
    }
    if latest_sh == i64::MIN {
        None
    } else {
        by_h.get(&latest_sh).copied()
    }
}

pub fn compute_indicators(
    bars: &[Bar1h],
    funding_events: &[(i64, f64)],
    split_jump_pct: f64,
    split_block_hours: usize,
) -> SeriesIndicators {
    let n = bars.len();
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let qvs: Vec<f64> = bars.iter().map(|b| b.quote_volume).collect();
    let ots: Vec<i64> = bars.iter().map(|b| b.open_time_ms).collect();

    let ema168 = ema_vec(&closes, 168);
    let ema336 = ema_vec(&closes, 336);
    let atr24 = wilder_atr_vec(bars, 24);
    let rsi2_d = daily_rsi2_causal_vec(&closes);
    let avg_qv24 = rolling_mean_vec(&qvs, 24);
    let avg_daily_qv7: Vec<f64> = rolling_mean_vec(&qvs, 168).into_iter().map(|v| v * 24.0).collect();

    let mut jump = vec![0usize; n];
    for i in 1..n {
        let pc = closes[i - 1];
        if pc > 1e-12 && (closes[i] / pc - 1.0).abs() >= split_jump_pct {
            jump[i] = 1;
        }
    }
    let mut split_block = vec![false; n];
    let mut win_sum = 0usize;
    for i in 0..n {
        win_sum += jump[i];
        if i >= split_block_hours {
            win_sum -= jump[i - split_block_hours];
        }
        split_block[i] = win_sum > 0;
    }

    let last_funding = align_last_funding_strict(&ots, funding_events);
    SeriesIndicators {
        ema168,
        ema336,
        atr24,
        rsi2_d,
        avg_qv24,
        avg_daily_qv7,
        split_block,
        last_funding,
    }
}

pub(crate) fn build_btc_regime(
    bars: &[Bar1h],
    ind: &SeriesIndicators,
    idx: usize,
    bar_ts: i64,
    cfg: &LimitOcoConfig,
) -> BtcRegime {
    let price = bars[idx].close;
    let ema168 = ind.ema168[idx];
    let ema336 = ind.ema336[idx];
    let bull_ok = price > ema168 && price > ema336;
    let short_ok = price < ema168;
    let ret3h = if idx >= 3 && bars[idx - 3].close > 1e-12 {
        price / bars[idx - 3].close - 1.0
    } else {
        0.0
    };
    let ret6h = if idx >= 6 && bars[idx - 6].close > 1e-12 {
        price / bars[idx - 6].close - 1.0
    } else {
        0.0
    };
    let ret24h = if idx >= 24 && bars[idx - 24].close > 1e-12 {
        price / bars[idx - 24].close - 1.0
    } else {
        0.0
    };
    let crash_guard_active = cfg.btc_crash_guard_pct > 0.0 && ret24h <= -cfg.btc_crash_guard_pct;
    let b_6h_surge = cfg.b_btc_surge_guard_pct > 0.0 && ret6h.is_finite() && ret6h >= cfg.b_btc_surge_guard_pct;
    let b_surge_guard_active = cfg.b_surge_guard_triggered(ret3h, ret6h);
    let b_guard_tag = if b_6h_surge {
        format!("6h{:+.1}%", ret6h * 100.0)
    } else {
        format!("3h{:+.1}%", ret3h * 100.0)
    };
    let label = if bull_ok && b_surge_guard_active {
        format!("多头急拉 (A多允许 · B避险 {b_guard_tag})")
    } else if bull_ok {
        "多头趋势 (A多允许)".into()
    } else if short_ok && crash_guard_active {
        if cfg.enabled_c {
            format!("暴跌防追空 (BTC24h {:+.1}% · A空停/C多激活)", ret24h * 100.0)
        } else {
            format!("暴跌防追空 (BTC24h {:+.1}% · A空暂停)", ret24h * 100.0)
        }
    } else if crash_guard_active && cfg.enabled_c {
        format!("暴跌防追空 (BTC24h {:+.1}% · C多激活)", ret24h * 100.0)
    } else if short_ok && b_surge_guard_active {
        format!("空头反弹 (A空活跃 · B避险 {b_guard_tag})")
    } else if short_ok {
        "空头趋势 (A空+B空活跃)".into()
    } else if b_surge_guard_active {
        format!("震荡急拉 (B避险 {b_guard_tag})")
    } else {
        "震荡过渡 (仅B空/观望)".into()
    };
    BtcRegime {
        bar_ts,
        price,
        ema168,
        ema336,
        bull_ok,
        short_ok,
        ret3h,
        ret6h,
        ret24h,
        crash_guard_active,
        b_surge_guard_active,
        funding_rate: ind.last_funding[idx],
        label,
    }
}

