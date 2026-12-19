//! Shared strictly-causal bar slicing, Top-80/Top-150 universe ranking, preview/radar updates, and funnel counters.

use crate::limitoco::signals::{build_candidate_radar_with_meta, compute_indicators, SeriesIndicators};
use crate::limitoco::{
    Bar1h, BtcRegime, LimitOcoConfig, LimitOcoState, UniversePreviewRow, COMMODITY_SYMBOLS,
};
use std::collections::HashMap;

pub(super) type SlicedSeries<'a> = HashMap<String, (&'a [Bar1h], SeriesIndicators, usize)>;

pub(super) struct RankedUniverse {
    pub scored: Vec<(f64, String)>,
    pub top_liquid: Vec<String>,
    pub top_d_crypto: Vec<String>,
}

/// Strictly slice each symbol's bars up to `bar_ts` and compute causal indicators.
pub(super) fn prepare_closed_series<'a>(
    bar_ts: i64,
    bars_by_sym: &'a HashMap<String, Vec<Bar1h>>,
    funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
    cfg: &LimitOcoConfig,
) -> SlicedSeries<'a> {
    let mut sliced: SlicedSeries<'a> = HashMap::new();
    for (sym, bars) in bars_by_sym {
        if let Some(idx) = bars.iter().rposition(|b| b.open_time_ms == bar_ts) {
            let prefix = &bars[..=idx];
            let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
            let ind = compute_indicators(prefix, fev, cfg.split_jump_pct, cfg.split_block_hours);
            sliced.insert(sym.clone(), (prefix, ind, idx));
        }
    }
    sliced
}

/// Rank Top-80 (A/B/C) and Top-150 crypto excl. BTC/ETH (D) universes deterministically.
pub(super) fn rank_universe(
    sliced: &SlicedSeries<'_>,
    asset_class_by_sym: &HashMap<String, String>,
    cfg: &LimitOcoConfig,
) -> RankedUniverse {
    let mut scored: Vec<(f64, String)> = Vec::new();
    let mut scored_d: Vec<(f64, String)> = Vec::new();
    for (sym, (_, ind, idx)) in sliced {
        if *idx >= 340 && !ind.split_block[*idx] {
            let dqv7 = ind.avg_daily_qv7[*idx];
            if dqv7 >= cfg.min_daily_vol_usd {
                scored.push((dqv7, sym.clone()));
            }
            let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
            if cls == "crypto"
                && !matches!(sym.as_str(), "BTCUSDT" | "ETHUSDT")
                && dqv7 >= cfg.d_min_daily_vol_usd
            {
                scored_d.push((dqv7, sym.clone()));
            }
        }
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
    scored_d.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
    let top_liquid = scored.iter().take(cfg.top_n_liquid).map(|x| x.1.clone()).collect();
    let top_d_crypto = scored_d.iter().take(cfg.d_top_n_liquid).map(|x| x.1.clone()).collect();
    RankedUniverse {
        scored,
        top_liquid,
        top_d_crypto,
    }
}

impl LimitOcoState {
    /// Update `universe.top80_preview`, `universe.radar`, and `funnel.bars_scanned` (shared by Shadow & Live).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_universe_preview_and_radar(
        &mut self,
        ranked: &RankedUniverse,
        sliced: &SlicedSeries<'_>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_class_by_sym: &HashMap<String, String>,
        btc_ctx: &BtcRegime,
        bar_close_ms: i64,
    ) {
        let mut preview = Vec::new();
        for (dqv7, sym) in ranked.scored.iter().take(24) {
            if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                let cl = s_bars[*idx].close;
                let prev24 = s_bars[idx.saturating_sub(24)].close;
                let ret24 = if prev24 > 0.0 { (cl / prev24 - 1.0) * 100.0 } else { 0.0 };
                let is_comm = asset_class_by_sym.get(sym).map(|s| s == "commodity").unwrap_or(false)
                    || COMMODITY_SYMBOLS.contains(&sym.as_str());
                preview.push(UniversePreviewRow {
                    symbol: sym.clone(),
                    daily_qv7_m: (dqv7 / 1e6 * 10.0).round() / 10.0,
                    price: cl,
                    ret24h: (ret24 * 100.0).round() / 100.0,
                    funding_bp: (ind.last_funding[*idx] * 10_000.0 * 100.0).round() / 100.0,
                    is_commodity: is_comm,
                });
            }
        }
        let (radar, radar_ready, radar_near) = build_candidate_radar_with_meta(
            &ranked.top_liquid,
            &ranked.top_d_crypto,
            sliced,
            funding_by_sym,
            btc_ctx,
            &self.config,
            &self.positions,
            &self.pending,
            &self.cooldowns,
            &self.onboard_by_sym,
            &self.spot_syms,
            asset_class_by_sym,
            bar_close_ms,
        );
        self.universe.liquid_count = ranked.top_liquid.len();
        self.universe.top80_preview = preview;
        self.universe.radar = radar;
        self.universe.radar_ready_count = radar_ready;
        self.universe.radar_near_count = radar_near;
        self.funnel.bars_scanned += ranked.top_liquid.len().max(ranked.top_d_crypto.len()) as u64;
    }

    pub(super) fn record_funnel_tag(&mut self, sleeve: &str, tag: &str) {
        match (sleeve, tag) {
            ("A", "a_vol_blocked") => { self.funnel.a_raw_cross += 1; self.funnel.a_vol_blocked += 1; }
            ("A", "a_btc_blocked") => { self.funnel.a_raw_cross += 1; self.funnel.a_btc_blocked += 1; }
            ("A", "a_crash_blocked") => { self.funnel.a_raw_cross += 1; self.funnel.a_crash_blocked += 1; }
            ("A", "a_fund_blocked") => { self.funnel.a_raw_cross += 1; self.funnel.a_fund_blocked += 1; }
            ("A", "a_sl_rejected") => { self.funnel.a_raw_cross += 1; self.funnel.a_sl_rejected += 1; }
            ("A", "ok") => { self.funnel.a_raw_cross += 1; }
            ("B", "b_surge_blocked") => { self.funnel.b_raw_rip += 1; self.funnel.b_surge_blocked += 1; }
            ("B", "b_rsi_blocked") => { self.funnel.b_raw_rip += 1; self.funnel.b_rsi_blocked += 1; }
            ("B", "b_fund_blocked") => { self.funnel.b_raw_rip += 1; self.funnel.b_fund_blocked += 1; }
            ("B", "b_sl_rejected") => { self.funnel.b_raw_rip += 1; self.funnel.b_sl_rejected += 1; }
            ("B", "ok") => { self.funnel.b_raw_rip += 1; }
            ("C", "c_rsi_blocked") => { self.funnel.c_raw_panic += 1; self.funnel.c_rsi_blocked += 1; }
            ("C", "c_fund_blocked") => { self.funnel.c_raw_panic += 1; self.funnel.c_fund_blocked += 1; }
            ("C", "c_sl_rejected") => { self.funnel.c_raw_panic += 1; self.funnel.c_sl_rejected += 1; }
            ("C", "ok") => { self.funnel.c_raw_panic += 1; }
            ("D", "d_vol_blocked") => { self.funnel.d_raw_breakout += 1; self.funnel.d_vol_blocked += 1; }
            ("D", "d_trend_blocked") => { self.funnel.d_raw_breakout += 1; self.funnel.d_trend_blocked += 1; }
            ("D", "d_fund_blocked") => { self.funnel.d_raw_breakout += 1; self.funnel.d_fund_blocked += 1; }
            ("D", "d_interval_blocked") => { self.funnel.d_raw_breakout += 1; self.funnel.d_interval_blocked += 1; }
            ("D", "d_sl_rejected") => { self.funnel.d_raw_breakout += 1; self.funnel.d_sl_rejected += 1; }
            ("D", "ok") => { self.funnel.d_raw_breakout += 1; }
            ("E", "e_spot_blocked") => { self.funnel.e_raw_break += 1; self.funnel.e_spot_blocked += 1; }
            ("E", "e_fund_blocked") => { self.funnel.e_raw_break += 1; self.funnel.e_fund_blocked += 1; }
            ("E", "e_qv_blocked") => { self.funnel.e_raw_break += 1; self.funnel.e_qv_blocked += 1; }
            ("E", "e_sl_rejected") => { self.funnel.e_raw_break += 1; self.funnel.e_sl_rejected += 1; }
            ("E", "ok") => { self.funnel.e_raw_break += 1; }
            _ => {}
        }
    }
}
