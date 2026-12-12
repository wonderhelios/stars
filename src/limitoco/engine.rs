//! Offline-testable Limit-OCO shadow ledger & 60s intrabar execution state machine.

use super::signals::{
    apply_oi_filter_and_scale, build_btc_regime, build_candidate_radar, compute_indicators,
    detect_sleeve_a, detect_sleeve_b, detect_sleeve_c, detect_sleeve_d, ema_vec, snap_hour,
    strict_funding_sum, SeriesIndicators,
};
use super::{
    Bar1h, ClosedTrade, LimitOcoState, OiMetricsSnapshot, OpenPosition, PendingOrder, SignalOrder,
    SleeveStat, UniversePreviewRow, COMMODITY_SYMBOLS, DAY_MS, HOUR_MS,
};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// 影子账本推演核心（完全离线可测试）
// ---------------------------------------------------------------------------

impl LimitOcoState {
    pub(super) fn combine_exit_with_partial(
        pos: &OpenPosition,
        rem_exit_px: f64,
        rem_exit_fee: f64,
        rem_pnl_price: f64,
    ) -> (f64, f64, f64) {
        if pos.tp1_filled && pos.tp1_filled_qty > 0.0 {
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

    pub(super) fn apply_shadow_tp1_fill(&mut self, ts_ms: i64, pos: &mut OpenPosition) {
        if !pos.has_ladder() || pos.tp1_filled {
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
        pos.tp1_fill_px = pos.tp_px;
        pos.tp1_filled_qty = q1;
        pos.qty = q2;
        pos.notional = q2 * pos.tp_px;

        let side_cn = if pos.side == 1 { "做多" } else { "做空" };
        let net1 = pnl1 - fee1;
        let r1 = net1 / pos.risk_usd.max(1e-9);
        self.log_event(
            ts_ms,
            "TP1",
            &pos.symbol,
            &pos.sleeve,
            format!(
                "[{}] {} {} TP1 阶梯止盈 {:.0}% @ {:.6} · 落袋 {:+.2} USDT ({:+.2}R)，余仓冲刺 TP2 {:.6}",
                pos.sleeve,
                pos.symbol,
                side_cn,
                (q1 / orig.max(1e-12)) * 100.0,
                pos.tp_px,
                net1,
                r1,
                pos.tp2_px
            ),
        );
    }

    pub(super) fn record_closed_trade(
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

    pub(super) fn pending_runaway_px(&self, pend: &PendingOrder) -> (f64, f64) {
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

    #[cfg(test)]
    pub fn process_closed_bar(
        &mut self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_class_by_sym: &HashMap<String, String>,
        live_marks: Option<&HashMap<String, f64>>,
    ) {
        self.process_closed_bar_with_opts(bar_ts, bars_by_sym, funding_by_sym, asset_class_by_sym, live_marks, true);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn process_closed_bar_with_opts(
        &mut self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_class_by_sym: &HashMap<String, String>,
        live_marks: Option<&HashMap<String, f64>>,
        allow_new_signals: bool,
    ) {
        self.process_closed_bar_with_oi(
            bar_ts,
            bars_by_sym,
            funding_by_sym,
            asset_class_by_sym,
            live_marks,
            allow_new_signals,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn process_closed_bar_with_oi(
        &mut self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_class_by_sym: &HashMap<String, String>,
        live_marks: Option<&HashMap<String, f64>>,
        allow_new_signals: bool,
        oi_by_sym: Option<&HashMap<String, OiMetricsSnapshot>>,
    ) {
        self.roll_daily_breaker(bar_ts);
        let bar_close_ms = bar_ts + HOUR_MS;

        // Strictly slice up to `bar_ts` so future bars can never enter indicators
        let mut sliced: HashMap<String, (&[Bar1h], SeriesIndicators, usize)> = HashMap::new();
        for (sym, bars) in bars_by_sym {
            if let Some(idx) = bars.iter().rposition(|b| b.open_time_ms == bar_ts) {
                let prefix = &bars[..=idx];
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                let ind = compute_indicators(
                    prefix,
                    fev,
                    self.config.split_jump_pct,
                    self.config.split_block_hours,
                );
                sliced.insert(sym.clone(), (prefix, ind, idx));
            }
        }

        let Some((btc_bars, btc_ind, btc_idx)) = sliced.get("BTCUSDT") else {
            self.log_event(bar_close_ms, "WARN", "", "", "缺少 BTCUSDT 已收盘 K 线，跳过本小时扫描".into());
            self.last_bar_ms = bar_ts;
            return;
        };
        let btc_ctx = build_btc_regime(btc_bars, btc_ind, *btc_idx, bar_ts, &self.config);
        self.btc_regime = btc_ctx.clone();

        // 1. Manage existing positions: Funding -> SL -> TP -> Time-Stop
        let open_syms: Vec<String> = self.positions.keys().cloned().collect();
        for sym in open_syms {
            let Some((s_bars, _, idx)) = sliced.get(&sym) else {
                continue;
            };
            let b = &s_bars[*idx];
            let mut pos = match self.positions.remove(&sym) {
                Some(p) => p,
                None => continue,
            };
            pos.hold_bars += 1;

            if let Some(fev) = funding_by_sym.get(&sym) {
                let (f_sum, next_fund_ts) = if pos.is_ema_trailing() {
                    let to_h = snap_hour(bar_close_ms);
                    (strict_funding_sum(fev, pos.last_fund_ts, to_h), to_h)
                } else {
                    let s: f64 = fev
                        .iter()
                        .filter(|&&(fts, _)| fts > pos.last_fund_ts && fts <= bar_close_ms)
                        .map(|&(_, r)| r)
                        .sum();
                    (s, bar_close_ms)
                };
                if f_sum != 0.0 {
                    let f_cf = -(pos.side as f64) * pos.qty * b.close * f_sum;
                    self.cash += f_cf;
                    self.total_funding += f_cf;
                    pos.funding_usd += f_cf;
                    pos.last_fund_ts = next_fund_ts;
                }
            }

            // 1a. Hard SL first (static original SL; never move SL to BE)
            if (pos.side == 1 && b.low <= pos.sl_px) || (pos.side == -1 && b.high >= pos.sl_px) {
                let fill_px = if (pos.side == 1 && b.open < pos.sl_px) || (pos.side == -1 && b.open > pos.sl_px) {
                    b.open
                } else {
                    pos.sl_px
                };
                let pnl_p = pos.qty * if pos.side == 1 { fill_px - pos.entry_px } else { pos.entry_px - fill_px };
                let fee = pos.qty * fill_px * self.config.sl_cost;
                let (c_px, c_fee, c_pnl) = Self::combine_exit_with_partial(&pos, fill_px, fee, pnl_p);
                let reason = if pos.tp1_filled { "TP1+SL" } else { "SL" };
                self.record_closed_trade(bar_close_ms, &pos, c_px, c_fee, c_pnl, reason);
                continue;
            }

            // 1b. Sleeve D EMA trend-trailing exit OR Maker TP (Sleeves A / B / C)
            if pos.is_ema_trailing() {
                let closes: Vec<f64> = s_bars[..=(*idx)].iter().map(|x| x.close).collect();
                let ema_val = ema_vec(&closes, pos.ema_exit_period)[*idx];
                pos.ema_exit_px = ema_val;
                if pos.hold_bars >= pos.ema_min_hold && b.close < ema_val {
                    let pnl_p = pos.qty * (b.close - pos.entry_px);
                    let fee = pos.qty * b.close * self.config.time_exit_cost;
                    let reason = format!("EMA{}", pos.ema_exit_period);
                    self.record_closed_trade(bar_close_ms, &pos, b.close, fee, pnl_p, &reason);
                    continue;
                }
            } else if pos.has_ladder() {
                if !pos.tp1_filled
                    && ((pos.side == 1 && b.high >= pos.tp_px * (1.0 + self.config.tp_pen))
                        || (pos.side == -1 && b.low <= pos.tp_px * (1.0 - self.config.tp_pen)))
                {
                    self.apply_shadow_tp1_fill(bar_close_ms, &mut pos);
                }
                if pos.tp1_filled
                    && ((pos.side == 1 && b.high >= pos.tp2_px * (1.0 + self.config.tp_pen))
                        || (pos.side == -1 && b.low <= pos.tp2_px * (1.0 - self.config.tp_pen)))
                {
                    let pnl_p = pos.qty * if pos.side == 1 { pos.tp2_px - pos.entry_px } else { pos.entry_px - pos.tp2_px };
                    let fee = pos.qty * pos.tp2_px * self.config.maker_fee;
                    let (c_px, c_fee, c_pnl) = Self::combine_exit_with_partial(&pos, pos.tp2_px, fee, pnl_p);
                    self.record_closed_trade(bar_close_ms, &pos, c_px, c_fee, c_pnl, "TP");
                    continue;
                }
            } else if pos.tp_px > 0.0
                && ((pos.side == 1 && b.high >= pos.tp_px * (1.0 + self.config.tp_pen))
                    || (pos.side == -1 && b.low <= pos.tp_px * (1.0 - self.config.tp_pen)))
            {
                let pnl_p = pos.qty * if pos.side == 1 { pos.tp_px - pos.entry_px } else { pos.entry_px - pos.tp_px };
                let fee = pos.qty * pos.tp_px * self.config.maker_fee;
                self.record_closed_trade(bar_close_ms, &pos, pos.tp_px, fee, pnl_p, "TP");
                continue;
            }

            // 1c. Time-stop
            if pos.hold_bars >= pos.max_hold_bars {
                let pnl_p = pos.qty * if pos.side == 1 { b.close - pos.entry_px } else { pos.entry_px - b.close };
                let fee = pos.qty * b.close * self.config.time_exit_cost;
                let (c_px, c_fee, c_pnl) = Self::combine_exit_with_partial(&pos, b.close, fee, pnl_p);
                let reason = if pos.tp1_filled { "TP1+TIME" } else { "TIME" };
                self.record_closed_trade(bar_close_ms, &pos, c_px, c_fee, c_pnl, reason);
                continue;
            }

            self.positions.insert(sym, pos);
        }

        let bar_closes: HashMap<String, f64> = sliced
            .iter()
            .map(|(s, (bs, _, idx))| (s.clone(), bs[*idx].close))
            .collect();
        let equity = self.recompute_stats(&bar_closes, bar_close_ms, false);
        let mut gross_notional = self.gross_notional;

        // 2. Process resting GTX pending orders
        let mut pend_order: Vec<(String, f64)> = self.pending.iter().map(|(s, p)| (s.clone(), p.score)).collect();
        pend_order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));

        for (sym, _) in pend_order {
            let Some((s_bars, _, idx)) = sliced.get(&sym) else {
                continue;
            };
            let b = &s_bars[*idx];
            let mut pend = match self.pending.remove(&sym) {
                Some(p) => p,
                None => continue,
            };
            pend.age_hours += 1;

            let (runaway_px, runaway_frac) = self.pending_runaway_px(&pend);
            let ran_away = (pend.side == 1 && b.high >= runaway_px) || (pend.side == -1 && b.low <= runaway_px);
            let lim = pend.limit_px;
            let mut filled = (pend.side == 1 && b.low <= lim * (1.0 - self.config.entry_pen))
                || (pend.side == -1 && b.high >= lim * (1.0 + self.config.entry_pen));
            if pend.age_hours == 1 && ((pend.side == 1 && b.open <= lim) || (pend.side == -1 && b.open >= lim)) {
                filled = false;
            }

            if filled {
                let abc_open = self.positions.values().filter(|p| p.sleeve != "D").count();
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
                    continue;
                }
                let sl_dist = (lim - pend.sl_px).abs() / lim;
                if sl_dist < self.config.min_sl_pct || sl_dist > self.config.max_sl_pct_for(&pend.sleeve) {
                    continue;
                }
                let size_base = if self.config.compounding { equity } else { self.capital };
                let risk_usd = size_base
                    * self.config.risk_per_trade_for(&pend.sleeve)
                    * self.config.risk_scale_for(&pend.sleeve, sl_dist)
                    * pend.effective_risk_mult();
                let notional = (risk_usd / sl_dist).min(size_base * self.config.max_pos_lev);
                if gross_notional + notional > equity * self.config.max_total_gross_lev {
                    continue;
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
                    entry_ts: bar_close_ms,
                    last_fund_ts: bar_close_ms,
                    entry_px: lim,
                    mark_px: b.close,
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
                    tp1_fill_px: 0.0,
                    tp1_filled_qty: 0.0,
                    partial_realized_pnl: 0.0,
                    partial_exit_fee: 0.0,
                    ema_exit_px: 0.0,
                    ema_exit_period: 0,
                    ema_min_hold: 0,
                    is_live: false,
                };

                if (pend.side == 1 && b.low <= pend.sl_px) || (pend.side == -1 && b.high >= pend.sl_px) {
                    let pnl_p = qty * if pend.side == 1 { pend.sl_px - lim } else { lim - pend.sl_px };
                    let sfee = qty * pend.sl_px * self.config.sl_cost;
                    self.record_closed_trade(bar_close_ms, &pos_obj, pend.sl_px, sfee, pnl_p, "FILL_BAR_SL");
                    continue;
                }

                gross_notional += notional;
                let side_cn = if pend.side == 1 { "做多" } else { "做空" };
                let tp_note = if has_lad {
                    format!("TP1 {:.6} / TP2 {:.6}", pend.tp_px, tp2_px)
                } else {
                    format!("TP {:.6} (+{:.1}%)", pend.tp_px, tp_pct)
                };
                self.log_event(
                    bar_close_ms,
                    "FILL",
                    &sym,
                    &pend.sleeve,
                    format!(
                        "[{}] {} {} Maker成交 @ {:.6} · 名义 ${:.0} · SL {:.6} (-{:.1}%) / {}",
                        pend.sleeve, sym, side_cn, lim, notional, pend.sl_px, sl_dist * 100.0, tp_note
                    ),
                );
                self.positions.insert(sym, pos_obj);
                continue;
            }

            if ran_away {
                self.funnel.runaway += 1;
                if runaway_frac < 0.999 {
                    self.log_event(
                        bar_close_ms,
                        "RUNAWAY",
                        &sym,
                        &pend.sleeve,
                        format!(
                            "[{}] {} K线极值已达止盈距离 {:.0}%（阈值 {:.6}），撤销未成交挂单",
                            pend.sleeve,
                            sym,
                            runaway_frac * 100.0,
                            runaway_px
                        ),
                    );
                }
                continue;
            }
            if pend.age_hours >= pend.expire_hours {
                self.funnel.expired += 1;
                continue;
            }
            self.pending.insert(sym, pend);
        }

        // 3. Dynamic Top-80 (A/B/C) + Top-150 crypto excl. BTC/ETH (D) ranking & new closed-bar signal generation
        let mut scored: Vec<(f64, String)> = Vec::new();
        let mut scored_d: Vec<(f64, String)> = Vec::new();
        for (sym, (_, ind, idx)) in &sliced {
            if *idx >= 340 && !ind.split_block[*idx] {
                let dqv7 = ind.avg_daily_qv7[*idx];
                if dqv7 >= self.config.min_daily_vol_usd {
                    scored.push((dqv7, sym.clone()));
                }
                let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
                if cls == "crypto"
                    && !matches!(sym.as_str(), "BTCUSDT" | "ETHUSDT")
                    && dqv7 >= self.config.d_min_daily_vol_usd
                {
                    scored_d.push((dqv7, sym.clone()));
                }
            }
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
        scored_d.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
        let top_liquid: Vec<String> = scored.iter().take(self.config.top_n_liquid).map(|x| x.1.clone()).collect();
        let top_d_crypto: Vec<String> = scored_d
            .iter()
            .take(self.config.d_top_n_liquid)
            .map(|x| x.1.clone())
            .collect();

        let mut preview = Vec::new();
        for (dqv7, sym) in scored.iter().take(24) {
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
        let (radar, radar_ready, radar_near) = build_candidate_radar(
            &top_liquid,
            &top_d_crypto,
            &sliced,
            funding_by_sym,
            &btc_ctx,
            &self.config,
            &self.positions,
            &self.pending,
            &self.cooldowns,
            bar_close_ms,
        );
        self.universe.liquid_count = top_liquid.len();
        self.universe.top80_preview = preview;
        self.universe.radar = radar;
        self.universe.radar_ready_count = radar_ready;
        self.universe.radar_near_count = radar_near;
        self.funnel.bars_scanned += top_liquid.len().max(top_d_crypto.len()) as u64;

        if !allow_new_signals {
            // 冷启动距上根整点收盘已过久，或历史补扫阶段：仅更新 BTC 罗盘与宇宙雷达，不回溯挂陈旧单
        } else if self.daily_breaker_active {
            self.funnel.breaker_skipped += 1;
        } else {
            let abc_open = self.positions.values().filter(|p| p.sleeve != "D").count();
            if abc_open < self.config.max_total_positions {
                // Sleeve A
            if self.config.enabled_a
                && self.positions.values().filter(|p| p.sleeve == "A").count() < self.config.sleeve_a_max_pos
            {
                let mut cands = Vec::new();
                for sym in &top_liquid {
                    if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                        continue;
                    }
                    if self.cooldowns.get(&format!("A:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                        continue;
                    }
                    if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                        let (sig, tag) = detect_sleeve_a(sym, s_bars, ind, *idx, &btc_ctx, &self.config);
                        match tag {
                            "a_vol_blocked" => { self.funnel.a_raw_cross += 1; self.funnel.a_vol_blocked += 1; }
                            "a_btc_blocked" => { self.funnel.a_raw_cross += 1; self.funnel.a_btc_blocked += 1; }
                            "a_crash_blocked" => { self.funnel.a_raw_cross += 1; self.funnel.a_crash_blocked += 1; }
                            "a_fund_blocked" => { self.funnel.a_raw_cross += 1; self.funnel.a_fund_blocked += 1; }
                            "a_sl_rejected" => { self.funnel.a_raw_cross += 1; self.funnel.a_sl_rejected += 1; }
                            "ok" => { self.funnel.a_raw_cross += 1; }
                            _ => {}
                        }
                        if let Some(s) = sig {
                            cands.push(s);
                        }
                    }
                }
                cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
                for sig in cands {
                    if self.pending.values().filter(|p| p.sleeve == "A").count() >= self.config.sleeve_a_max_pos * 2 {
                        break;
                    }
                    if !self.pending.contains_key(&sig.symbol) {
                        let lm = live_marks.and_then(|m| m.get(&sig.symbol).copied());
                        if self.place_pending(sig, bar_close_ms, lm) {
                            self.funnel.a_placed += 1;
                        }
                    }
                }
            }

            // Sleeve B
            if self.config.enabled_b
                && self.positions.values().filter(|p| p.sleeve == "B").count() < self.config.sleeve_b_max_pos
            {
                let mut cands = Vec::new();
                for sym in &top_liquid {
                    if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                        continue;
                    }
                    if self.cooldowns.get(&format!("B:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                        continue;
                    }
                    if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                        let (sig, tag) = detect_sleeve_b(sym, s_bars, ind, *idx, &btc_ctx, &self.config);
                        match tag {
                            "b_surge_blocked" => { self.funnel.b_raw_rip += 1; self.funnel.b_surge_blocked += 1; }
                            "b_rsi_blocked" => { self.funnel.b_raw_rip += 1; self.funnel.b_rsi_blocked += 1; }
                            "b_fund_blocked" => { self.funnel.b_raw_rip += 1; self.funnel.b_fund_blocked += 1; }
                            "b_sl_rejected" => { self.funnel.b_raw_rip += 1; self.funnel.b_sl_rejected += 1; }
                            "ok" => { self.funnel.b_raw_rip += 1; }
                            _ => {}
                        }
                        if let Some(mut s) = sig {
                            let snap = oi_by_sym.and_then(|m| m.get(sym));
                            if let Ok(Some(msg)) = apply_oi_filter_and_scale(&self.config, &mut s, snap) {
                                self.log_event(bar_close_ms, "INFO", sym, "B", msg);
                            }
                            cands.push(s);
                        }
                    }
                }
                cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
                for sig in cands {
                    if self.pending.values().filter(|p| p.sleeve == "B").count() >= self.config.sleeve_b_max_pos * 2 {
                        break;
                    }
                    if !self.pending.contains_key(&sig.symbol) {
                        let lm = live_marks.and_then(|m| m.get(&sig.symbol).copied());
                        if self.place_pending(sig, bar_close_ms, lm) {
                            self.funnel.b_placed += 1;
                        }
                    }
                }
            }

            // Sleeve C (V2.6 G6 Panic Cascade Reversal Long)
            if self.config.enabled_c
                && self.positions.values().filter(|p| p.sleeve == "C").count() < self.config.sleeve_c_max_pos
            {
                let mut cands = Vec::new();
                for sym in &top_liquid {
                    if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                        continue;
                    }
                    if self.cooldowns.get(&format!("C:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                        continue;
                    }
                    if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                        let (sig, tag) = detect_sleeve_c(sym, s_bars, ind, *idx, &btc_ctx, &self.config);
                        match tag {
                            "c_rsi_blocked" => { self.funnel.c_raw_panic += 1; self.funnel.c_rsi_blocked += 1; }
                            "c_fund_blocked" => { self.funnel.c_raw_panic += 1; self.funnel.c_fund_blocked += 1; }
                            "c_sl_rejected" => { self.funnel.c_raw_panic += 1; self.funnel.c_sl_rejected += 1; }
                            "ok" => { self.funnel.c_raw_panic += 1; }
                            _ => {}
                        }
                        if let Some(s) = sig {
                            cands.push(s);
                        }
                    }
                }
                cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
                for sig in cands {
                    if self.pending.values().filter(|p| p.sleeve == "C").count() >= self.config.sleeve_c_max_pos * 2 {
                        break;
                    }
                    if !self.pending.contains_key(&sig.symbol) {
                        let lm = live_marks.and_then(|m| m.get(&sig.symbol).copied());
                        if self.place_pending(sig, bar_close_ms, lm) {
                            self.funnel.c_placed += 1;
                        }
                    }
                }
            }
            }

            // Sleeve D (V3.0 Negative-Funding Short-Squeeze Breakout Long — independent slot & risk budget)
            let mut d_open = self.positions.values().filter(|p| p.sleeve == "D").count();
            if self.config.enabled_d && d_open < self.config.sleeve_d_max_pos && equity > 0.0 {
                let mut cands = Vec::new();
                for sym in &top_d_crypto {
                    if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                        continue;
                    }
                    if self.cooldowns.get(&format!("D:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                        continue;
                    }
                    let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
                    let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                    if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                        let (sig, tag) = detect_sleeve_d(sym, cls, s_bars, ind, fev, *idx, &self.config);
                        match tag {
                            "d_vol_blocked" => { self.funnel.d_raw_breakout += 1; self.funnel.d_vol_blocked += 1; }
                            "d_trend_blocked" => { self.funnel.d_raw_breakout += 1; self.funnel.d_trend_blocked += 1; }
                            "d_fund_blocked" => { self.funnel.d_raw_breakout += 1; self.funnel.d_fund_blocked += 1; }
                            "d_interval_blocked" => { self.funnel.d_raw_breakout += 1; self.funnel.d_interval_blocked += 1; }
                            "d_sl_rejected" => { self.funnel.d_raw_breakout += 1; self.funnel.d_sl_rejected += 1; }
                            "ok" => { self.funnel.d_raw_breakout += 1; }
                            _ => {}
                        }
                        if let Some(mut s) = sig {
                            let snap = oi_by_sym.and_then(|m| m.get(sym));
                            match apply_oi_filter_and_scale(&self.config, &mut s, snap) {
                                Ok(Some(msg)) => {
                                    self.log_event(bar_close_ms, "INFO", sym, "D", msg);
                                    cands.push(s);
                                }
                                Ok(None) => cands.push(s),
                                Err(_) => {
                                    self.funnel.d_oi_blocked += 1;
                                    self.log_event(
                                        bar_close_ms,
                                        "INFO",
                                        sym,
                                        "D",
                                        format!(
                                            "[D] 过滤 {}：存量 OI/24h成交额 ({:.3}) < {:.2}（低存量伪突破）",
                                            sym,
                                            snap.and_then(|x| x.oi_to_vol24).unwrap_or(0.0),
                                            self.config.d_min_oi_to_vol24
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
                cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
                let mut d_gross: f64 = self.positions.values().filter(|p| p.sleeve == "D").map(|p| p.notional).sum();
                let size_base = if self.config.compounding { equity } else { self.capital };
                for sig in cands {
                    if d_open >= self.config.sleeve_d_max_pos {
                        break;
                    }
                    if self.positions.contains_key(&sig.symbol) || self.pending.contains_key(&sig.symbol) {
                        continue;
                    }
                    let entry_px = live_marks
                        .and_then(|m| m.get(&sig.symbol).copied())
                        .filter(|&v| v > 0.0)
                        .unwrap_or(sig.signal_close);
                    let sl_px = entry_px - self.config.d_sl_atr * sig.atr24;
                    let sl_dist = (entry_px - sl_px) / entry_px.max(1e-12);
                    if sl_px <= 0.0 || sl_dist < self.config.d_min_sl_pct || sl_dist > self.config.d_max_sl_pct {
                        continue;
                    }
                    let risk_usd = size_base * self.config.d_risk_per_trade;
                    let notional = (risk_usd / sl_dist).min(size_base * self.config.d_max_pos_lev);
                    if d_gross + notional > equity * self.config.d_max_gross_lev {
                        continue;
                    }
                    let qty = notional / entry_px;
                    let efee = notional * self.config.time_exit_cost;
                    self.cash -= efee;
                    self.total_fees += efee;
                    d_gross += notional;
                    gross_notional += notional;
                    d_open += 1;
                    self.funnel.d_entered += 1;

                    let pos_obj = OpenPosition {
                        sleeve: "D".into(),
                        symbol: sig.symbol.clone(),
                        asset_class: "crypto".into(),
                        side: 1,
                        entry_ts: bar_close_ms,
                        last_fund_ts: snap_hour(bar_close_ms),
                        entry_px,
                        mark_px: entry_px,
                        qty,
                        orig_qty: qty,
                        notional,
                        risk_usd: notional * sl_dist,
                        sl_px,
                        tp_px: 0.0,
                        tp2_px: 0.0,
                        tp1_frac: 1.0,
                        tp1_qty: qty,
                        tp2_qty: 0.0,
                        sl_pct: sl_dist * 100.0,
                        tp_pct: 0.0,
                        max_hold_bars: sig.max_hold_bars,
                        max_hold_hours: sig.max_hold_bars,
                        hold_bars: 0,
                        hold_hours: 0,
                        fee_usd: efee,
                        funding_usd: 0.0,
                        unreal_pnl: 0.0,
                        unreal_r: 0.0,
                        progress_pct: 0.0,
                        reason: sig.reason.clone(),
                        sl_order_id: None,
                        tp_order_id: None,
                        tp2_order_id: None,
                        tp1_filled: false,
                        tp1_fill_px: 0.0,
                        tp1_filled_qty: 0.0,
                        partial_realized_pnl: 0.0,
                        partial_exit_fee: 0.0,
                        ema_exit_px: sig.ema_exit_px,
                        ema_exit_period: self.config.d_ema_exit_period,
                        ema_min_hold: self.config.d_ema_min_hold,
                        is_live: false,
                    };
                    self.log_event(
                        bar_close_ms,
                        "FILL",
                        &sig.symbol,
                        "D",
                        format!(
                            "[D] {} 做多 市价开仓 @ {:.6} · 名义 ${:.0} · SL {:.6} (-{:.1}%) / EMA{} {:.6} ({})",
                            sig.symbol,
                            entry_px,
                            notional,
                            sl_px,
                            sl_dist * 100.0,
                            self.config.d_ema_exit_period,
                            sig.ema_exit_px,
                            sig.reason
                        ),
                    );
                    self.positions.insert(sig.symbol.clone(), pos_obj);
                }
                let _ = gross_notional;
            }
        }

        self.last_bar_ms = bar_ts;
        self.recompute_stats(live_marks.unwrap_or(&bar_closes), bar_close_ms, true);
    }

    /// 挂出纯 Maker GTX 限价单；若传入实时标记价 `live_mark`，严格校验 Post-Only 被动性
    ///（做多挂单价必须严格低于现价，做空挂单价必须严格高于现价，否则按币安 GTX 规则拒单）。
    pub(super) fn place_pending(&mut self, sig: SignalOrder, ts_ms: i64, live_mark: Option<f64>) -> bool {
        if let Some(mp) = live_mark.filter(|&v| v > 0.0) {
            let violates_gtx = (sig.side == 1 && sig.limit_px >= mp * 0.9998)
                || (sig.side == -1 && sig.limit_px <= mp * 1.0002);
            if violates_gtx {
                let side_cn = if sig.side == 1 { "做多买单" } else { "做空卖单" };
                self.log_event(
                    ts_ms,
                    "GTX_REJECT",
                    &sig.symbol,
                    &sig.sleeve,
                    format!(
                        "[{}] {} {} GTX 拒单：挂单价 {:.6} 已不满足被动挂单条件（当前市价 {:.6}）",
                        sig.sleeve, sig.symbol, side_cn, sig.limit_px, mp
                    ),
                );
                return false;
            }
        }

        let mark_px = live_mark.filter(|&v| v > 0.0).unwrap_or(sig.signal_close);
        let dist_pct = if sig.side == 1 {
            (mark_px - sig.limit_px) / mark_px.max(1e-12) * 100.0
        } else {
            (sig.limit_px - mark_px) / mark_px.max(1e-12) * 100.0
        };
        let side_cn = if sig.side == 1 { "挂买单" } else { "挂卖单" };
        let tp_desc = if sig.has_ladder() {
            let tp2_pct = (sig.tp2_px - sig.limit_px).abs() / sig.limit_px.max(1e-12) * 100.0;
            format!("TP1 +{:.1}% / TP2 +{:.1}%", sig.tp_pct * 100.0, tp2_pct)
        } else {
            format!("TP +{:.1}%", sig.tp_pct * 100.0)
        };
        self.log_event(
            ts_ms,
            "SIGNAL",
            &sig.symbol,
            &sig.sleeve,
            format!(
                "[{}] {} {} GTX @ {:.6}（现价 {:.6}，距成交 +{:.2}%）· SL -{:.1}% / {} ({})",
                sig.sleeve,
                sig.symbol,
                side_cn,
                sig.limit_px,
                mark_px,
                dist_pct,
                sig.sl_pct * 100.0,
                tp_desc,
                sig.reason
            ),
        );
        let risk_mult = sig.effective_risk_mult();
        self.pending.insert(
            sig.symbol.clone(),
            PendingOrder {
                sleeve: sig.sleeve,
                symbol: sig.symbol,
                side: sig.side,
                limit_px: sig.limit_px,
                mark_px,
                dist_to_fill_pct: dist_pct,
                sl_px: sig.sl_px,
                tp_px: sig.tp_px,
                tp2_px: sig.tp2_px,
                tp1_frac: sig.tp1_frac,
                sl_pct: sig.sl_pct * 100.0,
                tp_pct: sig.tp_pct * 100.0,
                expire_hours: sig.expire_bars,
                max_hold_bars: sig.max_hold_bars,
                age_hours: 0,
                score: (sig.score * 10_000.0).round() / 10_000.0,
                funding_bp: (sig.funding_rate * 10_000.0 * 100.0).round() / 100.0,
                created_ts: ts_ms,
                reason: sig.reason,
                exchange_order_id: None,
                client_order_id: None,
                order_qty: 0.0,
                signal_close: sig.signal_close,
                risk_mult,
            },
        );
        true
    }

    /// 供实盘模式复用的纯因果信号扫描器（与影子模式共享同一套 Top-80 / Top-150、BTC 罗盘与 Sleeve A/B/C/D 规则）。
    pub(super) fn scan_closed_bar_signals(
        &mut self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_class_by_sym: &HashMap<String, String>,
        allow_new_signals: bool,
    ) -> Vec<SignalOrder> {
        let bar_close_ms = bar_ts + HOUR_MS;
        let mut sliced: HashMap<String, (&[Bar1h], SeriesIndicators, usize)> = HashMap::new();
        for (sym, bars) in bars_by_sym {
            if let Some(idx) = bars.iter().rposition(|b| b.open_time_ms == bar_ts) {
                let s = &bars[..=idx];
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                let ind = compute_indicators(s, fev, self.config.split_jump_pct, self.config.split_block_hours);
                sliced.insert(sym.clone(), (s, ind, idx));
            }
        }

        let btc_ctx = if let Some((btc_bars, btc_ind, bi)) = sliced.get("BTCUSDT") {
            build_btc_regime(btc_bars, btc_ind, *bi, bar_ts, &self.config)
        } else {
            self.btc_regime.clone()
        };
        self.btc_regime = btc_ctx.clone();

        let mut scored: Vec<(f64, String)> = Vec::new();
        let mut scored_d: Vec<(f64, String)> = Vec::new();
        for (sym, (_, ind, idx)) in &sliced {
            if *idx >= 340 && !ind.split_block[*idx] {
                let dqv7 = ind.avg_daily_qv7[*idx];
                if dqv7 >= self.config.min_daily_vol_usd {
                    scored.push((dqv7, sym.clone()));
                }
                let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
                if cls == "crypto"
                    && !matches!(sym.as_str(), "BTCUSDT" | "ETHUSDT")
                    && dqv7 >= self.config.d_min_daily_vol_usd
                {
                    scored_d.push((dqv7, sym.clone()));
                }
            }
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
        scored_d.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
        let top_liquid: Vec<String> = scored.iter().take(self.config.top_n_liquid).map(|x| x.1.clone()).collect();
        let top_d_crypto: Vec<String> = scored_d
            .iter()
            .take(self.config.d_top_n_liquid)
            .map(|x| x.1.clone())
            .collect();

        let mut preview = Vec::new();
        for (dqv7, sym) in scored.iter().take(24) {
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
        let (radar, radar_ready, radar_near) = build_candidate_radar(
            &top_liquid,
            &top_d_crypto,
            &sliced,
            funding_by_sym,
            &btc_ctx,
            &self.config,
            &self.positions,
            &self.pending,
            &self.cooldowns,
            bar_close_ms,
        );
        self.universe.liquid_count = top_liquid.len();
        self.universe.top80_preview = preview;
        self.universe.radar = radar;
        self.universe.radar_ready_count = radar_ready;
        self.universe.radar_near_count = radar_near;
        self.funnel.bars_scanned += top_liquid.len().max(top_d_crypto.len()) as u64;

        let mut out = Vec::new();
        if !allow_new_signals {
            return out;
        }
        if self.daily_breaker_active {
            self.funnel.breaker_skipped += 1;
            return out;
        }

        let abc_open = self.positions.values().filter(|p| p.sleeve != "D").count();
        if abc_open < self.config.max_total_positions {
            // Sleeve A
        if self.config.enabled_a
            && self.positions.values().filter(|p| p.sleeve == "A").count() < self.config.sleeve_a_max_pos
        {
            let mut cands = Vec::new();
            for sym in &top_liquid {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                    continue;
                }
                if self.cooldowns.get(&format!("A:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                    continue;
                }
                if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                    let (sig, tag) = detect_sleeve_a(sym, s_bars, ind, *idx, &btc_ctx, &self.config);
                    match tag {
                        "a_vol_blocked" => { self.funnel.a_raw_cross += 1; self.funnel.a_vol_blocked += 1; }
                        "a_btc_blocked" => { self.funnel.a_raw_cross += 1; self.funnel.a_btc_blocked += 1; }
                        "a_crash_blocked" => { self.funnel.a_raw_cross += 1; self.funnel.a_crash_blocked += 1; }
                        "a_fund_blocked" => { self.funnel.a_raw_cross += 1; self.funnel.a_fund_blocked += 1; }
                        "a_sl_rejected" => { self.funnel.a_raw_cross += 1; self.funnel.a_sl_rejected += 1; }
                        "ok" => { self.funnel.a_raw_cross += 1; }
                        _ => {}
                    }
                    if let Some(s) = sig {
                        cands.push(s);
                    }
                }
            }
            cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
            out.extend(cands.into_iter().take(self.config.sleeve_a_max_pos * 2));
        }

        // Sleeve B
        if self.config.enabled_b
            && self.positions.values().filter(|p| p.sleeve == "B").count() < self.config.sleeve_b_max_pos
        {
            let mut cands = Vec::new();
            for sym in &top_liquid {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                    continue;
                }
                if out.iter().any(|x| x.symbol == *sym) {
                    continue;
                }
                if self.cooldowns.get(&format!("B:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                    continue;
                }
                if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                    let (sig, tag) = detect_sleeve_b(sym, s_bars, ind, *idx, &btc_ctx, &self.config);
                    match tag {
                        "b_surge_blocked" => { self.funnel.b_raw_rip += 1; self.funnel.b_surge_blocked += 1; }
                        "b_rsi_blocked" => { self.funnel.b_raw_rip += 1; self.funnel.b_rsi_blocked += 1; }
                        "b_fund_blocked" => { self.funnel.b_raw_rip += 1; self.funnel.b_fund_blocked += 1; }
                        "b_sl_rejected" => { self.funnel.b_raw_rip += 1; self.funnel.b_sl_rejected += 1; }
                        "ok" => { self.funnel.b_raw_rip += 1; }
                        _ => {}
                    }
                    if let Some(s) = sig {
                        cands.push(s);
                    }
                }
            }
            cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
            out.extend(cands.into_iter().take(self.config.sleeve_b_max_pos * 2));
        }

        // Sleeve C (V2.6 G6 Panic Cascade Reversal Long)
        if self.config.enabled_c
            && self.positions.values().filter(|p| p.sleeve == "C").count() < self.config.sleeve_c_max_pos
        {
            let mut cands = Vec::new();
            for sym in &top_liquid {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                    continue;
                }
                if out.iter().any(|x| x.symbol == *sym) {
                    continue;
                }
                if self.cooldowns.get(&format!("C:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                    continue;
                }
                if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                    let (sig, tag) = detect_sleeve_c(sym, s_bars, ind, *idx, &btc_ctx, &self.config);
                    match tag {
                        "c_rsi_blocked" => { self.funnel.c_raw_panic += 1; self.funnel.c_rsi_blocked += 1; }
                        "c_fund_blocked" => { self.funnel.c_raw_panic += 1; self.funnel.c_fund_blocked += 1; }
                        "c_sl_rejected" => { self.funnel.c_raw_panic += 1; self.funnel.c_sl_rejected += 1; }
                        "ok" => { self.funnel.c_raw_panic += 1; }
                        _ => {}
                    }
                    if let Some(s) = sig {
                        cands.push(s);
                    }
                }
            }
            cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
            out.extend(cands.into_iter().take(self.config.sleeve_c_max_pos * 2));
        }
        }

        // Sleeve D (V3.0 Negative-Funding Short-Squeeze Breakout Long — independent slot cap)
        if self.config.enabled_d
            && self.positions.values().filter(|p| p.sleeve == "D").count() < self.config.sleeve_d_max_pos
        {
            let mut cands = Vec::new();
            for sym in &top_d_crypto {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                    continue;
                }
                if out.iter().any(|x| x.symbol == *sym) {
                    continue;
                }
                if self.cooldowns.get(&format!("D:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                    continue;
                }
                let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                    let (sig, tag) = detect_sleeve_d(sym, cls, s_bars, ind, fev, *idx, &self.config);
                    match tag {
                        "d_vol_blocked" => { self.funnel.d_raw_breakout += 1; self.funnel.d_vol_blocked += 1; }
                        "d_trend_blocked" => { self.funnel.d_raw_breakout += 1; self.funnel.d_trend_blocked += 1; }
                        "d_fund_blocked" => { self.funnel.d_raw_breakout += 1; self.funnel.d_fund_blocked += 1; }
                        "d_interval_blocked" => { self.funnel.d_raw_breakout += 1; self.funnel.d_interval_blocked += 1; }
                        "d_sl_rejected" => { self.funnel.d_raw_breakout += 1; self.funnel.d_sl_rejected += 1; }
                        "ok" => { self.funnel.d_raw_breakout += 1; }
                        _ => {}
                    }
                    if let Some(s) = sig {
                        cands.push(s);
                    }
                }
            }
            cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
            out.extend(cands.into_iter().take(self.config.sleeve_d_max_pos));
        }

        out
    }

    /// Lightweight pre-scan returning only symbols that currently pass Sleeve B or D K-line+funding
    /// rules on `bar_ts` (`0..5` coins per hour) so Shadow mode fetches Binance OI history only for those.
    pub(super) fn preview_bd_oi_symbols(
        &self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_class_by_sym: &HashMap<String, String>,
    ) -> Vec<String> {
        let bar_close_ms = bar_ts + HOUR_MS;
        let mut sliced: HashMap<String, (&[Bar1h], SeriesIndicators, usize)> = HashMap::new();
        for (sym, bars) in bars_by_sym {
            if let Some(idx) = bars.iter().rposition(|b| b.open_time_ms == bar_ts) {
                let s = &bars[..=idx];
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                let ind = compute_indicators(s, fev, self.config.split_jump_pct, self.config.split_block_hours);
                sliced.insert(sym.clone(), (s, ind, idx));
            }
        }
        let Some((btc_bars, btc_ind, bi)) = sliced.get("BTCUSDT") else {
            return Vec::new();
        };
        let btc_ctx = build_btc_regime(btc_bars, btc_ind, *bi, bar_ts, &self.config);

        let mut scored: Vec<(f64, String)> = Vec::new();
        let mut scored_d: Vec<(f64, String)> = Vec::new();
        for (sym, (_, ind, idx)) in &sliced {
            if *idx >= 340 && !ind.split_block[*idx] {
                let dqv7 = ind.avg_daily_qv7[*idx];
                if dqv7 >= self.config.min_daily_vol_usd {
                    scored.push((dqv7, sym.clone()));
                }
                let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
                if cls == "crypto"
                    && !matches!(sym.as_str(), "BTCUSDT" | "ETHUSDT")
                    && dqv7 >= self.config.d_min_daily_vol_usd
                {
                    scored_d.push((dqv7, sym.clone()));
                }
            }
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
        scored_d.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.1.cmp(&b.1)));
        let top_liquid: Vec<String> = scored.into_iter().take(self.config.top_n_liquid).map(|x| x.1).collect();
        let top_d: Vec<String> = scored_d.into_iter().take(self.config.d_top_n_liquid).map(|x| x.1).collect();

        let mut syms = Vec::new();
        if self.config.enabled_b && self.config.b_oi_surge_chg6_pct > 0.0 {
            for sym in &top_liquid {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) { continue; }
                if self.cooldowns.get(&format!("B:{sym}")).copied().unwrap_or(0) > bar_close_ms { continue; }
                if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                    if detect_sleeve_b(sym, s_bars, ind, *idx, &btc_ctx, &self.config).0.is_some() {
                        syms.push(sym.clone());
                    }
                }
            }
        }
        if self.config.enabled_d && self.config.d_min_oi_to_vol24 > 0.0 {
            for sym in &top_d {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) || syms.contains(sym) { continue; }
                if self.cooldowns.get(&format!("D:{sym}")).copied().unwrap_or(0) > bar_close_ms { continue; }
                let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                    if detect_sleeve_d(sym, cls, s_bars, ind, fev, *idx, &self.config).0.is_some() {
                        syms.push(sym.clone());
                    }
                }
            }
        }
        syms
    }

    /// 供实盘模式在每个整点收盘时评估策略 D 的 EMA 趋势追踪离场与超时平仓。
    /// 返回需要立即市价平仓的 `(symbol, reason)` 列表（如 `("AXSUSDT", "EMA18")` 或 `("AXSUSDT", "TIME")`）。
    pub(super) fn evaluate_live_sleeve_d_exits(
        &mut self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
    ) -> Vec<(String, String)> {
        let bar_close_ms = bar_ts + HOUR_MS;
        let mut exits = Vec::new();
        for (sym, pos) in self.positions.iter_mut() {
            if !pos.is_ema_trailing() {
                continue;
            }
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
        }
        exits
    }

    /// 60 秒实时盘中盯市推进：已挂在盘口的 GTX 限价单一旦被实时市价穿越即刻成交转持仓；
    /// 已持仓位一旦触及硬止损 SL 或 Maker 止盈 TP 即刻平仓落袋，无需干等到下一个整点。
    pub fn process_intrabar_marks(
        &mut self,
        mark_prices: &HashMap<String, f64>,
        asset_class_by_sym: &HashMap<String, String>,
        ts_ms: i64,
    ) {
        self.roll_daily_breaker(ts_ms);

        // 1. 持仓实时触发 SL / TP（硬止损优先）
        let open_syms: Vec<String> = self.positions.keys().cloned().collect();
        for sym in open_syms {
            let Some(&px) = mark_prices.get(&sym).filter(|&&v| v > 0.0) else {
                continue;
            };
            let mut pos = match self.positions.remove(&sym) {
                Some(p) => p,
                None => continue,
            };
            if (pos.side == 1 && px <= pos.sl_px) || (pos.side == -1 && px >= pos.sl_px) {
                let fill_px = if (pos.side == 1 && px < pos.sl_px) || (pos.side == -1 && px > pos.sl_px) {
                    px
                } else {
                    pos.sl_px
                };
                let pnl_p = pos.qty * if pos.side == 1 { fill_px - pos.entry_px } else { pos.entry_px - fill_px };
                let fee = pos.qty * fill_px * self.config.sl_cost;
                let (c_px, c_fee, c_pnl) = Self::combine_exit_with_partial(&pos, fill_px, fee, pnl_p);
                let reason = if pos.tp1_filled { "TP1+SL" } else { "SL" };
                self.record_closed_trade(ts_ms, &pos, c_px, c_fee, c_pnl, reason);
                continue;
            }
            if pos.is_ema_trailing() {
                // Sleeve D uses closed-bar EMA trend trailing (never fixed intrabar TP)
            } else if pos.has_ladder() {
                if !pos.tp1_filled
                    && ((pos.side == 1 && px >= pos.tp_px * (1.0 + self.config.tp_pen))
                        || (pos.side == -1 && px <= pos.tp_px * (1.0 - self.config.tp_pen)))
                {
                    self.apply_shadow_tp1_fill(ts_ms, &mut pos);
                }
                if pos.tp1_filled
                    && ((pos.side == 1 && px >= pos.tp2_px * (1.0 + self.config.tp_pen))
                        || (pos.side == -1 && px <= pos.tp2_px * (1.0 - self.config.tp_pen)))
                {
                    let pnl_p = pos.qty * if pos.side == 1 { pos.tp2_px - pos.entry_px } else { pos.entry_px - pos.tp2_px };
                    let fee = pos.qty * pos.tp2_px * self.config.maker_fee;
                    let (c_px, c_fee, c_pnl) = Self::combine_exit_with_partial(&pos, pos.tp2_px, fee, pnl_p);
                    self.record_closed_trade(ts_ms, &pos, c_px, c_fee, c_pnl, "TP");
                    continue;
                }
            } else if pos.tp_px > 0.0
                && ((pos.side == 1 && px >= pos.tp_px * (1.0 + self.config.tp_pen))
                    || (pos.side == -1 && px <= pos.tp_px * (1.0 - self.config.tp_pen)))
            {
                let pnl_p = pos.qty * if pos.side == 1 { pos.tp_px - pos.entry_px } else { pos.entry_px - pos.tp_px };
                let fee = pos.qty * pos.tp_px * self.config.maker_fee;
                self.record_closed_trade(ts_ms, &pos, pos.tp_px, fee, pnl_p, "TP");
                continue;
            }
            pos.mark_px = px;
            self.positions.insert(sym, pos);
        }

        let equity = self.recompute_stats(mark_prices, ts_ms, false);
        let mut gross_notional = self.gross_notional;

        // 2. 已挂在盘口的 GTX 挂单：市价穿透挂单价即刻成交，或先触及 TP 则逃逸撤单
        let mut pend_order: Vec<(String, f64)> = self.pending.iter().map(|(s, p)| (s.clone(), p.score)).collect();
        pend_order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));

        for (sym, _) in pend_order {
            let Some(&px) = mark_prices.get(&sym).filter(|&&v| v > 0.0) else {
                continue;
            };
            let pend = match self.pending.remove(&sym) {
                Some(p) => p,
                None => continue,
            };
            let lim = pend.limit_px;
            let (runaway_px, runaway_frac) = self.pending_runaway_px(&pend);
            let ran_away = (pend.side == 1 && px >= runaway_px) || (pend.side == -1 && px <= runaway_px);
            let filled = (pend.side == 1 && px <= lim * (1.0 - self.config.entry_pen))
                || (pend.side == -1 && px >= lim * (1.0 + self.config.entry_pen));

            if filled {
                let abc_open = self.positions.values().filter(|p| p.sleeve != "D").count();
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
                    continue;
                }
                let sl_dist = (lim - pend.sl_px).abs() / lim;
                if sl_dist < self.config.min_sl_pct || sl_dist > self.config.max_sl_pct_for(&pend.sleeve) {
                    continue;
                }
                let size_base = if self.config.compounding { equity } else { self.capital };
                let risk_usd = size_base
                    * self.config.risk_per_trade_for(&pend.sleeve)
                    * self.config.risk_scale_for(&pend.sleeve, sl_dist)
                    * pend.effective_risk_mult();
                let notional = (risk_usd / sl_dist).min(size_base * self.config.max_pos_lev);
                if gross_notional + notional > equity * self.config.max_total_gross_lev {
                    continue;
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
                    mark_px: px,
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
                    tp1_fill_px: 0.0,
                    tp1_filled_qty: 0.0,
                    partial_realized_pnl: 0.0,
                    partial_exit_fee: 0.0,
                    ema_exit_px: 0.0,
                    ema_exit_period: 0,
                    ema_min_hold: 0,
                    is_live: false,
                };

                if (pend.side == 1 && px <= pend.sl_px) || (pend.side == -1 && px >= pend.sl_px) {
                    let pnl_p = qty * if pend.side == 1 { pend.sl_px - lim } else { lim - pend.sl_px };
                    let sfee = qty * pend.sl_px * self.config.sl_cost;
                    self.record_closed_trade(ts_ms, &pos_obj, pend.sl_px, sfee, pnl_p, "FILL_BAR_SL");
                    continue;
                }

                gross_notional += notional;
                let side_cn = if pend.side == 1 { "做多" } else { "做空" };
                let tp_note = if has_lad {
                    format!("TP1 {:.6} / TP2 {:.6}", pend.tp_px, tp2_px)
                } else {
                    format!("TP {:.6}", pend.tp_px)
                };
                self.log_event(
                    ts_ms,
                    "FILL",
                    &sym,
                    &pend.sleeve,
                    format!(
                        "[{}] {} {} 盘中 Maker 成交 @ {:.6}（市价 {:.6}）· 名义 ${:.0} · SL {:.6} / {}",
                        pend.sleeve, sym, side_cn, lim, px, notional, pend.sl_px, tp_note
                    ),
                );
                self.positions.insert(sym, pos_obj);
                continue;
            }

            if ran_away {
                self.funnel.runaway += 1;
                let msg = if runaway_frac < 0.999 {
                    format!(
                        "[{}] {} 市价 {:.6} 已达止盈距离 {:.0}%（阈值 {:.6}），撤销未成交挂单",
                        pend.sleeve,
                        sym,
                        px,
                        runaway_frac * 100.0,
                        runaway_px
                    )
                } else {
                    format!("[{}] {} 市价 {:.6} 已直接触及止盈位 {:.6}，撤销未成交挂单", pend.sleeve, sym, px, pend.tp_px)
                };
                self.log_event(ts_ms, "RUNAWAY", &sym, &pend.sleeve, msg);
                continue;
            }

            self.pending.insert(sym, pend);
        }

        self.recompute_stats(mark_prices, ts_ms, true);
    }
}

