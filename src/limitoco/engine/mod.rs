//! Offline-testable Limit-OCO shadow ledger, shared universe scanner, and 60s intrabar state machine.

mod intrabar;
mod shadow;
mod universe;

use crate::limitoco::signals::ema_vec;
use crate::limitoco::{
    Bar1h, ClosedTrade, LimitOcoState, OpenPosition, PendingOrder, SleeveStat, DAY_MS, HOUR_MS,
};
use std::collections::HashMap;

impl LimitOcoState {
    pub(in crate::limitoco) fn combine_exit_with_partial(
        pos: &OpenPosition,
        rem_exit_px: f64,
        rem_exit_fee: f64,
        rem_pnl_price: f64,
    ) -> (f64, f64, f64) {
        if (pos.tp1_filled || pos.tp2_filled) && pos.tp1_filled_qty > 0.0 {
            let tot_qty = (pos.tp1_filled_qty + pos.qty).max(1e-12);
            let vwap = (pos.tp1_filled_qty * pos.tp1_fill_px + pos.qty * rem_exit_px) / tot_qty;
            (
                vwap,
                pos.partial_exit_fee + rem_exit_fee,
                pos.partial_realized_pnl + rem_pnl_price,
            )
        } else {
            (rem_exit_px, rem_exit_fee, rem_pnl_price)
        }
    }

    pub(in crate::limitoco) fn apply_shadow_tp1_fill(&mut self, ts_ms: i64, pos: &mut OpenPosition) {
        if !pos.has_partial_tp() || pos.tp1_filled {
            return;
        }
        let orig = pos.effective_orig_qty();
        let q1 = if pos.tp1_qty > 0.0 && pos.tp1_qty < pos.qty {
            pos.tp1_qty
        } else {
            let frac = if pos.tp1_frac > 0.05 && pos.tp1_frac < 0.95 {
                pos.tp1_frac
            } else {
                0.5
            };
            orig * frac
        };
        let q2 = (pos.qty - q1).max(0.0);
        if q1 <= 0.0 || q2 <= 0.0 {
            return;
        }
        let pnl1 = q1 * if pos.side == 1 { pos.tp_px - pos.entry_px } else { pos.entry_px - pos.tp_px };
        let fee1 = q1 * pos.tp_px * self.config.maker_fee;
        self.cash += pnl1 - fee1;
        self.total_fees += fee1;
        pos.partial_realized_pnl += pnl1;
        pos.partial_exit_fee += fee1;
        pos.tp1_filled = true;
        let prev_q = pos.tp1_filled_qty.max(0.0);
        let new_q = prev_q + q1;
        pos.tp1_fill_px = if prev_q > 0.0 {
            (prev_q * pos.tp1_fill_px + q1 * pos.tp_px) / new_q.max(1e-12)
        } else {
            pos.tp_px
        };
        pos.tp1_filled_qty = new_q;
        pos.qty = q2;
        pos.notional = q2 * pos.tp_px;

        let side_cn = if pos.side == 1 { "做多" } else { "做空" };
        let net1 = pnl1 - fee1;
        let r1 = net1 / pos.risk_usd.max(1e-9);
        let tail_desc = if pos.has_d_partial_tp2() && !pos.tp2_filled {
            format!("余仓冲刺 TP2 {:.6} + EMA{} 追踪（原硬止损不变）", pos.tp2_px, pos.ema_exit_period)
        } else if pos.is_ema_trailing() {
            format!("余仓继续由 EMA{} 追踪（原硬止损不变）", pos.ema_exit_period)
        } else {
            format!("余仓冲刺 TP2 {:.6}", pos.tp2_px)
        };
        self.log_event(
            ts_ms,
            "TP1",
            &pos.symbol,
            &pos.sleeve,
            format!(
                "[{}] {} {} TP1 阶梯止盈 {:.0}% @ {:.6} · 落袋 {:+.2} USDT ({:+.2}R)，{}",
                pos.sleeve,
                pos.symbol,
                side_cn,
                (q1 / orig.max(1e-12)) * 100.0,
                pos.tp_px,
                net1,
                r1,
                tail_desc
            ),
        );
    }

    /// Record Sleeve D's 2nd pure partial skim (`30%@3.0R`) in Shadow mode while leaving the remaining tail on EMA18.
    pub(in crate::limitoco) fn apply_shadow_d_tp2_fill(&mut self, ts_ms: i64, pos: &mut OpenPosition) {
        if !pos.has_d_partial_tp2() || pos.tp2_filled {
            return;
        }
        let orig = pos.effective_orig_qty();
        let q2 = pos.tp2_qty.min((pos.qty * 0.99).max(0.0));
        let q_rem = (pos.qty - q2).max(0.0);
        if q2 <= 0.0 || q_rem <= 0.0 {
            return;
        }
        let pnl2 = q2 * (pos.tp2_px - pos.entry_px);
        let fee2 = q2 * pos.tp2_px * self.config.maker_fee;
        self.cash += pnl2 - fee2;
        self.total_fees += fee2;
        pos.partial_realized_pnl += pnl2;
        pos.partial_exit_fee += fee2;
        pos.tp2_filled = true;
        let prev_q = pos.tp1_filled_qty.max(0.0);
        let new_q = prev_q + q2;
        pos.tp1_fill_px = if prev_q > 0.0 {
            (prev_q * pos.tp1_fill_px + q2 * pos.tp2_px) / new_q.max(1e-12)
        } else {
            pos.tp2_px
        };
        pos.tp1_filled_qty = new_q;
        pos.qty = q_rem;
        pos.notional = q_rem * pos.tp2_px;

        let net2 = pnl2 - fee2;
        let r2 = net2 / pos.risk_usd.max(1e-9);
        self.log_event(
            ts_ms,
            "TP2",
            &pos.symbol,
            &pos.sleeve,
            format!(
                "[{}] {} 做多 TP2 二段落袋 {:.0}% @ {:.6} · 落袋 {:+.2} USDT ({:+.2}R)，剩余 {:.0}% 由 EMA{} 追踪",
                pos.sleeve,
                pos.symbol,
                (q2 / orig.max(1e-12)) * 100.0,
                pos.tp2_px,
                net2,
                r2,
                (q_rem / orig.max(1e-12)) * 100.0,
                pos.ema_exit_period
            ),
        );
    }

    pub(in crate::limitoco) fn record_closed_trade(
        &mut self,
        ts_ms: i64,
        pos: &OpenPosition,
        exit_px: f64,
        exit_fee: f64,
        pnl_price: f64,
        reason: &str,
    ) {
        // `pnl_price` and `exit_fee` are ALWAYS combined totals across the whole trade (TP1 + final close).
        // Apply only the remaining delta to `cash` and `total_fees` so TP1 partial realizations are never double-counted.
        let rem_pnl_delta = pnl_price - pos.partial_realized_pnl;
        let rem_fee_delta = (exit_fee - pos.partial_exit_fee).max(0.0);
        self.cash += rem_pnl_delta - rem_fee_delta;
        self.total_fees += rem_fee_delta;

        let total_fee = pos.fee_usd + exit_fee;
        let net_pnl = pnl_price - total_fee + pos.funding_usd;
        let risk_usd = pos.risk_usd.max(1e-9);
        let r_mult = net_pnl / risk_usd;
        self.realized_pnl += net_pnl;

        let orig_qty = pos.effective_orig_qty();
        let expected_exit_px = pos.expected_exit_px_for(reason, exit_px);
        let slip_per_unit = if pos.side == 1 {
            exit_px - expected_exit_px
        } else {
            expected_exit_px - exit_px
        };
        let slippage_usd = orig_qty * slip_per_unit;
        let slippage_bps = if expected_exit_px > 0.0 {
            slip_per_unit / expected_exit_px * 10_000.0
        } else {
            0.0
        };
        self.total_slippage_usd += slippage_usd;

        self.trades.push(ClosedTrade {
            sleeve: pos.sleeve.clone(),
            symbol: pos.symbol.clone(),
            side: pos.side,
            entry_ts: pos.entry_ts,
            exit_ts: ts_ms,
            hold_hours: ((ts_ms - pos.entry_ts) / HOUR_MS).max(0),
            entry_px: pos.entry_px,
            exit_px,
            sl_px: pos.sl_px,
            tp_px: pos.tp_px,
            tp2_px: pos.tp2_px,
            sl_pct: pos.sl_pct,
            tp_pct: pos.tp_pct,
            qty: orig_qty,
            notional: orig_qty * pos.entry_px,
            risk_usd,
            net_pnl,
            r_mult,
            fee_usd: total_fee,
            funding_usd: pos.funding_usd,
            expected_exit_px,
            slippage_usd,
            slippage_bps,
            reason: reason.into(),
        });
        if self.trades.len() > 500 {
            let drain = self.trades.len() - 500;
            self.trades.drain(0..drain);
        }

        let cd_h = self.config.cooldown_hours_for(&pos.sleeve);
        if cd_h > 0 {
            self.cooldowns.insert(
                format!("{}:{}", pos.sleeve, pos.symbol),
                ts_ms + cd_h * HOUR_MS,
            );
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
                    "",
                    format!(
                        "触发日内熔断：今日已实现 {:+.2}R <= -{:.1}R，暂停新开仓至次日 UTC 00:00",
                        self.daily_r_pnl, self.config.daily_loss_limit_r
                    ),
                );
            }
        }

        let side_cn = if pos.side == 1 { "做多" } else { "做空" };
        let slip_note = if slippage_usd.abs() >= 0.10 {
            format!(" · 滑点 {:+.2} USDT ({:+.0}bp)", slippage_usd, slippage_bps)
        } else {
            String::new()
        };
        self.log_event(
            ts_ms,
            reason,
            &pos.symbol,
            &pos.sleeve,
            format!(
                "[{}] {} {} {} 平仓 @ {:.6} · {:+.2} USDT ({:+.2}R){}",
                pos.sleeve, pos.symbol, side_cn, reason, exit_px, net_pnl, r_mult, slip_note
            ),
        );
    }

    pub fn recompute_stats(&mut self, mark_prices: &HashMap<String, f64>, ts_ms: i64, record_history: bool) -> f64 {
        let mut unreal = 0.0;
        let mut gross_notional = 0.0;
        let mut net_notional = 0.0;

        for (sym, pos) in self.positions.iter_mut() {
            let px = mark_prices.get(sym).copied().filter(|&v| v > 0.0).unwrap_or(pos.mark_px);
            pos.mark_px = px;
            let u_pnl = pos.qty * if pos.side == 1 { px - pos.entry_px } else { pos.entry_px - px };
            let notional = pos.qty * px;
            pos.notional = notional;
            pos.unreal_pnl = u_pnl;
            pos.unreal_r = u_pnl / pos.risk_usd.max(1e-9);
            pos.hold_hours = ((ts_ms - pos.entry_ts) / HOUR_MS).max(0);
            let tp_target = pos.effective_tp_target();
            pos.progress_pct = if pos.is_ema_trailing() || tp_target <= 0.0 {
                let r_dist = (pos.entry_px - pos.sl_px).abs().max(1e-12);
                if pos.side == 1 {
                    if px >= pos.entry_px {
                        ((px - pos.entry_px) / (2.0 * r_dist) * 100.0).min(100.0)
                    } else {
                        (-((pos.entry_px - px) / r_dist * 100.0)).max(-100.0)
                    }
                } else if px <= pos.entry_px {
                    ((pos.entry_px - px) / (2.0 * r_dist) * 100.0).min(100.0)
                } else {
                    (-((px - pos.entry_px) / r_dist * 100.0)).max(-100.0)
                }
            } else if pos.side == 1 {
                if px >= pos.entry_px {
                    ((px - pos.entry_px) / (tp_target - pos.entry_px).max(1e-12) * 100.0).min(100.0)
                } else {
                    (-((pos.entry_px - px) / (pos.entry_px - pos.sl_px).max(1e-12) * 100.0)).max(-100.0)
                }
            } else if px <= pos.entry_px {
                ((pos.entry_px - px) / (pos.entry_px - tp_target).max(1e-12) * 100.0).min(100.0)
            } else {
                (-((px - pos.entry_px) / (pos.sl_px - pos.entry_px).max(1e-12) * 100.0)).max(-100.0)
            };
            unreal += u_pnl;
            gross_notional += notional;
            net_notional += notional * (pos.side as f64);
        }

        for (sym, pend) in self.pending.iter_mut() {
            let px = mark_prices.get(sym).copied().filter(|&v| v > 0.0).unwrap_or(pend.mark_px);
            pend.mark_px = px;
            pend.dist_to_fill_pct = if pend.side == 1 {
                (px - pend.limit_px) / px.max(1e-12) * 100.0
            } else {
                (pend.limit_px - px) / px.max(1e-12) * 100.0
            };
        }

        let cap = self.capital.max(1e-9);
        let prev_unreal = self.unrealized_pnl;
        self.unrealized_pnl = unreal;
        self.gross_notional = gross_notional;
        self.net_notional = net_notional;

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
        self.gross_leverage = if equity > 0.0 { gross_notional / equity } else { 0.0 };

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
        self.days_elapsed = ((ts_ms - self.started_at) as f64 / DAY_MS as f64).max(0.0);
        self.last_update = ts_ms;
        self.next_bar_ms = (ts_ms.div_euclid(HOUR_MS) + 1) * HOUR_MS;

        // Prune expired cooldowns
        self.cooldowns.retain(|_, &mut until| until > ts_ms);

        // Aggregate trade metrics
        if !self.trades.is_empty() {
            let mut wins = 0usize;
            let mut w_sum = 0.0;
            let mut l_sum = 0.0;
            let mut tot_r = 0.0;
            for t in &self.trades {
                tot_r += t.r_mult;
                if t.net_pnl > 0.0 {
                    wins += 1;
                    w_sum += t.net_pnl;
                } else {
                    l_sum += t.net_pnl.abs();
                }
            }
            self.win_rate = (wins as f64) / (self.trades.len() as f64) * 100.0;
            self.profit_factor = if l_sum > 1e-9 { w_sum / l_sum } else if w_sum > 0.0 { 99.0 } else { 0.0 };
            self.total_r = tot_r;
            self.avg_r = tot_r / (self.trades.len() as f64);
        } else {
            self.win_rate = 0.0;
            self.profit_factor = 0.0;
            self.total_r = 0.0;
            self.avg_r = 0.0;
        }

        for (slv, max_p) in [
            ("A", self.config.sleeve_a_max_pos),
            ("B", self.config.sleeve_b_max_pos),
            ("C", self.config.sleeve_c_max_pos),
            ("D", self.config.sleeve_d_max_pos),
            ("E", self.config.sleeve_e_max_pos),
        ] {
            let mut trades_n = 0usize;
            let mut wins_n = 0usize;
            let mut ws = 0.0;
            let mut ls = 0.0;
            let mut sum_r = 0.0;
            let mut net_pnl = 0.0;
            for t in &self.trades {
                if t.sleeve == slv {
                    trades_n += 1;
                    sum_r += t.r_mult;
                    net_pnl += t.net_pnl;
                    if t.net_pnl > 0.0 {
                        wins_n += 1;
                        ws += t.net_pnl;
                    } else {
                        ls += t.net_pnl.abs();
                    }
                }
            }
            let open_n = self.positions.values().filter(|p| p.sleeve == slv).count();
            let pend_n = self.pending.values().filter(|p| p.sleeve == slv).count();
            self.sleeve_stats.insert(
                slv.into(),
                SleeveStat {
                    open: open_n,
                    max: max_p,
                    pending: pend_n,
                    trades: trades_n,
                    wins: wins_n,
                    win_rate: if trades_n > 0 { (wins_n as f64) / (trades_n as f64) * 100.0 } else { 0.0 },
                    sum_r,
                    net_pnl,
                    pf: if ls > 1e-9 { ws / ls } else if ws > 0.0 { 99.0 } else { 0.0 },
                },
            );
        }

        if record_history {
            self.record_history_point(ts_ms, curve_eq, self.gross_leverage);
        }
        equity
    }

    /// Record an equity/leverage point using fixed 5-minute time buckets.
    /// Within the same 5-minute bucket (e.g. 12:00..12:04:59), the latest point is updated in place
    /// so the curve tip stays real-time; crossing any 5-minute boundary ALWAYS appends a new point
    /// (preventing sliding-window overwrite starvation under 5s/30s ticks).
    pub fn record_history_point(&mut self, ts_ms: i64, equity: f64, gross_lev: f64) {
        if !equity.is_finite() || equity <= 0.0 {
            return;
        }
        const BUCKET_MS: i64 = 5 * 60_000;
        let pt = (
            ts_ms,
            (equity * 100.0).round() / 100.0,
            (gross_lev * 1000.0).round() / 1000.0,
        );
        if let Some(last) = self.history.last_mut() {
            if ts_ms < last.0 {
                return;
            }
            if ts_ms.div_euclid(BUCKET_MS) == last.0.div_euclid(BUCKET_MS) {
                *last = pt;
            } else {
                self.history.push(pt);
            }
        } else {
            self.history.push(pt);
        }

        if self.history.len() > 2500 {
            let cutoff = ts_ms - 48 * HOUR_MS;
            let mut compacted: Vec<(i64, f64, f64)> = Vec::with_capacity(self.history.len());
            for &item in &self.history {
                if item.0 < cutoff {
                    if let Some(prev) = compacted.last_mut() {
                        if item.0.div_euclid(HOUR_MS) == prev.0.div_euclid(HOUR_MS) {
                            *prev = item;
                            continue;
                        }
                    }
                }
                compacted.push(item);
            }
            if compacted.len() > 4000 {
                let drain = compacted.len() - 4000;
                compacted.drain(0..drain);
            }
            self.history = compacted;
        }
    }

    pub(in crate::limitoco) fn pending_runaway_px(&self, pend: &PendingOrder) -> (f64, f64) {
        if pend.sleeve == "B" && self.config.b_pend_runaway_frac > 0.0 {
            let frac = self.config.b_pend_runaway_frac.clamp(0.10, 1.0);
            let px = pend.limit_px + frac * (pend.tp_px - pend.limit_px);
            (px, frac)
        } else if pend.sleeve == "C" && self.config.c_pend_runaway_frac > 0.0 {
            let frac = self.config.c_pend_runaway_frac.clamp(0.10, 1.0);
            let anchor = if pend.signal_close > 0.0 {
                pend.signal_close
            } else {
                pend.limit_px
            };
            let px = if pend.tp_px > anchor {
                anchor + frac * (pend.tp_px - anchor)
            } else {
                pend.tp_px
            };
            (px, frac)
        } else {
            (pend.tp_px, 1.0)
        }
    }


    /// 计算指定已收盘 `bar_ts` 的严格因果 BTC 3h 收益率；缺失或样本不足时返回 `0.0`。
    pub(in crate::limitoco) fn closed_bar_btc_ret3h(
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
    ) -> f64 {
        bars_by_sym
            .get("BTCUSDT")
            .and_then(|bars| {
                let idx = bars.iter().rposition(|b| b.open_time_ms == bar_ts)?;
                if idx >= 3 && bars[idx - 3].close > 1e-12 {
                    Some(bars[idx].close / bars[idx - 3].close - 1.0)
                } else {
                    None
                }
            })
            .unwrap_or(0.0)
    }

    /// 供实盘模式在每个整点收盘时评估闭盘离场信号：
    /// 1) 策略 D 的 EMA 趋势追踪离场与超时平仓 (`EMA18` / `TIME`)；
    /// 2) V3.5 策略 B 持仓浮亏遇 BTC 3h 急拉主动撤离 (`B_V_EXIT`)，仅在整点收盘窗口内 (`allow_b_evac`) 触发，防冷启动陈旧平仓。
    /// 返回需要立即市价平仓的 `(symbol, reason)` 列表。
    pub(in crate::limitoco) fn evaluate_live_closed_bar_exits(
        &mut self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        allow_b_evac: bool,
    ) -> Vec<(String, String)> {
        let bar_close_ms = bar_ts + HOUR_MS;
        let btc_ret3h = Self::closed_bar_btc_ret3h(bar_ts, bars_by_sym);
        let b_evac_active = allow_b_evac && self.config.b_evac_triggered(btc_ret3h);

        let mut exits = Vec::new();
        let mut evac_logs: Vec<(String, f64)> = Vec::new();
        for (sym, pos) in self.positions.iter_mut() {
            if pos.is_ema_trailing() {
                let elapsed_h = ((bar_close_ms - pos.entry_ts) / HOUR_MS).max(0) as usize;
                pos.hold_bars = (pos.hold_bars + 1).max(elapsed_h);
                pos.hold_hours = elapsed_h as i64;

                if let Some(bars) = bars_by_sym.get(sym) {
                    if let Some(idx) = bars.iter().rposition(|b| b.open_time_ms == bar_ts) {
                        let closes: Vec<f64> = bars[..=idx].iter().map(|x| x.close).collect();
                        let ema_val = ema_vec(&closes, pos.ema_exit_period)[idx];
                        pos.ema_exit_px = ema_val;
                        if pos.hold_bars >= pos.ema_min_hold && bars[idx].close < ema_val {
                            exits.push((sym.clone(), format!("EMA{}", pos.ema_exit_period)));
                            continue;
                        }
                    }
                }
                if pos.hold_bars >= pos.max_hold_bars {
                    exits.push((sym.clone(), "TIME".into()));
                }
            } else if b_evac_active && pos.sleeve == "B" && pos.side == -1 && pos.entry_ts < bar_close_ms {
                if let Some(bars) = bars_by_sym.get(sym) {
                    if let Some(idx) = bars.iter().rposition(|b| b.open_time_ms == bar_ts) {
                        let cl = bars[idx].close;
                        let u_net = pos.partial_realized_pnl - pos.partial_exit_fee
                            + pos.qty * (pos.entry_px - cl)
                            + pos.funding_usd
                            - pos.fee_usd;
                        if u_net < 0.0 {
                            let u_r = u_net / pos.risk_usd.max(1e-9);
                            exits.push((sym.clone(), "B_V_EXIT".into()));
                            evac_logs.push((sym.clone(), u_r));
                        }
                    }
                }
            }
        }
        for (sym, u_r) in evac_logs {
            self.log_event(
                bar_close_ms,
                "WARN",
                &sym,
                "B",
                format!(
                    "[B] {} 触发 V3.5 BTC3h急拉浮亏撤离 (BTC3h {:+.2}% ≥ {:.1}% · 浮亏 {:+.2}R)，发起市价平仓",
                    sym,
                    btc_ret3h * 100.0,
                    self.config.b_btc_3h_evac_pct * 100.0,
                    u_r
                ),
            );
        }
        exits
    }


    /// Shared shadow GTX pending-order fill -> `OpenPosition` promotion (used by both closed-bar & intrabar paths).
    /// Returns `Some(notional)` if the position opened and survived same-bar/tick SL check, or `None` if skipped / `FILL_BAR_SL`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fill_shadow_pending_order(
        &mut self,
        sym: String,
        pend: &PendingOrder,
        ts_ms: i64,
        mark_px: f64,
        sl_hit_now: bool,
        equity: f64,
        gross_notional: f64,
        asset_class_by_sym: &HashMap<String, String>,
        is_intrabar: bool,
    ) -> Option<f64> {
        let lim = pend.limit_px;
        let abc_open = self.positions.values().filter(|p| p.is_abc_pool()).count();
        let slv_pos_n = self.positions.values().filter(|p| p.sleeve == pend.sleeve).count();
        let slv_same_n = self
            .positions
            .values()
            .filter(|p| p.sleeve == pend.sleeve && p.side == pend.side)
            .count();
        let slv_max = self.config.max_pos_for(&pend.sleeve);
        let slv_ss_max = self.config.max_same_side_for(&pend.sleeve, pend.side);
        if self.daily_breaker_active
            || abc_open >= self.config.max_total_positions
            || slv_pos_n >= slv_max
            || slv_same_n >= slv_ss_max
            || equity <= 0.0
            || self.positions.contains_key(&sym)
        {
            return None;
        }
        let sl_dist = (lim - pend.sl_px).abs() / lim;
        if sl_dist < self.config.min_sl_pct || sl_dist > self.config.max_sl_pct_for(&pend.sleeve) {
            return None;
        }
        let risk_mult = pend.effective_risk_mult();
        if risk_mult <= 0.0 {
            return None;
        }
        let size_base = if self.config.compounding { equity } else { self.capital };
        let risk_usd = size_base
            * self.config.risk_per_trade_for(&pend.sleeve)
            * self.config.risk_scale_for(&pend.sleeve, sl_dist)
            * risk_mult;
        let notional = (risk_usd / sl_dist).min(size_base * self.config.max_pos_lev);
        if gross_notional + notional > equity * self.config.max_total_gross_lev {
            return None;
        }

        let qty = notional / lim;
        let efee = notional * self.config.maker_fee;
        self.cash -= efee;
        self.total_fees += efee;
        self.funnel.filled += 1;

        let has_lad = pend.has_ladder();
        let (tp1_qty, tp2_qty, tp2_px, tp1_frac) = if has_lad {
            let q1 = qty * pend.tp1_frac;
            (q1, (qty - q1).max(0.0), pend.tp2_px, pend.tp1_frac)
        } else {
            (qty, 0.0, 0.0, 1.0)
        };
        let tp_pct = (pend.tp_px - lim).abs() / lim * 100.0;
        let pos_obj = OpenPosition {
            sleeve: pend.sleeve.clone(),
            symbol: sym.clone(),
            asset_class: asset_class_by_sym.get(&sym).cloned().unwrap_or_else(|| "crypto".into()),
            side: pend.side,
            entry_ts: ts_ms,
            last_fund_ts: ts_ms,
            entry_px: lim,
            mark_px,
            qty,
            orig_qty: qty,
            notional,
            risk_usd: notional * sl_dist,
            sl_px: pend.sl_px,
            tp_px: pend.tp_px,
            tp2_px,
            tp1_frac,
            tp1_qty,
            tp2_qty,
            sl_pct: sl_dist * 100.0,
            tp_pct,
            max_hold_bars: pend.max_hold_bars,
            max_hold_hours: pend.max_hold_bars,
            hold_bars: 0,
            hold_hours: 0,
            fee_usd: efee,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: pend.reason.clone(),
            sl_order_id: None,
            tp_order_id: None,
            tp2_order_id: None,
            tp1_filled: false,
            tp2_filled: false,
            tp1_fill_px: 0.0,
            tp1_filled_qty: 0.0,
            partial_realized_pnl: 0.0,
            partial_exit_fee: 0.0,
            ema_exit_px: 0.0,
            ema_exit_period: 0,
            ema_min_hold: 0,
            is_live: false,
        };

        if sl_hit_now {
            let pnl_p = qty * if pend.side == 1 { pend.sl_px - lim } else { lim - pend.sl_px };
            let sfee = qty * pend.sl_px * self.config.sl_cost;
            self.record_closed_trade(ts_ms, &pos_obj, pend.sl_px, sfee, pnl_p, "FILL_BAR_SL");
            return None;
        }

        let side_cn = if pend.side == 1 { "做多" } else { "做空" };
        let tp_note = if has_lad {
            format!("TP1 {:.6} / TP2 {:.6}", pend.tp_px, tp2_px)
        } else if is_intrabar {
            format!("TP {:.6}", pend.tp_px)
        } else {
            format!("TP {:.6} (+{:.1}%)", pend.tp_px, tp_pct)
        };
        let msg = if is_intrabar {
            format!(
                "[{}] {} {} 盘中 Maker 成交 @ {:.6}（市价 {:.6}）· 名义 ${:.0} · SL {:.6} / {}",
                pend.sleeve, sym, side_cn, lim, mark_px, notional, pend.sl_px, tp_note
            )
        } else {
            format!(
                "[{}] {} {} Maker成交 @ {:.6} · 名义 ${:.0} · SL {:.6} (-{:.1}%) / {}",
                pend.sleeve, sym, side_cn, lim, notional, pend.sl_px, sl_dist * 100.0, tp_note
            )
        };
        self.log_event(ts_ms, "FILL", &sym, &pend.sleeve, msg);
        self.positions.insert(sym, pos_obj);
        Some(notional)
    }
}
