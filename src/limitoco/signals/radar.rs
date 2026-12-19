//! Candidate radar snapshot builder for Sleeves A / B / C / D / E.

use super::indicators::{
    atr12_simple_at, causal_funding_interval_hours, strict_last_funding_lt_close,
    trailing_qv_sum_at, SeriesIndicators,
};
use crate::limitoco::{Bar1h, BtcRegime, CandidateRadarRow, LimitOcoConfig, HOUR_MS};

/// Build the Top-N candidate radar snapshot for Sleeve A (within 3% of 7d breakout),
/// Sleeve B (bear bounce `>= +3%` over 72h approaching `+6%` & `RSI2 >= cfg.b_rsi2_min`),
/// Sleeve C (G6 panic cascade reversal), and Sleeve D (negative-funding squeeze within 5% of 7d high).
/// Returns `(rows, ready_count, near_count)`.
/// Backwards-compatible 10-argument radar wrapper (used by existing unit tests without listing metadata).
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_candidate_radar(
    top_liquid: &[String],
    top_d_crypto: &[String],
    sliced: &std::collections::HashMap<String, (&[Bar1h], SeriesIndicators, usize)>,
    funding_by_sym: &std::collections::HashMap<String, Vec<(i64, f64)>>,
    btc: &BtcRegime,
    cfg: &LimitOcoConfig,
    open_syms: &std::collections::BTreeMap<String, crate::limitoco::OpenPosition>,
    pend_syms: &std::collections::BTreeMap<String, crate::limitoco::PendingOrder>,
    cooldowns: &std::collections::BTreeMap<String, i64>,
    bar_close_ms: i64,
) -> (Vec<CandidateRadarRow>, usize, usize) {
    let empty_ob = std::collections::HashMap::new();
    let empty_sp = std::collections::HashSet::new();
    let empty_cls = std::collections::HashMap::new();
    build_candidate_radar_with_meta(
        top_liquid,
        top_d_crypto,
        sliced,
        funding_by_sym,
        btc,
        cfg,
        open_syms,
        pend_syms,
        cooldowns,
        &empty_ob,
        &empty_sp,
        &empty_cls,
        bar_close_ms,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_candidate_radar_with_meta(
    top_liquid: &[String],
    top_d_crypto: &[String],
    sliced: &std::collections::HashMap<String, (&[Bar1h], SeriesIndicators, usize)>,
    funding_by_sym: &std::collections::HashMap<String, Vec<(i64, f64)>>,
    btc: &BtcRegime,
    cfg: &LimitOcoConfig,
    open_syms: &std::collections::BTreeMap<String, crate::limitoco::OpenPosition>,
    pend_syms: &std::collections::BTreeMap<String, crate::limitoco::PendingOrder>,
    cooldowns: &std::collections::BTreeMap<String, i64>,
    onboard_by_sym: &std::collections::HashMap<String, i64>,
    spot_syms: &std::collections::HashSet<String>,
    asset_class_by_sym: &std::collections::HashMap<String, String>,
    bar_close_ms: i64,
) -> (Vec<CandidateRadarRow>, usize, usize) {
    const A_LOOKBACK: usize = 168;
    const A_GAP_MAX_PCT: f64 = 3.0;
    const B_RET72_WATCH: f64 = 0.03;

    let mut rows: Vec<CandidateRadarRow> = Vec::new();
    let has_open_c = open_syms.values().any(|p| p.sleeve == "C");
    let b_cb_mutex_active = cfg.b_paused_by_cb_mutex(has_open_c, btc.crash_guard_active);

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
                    } else if vol_ratio < cfg.a_long_vol_mult {
                        ("blocked", format!("量比<{:.2}x", cfg.a_long_vol_mult))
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
                    } else if b_cb_mutex_active {
                        ("blocked", "CB暴跌互斥".to_string())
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

    // 4. Sleeve D (V3.0 Negative-Funding Short-Squeeze Breakout Long on Top-150 crypto; V3.6 SL≤8% & BTC bear scale)
    if cfg.enabled_d {
        const D_GAP_MAX_PCT: f64 = 5.0;
        let d_regime_scale = cfg.d_regime_risk_scale(btc.ema168, btc.ema336);
        for sym in top_d_crypto {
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
            if cl <= 0.0 || atr <= 0.0 || avg_qv <= 0.0 || cl <= ind.ema168[i] {
                continue;
            }
            let fr = ind.last_funding[i];
            let fr_bp = (fr * 10_000.0 * 100.0).round() / 100.0;
            if fr_bp > cfg.d_max_funding_bp {
                continue;
            }
            let mut prev_hi = f64::NEG_INFINITY;
            for b in &bars[(i - A_LOOKBACK)..i] {
                if b.high > prev_hi {
                    prev_hi = b.high;
                }
            }
            if !prev_hi.is_finite() || prev_hi <= 0.0 {
                continue;
            }
            let gap_pct = (prev_hi - cl) / cl * 100.0;
            if gap_pct > D_GAP_MAX_PCT {
                continue;
            }
            let vol_ratio = bars[i].quote_volume / avg_qv;
            let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
            let interval_h = causal_funding_interval_hours(fev, bar_close_ms);
            let sl = cl - cfg.d_sl_atr * atr;
            let sl_pct = (cl - sl) / cl;
            let sl_ok = sl > 0.0 && sl_pct >= cfg.d_min_sl_pct && sl_pct <= cfg.d_max_sl_pct;
            let d_cd = cooldowns.get(&format!("D:{sym}")).copied().unwrap_or(0) > bar_close_ms;
            let (status, blocker) = if d_regime_scale <= 0.0 {
                ("blocked", "BTC空头停开".to_string())
            } else if d_cd {
                ("blocked", "冷却中".to_string())
            } else if cfg.d_only_8h_funding && interval_h.map_or(true, |h| h < 7) {
                ("blocked", format!("非8h结算({}h)", interval_h.unwrap_or(0)))
            } else if !sl_ok {
                if sl_pct > cfg.d_max_sl_pct {
                    ("blocked", format!("SL{:.1}%>{:.0}%", sl_pct * 100.0, cfg.d_max_sl_pct * 100.0))
                } else {
                    ("blocked", "SL超限".to_string())
                }
            } else if gap_pct > 0.0 {
                ("near", "待破7d高".to_string())
            } else if vol_ratio < cfg.d_vol_mult {
                ("blocked", format!("量比<{:.1}x", cfg.d_vol_mult))
            } else if d_regime_scale < 1.0 - 1e-9 {
                ("ready", format!("达标(空头{:.1}x)", d_regime_scale))
            } else {
                ("ready", "已达标".to_string())
            };
            let metric_label = if gap_pct > 0.0 {
                format!("距7d高 {:.1}% · 量比 {:.1}x", gap_pct, vol_ratio)
            } else {
                format!("已破7d高 · 量比 {:.1}x", vol_ratio)
            };
            rows.push(CandidateRadarRow {
                sleeve: "D".into(),
                symbol: sym.clone(),
                side: 1,
                price: cl,
                trigger_px: prev_hi,
                gap_pct: (gap_pct * 100.0).round() / 100.0,
                metric_label,
                funding_bp: fr_bp,
                status: status.into(),
                blocker,
            });
        }
    }

    // 5. Sleeve E (V3.7 New-Listing 0.5~14d Dual-Regime FC1 Short & FC2 Squeeze Long)
    if cfg.enabled_e {
        const E_GAP_MAX_PCT: f64 = 4.0;
        let min_age = cfg.e_fc1_age_min_h.min(cfg.e_fc2_age_min_h);
        let max_age = cfg.e_fc1_age_max_h.max(cfg.e_fc2_age_max_h);
        for (sym, (bars, ind, idx)) in sliced {
            if matches!(sym.as_str(), "BTCUSDT" | "ETHUSDT")
                || open_syms.contains_key(sym)
                || pend_syms.contains_key(sym)
            {
                continue;
            }
            let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
            if cls != "crypto" {
                continue;
            }
            let i = *idx;
            if bars.is_empty() || i >= bars.len() || ind.split_block[i] {
                continue;
            }
            let Some(&t_list) = onboard_by_sym.get(sym).filter(|&&v| v > 0) else {
                continue;
            };
            let age_h = (bar_close_ms - t_list) as f64 / (HOUR_MS as f64);
            if age_h < min_age || age_h > max_age {
                continue;
            }
            let cl = bars[i].close;
            let atr12 = atr12_simple_at(bars, i);
            let qv12 = trailing_qv_sum_at(bars, i, 12);
            if cl <= 0.0 || atr12 <= 0.0 || qv12 < cfg.e_min_qv12_usd * 0.5 {
                continue;
            }
            let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
            let lf_opt = strict_last_funding_lt_close(bars[i].open_time_ms, fev);
            let fr_bp = lf_opt.map(|r| (r * 10_000.0 * 100.0).round() / 100.0).unwrap_or(0.0);
            let e_cd = cooldowns.get(&format!("E:{sym}")).copied().unwrap_or(0) > bar_close_ms;
            let has_spot = spot_syms.contains(sym);

            // FC1 radar watch (short breakdown of 18h low)
            if cfg.e_fc1_enabled
                && i >= cfg.e_fc1_win_h
                && age_h >= cfg.e_fc1_age_min_h
                && age_h <= cfg.e_fc1_age_max_h
            {
                let mut prev_lo = f64::INFINITY;
                for b in &bars[(i - cfg.e_fc1_win_h)..i] {
                    if b.low < prev_lo {
                        prev_lo = b.low;
                    }
                }
                if prev_lo.is_finite() && prev_lo > 0.0 {
                    let gap_pct = (cl - prev_lo) / cl * 100.0;
                    if gap_pct <= E_GAP_MAX_PCT {
                        let sl_dist = (cfg.e_fc1_sl_atr * atr12) / cl;
                        let sl_ok = sl_dist >= cfg.e_min_sl_pct && sl_dist <= cfg.e_max_sl_pct;
                        let fr_ok = lf_opt.map_or(false, |r| r >= cfg.e_fc1_min_funding_bp / 10_000.0 - 1e-12);
                        let (status, blocker) = if e_cd {
                            ("blocked", "冷却中".to_string())
                        } else if cfg.e_fc1_req_spot && !has_spot {
                            ("blocked", "无币安现货".to_string())
                        } else if !fr_ok {
                            ("blocked", format!("费率<{:.0}bp", cfg.e_fc1_min_funding_bp))
                        } else if qv12 < cfg.e_min_qv12_usd {
                            ("blocked", format!("12h额${:.1}M", qv12 / 1e6))
                        } else if !sl_ok {
                            ("blocked", "SL超限".to_string())
                        } else if gap_pct >= 0.0 {
                            ("near", format!("待破{}h低", cfg.e_fc1_win_h))
                        } else if cfg.e_shadow_only {
                            ("ready", "达标(影子观察)".to_string())
                        } else {
                            ("ready", "FC1已达标".to_string())
                        };
                        rows.push(CandidateRadarRow {
                            sleeve: "E".into(),
                            symbol: sym.clone(),
                            side: -1,
                            price: cl,
                            trigger_px: prev_lo,
                            gap_pct: (gap_pct.max(0.0) * 100.0).round() / 100.0,
                            metric_label: format!("新币{:.0}h · FC1破{}h低 · 12h${:.1}M", age_h, cfg.e_fc1_win_h, qv12 / 1e6),
                            funding_bp: fr_bp,
                            status: status.into(),
                            blocker,
                        });
                    }
                }
            }

            // FC2 radar watch (long breakout of 12h high under deep negative funding)
            if cfg.e_fc2_enabled
                && i >= cfg.e_fc2_win_h
                && age_h >= cfg.e_fc2_age_min_h
                && age_h <= cfg.e_fc2_age_max_h
                && fr_bp <= cfg.e_fc2_max_funding_bp * 0.5
            {
                let mut prev_hi = f64::NEG_INFINITY;
                for b in &bars[(i - cfg.e_fc2_win_h)..i] {
                    if b.high > prev_hi {
                        prev_hi = b.high;
                    }
                }
                if prev_hi.is_finite() && prev_hi > 0.0 {
                    let gap_pct = (prev_hi - cl) / cl * 100.0;
                    if gap_pct <= E_GAP_MAX_PCT {
                        let sl_dist = (cfg.e_fc2_sl_atr * atr12) / cl;
                        let sl_ok = sl_dist >= cfg.e_min_sl_pct && sl_dist <= cfg.e_max_sl_pct;
                        let fr_ok = lf_opt.map_or(false, |r| r <= cfg.e_fc2_max_funding_bp / 10_000.0 + 1e-12);
                        let (status, blocker) = if e_cd {
                            ("blocked", "冷却中".to_string())
                        } else if !fr_ok {
                            ("blocked", format!("费率>{:.0}bp", cfg.e_fc2_max_funding_bp))
                        } else if qv12 < cfg.e_min_qv12_usd {
                            ("blocked", format!("12h额${:.1}M", qv12 / 1e6))
                        } else if !sl_ok {
                            ("blocked", "SL超限".to_string())
                        } else if gap_pct >= 0.0 {
                            ("near", format!("待破{}h高", cfg.e_fc2_win_h))
                        } else if cfg.e_shadow_only {
                            ("ready", "达标(影子观察)".to_string())
                        } else {
                            ("ready", "FC2已达标".to_string())
                        };
                        rows.push(CandidateRadarRow {
                            sleeve: "E".into(),
                            symbol: sym.clone(),
                            side: 1,
                            price: cl,
                            trigger_px: prev_hi,
                            gap_pct: (gap_pct.max(0.0) * 100.0).round() / 100.0,
                            metric_label: format!("新币{:.0}h · FC2破{}h高 · 12h${:.1}M", age_h, cfg.e_fc2_win_h, qv12 / 1e6),
                            funding_bp: fr_bp,
                            status: status.into(),
                            blocker,
                        });
                    }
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
    rows.truncate(20);

    (rows, ready_count, near_count)
}

