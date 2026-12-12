//! Binance USD-M Futures live execution orchestrator for Limit-OCO V3.0 (A + B + C + D).
//!
//! Uses the exact same causal V3.0 signal engine (`scan_closed_bar_signals` &
//! `pending_runaway_px` & `evaluate_live_sleeve_d_exits`) as Shadow mode:
//! - Sleeves A/B/C: Passive GTX entry + OCO bracket protection (Algo STOP_MARKET SL + LIMIT reduceOnly TP).
//! - Sleeve D: Market breakout entry + Algo STOP_MARKET SL + closed-bar EMA18 trend-trailing exit.

use super::binance::{
    make_client_oid, round_price, round_qty_floor, BinanceClient, BinanceCredentials,
    BinanceOrder, BinanceTradeFill, LivePreflightReport, RoundMode, SymbolFilter, CLIENT_OID_PREFIX,
};
use super::feed::{build_binance_http, fapi_base, fetch_symbol_oi_snapshot};
use super::signals::{apply_oi_filter_and_scale, closed_qv24_usd};
use super::{Bar1h, LimitOcoState, OpenPosition, PendingOrder, SignalOrder, HOUR_MS};
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tracing::warn;

/// Returns `true` when a tracked position was just promoted from a pending order during Step 1
/// of the current reconciliation tick, so Step 2 must NOT compare it against the pre-Step-1
/// account snapshot (which can still report `positionAmt == 0` and falsely trigger `MANUAL` close
/// + cancel the brand-new SL/TP brackets).
pub(super) fn should_skip_stale_position_reconcile(
    sym: &str,
    entry_ts: i64,
    ts_ms: i64,
    newly_filled: &HashSet<String>,
) -> bool {
    newly_filled.contains(sym) || entry_ts == ts_ms
}

/// Select the chronological closing fills belonging to a single position of size `expected_qty`
/// opened at `entry_ts`, stopping once `expected_qty` has been covered so subsequent trades on
/// the same symbol are never merged in.
pub(crate) fn select_closing_fills_for_qty(
    fills: &[BinanceTradeFill],
    entry_ts: i64,
    expected_qty: f64,
) -> Vec<BinanceTradeFill> {
    let mut cands: Vec<BinanceTradeFill> = fills
        .iter()
        .filter(|f| f.realized_pnl.abs() > 1e-9 && f.time > entry_ts && f.qty > 0.0)
        .cloned()
        .collect();
    cands.sort_by_key(|f| (f.time, f.order_id));

    let mut selected = Vec::new();
    let mut cum_qty = 0.0;
    for f in cands {
        if expected_qty > 0.0 && cum_qty >= expected_qty * 0.995 {
            break;
        }
        if expected_qty > 0.0 && !selected.is_empty() && cum_qty + f.qty > expected_qty * 1.02 {
            break;
        }
        cum_qty += f.qty;
        selected.push(f);
    }
    selected
}

/// Repair a bogus zero-duration `MANUAL` trade (caused by the legacy same-tick stale-snapshot race)
/// using Binance's actual closing `userTrades` fills and settled `FUNDING_FEE` cashflows.
/// Strictly idempotent: once repaired, `exit_ts > entry_ts`, so it will never match again.
pub(super) fn apply_repaired_manual_trade(
    state: &mut LimitOcoState,
    idx: usize,
    closing: &[BinanceTradeFill],
    funding_usd: f64,
) -> Option<(String, f64, f64, f64, f64)> {
    if closing.is_empty() || idx >= state.trades.len() {
        return None;
    }
    let sl_cost = state.config.sl_cost;
    let maker_fee = state.config.maker_fee;

    let tr = state.trades.get_mut(idx)?;
    if tr.reason != "MANUAL" || tr.exit_ts != tr.entry_ts {
        return None;
    }
    let cooldown_hours = state.config.cooldown_hours_for(&tr.sleeve);

    let old_net_pnl = tr.net_pnl;
    let old_fee_usd = tr.fee_usd;
    let old_funding_usd = tr.funding_usd;
    let pnl_gross: f64 = closing.iter().map(|f| f.realized_pnl).sum();
    let exit_fee: f64 = closing
        .iter()
        .map(|f| {
            if f.commission_asset.eq_ignore_ascii_case("USDT") {
                f.commission
            } else {
                f.price * f.qty * sl_cost
            }
        })
        .sum();
    let entry_fee = tr.notional * maker_fee;
    let total_fee = entry_fee + exit_fee;
    let exit_px = closing_fills_vwap(closing).unwrap_or(tr.exit_px);
    let exit_ts = closing
        .iter()
        .map(|f| f.time)
        .max()
        .unwrap_or(tr.entry_ts + 1)
        .max(tr.entry_ts + 1);
    let hold_hours = ((exit_ts - tr.entry_ts) / HOUR_MS).max(0);
    let net_pnl = pnl_gross - total_fee + funding_usd;
    let r_mult = net_pnl / tr.risk_usd.max(1e-9);

    let sym = tr.symbol.clone();
    let sleeve = tr.sleeve.clone();
    tr.exit_ts = exit_ts;
    tr.hold_hours = hold_hours;
    tr.exit_px = exit_px;
    tr.expected_exit_px = exit_px;
    tr.slippage_usd = 0.0;
    tr.slippage_bps = 0.0;
    tr.fee_usd = total_fee;
    tr.funding_usd = funding_usd;
    tr.net_pnl = net_pnl;
    tr.r_mult = r_mult;

    state.realized_pnl += net_pnl - old_net_pnl;
    state.total_fees += total_fee - old_fee_usd;
    state.total_funding += funding_usd - old_funding_usd;

    if cooldown_hours > 0 {
        let cd_key = format!("{sleeve}:{sym}");
        let new_until = exit_ts + cooldown_hours * HOUR_MS;
        let cur_until = state.cooldowns.get(&cd_key).copied().unwrap_or(0);
        if new_until > cur_until {
            state.cooldowns.insert(cd_key, new_until);
        }
    }

    Some((sym, old_net_pnl, net_pnl, r_mult, exit_px))
}

/// Automatically repair any legacy zero-duration bogus `MANUAL` trade (`entry_ts == exit_ts`)
/// once the underlying Binance position is flat. Zero API calls once repaired.
async fn repair_zero_duration_manual_trades(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    acct: &super::binance::BinanceAccountSummary,
    filters: &HashMap<String, SymbolFilter>,
    ts_ms: i64,
) {
    let targets: Vec<(usize, String, String, i64, f64)> = state
        .trades
        .iter()
        .enumerate()
        .filter(|(_, t)| t.reason == "MANUAL" && t.exit_ts == t.entry_ts)
        .map(|(i, t)| (i, t.sleeve.clone(), t.symbol.clone(), t.entry_ts, t.qty))
        .collect();
    if targets.is_empty() {
        return;
    }

    let mut repaired_any = false;
    for (idx, sleeve, sym, entry_ts, qty) in targets {
        if state.positions.contains_key(&sym) {
            continue;
        }
        let flt = filters.get(&sym).cloned().unwrap_or_default();
        let live_amt = acct.positions.get(&sym).map(|p| p.position_amt).unwrap_or(0.0);
        if live_amt.abs() >= flt.step_size * 0.5 {
            continue;
        }

        let Ok(fills) = binance
            .fetch_recent_trades(&sym, entry_ts.saturating_sub(60_000))
            .await
        else {
            continue;
        };
        let closing = select_closing_fills_for_qty(&fills, entry_ts, qty);
        if closing.is_empty() {
            continue;
        }
        let exit_ts = closing
            .iter()
            .map(|f| f.time)
            .max()
            .unwrap_or(entry_ts + 1)
            .max(entry_ts + 1);
        let mut funding_usd = 0.0;
        if let Ok(fin) = binance.fetch_funding_income(&sym, entry_ts).await {
            for (ft, inc) in fin {
                if ft >= entry_ts && ft <= exit_ts + 60_000 {
                    funding_usd += inc;
                }
            }
        }
        if let Some((rsym, old_pnl, new_pnl, new_r, exit_px)) =
            apply_repaired_manual_trade(state, idx, &closing, funding_usd)
        {
            repaired_any = true;
            state.log_event(
                ts_ms,
                "INFO",
                &rsym,
                &sleeve,
                format!(
                    "[{}] {} 已按币安实际成交自动修正误记记录：平仓价 {:.6} · {:+.2} USDT ({:+.2}R)（原误记 {:+.2} USDT）",
                    sleeve, rsym, exit_px, new_pnl, new_r, old_pnl
                ),
            );
        }
    }

    if repaired_any {
        state.trades.sort_by_key(|t| (t.exit_ts, t.entry_ts));
    }
}

/// Split `total_qty` into two Binance-valid Maker reduceOnly tranches `(q1, q1_str, q2, q2_str)`
/// for a 2-tranche ladder TP. Returns `None` if either tranche violates `min_qty`/`min_notional`
/// or tick rounding collapses `tp1_str == tp2_str` (caller gracefully degrades to single full TP).
pub(super) fn split_ladder_qtys(
    total_qty: f64,
    tp1_frac: f64,
    tp1_px: f64,
    tp2_px: f64,
    flt: &SymbolFilter,
) -> Option<(f64, String, f64, String)> {
    if total_qty <= 0.0 || tp1_px <= 0.0 || tp2_px <= 0.0 || tp1_frac <= 0.05 || tp1_frac >= 0.95 {
        return None;
    }
    let (tp1_r, tp1_str) = round_price(tp1_px, flt, RoundMode::Nearest);
    let (tp2_r, tp2_str) = round_price(tp2_px, flt, RoundMode::Nearest);
    if tp1_str == tp2_str || (tp2_r - tp1_r).abs() <= 1e-12 {
        return None;
    }
    let (tot_r, _) = round_qty_floor(total_qty, flt);
    let (q1, q1_str) = round_qty_floor(tot_r * tp1_frac, flt);
    let (q2, q2_str) = round_qty_floor((tot_r - q1).max(0.0), flt);
    let min_q = flt.min_qty.max(flt.step_size);
    if q1 < min_q || q2 < min_q {
        return None;
    }
    if flt.min_notional > 0.0 && (q1 * tp1_r < flt.min_notional || q2 * tp2_r < flt.min_notional) {
        return None;
    }
    Some((q1, q1_str, q2, q2_str))
}

/// Determine the final exit reason when a live Binance position has closed to flat.
pub(super) fn classify_live_exit_reason(
    has_ladder: bool,
    tp1_filled_before: bool,
    tp1_filled_now: bool,
    tp2_filled_now: bool,
    sl_triggered_now: bool,
) -> &'static str {
    let tp1_done = tp1_filled_before || tp1_filled_now;
    if has_ladder {
        if tp2_filled_now {
            "TP"
        } else if sl_triggered_now {
            if tp1_done {
                "TP1+SL"
            } else {
                "SL"
            }
        } else if tp1_done {
            "TP1+MANUAL"
        } else {
            "MANUAL"
        }
    } else if tp1_filled_now {
        "TP"
    } else if sl_triggered_now {
        "SL"
    } else {
        "MANUAL"
    }
}

/// Record a confirmed live TP1 tranche fill on an open ladder position (idempotent).
pub(super) fn mark_live_tp1_filled(
    state: &mut LimitOcoState,
    pos: &mut OpenPosition,
    fill_px: f64,
    fill_qty: f64,
    ts_ms: i64,
) {
    if pos.tp1_filled {
        return;
    }
    let px = if fill_px > 0.0 { fill_px } else { pos.tp_px };
    let qty = if fill_qty > 0.0 { fill_qty } else { pos.tp1_qty };
    let pnl1 = qty * if pos.side == 1 { px - pos.entry_px } else { pos.entry_px - px };
    let fee1 = qty * px * state.config.maker_fee;
    pos.tp1_filled = true;
    pos.tp1_fill_px = px;
    pos.tp1_filled_qty = qty;
    pos.partial_realized_pnl += pnl1;
    pos.partial_exit_fee += fee1;
    pos.tp_order_id = None;
    state.total_fees += fee1;

    let orig = pos.effective_orig_qty().max(1e-12);
    let side_cn = if pos.side == 1 { "做多" } else { "做空" };
    let net1 = pnl1 - fee1;
    let r1 = net1 / pos.risk_usd.max(1e-9);
    state.log_event(
        ts_ms,
        "TP1",
        &pos.symbol,
        &pos.sleeve,
        format!(
            "[{}] {} 实盘{} TP1 成交 {:.0}% @ {:.6} · 落袋 {:+.2} USDT ({:+.2}R)，余仓保留冲刺 TP2 {:.6}",
            pos.sleeve,
            pos.symbol,
            side_cn,
            (qty / orig) * 100.0,
            px,
            net1,
            r1,
            pos.tp2_px
        ),
    );
}

/// Match Binance Algo Order terminal/in-flight trigger statuses so fast 5s/30s polling
/// never mislabels an actively triggering SL fill as `"MANUAL"`.
pub(crate) fn is_algo_sl_triggered(status: &str) -> bool {
    matches!(
        status,
        "TRIGGERED" | "TRIGGERING" | "FINISHED" | "FILLED" | "EXECUTED"
    )
}

/// Compute quantity-weighted VWAP exit price across closing `userTrades` fills.
pub(crate) fn closing_fills_vwap(fills: &[BinanceTradeFill]) -> Option<f64> {
    let mut sum_pq = 0.0;
    let mut sum_q = 0.0;
    for f in fills {
        if f.price > 0.0 && f.qty > 0.0 {
            sum_pq += f.price * f.qty;
            sum_q += f.qty;
        }
    }
    if sum_q > 1e-12 {
        Some(sum_pq / sum_q)
    } else {
        fills.last().filter(|f| f.price > 0.0).map(|f| f.price)
    }
}

/// Target Binance account leverage for Cross Margin mode:
/// must cover `max_total_gross_lev` (at least 6x, capped at 10x) so concurrent `free_2x`
/// resting orders do not trip `-2019 Margin is insufficient` while risk stays enforced in code.
pub(crate) fn live_target_leverage(max_total_gross_lev: f64) -> u32 {
    (max_total_gross_lev.ceil() as u32).max(6).clamp(6, 10)
}

fn build_live_client(http: &reqwest::Client, base: &str) -> Result<BinanceClient> {
    let creds = BinanceCredentials::from_env()
        .ok_or_else(|| anyhow::anyhow!("未配置币安 API 密钥（请设置环境变量 BINANCE_API_KEY 与 BINANCE_API_SECRET）"))?;
    Ok(BinanceClient::new(http.clone(), base.to_string(), creds))
}

pub async fn preflight_live(proxy_url: &str) -> LivePreflightReport {
    let Some(creds) = BinanceCredentials::from_env() else {
        return LivePreflightReport {
            ok: false,
            api_configured: false,
            message: "未检测到环境变量 BINANCE_API_KEY / BINANCE_API_SECRET（或 BINANCE_KEY_FILE）".into(),
            ..Default::default()
        };
    };
    let http = match build_binance_http(proxy_url) {
        Ok(c) => c,
        Err(e) => {
            return LivePreflightReport {
                ok: false,
                api_configured: true,
                masked_key: creds.masked_key(),
                message: format!("HTTP 客户端初始化失败: {e}"),
                ..Default::default()
            };
        }
    };
    let cli = BinanceClient::new(http, fapi_base(), creds);
    cli.preflight_check().await
}

/// Reconcile real Binance account equity, open orders, fills, OCO brackets, exits, and pending runaways.
async fn reconcile_live(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    asset_class_by_sym: &HashMap<String, String>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    ts_ms: i64,
    record_history: bool,
) -> Result<super::binance::BinanceAccountSummary> {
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
                    let em_ord = binance.place_market_close(&sym, pend.side, &qty_str, &em_oid).await.ok();
                    let em_px = em_ord
                        .as_ref()
                        .map(|o| o.avg_price)
                        .filter(|&p| p > 0.0)
                        .unwrap_or(mark_px);
                    let em_pnl = qty * if pend.side == 1 { em_px - fill_px } else { fill_px - em_px };
                    let em_fee = qty * em_px * state.config.sl_cost;
                    let ac = asset_class_by_sym.get(&sym).cloned().unwrap_or_else(|| "crypto".into());
                    let em_pos = OpenPosition {
                        sleeve: pend.sleeve,
                        symbol: sym,
                        asset_class: ac,
                        side: pend.side,
                        entry_ts: ts_ms,
                        last_fund_ts: ts_ms,
                        entry_px: fill_px,
                        mark_px: em_px,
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
                        tp1_fill_px: 0.0,
                        tp1_filled_qty: 0.0,
                        partial_realized_pnl: 0.0,
                        partial_exit_fee: 0.0,
                        ema_exit_px: 0.0,
                        ema_exit_period: 0,
                        ema_min_hold: 0,
                        is_live: true,
                    };
                    state.record_closed_trade(ts_ms, &em_pos, em_px, em_fee, em_pnl, "EMERG");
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
            let mut sl_triggered_now = false;
            let mut tp1_still_open = false;
            let mut tp2_still_open = false;
            let mut sl_still_open = false;

            if !pos.is_ema_trailing() {
                if let Some(tp_id) = pos.tp_order_id {
                    if let Ok(o) = binance.query_order(&sym, tp_id).await {
                        if o.status == "FILLED" || (o.status != "NEW" && o.status != "PARTIALLY_FILLED" && o.executed_qty > 0.0) {
                            tp1_filled_now = true;
                            if o.avg_price > 0.0 {
                                tp1_fill_px_now = o.avg_price;
                                if !pos.has_ladder() {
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
                                exit_px = o.avg_price;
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
                        let tp_fully_hit = if pos.has_ladder() { tp2_filled_now } else { tp1_filled_now };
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

            let exit_reason = classify_live_exit_reason(
                pos.has_ladder(),
                pos.tp1_filled,
                tp1_filled_now,
                tp2_filled_now,
                sl_triggered_now,
            );

            // Defense-in-depth: if neither full TP nor SL triggered (`MANUAL` / `TP1+MANUAL`), re-fetch
            // a fresh Binance account snapshot BEFORE cancelling live SL/TP brackets so a stale REST
            // snapshot can NEVER nuke protective orders and leave a naked position!
            if exit_reason == "MANUAL" || exit_reason == "TP1+MANUAL" {
                match binance.fetch_account().await {
                    Ok(fresh_acct) => {
                        if let Some(fresh_lp) = fresh_acct.positions.get(&sym) {
                            if fresh_lp.position_amt.abs() >= flt.step_size * 0.5 {
                                if pos.has_ladder() && tp1_filled_now && !pos.tp1_filled {
                                    mark_live_tp1_filled(state, &mut pos, tp1_fill_px_now, tp1_fill_qty_now, ts_ms);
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

            // If TP1 also filled during this final tick before close, fold it into partial state for fallback accuracy
            if pos.has_ladder() && tp1_filled_now && !pos.tp1_filled {
                mark_live_tp1_filled(state, &mut pos, tp1_fill_px_now, tp1_fill_qty_now, ts_ms);
                pos.qty = (pos.effective_orig_qty() - pos.tp1_filled_qty).max(0.0);
            }

            // Sync any final settled funding cashflows before recording the closed trade
            if let Ok(fin) = binance.fetch_funding_income(&sym, pos.last_fund_ts + 1).await {
                let mut f_add = 0.0;
                let mut max_ft = pos.last_fund_ts;
                for (ft, inc) in fin {
                    if ft > pos.last_fund_ts && ft <= ts_ms + 60_000 {
                        f_add += inc;
                        if ft > max_ft { max_ft = ft; }
                    }
                }
                if f_add.abs() > 0.0 {
                    pos.funding_usd += f_add;
                    state.total_funding += f_add;
                    pos.last_fund_ts = max_ft;
                }
            }

            // Fallback combined PnL/fee/VWAP (used if userTrades request fails)
            let rem_pnl = pos.qty * if pos.side == 1 { exit_px - pos.entry_px } else { pos.entry_px - exit_px };
            let rem_fee = pos.qty * exit_px * if exit_reason == "TP" { state.config.maker_fee } else { state.config.sl_cost };
            let (mut exit_px, mut exit_fee, mut pnl_gross) =
                LimitOcoState::combine_exit_with_partial(&pos, exit_px, rem_fee, rem_pnl);

            // Pull actual combined realized PnL, VWAP exit price & exit fee across ALL tranches from Binance userTrades
            if let Ok(fills) = binance.fetch_recent_trades(&sym, pos.entry_ts.saturating_sub(60_000)).await {
                let closing = select_closing_fills_for_qty(
                    &fills,
                    pos.entry_ts.saturating_sub(15_000),
                    pos.effective_orig_qty(),
                );
                if !closing.is_empty() {
                    pnl_gross = closing.iter().map(|f| f.realized_pnl).sum();
                    exit_fee = closing
                        .iter()
                        .map(|f| {
                            if f.commission_asset.eq_ignore_ascii_case("USDT") {
                                f.commission
                            } else {
                                f.price * f.qty * if exit_reason == "TP" { state.config.maker_fee } else { state.config.sl_cost }
                            }
                        })
                        .sum();
                    if let Some(vwap) = closing_fills_vwap(&closing) {
                        exit_px = vwap;
                    }
                }
            }
            state.record_closed_trade(ts_ms, &pos, exit_px, exit_fee, pnl_gross, exit_reason);
            continue;
        }

        // Still open on Binance: sync settled funding at most once per hour (30 weight per call)
        if record_history && ts_ms - pos.last_fund_ts >= HOUR_MS {
            if let Ok(fin) = binance.fetch_funding_income(&sym, pos.last_fund_ts + 1).await {
                let mut f_add = 0.0;
                let mut max_ft = pos.last_fund_ts;
                for (ft, inc) in fin {
                    if ft > pos.last_fund_ts && ft <= ts_ms + 60_000 {
                        f_add += inc;
                        if ft > max_ft { max_ft = ft; }
                    }
                }
                if f_add.abs() > 0.0 {
                    pos.funding_usd += f_add;
                    state.total_funding += f_add;
                    pos.last_fund_ts = max_ft;
                }
            }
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
            // Time exit: cancel ALL brackets (SL + TP1 + TP2) & market close remaining qty
            if let Some(id) = pos.sl_order_id { let _ = binance.cancel_algo_order(id).await; }
            if let Some(id) = pos.tp_order_id { let _ = binance.cancel_order(&sym, id).await; }
            if let Some(id) = pos.tp2_order_id { let _ = binance.cancel_order(&sym, id).await; }
            let (_, qty_str) = round_qty_floor(pos.qty, &flt);
            let oid = make_client_oid("tm", &pos.sleeve, &sym, ts_ms);
            match binance.place_market_close(&sym, pos.side, &qty_str, &oid).await {
                Ok(o) => {
                    let rem_px = if o.avg_price > 0.0 { o.avg_price } else { mark_prices.get(&sym).copied().unwrap_or(pos.mark_px) };
                    let rem_pnl = pos.qty * if pos.side == 1 { rem_px - pos.entry_px } else { pos.entry_px - rem_px };
                    let rem_fee = pos.qty * rem_px * state.config.time_exit_cost;
                    let (c_px, c_fee, c_pnl) = LimitOcoState::combine_exit_with_partial(&pos, rem_px, rem_fee, rem_pnl);
                    let reason = if pos.tp1_filled { "TP1+TIME" } else { "TIME" };
                    state.record_closed_trade(ts_ms, &pos, c_px, c_fee, c_pnl, reason);
                    continue;
                }
                Err(e) => {
                    state.log_event(ts_ms, "ERROR", &sym, &pos.sleeve, format!("[{}] {} 超时市价平仓失败: {e}", pos.sleeve, sym));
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
                // Sleeve D uses closed-bar EMA trend trailing: NEVER self-heal a Maker TP order.
            } else if pos.has_ladder() {
                // 1) Detect TP1 fill OR self-heal missing TP1 (NEVER duplicate on transient API error!)
                if !pos.tp1_filled {
                    let has_tp1 = pos.tp_order_id.map(|id| open_by_id.contains_key(&id)).unwrap_or(false);
                    if !has_tp1 {
                        let mut should_rehang_tp1 = false;
                        if let Some(tp1_id) = pos.tp_order_id {
                            match binance.query_order(&sym, tp1_id).await {
                                Ok(o) if o.status == "FILLED" || (o.status != "NEW" && o.status != "PARTIALLY_FILLED" && o.executed_qty > 0.0) => {
                                    mark_live_tp1_filled(state, &mut pos, o.avg_price, o.executed_qty, ts_ms);
                                    if pos.orig_qty > 0.0 && pos.qty >= pos.orig_qty * 0.95 {
                                        pos.qty = (pos.orig_qty - pos.tp1_filled_qty).max(0.0);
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
                            let rem_for_tp1 = (pos.qty - pos.tp2_qty).min(pos.tp1_qty);
                            let (q1, q1_str) = round_qty_floor(rem_for_tp1.max(0.0), &flt);
                            let (tp1_r, tp1_str) = round_price(pos.tp_px, &flt, RoundMode::Nearest);
                            let min_q = flt.min_qty.max(flt.step_size);
                            if q1 >= min_q && (flt.min_notional <= 0.0 || q1 * tp1_r >= flt.min_notional) {
                                let tp1_oid = make_client_oid("tp1", &pos.sleeve, &sym, ts_ms + 1);
                                if let Ok(o) = binance.place_tp_limit_reduce(&sym, pos.side, &q1_str, &tp1_str, &tp1_oid).await {
                                    pos.tp_order_id = Some(o.order_id);
                                }
                            } else if pos.orig_qty > 0.0 && pos.qty <= pos.tp2_qty + flt.step_size * 0.5 {
                                // Position already reduced down to TP2 tranche size -> treat TP1 as completed
                                pos.tp1_filled = true;
                                pos.tp_order_id = None;
                            }
                        }
                    }
                }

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
        let abc_open = state.positions.values().filter(|p| p.sleeve != "D").count();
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
pub(super) fn plan_live_pending_slot(
    state: &LimitOcoState,
    sleeve: &str,
    side: i8,
    new_score: f64,
) -> std::result::Result<Option<String>, ()> {
    let slv_max = state.config.max_pos_for(sleeve);
    let slv_ss_max = state.config.max_same_side_for(sleeve, side);
    let abc_open = state.positions.values().filter(|p| p.sleeve != "D").count();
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
pub(super) fn excess_live_pending_to_cancel(state: &LimitOcoState) -> Vec<String> {
    let mut to_cancel = Vec::new();
    let abc_open = state.positions.values().filter(|p| p.sleeve != "D").count();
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

async fn submit_live_signals(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    acct: &super::binance::BinanceAccountSummary,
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
    let mut batch_notional = 0.0;
    let mut batch_d_notional = 0.0;
    let mut d_gross: f64 = state.positions.values().filter(|p| p.sleeve == "D").map(|p| p.notional).sum();
    let mut d_open = state.positions.values().filter(|p| p.sleeve == "D").count();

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

        // Branch 1: Sleeve D (Market Breakout Entry + Algo Hard SL + Closed-Bar EMA Trend Exit)
        if sig.is_market_entry {
            if d_open >= state.config.sleeve_d_max_pos {
                continue;
            }
            let mark_px = mark_prices.get(&sym).copied().filter(|&v| v > 0.0).unwrap_or(sig.signal_close);
            let sl_est = mark_px - state.config.d_sl_atr * sig.atr24;
            let sl_dist = (mark_px - sl_est) / mark_px.max(1e-12);
            if sl_est <= 0.0 || sl_dist < state.config.d_min_sl_pct || sl_dist > state.config.d_max_sl_pct {
                continue;
            }
            let size_base = if state.config.compounding { equity } else { state.capital };
            let risk_usd_est = size_base * state.config.d_risk_per_trade;
            let notional = (risk_usd_est / sl_dist).min(size_base * state.config.d_max_pos_lev);
            if d_gross + batch_d_notional + notional > equity * state.config.d_max_gross_lev {
                continue;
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
                continue;
            }
            if let Err(e) = binance.ensure_cross_and_leverage(&sym, d_target_lev).await {
                state.log_event(
                    ts_ms,
                    "ERROR",
                    &sym,
                    &sig.sleeve,
                    format!("[{}] {} 设置全仓/{}x 杠杆失败: {e}", sig.sleeve, sym, d_target_lev),
                );
                continue;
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
                    let efee = fill_notional * state.config.time_exit_cost;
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
                            let em_ord = binance.place_market_close(&sym, 1, &c_qty_str, &em_oid).await.ok();
                            let em_px = em_ord
                                .as_ref()
                                .map(|o| o.avg_price)
                                .filter(|&p| p > 0.0)
                                .unwrap_or(mark_px);
                            let em_pnl = fill_qty * (em_px - fill_px);
                            let em_fee = fill_qty * em_px * state.config.sl_cost;
                            let em_pos = OpenPosition {
                                sleeve: sig.sleeve.clone(),
                                symbol: sym.clone(),
                                asset_class: "crypto".into(),
                                side: 1,
                                entry_ts: ts_ms,
                                last_fund_ts: super::signals::snap_hour(ts_ms),
                                entry_px: fill_px,
                                mark_px: em_px,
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
                                tp1_fill_px: 0.0,
                                tp1_filled_qty: 0.0,
                                partial_realized_pnl: 0.0,
                                partial_exit_fee: 0.0,
                                ema_exit_px: sig.ema_exit_px,
                                ema_exit_period: state.config.d_ema_exit_period,
                                ema_min_hold: state.config.d_ema_min_hold,
                                is_live: true,
                            };
                            state.record_closed_trade(ts_ms, &em_pos, em_px, em_fee, em_pnl, "EMERG");
                            continue;
                        }
                    };

                    d_gross += fill_notional;
                    batch_d_notional += fill_notional;
                    d_open += 1;
                    state.funnel.d_entered += 1;
                    state.log_event(
                        ts_ms,
                        "FILL",
                        &sym,
                        &sig.sleeve,
                        format!(
                            "[{}] {} 实盘做多 市价开仓 @ {:.6} × {} · 名义 ${:.0} · Algo SL {} (-{:.1}%) / EMA{} {:.6}",
                            sig.sleeve,
                            sym,
                            fill_px,
                            qty_str,
                            fill_notional,
                            sl_str,
                            act_sl_dist * 100.0,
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
                            last_fund_ts: super::signals::snap_hour(ts_ms),
                            entry_px: fill_px,
                            mark_px: fill_px,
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
                            reason: sig.reason,
                            sl_order_id: sl_id,
                            tp_order_id: None,
                            tp2_order_id: None,
                            tp1_filled: false,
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
            continue;
        }

        // Branch 2: Sleeves A / B / C (Passive GTX Limit Entry)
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
            continue;
        }

        let sl_dist = (lim_px - sig.sl_px).abs() / lim_px.max(1e-12);
        if sl_dist < state.config.min_sl_pct || sl_dist > state.config.max_sl_pct_for(&sig.sleeve) {
            continue;
        }

        let size_base = if state.config.compounding { equity } else { state.capital };
        let risk_scale = state.config.risk_scale_for(&sig.sleeve, sl_dist);
        let risk_mult = sig.effective_risk_mult();
        let risk_usd = size_base * state.config.risk_per_trade_for(&sig.sleeve) * risk_scale * risk_mult;
        let notional = (risk_usd / sl_dist).min(size_base * state.config.max_pos_lev);
        if state.gross_notional + batch_notional + notional > equity * state.config.max_total_gross_lev {
            continue;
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
            continue;
        }

        // Check free_2x queue capacity & optional score-priority replacement AFTER signal validation
        // so we never cancel a valid resting order for a signal that fails GTX / min_notional checks.
        let victim = match plan_live_pending_slot(state, &sig.sleeve, sig.side, sig.score) {
            Ok(v) => v,
            Err(()) => continue,
        };
        if let Some(victim_sym) = victim {
            if let Some(old) = state.pending.remove(&victim_sym) {
                if let Some(oid) = old.exchange_order_id {
                    if let Err(e) = binance.cancel_order(&victim_sym, oid).await {
                        warn!("高分替换撤单 {victim_sym} #{oid} 失败: {e}");
                        state.pending.insert(victim_sym, old);
                        continue;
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
            continue;
        }

        let coid = make_client_oid("e", &sig.sleeve, &sym, ts_ms);
        match binance.place_gtx_limit(&sym, sig.side, &qty_str, &lim_str, &coid).await {
            Ok(ord) => {
                batch_notional += qty * lim_px;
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
                        format!(" · 权重 {:.2}R (OI缩仓{:.2}x)", combined_scale, risk_mult)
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
}

/// Execute live Sleeve D closed-bar EMA trend exits (or TIME exits) returned by `evaluate_live_sleeve_d_exits`.
async fn execute_live_sleeve_d_exits(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    exits: Vec<(String, String)>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    ts_ms: i64,
) {
    for (sym, reason) in exits {
        let Some(mut pos) = state.positions.remove(&sym) else {
            continue;
        };
        let flt = filters.get(&sym).cloned().unwrap_or_default();
        if let Some(sl_id) = pos.sl_order_id {
            let _ = binance.cancel_algo_order(sl_id).await;
        }
        let (_, qty_str) = round_qty_floor(pos.qty, &flt);
        let oid = make_client_oid("ex", &pos.sleeve, &sym, ts_ms);
        match binance.place_market_close(&sym, pos.side, &qty_str, &oid).await {
            Ok(o) => {
                // Sync any final settled funding cashflows before recording the closed trade
                if let Ok(fin) = binance.fetch_funding_income(&sym, pos.last_fund_ts + 1).await {
                    let mut f_add = 0.0;
                    let mut max_ft = pos.last_fund_ts;
                    for (ft, inc) in fin {
                        if ft > pos.last_fund_ts && ft <= ts_ms + 60_000 {
                            f_add += inc;
                            if ft > max_ft { max_ft = ft; }
                        }
                    }
                    if f_add.abs() > 0.0 {
                        pos.funding_usd += f_add;
                        state.total_funding += f_add;
                        pos.last_fund_ts = max_ft;
                    }
                }
                let mut exit_px = if o.avg_price > 0.0 {
                    o.avg_price
                } else {
                    mark_prices.get(&sym).copied().unwrap_or(pos.mark_px)
                };
                let mut pnl_gross = pos.qty * (exit_px - pos.entry_px);
                let mut exit_fee = pos.qty * exit_px * state.config.time_exit_cost;
                if let Ok(fills) = binance.fetch_recent_trades(&sym, pos.entry_ts.saturating_sub(60_000)).await {
                    let closing = select_closing_fills_for_qty(
                        &fills,
                        pos.entry_ts.saturating_sub(15_000),
                        pos.effective_orig_qty(),
                    );
                    if !closing.is_empty() {
                        pnl_gross = closing.iter().map(|f| f.realized_pnl).sum();
                        exit_fee = closing
                            .iter()
                            .map(|f| {
                                if f.commission_asset.eq_ignore_ascii_case("USDT") {
                                    f.commission
                                } else {
                                    f.price * f.qty * state.config.time_exit_cost
                                }
                            })
                            .sum();
                        if let Some(vwap) = closing_fills_vwap(&closing) {
                            exit_px = vwap;
                        }
                    }
                }
                state.record_closed_trade(ts_ms, &pos, exit_px, exit_fee, pnl_gross, &reason);
            }
            Err(e) => {
                state.log_event(
                    ts_ms,
                    "ERROR",
                    &sym,
                    &pos.sleeve,
                    format!("[{}] {} 实盘 {} 平仓失败({e})，重新补挂硬止损保护", pos.sleeve, sym, reason),
                );
                let (_, sl_str) = round_price(pos.sl_px, &flt, RoundMode::Nearest);
                let sl_oid = make_client_oid("sl", &pos.sleeve, &sym, ts_ms + 3);
                pos.sl_order_id = binance
                    .place_stop_market_close(&sym, pos.side, &sl_str, &sl_oid)
                    .await
                    .ok()
                    .map(|x| x.order_id);
                state.positions.insert(sym, pos);
            }
        }
    }
}

/// Query `/futures/data/openInterestHist` only for live Sleeve B/D candidates that already passed
/// K-line + funding rules, applying V3.2 B 6h-OI scaling and D OI/24hVol filtering (fail-open on network errors).
async fn apply_live_oi_rules(
    state: &mut LimitOcoState,
    http: &reqwest::Client,
    base: &str,
    bar_ts: i64,
    bars_by_sym: &HashMap<String, Vec<Bar1h>>,
    signals: Vec<SignalOrder>,
    ts_ms: i64,
) -> Vec<SignalOrder> {
    let mut out = Vec::with_capacity(signals.len());
    let bar_close_ms = bar_ts + HOUR_MS;
    for mut sig in signals {
        let needs_b = sig.sleeve == "B" && state.config.b_oi_surge_chg6_pct > 0.0;
        let needs_d = sig.sleeve == "D" && state.config.d_min_oi_to_vol24 > 0.0;
        if !needs_b && !needs_d {
            out.push(sig);
            continue;
        }
        let qv24 = bars_by_sym
            .get(&sig.symbol)
            .map(|b| closed_qv24_usd(b, bar_ts))
            .unwrap_or(0.0);
        let snap = fetch_symbol_oi_snapshot(http, base, &sig.symbol, bar_close_ms, qv24).await;
        if snap.is_none() {
            state.log_event(
                ts_ms,
                "WARN",
                &sig.symbol,
                &sig.sleeve,
                format!("[{}] {} 无法取得币安 OI 历史，按安全默认放行/1.0x 执行", sig.sleeve, sig.symbol),
            );
            out.push(sig);
            continue;
        }
        match apply_oi_filter_and_scale(&state.config, &mut sig, snap.as_ref()) {
            Ok(Some(msg)) => {
                state.log_event(ts_ms, "INFO", &sig.symbol, &sig.sleeve, msg);
                out.push(sig);
            }
            Ok(None) => out.push(sig),
            Err(_) => {
                state.funnel.d_oi_blocked += 1;
                state.log_event(
                    ts_ms,
                    "INFO",
                    &sig.symbol,
                    &sig.sleeve,
                    format!(
                        "[D] 过滤 {} 实盘开仓：存量 OI/24h成交额 ({:.3}) < {:.2}（低存量伪突破）",
                        sig.symbol,
                        snap.as_ref().and_then(|s| s.oi_to_vol24).unwrap_or(0.0),
                        state.config.d_min_oi_to_vol24
                    ),
                );
            }
        }
    }
    out
}

pub(super) async fn step_live_hourly(
    state: &mut LimitOcoState,
    http: &reqwest::Client,
    base: &str,
    latest_closed_bar_ts: i64,
    bars_by_sym: &HashMap<String, Vec<Bar1h>>,
    funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
    asset_class_by_sym: &HashMap<String, String>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    peer_blocked: &HashSet<String>,
    now: i64,
) -> Result<()> {
    let binance = build_live_client(http, base)?;
    let acct = reconcile_live(state, &binance, asset_class_by_sym, filters, mark_prices, now, true).await?;

    const LIVE_SIGNAL_WINDOW_MS: i64 = 10 * 60_000;
    let is_new_bar = latest_closed_bar_ts > state.last_bar_ms;
    if is_new_bar {
        let d_exits = state.evaluate_live_sleeve_d_exits(latest_closed_bar_ts, bars_by_sym);
        if !d_exits.is_empty() {
            execute_live_sleeve_d_exits(state, &binance, d_exits, filters, mark_prices, now).await;
        }
    }
    let age_since_close = now - (latest_closed_bar_ts + HOUR_MS);
    let was_cold = state.last_bar_ms == 0;
    let allow_new = state.config.running && is_new_bar && age_since_close <= LIVE_SIGNAL_WINDOW_MS;

    let signals = state.scan_closed_bar_signals(
        latest_closed_bar_ts,
        bars_by_sym,
        funding_by_sym,
        asset_class_by_sym,
        allow_new,
    );
    let signals = if !signals.is_empty() {
        apply_live_oi_rules(state, http, base, latest_closed_bar_ts, bars_by_sym, signals, now).await
    } else {
        signals
    };
    state.last_bar_ms = latest_closed_bar_ts;

    if was_cold && !allow_new {
        let mins = (age_since_close / 60_000).max(1);
        state.log_event(
            now,
            "INIT",
            "",
            "",
            format!(
                "实盘行情与 Top-{} 已同步（距上根整点收盘 {} 分钟，等待下根整点挂新单）",
                state.universe.liquid_count, mins
            ),
        );
    } else if !signals.is_empty() {
        submit_live_signals(state, &binance, &acct, signals, peer_blocked, filters, mark_prices, now).await;
    }

    Ok(())
}

pub(super) async fn step_live_intrabar(
    state: &mut LimitOcoState,
    http: &reqwest::Client,
    base: &str,
    asset_class_by_sym: &HashMap<String, String>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    now: i64,
) -> Result<()> {
    let binance = build_live_client(http, base)?;
    let _ = reconcile_live(state, &binance, asset_class_by_sym, filters, mark_prices, now, false).await?;
    Ok(())
}

/// Emergency flatten: pause engine, cancel all resting orders, and close all open positions.
pub async fn flatten_all(state: &mut LimitOcoState, state_path: &std::path::Path) -> Result<String> {
    let now = super::now_ms();
    state.config.running = false;
    state.running = false;
    state.status_text = "已平仓并暂停".into();

    if state.config.mode != "live" {
        let n_pend = state.pending.len();
        state.pending.clear();
        let syms: Vec<String> = state.positions.keys().cloned().collect();
        let n_pos = syms.len();
        for sym in syms {
            if let Some(pos) = state.positions.remove(&sym) {
                let px = pos.mark_px;
                let rem_pnl = pos.qty * if pos.side == 1 { px - pos.entry_px } else { pos.entry_px - px };
                let rem_fee = pos.qty * px * state.config.time_exit_cost;
                let (c_px, c_fee, c_pnl) = LimitOcoState::combine_exit_with_partial(&pos, px, rem_fee, rem_pnl);
                state.record_closed_trade(now, &pos, c_px, c_fee, c_pnl, "FLATTEN");
            }
        }
        state.recompute_stats(&HashMap::new(), now, true);
        let _ = state.save(state_path);
        return Ok(format!("影子模式已撤销 {n_pend} 笔挂单并平掉 {n_pos} 个持仓"));
    }

    let http = build_binance_http(&state.config.proxy_url)?;
    let base = fapi_base();
    let binance = build_live_client(&http, &base)?;
    let _ = binance.sync_time().await?;
    let cache = super::feed::MarketDataCache::load(&state_path.with_file_name("limitoco_kline_cache.json"));

    let mut canceled = 0usize;
    let mut closed = 0usize;

    // 1. Cancel all `stars_` / legacy `starsq_` standard & algo open orders on Binance
    if let Ok(orders) = binance.fetch_open_orders(None).await {
        for o in orders {
            if o.client_order_id.starts_with(CLIENT_OID_PREFIX)
                || o.client_order_id.starts_with("starsq_")
                || state.pending.contains_key(&o.symbol)
                || state.positions.contains_key(&o.symbol)
            {
                if binance.cancel_order(&o.symbol, o.order_id).await.unwrap_or(false) {
                    canceled += 1;
                }
            }
        }
    }
    if let Ok(algos) = binance.fetch_open_algo_orders(None).await {
        for o in algos {
            if o.client_order_id.starts_with(CLIENT_OID_PREFIX)
                || o.client_order_id.starts_with("starsq_")
                || state.positions.contains_key(&o.symbol)
            {
                if binance.cancel_algo_order(o.order_id).await.unwrap_or(false) {
                    canceled += 1;
                }
            }
        }
    }
    state.pending.clear();

    // 2. Market close all tracked live positions
    let acct = binance.fetch_account().await?;
    let syms: Vec<String> = state.positions.keys().cloned().collect();
    for sym in syms {
        let Some(pos) = state.positions.remove(&sym) else { continue };
        let live_amt = acct.positions.get(&sym).map(|p| p.position_amt).unwrap_or(0.0);
        if live_amt.abs() > 1e-12 {
            let flt = cache.filters.get(&sym).cloned().unwrap_or_default();
            let (_, qty_str) = round_qty_floor(live_amt.abs(), &flt);
            let oid = make_client_oid("fl", &pos.sleeve, &sym, now);
            let side: i8 = if live_amt > 0.0 { 1 } else { -1 };
            if let Ok(o) = binance.place_market_close(&sym, side, &qty_str, &oid).await {
                let ex_px = if o.avg_price > 0.0 { o.avg_price } else { pos.mark_px };
                let rem_pnl = live_amt.abs() * if side == 1 { ex_px - pos.entry_px } else { pos.entry_px - ex_px };
                let rem_fee = live_amt.abs() * ex_px * state.config.time_exit_cost;
                let mut pos_for_rec = pos;
                pos_for_rec.qty = live_amt.abs();
                let (c_px, c_fee, c_pnl) = LimitOcoState::combine_exit_with_partial(&pos_for_rec, ex_px, rem_fee, rem_pnl);
                state.record_closed_trade(now, &pos_for_rec, c_px, c_fee, c_pnl, "FLATTEN");
                closed += 1;
            }
        }
    }

    state.log_event(now, "FLATTEN", "", "", format!("紧急平仓完成：撤销 {canceled} 笔挂单，市价平掉 {closed} 个实盘仓位"));
    let _ = state.save(state_path);
    Ok(format!("实盘已撤销 {canceled} 笔挂单并平掉 {closed} 个仓位，引擎已暂停"))
}
