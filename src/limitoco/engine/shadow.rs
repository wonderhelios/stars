//! Closed-bar shadow simulation, shared causal signal scanner, and OI/Taker candidate pre-scanner.

use super::universe::{prepare_closed_series, rank_universe};
use crate::limitoco::signals::{
    apply_a_sniper_4f, apply_oi_filter_and_scale, build_btc_regime, detect_sleeve_a,
    detect_sleeve_b, detect_sleeve_c, detect_sleeve_d, detect_sleeve_e, ema_vec, snap_hour,
    strict_funding_sum,
};
use crate::limitoco::{
    Bar1h, LimitOcoState, OiMetricsSnapshot, OpenPosition, PendingOrder, SignalOrder,
    TakerLsSnapshot, HOUR_MS,
};
use std::collections::HashMap;

impl LimitOcoState {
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
        self.process_closed_bar_with_enrichment(
            bar_ts,
            bars_by_sym,
            funding_by_sym,
            asset_class_by_sym,
            live_marks,
            allow_new_signals,
            oi_by_sym,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn process_closed_bar_with_enrichment(
        &mut self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_class_by_sym: &HashMap<String, String>,
        live_marks: Option<&HashMap<String, f64>>,
        allow_new_signals: bool,
        oi_by_sym: Option<&HashMap<String, OiMetricsSnapshot>>,
        taker_by_sym: Option<&HashMap<String, TakerLsSnapshot>>,
    ) {
        self.roll_daily_breaker(bar_ts);
        let bar_close_ms = bar_ts + HOUR_MS;

        // Strictly slice up to `bar_ts` so future bars can never enter indicators
        let sliced = prepare_closed_series(bar_ts, bars_by_sym, funding_by_sym, &self.config);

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
                let (f_sum, next_fund_ts) = if pos.is_ema_trailing() || pos.sleeve == "E" {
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
                let reason = pos.format_partial_exit_reason("SL");
                self.record_closed_trade(bar_close_ms, &pos, c_px, c_fee, c_pnl, &reason);
                continue;
            }

            // 1b. Sleeve D pure partial TP1/TP2 (optional, NO SL move) + EMA trend-trailing exit OR Maker TP (Sleeves A / B / C)
            if pos.is_ema_trailing() {
                if pos.has_d_partial_tp()
                    && !pos.tp1_filled
                    && b.high >= pos.tp_px * (1.0 + self.config.tp_pen)
                {
                    self.apply_shadow_tp1_fill(bar_close_ms, &mut pos);
                }
                if pos.has_d_partial_tp2()
                    && !pos.tp2_filled
                    && b.high >= pos.tp2_px * (1.0 + self.config.tp_pen)
                {
                    self.apply_shadow_d_tp2_fill(bar_close_ms, &mut pos);
                }
                let closes: Vec<f64> = s_bars[..=(*idx)].iter().map(|x| x.close).collect();
                let ema_val = ema_vec(&closes, pos.ema_exit_period)[*idx];
                pos.ema_exit_px = ema_val;
                if pos.hold_bars >= pos.ema_min_hold && b.close < ema_val {
                    let pnl_p = pos.qty * (b.close - pos.entry_px);
                    let fee = pos.qty * b.close * self.config.time_exit_cost;
                    let (c_px, c_fee, c_pnl) = Self::combine_exit_with_partial(&pos, b.close, fee, pnl_p);
                    let reason = pos.format_partial_exit_reason(&format!("EMA{}", pos.ema_exit_period));
                    self.record_closed_trade(bar_close_ms, &pos, c_px, c_fee, c_pnl, &reason);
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
                let reason = pos.format_partial_exit_reason("TIME");
                self.record_closed_trade(bar_close_ms, &pos, c_px, c_fee, c_pnl, &reason);
                continue;
            }

            // 1d. V3.5 Sleeve B BTC-3h surge underwater evacuation (`B_V_EXIT`)
            if pos.sleeve == "B" && pos.side == -1 && self.config.b_evac_triggered(btc_ctx.ret3h) {
                let pnl_p = pos.qty * (pos.entry_px - b.close);
                let u_net = pos.partial_realized_pnl - pos.partial_exit_fee + pnl_p + pos.funding_usd - pos.fee_usd;
                if u_net < 0.0 {
                    let fee = pos.qty * b.close * self.config.time_exit_cost;
                    let (c_px, c_fee, c_pnl) = Self::combine_exit_with_partial(&pos, b.close, fee, pnl_p);
                    self.record_closed_trade(bar_close_ms, &pos, c_px, c_fee, c_pnl, "B_V_EXIT");
                    continue;
                }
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
                let sl_hit_now = (pend.side == 1 && b.low <= pend.sl_px) || (pend.side == -1 && b.high >= pend.sl_px);
                if let Some(notional) = self.fill_shadow_pending_order(
                    sym,
                    &pend,
                    bar_close_ms,
                    b.close,
                    sl_hit_now,
                    equity,
                    gross_notional,
                    asset_class_by_sym,
                    false,
                ) {
                    gross_notional += notional;
                }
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

        // 2b. V3.6.3: BTC 3h 急拉触发撤离门控时，同步撤销在途未成交的策略 B 做空挂单
        if self.config.b_evac_triggered(btc_ctx.ret3h) {
            let b_pends: Vec<String> = self
                .pending
                .iter()
                .filter(|(_, p)| p.sleeve == "B")
                .map(|(s, _)| s.clone())
                .collect();
            for sym in b_pends {
                self.pending.remove(&sym);
                self.funnel.expired += 1;
                self.log_event(
                    bar_close_ms,
                    "EXPIRED",
                    &sym,
                    "B",
                    format!(
                        "[B] {} 触发 BTC3h急拉避险 (BTC3h {:+.2}% ≥ {:.1}%)，撤销在途未成交做空挂单",
                        sym,
                        btc_ctx.ret3h * 100.0,
                        self.config.b_btc_3h_evac_pct * 100.0
                    ),
                );
            }
        }

        // 3. Dynamic Top-80 (A/B/C) + Top-150 crypto excl. BTC/ETH (D) ranking & new closed-bar signal generation
        let ranked = rank_universe(&sliced, asset_class_by_sym, &self.config);
        self.update_universe_preview_and_radar(
            &ranked,
            &sliced,
            funding_by_sym,
            asset_class_by_sym,
            &btc_ctx,
            bar_close_ms,
        );
        let top_liquid = ranked.top_liquid;
        let top_d_crypto = ranked.top_d_crypto;

        if !allow_new_signals {
            // 冷启动距上根整点收盘已过久，或历史补扫阶段：仅更新 BTC 罗盘与宇宙雷达，不回溯挂陈旧单
        } else if self.daily_breaker_active {
            self.funnel.breaker_skipped += 1;
        } else {
            let abc_open = self.positions.values().filter(|p| p.is_abc_pool()).count();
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
                        self.record_funnel_tag("A", tag);
                        if let Some(mut s) = sig {
                            if s.side == -1 && self.config.a_sniper_enabled {
                                let oi_snap = oi_by_sym.and_then(|m| m.get(sym));
                                let tkr_snap = taker_by_sym.and_then(|m| m.get(sym));
                                if let Some(msg) = apply_a_sniper_4f(&self.config, &mut s, oi_snap, tkr_snap, bar_close_ms) {
                                    self.log_event(bar_close_ms, "INFO", sym, "A", msg);
                                }
                            }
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
            let has_open_c = self.positions.values().any(|p| p.sleeve == "C");
            if self.config.enabled_b
                && !self.config.b_paused_by_cb_mutex(has_open_c, btc_ctx.crash_guard_active)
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
                        self.record_funnel_tag("B", tag);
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
                        self.record_funnel_tag("C", tag);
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

            // Sleeve D (V3.0 Negative-Funding Short-Squeeze Breakout Long — independent slot & risk budget;
            // V3.6 scales risk by `d_btc_down_scale` when BTC EMA168 < EMA336)
            let d_regime_scale = self.config.d_regime_risk_scale(btc_ctx.ema168, btc_ctx.ema336);
            let mut d_open = self.positions.values().filter(|p| p.sleeve == "D").count();
            if self.config.enabled_d
                && d_regime_scale > 0.0
                && d_open < self.config.sleeve_d_max_pos
                && equity > 0.0
            {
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
                        self.record_funnel_tag("D", tag);
                        if let Some(mut s) = sig {
                            if d_regime_scale < 1.0 - 1e-9 {
                                s.risk_mult *= d_regime_scale;
                                s.reason = format!("{} · BTC空头{:.2}x", s.reason, d_regime_scale);
                            }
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
                    let d_rm = if sig.risk_mult.is_finite() { sig.risk_mult.clamp(0.0, 2.0) } else { 1.0 };
                    if d_rm <= 0.0 {
                        continue;
                    }
                    let risk_usd = size_base * self.config.d_risk_per_trade * d_rm;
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

                    let (d_tp_px, d_tp2_px, d_tp_pct, d_tp1_frac, d_tp1_qty, d_tp2_qty) =
                        if self.config.d_has_partial_tp() {
                            let r_px = (entry_px - sl_px).max(1e-12);
                            let tp1 = entry_px + self.config.d_tp1_rr * r_px;
                            let q1 = qty * self.config.d_tp1_frac;
                            if self.config.d_has_partial_tp2() {
                                let tp2 = entry_px + self.config.d_tp2_rr * r_px;
                                let q2 = qty * self.config.d_tp2_frac;
                                (tp1, tp2, (tp1 - entry_px) / entry_px * 100.0, self.config.d_tp1_frac, q1, q2)
                            } else {
                                let q_rem = (qty - q1).max(0.0);
                                (tp1, 0.0, (tp1 - entry_px) / entry_px * 100.0, self.config.d_tp1_frac, q1, q_rem)
                            }
                        } else {
                            (0.0, 0.0, 0.0, 1.0, qty, 0.0)
                        };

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
                        tp_px: d_tp_px,
                        tp2_px: d_tp2_px,
                        tp1_frac: d_tp1_frac,
                        tp1_qty: d_tp1_qty,
                        tp2_qty: d_tp2_qty,
                        sl_pct: sl_dist * 100.0,
                        tp_pct: d_tp_pct,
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
                        tp2_filled: false,
                        tp1_fill_px: 0.0,
                        tp1_filled_qty: 0.0,
                        partial_realized_pnl: 0.0,
                        partial_exit_fee: 0.0,
                        ema_exit_px: sig.ema_exit_px,
                        ema_exit_period: self.config.d_ema_exit_period,
                        ema_min_hold: self.config.d_ema_min_hold,
                        is_live: false,
                    };
                    let tp1_note = if d_tp_px > 0.0 && d_tp2_px > d_tp_px {
                        format!(
                            " · TP1 {:.6} ({:.0}%@{:.1}R) + TP2 {:.6} ({:.0}%@{:.1}R)",
                            d_tp_px,
                            d_tp1_frac * 100.0,
                            self.config.d_tp1_rr,
                            d_tp2_px,
                            self.config.d_tp2_frac * 100.0,
                            self.config.d_tp2_rr
                        )
                    } else if d_tp_px > 0.0 {
                        format!(
                            " · TP1 {:.6} ({:.0}%@{:.1}R)",
                            d_tp_px,
                            d_tp1_frac * 100.0,
                            self.config.d_tp1_rr
                        )
                    } else {
                        String::new()
                    };
                    self.log_event(
                        bar_close_ms,
                        "FILL",
                        &sig.symbol,
                        "D",
                        format!(
                            "[D] {} 做多 市价开仓 @ {:.6} · 名义 ${:.0} · SL {:.6} (-{:.1}%){} / EMA{} {:.6} ({})",
                            sig.symbol,
                            entry_px,
                            notional,
                            sl_px,
                            sl_dist * 100.0,
                            tp1_note,
                            self.config.d_ema_exit_period,
                            sig.ema_exit_px,
                            sig.reason
                        ),
                    );
                    self.positions.insert(sig.symbol.clone(), pos_obj);
                }
            }

            // Sleeve E (V3.7 New-Listing 0.5~14d Dual-Regime FC1 Short + FC2 Squeeze Long — independent 3-slot & 0.5%R budget)
            let mut e_open = self.positions.values().filter(|p| p.sleeve == "E").count();
            if self.config.enabled_e
                && (self.config.e_fc1_enabled || self.config.e_fc2_enabled)
                && e_open < self.config.sleeve_e_max_pos
                && equity > 0.0
            {
                let mut cands = Vec::new();
                for (sym, (s_bars, ind, idx)) in &sliced {
                    if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                        continue;
                    }
                    if self.cooldowns.get(&format!("E:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                        continue;
                    }
                    let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
                    let onboard = self.onboard_by_sym.get(sym).copied().unwrap_or(0);
                    let has_spot = self.spot_syms.contains(sym);
                    let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                    let (sig, tag) = detect_sleeve_e(
                        sym,
                        cls,
                        onboard,
                        has_spot,
                        s_bars,
                        ind,
                        fev,
                        *idx,
                        &self.config,
                    );
                    self.record_funnel_tag("E", tag);
                    if let Some(s) = sig {
                        cands.push(s);
                    }
                }
                cands.sort_by(|a, b| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.symbol.cmp(&b.symbol))
                });
                let mut e_gross: f64 = self
                    .positions
                    .values()
                    .filter(|p| p.sleeve == "E")
                    .map(|p| p.notional)
                    .sum();
                let size_base = if self.config.compounding { equity } else { self.capital };
                for sig in cands {
                    if e_open >= self.config.sleeve_e_max_pos {
                        break;
                    }
                    if self.positions.contains_key(&sig.symbol) || self.pending.contains_key(&sig.symbol) {
                        continue;
                    }
                    let entry_px = live_marks
                        .and_then(|m| m.get(&sig.symbol).copied())
                        .filter(|&v| v > 0.0)
                        .unwrap_or(sig.signal_close);
                    let sl_dist = sig.sl_pct;
                    let tp_dist = sig.tp_pct;
                    if entry_px <= 0.0
                        || sl_dist < self.config.e_min_sl_pct
                        || sl_dist > self.config.e_max_sl_pct
                    {
                        continue;
                    }
                    let e_rm = if sig.risk_mult.is_finite() { sig.risk_mult.clamp(0.0, 2.0) } else { 1.0 };
                    if e_rm <= 0.0 {
                        continue;
                    }
                    let risk_usd = size_base * self.config.e_risk_per_trade * e_rm;
                    let raw_notional = risk_usd / sl_dist;
                    let notional = raw_notional.min(size_base * self.config.e_max_pos_lev);
                    if notional < self.config.e_min_eff_r * raw_notional {
                        self.funnel.e_ant_blocked += 1;
                        continue;
                    }
                    if e_gross + notional > equity * self.config.e_max_gross_lev
                        || gross_notional + notional > equity * self.config.max_total_gross_lev
                    {
                        continue;
                    }
                    let sl_px = entry_px * (1.0 - (sig.side as f64) * sl_dist);
                    let tp_px = entry_px * (1.0 + (sig.side as f64) * tp_dist);
                    if sl_px <= 0.0 || tp_px <= 0.0 {
                        continue;
                    }
                    let qty = notional / entry_px;
                    let efee = notional * self.config.time_exit_cost;
                    self.cash -= efee;
                    self.total_fees += efee;
                    e_gross += notional;
                    gross_notional += notional;
                    e_open += 1;
                    self.funnel.e_entered += 1;

                    let side_cn = if sig.side == 1 { "做多" } else { "做空" };
                    let pos_obj = OpenPosition {
                        sleeve: "E".into(),
                        symbol: sig.symbol.clone(),
                        asset_class: "crypto".into(),
                        side: sig.side,
                        entry_ts: bar_close_ms,
                        last_fund_ts: snap_hour(bar_close_ms),
                        entry_px,
                        mark_px: entry_px,
                        qty,
                        orig_qty: qty,
                        notional,
                        risk_usd: notional * sl_dist,
                        sl_px,
                        tp_px,
                        tp2_px: 0.0,
                        tp1_frac: 1.0,
                        tp1_qty: qty,
                        tp2_qty: 0.0,
                        sl_pct: sl_dist * 100.0,
                        tp_pct: tp_dist * 100.0,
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
                    self.log_event(
                        bar_close_ms,
                        "FILL",
                        &sig.symbol,
                        "E",
                        format!(
                            "[E] {} {} 市价开仓 @ {:.6} · 名义 ${:.0} · SL {:.6} (-{:.1}%) / TP {:.6} (+{:.1}%) · 最长{}h ({})",
                            sig.symbol,
                            side_cn,
                            entry_px,
                            notional,
                            sl_px,
                            sl_dist * 100.0,
                            tp_px,
                            tp_dist * 100.0,
                            sig.max_hold_bars,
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
    pub(in crate::limitoco) fn place_pending(&mut self, sig: SignalOrder, ts_ms: i64, live_mark: Option<f64>) -> bool {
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

        let risk_mult = sig.effective_risk_mult();
        if risk_mult <= 0.0 {
            return false;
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
    pub(in crate::limitoco) fn scan_closed_bar_signals(
        &mut self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_class_by_sym: &HashMap<String, String>,
        allow_new_signals: bool,
    ) -> Vec<SignalOrder> {
        let bar_close_ms = bar_ts + HOUR_MS;
        let sliced = prepare_closed_series(bar_ts, bars_by_sym, funding_by_sym, &self.config);

        let btc_ctx = if let Some((btc_bars, btc_ind, bi)) = sliced.get("BTCUSDT") {
            build_btc_regime(btc_bars, btc_ind, *bi, bar_ts, &self.config)
        } else {
            self.btc_regime.clone()
        };
        self.btc_regime = btc_ctx.clone();

        let ranked = rank_universe(&sliced, asset_class_by_sym, &self.config);
        self.update_universe_preview_and_radar(
            &ranked,
            &sliced,
            funding_by_sym,
            asset_class_by_sym,
            &btc_ctx,
            bar_close_ms,
        );
        let top_liquid = ranked.top_liquid;
        let top_d_crypto = ranked.top_d_crypto;

        let mut out = Vec::new();
        if !allow_new_signals {
            return out;
        }
        if self.daily_breaker_active {
            self.funnel.breaker_skipped += 1;
            return out;
        }

        let abc_open = self.positions.values().filter(|p| p.is_abc_pool()).count();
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
                    self.record_funnel_tag("A", tag);
                    if let Some(s) = sig {
                        cands.push(s);
                    }
                }
            }
            cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
            out.extend(cands.into_iter().take(self.config.sleeve_a_max_pos * 2));
        }

        // Sleeve B
        let has_open_c = self.positions.values().any(|p| p.sleeve == "C");
        if self.config.enabled_b
            && !self.config.b_paused_by_cb_mutex(has_open_c, btc_ctx.crash_guard_active)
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
                    self.record_funnel_tag("B", tag);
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
                    self.record_funnel_tag("C", tag);
                    if let Some(s) = sig {
                        cands.push(s);
                    }
                }
            }
            cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
            out.extend(cands.into_iter().take(self.config.sleeve_c_max_pos * 2));
        }
        }

        // Sleeve D (V3.0 Negative-Funding Short-Squeeze Breakout Long — independent slot cap;
        // V3.6 scales risk by `d_btc_down_scale` when BTC EMA168 < EMA336)
        let d_regime_scale = self.config.d_regime_risk_scale(btc_ctx.ema168, btc_ctx.ema336);
        if self.config.enabled_d
            && d_regime_scale > 0.0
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
                    self.record_funnel_tag("D", tag);
                    if let Some(mut s) = sig {
                        if d_regime_scale < 1.0 - 1e-9 {
                            s.risk_mult *= d_regime_scale;
                            s.reason = format!("{} · BTC空头{:.2}x", s.reason, d_regime_scale);
                        }
                        cands.push(s);
                    }
                }
            }
            cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.symbol.cmp(&b.symbol)));
            out.extend(cands.into_iter().take(self.config.sleeve_d_max_pos));
        }

        // Sleeve E (V3.7 New-Listing 0.5~14d Dual-Regime FC1 Short + FC2 Squeeze Long — independent 3-slot cap)
        if self.config.enabled_e
            && (self.config.e_fc1_enabled || self.config.e_fc2_enabled)
            && self.positions.values().filter(|p| p.sleeve == "E").count() < self.config.sleeve_e_max_pos
        {
            let mut cands = Vec::new();
            for (sym, (s_bars, ind, idx)) in &sliced {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) {
                    continue;
                }
                if out.iter().any(|x| x.symbol == *sym) {
                    continue;
                }
                if self.cooldowns.get(&format!("E:{sym}")).copied().unwrap_or(0) > bar_close_ms {
                    continue;
                }
                let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
                let onboard = self.onboard_by_sym.get(sym).copied().unwrap_or(0);
                let has_spot = self.spot_syms.contains(sym);
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                let (sig, tag) = detect_sleeve_e(
                    sym,
                    cls,
                    onboard,
                    has_spot,
                    s_bars,
                    ind,
                    fev,
                    *idx,
                    &self.config,
                );
                self.record_funnel_tag("E", tag);
                if let Some(s) = sig {
                    cands.push(s);
                }
            }
            cands.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.symbol.cmp(&b.symbol))
            });
            out.extend(cands.into_iter().take(self.config.sleeve_e_max_pos));
        }

        out
    }

    /// Lightweight pre-scan returning `(oi_syms, a_short_syms)` for symbols passing Sleeve A-Short,
    /// B, or D K-line+funding rules on `bar_ts` (`0..8` coins per hour) so Shadow mode fetches
    /// Binance OI history and 5m taker buy/sell ratio only for those candidates.
    pub(in crate::limitoco) fn preview_enrichment_symbols(
        &self,
        bar_ts: i64,
        bars_by_sym: &HashMap<String, Vec<Bar1h>>,
        funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
        asset_class_by_sym: &HashMap<String, String>,
    ) -> (Vec<String>, Vec<String>) {
        let bar_close_ms = bar_ts + HOUR_MS;
        let sliced = prepare_closed_series(bar_ts, bars_by_sym, funding_by_sym, &self.config);
        let Some((btc_bars, btc_ind, bi)) = sliced.get("BTCUSDT") else {
            return (Vec::new(), Vec::new());
        };
        let btc_ctx = build_btc_regime(btc_bars, btc_ind, *bi, bar_ts, &self.config);

        let ranked = rank_universe(&sliced, asset_class_by_sym, &self.config);
        let top_liquid = ranked.top_liquid;
        let top_d = ranked.top_d_crypto;

        let mut oi_syms = Vec::new();
        let mut a_short_syms = Vec::new();
        if self.config.enabled_a && self.config.a_sniper_enabled {
            for sym in &top_liquid {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) { continue; }
                if self.cooldowns.get(&format!("A:{sym}")).copied().unwrap_or(0) > bar_close_ms { continue; }
                if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                    if let (Some(sig), _) = detect_sleeve_a(sym, s_bars, ind, *idx, &btc_ctx, &self.config) {
                        if sig.side == -1 {
                            if !oi_syms.contains(sym) { oi_syms.push(sym.clone()); }
                            if !a_short_syms.contains(sym) { a_short_syms.push(sym.clone()); }
                        }
                    }
                }
            }
        }
        let has_open_c = self.positions.values().any(|p| p.sleeve == "C");
        if self.config.enabled_b
            && self.config.b_oi_surge_chg6_pct > 0.0
            && !self.config.b_paused_by_cb_mutex(has_open_c, btc_ctx.crash_guard_active)
        {
            for sym in &top_liquid {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) { continue; }
                if self.cooldowns.get(&format!("B:{sym}")).copied().unwrap_or(0) > bar_close_ms { continue; }
                if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                    if detect_sleeve_b(sym, s_bars, ind, *idx, &btc_ctx, &self.config).0.is_some()
                        && !oi_syms.contains(sym)
                    {
                        oi_syms.push(sym.clone());
                    }
                }
            }
        }
        if self.config.enabled_d && self.config.d_min_oi_to_vol24 > 0.0 {
            for sym in &top_d {
                if self.positions.contains_key(sym) || self.pending.contains_key(sym) || oi_syms.contains(sym) { continue; }
                if self.cooldowns.get(&format!("D:{sym}")).copied().unwrap_or(0) > bar_close_ms { continue; }
                let cls = asset_class_by_sym.get(sym).map(|s| s.as_str()).unwrap_or("crypto");
                let fev = funding_by_sym.get(sym).map(|v| v.as_slice()).unwrap_or(&[]);
                if let Some((s_bars, ind, idx)) = sliced.get(sym) {
                    if detect_sleeve_d(sym, cls, s_bars, ind, fev, *idx, &self.config).0.is_some() {
                        oi_syms.push(sym.clone());
                    }
                }
            }
        }
        (oi_syms, a_short_syms)
    }

}
