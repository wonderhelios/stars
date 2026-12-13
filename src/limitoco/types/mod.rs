//! Configuration, risk tier presets, domain models, and ledger state for Limit-OCO.

mod config;
mod models;
mod state;

pub use config::{tier_presets, LimitOcoConfig};
pub use models::{
    Bar1h, BtcRegime, CandidateRadarRow, ClosedTrade, OiMetricsSnapshot, OpenPosition,
    PendingOrder, SignalOrder, SleeveStat, TakerLsSnapshot, UniversePreviewRow,
};
pub use state::LimitOcoState;
