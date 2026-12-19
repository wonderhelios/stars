//! Market, order, position, trade, radar, and enrichment data models.

use super::config::d_one;
use serde::{Deserialize, Serialize};

pub(super) fn normalize_risk_mult(raw: f64) -> f64 {
    if !raw.is_finite() {
        1.0
    } else if raw <= 0.0 {
        0.0
    } else {
        raw.clamp(0.05, 2.0)
    }
}

pub(super) fn has_ladder_params(tp_px: f64, tp2_px: f64, tp1_frac: f64) -> bool {
    tp2_px > 0.0 && (tp2_px - tp_px).abs() > 1e-12 && tp1_frac > 0.05 && tp1_frac < 0.95
}

// ---------------------------------------------------------------------------
// 核心数据模型
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bar1h {
    pub open_time_ms: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub quote_volume: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BtcRegime {
    pub bar_ts: i64,
    pub price: f64,
    pub ema168: f64,
    pub ema336: f64,
    pub bull_ok: bool,
    pub short_ok: bool,
    #[serde(default)]
    pub ret3h: f64,
    #[serde(default)]
    pub ret6h: f64,
    #[serde(default)]
    pub ret24h: f64,
    #[serde(default)]
    pub crash_guard_active: bool,
    #[serde(default)]
    pub b_surge_guard_active: bool,
    pub funding_rate: f64,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UniversePreviewRow {
    pub symbol: String,
    pub daily_qv7_m: f64,
    pub price: f64,
    pub ret24h: f64,
    pub funding_bp: f64,
    pub is_commodity: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CandidateRadarRow {
    pub sleeve: String,
    pub symbol: String,
    pub side: i8,
    pub price: f64,
    pub trigger_px: f64,
    pub gap_pct: f64,
    pub metric_label: String,
    pub funding_bp: f64,
    /// `"ready"` (all gates passed) | `"near"` (approaching trigger) | `"blocked"` (gated by risk/filter)
    pub status: String,
    pub blocker: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct UniverseInfo {
    pub total_perps: usize,
    pub excluded_stocks: usize,
    pub eligible_count: usize,
    pub liquid_count: usize,
    pub top80_preview: Vec<UniversePreviewRow>,
    #[serde(default)]
    pub radar: Vec<CandidateRadarRow>,
    #[serde(default)]
    pub radar_ready_count: usize,
    #[serde(default)]
    pub radar_near_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SleeveStat {
    pub open: usize,
    pub max: usize,
    pub pending: usize,
    pub trades: usize,
    pub wins: usize,
    pub win_rate: f64,
    pub sum_r: f64,
    pub net_pnl: f64,
    pub pf: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenPosition {
    pub sleeve: String,
    pub symbol: String,
    pub asset_class: String,
    pub side: i8,
    pub entry_ts: i64,
    pub last_fund_ts: i64,
    pub entry_px: f64,
    pub mark_px: f64,
    pub qty: f64,
    #[serde(default)]
    pub orig_qty: f64,
    pub notional: f64,
    pub risk_usd: f64,
    pub sl_px: f64,
    pub tp_px: f64,
    #[serde(default)]
    pub tp2_px: f64,
    #[serde(default)]
    pub tp1_frac: f64,
    #[serde(default)]
    pub tp1_qty: f64,
    #[serde(default)]
    pub tp2_qty: f64,
    pub sl_pct: f64,
    pub tp_pct: f64,
    pub max_hold_bars: usize,
    pub max_hold_hours: usize,
    pub hold_bars: usize,
    pub hold_hours: i64,
    pub fee_usd: f64,
    pub funding_usd: f64,
    pub unreal_pnl: f64,
    pub unreal_r: f64,
    pub progress_pct: f64,
    pub reason: String,
    #[serde(default)]
    pub sl_order_id: Option<i64>,
    #[serde(default)]
    pub tp_order_id: Option<i64>,
    #[serde(default)]
    pub tp2_order_id: Option<i64>,
    #[serde(default)]
    pub tp1_filled: bool,
    #[serde(default)]
    pub tp2_filled: bool,
    #[serde(default)]
    pub tp1_fill_px: f64,
    #[serde(default)]
    pub tp1_filled_qty: f64,
    #[serde(default)]
    pub partial_realized_pnl: f64,
    #[serde(default)]
    pub partial_exit_fee: f64,
    #[serde(default)]
    pub is_live: bool,
    /// 策略 D 专属均线移动离场价（A/B/C 为 0）。
    #[serde(default)]
    pub ema_exit_px: f64,
    /// 策略 D 专属均线离场周期（如 18，A/B/C 为 0）。
    #[serde(default)]
    pub ema_exit_period: usize,
    /// 策略 D 启用均线离场的最小持仓小时数（如 6，A/B/C 为 0）。
    #[serde(default)]
    pub ema_min_hold: usize,
}

impl OpenPosition {
    /// True for Sleeves A / B / C which share `max_total_positions` (5); false for independent Sleeves D and E.
    pub fn is_abc_pool(&self) -> bool {
        !matches!(self.sleeve.as_str(), "D" | "E")
    }

    pub fn is_ema_trailing(&self) -> bool {
        self.sleeve == "D" || self.ema_exit_period > 0
    }

    pub fn has_ladder(&self) -> bool {
        !self.is_ema_trailing() && self.tp2_px > 0.0 && (self.tp2_px - self.tp_px).abs() > 1e-12
    }

    pub fn has_d_partial_tp(&self) -> bool {
        self.is_ema_trailing()
            && self.tp_px > 0.0
            && self.tp1_frac > 0.05
            && self.tp1_frac < 0.95
    }

    pub fn has_d_partial_tp2(&self) -> bool {
        self.has_d_partial_tp()
            && self.tp2_px > self.tp_px + 1e-12
            && self.tp2_qty > 0.0
    }

    pub fn has_partial_tp(&self) -> bool {
        self.has_ladder() || self.has_d_partial_tp()
    }

    pub fn effective_orig_qty(&self) -> f64 {
        if self.orig_qty > 0.0 {
            self.orig_qty
        } else if self.tp1_filled || self.tp2_filled {
            self.qty + self.tp1_filled_qty
        } else {
            self.qty
        }
    }

    pub fn effective_tp_target(&self) -> f64 {
        if self.has_ladder() {
            self.tp2_px
        } else {
            self.tp_px
        }
    }

    pub fn format_partial_exit_reason(&self, base: &str) -> String {
        match (self.tp1_filled, self.tp2_filled) {
            (true, true) => format!("TP1+TP2+{base}"),
            (true, false) => format!("TP1+{base}"),
            (false, true) => format!("TP2+{base}"),
            (false, false) => base.to_string(),
        }
    }

    pub fn expected_exit_px_for(&self, reason: &str, actual_exit_px: f64) -> f64 {
        let orig = self.effective_orig_qty().max(1e-12);
        let q1 = if self.tp1_filled_qty > 0.0 && !self.tp2_filled {
            self.tp1_filled_qty
        } else if self.tp1_qty > 0.0 {
            self.tp1_qty
        } else if self.has_partial_tp() {
            orig * if self.tp1_frac > 0.0 { self.tp1_frac } else { 0.5 }
        } else {
            0.0
        };
        let q2 = (orig - q1).max(0.0);
        match reason {
            "SL" | "FILL_BAR_SL" if self.sl_px > 0.0 => self.sl_px,
            "TP1+TP2+SL" if self.has_d_partial_tp2() && self.sl_px > 0.0 && self.tp_px > 0.0 && self.tp2_px > 0.0 => {
                let qt1 = self.tp1_qty.max(0.0);
                let qt2 = self.tp2_qty.max(0.0);
                let qrem = (orig - qt1 - qt2).max(0.0);
                (qt1 * self.tp_px + qt2 * self.tp2_px + qrem * self.sl_px) / orig
            }
            "TP2+SL" if self.has_d_partial_tp2() && self.sl_px > 0.0 && self.tp2_px > 0.0 => {
                let qt2 = self.tp2_qty.max(0.0);
                let qrem = (orig - qt2).max(0.0);
                (qt2 * self.tp2_px + qrem * self.sl_px) / orig
            }
            "TP1+SL" if self.has_partial_tp() && self.sl_px > 0.0 && self.tp_px > 0.0 => {
                (q1 * self.tp_px + q2 * self.sl_px) / orig
            }
            "TP" if self.has_ladder() && self.tp_px > 0.0 && self.tp2_px > 0.0 => {
                (q1 * self.tp_px + q2 * self.tp2_px) / orig
            }
            "TP" if self.tp_px > 0.0 => self.tp_px,
            _ => actual_exit_px,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingOrder {
    pub sleeve: String,
    pub symbol: String,
    pub side: i8,
    pub limit_px: f64,
    pub mark_px: f64,
    pub dist_to_fill_pct: f64,
    pub sl_px: f64,
    pub tp_px: f64,
    #[serde(default)]
    pub tp2_px: f64,
    #[serde(default)]
    pub tp1_frac: f64,
    pub sl_pct: f64,
    pub tp_pct: f64,
    pub expire_hours: usize,
    pub max_hold_bars: usize,
    pub age_hours: usize,
    pub score: f64,
    pub funding_bp: f64,
    pub created_ts: i64,
    pub reason: String,
    #[serde(default)]
    pub exchange_order_id: Option<i64>,
    #[serde(default)]
    pub client_order_id: Option<String>,
    #[serde(default)]
    pub order_qty: f64,
    /// 信号触发时的已收盘 K 线价格（供策略 C 以信号收盘价而非深挂单价锚定跑飞撤单阈值）。
    #[serde(default)]
    pub signal_close: f64,
    /// V3.2 信号级风险乘数（例如 B 6h OI 暴增缩仓为 0.50x，默认 1.0）。
    #[serde(default = "d_one")]
    pub risk_mult: f64,
}

impl PendingOrder {
    pub fn effective_risk_mult(&self) -> f64 {
        normalize_risk_mult(self.risk_mult)
    }

    pub fn has_ladder(&self) -> bool {
        has_ladder_params(self.tp_px, self.tp2_px, self.tp1_frac)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClosedTrade {
    pub sleeve: String,
    pub symbol: String,
    pub side: i8,
    pub entry_ts: i64,
    pub exit_ts: i64,
    pub hold_hours: i64,
    pub entry_px: f64,
    pub exit_px: f64,
    pub sl_px: f64,
    pub tp_px: f64,
    #[serde(default)]
    pub tp2_px: f64,
    pub sl_pct: f64,
    pub tp_pct: f64,
    pub qty: f64,
    pub notional: f64,
    pub risk_usd: f64,
    pub net_pnl: f64,
    pub r_mult: f64,
    pub fee_usd: f64,
    pub funding_usd: f64,
    #[serde(default)]
    pub expected_exit_px: f64,
    #[serde(default)]
    pub slippage_usd: f64,
    #[serde(default)]
    pub slippage_bps: f64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShadowEvent {
    pub ts: i64,
    pub kind: String,
    pub symbol: String,
    pub sleeve: String,
    pub msg: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SignalFunnel {
    pub bars_scanned: u64,
    pub a_raw_cross: u64,
    pub a_vol_blocked: u64,
    pub a_btc_blocked: u64,
    #[serde(default)]
    pub a_crash_blocked: u64,
    pub a_fund_blocked: u64,
    pub a_sl_rejected: u64,
    pub a_placed: u64,
    pub b_raw_rip: u64,
    #[serde(default)]
    pub b_surge_blocked: u64,
    pub b_rsi_blocked: u64,
    pub b_fund_blocked: u64,
    pub b_sl_rejected: u64,
    pub b_placed: u64,
    #[serde(default)]
    pub c_raw_panic: u64,
    #[serde(default)]
    pub c_rsi_blocked: u64,
    #[serde(default)]
    pub c_fund_blocked: u64,
    #[serde(default)]
    pub c_sl_rejected: u64,
    #[serde(default)]
    pub c_placed: u64,
    #[serde(default)]
    pub d_raw_breakout: u64,
    #[serde(default)]
    pub d_vol_blocked: u64,
    #[serde(default)]
    pub d_trend_blocked: u64,
    #[serde(default)]
    pub d_fund_blocked: u64,
    #[serde(default)]
    pub d_interval_blocked: u64,
    #[serde(default)]
    pub d_sl_rejected: u64,
    #[serde(default)]
    pub d_oi_blocked: u64,
    #[serde(default)]
    pub d_entered: u64,
    #[serde(default)]
    pub e_raw_break: u64,
    #[serde(default)]
    pub e_spot_blocked: u64,
    #[serde(default)]
    pub e_fund_blocked: u64,
    #[serde(default)]
    pub e_qv_blocked: u64,
    #[serde(default)]
    pub e_sl_rejected: u64,
    #[serde(default)]
    pub e_ant_blocked: u64,
    #[serde(default)]
    pub e_entered: u64,
    pub filled: u64,
    pub expired: u64,
    pub runaway: u64,
    pub breaker_skipped: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalOrder {
    pub sleeve: String,
    pub symbol: String,
    pub side: i8,
    pub limit_px: f64,
    pub sl_px: f64,
    pub tp_px: f64,
    #[serde(default)]
    pub tp2_px: f64,
    #[serde(default)]
    pub tp1_frac: f64,
    pub expire_bars: usize,
    pub max_hold_bars: usize,
    pub score: f64,
    pub sl_pct: f64,
    pub tp_pct: f64,
    pub signal_close: f64,
    pub atr24: f64,
    pub funding_rate: f64,
    pub reason: String,
    /// 策略 D 专属：市价突破入场 + 均线移动出场（非挂单 GTX）。
    #[serde(default)]
    pub is_market_entry: bool,
    #[serde(default)]
    pub ema_exit_px: f64,
    /// V3.2/V3.3 信号级风险乘数（A 空 SNIPER_4F / B 6h OI 暴增缩仓，默认 1.0）。
    #[serde(default = "d_one")]
    pub risk_mult: f64,
    /// V3.3 信号 K 线相对 24h 均量的成交量倍数（供 A 空 SNIPER_4F 显式读取，避免耦合 score）。
    #[serde(default)]
    pub vol_ratio: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OiMetricsSnapshot {
    pub oi_chg6: Option<f64>,
    pub oi_to_vol24: Option<f64>,
    pub oi_usd: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TakerLsSnapshot {
    pub buy_sell_ratio: f64,
    pub timestamp_ms: i64,
    pub latency_ms: u64,
}

impl SignalOrder {
    pub fn effective_risk_mult(&self) -> f64 {
        normalize_risk_mult(self.risk_mult)
    }

    pub fn has_ladder(&self) -> bool {
        has_ladder_params(self.tp_px, self.tp2_px, self.tp1_frac)
    }
}

