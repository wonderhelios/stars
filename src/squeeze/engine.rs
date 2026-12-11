//! Offline-testable strictly-causal engine for Negative-Funding Short-Squeeze Breakout Long.

use super::types::{SqueezeClosedTrade, SqueezeMarketRow, SqueezePosition, SqueezeState};
use crate::limitoco::signals::{align_last_funding_strict, ema_vec, rolling_mean_vec, wilder_atr_vec};
use crate::limitoco::{Bar1h, DAY_MS, HOUR_MS};
use std::collections::HashMap;

/// Snap a millisecond timestamp to its nearest exact hour boundary (neutralizes Binance +1..15ms jitter).
pub(crate) fn snap_hour(ts_ms: i64) -> i64 {
    ((ts_ms + HOUR_MS / 2).div_euclid(HOUR_MS)) * HOUR_MS
}

/// Strictly causal funding settlement interval (in hours) using only settlements `<= bar_close + 5s`.
/// Returns `Some(8)` for standard 8h funding coins, `Some(4)`/`Some(2)`/`Some(1)` for Binance-escalated coins,
/// or `None` if fewer than 2 distinct settled hours exist before `bar_close + 5s`.
pub(crate) fn causal_funding_interval_hours(funding_events: &[(i64, f64)], bar_close: i64) -> Option<i64> {
    let cutoff = bar_close + crate::limitoco::signals::FUNDING_JITTER_MS;
    let mut snapped: Vec<i64> = funding_events
        .iter()
        .filter(|&&(t, _)| t <= cutoff)
        .map(|&(t, _)| snap_hour(t))
        .collect();
    snapped.sort_unstable();
    snapped.dedup();
    if snapped.len() < 2 {
        return None;
    }
    let last = snapped[snapped.len() - 1];
    let prev = snapped[snapped.len() - 2];
    let diff_h = (last - prev) / HOUR_MS;
    if diff_h > 0 { Some(diff_h) } else { None }
}

/// Sum strictly settled funding rates whose hour-snapped settlement `sh` satisfies `from_h < sh <= to_h`.
/// Guarantees zero entry-bar jitter credit and zero post-SL credit.
pub(crate) fn strict_funding_sum(funding_events: &[(i64, f64)], from_h: i64, to_h: i64) -> f64 {
    if funding_events.is_empty() || to_h <= from_h {
        return 0.0;
    }
    // Deduplicate by snapped hour in case of overlapping cache merges
    let mut by_h: HashMap<i64, f64> = HashMap::new();
    for &(t, r) in funding_events {
        let sh = snap_hour(t);
        if sh > from_h && sh <= to_h {
            by_h.insert(sh, r);
        }
    }
    by_h.values().sum()
}

/// Symbols excluded from Squeeze universe (majors + commodities/stocks already excluded by `cls == "crypto"`).
fn is_major_excluded(sym: &str) -> bool {
    matches!(sym, "BTCUSDT" | "ETHUSDT")
}

struct SqueezeIndicators {
    ema_exit: Vec<f64>,
    ema168: Vec<f64>,
    atr24: Vec<f64>,
    avg_qv24: Vec<f64>,
    avg_daily_qv7: Vec<f64>,
    last_funding: Vec<f64>,
}

fn compute_squeeze_indicators(
    bars: &[Bar1h],
    funding_events: &[(i64, f64)],
    ema_exit_period: usize,
) -> SqueezeIndicators {
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let qvs: Vec<f64> = bars.iter().map(|b| b.quote_volume).collect();
    let ots: Vec<i64> = bars.iter().map(|b| b.open_time_ms).collect();

    let ema_exit = ema_vec(&closes, ema_exit_period);
    let ema168 = ema_vec(&closes, 168);
    let atr24 = wilder_atr_vec(bars, 24);
    let avg_qv24 = rolling_mean_vec(&qvs, 24);
    let avg_daily_qv7 = rolling_mean_vec(&qvs, 168).into_iter().map(|v| v * 24.0).collect();
    let last_funding = align_last_funding_strict(&ots, funding_events);

    SqueezeIndicators {
        ema_exit,
        ema168,
        atr24,
        avg_qv24,
        avg_daily_qv7,
        last_funding,
    }
}

pub(crate) struct SqueezeCandidate {
    pub score: f64,
    pub sym: String,
    pub close_px: f64,
    pub atr24: f64,
    pub ema_exit_px: f64,
    pub fr_bp: f64,
    pub vol_ratio: f64,
    pub interval_h: i64,
}

impl SqueezeState {
    pub(crate) fn record_closed_trade_exact(
        &mut self,
        ts_ms: i64,
        pos: &SqueezePosition,
        exit_px: f64,
        pnl_price: f64,
        exit_fee: f64,
        reason: &str,
    ) {
        if !pos.is_live {
            self.cash += pnl_price - exit_fee;
        }
        self.total_fees += exit_fee;

        let total_fee = pos.fee_usd + exit_fee;
        let net_pnl = pnl_price - total_fee + pos.funding_usd;
        let risk_usd = pos.risk_usd.max(1e-9);
        let r_mult = net_pnl / risk_usd;
        self.realized_pnl += net_pnl;

        let expected_exit_px = if reason == "SL" && pos.sl_px > 0.0 {
            pos.sl_px
        } else {
            exit_px
        };
        let slip_per_unit = exit_px - expected_exit_px;
        let slippage_usd = pos.qty * slip_per_unit;
        let slippage_bps = if expected_exit_px > 0.0 {
            slip_per_unit / expected_exit_px * 10_000.0
        } else {
            0.0
        };
        self.total_slippage_usd += slippage_usd;

        self.trades.push(SqueezeClosedTrade {
            symbol: pos.symbol.clone(),
            side: pos.side,
            entry_ts: pos.entry_ts,
            exit_ts: ts_ms,
            hold_hours: ((ts_ms - pos.entry_ts) / HOUR_MS).max(0),
            entry_px: pos.entry_px,
            exit_px,
            sl_px: pos.sl_px,
            sl_pct: pos.sl_pct,
            qty: pos.qty,
            notional: pos.qty * pos.entry_px,
            risk_usd,
            net_pnl,
            r_mult,
            fee_usd: total_fee,
            funding_usd: pos.funding_usd,
            expected_exit_px,
            slippage_usd,
            slippage_bps,
            entry_funding_bp: pos.entry_funding_bp,
            entry_vol_ratio: pos.entry_vol_ratio,
            funding_interval_h: pos.funding_interval_h,
            reason: reason.into(),
        });
        if self.trades.len() > 500 {
            let drain = self.trades.len() - 500;
            self.trades.drain(0..drain);
        }

        if self.config.cooldown_hours > 0 {
            self.cooldowns
                .insert(pos.symbol.clone(), ts_ms + self.config.cooldown_hours * HOUR_MS);
        }

        self.roll_daily_breaker(ts_ms);
        self.daily_r_pnl += r_mult;
        if self.config.daily_loss_limit_r > 0.0 && self.daily_r_pnl <= -self.config.daily_loss_limit_r {
            if !self.daily_breaker_active {
                self.daily_breaker_active = true;
                self.log_event(
                    ts_ms,
                    "BREAKER",
                    "",
                    format!(
                        "触发日内熔断：今日已实现 {:+.2}R <= -{:.1}R，暂停新开仓至次日 UTC 00:00",
                        self.daily_r_pnl, self.config.daily_loss_limit_r
                    ),
                );
            }
        }

        let slip_note = if slippage_usd.abs() >= 0.10 {
            format!(" · 滑点 {:+.2} USDT ({:+.0}bp)", slippage_usd, slippage_bps)
        } else {
            String::new()
        };
        let mode_tag = if pos.is_live { "轧空实盘多" } else { "轧空多" };
        self.log_event(
            ts_ms,
            reason,
            &pos.symbol,
            format!(
                "[{mode_tag}] {} {} 平仓 @ {:.6} · {:+.2} USDT ({:+.2}R · 资金费 {:+.2}){}",
                pos.symbol, reason, exit_px, net_pnl, r_mult, pos.funding_usd, slip_note
            ),
        );
    }

    pub(crate) fn record_closed_trade(
        &mut self,
        ts_ms: i64,
        pos: &SqueezePosition,
        exit_px: f64,
        exit_cost_bps: f64,
        reason: &str,
    ) {
        let pnl_price = pos.qty * (exit_px - pos.entry_px);
        let exit_fee = pos.qty * exit_px * (exit_cost_bps / 10_000.0);
        self.record_closed_trade_exact(ts_ms, pos, exit_px, pnl_price, exit_fee, reason);
    }

    pub fn recompute_stats(
        &mut self,
        mark_prices: &HashMap<String, f64>,
        ts_ms: i64,
        record_history: bool,
    ) -> f64 {
        let mut unreal = 0.0;
        let mut gross_notional = 0.0;

        for (sym, pos) in self.positions.iter_mut() {
            let px = mark_prices.get(sym).copied().filter(|&v| v > 0.0).unwrap_or(pos.mark_px);
            pos.mark_px = px;
            let u_pnl = pos.qty * (px - pos.entry_px);
            let notional = pos.qty * px;
            pos.notional = notional;
            pos.unreal_pnl = u_pnl;
            pos.unreal_r = u_pnl / pos.risk_usd.max(1e-9);
            if pos.unreal_r > pos.peak_r {
                pos.peak_r = pos.unreal_r;
            }
            pos.hold_hours = ((ts_ms - pos.entry_ts) / HOUR_MS).max(0);
            unreal += u_pnl;
            gross_notional += notional;
        }

        let cap = self.capital.max(1e-9);
        let prev_unreal = self.unrealized_pnl;
        self.unrealized_pnl = unreal;
        self.gross_notional = gross_notional;

        let (equity, curve_eq) = if self.mode == "live" && self.last_live_sync_ms > 0 {
            let live_eq = (self.equity + (unreal - prev_unreal)).max(0.0);
            let strat_pnl = self.strategy_pnl();
            let strat_eq = cap + strat_pnl;
            self.equity = live_eq;
            self.pnl = strat_pnl;
            self.pnl_pct = strat_pnl / cap * 100.0;
            (live_eq, strat_eq)
        } else {
            let eq = self.cash + unreal;
            self.equity = eq;
            self.pnl = eq - cap;
            self.pnl_pct = (eq / cap - 1.0) * 100.0;
            (eq, eq)
        };
        if curve_eq > self.peak_equity {
            self.peak_equity = curve_eq;
        }
        let dd = if self.peak_equity > 0.0 {
            (self.peak_equity - curve_eq) / self.peak_equity * 100.0
        } else {
            0.0
        };
        if dd > self.max_dd_pct {
            self.max_dd_pct = dd;
        }
        self.gross_leverage = if equity > 0.0 { gross_notional / equity } else { 0.0 };

        let n_trades = self.trades.len();
        if n_trades > 0 {
            let wins = self.trades.iter().filter(|t| t.net_pnl > 0.0).count();
            let gp: f64 = self.trades.iter().filter(|t| t.net_pnl > 0.0).map(|t| t.net_pnl).sum();
            let gl: f64 = self
                .trades
                .iter()
                .filter(|t| t.net_pnl <= 0.0)
                .map(|t| t.net_pnl.abs())
                .sum();
            let sum_r: f64 = self.trades.iter().map(|t| t.r_mult).sum();
            let fund_r: f64 = self
                .trades
                .iter()
                .map(|t| t.funding_usd / t.risk_usd.max(1e-9))
                .sum();
            self.win_rate = (wins as f64) / (n_trades as f64) * 100.0;
            self.profit_factor = if gl > 1e-9 { gp / gl } else if gp > 0.0 { 99.0 } else { 0.0 };
            self.total_r = sum_r;
            self.avg_r = sum_r / (n_trades as f64);
            self.funding_r = fund_r;
            self.price_r = sum_r - fund_r;
        } else {
            self.win_rate = 0.0;
            self.profit_factor = 0.0;
            self.total_r = 0.0;
            self.avg_r = 0.0;
            self.funding_r = 0.0;
            self.price_r = 0.0;
        }

        self.last_update = ts_ms;
        self.next_bar_ms = (ts_ms.div_euclid(HOUR_MS) + 1) * HOUR_MS;
        self.days_elapsed = ((ts_ms - self.started_at) as f64 / (DAY_MS as f64)).max(0.0);

        if record_history {
            self.record_history_point(ts_ms, curve_eq, self.gross_leverage);
        }
        equity
    }

    /// 30s intrabar mark-to-market & immediate hard-SL protection check.
    pub fn process_intrabar_marks(&mut self, mark_prices: &HashMap<String, f64>, ts_ms: i64) {
        self.roll_daily_breaker(ts_ms);
        let syms: Vec<String> = self.positions.keys().cloned().collect();
        for sym in syms {
            let Some(&px) = mark_prices.get(&sym) else { continue };
            if px <= 0.0 {
                continue;
            }
            let hit_sl = self.positions.get(&sym).map(|p| px <= p.sl_px).unwrap_or(false);
            if hit_sl {
                if let Some(pos) = self.positions.remove(&sym) {
                    let sl_bps = self.config.sl_cost_bps;
                    self.record_closed_trade(ts_ms, &pos, px, sl_bps, "SL");
                }
            }
        }
        self.recompute_stats(mark_prices, ts_ms, true);
    }

    /// Process a single closed 1h bar (`bar_open_ts`) strictly causally:
    ///   1) Accrue strictly hour-snapped funding settled in `(last_fund_ts, bar_open_ts]`
    ///   2) Check Hard SL -> EMA exit (if `hold_bars >= ema_min_hold`) -> TIME exit
    ///   3) Rank crypto-only Top-N liquid universe & scan fresh 7d negative-funding 8h breakouts
    ///   4) Open new positions (when `allow_new_entries == true`) at next-open / live mark
    pub fn process_closed_bar_with_opts(
        &mut self,
        bar_open_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_classes: &HashMap<String, String>,
        live_marks: Option<&HashMap<String, f64>>,
        allow_new_entries: bool,
    ) {
        let bar_close_ts = bar_open_ts + HOUR_MS;
        self.roll_daily_breaker(bar_close_ts);

        let ema_period = self.config.ema_exit_period;
        let mut ind_map: HashMap<String, (usize, SqueezeIndicators)> = HashMap::new();
        let mut close_marks: HashMap<String, f64> = HashMap::new();

        for (sym, bars) in bars_by_sym {
            if let Some(idx) = bars.iter().position(|b| b.open_time_ms == bar_open_ts) {
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                let ind = compute_squeeze_indicators(&bars[..=idx], fev, ema_period);
                close_marks.insert(sym.clone(), bars[idx].close);
                ind_map.insert(sym.clone(), (idx, ind));
            }
        }

        // 1. Manage existing open positions on bar `bar_open_ts`
        let open_syms: Vec<String> = self.positions.keys().cloned().collect();
        for sym in open_syms {
            let Some(bars) = bars_by_sym.get(&sym) else { continue };
            let Some((idx, ind)) = ind_map.get(&sym) else { continue };
            let b = &bars[*idx];
            let ema_val = ind.ema_exit[*idx];

            // Strict hour-snapped funding accrual BEFORE SL check:
            // ONLY credit settlements `sh` in `(pos.last_fund_ts, bar_open_ts]` (settled before bar began!)
            if let Some(pos) = self.positions.get_mut(&sym) {
                if let Some(fev) = funding_by_sym.get(&sym) {
                    let fs = strict_funding_sum(fev, pos.last_fund_ts, bar_open_ts);
                    if fs != 0.0 {
                        // Long cashflow: negative rate => positive cashflow
                        let cf = -pos.qty * b.open * fs;
                        self.cash += cf;
                        self.total_funding += cf;
                        pos.funding_usd += cf;
                    }
                }
                if bar_open_ts > pos.last_fund_ts {
                    pos.last_fund_ts = bar_open_ts;
                }
                pos.hold_bars += 1;
                pos.ema_exit_px = ema_val;
            }

            let exit_action: Option<(f64, f64, String)> = if let Some(pos) = self.positions.get(&sym) {
                if b.low <= pos.sl_px {
                    let px = if b.open < pos.sl_px { b.open } else { pos.sl_px };
                    Some((px, self.config.sl_cost_bps, "SL".into()))
                } else if pos.hold_bars >= self.config.ema_min_hold && b.close < ema_val {
                    Some((b.close, self.config.exit_cost_bps, format!("EMA{ema_period}")))
                } else if pos.hold_bars >= pos.max_hold_hours {
                    Some((b.close, self.config.exit_cost_bps, "TIME".into()))
                } else {
                    None
                }
            } else {
                None
            };

            if let Some((px, cost_bps, reason)) = exit_action {
                if let Some(pos) = self.positions.remove(&sym) {
                    self.record_closed_trade(bar_close_ts, &pos, px, cost_bps, &reason);
                }
            }
        }

        // 2. Build dynamic Top-N crypto-only liquid universe (strictly causal qv7[idx - 1])
        let mut qv_rank: Vec<(f64, String)> = Vec::new();
        for (sym, (idx, ind)) in &ind_map {
            let cls = asset_classes.get(sym).map(|s| s.as_str()).unwrap_or("");
            if cls != "crypto" || is_major_excluded(sym) || *idx < 168 {
                continue;
            }
            let qv7 = ind.avg_daily_qv7[*idx - 1];
            if qv7 >= self.config.min_daily_vol_usd {
                qv_rank.push((qv7, sym.clone()));
            }
        }
        qv_rank.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        let top_syms: Vec<String> = qv_rank
            .iter()
            .take(self.config.top_n_liquid)
            .map(|x| x.1.clone())
            .collect();

        // Build market preview (prioritizing negative-funding 8h candidates first, then liquidity)
        let mut preview_rows: Vec<SqueezeMarketRow> = Vec::new();
        let mut neg_8h_cnt = 0usize;
        for (qv7, sym) in qv_rank.iter().take(self.config.top_n_liquid) {
            if let (Some(bars), Some((idx, ind))) = (bars_by_sym.get(sym), ind_map.get(sym)) {
                let cl = bars[*idx].close;
                let ret24 = if *idx >= 24 && bars[*idx - 24].close > 0.0 {
                    (cl / bars[*idx - 24].close - 1.0) * 100.0
                } else {
                    0.0
                };
                let prev_hi168 = bars[(*idx - 168)..*idx]
                    .iter()
                    .map(|b| b.high)
                    .fold(f64::NEG_INFINITY, f64::max);
                let dist_hi = if prev_hi168 > 0.0 {
                    (cl / prev_hi168 - 1.0) * 100.0
                } else {
                    0.0
                };
                let fr_bp = ind.last_funding[*idx] * 10_000.0;
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                let int_h = causal_funding_interval_hours(fev, bar_close_ts).unwrap_or(0);
                let qual_f = fr_bp <= self.config.max_funding_bp
                    && (!self.config.only_8h_funding || int_h >= 7);
                if qual_f {
                    neg_8h_cnt += 1;
                }
                preview_rows.push(SqueezeMarketRow {
                    symbol: sym.clone(),
                    price: cl,
                    ret24h: ret24,
                    daily_qv7_m: qv7 / 1e6,
                    funding_bp: fr_bp,
                    funding_interval_h: int_h,
                    dist_to_hi168_pct: dist_hi,
                    qualifies_funding: qual_f,
                });
            }
        }
        // Sort preview so qualifying negative-funding 8h candidates float to top, then lowest funding
        preview_rows.sort_by(|a, b| {
            b.qualifies_funding
                .cmp(&a.qualifies_funding)
                .then_with(|| {
                    a.funding_bp
                        .partial_cmp(&b.funding_bp)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| {
                    b.daily_qv7_m
                        .partial_cmp(&a.daily_qv7_m)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        preview_rows.truncate(32);

        self.universe.liquid_count = top_syms.len();
        self.universe.neg_funding_8h_count = neg_8h_cnt;
        self.universe.preview = preview_rows;

        // 3. Scan signals on Top-N crypto-only symbols
        struct Candidate {
            score: f64,
            sym: String,
            close_px: f64,
            atr24: f64,
            ema_exit_px: f64,
            fr_bp: f64,
            vol_ratio: f64,
            interval_h: i64,
        }
        let mut cands: Vec<Candidate> = Vec::new();
        for sym in &top_syms {
            let Some(bars) = bars_by_sym.get(sym) else { continue };
            let Some((idx, ind)) = ind_map.get(sym) else { continue };
            let i = *idx;
            if i < 340 {
                continue;
            }
            self.funnel.bars_scanned += 1;

            let cl = bars[i].close;
            let prev_cl = bars[i - 1].close;
            let atr = ind.atr24[i];
            let qv = bars[i].quote_volume;
            let avg_qv = ind.avg_qv24[i - 1];
            if cl <= 0.0 || prev_cl <= 0.0 || atr <= 0.0 || avg_qv <= 0.0 {
                continue;
            }
            if self.config.min_bar_qv_usd > 0.0 && qv < self.config.min_bar_qv_usd {
                continue;
            }

            let prev_hi = bars[(i - 168)..i]
                .iter()
                .map(|b| b.high)
                .fold(f64::NEG_INFINITY, f64::max);
            if !(cl > prev_hi && prev_cl <= prev_hi) {
                continue;
            }
            self.funnel.raw_breakout += 1;

            let vr = qv / avg_qv;
            if vr < self.config.vol_mult {
                self.funnel.vol_blocked += 1;
                continue;
            }
            if self.config.req_above_e168 && cl <= ind.ema168[i] {
                self.funnel.trend_blocked += 1;
                continue;
            }

            let fr_bp = ind.last_funding[i] * 10_000.0;
            if fr_bp > self.config.max_funding_bp {
                self.funnel.fund_blocked += 1;
                continue;
            }

            let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
            let interval_h = causal_funding_interval_hours(fev, bar_close_ts).unwrap_or(0);
            if self.config.only_8h_funding && interval_h < 7 {
                self.funnel.interval_blocked += 1;
                continue;
            }

            cands.push(Candidate {
                score: (-fr_bp) + vr,
                sym: sym.clone(),
                close_px: cl,
                atr24: atr,
                ema_exit_px: ind.ema_exit[i],
                fr_bp,
                vol_ratio: vr,
                interval_h,
            });
        }

        cands.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.sym.cmp(&b.sym))
        });

        // 4. Execute entries (at next bar's open / live mark)
        let eval_marks = live_marks.unwrap_or(&close_marks);
        if allow_new_entries && !cands.is_empty() {
            if self.daily_breaker_active {
                self.funnel.breaker_skipped += cands.len() as u64;
            } else {
                for cand in cands {
                    if self.positions.len() >= self.config.max_positions {
                        break;
                    }
                    if self.positions.contains_key(&cand.sym) {
                        continue;
                    }
                    if self.cooldowns.get(&cand.sym).copied().unwrap_or(0) > bar_close_ts {
                        continue;
                    }

                    let entry_px = live_marks
                        .and_then(|m| m.get(&cand.sym).copied())
                        .filter(|&v| v > 0.0)
                        .unwrap_or(cand.close_px);
                    let sl_px = entry_px - self.config.sl_atr * cand.atr24;
                    if sl_px <= 0.0 {
                        self.funnel.sl_rejected += 1;
                        continue;
                    }
                    let sl_pct = (entry_px - sl_px) / entry_px;
                    if sl_pct < self.config.min_sl_pct || sl_pct > self.config.max_sl_pct {
                        self.funnel.sl_rejected += 1;
                        continue;
                    }

                    let equity_now = self.recompute_stats(eval_marks, bar_close_ts, false);
                    let eq_base = if self.config.compounding {
                        equity_now
                    } else {
                        self.capital
                    };
                    if eq_base <= 0.0 {
                        continue;
                    }
                    let target_risk = eq_base * self.config.risk_per_trade;
                    let notional = (target_risk / sl_pct).min(eq_base * self.config.max_pos_lev);
                    if self.gross_notional + notional > eq_base * self.config.max_total_gross_lev
                        || notional < 20.0
                    {
                        continue;
                    }

                    let qty = notional / entry_px;
                    let entry_fee = notional * (self.config.entry_cost_bps / 10_000.0);
                    self.cash -= entry_fee;
                    self.total_fees += entry_fee;

                    let actual_risk_usd = notional * sl_pct;
                    let reason = format!(
                        "7d突破 · 量比{:.1}x · 费率{:+.2}bp ({}h结算)",
                        cand.vol_ratio, cand.fr_bp, cand.interval_h
                    );
                    self.positions.insert(
                        cand.sym.clone(),
                        SqueezePosition {
                            symbol: cand.sym.clone(),
                            side: 1,
                            entry_ts: bar_close_ts,
                            // Snap to entry hour so jittered settlements at `bar_close_ts + 15ms` are NEVER credited!
                            last_fund_ts: snap_hour(bar_close_ts),
                            entry_px,
                            mark_px: entry_px,
                            ema_exit_px: cand.ema_exit_px,
                            qty,
                            notional,
                            risk_usd: actual_risk_usd,
                            sl_px,
                            sl_pct,
                            max_hold_hours: self.config.max_hold_hours,
                            hold_bars: 0,
                            hold_hours: 0,
                            fee_usd: entry_fee,
                            funding_usd: 0.0,
                            unreal_pnl: 0.0,
                            unreal_r: 0.0,
                            peak_r: 0.0,
                            entry_funding_bp: cand.fr_bp,
                            entry_vol_ratio: cand.vol_ratio,
                            funding_interval_h: cand.interval_h,
                            reason: reason.clone(),
                            sl_order_id: None,
                            is_live: false,
                        },
                    );
                    self.funnel.entered += 1;
                    self.log_event(
                        bar_close_ts,
                        "ENTRY",
                        &cand.sym,
                        format!(
                            "[轧空多] {} 开多 @ {:.6} · 名义 ${:.0} · SL {:.6} (-{:.1}%) · {}",
                            cand.sym,
                            entry_px,
                            notional,
                            sl_px,
                            sl_pct * 100.0,
                            reason
                        ),
                    );
                }
            }
        }

        self.last_bar_ms = bar_open_ts;
        self.recompute_stats(eval_marks, bar_close_ts, true);
    }

    /// Strictly causal live closed-bar evaluator:
    /// updates `universe.preview`, `ema_exit_px`, and `hold_bars` on tracked live positions,
    /// and returns `(live_exits, entry_candidates)` without touching paper cash.
    pub(crate) fn scan_closed_bar_live(
        &mut self,
        bar_open_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_classes: &HashMap<String, String>,
        allow_new_entries: bool,
    ) -> (Vec<(String, String)>, Vec<SqueezeCandidate>) {
        let bar_close_ts = bar_open_ts + HOUR_MS;
        self.roll_daily_breaker(bar_close_ts);

        let ema_period = self.config.ema_exit_period;
        let mut ind_map: HashMap<String, (usize, SqueezeIndicators)> = HashMap::new();
        for (sym, bars) in bars_by_sym {
            if let Some(idx) = bars.iter().position(|b| b.open_time_ms == bar_open_ts) {
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                let ind = compute_squeeze_indicators(&bars[..=idx], fev, ema_period);
                ind_map.insert(sym.clone(), (idx, ind));
            }
        }

        // 1. Check EMA / TIME exits for open live positions (hard SL stays armed on Binance Algo engine)
        let mut exits: Vec<(String, String)> = Vec::new();
        let open_syms: Vec<String> = self.positions.keys().cloned().collect();
        for sym in open_syms {
            let Some(bars) = bars_by_sym.get(&sym) else { continue };
            let Some((idx, ind)) = ind_map.get(&sym) else { continue };
            let b = &bars[*idx];
            let ema_val = ind.ema_exit[*idx];
            if let Some(pos) = self.positions.get_mut(&sym) {
                pos.ema_exit_px = ema_val;
                pos.hold_hours = ((bar_close_ts - pos.entry_ts) / HOUR_MS).max(0);
                pos.hold_bars = pos.hold_hours as usize;
                if pos.hold_bars >= self.config.ema_min_hold && b.close < ema_val {
                    exits.push((sym.clone(), format!("EMA{ema_period}")));
                } else if pos.hold_bars >= pos.max_hold_hours {
                    exits.push((sym.clone(), "TIME".into()));
                }
            }
        }

        // 2. Build dynamic Top-N crypto-only liquid universe & preview
        let mut qv_rank: Vec<(f64, String)> = Vec::new();
        for (sym, (idx, ind)) in &ind_map {
            let cls = asset_classes.get(sym).map(|s| s.as_str()).unwrap_or("");
            if cls != "crypto" || is_major_excluded(sym) || *idx < 168 {
                continue;
            }
            let qv7 = ind.avg_daily_qv7[*idx - 1];
            if qv7 >= self.config.min_daily_vol_usd {
                qv_rank.push((qv7, sym.clone()));
            }
        }
        qv_rank.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        let top_syms: Vec<String> = qv_rank
            .iter()
            .take(self.config.top_n_liquid)
            .map(|x| x.1.clone())
            .collect();

        let mut preview_rows: Vec<SqueezeMarketRow> = Vec::new();
        let mut neg_8h_cnt = 0usize;
        for (qv7, sym) in qv_rank.iter().take(self.config.top_n_liquid) {
            if let (Some(bars), Some((idx, ind))) = (bars_by_sym.get(sym), ind_map.get(sym)) {
                let cl = bars[*idx].close;
                let ret24 = if *idx >= 24 && bars[*idx - 24].close > 0.0 {
                    (cl / bars[*idx - 24].close - 1.0) * 100.0
                } else {
                    0.0
                };
                let prev_hi168 = bars[(*idx - 168)..*idx]
                    .iter()
                    .map(|b| b.high)
                    .fold(f64::NEG_INFINITY, f64::max);
                let dist_hi = if prev_hi168 > 0.0 {
                    (cl / prev_hi168 - 1.0) * 100.0
                } else {
                    0.0
                };
                let fr_bp = ind.last_funding[*idx] * 10_000.0;
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                let int_h = causal_funding_interval_hours(fev, bar_close_ts).unwrap_or(0);
                let qual_f = fr_bp <= self.config.max_funding_bp
                    && (!self.config.only_8h_funding || int_h >= 7);
                if qual_f {
                    neg_8h_cnt += 1;
                }
                preview_rows.push(SqueezeMarketRow {
                    symbol: sym.clone(),
                    price: cl,
                    ret24h: ret24,
                    daily_qv7_m: qv7 / 1e6,
                    funding_bp: fr_bp,
                    funding_interval_h: int_h,
                    dist_to_hi168_pct: dist_hi,
                    qualifies_funding: qual_f,
                });
            }
        }
        preview_rows.sort_by(|a, b| {
            b.qualifies_funding
                .cmp(&a.qualifies_funding)
                .then_with(|| a.funding_bp.partial_cmp(&b.funding_bp).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| b.daily_qv7_m.partial_cmp(&a.daily_qv7_m).unwrap_or(std::cmp::Ordering::Equal))
        });
        preview_rows.truncate(32);

        self.universe.liquid_count = top_syms.len();
        self.universe.neg_funding_8h_count = neg_8h_cnt;
        self.universe.preview = preview_rows;

        if !allow_new_entries {
            return (exits, Vec::new());
        }
        if self.daily_breaker_active {
            self.funnel.breaker_skipped += 1;
            return (exits, Vec::new());
        }

        // 3. Scan fresh 7d negative-funding 8h breakouts
        let mut cands: Vec<SqueezeCandidate> = Vec::new();
        for sym in &top_syms {
            let Some(bars) = bars_by_sym.get(sym) else { continue };
            let Some((idx, ind)) = ind_map.get(sym) else { continue };
            let i = *idx;
            if i < 340 {
                continue;
            }
            self.funnel.bars_scanned += 1;

            let cl = bars[i].close;
            let prev_cl = bars[i - 1].close;
            let atr = ind.atr24[i];
            let qv = bars[i].quote_volume;
            let avg_qv = ind.avg_qv24[i - 1];
            if cl <= 0.0 || prev_cl <= 0.0 || atr <= 0.0 || avg_qv <= 0.0 {
                continue;
            }
            if self.config.min_bar_qv_usd > 0.0 && qv < self.config.min_bar_qv_usd {
                continue;
            }

            let prev_hi = bars[(i - 168)..i]
                .iter()
                .map(|b| b.high)
                .fold(f64::NEG_INFINITY, f64::max);
            if !(cl > prev_hi && prev_cl <= prev_hi) {
                continue;
            }
            self.funnel.raw_breakout += 1;

            let vr = qv / avg_qv;
            if vr < self.config.vol_mult {
                self.funnel.vol_blocked += 1;
                continue;
            }
            if self.config.req_above_e168 && cl <= ind.ema168[i] {
                self.funnel.trend_blocked += 1;
                continue;
            }

            let fr_bp = ind.last_funding[i] * 10_000.0;
            if fr_bp > self.config.max_funding_bp {
                self.funnel.fund_blocked += 1;
                continue;
            }

            let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
            let interval_h = causal_funding_interval_hours(fev, bar_close_ts).unwrap_or(0);
            if self.config.only_8h_funding && interval_h < 7 {
                self.funnel.interval_blocked += 1;
                continue;
            }

            cands.push(SqueezeCandidate {
                score: (-fr_bp) + vr,
                sym: sym.clone(),
                close_px: cl,
                atr24: atr,
                ema_exit_px: ind.ema_exit[i],
                fr_bp,
                vol_ratio: vr,
                interval_h,
            });
        }

        cands.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.sym.cmp(&b.sym))
        });

        (exits, cands)
    }

    pub fn flatten_all(&mut self, mark_prices: &HashMap<String, f64>, ts_ms: i64) -> usize {
        let syms: Vec<String> = self.positions.keys().cloned().collect();
        let count = syms.len();
        let cost_bps = self.config.exit_cost_bps;
        for sym in syms {
            if let Some(pos) = self.positions.remove(&sym) {
                let px = mark_prices
                    .get(&sym)
                    .copied()
                    .filter(|&v| v > 0.0)
                    .unwrap_or(pos.mark_px);
                self.record_closed_trade(ts_ms, &pos, px, cost_bps, "FLATTEN");
            }
        }
        self.config.running = false;
        self.running = false;
        self.status_text = "已全平并暂停".into();
        self.recompute_stats(mark_prices, ts_ms, true);
        count
    }
}
