//! Configuration, tier presets, and persistent state models for the independent Squeeze shadow strategy.

use super::{SQUEEZE_STRATEGY_ID, SQUEEZE_VERSION};
use crate::limitoco::{now_ms, utc_day_str, HOUR_MS};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SqueezeTierPreset {
    pub id: String,
    pub label: String,
    pub risk_per_trade: f64,
    pub max_pos_lev: f64,
    pub max_total_gross_lev: f64,
    pub top_n_liquid: usize,
    pub min_daily_vol_usd: f64,
    pub only_8h_funding: bool,
    pub bt_ann_pct: f64,
    pub bt_ret_35m_pct: f64,
    pub bt_max_dd_pct: f64,
    pub bt_sharpe: f64,
    pub bt_stress_sharpe: f64,
}

pub fn squeeze_tier_presets() -> Vec<SqueezeTierPreset> {
    vec![
        SqueezeTierPreset {
            id: "0.5x-T80".into(),
            label: "0.5x 保守 · Top-80 8h".into(),
            risk_per_trade: 0.005,
            max_pos_lev: 1.0,
            max_total_gross_lev: 2.5,
            top_n_liquid: 80,
            min_daily_vol_usd: 15_000_000.0,
            only_8h_funding: true,
            bt_ann_pct: 12.6,
            bt_ret_35m_pct: 41.3,
            bt_max_dd_pct: 6.9,
            bt_sharpe: 1.29,
            bt_stress_sharpe: 0.94,
        },
        SqueezeTierPreset {
            id: "0.5x-T150".into(),
            label: "0.5x 中盘 · Top-150 8h".into(),
            risk_per_trade: 0.005,
            max_pos_lev: 1.0,
            max_total_gross_lev: 2.5,
            top_n_liquid: 150,
            min_daily_vol_usd: 3_000_000.0,
            only_8h_funding: true,
            bt_ann_pct: 16.8,
            bt_ret_35m_pct: 57.3,
            bt_max_dd_pct: 6.8,
            bt_sharpe: 1.40,
            bt_stress_sharpe: 1.04,
        },
        SqueezeTierPreset {
            id: "0.8x-T80".into(),
            label: "0.8x 均衡 · Top-80 8h".into(),
            risk_per_trade: 0.008,
            max_pos_lev: 1.5,
            max_total_gross_lev: 3.5,
            top_n_liquid: 80,
            min_daily_vol_usd: 15_000_000.0,
            only_8h_funding: true,
            bt_ann_pct: 20.4,
            bt_ret_35m_pct: 71.5,
            bt_max_dd_pct: 10.9,
            bt_sharpe: 1.29,
            bt_stress_sharpe: 0.94,
        },
        SqueezeTierPreset {
            id: "1.0x-T150".into(),
            label: "1.0x 进取 · Top-150 8h".into(),
            risk_per_trade: 0.010,
            max_pos_lev: 2.0,
            max_total_gross_lev: 4.5,
            top_n_liquid: 150,
            min_daily_vol_usd: 3_000_000.0,
            only_8h_funding: true,
            bt_ann_pct: 35.8,
            bt_ret_35m_pct: 141.0,
            bt_max_dd_pct: 13.3,
            bt_sharpe: 1.40,
            bt_stress_sharpe: 1.04,
        },
    ]
}

fn d_mode() -> String { "shadow".into() }
fn d_margin_mode() -> String { "全仓 · 单向".into() }
fn d_capital() -> f64 { 10_000.0 }
fn d_tier() -> String { "0.5x-T80".into() }
fn d_rpt() -> f64 { 0.005 }
fn d_max_pos_lev() -> f64 { 1.0 }
fn d_max_gross_lev() -> f64 { 2.5 }
fn d_true() -> bool { true }
fn d_max_pos() -> usize { 3 }
fn d_top_n() -> usize { 80 }
fn d_min_vol() -> f64 { 15_000_000.0 }
fn d_vol_mult() -> f64 { 2.0 }
fn d_max_fr_bp() -> f64 { -0.75 }
fn d_sl_atr() -> f64 { 3.0 }
fn d_min_sl() -> f64 { 0.01 }
fn d_max_sl() -> f64 { 0.22 }
fn d_ema_exit() -> usize { 24 }
fn d_ema_min_hold() -> usize { 6 }
fn d_max_hold() -> usize { 168 }
fn d_cooldown() -> i64 { 72 }
fn d_daily_loss_r() -> f64 { 4.0 }
fn d_entry_cost_bps() -> f64 { 8.0 }
fn d_sl_cost_bps() -> f64 { 12.0 }
fn d_exit_cost_bps() -> f64 { 8.0 }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SqueezeConfig {
    /// Execution mode: `"shadow"` (paper ledger) or `"live"` (real Binance USD-M Futures orders with `starsq_` prefix).
    #[serde(default = "d_mode")]
    pub mode: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default = "d_capital")]
    pub capital: f64,
    #[serde(default = "d_tier")]
    pub risk_tier: String,
    #[serde(default = "d_rpt")]
    pub risk_per_trade: f64,
    #[serde(default = "d_max_pos_lev")]
    pub max_pos_lev: f64,
    #[serde(default = "d_max_gross_lev")]
    pub max_total_gross_lev: f64,
    #[serde(default = "d_true")]
    pub compounding: bool,
    #[serde(default = "d_max_pos")]
    pub max_positions: usize,
    #[serde(default = "d_top_n")]
    pub top_n_liquid: usize,
    #[serde(default = "d_min_vol")]
    pub min_daily_vol_usd: f64,
    #[serde(default)]
    pub min_bar_qv_usd: f64,
    #[serde(default = "d_vol_mult")]
    pub vol_mult: f64,
    /// Maximum latest settled funding rate in bps (e.g. `-0.75` means `<= -0.75bp`).
    #[serde(default = "d_max_fr_bp")]
    pub max_funding_bp: f64,
    #[serde(default = "d_true")]
    pub only_8h_funding: bool,
    #[serde(default = "d_true")]
    pub req_above_e168: bool,
    #[serde(default = "d_sl_atr")]
    pub sl_atr: f64,
    #[serde(default = "d_min_sl")]
    pub min_sl_pct: f64,
    #[serde(default = "d_max_sl")]
    pub max_sl_pct: f64,
    #[serde(default = "d_ema_exit")]
    pub ema_exit_period: usize,
    #[serde(default = "d_ema_min_hold")]
    pub ema_min_hold: usize,
    #[serde(default = "d_max_hold")]
    pub max_hold_hours: usize,
    #[serde(default = "d_cooldown")]
    pub cooldown_hours: i64,
    #[serde(default = "d_daily_loss_r")]
    pub daily_loss_limit_r: f64,
    #[serde(default = "d_entry_cost_bps")]
    pub entry_cost_bps: f64,
    #[serde(default = "d_sl_cost_bps")]
    pub sl_cost_bps: f64,
    #[serde(default = "d_exit_cost_bps")]
    pub exit_cost_bps: f64,
    #[serde(default)]
    pub proxy_url: String,
}

impl Default for SqueezeConfig {
    fn default() -> Self {
        Self {
            mode: d_mode(),
            running: false,
            capital: d_capital(),
            risk_tier: d_tier(),
            risk_per_trade: d_rpt(),
            max_pos_lev: d_max_pos_lev(),
            max_total_gross_lev: d_max_gross_lev(),
            compounding: true,
            max_positions: d_max_pos(),
            top_n_liquid: d_top_n(),
            min_daily_vol_usd: d_min_vol(),
            min_bar_qv_usd: 0.0,
            vol_mult: d_vol_mult(),
            max_funding_bp: d_max_fr_bp(),
            only_8h_funding: true,
            req_above_e168: true,
            sl_atr: d_sl_atr(),
            min_sl_pct: d_min_sl(),
            max_sl_pct: d_max_sl(),
            ema_exit_period: d_ema_exit(),
            ema_min_hold: d_ema_min_hold(),
            max_hold_hours: d_max_hold(),
            cooldown_hours: d_cooldown(),
            daily_loss_limit_r: d_daily_loss_r(),
            entry_cost_bps: d_entry_cost_bps(),
            sl_cost_bps: d_sl_cost_bps(),
            exit_cost_bps: d_exit_cost_bps(),
            proxy_url: String::new(),
        }
    }
}

impl SqueezeConfig {
    pub fn apply_tier_preset(&mut self, tier_id: &str) -> bool {
        let key = tier_id.trim();
        for p in squeeze_tier_presets() {
            if p.id.eq_ignore_ascii_case(key) {
                self.risk_tier = p.id;
                self.risk_per_trade = p.risk_per_trade;
                self.max_pos_lev = p.max_pos_lev;
                self.max_total_gross_lev = p.max_total_gross_lev;
                self.top_n_liquid = p.top_n_liquid;
                self.min_daily_vol_usd = p.min_daily_vol_usd;
                self.only_8h_funding = p.only_8h_funding;
                return true;
            }
        }
        false
    }

    pub fn sanitize(&mut self) {
        self.mode = if self.mode.trim().eq_ignore_ascii_case("live") {
            "live".into()
        } else {
            "shadow".into()
        };
        self.capital = self.capital.clamp(100.0, 100_000_000.0);
        self.risk_per_trade = self.risk_per_trade.clamp(0.001, 0.03);
        self.max_pos_lev = self.max_pos_lev.clamp(0.3, 5.0);
        self.max_total_gross_lev = self.max_total_gross_lev.clamp(0.5, 10.0);
        self.max_positions = self.max_positions.clamp(1, 8);
        self.top_n_liquid = self.top_n_liquid.clamp(20, 200);
        self.min_daily_vol_usd = self.min_daily_vol_usd.clamp(500_000.0, 100_000_000.0);
        self.min_bar_qv_usd = self.min_bar_qv_usd.clamp(0.0, 50_000_000.0);
        self.vol_mult = self.vol_mult.clamp(1.0, 10.0);
        self.max_funding_bp = self.max_funding_bp.clamp(-50.0, 5.0);
        self.sl_atr = self.sl_atr.clamp(1.5, 6.0);
        self.min_sl_pct = self.min_sl_pct.clamp(0.003, 0.05);
        self.max_sl_pct = self.max_sl_pct.clamp(self.min_sl_pct + 0.02, 0.35);
        self.ema_exit_period = self.ema_exit_period.clamp(8, 72);
        self.ema_min_hold = self.ema_min_hold.clamp(1, 48);
        self.max_hold_hours = self.max_hold_hours.clamp(24, 336);
        self.cooldown_hours = self.cooldown_hours.clamp(0, 240);
        self.daily_loss_limit_r = self.daily_loss_limit_r.clamp(0.0, 15.0);
        self.entry_cost_bps = self.entry_cost_bps.clamp(0.0, 50.0);
        self.sl_cost_bps = self.sl_cost_bps.clamp(0.0, 80.0);
        self.exit_cost_bps = self.exit_cost_bps.clamp(0.0, 50.0);

        let matched = squeeze_tier_presets().into_iter().find(|p| {
            (p.risk_per_trade - self.risk_per_trade).abs() < 1e-6
                && (p.max_pos_lev - self.max_pos_lev).abs() < 1e-6
                && (p.max_total_gross_lev - self.max_total_gross_lev).abs() < 1e-6
                && p.top_n_liquid == self.top_n_liquid
                && (p.min_daily_vol_usd - self.min_daily_vol_usd).abs() < 1.0
        });
        self.risk_tier = matched.map(|p| p.id).unwrap_or_else(|| "custom".into());
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SqueezeMarketRow {
    pub symbol: String,
    pub price: f64,
    pub ret24h: f64,
    pub daily_qv7_m: f64,
    pub funding_bp: f64,
    pub funding_interval_h: i64,
    pub dist_to_hi168_pct: f64,
    pub qualifies_funding: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SqueezeUniverseInfo {
    pub total_perps: usize,
    pub crypto_eligible: usize,
    pub liquid_count: usize,
    pub neg_funding_8h_count: usize,
    pub preview: Vec<SqueezeMarketRow>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SqueezePosition {
    pub symbol: String,
    pub side: i8, // always +1 (long-only short squeeze)
    pub entry_ts: i64,
    pub last_fund_ts: i64,
    pub entry_px: f64,
    pub mark_px: f64,
    pub ema_exit_px: f64,
    pub qty: f64,
    pub notional: f64,
    pub risk_usd: f64,
    pub sl_px: f64,
    pub sl_pct: f64,
    pub max_hold_hours: usize,
    pub hold_bars: usize,
    pub hold_hours: i64,
    pub fee_usd: f64,
    pub funding_usd: f64,
    pub unreal_pnl: f64,
    pub unreal_r: f64,
    pub peak_r: f64,
    pub entry_funding_bp: f64,
    pub entry_vol_ratio: f64,
    pub funding_interval_h: i64,
    pub reason: String,
    #[serde(default)]
    pub sl_order_id: Option<i64>,
    #[serde(default)]
    pub is_live: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SqueezeClosedTrade {
    pub symbol: String,
    pub side: i8,
    pub entry_ts: i64,
    pub exit_ts: i64,
    pub hold_hours: i64,
    pub entry_px: f64,
    pub exit_px: f64,
    pub sl_px: f64,
    pub sl_pct: f64,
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
    #[serde(default)]
    pub entry_funding_bp: f64,
    #[serde(default)]
    pub entry_vol_ratio: f64,
    #[serde(default)]
    pub funding_interval_h: i64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SqueezeEvent {
    pub ts: i64,
    pub kind: String,
    pub symbol: String,
    pub msg: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SqueezeFunnel {
    pub bars_scanned: u64,
    pub raw_breakout: u64,
    pub vol_blocked: u64,
    pub trend_blocked: u64,
    pub fund_blocked: u64,
    pub interval_blocked: u64,
    pub sl_rejected: u64,
    pub entered: u64,
    pub breaker_skipped: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SqueezeState {
    pub strategy: String,
    pub version: String,
    #[serde(default = "d_mode")]
    pub mode: String,
    #[serde(default)]
    pub api_configured: bool,
    #[serde(default)]
    pub masked_key: String,
    #[serde(default)]
    pub available_balance: f64,
    #[serde(default = "d_margin_mode")]
    pub margin_mode: String,
    #[serde(default)]
    pub last_live_sync_ms: i64,
    pub running: bool,
    pub status_text: String,
    pub capital: f64,
    pub cash: f64,
    pub equity: f64,
    pub pnl: f64,
    pub pnl_pct: f64,
    pub realized_pnl: f64,
    pub unrealized_pnl: f64,
    pub total_fees: f64,
    pub total_funding: f64,
    #[serde(default)]
    pub total_slippage_usd: f64,
    pub peak_equity: f64,
    pub max_dd_pct: f64,
    pub gross_notional: f64,
    pub gross_leverage: f64,
    pub win_rate: f64,
    pub profit_factor: f64,
    pub avg_r: f64,
    pub total_r: f64,
    pub price_r: f64,
    pub funding_r: f64,
    pub started_at: i64,
    pub last_update: i64,
    pub last_bar_ms: i64,
    pub next_bar_ms: i64,
    pub scan_duration_ms: u64,
    pub last_error: Option<String>,
    pub days_elapsed: f64,
    pub daily_utc_day: String,
    pub daily_r_pnl: f64,
    pub daily_breaker_active: bool,
    pub universe: SqueezeUniverseInfo,
    pub positions: BTreeMap<String, SqueezePosition>,
    pub cooldowns: BTreeMap<String, i64>,
    /// `[ts_ms, equity, gross_leverage]` (live mode tracks pure-strategy equity `capital + strategy_pnl`)
    pub history: Vec<(i64, f64, f64)>,
    #[serde(default)]
    pub pure_strategy_curve: bool,
    pub trades: Vec<SqueezeClosedTrade>,
    pub events: Vec<SqueezeEvent>,
    pub funnel: SqueezeFunnel,
    pub config: SqueezeConfig,
    #[serde(default = "squeeze_tier_presets")]
    pub tier_presets: Vec<SqueezeTierPreset>,
}

impl Default for SqueezeState {
    fn default() -> Self {
        Self::new_with_config(SqueezeConfig::default(), now_ms())
    }
}

impl SqueezeState {
    pub fn new_with_config(mut cfg: SqueezeConfig, ts: i64) -> Self {
        cfg.sanitize();
        let cap = cfg.capital;
        let mut st = Self {
            strategy: SQUEEZE_STRATEGY_ID.into(),
            version: SQUEEZE_VERSION.into(),
            mode: cfg.mode.clone(),
            api_configured: false,
            masked_key: String::new(),
            available_balance: cap,
            margin_mode: d_margin_mode(),
            last_live_sync_ms: 0,
            running: cfg.running,
            status_text: if cfg.running {
                if cfg.mode == "live" { "实盘运行中".into() } else { "影子运行中".into() }
            } else {
                "待启动".into()
            },
            capital: cap,
            cash: cap,
            equity: cap,
            pnl: 0.0,
            pnl_pct: 0.0,
            realized_pnl: 0.0,
            unrealized_pnl: 0.0,
            total_fees: 0.0,
            total_funding: 0.0,
            total_slippage_usd: 0.0,
            peak_equity: cap,
            max_dd_pct: 0.0,
            gross_notional: 0.0,
            gross_leverage: 0.0,
            win_rate: 0.0,
            profit_factor: 0.0,
            avg_r: 0.0,
            total_r: 0.0,
            price_r: 0.0,
            funding_r: 0.0,
            started_at: ts,
            last_update: ts,
            last_bar_ms: 0,
            next_bar_ms: (ts.div_euclid(HOUR_MS) + 1) * HOUR_MS,
            scan_duration_ms: 0,
            last_error: None,
            days_elapsed: 0.0,
            daily_utc_day: utc_day_str(ts),
            daily_r_pnl: 0.0,
            daily_breaker_active: false,
            universe: SqueezeUniverseInfo::default(),
            positions: BTreeMap::new(),
            cooldowns: BTreeMap::new(),
            history: vec![(ts, cap, 0.0)],
            pure_strategy_curve: true,
            trades: Vec::new(),
            events: Vec::new(),
            funnel: SqueezeFunnel::default(),
            config: cfg.clone(),
            tier_presets: squeeze_tier_presets(),
        };
        st.refresh_credential_status();
        st.log_event(
            ts,
            "INIT",
            "",
            format!(
                "初始化负费率轧空引擎 ({}) · 本金 ${:.0} · 档位 {} ({:.1}%R) · Top-{} (>=${:.0}M) · 费率≤{:.2}bp · {}",
                if cfg.mode == "live" { "实盘" } else { "影子" },
                cap,
                cfg.risk_tier,
                cfg.risk_per_trade * 100.0,
                cfg.top_n_liquid,
                cfg.min_daily_vol_usd / 1e6,
                cfg.max_funding_bp,
                if cfg.only_8h_funding { "仅8h结算" } else { "全结算周期" }
            ),
        );
        st
    }

    pub fn refresh_credential_status(&mut self) {
        if let Some(c) = crate::limitoco::BinanceCredentials::from_env() {
            self.api_configured = true;
            self.masked_key = c.masked_key();
        } else {
            self.api_configured = false;
            self.masked_key.clear();
        }
    }

    pub fn strategy_open_net_pnl(&self) -> f64 {
        self.positions
            .values()
            .map(|p| p.unreal_pnl - p.fee_usd + p.funding_usd)
            .sum()
    }

    pub fn strategy_pnl(&self) -> f64 {
        self.realized_pnl + self.strategy_open_net_pnl()
    }

    pub fn strategy_equity(&self) -> f64 {
        self.capital + self.strategy_pnl()
    }

    pub fn curve_equity(&self) -> f64 {
        if self.mode == "live" {
            self.strategy_equity()
        } else {
            self.equity
        }
    }

    pub fn rebuild_pure_strategy_curve(&mut self) {
        let cap = self.capital.max(1e-9);
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        let round3 = |v: f64| (v * 1000.0).round() / 1000.0;

        let mut sorted_trades: Vec<&SqueezeClosedTrade> = self.trades.iter().collect();
        sorted_trades.sort_by_key(|t| (t.exit_ts, t.entry_ts));

        let trades_sum: f64 = sorted_trades.iter().map(|t| t.net_pnl).sum();
        let archived_base = self.realized_pnl - trades_sum;
        let start_ts = self.started_at.min(
            sorted_trades
                .first()
                .map(|t| t.entry_ts)
                .unwrap_or(self.started_at),
        );

        let mut hist: Vec<(i64, f64, f64)> = Vec::with_capacity(sorted_trades.len() + 2);
        hist.push((start_ts, round2(cap + archived_base), 0.0));

        let mut cum = archived_base;
        for t in sorted_trades {
            cum += t.net_pnl;
            let eq = round2(cap + cum);
            if let Some(last) = hist.last_mut() {
                if t.exit_ts <= last.0 {
                    last.1 = eq;
                    continue;
                }
            }
            hist.push((t.exit_ts, eq, 0.0));
        }

        let strat_pnl = self.strategy_pnl();
        let strat_eq = cap + strat_pnl;
        let tip_ts = self.last_update.max(hist.last().map(|x| x.0).unwrap_or(start_ts));
        let tip_pt = (tip_ts, round2(strat_eq), round3(self.gross_leverage));
        if let Some(last) = hist.last_mut() {
            if tip_ts <= last.0 {
                *last = tip_pt;
            } else {
                hist.push(tip_pt);
            }
        }

        let mut peak = cap;
        let mut max_dd = 0.0f64;
        for &(_, eq, _) in &hist {
            if eq > peak {
                peak = eq;
            }
            if peak > 0.0 {
                let dd = (peak - eq) / peak * 100.0;
                if dd > max_dd {
                    max_dd = dd;
                }
            }
        }

        self.history = hist;
        self.peak_equity = peak;
        self.max_dd_pct = max_dd;
        self.unrealized_pnl = self.positions.values().map(|p| p.unreal_pnl).sum();
        self.pnl = strat_pnl;
        self.pnl_pct = strat_pnl / cap * 100.0;
        self.pure_strategy_curve = true;
    }

    pub fn load(path: &Path) -> Self {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(mut st) = serde_json::from_slice::<Self>(&bytes) {
                st.config.sanitize();
                st.version = SQUEEZE_VERSION.into();
                st.strategy = SQUEEZE_STRATEGY_ID.into();
                st.mode = st.config.mode.clone();
                st.margin_mode = d_margin_mode();
                st.tier_presets = squeeze_tier_presets();
                st.running = st.config.running;
                if st.mode == "live" && !st.pure_strategy_curve {
                    st.rebuild_pure_strategy_curve();
                } else {
                    st.pure_strategy_curve = true;
                }
                st.refresh_credential_status();
                return st;
            }
        }
        Self::default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let bytes = serde_json::to_vec_pretty(self)?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn sync_config(&mut self, mut cfg: SqueezeConfig, ts: i64) {
        cfg.sanitize();
        self.mode = cfg.mode.clone();
        self.running = cfg.running;
        self.status_text = if cfg.running {
            if cfg.mode == "live" { "实盘运行中".into() } else { "影子运行中".into() }
        } else {
            "已暂停".into()
        };
        self.config = cfg;
        self.refresh_credential_status();
        self.tier_presets = squeeze_tier_presets();
        self.last_update = ts;
    }

    pub fn log_event(&mut self, ts: i64, kind: &str, symbol: &str, msg: String) {
        self.events.push(SqueezeEvent {
            ts,
            kind: kind.into(),
            symbol: symbol.into(),
            msg,
        });
        if self.events.len() > 240 {
            let drain = self.events.len() - 240;
            self.events.drain(0..drain);
        }
    }

    pub fn roll_daily_breaker(&mut self, ts: i64) {
        let day = utc_day_str(ts);
        if day != self.daily_utc_day {
            self.daily_utc_day = day;
            self.daily_r_pnl = 0.0;
            self.daily_breaker_active = false;
        }
    }

    /// Append or update equity curve on fixed 5-minute floor buckets (never starves points under 30s ticks).
    pub fn record_history_point(&mut self, ts_ms: i64, equity: f64, gross_leverage: f64) {
        const BUCKET_MS: i64 = 5 * 60_000;
        if let Some(last) = self.history.last_mut() {
            if ts_ms.div_euclid(BUCKET_MS) == last.0.div_euclid(BUCKET_MS) {
                last.0 = ts_ms;
                last.1 = equity;
                last.2 = gross_leverage;
            } else {
                self.history.push((ts_ms, equity, gross_leverage));
            }
        } else {
            self.history.push((ts_ms, equity, gross_leverage));
        }
        if self.history.len() > 4000 {
            let drain = self.history.len() - 4000;
            self.history.drain(0..drain);
        }
    }
}
