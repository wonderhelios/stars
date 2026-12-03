//! HTTP handlers for the independent Negative-Funding Short-Squeeze shadow strategy.

use super::AppState;
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

pub(super) async fn squeeze_status(State(state): State<AppState>) -> Response {
    let mut snap = state.squeeze.lock().await.clone();

    // Refresh real-time mark prices (5s shared cache) whenever open positions exist
    if !snap.positions.is_empty() {
        let now = crate::limitoco::now_ms();
        let cached = {
            let g = state.live_marks.lock().await;
            if now - g.0 < 5_000 && !g.1.is_empty() {
                Some((g.0, g.1.clone()))
            } else {
                None
            }
        };
        let marks_opt = if let Some(hit) = cached {
            Some(hit)
        } else if let Ok(fresh) = crate::limitoco::fetch_live_marks_fast(&snap.config.proxy_url).await {
            if !fresh.is_empty() {
                let mut g = state.live_marks.lock().await;
                *g = (now, fresh.clone());
                Some((now, fresh))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((m_ts, marks)) = marks_opt {
            snap.recompute_stats(&marks, m_ts, false);
            snap.record_history_point(m_ts, snap.equity, snap.gross_leverage);
            snap.last_update = snap.last_update.max(m_ts);
        }
    }

    Json(snap).into_response()
}

pub(super) async fn squeeze_config_get(State(state): State<AppState>) -> Response {
    let cfg = state.squeeze.lock().await.config.clone();
    Json(json!({
        "ok": true,
        "config": cfg,
        "tier_presets": crate::squeeze::squeeze_tier_presets(),
    }))
    .into_response()
}

#[derive(serde::Deserialize)]
pub(super) struct SqueezeConfigBody {
    running: Option<bool>,
    capital: Option<f64>,
    risk_tier: Option<String>,
    risk_per_trade: Option<f64>,
    max_pos_lev: Option<f64>,
    max_total_gross_lev: Option<f64>,
    compounding: Option<bool>,
    max_positions: Option<usize>,
    top_n_liquid: Option<usize>,
    min_daily_vol_usd: Option<f64>,
    min_bar_qv_usd: Option<f64>,
    vol_mult: Option<f64>,
    max_funding_bp: Option<f64>,
    only_8h_funding: Option<bool>,
    req_above_e168: Option<bool>,
    sl_atr: Option<f64>,
    min_sl_pct: Option<f64>,
    max_sl_pct: Option<f64>,
    ema_exit_period: Option<usize>,
    ema_min_hold: Option<usize>,
    max_hold_hours: Option<usize>,
    cooldown_hours: Option<i64>,
    daily_loss_limit_r: Option<f64>,
    entry_cost_bps: Option<f64>,
    sl_cost_bps: Option<f64>,
    exit_cost_bps: Option<f64>,
    proxy_url: Option<String>,
}

pub(super) async fn squeeze_config_save(
    State(state): State<AppState>,
    Json(body): Json<SqueezeConfigBody>,
) -> Response {
    let mut guard = state.squeeze.lock().await;
    let previous = guard.clone();
    let mut cfg = guard.config.clone();

    if let Some(ref tier) = body.risk_tier {
        cfg.apply_tier_preset(tier);
    }
    if let Some(v) = body.capital {
        if !v.is_finite() || v < 100.0 {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "初始本金须 >= 100 USDT"})),
            )
                .into_response();
        }
        cfg.capital = v;
    }
    if let Some(v) = body.risk_per_trade {
        if !v.is_finite() || v <= 0.0 {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "单笔风险比例无效"})),
            )
                .into_response();
        }
        cfg.risk_per_trade = v;
    }
    if let Some(v) = body.max_pos_lev {
        if !v.is_finite() || v <= 0.0 {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "单仓杠杆上限无效"})),
            )
                .into_response();
        }
        cfg.max_pos_lev = v;
    }
    if let Some(v) = body.max_total_gross_lev {
        if !v.is_finite() || v <= 0.0 {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "组合总杠杆上限无效"})),
            )
                .into_response();
        }
        cfg.max_total_gross_lev = v;
    }
    if let Some(v) = body.compounding { cfg.compounding = v; }
    if let Some(v) = body.max_positions { cfg.max_positions = v; }
    if let Some(v) = body.top_n_liquid { cfg.top_n_liquid = v; }
    if let Some(v) = body.min_daily_vol_usd { cfg.min_daily_vol_usd = v; }
    if let Some(v) = body.min_bar_qv_usd { cfg.min_bar_qv_usd = v; }
    if let Some(v) = body.vol_mult { cfg.vol_mult = v; }
    if let Some(v) = body.max_funding_bp { cfg.max_funding_bp = v; }
    if let Some(v) = body.only_8h_funding { cfg.only_8h_funding = v; }
    if let Some(v) = body.req_above_e168 { cfg.req_above_e168 = v; }
    if let Some(v) = body.sl_atr { cfg.sl_atr = v; }
    if let Some(v) = body.min_sl_pct { cfg.min_sl_pct = v; }
    if let Some(v) = body.max_sl_pct { cfg.max_sl_pct = v; }
    if let Some(v) = body.ema_exit_period { cfg.ema_exit_period = v; }
    if let Some(v) = body.ema_min_hold { cfg.ema_min_hold = v; }
    if let Some(v) = body.max_hold_hours { cfg.max_hold_hours = v; }
    if let Some(v) = body.cooldown_hours { cfg.cooldown_hours = v; }
    if let Some(v) = body.daily_loss_limit_r { cfg.daily_loss_limit_r = v; }
    if let Some(v) = body.entry_cost_bps { cfg.entry_cost_bps = v; }
    if let Some(v) = body.sl_cost_bps { cfg.sl_cost_bps = v; }
    if let Some(v) = body.exit_cost_bps { cfg.exit_cost_bps = v; }
    if let Some(v) = body.running { cfg.running = v; }
    if let Some(v) = body.proxy_url { cfg.proxy_url = v; }

    cfg.sanitize();
    let now = crate::limitoco::now_ms();
    let untouched = guard.trades.is_empty() && guard.positions.is_empty() && guard.last_bar_ms == 0;
    if untouched && (guard.capital - cfg.capital).abs() > 1e-6 {
        *guard = crate::squeeze::SqueezeState::new_with_config(cfg.clone(), now);
    } else {
        guard.sync_config(cfg.clone(), now);
        guard.log_event(
            now,
            "CONFIG",
            "",
            format!(
                "更新参数 · {} ({:.1}%R) · Top-{} (>={:.0}M) · 费率≤{:.2}bp · {} · EMA{}",
                cfg.risk_tier,
                cfg.risk_per_trade * 100.0,
                cfg.top_n_liquid,
                cfg.min_daily_vol_usd / 1e6,
                cfg.max_funding_bp,
                if cfg.only_8h_funding { "仅8h" } else { "全周期" },
                cfg.ema_exit_period
            ),
        );
    }
    if let Err(e) = guard.save(&state.squeeze_path) {
        *guard = previous;
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": format!("保存配置失败: {e}")})),
        )
            .into_response();
    }
    Json(json!({ "ok": true, "config": guard.config, "state": &*guard })).into_response()
}

pub(super) async fn squeeze_start(State(state): State<AppState>) -> Response {
    let _gate = match state.squeeze_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "轧空影子引擎正在扫描，请稍候"})),
            )
                .into_response();
        }
    };
    let mut snapshot = {
        let mut guard = state.squeeze.lock().await;
        let now = crate::limitoco::now_ms();
        let mut cfg = guard.config.clone();
        cfg.running = true;
        guard.sync_config(cfg, now);
        guard.log_event(now, "START", "", "启动负费率轧空影子引擎".into());
        let _ = guard.save(&state.squeeze_path);
        guard.clone()
    };
    crate::squeeze::step_once(&mut snapshot, &state.squeeze_path, true).await;
    let mut guard = state.squeeze.lock().await;
    *guard = snapshot;
    let _ = guard.save(&state.squeeze_path);
    Json(json!({ "ok": true, "state": &*guard })).into_response()
}

pub(super) async fn squeeze_stop(State(state): State<AppState>) -> Response {
    let mut guard = state.squeeze.lock().await;
    let now = crate::limitoco::now_ms();
    let mut cfg = guard.config.clone();
    cfg.running = false;
    guard.sync_config(cfg, now);
    guard.log_event(now, "STOP", "", "已暂停轧空影子引擎（现有影子持仓保持不动）".into());
    if let Err(e) = guard.save(&state.squeeze_path) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": format!("保存状态失败: {e}")})),
        )
            .into_response();
    }
    Json(json!({ "ok": true, "state": &*guard })).into_response()
}

pub(super) async fn squeeze_step(State(state): State<AppState>) -> Response {
    let _gate = match state.squeeze_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "轧空影子引擎正在扫描，请稍候"})),
            )
                .into_response();
        }
    };
    let mut snapshot = state.squeeze.lock().await.clone();
    crate::squeeze::step_once(&mut snapshot, &state.squeeze_path, true).await;
    let mut guard = state.squeeze.lock().await;
    if guard.started_at == snapshot.started_at {
        *guard = snapshot;
        let _ = guard.save(&state.squeeze_path);
    }
    Json(json!({ "ok": true, "state": &*guard })).into_response()
}

#[derive(serde::Deserialize, Default)]
pub(super) struct SqueezeResetBody {
    capital: Option<f64>,
}

pub(super) async fn squeeze_reset(
    State(state): State<AppState>,
    body: Option<Json<SqueezeResetBody>>,
) -> Response {
    let _gate = match state.squeeze_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "轧空影子引擎正在扫描，请稍候"})),
            )
                .into_response();
        }
    };
    let mut guard = state.squeeze.lock().await;
    let mut cfg = guard.config.clone();
    if let Some(Json(b)) = body {
        if let Some(c) = b.capital {
            if c.is_finite() && c >= 100.0 {
                cfg.capital = c;
            }
        }
    }
    cfg.running = false;
    let now = crate::limitoco::now_ms();
    let fresh = crate::squeeze::SqueezeState::new_with_config(cfg, now);
    if let Err(e) = fresh.save(&state.squeeze_path) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": format!("重置保存失败: {e}")})),
        )
            .into_response();
    }
    *guard = fresh;
    Json(json!({ "ok": true, "state": &*guard })).into_response()
}

pub(super) async fn squeeze_flatten(State(state): State<AppState>) -> Response {
    let _gate = match state.squeeze_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "轧空影子引擎正在扫描，请稍候"})),
            )
                .into_response();
        }
    };
    let proxy = state.squeeze.lock().await.config.proxy_url.clone();
    let marks = crate::limitoco::fetch_live_marks_fast(&proxy)
        .await
        .unwrap_or_default();
    let now = crate::limitoco::now_ms();
    let mut guard = state.squeeze.lock().await;
    let closed = guard.flatten_all(&marks, now);
    if let Err(e) = guard.save(&state.squeeze_path) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": format!("保存状态失败: {e}")})),
        )
            .into_response();
    }
    let msg = format!("轧空影子已平仓 {closed} 笔并暂停");
    Json(json!({ "ok": true, "message": msg, "state": &*guard })).into_response()
}
