//! `LimitOcoState` ledger initialization, pure-strategy curve reconstruction, persistence, and legacy migration.

use super::config::{
    d_a_tp1_frac, d_d_ema_min_hold, d_d_max_sl, d_daily_loss_r, d_margin_mode, d_mode,
    tier_presets, LimitOcoConfig, RiskTierPreset,
};
use super::models::{
    BtcRegime, ClosedTrade, OpenPosition, PendingOrder, ShadowEvent, SignalFunnel, SleeveStat,
    UniverseInfo,
};
use crate::limitoco::{
    now_ms, utc_day_str, BinanceCredentials, ENGINE_VERSION, HOUR_MS, STRATEGY_ID,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LimitOcoState {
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
    pub net_notional: f64,
    pub gross_leverage: f64,
    pub win_rate: f64,
    pub profit_factor: f64,
    pub avg_r: f64,
    pub total_r: f64,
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
    pub btc_regime: BtcRegime,
    pub universe: UniverseInfo,
    pub sleeve_stats: BTreeMap<String, SleeveStat>,
    pub positions: BTreeMap<String, OpenPosition>,
    pub pending: BTreeMap<String, PendingOrder>,
    pub cooldowns: BTreeMap<String, i64>,
    /// `[ts_ms, equity, gross_leverage]` (live mode tracks pure-strategy equity `capital + strategy_pnl`)
    pub history: Vec<(i64, f64, f64)>,
    /// Whether `history` / `pnl` / `max_dd_pct` have been migrated to the pure-strategy ledger
    /// (excluding manual exchange trades and deposit/withdrawal transfers).
    #[serde(default)]
    pub pure_strategy_curve: bool,
    pub trades: Vec<ClosedTrade>,
    pub events: Vec<ShadowEvent>,
    pub funnel: SignalFunnel,
    pub config: LimitOcoConfig,
    #[serde(default = "tier_presets")]
    pub tier_presets: Vec<RiskTierPreset>,
    /// Runtime listing onboard timestamps (`fapi/v1/exchangeInfo` `onboardDate`, skipped in JSON ledger).
    #[serde(skip)]
    pub onboard_by_sym: HashMap<String, i64>,
    /// Runtime active Binance Spot `*USDT` symbol set (`api/v3/exchangeInfo`, skipped in JSON ledger).
    #[serde(skip)]
    pub spot_syms: HashSet<String>,
}

impl Default for LimitOcoState {
    fn default() -> Self {
        Self::new_with_config(LimitOcoConfig::default(), now_ms())
    }
}

impl LimitOcoState {
    pub fn new_with_config(mut cfg: LimitOcoConfig, ts: i64) -> Self {
        cfg.sanitize();
        let cap = cfg.capital;
        let mut sleeve_stats = BTreeMap::new();
        sleeve_stats.insert(
            "A".into(),
            SleeveStat { max: cfg.sleeve_a_max_pos, ..Default::default() },
        );
        sleeve_stats.insert(
            "B".into(),
            SleeveStat { max: cfg.sleeve_b_max_pos, ..Default::default() },
        );
        sleeve_stats.insert(
            "C".into(),
            SleeveStat { max: cfg.sleeve_c_max_pos, ..Default::default() },
        );
        sleeve_stats.insert(
            "D".into(),
            SleeveStat { max: cfg.sleeve_d_max_pos, ..Default::default() },
        );
        sleeve_stats.insert(
            "E".into(),
            SleeveStat { max: cfg.sleeve_e_max_pos, ..Default::default() },
        );
        let mut st = Self {
            strategy: STRATEGY_ID.into(),
            version: ENGINE_VERSION.into(),
            mode: cfg.mode.clone(),
            api_configured: false,
            masked_key: String::new(),
            available_balance: cap,
            margin_mode: d_margin_mode(),
            last_live_sync_ms: 0,
            running: cfg.running,
            status_text: if cfg.running { "运行中".into() } else { "待启动".into() },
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
            net_notional: 0.0,
            gross_leverage: 0.0,
            win_rate: 0.0,
            profit_factor: 0.0,
            avg_r: 0.0,
            total_r: 0.0,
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
            btc_regime: BtcRegime {
                label: "等待首次扫描".into(),
                ..Default::default()
            },
            universe: UniverseInfo::default(),
            sleeve_stats,
            positions: BTreeMap::new(),
            pending: BTreeMap::new(),
            cooldowns: BTreeMap::new(),
            history: vec![(ts, cap, 0.0)],
            pure_strategy_curve: true,
            trades: Vec::new(),
            events: Vec::new(),
            funnel: SignalFunnel::default(),
            config: cfg.clone(),
            tier_presets: tier_presets(),
            onboard_by_sym: HashMap::new(),
            spot_syms: HashSet::new(),
        };
        st.refresh_credential_status();
        st.log_event(
            ts,
            "INIT",
            "",
            "",
            format!(
                "初始化 Limit-OCO V3.3 ({}) · 本金 ${:.0} · 档位 {} ({:.1}%R) · 策略D {:.1}%R",
                if cfg.mode == "live" { "实盘" } else { "影子" },
                cap,
                cfg.risk_tier,
                cfg.risk_per_trade * 100.0,
                cfg.d_risk_per_trade * 100.0
            ),
        );
        st
    }

    pub fn refresh_credential_status(&mut self) {
        if let Some(c) = BinanceCredentials::from_env() {
            self.api_configured = true;
            self.masked_key = c.masked_key();
        } else {
            self.api_configured = false;
            self.masked_key.clear();
        }
    }

    /// Net unrealized + partial/fee/funding PnL of currently open strategy-tracked positions.
    /// Continuous with `record_closed_trade`: when a position closes, its value transfers 1:1
    /// from `strategy_open_net_pnl()` into `realized_pnl` with zero jump.
    pub fn strategy_open_net_pnl(&self) -> f64 {
        self.positions
            .values()
            .map(|p| p.unreal_pnl + p.partial_realized_pnl - p.partial_exit_fee - p.fee_usd + p.funding_usd)
            .sum()
    }

    /// Pure strategy cumulative net PnL (closed strategy trades + open strategy positions),
    /// completely immune to manual exchange trades and deposit/withdrawal transfers.
    pub fn strategy_pnl(&self) -> f64 {
        self.realized_pnl + self.strategy_open_net_pnl()
    }

    /// Pure strategy equity curve value (`capital + strategy_pnl()`).
    pub fn strategy_equity(&self) -> f64 {
        self.capital + self.strategy_pnl()
    }

    /// Equity value plotted on `history` (`strategy_equity()` in live mode; `equity` in shadow mode).
    pub fn curve_equity(&self) -> f64 {
        if self.mode == "live" {
            self.strategy_equity()
        } else {
            self.equity
        }
    }

    /// One-time migration for legacy live JSON ledgers whose `history` recorded raw Binance
    /// `total_margin_balance` (polluted by manual trades or transfers). Rebuilds `history`,
    /// `peak_equity`, `max_dd_pct`, `pnl`, and `pnl_pct` strictly from strategy `trades` + open `positions`.
    pub fn rebuild_pure_strategy_curve(&mut self) {
        let cap = self.capital.max(1e-9);
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        let round3 = |v: f64| (v * 1000.0).round() / 1000.0;

        let mut sorted_trades: Vec<&ClosedTrade> = self.trades.iter().collect();
        sorted_trades.sort_by_key(|t| (t.exit_ts, t.entry_ts));

        // Account for any archived trades beyond the 500-trade ring buffer if present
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
                // One-time migration from v2.0 (-3R default) to v2.1 (-6R calibrated default)
                if st.version.starts_with("v2.0-") && (st.config.daily_loss_limit_r - 3.0).abs() < 1e-9 {
                    st.config.daily_loss_limit_r = d_daily_loss_r();
                }
                // One-time migration from pre-v3.6 (d_max_sl_pct legacy default 22%) to v3.6 (8%)
                let is_pre_v36 = st.version.starts_with("v2.")
                    || st.version.starts_with("v3.0-")
                    || st.version.starts_with("v3.1-")
                    || st.version.starts_with("v3.2-")
                    || st.version.starts_with("v3.3-")
                    || st.version.starts_with("v3.4-")
                    || st.version.starts_with("v3.5-");
                if is_pre_v36 && (st.config.d_max_sl_pct - 0.22).abs() < 1e-9 {
                    st.config.d_max_sl_pct = d_d_max_sl();
                }
                // One-time migration from pre-v3.6.1 (a_tp1_frac legacy default 50%) to v3.6.1 (75% @ TP1 / 25% @ TP2)
                let is_pre_v361 = is_pre_v36 || st.version == "v3.6-rust-abcd-ddown05-sl08";
                if is_pre_v361 && (st.config.a_tp1_frac - 0.50).abs() < 1e-9 {
                    st.config.a_tp1_frac = d_a_tp1_frac();
                }
                // One-time migration from pre-v3.6.2 (d_ema_min_hold legacy default 6h) to v3.6.2 (3h)
                let is_pre_v362 = is_pre_v361 || st.version == "v3.6.1-rust-abcd-ddown05-sl08-atp75";
                if is_pre_v362 && st.config.d_ema_min_hold == 6 {
                    st.config.d_ema_min_hold = d_d_ema_min_hold();
                }
                st.config.sanitize();
                st.mode = st.config.mode.clone();
                st.margin_mode = d_margin_mode();
                st.strategy = STRATEGY_ID.into();
                st.version = ENGINE_VERSION.into();
                st.tier_presets = tier_presets();
                st.sleeve_stats
                    .entry("C".into())
                    .or_insert_with(|| SleeveStat {
                        max: st.config.sleeve_c_max_pos,
                        ..Default::default()
                    })
                    .max = st.config.sleeve_c_max_pos;
                st.sleeve_stats
                    .entry("D".into())
                    .or_insert_with(|| SleeveStat {
                        max: st.config.sleeve_d_max_pos,
                        ..Default::default()
                    })
                    .max = st.config.sleeve_d_max_pos;
                st.sleeve_stats
                    .entry("E".into())
                    .or_insert_with(|| SleeveStat {
                        max: st.config.sleeve_e_max_pos,
                        ..Default::default()
                    })
                    .max = st.config.sleeve_e_max_pos;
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
        let bytes = serde_json::to_vec(self)?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn sync_config(&mut self, mut cfg: LimitOcoConfig, ts: i64) {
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
        self.tier_presets = tier_presets();
        if let Some(a) = self.sleeve_stats.get_mut("A") {
            a.max = self.config.sleeve_a_max_pos;
        }
        if let Some(b) = self.sleeve_stats.get_mut("B") {
            b.max = self.config.sleeve_b_max_pos;
        }
        self.sleeve_stats
            .entry("C".into())
            .or_insert_with(|| SleeveStat {
                max: self.config.sleeve_c_max_pos,
                ..Default::default()
            })
            .max = self.config.sleeve_c_max_pos;
        self.sleeve_stats
            .entry("D".into())
            .or_insert_with(|| SleeveStat {
                max: self.config.sleeve_d_max_pos,
                ..Default::default()
            })
            .max = self.config.sleeve_d_max_pos;
        self.sleeve_stats
            .entry("E".into())
            .or_insert_with(|| SleeveStat {
                max: self.config.sleeve_e_max_pos,
                ..Default::default()
            })
            .max = self.config.sleeve_e_max_pos;
        self.last_update = ts;
    }

    pub fn log_event(&mut self, ts: i64, kind: &str, symbol: &str, sleeve: &str, msg: String) {
        self.events.push(ShadowEvent {
            ts,
            kind: kind.into(),
            symbol: symbol.into(),
            sleeve: sleeve.into(),
            msg,
        });
        if self.events.len() > 140 {
            let drain = self.events.len() - 140;
            self.events.drain(0..drain);
        }
    }

    pub(in crate::limitoco) fn roll_daily_breaker(&mut self, ts: i64) {
        let day = utc_day_str(ts);
        if self.daily_utc_day != day {
            self.daily_utc_day = day.clone();
            self.daily_r_pnl = 0.0;
            if self.daily_breaker_active {
                self.daily_breaker_active = false;
                self.log_event(
                    ts,
                    "BREAKER",
                    "",
                    "",
                    format!("新 UTC 交易日 ({day}) 开始，日内熔断已自动解除"),
                );
            }
        }
    }

    /// Idempotently absorb open positions, closed trades, and active cooldowns from a legacy
    /// standalone `SqueezeState` of the same execution mode (`live` -> `live`, `shadow` -> `shadow`)
    /// into unified Sleeve `"D"`. Clears migrated items from `sq` and pauses `sq` so subsequent
    /// restarts are a strict no-op.
    pub fn migrate_legacy_squeeze(
        &mut self,
        sq: &mut crate::squeeze::SqueezeState,
        ts_ms: i64,
    ) -> (usize, usize) {
        if self.config.mode != sq.config.mode {
            return (0, 0);
        }
        let mut pos_n = 0usize;
        let mut tr_n = 0usize;

        let legacy_positions = std::mem::take(&mut sq.positions);
        for (sym, spos) in legacy_positions {
            if self.positions.contains_key(&sym) {
                continue;
            }
            let sl_pct = if spos.sl_pct <= 1.0 {
                spos.sl_pct * 100.0
            } else {
                spos.sl_pct
            };
            let ema_p = self.config.d_ema_exit_period;
            let ema_mh = self.config.d_ema_min_hold;
            let mode_cn = if spos.is_live { "实盘" } else { "影子" };
            let sl_id = spos.sl_order_id;
            let entry_px = spos.entry_px;
            let ema_px = spos.ema_exit_px;
            let fee_usd = spos.fee_usd;
            let funding_usd = spos.funding_usd;

            self.total_fees += fee_usd;
            self.total_funding += funding_usd;
            self.positions.insert(
                sym.clone(),
                OpenPosition {
                    sleeve: "D".into(),
                    symbol: spos.symbol,
                    asset_class: "crypto".into(),
                    side: spos.side,
                    entry_ts: spos.entry_ts,
                    last_fund_ts: spos.last_fund_ts,
                    entry_px,
                    mark_px: spos.mark_px,
                    qty: spos.qty,
                    orig_qty: spos.qty,
                    notional: spos.notional,
                    risk_usd: spos.risk_usd,
                    sl_px: spos.sl_px,
                    tp_px: 0.0,
                    tp2_px: 0.0,
                    tp1_frac: 1.0,
                    tp1_qty: spos.qty,
                    tp2_qty: 0.0,
                    sl_pct,
                    tp_pct: 0.0,
                    max_hold_bars: spos.max_hold_hours,
                    max_hold_hours: spos.max_hold_hours,
                    hold_bars: spos.hold_bars,
                    hold_hours: spos.hold_hours,
                    fee_usd,
                    funding_usd,
                    unreal_pnl: spos.unreal_pnl,
                    unreal_r: spos.unreal_r,
                    progress_pct: 0.0,
                    reason: spos.reason,
                    sl_order_id: sl_id,
                    tp_order_id: None,
                    tp2_order_id: None,
                    tp1_filled: false,
                    tp2_filled: false,
                    tp1_fill_px: 0.0,
                    tp1_filled_qty: 0.0,
                    partial_realized_pnl: 0.0,
                    partial_exit_fee: 0.0,
                    ema_exit_px: ema_px,
                    ema_exit_period: ema_p,
                    ema_min_hold: ema_mh,
                    is_live: spos.is_live,
                },
            );
            self.log_event(
                ts_ms,
                "MIGRATE",
                &sym,
                "D",
                format!(
                    "[D] 自动接管旧轧空{mode_cn}持仓 {sym} 做多 @ {entry_px:.6} · Algo SL {:?} / EMA{ema_p} {ema_px:.6}",
                    sl_id
                ),
            );
            pos_n += 1;
        }

        let legacy_trades = std::mem::take(&mut sq.trades);
        for strd in legacy_trades {
            let exists = self.trades.iter().any(|t| {
                t.symbol == strd.symbol && t.entry_ts == strd.entry_ts && t.exit_ts == strd.exit_ts
            });
            if exists {
                continue;
            }
            let sl_pct = if strd.sl_pct <= 1.0 {
                strd.sl_pct * 100.0
            } else {
                strd.sl_pct
            };
            self.realized_pnl += strd.net_pnl;
            self.total_fees += strd.fee_usd;
            self.total_funding += strd.funding_usd;
            self.total_slippage_usd += strd.slippage_usd;
            self.trades.push(ClosedTrade {
                sleeve: "D".into(),
                symbol: strd.symbol,
                side: strd.side,
                entry_ts: strd.entry_ts,
                exit_ts: strd.exit_ts,
                hold_hours: strd.hold_hours,
                entry_px: strd.entry_px,
                exit_px: strd.exit_px,
                sl_px: strd.sl_px,
                tp_px: 0.0,
                tp2_px: 0.0,
                sl_pct,
                tp_pct: 0.0,
                qty: strd.qty,
                notional: strd.notional,
                risk_usd: strd.risk_usd,
                net_pnl: strd.net_pnl,
                r_mult: strd.r_mult,
                fee_usd: strd.fee_usd,
                funding_usd: strd.funding_usd,
                expected_exit_px: strd.expected_exit_px,
                slippage_usd: strd.slippage_usd,
                slippage_bps: strd.slippage_bps,
                reason: strd.reason,
            });
            tr_n += 1;
        }

        let legacy_cds = std::mem::take(&mut sq.cooldowns);
        for (sym, until) in legacy_cds {
            if until > ts_ms {
                let key = format!("D:{sym}");
                let cur = self.cooldowns.get(&key).copied().unwrap_or(0);
                if until > cur {
                    self.cooldowns.insert(key, until);
                }
            }
        }

        if pos_n > 0 || tr_n > 0 {
            self.trades.sort_by_key(|t| (t.exit_ts, t.entry_ts));
            sq.config.running = false;
            sq.running = false;
            sq.status_text = "已合并至主引擎策略 D".into();
            self.recompute_stats(&std::collections::HashMap::new(), ts_ms, false);
            if self.mode == "live" {
                self.rebuild_pure_strategy_curve();
            }
        }
        (pos_n, tr_n)
    }
}

