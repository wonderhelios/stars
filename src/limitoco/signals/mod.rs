//! Contract classification, strictly causal indicators, Sleeve A/B/C/D detectors, candidate radar, and OI/Taker enrichment.

mod detectors;
mod enrichment;
mod indicators;
mod radar;

pub use detectors::{detect_sleeve_a, detect_sleeve_b, detect_sleeve_c, detect_sleeve_d, detect_sleeve_e};
pub(crate) use enrichment::{
    apply_a_sniper_4f, apply_oi_filter_and_scale, closed_qv24_usd, parse_oi_hist_snapshot,
    parse_taker_ls_snapshot,
};
pub use indicators::{classify_binance_contract, compute_indicators};
pub(crate) use indicators::{
    align_last_funding_strict, build_btc_regime, ema_vec, rolling_mean_vec, snap_hour,
    strict_funding_sum, wilder_atr_vec, SeriesIndicators, FUNDING_JITTER_MS,
};
#[cfg(test)]
pub(crate) use radar::build_candidate_radar;
pub(crate) use radar::build_candidate_radar_with_meta;
