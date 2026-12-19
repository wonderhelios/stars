//! Live Binance account/order reconciliation, bracket self-healing, and free×2 pending queue management.

use super::fills::{
    aggregate_closing_fills, classify_d_live_exit_reason, classify_live_exit_reason,
    is_algo_sl_triggered, mark_live_d_tp2_filled, mark_live_tp1_filled,
    repair_zero_duration_manual_trades, select_closing_fills_for_qty,
    should_skip_stale_position_reconcile, split_ladder_qtys, sync_position_funding,
    LIVE_TAKER_FEE,
};
use crate::limitoco::binance::{
    make_client_oid, round_price, round_qty_floor, BinanceAccountSummary, BinanceClient,
    BinanceOrder, RoundMode, SymbolFilter,
};
use crate::limitoco::{LimitOcoState, OpenPosition, PendingOrder, HOUR_MS};
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tracing::warn;

/// Detect a live partial TP1 fill or self-heal a cancelled/rejected TP1 order without duplicating
/// on transient API errors. Shared by Strategy D (`has_d_partial_tp`) and Strategy A (`has_ladder`).
async fn reconcile_partial_tp1(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    sym: &str,
    pos: &mut OpenPosition,
    open_by_id: &HashMap<i64, &BinanceOrder>,
    flt: &SymbolFilter,
    ts_ms: i64,
) {
    if pos.tp1_filled {
        return;
    }
    let has_tp1 = pos.tp_order_id.map(|id| open_by_id.contains_key(&id)).unwrap_or(false);
    if has_tp1 {
        return;
    }
    let mut should_rehang_tp1 = false;
    if let Some(tp1_id) = pos.tp_order_id {
        match binance.query_order(sym, tp1_id).await {
            Ok(o) if o.status == "FILLED" || (o.status != "NEW" && o.status != "PARTIALLY_FILLED" && o.executed_qty > 0.0) => {
                mark_live_tp1_filled(state, pos, o.avg_price, o.executed_qty, ts_ms);
                let expected_rem = (pos.effective_orig_qty() - pos.tp1_filled_qty).max(0.0);
                if pos.qty > expected_rem + flt.step_size * 0.5 {
                    pos.qty = expected_rem;
                }
            }
            Ok(o) if o.status == "CANCELED" || o.status == "EXPIRED" || o.status == "REJECTED" => {
                pos.tp_order_id = None;
                should_rehang_tp1 = true;
            }
            _ => {}
        }
    } else {
        should_rehang_tp1 = true;
    }

    if should_rehang_tp1 && !pos.tp1_filled {
        let target_after_tp1 = if pos.has_d_partial_tp2() {
            (pos.effective_orig_qty() - pos.tp1_qty - if pos.tp2_filled { pos.tp2_qty } else { 0.0 }).max(0.0)
        } else {
            pos.tp2_qty
        };
        let rem_for_tp1 = (pos.qty - target_after_tp1).min(pos.tp1_qty);
        let (q1, q1_str) = round_qty_floor(rem_for_tp1.max(0.0), flt);
        let (tp1_r, tp1_str) = round_price(pos.tp_px, flt, RoundMode::Nearest);
        let min_q = flt.min_qty.max(flt.step_size);
        if q1 >= min_q && (flt.min_notional <= 0.0 || q1 * tp1_r >= flt.min_notional) {
            let tp1_oid = make_client_oid("tp1", &pos.sleeve, sym, ts_ms + 1);
            if let Ok(o) = binance.place_tp_limit_reduce(sym, pos.side, &q1_str, &tp1_str, &tp1_oid).await {
                pos.tp_order_id = Some(o.order_id);
            }
        } else if pos.orig_qty > 0.0 && pos.qty <= target_after_tp1 + flt.step_size * 0.5 {
            pos.tp1_filled = true;
            pos.tp_order_id = None;
        }
    }
}

/// Detect a live Sleeve D pure partial TP2 fill or self-heal a cancelled/rejected TP2 order
/// without duplicating on transient API errors (V3.6.2).
async fn reconcile_d_partial_tp2(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    sym: &str,
    pos: &mut OpenPosition,
    open_by_id: &HashMap<i64, &BinanceOrder>,
    flt: &SymbolFilter,
    ts_ms: i64,
) {
    if pos.tp2_filled || !pos.has_d_partial_tp2() {
        return;
    }
    let has_tp2 = pos.tp2_order_id.map(|id| open_by_id.contains_key(&id)).unwrap_or(false);
    if has_tp2 {
        return;
    }
    let mut should_rehang_tp2 = false;
    if let Some(tp2_id) = pos.tp2_order_id {
        match binance.query_order(sym, tp2_id).await {
            Ok(o) if o.status == "FILLED" || (o.status != "NEW" && o.status != "PARTIALLY_FILLED" && o.executed_qty > 0.0) => {
                mark_live_d_tp2_filled(state, pos, o.avg_price, o.executed_qty, ts_ms);
                let expected_rem = (pos.effective_orig_qty() - pos.tp1_filled_qty).max(0.0);
                if pos.qty > expected_rem + flt.step_size * 0.5 {
                    pos.qty = expected_rem;
                }
            }
            Ok(o) if o.status == "CANCELED" || o.status == "EXPIRED" || o.status == "REJECTED" => {
                pos.tp2_order_id = None;
                should_rehang_tp2 = true;
            }
            _ => {}
        }
    } else {
        should_rehang_tp2 = true;
    }

    if should_rehang_tp2 && !pos.tp2_filled {
        let target_after_tp2 =
            (pos.effective_orig_qty() - pos.tp2_qty - if pos.tp1_filled { pos.tp1_qty } else { 0.0 }).max(0.0);
        let rem_for_tp2 = (pos.qty - target_after_tp2).min(pos.tp2_qty);
        let (q2, q2_str) = round_qty_floor(rem_for_tp2.max(0.0), flt);
        let (tp2_r, tp2_str) = round_price(pos.tp2_px, flt, RoundMode::Nearest);
        let min_q = flt.min_qty.max(flt.step_size);
        if q2 >= min_q && (flt.min_notional <= 0.0 || q2 * tp2_r >= flt.min_notional) {
            let tp2_oid = make_client_oid("tp2", &pos.sleeve, sym, ts_ms + 2);
            if let Ok(o) = binance.place_tp_limit_reduce(sym, pos.side, &q2_str, &tp2_str, &tp2_oid).await {
                pos.tp2_order_id = Some(o.order_id);
            }
        } else if pos.orig_qty > 0.0 && pos.qty <= target_after_tp2 + flt.step_size * 0.5 {
            pos.tp2_filled = true;
            pos.tp2_order_id = None;
        }
    }
}

/// Reconcile real Binance account equity, open orders, fills, OCO brackets, exits, and pending runaways.
pub(super) async fn reconcile_live(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    asset_class_by_sym: &HashMap<String, String>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    ts_ms: i64,
    record_history: bool,
) -> Result<BinanceAccountSummary> {
    state.roll_daily_breaker(ts_ms);
    let _ = binance.sync_time().await?;

    // Check Hedge vs One-Way mode on hourly reconciliation (30 weight); avoid burning 30w on every 10s tick.
    if record_history && binance.is_dual_side_position().await? {
        state.config.running = false;
        state.running = false;
        bail!("币安账户处于双向持仓模式 (Hedge)，已自动暂停实盘，请切换为单向持仓 (One-Way)");
    }

    let acct = binance.fetch_account().await?;

    // Weight-optimized open-order queries:
    // - `/fapi/v1/openOrders` & `/fapi/v1/openAlgoOrders` without `symbol` cost 40 weight EACH (80w/tick!).
    // - Querying per tracked symbol costs 1 weight each (~3-5w total) on intrabar ticks.
    let mut tracked_order_syms: std::collections::BTreeSet<String> = state.pending.keys().cloned().collect();
    for s in state.positions.keys() {
        tracked_order_syms.insert(s.clone());
    }
    let open_orders: Vec<BinanceOrder> = if !record_history && tracked_order_syms.len() <= 12 {
        let mut v = Vec::new();
        for sym in &tracked_order_syms {
            v.append(&mut binance.fetch_open_orders(Some(sym)).await?);
        }
        v
    } else {
        binance.fetch_open_orders(None).await?
    };
    let open_algo_orders: Vec<BinanceOrder> = if !record_history && state.positions.len() <= 12 {
        let mut v = Vec::new();
        for sym in state.positions.keys() {
            if let Ok(mut list) = binance.fetch_open_algo_orders(Some(sym)).await {
                v.append(&mut list);
            }
        }
        v
    } else {
        binance.fetch_open_algo_orders(None).await.unwrap_or_default()
    };
    let open_by_id: HashMap<i64, &BinanceOrder> = open_orders.iter().map(|o| (o.order_id, o)).collect();
    let open_algo_by_id: HashMap<i64, &BinanceOrder> = open_algo_orders.iter().map(|o| (o.order_id, o)).collect();

    // Sync real Binance equity & initialize baseline capital on clean live ledger
    let live_eq = acct.total_margin_balance;
    if state.trades.is_empty() && state.positions.is_empty() && state.history.len() <= 1 && live_eq > 0.0 {
        state.capital = live_eq;
        state.peak_equity = live_eq;
        state.history = vec![(ts_ms, (live_eq * 100.0).round() / 100.0, 0.0)];
    }
    state.cash = acct.total_wallet_balance;
    state.available_balance = acct.available_balance;
    state.last_live_sync_ms = ts_ms;

    // 1. Check tracked pending GTX entry orders against Binance
    let mut newly_filled: HashSet<String> = HashSet::new();
    let pend_syms: Vec<String> = state.pending.keys().cloned().collect();
    for sym in pend_syms {
        let Some(mut pend) = state.pending.remove(&sym) else {
            continue;
        };
        let Some(oid) = pend.exchange_order_id else {
            continue;
        };

        let still_open = open_by_id.get(&oid).copied();
        let ord = match still_open {
            Some(o) => o.clone(),
            None => match binance.query_order(&sym, oid).await {
                Ok(o) => o,
                Err(e) => {
                    warn!("查询挂单 {sym} #{oid} 失败: {e}");
                    state.pending.insert(sym, pend);
                    continue;
                }
            },
        };

        let mark_px = mark_prices.get(&sym).copied().filter(|&v| v > 0.0).unwrap_or(pend.mark_px);
        pend.mark_px = mark_px;
        pend.age_hours = ((ts_ms - pend.created_ts) / HOUR_MS).max(0) as usize;

        if ord.status == "FILLED" || (ord.status != "NEW" && ord.status != "PARTIALLY_FILLED" && ord.executed_qty > 0.0) {
            // Promoted to live position -> immediately arm protective SL + TP OCO brackets!
            let fill_px = if ord.avg_price > 0.0 { ord.avg_price } else { pend.limit_px };
            let qty = ord.executed_qty;
            let notional = qty * fill_px;
            let sl_dist = (fill_px - pend.sl_px).abs() / fill_px.max(1e-12);
            let risk_usd = notional * sl_dist;
            let efee = notional * state.config.maker_fee;
            state.total_fees += efee;
            state.funnel.filled += 1;

            let flt = filters.get(&sym).cloned().unwrap_or_default();
            let (_, sl_str) = round_price(pend.sl_px, &flt, RoundMode::Nearest);
            let (_, tp_str) = round_price(pend.tp_px, &flt, RoundMode::Nearest);
            let (_, qty_str) = round_qty_floor(qty, &flt);

            let sl_oid = make_client_oid("sl", &pend.sleeve, &sym, ts_ms);
            let sl_id = match binance.place_stop_market_close(&sym, pend.side, &sl_str, &sl_oid).await {
                Ok(o) => Some(o.order_id),
                Err(e) => {
                    // Fail-safe: NEVER hold a naked position without a stop loss!
                    state.log_event(
                        ts_ms,
                        "ERROR",
                        &sym,
                        &pend.sleeve,
                        format!("[{}] {} 实盘成交后挂止损失败({e})，触发紧急市价平仓保护", pend.sleeve, sym),
                    );
                    let em_oid = make_client_oid("em", &pend.sleeve, &sym, ts_ms);
                    let ac = asset_class_by_sym.get(&sym).cloned().unwrap_or_else(|| "crypto".into());
                    let em_pos = OpenPosition {
                        sleeve: pend.sleeve.clone(),
                        symbol: sym.clone(),
                        asset_class: ac,
                        side: pend.side,
                        entry_ts: ts_ms,
                        last_fund_ts: ts_ms,
                        entry_px: fill_px,
                        mark_px,
                        qty,
                        orig_qty: qty,
                        notional,
                        risk_usd,
                        sl_px: pend.sl_px,
                        tp_px: pend.tp_px,
                        tp2_px: pend.tp2_px,
                        tp1_frac: pend.tp1_frac,
                        tp1_qty: qty,
                        tp2_qty: 0.0,
                        sl_pct: sl_dist * 100.0,
                        tp_pct: (pend.tp_px - fill_px).abs() / fill_px.max(1e-12) * 100.0,
                        max_hold_bars: pend.max_hold_bars,
                        max_hold_hours: pend.max_hold_bars,
                        hold_bars: 0,
                        hold_hours: 0,
                        fee_usd: efee,
                        funding_usd: 0.0,
                        unreal_pnl: 0.0,
                        unreal_r: 0.0,
                        progress_pct: 0.0,
                        reason: pend.reason,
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
                    match binance.place_market_close(&sym, pend.side, &qty_str, &em_oid).await {
                        Ok(em_ord) => {
                            let em_px = if em_ord.avg_price > 0.0 { em_ord.avg_price } else { mark_px };
                            let em_pnl = qty * if pend.side == 1 { em_px - fill_px } else { fill_px - em_px };
                            let em_fee = qty * em_px * LIVE_TAKER_FEE;
                            state.record_closed_trade(ts_ms, &em_pos, em_px, em_fee, em_pnl, "EMERG");
                        }
                        Err(e2) => {
                            // CRITICAL: NEVER record closed trade if emergency close failed; retain position so
                            // next reconcile immediately re-arms hard SL and surfaces live exposure.
                            state.log_event(
                                ts_ms,
                                "ERROR",
                                &sym,
                                &pend.sleeve,
                                format!(
                                    "[{}] {} 紧急市价平仓也失败({e2})！已保留实盘持仓记录，等待下一轮对账补挂硬止损",
                                    pend.sleeve, sym
                                ),
                            );
                            newly_filled.insert(sym.clone());
                            state.positions.insert(sym.clone(), em_pos);
                        }
                    }
                    continue;
                }
            };

            let (tp_id, tp2_id, eff_tp2_px, eff_tp1_frac, tp1_qty, tp2_qty, tp_log) = if pend.has_ladder() {
                if let Some((q1, q1_str, q2, q2_str)) =
                    split_ladder_qtys(qty, pend.tp1_frac, pend.tp_px, pend.tp2_px, &flt)
                {
                    let (_, tp2_str) = round_price(pend.tp2_px, &flt, RoundMode::Nearest);
                    let tp1_oid = make_client_oid("tp1", &pend.sleeve, &sym, ts_ms + 1);
                    let id1 = match binance.place_tp_limit_reduce(&sym, pend.side, &q1_str, &tp_str, &tp1_oid).await {
                        Ok(o) => Some(o.order_id),
                        Err(e) => {
                            warn!("挂实盘阶梯 TP1 {sym} 失败（将在下轮重试）: {e}");
                            None
                        }
                    };
                    let tp2_oid = make_client_oid("tp2", &pend.sleeve, &sym, ts_ms + 2);
                    let id2 = match binance.place_tp_limit_reduce(&sym, pend.side, &q2_str, &tp2_str, &tp2_oid).await {
                        Ok(o) => Some(o.order_id),
                        Err(e) => {
                            warn!("挂实盘阶梯 TP2 {sym} 失败（将在下轮重试）: {e}");
                            None
                        }
                    };
                    let log = format!("TP1 {tp_str}({q1_str}) + TP2 {tp2_str}({q2_str})");
                    (id1, id2, pend.tp2_px, pend.tp1_frac, q1, q2, log)
                } else {
                    state.log_event(
                        ts_ms,
                        "INFO",
                        &sym,
                        &pend.sleeve,
                        format!("[{}] {} 拆分两段止盈低于币安最小名义/步长，自动退化为全仓 TP1 {}", pend.sleeve, sym, tp_str),
                    );
                    let tp_oid = make_client_oid("tp", &pend.sleeve, &sym, ts_ms + 1);
                    let id1 = match binance.place_tp_limit_reduce(&sym, pend.side, &qty_str, &tp_str, &tp_oid).await {
                        Ok(o) => Some(o.order_id),
                        Err(e) => {
                            warn!("挂实盘止盈单 {sym} 失败（将在下轮重试）: {e}");
                            None
                        }
                    };
                    (id1, None, 0.0, 1.0, qty, 0.0, format!("TP {tp_str}"))
                }
            } else {
                let tp_oid = make_client_oid("tp", &pend.sleeve, &sym, ts_ms + 1);
                let id1 = match binance.place_tp_limit_reduce(&sym, pend.side, &qty_str, &tp_str, &tp_oid).await {
                    Ok(o) => Some(o.order_id),
                    Err(e) => {
                        warn!("挂实盘止盈单 {sym} 失败（将在下轮重试）: {e}");
                        None
                    }
                };
                (id1, None, 0.0, 1.0, qty, 0.0, format!("TP {tp_str}"))
            };

            let ac = asset_class_by_sym.get(&sym).cloned().unwrap_or_else(|| "crypto".into());
            let side_cn = if pend.side == 1 { "做多" } else { "做空" };
            state.log_event(
                ts_ms,
                "FILL",
                &sym,
                &pend.sleeve,
                format!(
                    "[{}] {} 实盘{} Maker成交 @ {:.6} · 数量 {} · 名义 ${:.0} · SL {} / {}",
                    pend.sleeve, sym, side_cn, fill_px, qty_str, notional, sl_str, tp_log
                ),
            );
            newly_filled.insert(sym.clone());
            state.positions.insert(
                sym.clone(),
                OpenPosition {
                    sleeve: pend.sleeve,
                    symbol: sym,
                    asset_class: ac,
                    side: pend.side,
                    entry_ts: ts_ms,
                    last_fund_ts: ts_ms,
                    entry_px: fill_px,
                    mark_px,
                    qty,
                    orig_qty: qty,
                    notional,
                    risk_usd,
                    sl_px: pend.sl_px,
                    tp_px: pend.tp_px,
                    tp2_px: eff_tp2_px,
                    tp1_frac: eff_tp1_frac,
                    tp1_qty,
                    tp2_qty,
                    sl_pct: sl_dist * 100.0,
                    tp_pct: (pend.tp_px - fill_px).abs() / fill_px.max(1e-12) * 100.0,
                    max_hold_bars: pend.max_hold_bars,
                    max_hold_hours: pend.max_hold_bars,
                    hold_bars: 0,
                    hold_hours: 0,
                    fee_usd: efee,
                    funding_usd: 0.0,
                    unreal_pnl: 0.0,
                    unreal_r: 0.0,
                    progress_pct: 0.0,
                    reason: pend.reason,
                    sl_order_id: sl_id,
                    tp_order_id: tp_id,
                    tp2_order_id: tp2_id,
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
            continue;
        }

        if ord.status == "CANCELED" || ord.status == "EXPIRED" || ord.status == "REJECTED" {
            let kind = if ord.status == "EXPIRED" { "GTX_REJECT" } else { "EXPIRED" };
            state.funnel.expired += 1;
            state.log_event(ts_ms, kind, &sym, &pend.sleeve, format!("[{}] {} 实盘挂单状态 {}，已移出队列", pend.sleeve, sym, ord.status));
            continue;
        }

        // Still resting (`NEW` / `PARTIALLY_FILLED`): check runaway / expiry / daily breaker
        let (runaway_px, runaway_frac) = state.pending_runaway_px(&pend);
        let ran_away = (pend.side == 1 && mark_px >= runaway_px) || (pend.side == -1 && mark_px <= runaway_px);
        let expired = pend.age_hours >= pend.expire_hours;

        if ran_away || expired || state.daily_breaker_active {
            let _ = binance.cancel_order(&sym, oid).await;
            if ran_away {
                state.funnel.runaway += 1;
                state.log_event(
                    ts_ms,
                    "RUNAWAY",
                    &sym,
                    &pend.sleeve,
                    format!(
                        "[{}] {} 实盘挂单撤单：市价 {:.6} 已达止盈距离 {:.0}%（阈值 {:.6}）",
                        pend.sleeve, sym, mark_px, runaway_frac * 100.0, runaway_px
                    ),
                );
            } else if expired {
                state.funnel.expired += 1;
                state.log_event(ts_ms, "EXPIRED", &sym, &pend.sleeve, format!("[{}] {} 实盘挂单超时 ({}h) 已撤单", pend.sleeve, sym, pend.expire_hours));
            } else {
                state.log_event(ts_ms, "BREAKER", &sym, &pend.sleeve, format!("[{}] {} 日内熔断生效，已撤单", pend.sleeve, sym));
            }
            continue;
        }

        state.pending.insert(sym, pend);
    }

    // 2. Reconcile tracked live positions against Binance positionRisk
    let pos_syms: Vec<String> = state.positions.keys().cloned().collect();
    for sym in pos_syms {
        let Some(mut pos) = state.positions.remove(&sym) else {
            continue;
        };
        if should_skip_stale_position_reconcile(&sym, pos.entry_ts, ts_ms, &newly_filled) {
            state.positions.insert(sym, pos);
            continue;
        }
        let flt = filters.get(&sym).cloned().unwrap_or_default();
        let live_pos = acct.positions.get(&sym);
        let live_amt = live_pos.map(|p| p.position_amt).unwrap_or(0.0);

        if live_amt.abs() < flt.step_size * 0.5 {
            // Inspect TP1 / TP2 / SL status first WITHOUT cancelling any bracket prematurely.
            let mut exit_px = mark_prices.get(&sym).copied().unwrap_or(pos.mark_px);
            let mut tp1_filled_now = false;
            let mut tp1_fill_px_now = pos.tp_px;
            let mut tp1_fill_qty_now = pos.tp1_qty;
            let mut tp2_filled_now = false;
            let mut tp2_fill_px_now = pos.tp2_px;
            let mut tp2_fill_qty_now = pos.tp2_qty;
            let mut sl_triggered_now = false;
            let mut tp1_still_open = false;
            let mut tp2_still_open = false;
            let mut sl_still_open = false;

            if !pos.is_ema_trailing() || pos.has_d_partial_tp() {
                if let Some(tp_id) = pos.tp_order_id {
                    if let Ok(o) = binance.query_order(&sym, tp_id).await {
                        if o.status == "FILLED" || (o.status != "NEW" && o.status != "PARTIALLY_FILLED" && o.executed_qty > 0.0) {
                            tp1_filled_now = true;
                            if o.avg_price > 0.0 {
                                tp1_fill_px_now = o.avg_price;
                                if !pos.has_partial_tp() {
                                    exit_px = o.avg_price;
                                }
                            }
                            if o.executed_qty > 0.0 {
                                tp1_fill_qty_now = o.executed_qty;
                            }
                        } else if o.status == "NEW" || o.status == "PARTIALLY_FILLED" {
                            tp1_still_open = true;
                        }
                    }
                }
                if let Some(tp2_id) = pos.tp2_order_id {
                    if let Ok(o) = binance.query_order(&sym, tp2_id).await {
                        if o.status == "FILLED" || (o.status != "NEW" && o.status != "PARTIALLY_FILLED" && o.executed_qty > 0.0) {
                            tp2_filled_now = true;
                            if o.avg_price > 0.0 {
                                tp2_fill_px_now = o.avg_price;
                                if pos.has_ladder() {
                                    exit_px = o.avg_price;
                                }
                            }
                            if o.executed_qty > 0.0 {
                                tp2_fill_qty_now = o.executed_qty;
                            }
                        } else if o.status == "NEW" || o.status == "PARTIALLY_FILLED" {
                            tp2_still_open = true;
                        }
                    }
                }
            }
            if let Some(sl_id) = pos.sl_order_id {
                if let Ok(mut o) = binance.query_algo_order(sl_id).await {
                    if is_algo_sl_triggered(&o.status) {
                        sl_triggered_now = true;
                        if o.avg_price > 0.0 {
                            exit_px = o.avg_price;
                        }
                    } else if o.status == "NEW" || o.status == "WORKING" {
                        let tp_fully_hit = if pos.has_ladder() {
                            tp2_filled_now
                        } else if pos.is_ema_trailing() {
                            false
                        } else {
                            tp1_filled_now
                        };
                        if !tp_fully_hit {
                            // Wait 500ms and re-check once to avoid the ~330ms Binance Algo status
                            // propagation race that otherwise mislabels an SL fill as MANUAL.
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            if let Ok(o2) = binance.query_algo_order(sl_id).await {
                                o = o2;
                            }
                        }
                        if is_algo_sl_triggered(&o.status) {
                            sl_triggered_now = true;
                            if o.avg_price > 0.0 {
                                exit_px = o.avg_price;
                            }
                        } else if o.status == "NEW" || o.status == "WORKING" {
                            sl_still_open = true;
                        }
                    }
                }
            }

            let exit_reason = if pos.has_d_partial_tp() {
                classify_d_live_exit_reason(
                    pos.tp1_filled,
                    tp1_filled_now,
                    pos.tp2_filled,
                    tp2_filled_now,
                    sl_triggered_now,
                )
            } else {
                classify_live_exit_reason(
                    pos.has_ladder(),
                    pos.tp1_filled,
                    tp1_filled_now,
                    tp2_filled_now,
                    sl_triggered_now,
                )
            };

            // Defense-in-depth: if neither full TP nor SL triggered (`MANUAL` / `*+MANUAL`), re-fetch
            // a fresh Binance account snapshot BEFORE cancelling live SL/TP brackets so a stale REST
            // snapshot can NEVER nuke protective orders and leave a naked position!
            if matches!(exit_reason, "MANUAL" | "TP1+MANUAL" | "TP2+MANUAL" | "TP1+TP2+MANUAL") {
                match binance.fetch_account().await {
                    Ok(fresh_acct) => {
                        if let Some(fresh_lp) = fresh_acct.positions.get(&sym) {
                            if fresh_lp.position_amt.abs() >= flt.step_size * 0.5 {
                                if pos.has_partial_tp() && tp1_filled_now && !pos.tp1_filled {
                                    mark_live_tp1_filled(state, &mut pos, tp1_fill_px_now, tp1_fill_qty_now, ts_ms);
                                }
                                if pos.has_d_partial_tp2() && tp2_filled_now && !pos.tp2_filled {
                                    mark_live_d_tp2_filled(state, &mut pos, tp2_fill_px_now, tp2_fill_qty_now, ts_ms);
                                }
                                pos.qty = fresh_lp.position_amt.abs();
                                if fresh_lp.entry_price > 0.0 {
                                    pos.entry_px = fresh_lp.entry_price;
                                }
                                pos.unreal_pnl = fresh_lp.unrealized_profit;
                                state.log_event(
                                    ts_ms,
                                    "INFO",
                                    &sym,
                                    &pos.sleeve,
                                    format!(
                                        "[{}] {} 账户快照复核仍持仓 ({:.4})，已跳过误判 {} 并保留止损止盈单",
                                        pos.sleeve, sym, pos.qty, exit_reason
                                    ),
                                );
                                state.positions.insert(sym, pos);
                                continue;
                            }
                        }
                    }
                    Err(e) => {
                        warn!("复核 {sym} 持仓归零前拉取账户快照失败，本轮保留持仓与止损止盈单: {e}");
                        state.positions.insert(sym, pos);
                        continue;
                    }
                }
            }

            // Position is confirmed closed on Binance -> cancel ANY surviving sibling bracket orders!
            if tp1_still_open {
                if let Some(tp_id) = pos.tp_order_id {
                    let _ = binance.cancel_order(&sym, tp_id).await;
                }
            }
            if tp2_still_open {
                if let Some(tp2_id) = pos.tp2_order_id {
                    let _ = binance.cancel_order(&sym, tp2_id).await;
                }
            }
            if sl_still_open {
                if let Some(sl_id) = pos.sl_order_id {
                    let _ = binance.cancel_algo_order(sl_id).await;
                }
            }

            // If TP1 / Sleeve D TP2 also filled during this final tick before close, fold into partial state for fallback accuracy
            let mut partial_folded = false;
            if pos.has_partial_tp() && tp1_filled_now && !pos.tp1_filled {
                mark_live_tp1_filled(state, &mut pos, tp1_fill_px_now, tp1_fill_qty_now, ts_ms);
                partial_folded = true;
            }
            if pos.has_d_partial_tp2() && tp2_filled_now && !pos.tp2_filled {
                mark_live_d_tp2_filled(state, &mut pos, tp2_fill_px_now, tp2_fill_qty_now, ts_ms);
                partial_folded = true;
            }
            if partial_folded {
                pos.qty = (pos.effective_orig_qty() - pos.tp1_filled_qty).max(0.0);
            }

            // Sync any final settled funding cashflows before recording the closed trade
            sync_position_funding(binance, state, &mut pos, &sym, ts_ms).await;

            // Fallback combined PnL/fee/VWAP (used if userTrades request fails)
            let rem_pnl = pos.qty * if pos.side == 1 { exit_px - pos.entry_px } else { pos.entry_px - exit_px };
            let rem_fee = pos.qty * exit_px * if exit_reason == "TP" { state.config.maker_fee } else { LIVE_TAKER_FEE };
            let (mut exit_px, mut exit_fee, mut pnl_gross) =
                LimitOcoState::combine_exit_with_partial(&pos, exit_px, rem_fee, rem_pnl);

            // Pull actual combined realized PnL, VWAP exit price & exit fee across ALL tranches from Binance userTrades
            let bnb_mark_px = mark_prices.get("BNBUSDT").copied();
            if let Ok(fills) = binance.fetch_recent_trades(&sym, pos.entry_ts.saturating_sub(60_000)).await {
                let closing = select_closing_fills_for_qty(
                    &fills,
                    pos.entry_ts.saturating_sub(15_000),
                    pos.effective_orig_qty(),
                );
                let fallback_rate = if exit_reason == "TP" { state.config.maker_fee } else { LIVE_TAKER_FEE };
                if let Some(summary) = aggregate_closing_fills(&closing, pos.effective_orig_qty(), fallback_rate, bnb_mark_px) {
                    pnl_gross = summary.pnl_gross;
                    exit_fee = summary.exit_fee;
                    if let Some(vwap) = summary.vwap_px {
                        exit_px = vwap;
                    }
                }
            }
            state.record_closed_trade(ts_ms, &pos, exit_px, exit_fee, pnl_gross, exit_reason);
            continue;
        }

        // Still open on Binance: sync settled funding at most once per hour (30 weight per call)
        if record_history && ts_ms - pos.last_fund_ts >= HOUR_MS {
            sync_position_funding(binance, state, &mut pos, &sym, ts_ms).await;
        }
        if let Some(lp) = live_pos {
            pos.qty = lp.position_amt.abs();
            if lp.entry_price > 0.0 {
                pos.entry_px = lp.entry_price;
            }
            pos.unreal_pnl = lp.unrealized_profit;
        }
        pos.hold_hours = ((ts_ms - pos.entry_ts) / HOUR_MS).max(0);
        pos.hold_bars = pos.hold_hours as usize;

        if pos.hold_bars >= pos.max_hold_bars {
            // Confirm whether TP1 / Sleeve D TP2 already filled BEFORE cancelling brackets for TIME exit!
            if pos.has_partial_tp() && !pos.tp1_filled {
                if let Some(tp1_id) = pos.tp_order_id {
                    if !open_by_id.contains_key(&tp1_id) {
                        if let Ok(o) = binance.query_order(&sym, tp1_id).await {
                            if o.status == "FILLED"
                                || (o.status != "NEW" && o.status != "PARTIALLY_FILLED" && o.executed_qty > 0.0)
                            {
                                mark_live_tp1_filled(state, &mut pos, o.avg_price, o.executed_qty, ts_ms);
                            }
                        }
                    }
                }
            }
            if pos.has_d_partial_tp2() && !pos.tp2_filled {
                if let Some(tp2_id) = pos.tp2_order_id {
                    if !open_by_id.contains_key(&tp2_id) {
                        if let Ok(o) = binance.query_order(&sym, tp2_id).await {
                            if o.status == "FILLED"
                                || (o.status != "NEW" && o.status != "PARTIALLY_FILLED" && o.executed_qty > 0.0)
                            {
                                mark_live_d_tp2_filled(state, &mut pos, o.avg_price, o.executed_qty, ts_ms);
                            }
                        }
                    }
                }
            }
            // Time exit: cancel ALL brackets (SL + TP1 + TP2) & market close remaining qty
            if let Some(id) = pos.sl_order_id { let _ = binance.cancel_algo_order(id).await; }
            if let Some(id) = pos.tp_order_id { let _ = binance.cancel_order(&sym, id).await; }
            if let Some(id) = pos.tp2_order_id { let _ = binance.cancel_order(&sym, id).await; }
            let (_, qty_str) = round_qty_floor(pos.qty, &flt);
            let oid = make_client_oid("tm", &pos.sleeve, &sym, ts_ms);
            match binance.place_market_close(&sym, pos.side, &qty_str, &oid).await {
                Ok(o) => {
                    sync_position_funding(binance, state, &mut pos, &sym, ts_ms).await;
                    let rem_px = if o.avg_price > 0.0 { o.avg_price } else { mark_prices.get(&sym).copied().unwrap_or(pos.mark_px) };
                    let rem_pnl = pos.qty * if pos.side == 1 { rem_px - pos.entry_px } else { pos.entry_px - rem_px };
                    let rem_fee = pos.qty * rem_px * LIVE_TAKER_FEE;
                    let (mut c_px, mut c_fee, mut c_pnl) = LimitOcoState::combine_exit_with_partial(&pos, rem_px, rem_fee, rem_pnl);
                    let bnb_mark_px = mark_prices.get("BNBUSDT").copied();
                    if let Ok(fills) = binance.fetch_recent_trades(&sym, pos.entry_ts.saturating_sub(60_000)).await {
                        let closing = select_closing_fills_for_qty(
                            &fills,
                            pos.entry_ts.saturating_sub(15_000),
                            pos.effective_orig_qty(),
                        );
                        if let Some(summary) = aggregate_closing_fills(&closing, pos.effective_orig_qty(), LIVE_TAKER_FEE, bnb_mark_px) {
                            c_pnl = summary.pnl_gross;
                            c_fee = summary.exit_fee;
                            if let Some(vwap) = summary.vwap_px {
                                c_px = vwap;
                            }
                        }
                    }
                    let reason = pos.format_partial_exit_reason("TIME");
                    state.record_closed_trade(ts_ms, &pos, c_px, c_fee, c_pnl, &reason);
                    continue;
                }
                Err(e) => {
                    state.log_event(ts_ms, "ERROR", &sym, &pos.sleeve, format!("[{}] {} 超时市价平仓失败({e})，重新补挂硬止损保护", pos.sleeve, sym));
                    let (_, sl_str) = round_price(pos.sl_px, &flt, RoundMode::Nearest);
                    let sl_oid = make_client_oid("sl", &pos.sleeve, &sym, ts_ms + 4);
                    pos.sl_order_id = binance
                        .place_stop_market_close(&sym, pos.side, &sl_str, &sl_oid)
                        .await
                        .ok()
                        .map(|x| x.order_id);
                }
            }
        } else {
            // Self-heal missing SL (algo closePosition=true) / TP1 / TP2 bracket orders safely
            let has_sl = pos.sl_order_id.map(|id| open_algo_by_id.contains_key(&id)).unwrap_or(false);
            if !has_sl {
                let (_, sl_str) = round_price(pos.sl_px, &flt, RoundMode::Nearest);
                let sl_oid = make_client_oid("sl", &pos.sleeve, &sym, ts_ms);
                if let Ok(o) = binance.place_stop_market_close(&sym, pos.side, &sl_str, &sl_oid).await {
                    pos.sl_order_id = Some(o.order_id);
                    state.log_event(ts_ms, "INFO", &sym, &pos.sleeve, format!("[{}] {} 自动补挂止损单 @ {}", pos.sleeve, sym, sl_str));
                }
            }

            if pos.is_ema_trailing() {
                // Sleeve D: keep existing closePosition=true Algo SL untouched; only reconcile optional pure partial TP1 & TP2.
                // Legacy D positions (tp_px == 0.0 -> !has_d_partial_tp(), or tp2_px == 0.0 -> !has_d_partial_tp2()) are left untouched.
                if pos.has_d_partial_tp() {
                    reconcile_partial_tp1(state, binance, &sym, &mut pos, &open_by_id, &flt, ts_ms).await;
                }
                if pos.has_d_partial_tp2() {
                    reconcile_d_partial_tp2(state, binance, &sym, &mut pos, &open_by_id, &flt, ts_ms).await;
                }
            } else if pos.has_ladder() {
                // 1) Detect TP1 fill OR self-heal missing TP1 (NEVER duplicate on transient API error!)
                reconcile_partial_tp1(state, binance, &sym, &mut pos, &open_by_id, &flt, ts_ms).await;

                // 2) Self-heal missing TP2 (query before re-hanging so transient glitches never duplicate)
                let has_tp2 = pos.tp2_order_id.map(|id| open_by_id.contains_key(&id)).unwrap_or(false);
                if !has_tp2 {
                    let mut should_rehang_tp2 = false;
                    if let Some(tp2_id) = pos.tp2_order_id {
                        match binance.query_order(&sym, tp2_id).await {
                            Ok(o) if o.status == "CANCELED" || o.status == "EXPIRED" || o.status == "REJECTED" => {
                                pos.tp2_order_id = None;
                                should_rehang_tp2 = true;
                            }
                            _ => {}
                        }
                    } else {
                        should_rehang_tp2 = true;
                    }
                    if should_rehang_tp2 {
                        let desired_q2 = if pos.tp1_filled { pos.qty } else { pos.tp2_qty.min(pos.qty) };
                        let (q2, q2_str) = round_qty_floor(desired_q2.max(0.0), &flt);
                        let (_, tp2_str) = round_price(pos.tp2_px, &flt, RoundMode::Nearest);
                        if q2 >= flt.min_qty.max(flt.step_size) {
                            let tp2_oid = make_client_oid("tp2", &pos.sleeve, &sym, ts_ms + 2);
                            if let Ok(o) = binance.place_tp_limit_reduce(&sym, pos.side, &q2_str, &tp2_str, &tp2_oid).await {
                                pos.tp2_order_id = Some(o.order_id);
                            }
                        }
                    }
                }
            } else if pos.tp_px > 0.0 {
                let has_tp = pos.tp_order_id.map(|id| open_by_id.contains_key(&id)).unwrap_or(false);
                if !has_tp {
                    let mut should_rehang = pos.tp_order_id.is_none();
                    if let Some(tp_id) = pos.tp_order_id {
                        if let Ok(o) = binance.query_order(&sym, tp_id).await {
                            if o.status == "CANCELED" || o.status == "EXPIRED" || o.status == "REJECTED" {
                                pos.tp_order_id = None;
                                should_rehang = true;
                            }
                        }
                    }
                    if should_rehang {
                        let (_, tp_str) = round_price(pos.tp_px, &flt, RoundMode::Nearest);
                        let (_, qty_str) = round_qty_floor(pos.qty, &flt);
                        let tp_oid = make_client_oid("tp", &pos.sleeve, &sym, ts_ms + 1);
                        if let Ok(o) = binance.place_tp_limit_reduce(&sym, pos.side, &qty_str, &tp_str, &tp_oid).await {
                            pos.tp_order_id = Some(o.order_id);
                        }
                    }
                }
            }
        }

        state.positions.insert(sym, pos);
    }

    // 3. Defense-in-depth: cancel any remaining resting live pending orders if total/sleeve/same-side slots are now full
    // 2.5. Auto-cancel excess resting GTX pending orders whenever fills hit slot caps
    // or shrink `free * 2` racing capacity (keeping highest-score resting orders).
    let to_cancel = excess_live_pending_to_cancel(state);
    for sym in to_cancel {
        let Some(pend) = state.pending.remove(&sym) else {
            continue;
        };
        if let Some(oid) = pend.exchange_order_id {
            let _ = binance.cancel_order(&sym, oid).await;
        }
        let slv_pos_n = state.positions.values().filter(|p| p.sleeve == pend.sleeve).count();
        let slv_same_n = state
            .positions
            .values()
            .filter(|p| p.sleeve == pend.sleeve && p.side == pend.side)
            .count();
        let slv_max = state.config.max_pos_for(&pend.sleeve);
        let slv_ss_max = state.config.max_same_side_for(&pend.sleeve, pend.side);
        let abc_open = state.positions.values().filter(|p| p.is_abc_pool()).count();
        state.log_event(
            ts_ms,
            "INFO",
            &sym,
            &pend.sleeve,
            format!(
                "[{}] {} 实盘槽位收缩（A/B/C {}/{} · 策略{} {}/{} · 同向 {}/{}），自动撤销多余挂单",
                pend.sleeve,
                sym,
                abc_open,
                state.config.max_total_positions,
                pend.sleeve,
                slv_pos_n,
                slv_max,
                slv_same_n,
                slv_ss_max
            ),
        );
    }

    // 3. One-shot idempotent repair for any legacy zero-duration bogus MANUAL trade (`entry_ts == exit_ts`)
    repair_zero_duration_manual_trades(state, binance, &acct, filters, ts_ms).await;

    // Recompute derived stats: keep `state.equity` as real Binance margin balance (for sizing/leverage),
    // while `pnl`, `pnl_pct`, `unrealized_pnl`, `peak_equity`, `max_dd_pct`, and `history` reflect
    // ONLY our pure strategy ledger (immune to manual exchange trades and deposit/withdrawal transfers).
    if !state.pure_strategy_curve {
        state.rebuild_pure_strategy_curve();
    }
    state.recompute_stats(mark_prices, ts_ms, false);
    state.equity = live_eq;
    state.gross_leverage = if live_eq > 0.0 { state.gross_notional / live_eq } else { 0.0 };

    let _ = record_history;
    let strat_eq = state.strategy_equity();
    if strat_eq > 0.0 {
        state.record_history_point(ts_ms, strat_eq, state.gross_leverage);
    }
    Ok(acct)
}

/// Pure decision helper for live `free_2x` pending queue + score-priority replacement.
/// Returns:
/// - `Ok(None)` if the new signal fits directly into `free_slots * 2` resting capacity.
/// - `Ok(Some(victim_sym))` if the queue is at its `free_slots * 2` cap, and `new_score`
///   strictly beats the lowest-score resting order `victim_sym` (which should be canceled first).
/// - `Err(())` if no open slots remain (`free == 0`) or `new_score` does not beat any resting order.
pub(in crate::limitoco) fn plan_live_pending_slot(
    state: &LimitOcoState,
    sleeve: &str,
    side: i8,
    new_score: f64,
) -> std::result::Result<Option<String>, ()> {
    let slv_max = state.config.max_pos_for(sleeve);
    let slv_ss_max = state.config.max_same_side_for(sleeve, side);
    let abc_open = state.positions.values().filter(|p| p.is_abc_pool()).count();
    let free_total = state.config.max_total_positions.saturating_sub(abc_open);
    let slv_open = state.positions.values().filter(|p| p.sleeve == sleeve).count();
    let slv_same_open = state
        .positions
        .values()
        .filter(|p| p.sleeve == sleeve && p.side == side)
        .count();
    let free_slv = slv_max.saturating_sub(slv_open);
    let free_ss = slv_ss_max.saturating_sub(slv_same_open);
    if free_total == 0 || free_slv == 0 || free_ss == 0 {
        return Err(());
    }

    let cap_total = free_total * 2;
    let cap_slv = free_slv * 2;
    let cap_ss = free_ss * 2;

    let pend_total = state.pending.len();
    let pend_slv: Vec<(&String, &PendingOrder)> = state
        .pending
        .iter()
        .filter(|(_, p)| p.sleeve == sleeve)
        .collect();
    let pend_ss: Vec<(&String, &PendingOrder)> = pend_slv
        .iter()
        .copied()
        .filter(|(_, p)| p.side == side)
        .collect();

    let need_ss = pend_ss.len() >= cap_ss;
    let need_slv = pend_slv.len() >= cap_slv;
    let need_total = pend_total >= cap_total;

    if !need_ss && !need_slv && !need_total {
        return Ok(None);
    }

    // Pick lowest-score (tie-break: oldest) resting order from the most constrained pool
    let pool: Vec<(&String, &PendingOrder)> = if need_ss {
        pend_ss
    } else if need_slv {
        pend_slv
    } else {
        // Total cap reached: prefer replacing lowest-score order of same sleeve
        pend_slv
    };
    let worst = pool.into_iter().min_by(|a, b| {
        a.1.score
            .partial_cmp(&b.1.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.age_hours.cmp(&a.1.age_hours))
            .then_with(|| a.0.cmp(b.0))
    });
    let rounded_new = (new_score * 10_000.0).round() / 10_000.0;
    match worst {
        Some((sym, ord)) if rounded_new > ord.score => Ok(Some(sym.clone())),
        _ => Err(()),
    }
}

/// Collect excess resting pending symbols to cancel after live fills reduce free slots.
/// Drops ALL pending for full sleeves/sides/total, and trims remaining sleeves down to `free * 2`
/// (keeping the highest-score resting orders).
pub(in crate::limitoco) fn excess_live_pending_to_cancel(state: &LimitOcoState) -> Vec<String> {
    let mut to_cancel = Vec::new();
    let abc_open = state.positions.values().filter(|p| p.is_abc_pool()).count();
    let free_total = state.config.max_total_positions.saturating_sub(abc_open);
    if free_total == 0 {
        return state.pending.keys().cloned().collect();
    }

    let mut survivors: Vec<(&String, &PendingOrder)> = Vec::new();
    for (sym, pend) in &state.pending {
        let slv_max = state.config.max_pos_for(&pend.sleeve);
        let slv_ss_max = state.config.max_same_side_for(&pend.sleeve, pend.side);
        let slv_open = state.positions.values().filter(|p| p.sleeve == pend.sleeve).count();
        let ss_open = state
            .positions
            .values()
            .filter(|p| p.sleeve == pend.sleeve && p.side == pend.side)
            .count();
        if slv_open >= slv_max || ss_open >= slv_ss_max {
            to_cancel.push(sym.clone());
        } else {
            survivors.push((sym, pend));
        }
    }

    // Trim per-sleeve and per-side down to free * 2, keeping highest score
    survivors.sort_by(|a, b| {
        b.1.score
            .partial_cmp(&a.1.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.age_hours.cmp(&b.1.age_hours))
            .then_with(|| a.0.cmp(b.0))
    });

    let mut kept_total = 0usize;
    let mut kept_slv: HashMap<&str, usize> = HashMap::new();
    let mut kept_ss: HashMap<(&str, i8), usize> = HashMap::new();
    for (sym, pend) in survivors {
        let slv_max = state.config.max_pos_for(&pend.sleeve);
        let slv_ss_max = state.config.max_same_side_for(&pend.sleeve, pend.side);
        let slv_open = state.positions.values().filter(|p| p.sleeve == pend.sleeve).count();
        let ss_open = state
            .positions
            .values()
            .filter(|p| p.sleeve == pend.sleeve && p.side == pend.side)
            .count();
        let cap_slv = slv_max.saturating_sub(slv_open) * 2;
        let cap_ss = slv_ss_max.saturating_sub(ss_open) * 2;
        let cap_total = free_total * 2;

        let cur_slv = *kept_slv.get(pend.sleeve.as_str()).unwrap_or(&0);
        let cur_ss = *kept_ss.get(&(pend.sleeve.as_str(), pend.side)).unwrap_or(&0);
        if kept_total < cap_total && cur_slv < cap_slv && cur_ss < cap_ss {
            kept_total += 1;
            *kept_slv.entry(pend.sleeve.as_str()).or_insert(0) += 1;
            *kept_ss.entry((pend.sleeve.as_str(), pend.side)).or_insert(0) += 1;
        } else {
            to_cancel.push(sym.clone());
        }
    }
    to_cancel
}

