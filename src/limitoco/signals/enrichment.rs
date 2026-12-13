//! Strictly causal OI & 5m Taker Long/Short ratio parsing, V3.3 SNIPER_4F, and V3.2 OI rules.

use crate::limitoco::{
    Bar1h, LimitOcoConfig, OiMetricsSnapshot, SignalOrder, TakerLsSnapshot, HOUR_MS,
};

/// Compute strictly closed-bar rolling 24h USD quote volume ending at `bar_ts` inclusive.
pub(crate) fn closed_qv24_usd(bars: &[Bar1h], bar_ts: i64) -> f64 {
    let Some(idx) = bars.iter().rposition(|b| b.open_time_ms == bar_ts) else {
        return 0.0;
    };
    let start = idx.saturating_sub(23);
    bars[start..=idx].iter().map(|b| b.quote_volume).sum()
}

/// Parse `(timestamp_ms, sum_open_interest, sum_open_interest_value)` rows into a strictly causal
/// snapshot at `<= bar_close_ms - 5m` (matching backtest `t + 55min` & `taker_ls` cutoff),
/// requiring at most 2h staleness and 2h tolerance around `t - 6h`.
pub(crate) fn parse_oi_hist_snapshot(
    rows: &[(i64, f64, f64)],
    bar_close_ms: i64,
    qv24_usd: f64,
) -> Option<OiMetricsSnapshot> {
    if rows.is_empty() {
        return None;
    }
    let cutoff_ms = bar_close_ms - 5 * 60_000;
    let mut sorted = rows.to_vec();
    sorted.sort_by_key(|r| r.0);

    // Strictly <= bar_close_ms - 5m and within 2h staleness (never forward-fill multi-day stale OI).
    let pos_now = sorted.partition_point(|r| r.0 <= cutoff_ms);
    if pos_now == 0 {
        return None;
    }
    let r_now = sorted[pos_now - 1];
    if cutoff_ms - r_now.0 > 2 * HOUR_MS {
        return None;
    }

    let target_6h = r_now.0 - 6 * HOUR_MS;
    let pos_6h = sorted.partition_point(|r| r.0 <= target_6h);
    let oi_chg6 = if pos_6h > 0 {
        let r_6h = sorted[pos_6h - 1];
        if target_6h - r_6h.0 <= 2 * HOUR_MS
            && r_6h.1.is_finite()
            && r_6h.1 > 1e-12
            && r_now.1.is_finite()
            && r_now.1 > 0.0
        {
            Some(r_now.1 / r_6h.1 - 1.0)
        } else {
            None
        }
    } else {
        None
    };

    let oi_usd = (r_now.2.is_finite() && r_now.2 > 0.0).then_some(r_now.2);
    let oi_to_vol24 = match oi_usd {
        Some(v) if qv24_usd.is_finite() && qv24_usd > 1e4 => Some(v / qv24_usd),
        _ => None,
    };

    Some(OiMetricsSnapshot {
        oi_chg6,
        oi_to_vol24,
        oi_usd,
    })
}

/// Parse `(timestamp_ms, buy_sell_ratio)` rows from `/futures/data/takerlongshortRatio?period=5m`
/// into a strictly causal snapshot at `<= bar_close_ms - 5m` (within 2h staleness).
pub(crate) fn parse_taker_ls_snapshot(
    rows: &[(i64, f64)],
    bar_close_ms: i64,
    latency_ms: u64,
) -> Option<TakerLsSnapshot> {
    if rows.is_empty() {
        return None;
    }
    let cutoff_ms = bar_close_ms - 5 * 60_000;
    let mut sorted = rows.to_vec();
    sorted.sort_by_key(|r| r.0);

    let pos = sorted.partition_point(|r| r.0 <= cutoff_ms);
    if pos == 0 {
        return None;
    }
    let (ts, ratio) = sorted[pos - 1];
    if cutoff_ms - ts > 2 * HOUR_MS || !ratio.is_finite() || ratio <= 0.0 {
        return None;
    }
    Some(TakerLsSnapshot {
        buy_sell_ratio: ratio,
        timestamp_ms: ts,
        latency_ms,
    })
}

/// Apply verified V3.3 `SNIPER_4F` 4-factor strictly causal asymmetric risk scaling to Sleeve A Shorts:
///   1) `oi_chg6 < a_sniper_oi_drop_pct` (-2%): `× a_sniper_oi_boost` (1.40x)
///   2) `taker_ls > a_sniper_taker_ls_max` (1.15, `<= bar_close - 5m`): `× a_sniper_penalty_mult` (0.50x)
///   3) `vol_ratio < a_sniper_vol_cut` (2.50x): `× a_sniper_penalty_mult` (0.50x)
///   4) `oi_to_vol24 < a_sniper_min_oiv` (0.15): `× a_sniper_penalty_mult` (0.50x)
/// Product clamped to `[a_sniper_min_mult, a_sniper_max_mult]` (`[0.20, 1.40]`).
/// Missing OI or taker_ls fields fail open (`1.0x` for that factor).
/// Returns a structured telemetry log line for every Sleeve A Short candidate when enabled.
pub(crate) fn apply_a_sniper_4f(
    cfg: &LimitOcoConfig,
    sig: &mut SignalOrder,
    oi_snap: Option<&OiMetricsSnapshot>,
    taker_snap: Option<&TakerLsSnapshot>,
    bar_close_ms: i64,
) -> Option<String> {
    if sig.sleeve != "A" || sig.side != -1 || !cfg.a_sniper_enabled {
        return None;
    }

    let oi_chg6 = oi_snap.and_then(|s| s.oi_chg6).filter(|v| v.is_finite());
    let oiv = oi_snap.and_then(|s| s.oi_to_vol24).filter(|v| v.is_finite());
    let taker_ls = taker_snap.map(|s| s.buy_sell_ratio).filter(|v| v.is_finite() && *v > 0.0);
    let vol_ratio = if sig.vol_ratio.is_finite() && sig.vol_ratio > 0.0 {
        sig.vol_ratio
    } else {
        sig.score
    };

    let mut mult = 1.0f64;
    let mut tags: Vec<&'static str> = Vec::new();
    if let Some(c6) = oi_chg6 {
        if c6 < cfg.a_sniper_oi_drop_pct {
            mult *= cfg.a_sniper_oi_boost;
            tags.push("OI6h↓加权");
        }
    }
    if let Some(tls) = taker_ls {
        if tls > cfg.a_sniper_taker_ls_max {
            mult *= cfg.a_sniper_penalty_mult;
            tags.push("买盘强降权");
        }
    }
    if cfg.a_sniper_vol_cut > 0.0 && vol_ratio.is_finite() && vol_ratio > 0.0 && vol_ratio < cfg.a_sniper_vol_cut {
        mult *= cfg.a_sniper_penalty_mult;
        tags.push("弱量降权");
    }
    if cfg.a_sniper_min_oiv > 0.0 {
        if let Some(v) = oiv {
            if v < cfg.a_sniper_min_oiv {
                mult *= cfg.a_sniper_penalty_mult;
                tags.push("低OI/V降权");
            }
        }
    }

    let clamped = mult.clamp(cfg.a_sniper_min_mult, cfg.a_sniper_max_mult);
    let oi6_str = oi_chg6.map_or_else(|| "NA".into(), |v| format!("{:+.1}%", v * 100.0));
    let oiv_str = oiv.map_or_else(|| "NA".into(), |v| format!("{v:.2}"));
    let tkr_str = match taker_snap {
        Some(ts) => {
            let lag_m = ((bar_close_ms - ts.timestamp_ms) / 60_000).max(0);
            format!("{:.2}(lag{}m/{}ms)", ts.buy_sell_ratio, lag_m, ts.latency_ms)
        }
        None => "NA(fail-open)".into(),
    };
    let tag_str = if tags.is_empty() {
        "基准1.00x".to_string()
    } else {
        tags.join("+")
    };

    if cfg.a_sniper_shadow_only {
        sig.reason = format!("{} · SNIPER4F[影子{:.2}x]", sig.reason, clamped);
        Some(format!(
            "[A] {} SNIPER_4F[影子] 建议 {:.2}x (未改实盘1.00x) · OI6h={} · TkrLS={} · Vol={:.2}x · OI/V={} ({})",
            sig.symbol, clamped, oi6_str, tkr_str, vol_ratio, oiv_str, tag_str
        ))
    } else if sig.risk_mult <= 0.0 {
        // Never promote an explicitly skipped (<= 0.0) signal back up to `a_sniper_min_mult`.
        sig.risk_mult = 0.0;
        Some(format!(
            "[A] {} SNIPER_4F 保留零风险跳过 · OI6h={} · TkrLS={} · Vol={:.2}x · OI/V={} ({})",
            sig.symbol, oi6_str, tkr_str, vol_ratio, oiv_str, tag_str
        ))
    } else {
        sig.risk_mult = (sig.risk_mult * clamped).clamp(cfg.a_sniper_min_mult, cfg.a_sniper_max_mult);
        sig.reason = format!("{} · SNIPER4F {:.2}x", sig.reason, sig.risk_mult);
        Some(format!(
            "[A] {} SNIPER_4F 仓位权重 {:.2}x · OI6h={} · TkrLS={} · Vol={:.2}x · OI/V={} ({})",
            sig.symbol, sig.risk_mult, oi6_str, tkr_str, vol_ratio, oiv_str, tag_str
        ))
    }
}

/// Apply verified V3.2 OI rules to a candidate `SignalOrder` (fail-open if snapshot is unavailable):
/// - Sleeve B: if `oi_chg6 > cfg.b_oi_surge_chg6_pct`, scale `sig.risk_mult` to `cfg.b_oi_surge_risk_mult`.
/// - Sleeve D: if `oi_to_vol24 < cfg.d_min_oi_to_vol24`, reject with `Err("d_oi_blocked")`.
pub(crate) fn apply_oi_filter_and_scale(
    cfg: &LimitOcoConfig,
    sig: &mut SignalOrder,
    snap: Option<&OiMetricsSnapshot>,
) -> Result<Option<String>, &'static str> {
    if sig.sleeve == "B" && cfg.b_oi_surge_chg6_pct > 0.0 {
        if let Some(chg6) = snap.and_then(|s| s.oi_chg6) {
            if chg6.is_finite() && chg6 > cfg.b_oi_surge_chg6_pct {
                sig.risk_mult = cfg.b_oi_surge_risk_mult;
                sig.reason = format!(
                    "{} · 6hOI {:+.1}%→{:.2}x",
                    sig.reason,
                    chg6 * 100.0,
                    cfg.b_oi_surge_risk_mult
                );
                return Ok(Some(format!(
                    "[B] {} 6h 币本位 OI 暴增 {:+.1}% (> +{:.1}%)，单笔风险自动缩减至 {:.2}x",
                    sig.symbol,
                    chg6 * 100.0,
                    cfg.b_oi_surge_chg6_pct * 100.0,
                    cfg.b_oi_surge_risk_mult
                )));
            }
        }
    }
    if sig.sleeve == "D" && cfg.d_min_oi_to_vol24 > 0.0 {
        if let Some(oiv) = snap.and_then(|s| s.oi_to_vol24) {
            if oiv.is_finite() && oiv < cfg.d_min_oi_to_vol24 {
                return Err("d_oi_blocked");
            }
            if oiv.is_finite() {
                sig.reason = format!("{} · OI/Vol {:.2}", sig.reason, oiv);
            }
        }
    }
    Ok(None)
}

