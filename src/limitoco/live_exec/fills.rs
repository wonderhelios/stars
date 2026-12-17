//! Pure fill aggregation, exit classification, funding cashflow sync, TP1 accounting, and manual-trade repair.

use crate::limitoco::binance::{
    round_price, round_qty_floor, BinanceAccountSummary, BinanceClient, BinanceTradeFill,
    RoundMode, SymbolFilter,
};
use crate::limitoco::{LimitOcoState, OpenPosition, HOUR_MS};
use std::collections::{HashMap, HashSet};

/// Pure Binance USD-M Futures VIP0 Taker fee rate (5bp) used for live-mode fee estimation /
/// fallback. Live execution prices already embed real slippage, so live accounting must NOT
/// reuse backtest `sl_cost` (10bp) or `time_exit_cost` (8bp) which bake in synthetic slippage.
pub(in crate::limitoco) const LIVE_TAKER_FEE: f64 = 0.0005;

/// Convert a single Binance `userTrades` fill's commission into USDT.
/// - `"USDT"` commissions are used verbatim.
/// - `"BNB"` commissions (when BNB fee discount is enabled) are converted via live `BNBUSDT` mark price.
/// - Any other asset (or missing BNB price) falls back to `notional * fallback_fee_rate`.
pub(in crate::limitoco) fn fill_commission_usd(
    f: &BinanceTradeFill,
    fallback_fee_rate: f64,
    bnb_mark_px: Option<f64>,
) -> f64 {
    if f.commission_asset.eq_ignore_ascii_case("USDT") {
        f.commission
    } else if f.commission_asset.eq_ignore_ascii_case("BNB") {
        if let Some(bnb_px) = bnb_mark_px.filter(|&p| p > 0.0) {
            if f.commission > 0.0 {
                return f.commission * bnb_px;
            }
        }
        f.price * f.qty * fallback_fee_rate
    } else {
        f.price * f.qty * fallback_fee_rate
    }
}

/// Returns `true` when a tracked position was just promoted from a pending order during Step 1
/// of the current reconciliation tick, so Step 2 must NOT compare it against the pre-Step-1
/// account snapshot (which can still report `positionAmt == 0` and falsely trigger `MANUAL` close
/// + cancel the brand-new SL/TP brackets).
pub(in crate::limitoco) fn should_skip_stale_position_reconcile(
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
pub(in crate::limitoco) fn apply_repaired_manual_trade(
    state: &mut LimitOcoState,
    idx: usize,
    closing: &[BinanceTradeFill],
    funding_usd: f64,
) -> Option<(String, f64, f64, f64, f64)> {
    if closing.is_empty() || idx >= state.trades.len() {
        return None;
    }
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
        .map(|f| fill_commission_usd(f, LIVE_TAKER_FEE, None))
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
pub(super) async fn repair_zero_duration_manual_trades(
    state: &mut LimitOcoState,
    binance: &BinanceClient,
    acct: &BinanceAccountSummary,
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
pub(in crate::limitoco) fn split_ladder_qtys(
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
pub(in crate::limitoco) fn classify_live_exit_reason(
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

/// Determine the final exit reason when a live Sleeve D EMA-trailing position has closed to flat.
/// Unlike Sleeve A's full-exit ladder, neither TP1 nor TP2 closes 100% of a Sleeve D position.
pub(in crate::limitoco) fn classify_d_live_exit_reason(
    tp1_filled_before: bool,
    tp1_filled_now: bool,
    tp2_filled_before: bool,
    tp2_filled_now: bool,
    sl_triggered_now: bool,
) -> &'static str {
    let tp1_done = tp1_filled_before || tp1_filled_now;
    let tp2_done = tp2_filled_before || tp2_filled_now;
    match (sl_triggered_now, tp1_done, tp2_done) {
        (true, true, true) => "TP1+TP2+SL",
        (true, true, false) => "TP1+SL",
        (true, false, true) => "TP2+SL",
        (true, false, false) => "SL",
        (false, true, true) => "TP1+TP2+MANUAL",
        (false, true, false) => "TP1+MANUAL",
        (false, false, true) => "TP2+MANUAL",
        (false, false, false) => "MANUAL",
    }
}

/// Record a confirmed live TP1 tranche fill on an open ladder or Sleeve D position (idempotent).
pub(in crate::limitoco) fn mark_live_tp1_filled(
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
    let prev_q = pos.tp1_filled_qty.max(0.0);
    let new_q = prev_q + qty;
    pos.tp1_filled = true;
    pos.tp1_fill_px = if new_q > 1e-12 {
        (prev_q * pos.tp1_fill_px + qty * px) / new_q
    } else {
        px
    };
    pos.tp1_filled_qty = new_q;
    pos.partial_realized_pnl += pnl1;
    pos.partial_exit_fee += fee1;
    pos.tp_order_id = None;
    state.total_fees += fee1;

    let orig = pos.effective_orig_qty().max(1e-12);
    let side_cn = if pos.side == 1 { "做多" } else { "做空" };
    let net1 = pnl1 - fee1;
    let r1 = net1 / pos.risk_usd.max(1e-9);
    let tail_desc = if pos.is_ema_trailing() {
        if pos.has_d_partial_tp2() && !pos.tp2_filled {
            format!(
                "余仓继续冲刺 TP2 {:.6} / EMA{} 追踪出场（原硬止损保持不变）",
                pos.tp2_px, pos.ema_exit_period
            )
        } else {
            format!("余仓继续由 EMA{} 追踪出场（原硬止损保持不变）", pos.ema_exit_period)
        }
    } else {
        format!("余仓保留冲刺 TP2 {:.6}", pos.tp2_px)
    };
    state.log_event(
        ts_ms,
        "TP1",
        &pos.symbol,
        &pos.sleeve,
        format!(
            "[{}] {} 实盘{} TP1 成交 {:.0}% @ {:.6} · 落袋 {:+.2} USDT ({:+.2}R)，{}",
            pos.sleeve,
            pos.symbol,
            side_cn,
            (qty / orig) * 100.0,
            px,
            net1,
            r1,
            tail_desc
        ),
    );
}

/// Record a confirmed live Sleeve D pure partial TP2 tranche fill (V3.6.2, idempotent).
/// Leaves the remaining EMA-trailing tail + untouched `closePosition=true` Algo SL intact.
pub(in crate::limitoco) fn mark_live_d_tp2_filled(
    state: &mut LimitOcoState,
    pos: &mut OpenPosition,
    fill_px: f64,
    fill_qty: f64,
    ts_ms: i64,
) {
    if pos.tp2_filled {
        return;
    }
    let px = if fill_px > 0.0 { fill_px } else { pos.tp2_px };
    let qty = if fill_qty > 0.0 { fill_qty } else { pos.tp2_qty };
    let pnl2 = qty * if pos.side == 1 { px - pos.entry_px } else { pos.entry_px - px };
    let fee2 = qty * px * state.config.maker_fee;
    let prev_q = pos.tp1_filled_qty.max(0.0);
    let new_q = prev_q + qty;
    pos.tp2_filled = true;
    pos.tp1_fill_px = if new_q > 1e-12 {
        (prev_q * pos.tp1_fill_px + qty * px) / new_q
    } else {
        px
    };
    pos.tp1_filled_qty = new_q;
    pos.partial_realized_pnl += pnl2;
    pos.partial_exit_fee += fee2;
    pos.tp2_order_id = None;
    state.total_fees += fee2;

    let orig = pos.effective_orig_qty().max(1e-12);
    let side_cn = if pos.side == 1 { "做多" } else { "做空" };
    let net2 = pnl2 - fee2;
    let r2 = net2 / pos.risk_usd.max(1e-9);
    state.log_event(
        ts_ms,
        "TP2",
        &pos.symbol,
        &pos.sleeve,
        format!(
            "[{}] {} 实盘{} TP2 成交 {:.0}% @ {:.6} · 落袋 {:+.2} USDT ({:+.2}R)，余仓继续由 EMA{} 追踪出场（原硬止损保持不变）",
            pos.sleeve,
            pos.symbol,
            side_cn,
            (qty / orig) * 100.0,
            px,
            net2,
            r2,
            pos.ema_exit_period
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


/// Pure aggregation of realized PnL, fee (with scenario-specific non-USDT fallback rate), and VWAP exit price
/// across selected closing `userTrades` fills.
/// Requires `filled_qty >= expected_orig_qty * 0.98` (when `expected_orig_qty > 0`) so a partial/delayed
/// exchange `userTrades` response NEVER overwrites the full combined (TP1 + remainder) accounting.
pub(in crate::limitoco) struct ClosingFillsSummary {
    pub pnl_gross: f64,
    pub exit_fee: f64,
    pub vwap_px: Option<f64>,
}

pub(in crate::limitoco) fn aggregate_closing_fills(
    closing: &[BinanceTradeFill],
    expected_orig_qty: f64,
    fallback_fee_rate: f64,
    bnb_mark_px: Option<f64>,
) -> Option<ClosingFillsSummary> {
    if closing.is_empty() {
        return None;
    }
    let filled_qty: f64 = closing.iter().map(|f| f.qty.max(0.0)).sum();
    if expected_orig_qty > 0.0 && filled_qty + 1e-12 < expected_orig_qty * 0.98 {
        return None;
    }
    let pnl_gross = closing.iter().map(|f| f.realized_pnl).sum();
    let exit_fee = closing
        .iter()
        .map(|f| fill_commission_usd(f, fallback_fee_rate, bnb_mark_px))
        .sum();
    Some(ClosingFillsSummary {
        pnl_gross,
        exit_fee,
        vwap_px: closing_fills_vwap(closing),
    })
}

/// Pure delta computation for settled funding cashflows strictly after `last_fund_ts` up to `ts_ms + 60s`.
pub(super) fn funding_delta(events: &[(i64, f64)], last_fund_ts: i64, ts_ms: i64) -> Option<(f64, i64)> {
    let mut f_add = 0.0;
    let mut max_ft = last_fund_ts;
    for &(ft, inc) in events {
        if ft > last_fund_ts && ft <= ts_ms + 60_000 {
            f_add += inc;
            if ft > max_ft {
                max_ft = ft;
            }
        }
    }
    if f_add.abs() > 0.0 {
        Some((f_add, max_ft))
    } else {
        None
    }
}

/// Fetch and apply newly settled funding cashflows for an open or closing live position.
pub(super) async fn sync_position_funding(
    binance: &BinanceClient,
    state: &mut LimitOcoState,
    pos: &mut OpenPosition,
    sym: &str,
    ts_ms: i64,
) {
    if let Ok(fin) = binance.fetch_funding_income(sym, pos.last_fund_ts + 1).await {
        if let Some((f_add, max_ft)) = funding_delta(&fin, pos.last_fund_ts, ts_ms) {
            pos.funding_usd += f_add;
            state.total_funding += f_add;
            pos.last_fund_ts = max_ft;
        }
    }
}
