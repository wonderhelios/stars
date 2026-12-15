//! Live closed-bar exits (Sleeve D EMA/TIME exits and V3.5 Sleeve B BTC-3h surge evacuations).

use super::fills::{aggregate_closing_fills, select_closing_fills_for_qty, sync_position_funding, LIVE_TAKER_FEE};
use crate::limitoco::binance::{make_client_oid, round_price, round_qty_floor, BinanceClient, RoundMode, SymbolFilter};
use crate::limitoco::LimitOcoState;
use std::collections::HashMap;

/// Execute live closed-bar exits returned by `evaluate_live_closed_bar_exits` (both long & short safe).
pub(super) async fn execute_live_closed_bar_exits(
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
        if let Some(tp_id) = pos.tp_order_id {
            let _ = binance.cancel_order(&sym, tp_id).await;
        }
        if let Some(tp2_id) = pos.tp2_order_id {
            let _ = binance.cancel_order(&sym, tp2_id).await;
        }
        let (_, qty_str) = round_qty_floor(pos.qty, &flt);
        let oid = make_client_oid("ex", &pos.sleeve, &sym, ts_ms);
        match binance.place_market_close(&sym, pos.side, &qty_str, &oid).await {
            Ok(o) => {
                // Sync any final settled funding cashflows before recording the closed trade
                sync_position_funding(binance, state, &mut pos, &sym, ts_ms).await;
                let rem_px = if o.avg_price > 0.0 {
                    o.avg_price
                } else {
                    mark_prices.get(&sym).copied().unwrap_or(pos.mark_px)
                };
                let rem_pnl = pos.qty * (pos.side as f64) * (rem_px - pos.entry_px);
                let rem_fee = pos.qty * rem_px * LIVE_TAKER_FEE;
                let (mut exit_px, mut exit_fee, mut pnl_gross) =
                    LimitOcoState::combine_exit_with_partial(&pos, rem_px, rem_fee, rem_pnl);
                let bnb_mark_px = mark_prices.get("BNBUSDT").copied();
                if let Ok(fills) = binance.fetch_recent_trades(&sym, pos.entry_ts.saturating_sub(60_000)).await {
                    let closing = select_closing_fills_for_qty(
                        &fills,
                        pos.entry_ts.saturating_sub(15_000),
                        pos.effective_orig_qty(),
                    );
                    if let Some(summary) = aggregate_closing_fills(&closing, pos.effective_orig_qty(), LIVE_TAKER_FEE, bnb_mark_px) {
                        pnl_gross = summary.pnl_gross;
                        exit_fee = summary.exit_fee;
                        if let Some(vwap) = summary.vwap_px {
                            exit_px = vwap;
                        }
                    }
                }
                let final_reason = if pos.tp1_filled {
                    format!("TP1+{reason}")
                } else {
                    reason
                };
                state.record_closed_trade(ts_ms, &pos, exit_px, exit_fee, pnl_gross, &final_reason);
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
                if !pos.tp1_filled {
                    pos.tp_order_id = None;
                }
                pos.tp2_order_id = None;
                state.positions.insert(sym, pos);
            }
        }
    }
}

