//! 60-second intrabar mark-to-market execution for shadow positions and resting GTX pending orders.

use crate::limitoco::LimitOcoState;
use std::collections::HashMap;

impl LimitOcoState {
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
                let reason = pos.format_partial_exit_reason("SL");
                self.record_closed_trade(ts_ms, &pos, c_px, c_fee, c_pnl, &reason);
                continue;
            }
            if pos.is_ema_trailing() {
                if pos.has_d_partial_tp()
                    && !pos.tp1_filled
                    && px >= pos.tp_px * (1.0 + self.config.tp_pen)
                {
                    self.apply_shadow_tp1_fill(ts_ms, &mut pos);
                }
                if pos.has_d_partial_tp2()
                    && !pos.tp2_filled
                    && px >= pos.tp2_px * (1.0 + self.config.tp_pen)
                {
                    self.apply_shadow_d_tp2_fill(ts_ms, &mut pos);
                }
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
                let sl_hit_now = (pend.side == 1 && px <= pend.sl_px) || (pend.side == -1 && px >= pend.sl_px);
                if let Some(notional) = self.fill_shadow_pending_order(
                    sym,
                    &pend,
                    ts_ms,
                    px,
                    sl_hit_now,
                    equity,
                    gross_notional,
                    asset_class_by_sym,
                    true,
                ) {
                    gross_notional += notional;
                }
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

