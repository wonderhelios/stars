//! Strictly causal Sleeve A / B / C / D / E signal detectors.

use super::indicators::{
    atr12_simple_at, causal_funding_interval_hours, ema_vec, strict_last_funding_lt_close,
    trailing_qv_sum_at, SeriesIndicators,
};
use crate::limitoco::{Bar1h, BtcRegime, LimitOcoConfig, SignalOrder, HOUR_MS};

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
    if qv < cfg.a_vol_mult_for_side(side) * avg_qv {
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
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio,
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
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio: 0.0,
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
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio: 0.0,
        }),
        "ok",
    )
}

/// Sleeve D (V3.0): Negative-Funding Short-Squeeze Breakout Long (Top-150 crypto excl. BTC/ETH,
/// 7d high fresh breakout + volume surge + EMA168 uptrend + settled funding <= -0.75bp + 8h interval,
/// Market entry + Algo hard SL + hourly closed-bar EMA18 trend-trailing exit).
pub fn detect_sleeve_d(
    symbol: &str,
    asset_class: &str,
    bars: &[Bar1h],
    ind: &SeriesIndicators,
    funding_events: &[(i64, f64)],
    idx: usize,
    cfg: &LimitOcoConfig,
) -> (Option<SignalOrder>, &'static str) {
    const LOOKBACK: usize = 168;

    if asset_class != "crypto" || matches!(symbol, "BTCUSDT" | "ETHUSDT") {
        return (None, "non_crypto");
    }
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
    for b in &bars[(idx - LOOKBACK)..idx] {
        if b.high > prev_hi {
            prev_hi = b.high;
        }
    }
    let prev_cl = bars[idx - 1].close;
    if !(cl > prev_hi && prev_cl <= prev_hi) {
        return (None, "no_breakout");
    }
    if qv < cfg.d_vol_mult * avg_qv {
        return (None, "d_vol_blocked");
    }
    if cl <= ind.ema168[idx] {
        return (None, "d_trend_blocked");
    }
    let fr = ind.last_funding[idx];
    let fr_bp = fr * 10_000.0;
    if fr_bp > cfg.d_max_funding_bp {
        return (None, "d_fund_blocked");
    }
    let bar_close = bars[idx].open_time_ms + HOUR_MS;
    let interval_h = causal_funding_interval_hours(funding_events, bar_close);
    if cfg.d_only_8h_funding && interval_h.map_or(true, |h| h < 7) {
        return (None, "d_interval_blocked");
    }

    let sl = cl - cfg.d_sl_atr * atr;
    let sl_pct = (cl - sl) / cl;
    if sl <= 0.0 || sl_pct < cfg.d_min_sl_pct || sl_pct > cfg.d_max_sl_pct {
        return (None, "d_sl_rejected");
    }

    let closes: Vec<f64> = bars[..=idx].iter().map(|b| b.close).collect();
    let ema_exit_px = ema_vec(&closes, cfg.d_ema_exit_period)[idx];
    let vol_ratio = qv / avg_qv;
    let int_h = interval_h.unwrap_or(8);

    (
        Some(SignalOrder {
            sleeve: "D".into(),
            symbol: symbol.into(),
            side: 1,
            limit_px: cl,
            sl_px: sl,
            tp_px: 0.0,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            expire_bars: 1,
            max_hold_bars: cfg.d_max_hold_hours,
            score: (-fr_bp) + vol_ratio,
            sl_pct,
            tp_pct: 0.0,
            signal_close: cl,
            atr24: atr,
            funding_rate: fr,
            reason: format!(
                "负费率轧空7d突破 · 费率{:+.2}bp ({}h) · 量比{:.2}x · EMA{}追踪",
                fr_bp, int_h, vol_ratio, cfg.d_ema_exit_period
            ),
            is_market_entry: true,
            ema_exit_px,
            risk_mult: 1.0,
            vol_ratio,
        }),
        "ok",
    )
}

/// Sleeve E (V3.7): New-Listing `0.5~14d` Dual-Regime Pocket Engine (`Track C` verified):
/// - `FC1_SpotW18` (Short): `18h <= age <= 168h`, `Has_BN_Spot`, settled `< bar_close` funding `>= 0bp`,
///   `close < prev 18h low`, `qv12 >= $5M`, Market entry + `2.5 ATR12` hard SL + `1.3R` limit TP + `24h` max hold.
/// - `FC2_Hi12Fm10` (Long): `12h <= age <= 336h`, settled `< bar_close` funding `<= -10bp`,
///   `close > prev 12h high`, `qv12 >= $5M`, Market entry + `2.4 ATR12` hard SL + `1.4R` limit TP + `24h` max hold.
#[allow(clippy::too_many_arguments)]
pub fn detect_sleeve_e(
    symbol: &str,
    asset_class: &str,
    onboard_ms: i64,
    has_bn_spot: bool,
    bars: &[Bar1h],
    ind: &SeriesIndicators,
    funding_events: &[(i64, f64)],
    idx: usize,
    cfg: &LimitOcoConfig,
) -> (Option<SignalOrder>, &'static str) {
    if asset_class != "crypto" || matches!(symbol, "BTCUSDT" | "ETHUSDT") {
        return (None, "non_crypto");
    }
    if bars.is_empty() || idx >= bars.len() {
        return (None, "warmup");
    }
    if ind.split_block[idx] {
        return (None, "split_block");
    }
    if onboard_ms <= 0 {
        return (None, "unknown_listing_ts");
    }
    let t_list = onboard_ms;
    let b_open = bars[idx].open_time_ms;
    let b_close = b_open + HOUR_MS;
    let age_h = (b_close - t_list) as f64 / (HOUR_MS as f64);
    let min_age = cfg.e_fc1_age_min_h.min(cfg.e_fc2_age_min_h);
    let max_age = cfg.e_fc1_age_max_h.max(cfg.e_fc2_age_max_h);
    if age_h < min_age || age_h > max_age {
        return (None, "not_new_listing");
    }

    let cl = bars[idx].close;
    let atr12 = atr12_simple_at(bars, idx);
    if cl <= 0.0 || atr12 <= 0.0 {
        return (None, "invalid_bar");
    }
    let qv12 = trailing_qv_sum_at(bars, idx, 12);
    let lf_opt = strict_last_funding_lt_close(b_open, funding_events);

    // Sub-regime 1: FC1_SpotW18 (Post-Listing VC/Airdrop Spot-Unlock Breakdown Short)
    if cfg.e_fc1_enabled
        && idx >= cfg.e_fc1_win_h
        && age_h >= cfg.e_fc1_age_min_h
        && age_h <= cfg.e_fc1_age_max_h
    {
        let mut prev_low = f64::INFINITY;
        for b in &bars[(idx - cfg.e_fc1_win_h)..idx] {
            if b.low < prev_low {
                prev_low = b.low;
            }
        }
        if prev_low.is_finite() && cl < prev_low {
            if cfg.e_fc1_req_spot && !has_bn_spot {
                return (None, "e_spot_blocked");
            }
            let min_fr = cfg.e_fc1_min_funding_bp / 10_000.0;
            let Some(lf) = lf_opt.filter(|v| v.is_finite() && *v >= min_fr - 1e-12) else {
                return (None, "e_fund_blocked");
            };
            if qv12 < cfg.e_min_qv12_usd {
                return (None, "e_qv_blocked");
            }
            let sl_dist = (cfg.e_fc1_sl_atr * atr12) / cl;
            if sl_dist < cfg.e_min_sl_pct || sl_dist > cfg.e_max_sl_pct {
                return (None, "e_sl_rejected");
            }
            let tp_dist = sl_dist * cfg.e_fc1_tp_rr;
            let tp_px = cl * (1.0 - tp_dist);
            if tp_px <= 0.0 {
                return (None, "e_sl_rejected");
            }
            let score = (prev_low - cl) / atr12 + lf * 1000.0;
            return (
                Some(SignalOrder {
                    sleeve: "E".into(),
                    symbol: symbol.into(),
                    side: -1,
                    limit_px: cl,
                    sl_px: cl * (1.0 + sl_dist),
                    tp_px,
                    tp2_px: 0.0,
                    tp1_frac: 1.0,
                    expire_bars: 1,
                    max_hold_bars: cfg.e_max_hold_hours,
                    score,
                    sl_pct: sl_dist,
                    tp_pct: tp_dist,
                    signal_close: cl,
                    atr24: atr12,
                    funding_rate: lf,
                    reason: format!(
                        "新币FC1现货解锁破{}h低 · 上线{:.0}h · 费率{:+.2}bp · 12h额${:.1}M ({:.1}ATR12/{:.1}R/24h)",
                        cfg.e_fc1_win_h,
                        age_h,
                        lf * 10_000.0,
                        qv12 / 1e6,
                        cfg.e_fc1_sl_atr,
                        cfg.e_fc1_tp_rr
                    ),
                    is_market_entry: true,
                    ema_exit_px: 0.0,
                    risk_mult: 1.0,
                    vol_ratio: 0.0,
                }),
                "ok",
            );
        }
    }

    // Sub-regime 2: FC2_Hi12Fm10 (New-Listing Deep-Negative-Funding Crowded-Short Squeeze Long)
    if cfg.e_fc2_enabled
        && idx >= cfg.e_fc2_win_h
        && age_h >= cfg.e_fc2_age_min_h
        && age_h <= cfg.e_fc2_age_max_h
    {
        let mut prev_hi = f64::NEG_INFINITY;
        for b in &bars[(idx - cfg.e_fc2_win_h)..idx] {
            if b.high > prev_hi {
                prev_hi = b.high;
            }
        }
        if prev_hi.is_finite() && cl > prev_hi {
            let max_fr = cfg.e_fc2_max_funding_bp / 10_000.0;
            let Some(lf) = lf_opt.filter(|v| v.is_finite() && *v <= max_fr + 1e-12) else {
                return (None, "e_fund_blocked");
            };
            if qv12 < cfg.e_min_qv12_usd {
                return (None, "e_qv_blocked");
            }
            let sl_dist = (cfg.e_fc2_sl_atr * atr12) / cl;
            if sl_dist < cfg.e_min_sl_pct || sl_dist > cfg.e_max_sl_pct {
                return (None, "e_sl_rejected");
            }
            let tp_dist = sl_dist * cfg.e_fc2_tp_rr;
            let sl_px = cl * (1.0 - sl_dist);
            if sl_px <= 0.0 {
                return (None, "e_sl_rejected");
            }
            let score = -lf * 10_000.0 + (cl - prev_hi) / atr12;
            return (
                Some(SignalOrder {
                    sleeve: "E".into(),
                    symbol: symbol.into(),
                    side: 1,
                    limit_px: cl,
                    sl_px,
                    tp_px: cl * (1.0 + tp_dist),
                    tp2_px: 0.0,
                    tp1_frac: 1.0,
                    expire_bars: 1,
                    max_hold_bars: cfg.e_max_hold_hours,
                    score,
                    sl_pct: sl_dist,
                    tp_pct: tp_dist,
                    signal_close: cl,
                    atr24: atr12,
                    funding_rate: lf,
                    reason: format!(
                        "新币FC2深负费率破{}h高轧空 · 上线{:.0}h · 费率{:+.2}bp · 12h额${:.1}M ({:.1}ATR12/{:.1}R/24h)",
                        cfg.e_fc2_win_h,
                        age_h,
                        lf * 10_000.0,
                        qv12 / 1e6,
                        cfg.e_fc2_sl_atr,
                        cfg.e_fc2_tp_rr
                    ),
                    is_market_entry: true,
                    ema_exit_px: 0.0,
                    risk_mult: 1.0,
                    vol_ratio: 0.0,
                }),
                "ok",
            );
        }
    }

    (None, "no_break")
}

