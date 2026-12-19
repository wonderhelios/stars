//! Live order submission for Sleeve D (market + Algo SL + pure partial TP1) and Sleeves A/B/C (passive GTX).

use super::fills::{live_target_leverage, LIVE_TAKER_FEE};
use super::reconcile::plan_live_pending_slot;
use crate::limitoco::binance::{
    make_client_oid, round_price, round_qty_floor, BinanceAccountSummary, BinanceClient, RoundMode,
    SymbolFilter,
};
use crate::limitoco::{LimitOcoState, OpenPosition, PendingOrder, SignalOrder};
use std::collections::{HashMap, HashSet};
use tracing::warn;

pub(super) async fn submit_live_signals(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    acct: &BinanceAccountSummary,
    signals: Vec<SignalOrder>,
    peer_blocked: &HashSet<String>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    ts_ms: i64,
) {
    let equity = state.equity;
    if equity <= 0.0 {
        return;
    }
    let target_lev = live_target_leverage(state.config.max_total_gross_lev);
    let d_target_lev = live_target_leverage(state.config.d_max_gross_lev.max(state.config.max_total_gross_lev));
    let e_target_lev = live_target_leverage(state.config.e_max_gross_lev.max(state.config.max_total_gross_lev));
    let mut batch_notional = 0.0;
    let mut d_gross: f64 = state.positions.values().filter(|p| p.sleeve == "D").map(|p| p.notional).sum();
    let mut d_open = state.positions.values().filter(|p| p.sleeve == "D").count();
    let mut e_gross: f64 = state.positions.values().filter(|p| p.sleeve == "E").map(|p| p.notional).sum();
    let mut e_open = state.positions.values().filter(|p| p.sleeve == "E").count();

    for sig in signals {
        let sym = sig.symbol.clone();
        if state.positions.contains_key(&sym) || state.pending.contains_key(&sym) {
            continue;
        }
        if peer_blocked.contains(&sym) {
            state.log_event(
                ts_ms,
                "INFO",
                &sym,
                &sig.sleeve,
                format!("[{}] 同账户互斥跳过 {}：外部轧空实盘已持有该标的", sig.sleeve, sym),
            );
            continue;
        }

        let Some(flt) = filters.get(&sym) else {
            continue;
        };
        if let Some(lp) = acct.positions.get(&sym) {
            if lp.position_amt.abs() >= flt.step_size * 0.5 {
                state.log_event(
                    ts_ms,
                    "INFO",
                    &sym,
                    &sig.sleeve,
                    format!("[{}] 跳过 {}：币安账户已存在持仓 ({:.4})，避免单向持仓串仓", sig.sleeve, sym, lp.position_amt),
                );
                continue;
            }
        }

        if sig.is_market_entry && sig.sleeve == "E" {
            submit_live_sleeve_e_entry(
                state,
                binance,
                sig,
                flt,
                mark_prices,
                equity,
                e_target_lev,
                &mut e_open,
                &mut e_gross,
                &mut batch_notional,
                ts_ms,
            )
            .await;
        } else if sig.is_market_entry {
            submit_live_sleeve_d_entry(
                state,
                binance,
                sig,
                flt,
                mark_prices,
                equity,
                d_target_lev,
                &mut d_open,
                &mut d_gross,
                ts_ms,
            )
            .await;
        } else {
            submit_live_gtx_entry(
                state,
                binance,
                sig,
                flt,
                mark_prices,
                equity,
                target_lev,
                &mut batch_notional,
                ts_ms,
            )
            .await;
        }
    }
}

/// Branch 1: Sleeve D (Market Breakout Entry + Algo Hard SL + Optional Pure Partial TP1 + Closed-Bar EMA Exit).
#[allow(clippy::too_many_arguments)]
async fn submit_live_sleeve_d_entry(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    sig: SignalOrder,
    flt: &SymbolFilter,
    mark_prices: &HashMap<String, f64>,
    equity: f64,
    d_target_lev: u32,
    d_open: &mut usize,
    d_gross: &mut f64,
    ts_ms: i64,
) {
    let sym = sig.symbol.clone();
    if *d_open >= state.config.sleeve_d_max_pos {
        return;
    }
    let mark_px = mark_prices.get(&sym).copied().filter(|&v| v > 0.0).unwrap_or(sig.signal_close);
    let sl_est = mark_px - state.config.d_sl_atr * sig.atr24;
    let sl_dist = (mark_px - sl_est) / mark_px.max(1e-12);
    if sl_est <= 0.0 || sl_dist < state.config.d_min_sl_pct || sl_dist > state.config.d_max_sl_pct {
        return;
    }
    let d_rm = if sig.risk_mult.is_finite() { sig.risk_mult.clamp(0.0, 2.0) } else { 1.0 };
    if d_rm <= 0.0 {
        return;
    }
    let size_base = if state.config.compounding { equity } else { state.capital };
    let risk_usd_est = size_base * state.config.d_risk_per_trade * d_rm;
    let notional = (risk_usd_est / sl_dist).min(size_base * state.config.d_max_pos_lev);
    if *d_gross + notional > equity * state.config.d_max_gross_lev {
        return;
    }
    let (qty_req, qty_str) = round_qty_floor(notional / mark_px, flt);
    if qty_req < flt.min_qty || qty_req * mark_px < flt.min_notional {
        state.log_event(
            ts_ms,
            "INFO",
            &sym,
            &sig.sleeve,
            format!(
                "[{}] {} 跳过：名义 ${:.1} 低于币安最小下单额 ${:.1}",
                sig.sleeve,
                sym,
                qty_req * mark_px,
                flt.min_notional
            ),
        );
        return;
    }
    if let Err(e) = binance.ensure_cross_and_leverage(&sym, d_target_lev).await {
        state.log_event(
            ts_ms,
            "ERROR",
            &sym,
            &sig.sleeve,
            format!("[{}] {} 设置全仓/{}x 杠杆失败: {e}", sig.sleeve, sym, d_target_lev),
        );
        return;
    }

            let coid = make_client_oid("e", &sig.sleeve, &sym, ts_ms);
            match binance.place_market_entry(&sym, 1, &qty_str, &coid).await {
                Ok(mut ord) => {
                    // 市价单 ACK 响应可能不带 avgPrice/executedQty：回查一次真实成交价，
                    // 让硬止损与 1R 锚定在真实成交价而非标记价（WOOUSDT 复盘缺陷）。
                    if (ord.avg_price <= 0.0 || ord.executed_qty <= 0.0) && ord.order_id > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        if let Ok(q) = binance.query_order(&sym, ord.order_id).await {
                            if q.avg_price > 0.0 {
                                ord.avg_price = q.avg_price;
                            }
                            if q.executed_qty > 0.0 {
                                ord.executed_qty = q.executed_qty;
                            }
                        }
                    }
                    if ord.avg_price <= 0.0 {
                        state.log_event(
                            ts_ms,
                            "WARN",
                            &sym,
                            &sig.sleeve,
                            format!("[{}] {} 市价开仓未取得成交均价，止损暂按标记价 {:.6} 锚定", sig.sleeve, sym, mark_px),
                        );
                    }
                    let fill_px = if ord.avg_price > 0.0 { ord.avg_price } else { mark_px };
                    let fill_qty = if ord.executed_qty > 0.0 { ord.executed_qty } else { qty_req };
                    let fill_notional = fill_qty * fill_px;
                    let sl_px_raw = fill_px - state.config.d_sl_atr * sig.atr24;
                    let (sl_px, sl_str) = round_price(sl_px_raw, flt, RoundMode::Nearest);
                    let act_sl_dist = ((fill_px - sl_px) / fill_px.max(1e-12)).max(1e-6);
                    let act_risk_usd = fill_notional * act_sl_dist;
                    let efee = fill_notional * LIVE_TAKER_FEE;
                    state.total_fees += efee;

                    let sl_oid = make_client_oid("sl", &sig.sleeve, &sym, ts_ms + 1);
                    let sl_id = match binance.place_stop_market_close(&sym, 1, &sl_str, &sl_oid).await {
                        Ok(o) => Some(o.order_id),
                        Err(e) => {
                            // Anti-naked fail-safe: immediately close if hard SL arming fails
                            state.log_event(
                                ts_ms,
                                "ERROR",
                                &sym,
                                &sig.sleeve,
                                format!("[{}] {} 实盘市价开仓后挂硬止损失败({e})，触发紧急市价平仓保护", sig.sleeve, sym),
                            );
                            let (_, c_qty_str) = round_qty_floor(fill_qty, flt);
                            let em_oid = make_client_oid("em", &sig.sleeve, &sym, ts_ms + 2);
                            let em_pos = OpenPosition {
                                sleeve: sig.sleeve.clone(),
                                symbol: sym.clone(),
                                asset_class: "crypto".into(),
                                side: 1,
                                entry_ts: ts_ms,
                                last_fund_ts: crate::limitoco::signals::snap_hour(ts_ms),
                                entry_px: fill_px,
                                mark_px,
                                qty: fill_qty,
                                orig_qty: fill_qty,
                                notional: fill_notional,
                                risk_usd: act_risk_usd,
                                sl_px,
                                tp_px: 0.0,
                                tp2_px: 0.0,
                                tp1_frac: 1.0,
                                tp1_qty: fill_qty,
                                tp2_qty: 0.0,
                                sl_pct: act_sl_dist * 100.0,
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
                                tp2_filled: false,
                                tp1_fill_px: 0.0,
                                tp1_filled_qty: 0.0,
                                partial_realized_pnl: 0.0,
                                partial_exit_fee: 0.0,
                                ema_exit_px: sig.ema_exit_px,
                                ema_exit_period: state.config.d_ema_exit_period,
                                ema_min_hold: state.config.d_ema_min_hold,
                                is_live: true,
                            };
                            match binance.place_market_close(&sym, 1, &c_qty_str, &em_oid).await {
                                Ok(em_ord) => {
                                    let em_px = if em_ord.avg_price > 0.0 { em_ord.avg_price } else { mark_px };
                                    let em_pnl = fill_qty * (em_px - fill_px);
                                    let em_fee = fill_qty * em_px * LIVE_TAKER_FEE;
                                    state.record_closed_trade(ts_ms, &em_pos, em_px, em_fee, em_pnl, "EMERG");
                                }
                                Err(e2) => {
                                    // CRITICAL: Do NOT record closed trade when emergency close failed!
                                    // Keep tracked in `state.positions` with `sl_order_id: None` so reconcile
                                    // immediately retries Algo SL arming and exposes the live risk.
                                    state.log_event(
                                        ts_ms,
                                        "ERROR",
                                        &sym,
                                        &sig.sleeve,
                                        format!(
                                            "[{}] {} 紧急市价平仓也失败({e2})！已保留实盘持仓记录，等待下一轮对账立即补挂硬止损",
                                            sig.sleeve, sym
                                        ),
                                    );
                                    *d_gross += fill_notional;
                                    *d_open += 1;
                                    state.funnel.d_entered += 1;
                                    state.positions.insert(sym.clone(), em_pos);
                                }
                            }
                            return;
                        }
                    };

                    // Pure partial TP1 (V3.3 30%@1.4R) + optional pure partial TP2 (V3.6.2 30%@3.0R):
                    // placed ONLY AFTER hard Algo SL succeeds; NEVER cancels or modifies the existing `closePosition=true` Algo SL.
                    let (
                        d_tp_id,
                        d_tp2_id,
                        d_tp_px,
                        d_tp2_px,
                        d_tp_pct,
                        d_tp1_frac,
                        d_tp1_qty,
                        d_tp2_qty,
                        d_tp_log,
                    ) = if state.config.d_has_partial_tp() {
                        let r_px = (fill_px - sl_px).max(1e-12);
                        let (tp1_px, tp1_str) = round_price(
                            fill_px + state.config.d_tp1_rr * r_px,
                            flt,
                            RoundMode::Nearest,
                        );
                        let (q1, q1_str) = round_qty_floor(fill_qty * state.config.d_tp1_frac, flt);
                        let (q_after_1, _) = round_qty_floor((fill_qty - q1).max(0.0), flt);
                        let min_q = flt.min_qty.max(flt.step_size);
                        let notional_ok = flt.min_notional <= 0.0
                            || (q1 * tp1_px >= flt.min_notional && q_after_1 * fill_px >= flt.min_notional);
                        if tp1_px > fill_px * 1.0005 && q1 >= min_q && q_after_1 >= min_q && notional_ok {
                            let tp1_oid = make_client_oid("tp1", &sig.sleeve, &sym, ts_ms + 3);
                            let id1 = match binance.place_tp_limit_reduce(&sym, 1, &q1_str, &tp1_str, &tp1_oid).await {
                                Ok(o) => Some(o.order_id),
                                Err(e) => {
                                    warn!("挂策略 D 实盘 TP1 {sym} 失败（原硬止损与 EMA18 照常生效，下轮对账重试）: {e}");
                                    None
                                }
                            };
                            let tp_pct = (tp1_px - fill_px) / fill_px.max(1e-12) * 100.0;
                            let mut note = format!(
                                " · TP1 {} ({} / {:.0}%@{:.1}R)",
                                tp1_str,
                                q1_str,
                                state.config.d_tp1_frac * 100.0,
                                state.config.d_tp1_rr
                            );

                            // V3.6.2 optional second pure partial TP2 (30%@3.0R), leaving tail for EMA18.
                            let (id2, tp2_px_out, tp2_qty_out) = if state.config.d_has_partial_tp2() {
                                let (tp2_px, tp2_str) = round_price(
                                    fill_px + state.config.d_tp2_rr * r_px,
                                    flt,
                                    RoundMode::Nearest,
                                );
                                let (q2, q2_str) = round_qty_floor(fill_qty * state.config.d_tp2_frac, flt);
                                let (q_tail, _) = round_qty_floor((fill_qty - q1 - q2).max(0.0), flt);
                                let tp2_notional_ok = flt.min_notional <= 0.0
                                    || (q2 * tp2_px >= flt.min_notional && q_tail * fill_px >= flt.min_notional);
                                if tp2_px > tp1_px + 1e-12
                                    && tp2_str != tp1_str
                                    && q2 >= min_q
                                    && q_tail >= min_q
                                    && tp2_notional_ok
                                {
                                    let tp2_oid = make_client_oid("tp2", &sig.sleeve, &sym, ts_ms + 4);
                                    let placed_id2 = match binance
                                        .place_tp_limit_reduce(&sym, 1, &q2_str, &tp2_str, &tp2_oid)
                                        .await
                                    {
                                        Ok(o) => Some(o.order_id),
                                        Err(e) => {
                                            warn!("挂策略 D 实盘 TP2 {sym} 失败（原硬止损与 EMA18 照常生效，下轮对账重试）: {e}");
                                            None
                                        }
                                    };
                                    note.push_str(&format!(
                                        " + TP2 {} ({} / {:.0}%@{:.1}R)",
                                        tp2_str,
                                        q2_str,
                                        state.config.d_tp2_frac * 100.0,
                                        state.config.d_tp2_rr
                                    ));
                                    (placed_id2, tp2_px, q2)
                                } else {
                                    state.log_event(
                                        ts_ms,
                                        "INFO",
                                        &sym,
                                        &sig.sleeve,
                                        format!(
                                            "[{}] {} 策略 D {:.0}% TP2 低于币安最小名义/步长，自动退化为 TP1 + EMA{} 追踪",
                                            sig.sleeve,
                                            sym,
                                            state.config.d_tp2_frac * 100.0,
                                            state.config.d_ema_exit_period
                                        ),
                                    );
                                    (None, 0.0, q_after_1)
                                }
                            } else {
                                (None, 0.0, q_after_1)
                            };
                            (id1, id2, tp1_px, tp2_px_out, tp_pct, state.config.d_tp1_frac, q1, tp2_qty_out, note)
                        } else {
                            state.log_event(
                                ts_ms,
                                "INFO",
                                &sym,
                                &sig.sleeve,
                                format!(
                                    "[{}] {} 策略 D {:.0}% TP1 低于币安最小名义/步长，自动退化为纯 EMA{} 追踪",
                                    sig.sleeve,
                                    sym,
                                    state.config.d_tp1_frac * 100.0,
                                    state.config.d_ema_exit_period
                                ),
                            );
                            (None, None, 0.0, 0.0, 0.0, 1.0, fill_qty, 0.0, String::new())
                        }
                    } else {
                        (None, None, 0.0, 0.0, 0.0, 1.0, fill_qty, 0.0, String::new())
                    };

                    *d_gross += fill_notional;
                    *d_open += 1;
                    state.funnel.d_entered += 1;
                    state.log_event(
                        ts_ms,
                        "FILL",
                        &sym,
                        &sig.sleeve,
                        format!(
                            "[{}] {} 实盘做多 市价开仓 @ {:.6} × {} · 名义 ${:.0} · Algo SL {} (-{:.1}%){} / EMA{} {:.6}",
                            sig.sleeve,
                            sym,
                            fill_px,
                            qty_str,
                            fill_notional,
                            sl_str,
                            act_sl_dist * 100.0,
                            d_tp_log,
                            state.config.d_ema_exit_period,
                            sig.ema_exit_px
                        ),
                    );
                    state.positions.insert(
                        sym.clone(),
                        OpenPosition {
                            sleeve: sig.sleeve,
                            symbol: sym,
                            asset_class: "crypto".into(),
                            side: 1,
                            entry_ts: ts_ms,
                            last_fund_ts: crate::limitoco::signals::snap_hour(ts_ms),
                            entry_px: fill_px,
                            mark_px: fill_px,
                            qty: fill_qty,
                            orig_qty: fill_qty,
                            notional: fill_notional,
                            risk_usd: act_risk_usd,
                            sl_px,
                            tp_px: d_tp_px,
                            tp2_px: d_tp2_px,
                            tp1_frac: d_tp1_frac,
                            tp1_qty: d_tp1_qty,
                            tp2_qty: d_tp2_qty,
                            sl_pct: act_sl_dist * 100.0,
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
                            reason: sig.reason,
                            sl_order_id: sl_id,
                            tp_order_id: d_tp_id,
                            tp2_order_id: d_tp2_id,
                            tp1_filled: false,
                            tp2_filled: false,
                            tp1_fill_px: 0.0,
                            tp1_filled_qty: 0.0,
                            partial_realized_pnl: 0.0,
                            partial_exit_fee: 0.0,
                            ema_exit_px: sig.ema_exit_px,
                            ema_exit_period: state.config.d_ema_exit_period,
                            ema_min_hold: state.config.d_ema_min_hold,
                            is_live: true,
                        },
                    );
                }
                Err(e) => {
                    state.log_event(
                        ts_ms,
                        "ERROR",
                        &sym,
                        &sig.sleeve,
                        format!("[{}] {} 实盘市价开仓失败: {e}", sig.sleeve, sym),
                    );
                }
            }
}

/// Branch 2: Sleeves A / B / C (Passive GTX Limit Entry).
#[allow(clippy::too_many_arguments)]
async fn submit_live_gtx_entry(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    sig: SignalOrder,
    flt: &SymbolFilter,
    mark_prices: &HashMap<String, f64>,
    equity: f64,
    target_lev: u32,
    batch_notional: &mut f64,
    ts_ms: i64,
) {
    let sym = sig.symbol.clone();
    let (lim_px, lim_str) = round_price(
        sig.limit_px,
        flt,
        if sig.side == 1 { RoundMode::Floor } else { RoundMode::Ceil },
    );
    let mark_px = mark_prices.get(&sym).copied().filter(|&v| v > 0.0).unwrap_or(sig.signal_close);
    let violates_gtx = (sig.side == 1 && lim_px >= mark_px * 0.9998)
        || (sig.side == -1 && lim_px <= mark_px * 1.0002);
    if violates_gtx {
        state.log_event(
            ts_ms,
            "GTX_REJECT",
            &sym,
            &sig.sleeve,
            format!("[{}] {} 实盘 GTX 预检跳过：挂单价 {} 不满足被动挂单（现价 {:.6}）", sig.sleeve, sym, lim_str, mark_px),
        );
        return;
    }

    let sl_dist = (lim_px - sig.sl_px).abs() / lim_px.max(1e-12);
    if sl_dist < state.config.min_sl_pct || sl_dist > state.config.max_sl_pct_for(&sig.sleeve) {
        return;
    }

    let size_base = if state.config.compounding { equity } else { state.capital };
    let risk_scale = state.config.risk_scale_for(&sig.sleeve, sl_dist);
    let risk_mult = sig.effective_risk_mult();
    if risk_mult <= 0.0 {
        return;
    }
    let risk_usd = size_base * state.config.risk_per_trade_for(&sig.sleeve) * risk_scale * risk_mult;
    let notional = (risk_usd / sl_dist).min(size_base * state.config.max_pos_lev);
    if state.gross_notional + *batch_notional + notional > equity * state.config.max_total_gross_lev {
        return;
    }

    let (qty, qty_str) = round_qty_floor(notional / lim_px, flt);
    if qty < flt.min_qty || qty * lim_px < flt.min_notional {
        state.log_event(
            ts_ms,
            "INFO",
            &sym,
            &sig.sleeve,
            format!("[{}] {} 跳过：名义 ${:.1} 低于币安最小下单额 ${:.1}", sig.sleeve, sym, qty * lim_px, flt.min_notional),
        );
        return;
    }

    // Check free_2x queue capacity & optional score-priority replacement AFTER signal validation
    // so we never cancel a valid resting order for a signal that fails GTX / min_notional checks.
    let victim = match plan_live_pending_slot(state, &sig.sleeve, sig.side, sig.score) {
        Ok(v) => v,
        Err(()) => return,
    };
        if let Some(victim_sym) = victim {
            if let Some(old) = state.pending.remove(&victim_sym) {
                if let Some(oid) = old.exchange_order_id {
                    if let Err(e) = binance.cancel_order(&victim_sym, oid).await {
                        warn!("高分替换撤单 {victim_sym} #{oid} 失败: {e}");
                        state.pending.insert(victim_sym, old);
                        return;
                    }
                }
                state.log_event(
                    ts_ms,
                    "INFO",
                    &victim_sym,
                    &old.sleeve,
                    format!(
                        "[{}] 高分替换：撤低分旧挂单 {} (score {:.3})，腾位给 {} (score {:.3})",
                        old.sleeve, victim_sym, old.score, sym, sig.score
                    ),
                );
            }
        }

        if let Err(e) = binance.ensure_cross_and_leverage(&sym, target_lev).await {
            state.log_event(ts_ms, "ERROR", &sym, &sig.sleeve, format!("[{}] {} 设置全仓/{}x 杠杆失败: {e}", sig.sleeve, sym, target_lev));
            return;
        }

        let coid = make_client_oid("e", &sig.sleeve, &sym, ts_ms);
        match binance.place_gtx_limit(&sym, sig.side, &qty_str, &lim_str, &coid).await {
            Ok(ord) => {
                *batch_notional += qty * lim_px;
                match sig.sleeve.as_str() {
                    "A" => state.funnel.a_placed += 1,
                    "C" => state.funnel.c_placed += 1,
                    _ => state.funnel.b_placed += 1,
                }
                let dist_pct = if sig.side == 1 {
                    (mark_px - lim_px) / mark_px.max(1e-12) * 100.0
                } else {
                    (lim_px - mark_px) / mark_px.max(1e-12) * 100.0
                };
                let side_cn = if sig.side == 1 { "买单" } else { "卖单" };
                let tp_desc = if sig.has_ladder() {
                    let tp2_pct = (sig.tp2_px - lim_px).abs() / lim_px.max(1e-12) * 100.0;
                    format!("TP1 +{:.1}% / TP2 +{:.1}%", sig.tp_pct * 100.0, tp2_pct)
                } else {
                    format!("TP +{:.1}%", sig.tp_pct * 100.0)
                };
                let combined_scale = risk_scale * risk_mult;
                let scale_desc = if (combined_scale - 1.0).abs() > 0.005 {
                    if (risk_mult - 1.0).abs() > 0.005 {
                        let tag = if sig.sleeve == "A" { "SNIPER4F" } else { "OI缩仓" };
                        format!(" · 权重 {:.2}R ({}{:.2}x)", combined_scale, tag, risk_mult)
                    } else {
                        format!(" · 权重 {:.2}R", risk_scale)
                    }
                } else {
                    String::new()
                };
                state.log_event(
                    ts_ms,
                    "SIGNAL",
                    &sym,
                    &sig.sleeve,
                    format!(
                        "[{}] {} 实盘挂{} GTX @ {} × {}（OID {} · SL -{:.1}% / {}{}）",
                        sig.sleeve, sym, side_cn, lim_str, qty_str, ord.order_id, sl_dist * 100.0, tp_desc, scale_desc
                    ),
                );
                state.pending.insert(
                    sym.clone(),
                    PendingOrder {
                        sleeve: sig.sleeve,
                        symbol: sym,
                        side: sig.side,
                        limit_px: lim_px,
                        mark_px,
                        dist_to_fill_pct: dist_pct,
                        sl_px: sig.sl_px,
                        tp_px: sig.tp_px,
                        tp2_px: sig.tp2_px,
                        tp1_frac: sig.tp1_frac,
                        sl_pct: sl_dist * 100.0,
                        tp_pct: sig.tp_pct * 100.0,
                        expire_hours: sig.expire_bars,
                        max_hold_bars: sig.max_hold_bars,
                        age_hours: 0,
                        score: (sig.score * 10_000.0).round() / 10_000.0,
                        funding_bp: (sig.funding_rate * 10_000.0 * 100.0).round() / 100.0,
                        created_ts: ts_ms,
                        reason: sig.reason,
                        exchange_order_id: Some(ord.order_id),
                        client_order_id: Some(coid),
                        order_qty: qty,
                        signal_close: sig.signal_close,
                        risk_mult,
                    },
                );
            }
            Err(e) => {
                let kind = if e.to_string().contains("-5022") { "GTX_REJECT" } else { "ERROR" };
                state.log_event(ts_ms, kind, &sym, &sig.sleeve, format!("[{}] {} 实盘 GTX 下单拒绝: {e}", sig.sleeve, sym));
            }
        }
}

/// Branch 3: Sleeve E (V3.7 New-Listing 0.5~14d Dual-Regime FC1 Short / FC2 Squeeze Long:
/// Market Entry + Algo Hard SL + 100% Reduce-Only Maker TP + 24h Time-Stop, with >=0.65R Anti-Ant Guard).
#[allow(clippy::too_many_arguments)]
async fn submit_live_sleeve_e_entry(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    sig: SignalOrder,
    flt: &SymbolFilter,
    mark_prices: &HashMap<String, f64>,
    equity: f64,
    e_target_lev: u32,
    e_open: &mut usize,
    e_gross: &mut f64,
    batch_notional: &mut f64,
    ts_ms: i64,
) {
    let sym = sig.symbol.clone();
    if *e_open >= state.config.sleeve_e_max_pos {
        return;
    }
    let mark_px = mark_prices
        .get(&sym)
        .copied()
        .filter(|&v| v > 0.0)
        .unwrap_or(sig.signal_close);
    let sl_dist = sig.sl_pct;
    let tp_dist = sig.tp_pct;
    if mark_px <= 0.0
        || sl_dist < state.config.e_min_sl_pct
        || sl_dist > state.config.e_max_sl_pct
    {
        return;
    }
    let e_rm = if sig.risk_mult.is_finite() { sig.risk_mult.clamp(0.0, 2.0) } else { 1.0 };
    if e_rm <= 0.0 {
        return;
    }
    let size_base = if state.config.compounding { equity } else { state.capital };
    let risk_usd_est = size_base * state.config.e_risk_per_trade * e_rm;
    let raw_notional = risk_usd_est / sl_dist;
    let notional = raw_notional.min(size_base * state.config.e_max_pos_lev);
    if notional < state.config.e_min_eff_r * raw_notional {
        state.funnel.e_ant_blocked += 1;
        state.log_event(
            ts_ms,
            "INFO",
            &sym,
            "E",
            format!(
                "[E] {} 跳过蚂蚁仓：杠杆截断后有效风险 {:.2}R < {:.2}R 门槛",
                sym,
                notional / raw_notional.max(1e-12),
                state.config.e_min_eff_r
            ),
        );
        return;
    }
    if *e_gross + notional > equity * state.config.e_max_gross_lev
        || state.gross_notional + *batch_notional + notional > equity * state.config.max_total_gross_lev
    {
        return;
    }

    let side_cn = if sig.side == 1 { "做多" } else { "做空" };
    if state.config.e_shadow_only {
        state.log_event(
            ts_ms,
            "SIGNAL",
            &sym,
            "E",
            format!(
                "[E-影子观察] {} {} 信号触发 @ {:.6} · 预算名义 ${:.0} · SL -{:.1}% / TP +{:.1}% ({})",
                sym,
                side_cn,
                mark_px,
                notional,
                sl_dist * 100.0,
                tp_dist * 100.0,
                sig.reason
            ),
        );
        return;
    }

    let (qty_req, qty_str) = round_qty_floor(notional / mark_px, flt);
    if qty_req < flt.min_qty || qty_req * mark_px < flt.min_notional {
        state.log_event(
            ts_ms,
            "INFO",
            &sym,
            "E",
            format!(
                "[E] {} 跳过：名义 ${:.1} 低于币安最小下单额 ${:.1}",
                sym,
                qty_req * mark_px,
                flt.min_notional
            ),
        );
        return;
    }
    if let Err(e) = binance.ensure_cross_and_leverage(&sym, e_target_lev).await {
        state.log_event(
            ts_ms,
            "ERROR",
            &sym,
            "E",
            format!("[E] {} 设置全仓/{}x 杠杆失败: {e}", sym, e_target_lev),
        );
        return;
    }

    let coid = make_client_oid("e", "E", &sym, ts_ms);
    match binance.place_market_entry(&sym, sig.side, &qty_str, &coid).await {
        Ok(mut ord) => {
            if (ord.avg_price <= 0.0 || ord.executed_qty <= 0.0) && ord.order_id > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                if let Ok(q) = binance.query_order(&sym, ord.order_id).await {
                    if q.avg_price > 0.0 {
                        ord.avg_price = q.avg_price;
                    }
                    if q.executed_qty > 0.0 {
                        ord.executed_qty = q.executed_qty;
                    }
                }
            }
            if ord.avg_price <= 0.0 {
                state.log_event(
                    ts_ms,
                    "WARN",
                    &sym,
                    "E",
                    format!("[E] {} 市价开仓未取得成交均价，SL/TP 暂按标记价 {:.6} 锚定", sym, mark_px),
                );
            }
            let fill_px = if ord.avg_price > 0.0 { ord.avg_price } else { mark_px };
            let fill_qty = if ord.executed_qty > 0.0 { ord.executed_qty } else { qty_req };
            let fill_notional = fill_qty * fill_px;
            let sl_px_raw = fill_px * (1.0 - (sig.side as f64) * sl_dist);
            let tp_px_raw = fill_px * (1.0 + (sig.side as f64) * tp_dist);
            let (sl_px, sl_str) = round_price(sl_px_raw, flt, RoundMode::Nearest);
            let (tp_px, tp_str) = round_price(tp_px_raw, flt, RoundMode::Nearest);
            let act_sl_dist = ((fill_px - sl_px).abs() / fill_px.max(1e-12)).max(1e-6);
            let act_tp_dist = ((tp_px - fill_px).abs() / fill_px.max(1e-12)).max(0.0);
            let act_risk_usd = fill_notional * act_sl_dist;
            let efee = fill_notional * LIVE_TAKER_FEE;
            state.total_fees += efee;

            let sl_oid = make_client_oid("sl", "E", &sym, ts_ms + 1);
            let sl_id = match binance.place_stop_market_close(&sym, sig.side, &sl_str, &sl_oid).await {
                Ok(o) => Some(o.order_id),
                Err(e) => {
                    // Anti-naked fail-safe: immediately close if hard SL arming fails
                    state.log_event(
                        ts_ms,
                        "ERROR",
                        &sym,
                        "E",
                        format!("[E] {} 实盘市价开仓后挂硬止损失败({e})，触发紧急市价平仓保护", sym),
                    );
                    let (_, c_qty_str) = round_qty_floor(fill_qty, flt);
                    let em_oid = make_client_oid("em", "E", &sym, ts_ms + 2);
                    let em_pos = OpenPosition {
                        sleeve: "E".into(),
                        symbol: sym.clone(),
                        asset_class: "crypto".into(),
                        side: sig.side,
                        entry_ts: ts_ms,
                        last_fund_ts: crate::limitoco::signals::snap_hour(ts_ms),
                        entry_px: fill_px,
                        mark_px,
                        qty: fill_qty,
                        orig_qty: fill_qty,
                        notional: fill_notional,
                        risk_usd: act_risk_usd,
                        sl_px,
                        tp_px,
                        tp2_px: 0.0,
                        tp1_frac: 1.0,
                        tp1_qty: fill_qty,
                        tp2_qty: 0.0,
                        sl_pct: act_sl_dist * 100.0,
                        tp_pct: act_tp_dist * 100.0,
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
                        is_live: true,
                    };
                    match binance.place_market_close(&sym, sig.side, &c_qty_str, &em_oid).await {
                        Ok(em_ord) => {
                            let em_px = if em_ord.avg_price > 0.0 { em_ord.avg_price } else { mark_px };
                            let em_pnl = fill_qty * (sig.side as f64) * (em_px - fill_px);
                            let em_fee = fill_qty * em_px * LIVE_TAKER_FEE;
                            state.record_closed_trade(ts_ms, &em_pos, em_px, em_fee, em_pnl, "EMERG");
                        }
                        Err(e2) => {
                            state.log_event(
                                ts_ms,
                                "ERROR",
                                &sym,
                                "E",
                                format!(
                                    "[E] {} 紧急市价平仓也失败({e2})！已保留实盘持仓记录，等待下一轮对账立即补挂硬止损",
                                    sym
                                ),
                            );
                            *e_gross += fill_notional;
                            *batch_notional += fill_notional;
                            *e_open += 1;
                            state.funnel.e_entered += 1;
                            state.positions.insert(sym.clone(), em_pos);
                        }
                    }
                    return;
                }
            };

            let (_, fill_qty_str) = round_qty_floor(fill_qty, flt);
            let tp_oid = make_client_oid("tp", "E", &sym, ts_ms + 3);
            let tp_id = match binance
                .place_tp_limit_reduce(&sym, sig.side, &fill_qty_str, &tp_str, &tp_oid)
                .await
            {
                Ok(o) => Some(o.order_id),
                Err(e) => {
                    warn!("挂策略 E 实盘止盈单 {sym} 失败（原硬止损照常生效，下轮对账自动补挂）: {e}");
                    None
                }
            };

            *e_gross += fill_notional;
            *batch_notional += fill_notional;
            *e_open += 1;
            state.funnel.e_entered += 1;
            state.log_event(
                ts_ms,
                "FILL",
                &sym,
                "E",
                format!(
                    "[E] {} 实盘{} 市价开仓 @ {:.6} × {} · 名义 ${:.0} · Algo SL {} (-{:.1}%) / TP {} (+{:.1}%) · 最长{}h",
                    sym,
                    side_cn,
                    fill_px,
                    fill_qty_str,
                    fill_notional,
                    sl_str,
                    act_sl_dist * 100.0,
                    tp_str,
                    act_tp_dist * 100.0,
                    sig.max_hold_bars
                ),
            );
            state.positions.insert(
                sym.clone(),
                OpenPosition {
                    sleeve: "E".into(),
                    symbol: sym,
                    asset_class: "crypto".into(),
                    side: sig.side,
                    entry_ts: ts_ms,
                    last_fund_ts: crate::limitoco::signals::snap_hour(ts_ms),
                    entry_px: fill_px,
                    mark_px: fill_px,
                    qty: fill_qty,
                    orig_qty: fill_qty,
                    notional: fill_notional,
                    risk_usd: act_risk_usd,
                    sl_px,
                    tp_px,
                    tp2_px: 0.0,
                    tp1_frac: 1.0,
                    tp1_qty: fill_qty,
                    tp2_qty: 0.0,
                    sl_pct: act_sl_dist * 100.0,
                    tp_pct: act_tp_dist * 100.0,
                    max_hold_bars: sig.max_hold_bars,
                    max_hold_hours: sig.max_hold_bars,
                    hold_bars: 0,
                    hold_hours: 0,
                    fee_usd: efee,
                    funding_usd: 0.0,
                    unreal_pnl: 0.0,
                    unreal_r: 0.0,
                    progress_pct: 0.0,
                    reason: sig.reason,
                    sl_order_id: sl_id,
                    tp_order_id: tp_id,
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
                    is_live: true,
                },
            );
        }
        Err(e) => {
            state.log_event(
                ts_ms,
                "ERROR",
                &sym,
                "E",
                format!("[E] {} 实盘市价开仓失败: {e}", sym),
            );
        }
    }
}

