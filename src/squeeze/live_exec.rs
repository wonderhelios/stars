//! Binance USD-M Futures live execution orchestrator for the Negative-Funding Short-Squeeze strategy.
//!
//! Coexists safely inside the SAME Binance One-Way USD-M Futures account alongside Limit-OCO:
//! 1. Uses a strictly distinct client order ID prefix `starsq_` (never collides with Limit-OCO `stars_`).
//! 2. Enforces cross-engine symbol mutex (`peer_blocked`) + Binance open-position defense-in-depth
//!    so Squeeze NEVER opens a symbol owned or pending in Limit-OCO (or held manually).
//! 3. Immediately arms Binance Algo `STOP_MARKET closePosition=true` right after market entry,
//!    with fail-safe emergency close if SL placement fails (never holds a naked live position).
//! 4. `flatten_all_live` ONLY cancels `starsq_` orders and closes Squeeze's own tracked positions.

use super::engine::{snap_hour, SqueezeCandidate};
use super::types::{SqueezePosition, SqueezeState};
use crate::limitoco::binance::{
    make_client_oid_with_prefix, round_price, round_qty_floor, BinanceAccountSummary,
    BinanceClient, BinanceCredentials, BinanceOrder, RoundMode, SymbolFilter,
    SQUEEZE_CLIENT_OID_PREFIX,
};
use crate::limitoco::feed::{build_binance_http, fapi_base, MarketDataCache};
use crate::limitoco::live_exec::{
    closing_fills_vwap, is_algo_sl_triggered, live_target_leverage, select_closing_fills_for_qty,
};
use crate::limitoco::{now_ms, Bar1h, HOUR_MS};
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;
use tracing::warn;

fn sq_oid(kind: &str, symbol: &str, ts_ms: i64) -> String {
    make_client_oid_with_prefix(SQUEEZE_CLIENT_OID_PREFIX, kind, "sq", symbol, ts_ms)
}

fn build_live_client(http: &reqwest::Client, base: &str) -> Result<BinanceClient> {
    let creds = BinanceCredentials::from_env()
        .ok_or_else(|| anyhow::anyhow!("未配置币安 API 密钥（请设置环境变量 BINANCE_API_KEY 与 BINANCE_API_SECRET）"))?;
    Ok(BinanceClient::new(http.clone(), base.to_string(), creds))
}

/// Reconcile real Binance account equity, open Squeeze positions, Algo SL triggers/self-healing,
/// settled funding income, and pure-strategy equity curve.
async fn reconcile_live(
    state: &mut SqueezeState,
    binance: &BinanceClient,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    ts_ms: i64,
    record_history: bool,
) -> Result<BinanceAccountSummary> {
    state.roll_daily_breaker(ts_ms);
    let _ = binance.sync_time().await?;

    if record_history && binance.is_dual_side_position().await? {
        state.config.running = false;
        state.running = false;
        bail!("币安账户处于双向持仓模式 (Hedge)，已自动暂停轧空实盘，请切换为单向持仓 (One-Way)");
    }

    let acct = binance.fetch_account().await?;

    // Per-symbol Algo order lookup (1w per tracked Squeeze position instead of 40w global scan)
    let mut open_algo_orders: Vec<BinanceOrder> = Vec::new();
    for sym in state.positions.keys() {
        if let Ok(mut list) = binance.fetch_open_algo_orders(Some(sym)).await {
            open_algo_orders.append(&mut list);
        }
    }
    let open_algo_by_id: HashMap<i64, &BinanceOrder> = open_algo_orders
        .iter()
        .map(|o| (o.order_id, o))
        .collect();

    let live_eq = acct.total_margin_balance;
    if state.trades.is_empty() && state.positions.is_empty() && state.history.len() <= 1 && live_eq > 0.0 {
        state.capital = live_eq;
        state.peak_equity = live_eq;
        state.history = vec![(ts_ms, (live_eq * 100.0).round() / 100.0, 0.0)];
    }
    state.cash = acct.total_wallet_balance;
    state.available_balance = acct.available_balance;
    state.last_live_sync_ms = ts_ms;

    let pos_syms: Vec<String> = state.positions.keys().cloned().collect();
    for sym in pos_syms {
        let Some(mut pos) = state.positions.remove(&sym) else {
            continue;
        };
        let flt = filters.get(&sym).cloned().unwrap_or_default();
        let live_pos = acct.positions.get(&sym);
        let live_amt = live_pos.map(|p| p.position_amt).unwrap_or(0.0);

        if live_amt.abs() < flt.step_size * 0.5 {
            // Confirm whether Binance Algo SL triggered before classifying as MANUAL
            let mut exit_px = mark_prices.get(&sym).copied().unwrap_or(pos.mark_px);
            let mut sl_triggered_now = false;
            let mut sl_still_open = false;

            if let Some(sl_id) = pos.sl_order_id {
                if let Ok(mut o) = binance.query_algo_order(sl_id).await {
                    if is_algo_sl_triggered(&o.status) {
                        sl_triggered_now = true;
                        if o.avg_price > 0.0 {
                            exit_px = o.avg_price;
                        }
                    } else if o.status == "NEW" || o.status == "WORKING" {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        if let Ok(o2) = binance.query_algo_order(sl_id).await {
                            o = o2;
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

            let exit_reason = if sl_triggered_now { "SL" } else { "MANUAL" };

            // Defense-in-depth: re-fetch account snapshot before cancelling SL on MANUAL
            if exit_reason == "MANUAL" {
                match binance.fetch_account().await {
                    Ok(fresh_acct) => {
                        if let Some(fresh_lp) = fresh_acct.positions.get(&sym) {
                            if fresh_lp.position_amt.abs() >= flt.step_size * 0.5 {
                                pos.qty = fresh_lp.position_amt.abs();
                                if fresh_lp.entry_price > 0.0 {
                                    pos.entry_px = fresh_lp.entry_price;
                                }
                                state.positions.insert(sym, pos);
                                continue;
                            }
                        }
                    }
                    Err(e) => {
                        warn!("轧空实盘复核 {sym} 持仓归零前拉取账户失败，保留持仓与止损单: {e}");
                        state.positions.insert(sym, pos);
                        continue;
                    }
                }
            }

            if sl_still_open {
                if let Some(sl_id) = pos.sl_order_id {
                    let _ = binance.cancel_algo_order(sl_id).await;
                }
            }

            // Final settled funding sync
            if let Ok(fin) = binance.fetch_funding_income(&sym, pos.last_fund_ts + 1).await {
                let mut f_add = 0.0;
                let mut max_ft = pos.last_fund_ts;
                for (ft, inc) in fin {
                    if ft > pos.last_fund_ts && ft <= ts_ms + 60_000 {
                        f_add += inc;
                        if ft > max_ft {
                            max_ft = ft;
                        }
                    }
                }
                if f_add.abs() > 0.0 {
                    pos.funding_usd += f_add;
                    state.total_funding += f_add;
                    pos.last_fund_ts = max_ft;
                }
            }

            let mut pnl_gross = pos.qty * (exit_px - pos.entry_px);
            let mut exit_fee = pos.qty * exit_px * (state.config.sl_cost_bps / 10_000.0);
            if let Ok(fills) = binance
                .fetch_recent_trades(&sym, pos.entry_ts.saturating_sub(60_000))
                .await
            {
                let closing = select_closing_fills_for_qty(
                    &fills,
                    pos.entry_ts.saturating_sub(15_000),
                    pos.qty,
                );
                if !closing.is_empty() {
                    pnl_gross = closing.iter().map(|f| f.realized_pnl).sum();
                    exit_fee = closing
                        .iter()
                        .map(|f| {
                            if f.commission_asset.eq_ignore_ascii_case("USDT") {
                                f.commission
                            } else {
                                f.price * f.qty * (state.config.sl_cost_bps / 10_000.0)
                            }
                        })
                        .sum();
                    if let Some(vwap) = closing_fills_vwap(&closing) {
                        exit_px = vwap;
                    }
                }
            }

            state.record_closed_trade_exact(ts_ms, &pos, exit_px, pnl_gross, exit_fee, exit_reason);
            continue;
        }

        // Still open on Binance: hourly funding sync + qty/entry sync + SL self-healing
        if record_history && ts_ms - pos.last_fund_ts >= HOUR_MS {
            if let Ok(fin) = binance.fetch_funding_income(&sym, pos.last_fund_ts + 1).await {
                let mut f_add = 0.0;
                let mut max_ft = pos.last_fund_ts;
                for (ft, inc) in fin {
                    if ft > pos.last_fund_ts && ft <= ts_ms + 60_000 {
                        f_add += inc;
                        if ft > max_ft {
                            max_ft = ft;
                        }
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
        }
        pos.hold_hours = ((ts_ms - pos.entry_ts) / HOUR_MS).max(0);
        pos.hold_bars = pos.hold_hours as usize;

        // Self-heal missing Algo SL order
        let has_sl = pos
            .sl_order_id
            .map(|id| open_algo_by_id.contains_key(&id))
            .unwrap_or(false);
        if !has_sl {
            let (_, sl_str) = round_price(pos.sl_px, &flt, RoundMode::Nearest);
            let sl_oid = sq_oid("sl", &sym, ts_ms);
            if let Ok(o) = binance.place_stop_market_close(&sym, 1, &sl_str, &sl_oid).await {
                pos.sl_order_id = Some(o.order_id);
                state.log_event(
                    ts_ms,
                    "INFO",
                    &sym,
                    format!("[轧空实盘] {sym} 自动补挂硬止损单 @ {sl_str}"),
                );
            }
        }

        state.positions.insert(sym, pos);
    }

    if !state.pure_strategy_curve {
        state.rebuild_pure_strategy_curve();
    }
    state.recompute_stats(mark_prices, ts_ms, false);
    state.equity = live_eq;
    state.gross_leverage = if live_eq > 0.0 {
        state.gross_notional / live_eq
    } else {
        0.0
    };
    let strat_eq = state.strategy_equity();
    if strat_eq > 0.0 {
        state.record_history_point(ts_ms, strat_eq, state.gross_leverage);
    }

    Ok(acct)
}

async fn execute_live_exits(
    state: &mut SqueezeState,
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
        let coid = sq_oid("ex", &sym, ts_ms);
        match binance.place_market_close(&sym, 1, &qty_str, &coid).await {
            Ok(ord) => {
                // Final funding sync
                if let Ok(fin) = binance.fetch_funding_income(&sym, pos.last_fund_ts + 1).await {
                    let mut f_add = 0.0;
                    for (ft, inc) in fin {
                        if ft > pos.last_fund_ts && ft <= ts_ms + 60_000 {
                            f_add += inc;
                        }
                    }
                    if f_add.abs() > 0.0 {
                        pos.funding_usd += f_add;
                        state.total_funding += f_add;
                    }
                }
                let exit_px = if ord.avg_price > 0.0 {
                    ord.avg_price
                } else {
                    mark_prices.get(&sym).copied().unwrap_or(pos.mark_px)
                };
                let pnl_p = pos.qty * (exit_px - pos.entry_px);
                let fee = pos.qty * exit_px * (state.config.exit_cost_bps / 10_000.0);
                state.record_closed_trade_exact(ts_ms, &pos, exit_px, pnl_p, fee, &reason);
            }
            Err(e) => {
                state.log_event(
                    ts_ms,
                    "ERROR",
                    &sym,
                    format!("[轧空实盘] {sym} {reason} 市价平仓失败（保留仓位待重试）: {e}"),
                );
                // Re-arm SL so position is never left naked
                let (_, sl_str) = round_price(pos.sl_px, &flt, RoundMode::Nearest);
                let sl_oid = sq_oid("sl", &sym, ts_ms + 1);
                if let Ok(o) = binance.place_stop_market_close(&sym, 1, &sl_str, &sl_oid).await {
                    pos.sl_order_id = Some(o.order_id);
                }
                state.positions.insert(sym, pos);
            }
        }
    }
}

async fn execute_live_entries(
    state: &mut SqueezeState,
    binance: &BinanceClient,
    acct: &BinanceAccountSummary,
    cands: Vec<SqueezeCandidate>,
    peer_blocked: &HashSet<String>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    bar_close_ts: i64,
    ts_ms: i64,
) {
    let live_eq = state.equity;
    if live_eq <= 0.0 {
        return;
    }
    let target_lev = live_target_leverage(state.config.max_total_gross_lev);
    let mut batch_notional = 0.0;

    for cand in cands {
        if state.positions.len() >= state.config.max_positions {
            break;
        }
        if state.positions.contains_key(&cand.sym) {
            continue;
        }
        if state.cooldowns.get(&cand.sym).copied().unwrap_or(0) > bar_close_ts {
            continue;
        }

        // Cross-engine symbol ownership lock (same-account One-Way safety)
        if peer_blocked.contains(&cand.sym) {
            state.log_event(
                ts_ms,
                "INFO",
                &cand.sym,
                format!(
                    "[轧空实盘] 同账户互斥跳过 {}：主策略 Limit-OCO 已持有或挂单占用该标的",
                    cand.sym
                ),
            );
            continue;
        }

        let Some(flt) = filters.get(&cand.sym) else {
            continue;
        };

        // Defense-in-depth: never enter if Binance already holds ANY live position on this symbol
        if let Some(lp) = acct.positions.get(&cand.sym) {
            if lp.position_amt.abs() >= flt.step_size * 0.5 {
                state.log_event(
                    ts_ms,
                    "INFO",
                    &cand.sym,
                    format!(
                        "[轧空实盘] 跳过 {}：币安账户已存在持仓 ({:.4})，避免单向持仓串仓",
                        cand.sym, lp.position_amt
                    ),
                );
                continue;
            }
        }

        let est_px = mark_prices
            .get(&cand.sym)
            .copied()
            .filter(|&v| v > 0.0)
            .unwrap_or(cand.close_px);
        let sl_px = est_px - state.config.sl_atr * cand.atr24;
        if sl_px <= 0.0 {
            state.funnel.sl_rejected += 1;
            continue;
        }
        let sl_pct = (est_px - sl_px) / est_px;
        if sl_pct < state.config.min_sl_pct || sl_pct > state.config.max_sl_pct {
            state.funnel.sl_rejected += 1;
            continue;
        }

        let eq_base = if state.config.compounding {
            live_eq
        } else {
            state.capital
        };
        if eq_base <= 0.0 {
            continue;
        }
        let target_risk = eq_base * state.config.risk_per_trade;
        let notional = (target_risk / sl_pct).min(eq_base * state.config.max_pos_lev);
        if state.gross_notional + batch_notional + notional > live_eq * state.config.max_total_gross_lev {
            continue;
        }

        let (qty, qty_str) = round_qty_floor(notional / est_px, flt);
        if qty < flt.min_qty || qty * est_px < flt.min_notional.max(20.0) {
            state.log_event(
                ts_ms,
                "INFO",
                &cand.sym,
                format!(
                    "[轧空实盘] {} 跳过：名义 ${:.1} 低于币安最小下单额",
                    cand.sym,
                    qty * est_px
                ),
            );
            continue;
        }

        if let Err(e) = binance.ensure_cross_and_leverage(&cand.sym, target_lev).await {
            state.log_event(
                ts_ms,
                "ERROR",
                &cand.sym,
                format!("[轧空实盘] {} 设置全仓/{}x 杠杆失败: {e}", cand.sym, target_lev),
            );
            continue;
        }

        let coid = sq_oid("e", &cand.sym, ts_ms);
        let ord = match binance.place_market_entry(&cand.sym, 1, &qty_str, &coid).await {
            Ok(o) => o,
            Err(e) => {
                state.log_event(
                    ts_ms,
                    "ERROR",
                    &cand.sym,
                    format!("[轧空实盘] {} 市价开多失败: {e}", cand.sym),
                );
                continue;
            }
        };

        let fill_px = if ord.avg_price > 0.0 { ord.avg_price } else { est_px };
        let fill_qty = if ord.executed_qty > 0.0 { ord.executed_qty } else { qty };
        let actual_sl_px = fill_px - state.config.sl_atr * cand.atr24;
        let actual_sl_pct = ((fill_px - actual_sl_px) / fill_px.max(1e-12)).max(0.003);
        let actual_notional = fill_qty * fill_px;
        let entry_fee = actual_notional * (state.config.entry_cost_bps / 10_000.0);
        let (_, sl_str) = round_price(actual_sl_px, flt, RoundMode::Nearest);
        let (_, fill_qty_str) = round_qty_floor(fill_qty, flt);

        // Immediately arm Binance Algo STOP_MARKET SL (fail-safe: emergency close if SL fails!)
        let sl_oid = sq_oid("sl", &cand.sym, ts_ms + 1);
        let sl_id = match binance
            .place_stop_market_close(&cand.sym, 1, &sl_str, &sl_oid)
            .await
        {
            Ok(o) => Some(o.order_id),
            Err(e) => {
                state.log_event(
                    ts_ms,
                    "ERROR",
                    &cand.sym,
                    format!(
                        "[轧空实盘] {} 开多后挂止损失败({e})，触发紧急市价平仓防裸奔",
                        cand.sym
                    ),
                );
                let em_oid = sq_oid("em", &cand.sym, ts_ms + 2);
                let em_ord = binance
                    .place_market_close(&cand.sym, 1, &fill_qty_str, &em_oid)
                    .await
                    .ok();
                let em_px = em_ord
                    .as_ref()
                    .map(|o| o.avg_price)
                    .filter(|&p| p > 0.0)
                    .unwrap_or(fill_px);
                let em_pnl = fill_qty * (em_px - fill_px);
                let em_fee = fill_qty * em_px * (state.config.sl_cost_bps / 10_000.0);
                let em_pos = SqueezePosition {
                    symbol: cand.sym.clone(),
                    side: 1,
                    entry_ts: ts_ms,
                    last_fund_ts: snap_hour(ts_ms),
                    entry_px: fill_px,
                    mark_px: em_px,
                    ema_exit_px: cand.ema_exit_px,
                    qty: fill_qty,
                    notional: actual_notional,
                    risk_usd: actual_notional * actual_sl_pct,
                    sl_px: actual_sl_px,
                    sl_pct: actual_sl_pct,
                    max_hold_hours: state.config.max_hold_hours,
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
                    reason: "EMERG".into(),
                    sl_order_id: None,
                    is_live: true,
                };
                state.total_fees += entry_fee;
                state.record_closed_trade_exact(ts_ms, &em_pos, em_px, em_pnl, em_fee, "EMERG");
                continue;
            }
        };

        batch_notional += actual_notional;
        state.total_fees += entry_fee;
        state.funnel.entered += 1;
        let reason = format!(
            "7d突破 · 量比{:.1}x · 费率{:+.2}bp ({}h结算)",
            cand.vol_ratio, cand.fr_bp, cand.interval_h
        );
        state.log_event(
            ts_ms,
            "ENTRY",
            &cand.sym,
            format!(
                "[轧空实盘多] {} 市价开多 @ {:.6} × {} · 名义 ${:.0} · SL {} (-{:.1}%) · {}",
                cand.sym,
                fill_px,
                fill_qty_str,
                actual_notional,
                sl_str,
                actual_sl_pct * 100.0,
                reason
            ),
        );
        state.positions.insert(
            cand.sym.clone(),
            SqueezePosition {
                symbol: cand.sym,
                side: 1,
                entry_ts: ts_ms,
                last_fund_ts: snap_hour(ts_ms),
                entry_px: fill_px,
                mark_px: fill_px,
                ema_exit_px: cand.ema_exit_px,
                qty: fill_qty,
                notional: actual_notional,
                risk_usd: actual_notional * actual_sl_pct,
                sl_px: actual_sl_px,
                sl_pct: actual_sl_pct,
                max_hold_hours: state.config.max_hold_hours,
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
                reason,
                sl_order_id: sl_id,
                is_live: true,
            },
        );
    }
}

pub(super) async fn step_live_hourly(
    state: &mut SqueezeState,
    http: &reqwest::Client,
    base: &str,
    latest_closed_bar_ts: i64,
    bars_by_sym: &HashMap<String, Vec<Bar1h>>,
    funding_by_sym: &HashMap<String, Vec<(i64, f64)>>,
    asset_classes: &HashMap<String, String>,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    peer_blocked: &HashSet<String>,
    now: i64,
) -> Result<()> {
    let binance = build_live_client(http, base)?;
    let acct = reconcile_live(state, &binance, filters, mark_prices, now, true).await?;

    const LIVE_SIGNAL_WINDOW_MS: i64 = 10 * 60_000;
    let is_new_bar = latest_closed_bar_ts > state.last_bar_ms;
    let age_since_close = now - (latest_closed_bar_ts + HOUR_MS);
    let was_cold = state.last_bar_ms == 0;
    let allow_new = state.config.running && is_new_bar && age_since_close <= LIVE_SIGNAL_WINDOW_MS;

    let (exits, cands) = state.scan_closed_bar_live(
        latest_closed_bar_ts,
        bars_by_sym,
        funding_by_sym,
        asset_classes,
        allow_new,
    );
    state.last_bar_ms = latest_closed_bar_ts;

    if !exits.is_empty() && is_new_bar {
        execute_live_exits(state, &binance, exits, filters, mark_prices, now).await;
    }

    if was_cold && !allow_new {
        let mins = (age_since_close / 60_000).max(1);
        state.log_event(
            now,
            "INIT",
            "",
            format!(
                "轧空实盘纯加密 Top-{} 已同步（负费率8h候选 {} 个 · 距上根整点收盘 {} 分钟，等待下根整点开新仓）",
                state.universe.liquid_count, state.universe.neg_funding_8h_count, mins
            ),
        );
    } else if !cands.is_empty() {
        execute_live_entries(
            state,
            &binance,
            &acct,
            cands,
            peer_blocked,
            filters,
            mark_prices,
            latest_closed_bar_ts + HOUR_MS,
            now,
        )
        .await;
    }

    state.recompute_stats(mark_prices, now, false);
    state.equity = acct.total_margin_balance;
    state.gross_leverage = if acct.total_margin_balance > 0.0 {
        state.gross_notional / acct.total_margin_balance
    } else {
        0.0
    };
    let strat_eq = state.strategy_equity();
    if strat_eq > 0.0 {
        state.record_history_point(now, strat_eq, state.gross_leverage);
    }
    Ok(())
}

pub(super) async fn step_live_intrabar(
    state: &mut SqueezeState,
    http: &reqwest::Client,
    base: &str,
    filters: &HashMap<String, SymbolFilter>,
    mark_prices: &HashMap<String, f64>,
    now: i64,
) -> Result<()> {
    let binance = build_live_client(http, base)?;
    let _ = reconcile_live(state, &binance, filters, mark_prices, now, false).await?;
    Ok(())
}

/// Safe isolated flatten: ONLY cancels `starsq_` orders and closes Squeeze's own tracked positions.
/// NEVER cancels Limit-OCO `stars_` orders or closes Limit-OCO positions!
pub async fn flatten_all_live(state: &mut SqueezeState, state_path: &Path) -> Result<String> {
    let now = now_ms();
    state.config.running = false;
    state.running = false;
    state.status_text = "已全平并暂停".into();

    if state.config.mode != "live" {
        let marks = crate::limitoco::fetch_live_marks_fast(&state.config.proxy_url)
            .await
            .unwrap_or_default();
        let closed = state.flatten_all(&marks, now);
        let _ = state.save(state_path);
        return Ok(format!("轧空影子已平仓 {closed} 笔并暂停"));
    }

    let http = build_binance_http(&state.config.proxy_url)?;
    let base = fapi_base();
    let binance = build_live_client(&http, &base)?;
    let _ = binance.sync_time().await?;
    let cache = MarketDataCache::load(&state_path.with_file_name("squeeze_kline_cache.json"));

    let mut canceled = 0usize;
    let mut closed = 0usize;

    // 1. Cancel ONLY `starsq_`-prefixed algo/standard orders belonging to Squeeze
    if let Ok(algos) = binance.fetch_open_algo_orders(None).await {
        for o in algos {
            if o.client_order_id.starts_with(SQUEEZE_CLIENT_OID_PREFIX)
                || state.positions.contains_key(&o.symbol)
            {
                if binance.cancel_algo_order(o.order_id).await.unwrap_or(false) {
                    canceled += 1;
                }
            }
        }
    }
    if let Ok(orders) = binance.fetch_open_orders(None).await {
        for o in orders {
            if o.client_order_id.starts_with(SQUEEZE_CLIENT_OID_PREFIX) {
                if binance.cancel_order(&o.symbol, o.order_id).await.unwrap_or(false) {
                    canceled += 1;
                }
            }
        }
    }

    // 2. Market close ONLY Squeeze's own tracked live positions
    let acct = binance.fetch_account().await?;
    let syms: Vec<String> = state.positions.keys().cloned().collect();
    for sym in syms {
        let Some(pos) = state.positions.remove(&sym) else {
            continue;
        };
        let live_amt = acct.positions.get(&sym).map(|p| p.position_amt).unwrap_or(0.0);
        if live_amt.abs() > 1e-12 {
            let flt = cache.filters.get(&sym).cloned().unwrap_or_default();
            let (_, qty_str) = round_qty_floor(live_amt.abs(), &flt);
            let oid = sq_oid("fl", &sym, now);
            if let Ok(o) = binance.place_market_close(&sym, 1, &qty_str, &oid).await {
                let ex_px = if o.avg_price > 0.0 { o.avg_price } else { pos.mark_px };
                let pnl_p = live_amt.abs() * (ex_px - pos.entry_px);
                let fee = live_amt.abs() * ex_px * (state.config.exit_cost_bps / 10_000.0);
                state.record_closed_trade_exact(now, &pos, ex_px, pnl_p, fee, "FLATTEN");
                closed += 1;
            }
        }
    }

    state.log_event(
        now,
        "FLATTEN",
        "",
        format!("轧空实盘紧急平仓完成：撤销 {canceled} 笔 starsq_ 止损单，市价平掉 {closed} 个轧空仓位（主策略仓位不受影响）"),
    );
    let _ = state.save(state_path);
    Ok(format!(
        "轧空实盘已撤销 {canceled} 笔止损单并平掉 {closed} 个仓位，引擎已暂停（不影响主策略）"
    ))
}
