//! Contract classification, strictly causal indicators, and Sleeve A / B signal detectors.

use super::{
    Bar1h, BtcRegime, CandidateRadarRow, LimitOcoConfig, SignalOrder, COMMODITY_SYMBOLS, HOUR_MS,
    STABLE_OR_FX_EXCLUDED, US_STOCK_SYMBOLS,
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
    let b_surge_guard_active = cfg.b_btc_surge_guard_pct > 0.0 && ret6h >= cfg.b_btc_surge_guard_pct;
    let label = if bull_ok && b_surge_guard_active {
        format!("多头急拉 (A多允许 · B避险 6h{:+.1}%)", ret6h * 100.0)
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
        format!("空头反弹 (A空活跃 · B避险 6h{:+.1}%)", ret6h * 100.0)
    } else if short_ok {
        "空头趋势 (A空+B空活跃)".into()
    } else if b_surge_guard_active {
        format!("震荡急拉 (B避险 6h{:+.1}%)", ret6h * 100.0)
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
        ret6h,
        ret24h,
        crash_guard_active,
        b_surge_guard_active,
        funding_rate: ind.last_funding[idx],
        label,
    }
}

pub fn detect_sleeve_a(
    symbol: &str,
    bars: &[Bar1h],
    ind: &SeriesIndicators,
    idx: usize,
    btc: &BtcRegime,
    cfg: &LimitOcoConfig,
) -> (Option<SignalOrder>, &'static str) {
    const LOOKBACK: usize = 168;
    const LIMIT_ATR: f64 = 0.15;
    const SL_ATR: f64 = 2.8;
    let vol_mult = cfg.a_vol_mult;

    if idx < 340 || idx >= bars.len() {
        return (None, "warmup");
    }
    if ind.split_block[idx] {
        return (None, "split_block");
    }
    let atr = ind.atr24[idx];
    let cl = bars[idx].close;
    let qv = bars[idx].quote_volume;
    let avg_qv = ind.avg_qv24[idx - 1];
    if atr <= 0.0 || cl <= 0.0 || avg_qv <= 0.0 {
        return (None, "invalid_bar");
    }

    let mut prev_hi = f64::NEG_INFINITY;
    let mut prev_lo = f64::INFINITY;
    for b in &bars[(idx - LOOKBACK)..idx] {
        if b.high > prev_hi {
            prev_hi = b.high;
        }
        if b.low < prev_lo {
            prev_lo = b.low;
        }
    }
    let prev_cl = bars[idx - 1].close;
    let ema168 = ind.ema168[idx];
    let ema336 = ind.ema336[idx];

    let side: i8 = if cl > prev_hi && prev_cl <= prev_hi && cl > ema168 && cl > ema336 {
        1
    } else if cl < prev_lo && prev_cl >= prev_lo && cl < ema168 {
        -1
    } else {
        0
    };
    if side == 0 {
        return (None, "no_cross");
    }
    if qv < vol_mult * avg_qv {
        return (None, "a_vol_blocked");
    }
    if side == 1 && !btc.bull_ok {
        return (None, "a_btc_blocked");
    }
    if side == -1 && !btc.short_ok {
        return (None, "a_btc_blocked");
    }
    if side == -1 && btc.crash_guard_active {
        return (None, "a_crash_blocked");
    }
    let fr = ind.last_funding[idx];
    if side == 1 && fr > 0.0 {
        return (None, "a_fund_blocked");
    }
    if side == -1 && fr < 0.0 {
        return (None, "a_fund_blocked");
    }

    let lim = if side == 1 { cl - LIMIT_ATR * atr } else { cl + LIMIT_ATR * atr };
    if (side == 1 && lim >= cl * 0.9998) || (side == -1 && lim <= cl * 1.0002) {
        return (None, "a_passive_rejected");
    }
    let r = SL_ATR * atr;
    let sl = if side == 1 { lim - r } else { lim + r };
    let tp = if side == 1 { lim + cfg.a_tp1_rr * r } else { lim - cfg.a_tp1_rr * r };
    let (tp2_px, tp1_frac) = if cfg.a_has_ladder() {
        let raw_tp2 = if side == 1 { lim + cfg.a_tp2_rr * r } else { lim - cfg.a_tp2_rr * r };
        if raw_tp2 > 0.0 {
            (raw_tp2, cfg.a_tp1_frac)
        } else {
            (0.0, 1.0)
        }
    } else {
        (0.0, 1.0)
    };
    let sl_pct = (lim - sl).abs() / lim;
    if sl_pct < cfg.min_sl_pct || sl_pct > cfg.max_sl_pct {
        return (None, "a_sl_rejected");
    }
    let tp_pct = (tp - lim).abs() / lim;
    let vol_ratio = qv / avg_qv;
    let tag = if side == 1 { "7d向上放量突破" } else { "7d向下放量跌破" };
    (
        Some(SignalOrder {
            sleeve: "A".into(),
            symbol: symbol.into(),
            side,
            limit_px: lim,
            sl_px: sl,
            tp_px: tp,
            tp2_px,
            tp1_frac,
            expire_bars: 12,
            max_hold_bars: 168,
            score: vol_ratio,
            sl_pct,
            tp_pct,
            signal_close: cl,
            atr24: atr,
            funding_rate: fr,
            reason: format!("{tag} · 量比{vol_ratio:.2}x · 费率{:+.2}bp", fr * 10_000.0),
        }),
        "ok",
    )
}

pub fn detect_sleeve_b(
    symbol: &str,
    bars: &[Bar1h],
    ind: &SeriesIndicators,
    idx: usize,
    btc: &BtcRegime,
    cfg: &LimitOcoConfig,
) -> (Option<SignalOrder>, &'static str) {
    const DROP_HOURS: usize = 72;
    const RIP_PCT: f64 = 0.06;
    const LIMIT_ATR: f64 = 0.20;
    const SL_ATR: f64 = 4.5;
    const TP_RR: f64 = 0.40;
    let rsi2_min = cfg.b_rsi2_min;

    if idx < 340 || idx >= bars.len() {
        return (None, "warmup");
    }
    if ind.split_block[idx] {
        return (None, "split_block");
    }
    let atr = ind.atr24[idx];
    let cl = bars[idx].close;
    let base_cl = bars[idx - DROP_HOURS].close;
    if atr <= 0.0 || cl <= 0.0 || base_cl <= 1e-12 {
        return (None, "invalid_bar");
    }
    let ret72 = cl / base_cl - 1.0;
    if ret72 < RIP_PCT || cl >= ind.ema336[idx] {
        return (None, "no_rip");
    }
    if btc.b_surge_guard_active {
        return (None, "b_surge_blocked");
    }
    let rsi2 = ind.rsi2_d[idx];
    if rsi2 < rsi2_min {
        return (None, "b_rsi_blocked");
    }
    let fr = ind.last_funding[idx];
    if fr < 0.0 {
        return (None, "b_fund_blocked");
    }
    let lim = cl + LIMIT_ATR * atr;
    if lim <= cl * 1.0002 {
        return (None, "b_passive_rejected");
    }
    let r = SL_ATR * atr;
    let sl = lim + r;
    let tp = lim - TP_RR * r;
    let sl_pct = (lim - sl).abs() / lim;
    if sl_pct < cfg.min_sl_pct || sl_pct > cfg.b_max_sl_pct {
        return (None, "b_sl_rejected");
    }
    let tp_pct = (tp - lim).abs() / lim;
    (
        Some(SignalOrder {
            sleeve: "B".into(),
            symbol: symbol.into(),
            side: -1,
            limit_px: lim,
            sl_px: sl,
            tp_px: tp,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            expire_bars: 12,
            max_hold_bars: 96,
            score: ret72.abs(),
            sl_pct,
            tp_pct,
            signal_close: cl,
            atr24: atr,
            funding_rate: fr,
            reason: format!(
                "空头3日急拉+{:.1}% · 正费率{:+.2}bp · 日RSI2={:.0} (4.5ATR/0.4R)",
                ret72 * 100.0,
                fr * 10_000.0,
                rsi2
            ),
        }),
        "ok",
    )
}

/// Sleeve C (V2.6): G6 Panic Cascade Reversal Sniper (Long).
/// Turns the defensive G6 BTC panic gate (`BTC 24h <= -6%`, when Sleeve A shorts are paused)
/// into an offensive passive limit-buy sniper on deeply oversold, crowded-short liquid coins.
pub fn detect_sleeve_c(
    symbol: &str,
    bars: &[Bar1h],
    ind: &SeriesIndicators,
    idx: usize,
    btc: &BtcRegime,
    cfg: &LimitOcoConfig,
) -> (Option<SignalOrder>, &'static str) {
    if idx < 340 || idx >= bars.len() {
        return (None, "warmup");
    }
    if ind.split_block[idx] {
        return (None, "split_block");
    }
    let btc_thresh = if cfg.btc_crash_guard_pct > 0.0 {
        cfg.btc_crash_guard_pct
    } else {
        0.06
    };
    if btc.ret24h > -btc_thresh {
        return (None, "c_no_btc_panic");
    }
    let atr = ind.atr24[idx];
    let cl = bars[idx].close;
    let c24 = bars[idx - 24].close;
    if atr <= 0.0 || cl <= 0.0 || c24 <= 1e-12 {
        return (None, "invalid_bar");
    }
    let ret24 = cl / c24 - 1.0;
    if ret24 > -cfg.c_coin_drop24_pct {
        return (None, "no_drop");
    }
    let rsi2 = ind.rsi2_d[idx];
    if cfg.c_rsi2_max < 99.9 && rsi2 > cfg.c_rsi2_max {
        return (None, "c_rsi_blocked");
    }
    let fr = ind.last_funding[idx];
    if fr > 0.0 {
        return (None, "c_fund_blocked");
    }
    let lim = cl - cfg.c_limit_atr * atr;
    if lim <= 0.0 || lim >= cl * 0.9998 {
        return (None, "c_passive_rejected");
    }
    let r = cfg.c_sl_atr * atr;
    let sl = lim - r;
    let tp = lim + cfg.c_tp_rr * r;
    if sl <= 0.0 {
        return (None, "c_sl_rejected");
    }
    let sl_pct = r / lim;
    if sl_pct < cfg.min_sl_pct || sl_pct > cfg.c_max_sl_pct {
        return (None, "c_sl_rejected");
    }
    let tp_pct = (tp - lim).abs() / lim;
    (
        Some(SignalOrder {
            sleeve: "C".into(),
            symbol: symbol.into(),
            side: 1,
            limit_px: lim,
            sl_px: sl,
            tp_px: tp,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            expire_bars: 12,
            max_hold_bars: 72,
            score: ret24.abs(),
            sl_pct,
            tp_pct,
            signal_close: cl,
            atr24: atr,
            funding_rate: fr,
            reason: format!(
                "G6恐慌狙击多 · 24h{:+.1}% · 费率{:+.2}bp · 日RSI2={:.0} ({:.1}ATR/{:.2}R)",
                ret24 * 100.0,
                fr * 10_000.0,
                rsi2,
                cfg.c_sl_atr,
                cfg.c_tp_rr
            ),
        }),
        "ok",
    )
}

/// Build the Top-N candidate radar snapshot for both Sleeve A (within 3% of 7d breakout)
/// and Sleeve B (bear bounce `>= +3%` over 72h approaching `+6%` & `RSI2 >= cfg.b_rsi2_min`).
/// Returns `(rows, ready_count, near_count)`.
pub(crate) fn build_candidate_radar(
    top_liquid: &[String],
    sliced: &std::collections::HashMap<String, (&[Bar1h], SeriesIndicators, usize)>,
    btc: &BtcRegime,
    cfg: &LimitOcoConfig,
    open_syms: &std::collections::BTreeMap<String, super::OpenPosition>,
    pend_syms: &std::collections::BTreeMap<String, super::PendingOrder>,
    cooldowns: &std::collections::BTreeMap<String, i64>,
    bar_close_ms: i64,
) -> (Vec<CandidateRadarRow>, usize, usize) {
    const A_LOOKBACK: usize = 168;
    const A_GAP_MAX_PCT: f64 = 3.0;
    const B_RET72_WATCH: f64 = 0.03;

    let mut rows: Vec<CandidateRadarRow> = Vec::new();

    for sym in top_liquid {
        if open_syms.contains_key(sym) || pend_syms.contains_key(sym) {
            continue;
        }
        let Some((bars, ind, idx)) = sliced.get(sym) else {
            continue;
        };
        let i = *idx;
        if i < 340 || i >= bars.len() || ind.split_block[i] {
            continue;
        }
        let cl = bars[i].close;
        let atr = ind.atr24[i];
        let avg_qv = ind.avg_qv24[i - 1];
        if cl <= 0.0 || atr <= 0.0 || avg_qv <= 0.0 {
            continue;
        }
        let fr = ind.last_funding[i];
        let fr_bp = (fr * 10_000.0 * 100.0).round() / 100.0;
        let vol_ratio = bars[i].quote_volume / avg_qv;

        // 1. Sleeve A (7d breakout long / short)
        if cfg.enabled_a {
            let mut prev_hi = f64::NEG_INFINITY;
            let mut prev_lo = f64::INFINITY;
            for b in &bars[(i - A_LOOKBACK)..i] {
                if b.high > prev_hi {
                    prev_hi = b.high;
                }
                if b.low < prev_lo {
                    prev_lo = b.low;
                }
            }
            let ema168 = ind.ema168[i];
            let ema336 = ind.ema336[i];
            let a_cd = cooldowns.get(&format!("A:{sym}")).copied().unwrap_or(0) > bar_close_ms;

            // A Long candidate
            if cl > ema168 && cl > ema336 && prev_hi > 0.0 {
                let gap_pct = (prev_hi - cl) / cl * 100.0;
                if gap_pct <= A_GAP_MAX_PCT {
                    let lim = cl - 0.15 * atr;
                    let sl_pct = (2.8 * atr) / lim.max(1e-12);
                    let sl_ok = sl_pct >= cfg.min_sl_pct && sl_pct <= cfg.max_sl_pct;
                    let (status, blocker) = if a_cd {
                        ("blocked", "冷却中".to_string())
                    } else if !btc.bull_ok {
                        ("blocked", "BTC非多头".to_string())
                    } else if fr > 0.0 {
                        ("blocked", "正费率拦".to_string())
                    } else if !sl_ok {
                        ("blocked", "SL超限".to_string())
                    } else if gap_pct > 0.0 {
                        ("near", "待破7d高".to_string())
                    } else if vol_ratio < cfg.a_vol_mult {
                        ("blocked", format!("量比<{:.2}x", cfg.a_vol_mult))
                    } else {
                        ("ready", "已达标".to_string())
                    };
                    let metric_label = if gap_pct > 0.0 {
                        format!("距7d高 {:.1}% · 量比 {:.1}x", gap_pct, vol_ratio)
                    } else {
                        format!("已破7d高 · 量比 {:.1}x", vol_ratio)
                    };
                    rows.push(CandidateRadarRow {
                        sleeve: "A".into(),
                        symbol: sym.clone(),
                        side: 1,
                        price: cl,
                        trigger_px: prev_hi,
                        gap_pct: (gap_pct * 100.0).round() / 100.0,
                        metric_label,
                        funding_bp: fr_bp,
                        status: status.into(),
                        blocker: blocker.into(),
                    });
                }
            }

            // A Short candidate
            if cl < ema168 && prev_lo.is_finite() && prev_lo > 0.0 {
                let gap_pct = (cl - prev_lo) / cl * 100.0;
                let max_gap = if btc.crash_guard_active { 2.0 } else { A_GAP_MAX_PCT };
                if gap_pct <= max_gap {
                    let lim = cl + 0.15 * atr;
                    let sl_pct = (2.8 * atr) / lim.max(1e-12);
                    let sl_ok = sl_pct >= cfg.min_sl_pct && sl_pct <= cfg.max_sl_pct;
                    let (status, blocker) = if a_cd {
                        ("blocked", "冷却中".to_string())
                    } else if btc.crash_guard_active {
                        ("blocked", "暴跌防追空".to_string())
                    } else if !btc.short_ok {
                        ("blocked", "BTC非空头".to_string())
                    } else if fr < 0.0 {
                        ("blocked", "负费率拦".to_string())
                    } else if !sl_ok {
                        ("blocked", "SL超限".to_string())
                    } else if gap_pct > 0.0 {
                        ("near", "待破7d低".to_string())
                    } else if vol_ratio < cfg.a_vol_mult {
                        ("blocked", format!("量比<{:.2}x", cfg.a_vol_mult))
                    } else {
                        ("ready", "已达标".to_string())
                    };
                    let metric_label = if gap_pct > 0.0 {
                        format!("距7d低 {:.1}% · 量比 {:.1}x", gap_pct, vol_ratio)
                    } else {
                        format!("已破7d低 · 量比 {:.1}x", vol_ratio)
                    };
                    rows.push(CandidateRadarRow {
                        sleeve: "A".into(),
                        symbol: sym.clone(),
                        side: -1,
                        price: cl,
                        trigger_px: prev_lo,
                        gap_pct: (gap_pct * 100.0).round() / 100.0,
                        metric_label,
                        funding_bp: fr_bp,
                        status: status.into(),
                        blocker: blocker.into(),
                    });
                }
            }
        }

        // 2. Sleeve B (bear rip short: close < EMA336 & 72h >= +3% approaching +6%)
        if cfg.enabled_b && cl < ind.ema336[i] {
            let base_cl = bars[i - 72].close;
            if base_cl > 1e-12 {
                let ret72 = cl / base_cl - 1.0;
                if ret72 >= B_RET72_WATCH {
                    let gap_pct = (0.06 - ret72) * 100.0;
                    let rsi2 = ind.rsi2_d[i];
                    let b_cd = cooldowns.get(&format!("B:{sym}")).copied().unwrap_or(0) > bar_close_ms;
                    let lim = cl + 0.20 * atr;
                    let sl_pct = (4.5 * atr) / lim.max(1e-12);
                    let sl_ok = sl_pct >= cfg.min_sl_pct && sl_pct <= cfg.b_max_sl_pct;
                    let rsi2_min = cfg.b_rsi2_min;
                    let rsi2_lbl = if (rsi2_min - rsi2_min.round()).abs() < 1e-6 {
                        format!("{:.0}", rsi2_min)
                    } else {
                        format!("{:.1}", rsi2_min)
                    };
                    let (status, blocker) = if b_cd {
                        ("blocked", "冷却中".to_string())
                    } else if btc.b_surge_guard_active {
                        ("blocked", "BTC急拉避险".to_string())
                    } else if fr < 0.0 {
                        ("blocked", "负费率拦".to_string())
                    } else if !sl_ok {
                        ("blocked", "SL超限".to_string())
                    } else if ret72 < 0.06 {
                        ("near", "72h待达+6%".to_string())
                    } else if rsi2 < rsi2_min {
                        let st = if rsi2 >= 75.0 { "near" } else { "blocked" };
                        (st, format!("RSI2 {:.0}/{}", rsi2, rsi2_lbl))
                    } else {
                        ("ready", "已达标".to_string())
                    };
                    rows.push(CandidateRadarRow {
                        sleeve: "B".into(),
                        symbol: sym.clone(),
                        side: -1,
                        price: cl,
                        trigger_px: base_cl * 1.06,
                        gap_pct: (gap_pct * 100.0).round() / 100.0,
                        metric_label: format!("72h {:+.1}% · RSI2 {:.0}/{}", ret72 * 100.0, rsi2, rsi2_lbl),
                        funding_bp: fr_bp,
                        status: status.into(),
                        blocker,
                    });
                }
            }
        }

        // 3. Sleeve C (G6 panic cascade reversal long: BTC 24h <= -3% watching coins dropping >= 7%)
        if cfg.enabled_c && (btc.crash_guard_active || btc.ret24h <= -0.03) {
            let c24 = bars[i - 24].close;
            if c24 > 1e-12 {
                let ret24 = cl / c24 - 1.0;
                let watch_drop = (cfg.c_coin_drop24_pct * 0.70).max(0.06);
                if ret24 <= -watch_drop {
                    let gap_pct = ((ret24 + cfg.c_coin_drop24_pct) * 100.0).max(0.0);
                    let rsi2 = ind.rsi2_d[i];
                    let c_cd = cooldowns.get(&format!("C:{sym}")).copied().unwrap_or(0) > bar_close_ms;
                    let lim = cl - cfg.c_limit_atr * atr;
                    let sl_pct = if lim > 0.0 { (cfg.c_sl_atr * atr) / lim } else { 99.0 };
                    let sl_ok = lim > 0.0 && lim - cfg.c_sl_atr * atr > 0.0 && sl_pct >= cfg.min_sl_pct && sl_pct <= cfg.c_max_sl_pct;
                    let btc_thresh = if cfg.btc_crash_guard_pct > 0.0 { cfg.btc_crash_guard_pct } else { 0.06 };
                    let btc_panic = btc.ret24h <= -btc_thresh;
                    let (status, blocker) = if c_cd {
                        ("blocked", "冷却中".to_string())
                    } else if fr > 0.0 {
                        ("blocked", "正费率拦".to_string())
                    } else if !sl_ok {
                        ("blocked", "SL超限".to_string())
                    } else if cfg.c_rsi2_max < 99.9 && rsi2 > cfg.c_rsi2_max {
                        let st = if btc_panic && rsi2 <= cfg.c_rsi2_max + 10.0 { "near" } else { "blocked" };
                        (st, format!("RSI2 {:.0}/{:.0}", rsi2, cfg.c_rsi2_max))
                    } else if !btc_panic {
                        let st = if btc.ret24h <= -(btc_thresh - 0.015).max(0.0) { "near" } else { "blocked" };
                        (st, format!("BTC24h待达-{:.0}%", btc_thresh * 100.0))
                    } else if ret24 > -cfg.c_coin_drop24_pct {
                        ("near", format!("24h待达-{:.0}%", cfg.c_coin_drop24_pct * 100.0))
                    } else {
                        ("ready", "已达标".to_string())
                    };
                    rows.push(CandidateRadarRow {
                        sleeve: "C".into(),
                        symbol: sym.clone(),
                        side: 1,
                        price: cl,
                        trigger_px: c24 * (1.0 - cfg.c_coin_drop24_pct),
                        gap_pct: (gap_pct * 100.0).round() / 100.0,
                        metric_label: format!("24h {:+.1}% · RSI2 {:.0}/{:.0}", ret24 * 100.0, rsi2, cfg.c_rsi2_max),
                        funding_bp: fr_bp,
                        status: status.into(),
                        blocker,
                    });
                }
            }
        }
    }

    let ready_count = rows.iter().filter(|r| r.status == "ready").count();
    let near_count = rows.iter().filter(|r| r.status == "near").count();

    let rank_of = |s: &str| match s {
        "ready" => 0u8,
        "near" => 1u8,
        _ => 2u8,
    };
    rows.sort_by(|a, b| {
        rank_of(&a.status)
            .cmp(&rank_of(&b.status))
            .then_with(|| a.gap_pct.partial_cmp(&b.gap_pct).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.symbol.cmp(&b.symbol))
    });
    rows.truncate(16);

    (rows, ready_count, near_count)
}

