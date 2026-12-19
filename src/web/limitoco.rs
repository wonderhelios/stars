//! HTTP handlers for Binance USD-M Limit-OCO V2.1 (Shadow + Live dual mode).

use super::AppState;
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

pub(super) async fn limitoco_status(State(state): State<AppState>) -> Response {
    let mut snap = state.limitoco.lock().await.clone();
    snap.refresh_credential_status();

    // Refresh real-time mark prices (5s cached) whenever positions or pending orders exist
    // so open-position mark_px, unreal_pnl, unreal_r, and OCO progress bar are always live.
    if !snap.positions.is_empty() || !snap.pending.is_empty() {
        if let Some((m_ts, marks)) = state.cached_live_marks(&snap.config.proxy_url).await {
            snap.recompute_stats(&marks, m_ts, false);
            snap.record_history_point(m_ts, snap.curve_equity(), snap.gross_leverage);
            snap.last_update = snap.last_update.max(m_ts);
        }
    }

    Json(snap).into_response()
}

pub(super) async fn limitoco_config_get(State(state): State<AppState>) -> Response {
    let cfg = state.limitoco.lock().await.config.clone();
    Json(json!({
        "ok": true,
        "config": cfg,
        "tier_presets": crate::limitoco::tier_presets(),
    }))
    .into_response()
}

#[derive(serde::Deserialize)]
pub(super) struct LimitOcoConfigBody {
    running: Option<bool>,
    capital: Option<f64>,
    risk_tier: Option<String>,
    risk_per_trade: Option<f64>,
    /// 显式传 null 不会清空；传 <= 0 表示清空回落到统一 1R。
    a_risk_per_trade: Option<f64>,
    b_risk_per_trade: Option<f64>,
    c_risk_per_trade: Option<f64>,
    max_pos_lev: Option<f64>,
    max_total_gross_lev: Option<f64>,
    compounding: Option<bool>,
    max_total_positions: Option<usize>,
    sleeve_a_max_pos: Option<usize>,
    sleeve_a_max_same_side: Option<usize>,
    sleeve_a_max_same_side_short: Option<usize>,
    a_tp1_rr: Option<f64>,
    a_tp2_rr: Option<f64>,
    a_tp1_frac: Option<f64>,
    sleeve_b_max_pos: Option<usize>,
    sleeve_b_max_same_side: Option<usize>,
    sleeve_c_max_pos: Option<usize>,
    c_coin_drop24_pct: Option<f64>,
    c_rsi2_max: Option<f64>,
    c_limit_atr: Option<f64>,
    c_sl_atr: Option<f64>,
    c_tp_rr: Option<f64>,
    c_max_sl_pct: Option<f64>,
    c_pend_runaway_frac: Option<f64>,
    c_cooldown_hours: Option<i64>,
    max_sl_pct: Option<f64>,
    b_max_sl_pct: Option<f64>,
    cooldown_hours: Option<i64>,
    daily_loss_limit_r: Option<f64>,
    btc_crash_guard_pct: Option<f64>,
    b_btc_surge_guard_pct: Option<f64>,
    b_btc_3h_evac_pct: Option<f64>,
    a_vol_mult: Option<f64>,
    a_long_vol_mult: Option<f64>,
    b_cb_mutex_pause: Option<bool>,
    b_rsi2_min: Option<f64>,
    b_inv_sl_ref: Option<f64>,
    b_oi_surge_chg6_pct: Option<f64>,
    b_oi_surge_risk_mult: Option<f64>,
    b_pend_runaway_frac: Option<f64>,
    d_min_oi_to_vol24: Option<f64>,
    a_sniper_enabled: Option<bool>,
    a_sniper_shadow_only: Option<bool>,
    a_sniper_oi_drop_pct: Option<f64>,
    a_sniper_oi_boost: Option<f64>,
    a_sniper_taker_ls_max: Option<f64>,
    a_sniper_vol_cut: Option<f64>,
    a_sniper_min_oiv: Option<f64>,
    a_sniper_penalty_mult: Option<f64>,
    a_sniper_min_mult: Option<f64>,
    a_sniper_max_mult: Option<f64>,
    d_tp1_rr: Option<f64>,
    d_tp1_frac: Option<f64>,
    d_tp2_rr: Option<f64>,
    d_tp2_frac: Option<f64>,
    top_n_liquid: Option<usize>,
    min_daily_vol_usd: Option<f64>,
    enabled_a: Option<bool>,
    enabled_b: Option<bool>,
    enabled_c: Option<bool>,
    enabled_d: Option<bool>,
    sleeve_d_max_pos: Option<usize>,
    d_risk_per_trade: Option<f64>,
    d_max_pos_lev: Option<f64>,
    d_max_gross_lev: Option<f64>,
    d_top_n_liquid: Option<usize>,
    d_min_daily_vol_usd: Option<f64>,
    d_vol_mult: Option<f64>,
    d_max_funding_bp: Option<f64>,
    d_only_8h_funding: Option<bool>,
    d_sl_atr: Option<f64>,
    d_min_sl_pct: Option<f64>,
    d_max_sl_pct: Option<f64>,
    d_btc_down_scale: Option<f64>,
    d_ema_exit_period: Option<usize>,
    d_ema_min_hold: Option<usize>,
    d_max_hold_hours: Option<usize>,
    d_cooldown_hours: Option<i64>,
    enabled_e: Option<bool>,
    e_shadow_only: Option<bool>,
    e_fc1_enabled: Option<bool>,
    e_fc2_enabled: Option<bool>,
    sleeve_e_max_pos: Option<usize>,
    e_risk_per_trade: Option<f64>,
    e_max_pos_lev: Option<f64>,
    e_max_gross_lev: Option<f64>,
    e_min_eff_r: Option<f64>,
    e_min_qv12_usd: Option<f64>,
    e_min_sl_pct: Option<f64>,
    e_max_sl_pct: Option<f64>,
    e_max_hold_hours: Option<usize>,
    e_cooldown_hours: Option<i64>,
    e_fc1_req_spot: Option<bool>,
    e_fc1_min_funding_bp: Option<f64>,
    e_fc1_sl_atr: Option<f64>,
    e_fc1_tp_rr: Option<f64>,
    e_fc2_max_funding_bp: Option<f64>,
    e_fc2_sl_atr: Option<f64>,
    e_fc2_tp_rr: Option<f64>,
    proxy_url: Option<String>,
}

pub(super) async fn limitoco_config_save(
    State(state): State<AppState>,
    Json(body): Json<LimitOcoConfigBody>,
) -> Response {
    let mut guard = state.limitoco.lock().await;
    let previous = guard.clone();
    let mut cfg = guard.config.clone();

    if let Some(ref tier) = body.risk_tier {
        cfg.apply_tier_preset(tier);
    }
    if let Some(v) = body.capital {
        if !v.is_finite() || v < 100.0 {
            return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "初始本金须 >= 100 USDT"}))).into_response();
        }
        cfg.capital = v;
    }
    if let Some(v) = body.risk_per_trade {
        if !v.is_finite() || v <= 0.0 {
            return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "单笔风险比例无效"}))).into_response();
        }
        cfg.risk_per_trade = v;
    }
    if let Some(v) = body.a_risk_per_trade { cfg.a_risk_per_trade = (v > 0.0).then_some(v); }
    if let Some(v) = body.b_risk_per_trade { cfg.b_risk_per_trade = (v > 0.0).then_some(v); }
    if let Some(v) = body.c_risk_per_trade { cfg.c_risk_per_trade = (v > 0.0).then_some(v); }
    if let Some(v) = body.max_pos_lev {
        if !v.is_finite() || v <= 0.0 {
            return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "单仓杠杆上限无效"}))).into_response();
        }
        cfg.max_pos_lev = v;
    }
    if let Some(v) = body.max_total_gross_lev {
        if !v.is_finite() || v <= 0.0 {
            return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "组合总杠杆上限无效"}))).into_response();
        }
        cfg.max_total_gross_lev = v;
    }
    if let Some(v) = body.compounding { cfg.compounding = v; }
    if let Some(v) = body.max_total_positions { cfg.max_total_positions = v; }
    if let Some(v) = body.sleeve_a_max_pos { cfg.sleeve_a_max_pos = v; }
    if let Some(v) = body.sleeve_a_max_same_side { cfg.sleeve_a_max_same_side = v; }
    if let Some(v) = body.sleeve_a_max_same_side_short { cfg.sleeve_a_max_same_side_short = v; }
    if let Some(v) = body.a_tp1_rr { cfg.a_tp1_rr = v; }
    if let Some(v) = body.a_tp2_rr { cfg.a_tp2_rr = v; }
    if let Some(v) = body.a_tp1_frac { cfg.a_tp1_frac = v; }
    if let Some(v) = body.sleeve_b_max_pos { cfg.sleeve_b_max_pos = v; }
    if let Some(v) = body.sleeve_b_max_same_side { cfg.sleeve_b_max_same_side = v; }
    if let Some(v) = body.sleeve_c_max_pos { cfg.sleeve_c_max_pos = v; }
    if let Some(v) = body.c_coin_drop24_pct { cfg.c_coin_drop24_pct = v; }
    if let Some(v) = body.c_rsi2_max { cfg.c_rsi2_max = v; }
    if let Some(v) = body.c_limit_atr { cfg.c_limit_atr = v; }
    if let Some(v) = body.c_sl_atr { cfg.c_sl_atr = v; }
    if let Some(v) = body.c_tp_rr { cfg.c_tp_rr = v; }
    if let Some(v) = body.c_max_sl_pct { cfg.c_max_sl_pct = v; }
    if let Some(v) = body.c_pend_runaway_frac { cfg.c_pend_runaway_frac = v; }
    if let Some(v) = body.c_cooldown_hours { cfg.c_cooldown_hours = v; }
    if let Some(v) = body.max_sl_pct { cfg.max_sl_pct = v; }
    if let Some(v) = body.b_max_sl_pct { cfg.b_max_sl_pct = v; }
    if let Some(v) = body.cooldown_hours { cfg.cooldown_hours = v; }
    if let Some(v) = body.daily_loss_limit_r { cfg.daily_loss_limit_r = v; }
    if let Some(v) = body.btc_crash_guard_pct { cfg.btc_crash_guard_pct = v; }
    if let Some(v) = body.b_btc_surge_guard_pct { cfg.b_btc_surge_guard_pct = v; }
    if let Some(v) = body.b_btc_3h_evac_pct { cfg.b_btc_3h_evac_pct = v; }
    if let Some(v) = body.a_vol_mult { cfg.a_vol_mult = v; }
    if let Some(v) = body.a_long_vol_mult { cfg.a_long_vol_mult = v; }
    if let Some(v) = body.b_cb_mutex_pause { cfg.b_cb_mutex_pause = v; }
    if let Some(v) = body.b_rsi2_min { cfg.b_rsi2_min = v; }
    if let Some(v) = body.b_inv_sl_ref { cfg.b_inv_sl_ref = v; }
    if let Some(v) = body.b_oi_surge_chg6_pct { cfg.b_oi_surge_chg6_pct = v; }
    if let Some(v) = body.b_oi_surge_risk_mult { cfg.b_oi_surge_risk_mult = v; }
    if let Some(v) = body.b_pend_runaway_frac { cfg.b_pend_runaway_frac = v; }
    if let Some(v) = body.d_min_oi_to_vol24 { cfg.d_min_oi_to_vol24 = v; }
    if let Some(v) = body.a_sniper_enabled { cfg.a_sniper_enabled = v; }
    if let Some(v) = body.a_sniper_shadow_only { cfg.a_sniper_shadow_only = v; }
    if let Some(v) = body.a_sniper_oi_drop_pct { cfg.a_sniper_oi_drop_pct = v; }
    if let Some(v) = body.a_sniper_oi_boost { cfg.a_sniper_oi_boost = v; }
    if let Some(v) = body.a_sniper_taker_ls_max { cfg.a_sniper_taker_ls_max = v; }
    if let Some(v) = body.a_sniper_vol_cut { cfg.a_sniper_vol_cut = v; }
    if let Some(v) = body.a_sniper_min_oiv { cfg.a_sniper_min_oiv = v; }
    if let Some(v) = body.a_sniper_penalty_mult { cfg.a_sniper_penalty_mult = v; }
    if let Some(v) = body.a_sniper_min_mult { cfg.a_sniper_min_mult = v; }
    if let Some(v) = body.a_sniper_max_mult { cfg.a_sniper_max_mult = v; }
    if let Some(v) = body.d_tp1_rr { cfg.d_tp1_rr = v; }
    if let Some(v) = body.d_tp1_frac { cfg.d_tp1_frac = v; }
    if let Some(v) = body.d_tp2_rr { cfg.d_tp2_rr = v; }
    if let Some(v) = body.d_tp2_frac { cfg.d_tp2_frac = v; }
    if let Some(v) = body.top_n_liquid { cfg.top_n_liquid = v; }
    if let Some(v) = body.min_daily_vol_usd { cfg.min_daily_vol_usd = v; }
    if let Some(v) = body.enabled_a { cfg.enabled_a = v; }
    if let Some(v) = body.enabled_b { cfg.enabled_b = v; }
    if let Some(v) = body.enabled_c { cfg.enabled_c = v; }
    if let Some(v) = body.enabled_d { cfg.enabled_d = v; }
    if let Some(v) = body.sleeve_d_max_pos { cfg.sleeve_d_max_pos = v; }
    if let Some(v) = body.d_risk_per_trade { cfg.d_risk_per_trade = v; }
    if let Some(v) = body.d_max_pos_lev { cfg.d_max_pos_lev = v; }
    if let Some(v) = body.d_max_gross_lev { cfg.d_max_gross_lev = v; }
    if let Some(v) = body.d_top_n_liquid { cfg.d_top_n_liquid = v; }
    if let Some(v) = body.d_min_daily_vol_usd { cfg.d_min_daily_vol_usd = v; }
    if let Some(v) = body.d_vol_mult { cfg.d_vol_mult = v; }
    if let Some(v) = body.d_max_funding_bp { cfg.d_max_funding_bp = v; }
    if let Some(v) = body.d_only_8h_funding { cfg.d_only_8h_funding = v; }
    if let Some(v) = body.d_sl_atr { cfg.d_sl_atr = v; }
    if let Some(v) = body.d_min_sl_pct { cfg.d_min_sl_pct = v; }
    if let Some(v) = body.d_max_sl_pct { cfg.d_max_sl_pct = v; }
    if let Some(v) = body.d_btc_down_scale { cfg.d_btc_down_scale = v; }
    if let Some(v) = body.d_ema_exit_period { cfg.d_ema_exit_period = v; }
    if let Some(v) = body.d_ema_min_hold { cfg.d_ema_min_hold = v; }
    if let Some(v) = body.d_max_hold_hours { cfg.d_max_hold_hours = v; }
    if let Some(v) = body.d_cooldown_hours { cfg.d_cooldown_hours = v; }
    if let Some(v) = body.enabled_e { cfg.enabled_e = v; }
    if let Some(v) = body.e_shadow_only { cfg.e_shadow_only = v; }
    if let Some(v) = body.e_fc1_enabled { cfg.e_fc1_enabled = v; }
    if let Some(v) = body.e_fc2_enabled { cfg.e_fc2_enabled = v; }
    if let Some(v) = body.sleeve_e_max_pos { cfg.sleeve_e_max_pos = v; }
    if let Some(v) = body.e_risk_per_trade { cfg.e_risk_per_trade = v; }
    if let Some(v) = body.e_max_pos_lev { cfg.e_max_pos_lev = v; }
    if let Some(v) = body.e_max_gross_lev { cfg.e_max_gross_lev = v; }
    if let Some(v) = body.e_min_eff_r { cfg.e_min_eff_r = v; }
    if let Some(v) = body.e_min_qv12_usd { cfg.e_min_qv12_usd = v; }
    if let Some(v) = body.e_min_sl_pct { cfg.e_min_sl_pct = v; }
    if let Some(v) = body.e_max_sl_pct { cfg.e_max_sl_pct = v; }
    if let Some(v) = body.e_max_hold_hours { cfg.e_max_hold_hours = v; }
    if let Some(v) = body.e_cooldown_hours { cfg.e_cooldown_hours = v; }
    if let Some(v) = body.e_fc1_req_spot { cfg.e_fc1_req_spot = v; }
    if let Some(v) = body.e_fc1_min_funding_bp { cfg.e_fc1_min_funding_bp = v; }
    if let Some(v) = body.e_fc1_sl_atr { cfg.e_fc1_sl_atr = v; }
    if let Some(v) = body.e_fc1_tp_rr { cfg.e_fc1_tp_rr = v; }
    if let Some(v) = body.e_fc2_max_funding_bp { cfg.e_fc2_max_funding_bp = v; }
    if let Some(v) = body.e_fc2_sl_atr { cfg.e_fc2_sl_atr = v; }
    if let Some(v) = body.e_fc2_tp_rr { cfg.e_fc2_tp_rr = v; }
    if let Some(v) = body.running { cfg.running = v; }
    if let Some(v) = body.proxy_url { cfg.proxy_url = v; }

    cfg.sanitize();
    let now = crate::limitoco::now_ms();
    let active_path = state.active_path(&cfg.mode);

    let untouched = cfg.mode == "shadow"
        && guard.trades.is_empty()
        && guard.positions.is_empty()
        && guard.pending.is_empty()
        && guard.last_bar_ms == 0;
    if untouched && (guard.capital - cfg.capital).abs() > 1e-6 {
        *guard = crate::limitoco::LimitOcoState::new_with_config(cfg.clone(), now);
    } else {
        guard.sync_config(cfg.clone(), now);
        guard.log_event(
            now,
            "CONFIG",
            "",
            "",
            format!(
                "更新参数 · {} 档 (A/B/C/D/E {:.2}/{:.2}/{:.2}/{:.2}/{:.2}%R) · A量比 多{:.2}/空{:.2}x / 多{}/空{} / 阶梯 {:.0}%@{:.1}R/{:.1}R / SNIPER4F({}) · B RSI2≥{:.1} / 反比SL {:.1}% / 急拉 {:.1}% / 3h撤离 {:.1}% / 6hOI>{:.1}%→{:.2}x / CB互斥({}) · C 恐慌多({} 24h≤-{:.0}% RSI2≤{:.0} -{:.2}ATR/{:.2}R) · D 轧空多({} {:.2}%R / {}仓 / Top{} / 费率≤{:.2}bp / OI/Vol≥{:.2} / SL≤{:.0}% / 空头{:.2}x / TP {} / EMA{}(≥{}h)) · E 新币({} {:.2}%R / {}仓 / FC1{} FC2{} / {}h) · 单仓 {:.1}x / 总杠杆 {:.1}x · 熔断 -{:.1}R",
                cfg.risk_tier,
                cfg.risk_per_trade_for("A") * 100.0,
                cfg.risk_per_trade_for("B") * 100.0,
                cfg.risk_per_trade_for("C") * 100.0,
                cfg.d_risk_per_trade * 100.0,
                cfg.e_risk_per_trade * 100.0,
                cfg.a_long_vol_mult,
                cfg.a_vol_mult,
                cfg.sleeve_a_max_same_side,
                cfg.sleeve_a_max_same_side_short,
                cfg.a_tp1_frac * 100.0,
                cfg.a_tp1_rr,
                cfg.a_tp2_rr,
                if !cfg.a_sniper_enabled { "关" } else if cfg.a_sniper_shadow_only { "影子" } else { "开" },
                cfg.b_rsi2_min,
                cfg.b_inv_sl_ref * 100.0,
                cfg.b_btc_surge_guard_pct * 100.0,
                cfg.b_btc_3h_evac_pct * 100.0,
                cfg.b_oi_surge_chg6_pct * 100.0,
                cfg.b_oi_surge_risk_mult,
                if cfg.b_cb_mutex_pause { "开" } else { "关" },
                if cfg.enabled_c { "开" } else { "关" },
                cfg.c_coin_drop24_pct * 100.0,
                cfg.c_rsi2_max,
                cfg.c_limit_atr,
                cfg.c_tp_rr,
                if cfg.enabled_d { "开" } else { "关" },
                cfg.d_risk_per_trade * 100.0,
                cfg.sleeve_d_max_pos,
                cfg.d_top_n_liquid,
                cfg.d_max_funding_bp,
                cfg.d_min_oi_to_vol24,
                cfg.d_max_sl_pct * 100.0,
                cfg.d_btc_down_scale,
                if cfg.d_has_partial_tp2() {
                    format!(
                        "{:.0}%@{:.1}R+{:.0}%@{:.1}R",
                        cfg.d_tp1_frac * 100.0,
                        cfg.d_tp1_rr,
                        cfg.d_tp2_frac * 100.0,
                        cfg.d_tp2_rr
                    )
                } else if cfg.d_has_partial_tp() {
                    format!("{:.0}%@{:.1}R", cfg.d_tp1_frac * 100.0, cfg.d_tp1_rr)
                } else {
                    "关".into()
                },
                cfg.d_ema_exit_period,
                cfg.d_ema_min_hold,
                if !cfg.enabled_e { "关" } else if cfg.e_shadow_only { "影子" } else { "开" },
                cfg.e_risk_per_trade * 100.0,
                cfg.sleeve_e_max_pos,
                if cfg.e_fc1_enabled { "✓" } else { "×" },
                if cfg.e_fc2_enabled { "✓" } else { "×" },
                cfg.e_max_hold_hours,
                cfg.max_pos_lev,
                cfg.max_total_gross_lev,
                cfg.daily_loss_limit_r
            ),
        );
    }
    if let Err(e) = guard.save(&active_path) {
        *guard = previous;
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": format!("保存配置失败: {e}")})),
        )
            .into_response();
    }
    Json(json!({ "ok": true, "config": guard.config, "state": &*guard })).into_response()
}

pub(super) async fn limitoco_preflight(State(state): State<AppState>) -> Response {
    let proxy = state.limitoco.lock().await.config.proxy_url.clone();
    let rep = crate::limitoco::preflight_live(&proxy).await;
    Json(rep).into_response()
}

#[derive(serde::Deserialize)]
pub(super) struct SwitchModeBody {
    mode: String,
}

pub(super) async fn limitoco_switch_mode(
    State(state): State<AppState>,
    Json(body): Json<SwitchModeBody>,
) -> Response {
    let target = if body.mode.trim().eq_ignore_ascii_case("live") {
        "live"
    } else if body.mode.trim().eq_ignore_ascii_case("shadow") {
        "shadow"
    } else {
        return (StatusCode::BAD_REQUEST, Json(json!({"ok": false, "error": "mode 必须为 shadow 或 live"}))).into_response();
    };

    let _gate = match state.limitoco_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            return (StatusCode::CONFLICT, Json(json!({"ok": false, "error": "引擎正在扫描，请稍后切换"}))).into_response();
        }
    };

    let cur_proxy = state.limitoco.lock().await.config.proxy_url.clone();
    let mut preflight_bal = 0.0;
    if target == "live" {
        let rep = crate::limitoco::preflight_live(&cur_proxy).await;
        if !rep.ok {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": rep.message, "preflight": rep})),
            )
                .into_response();
        }
        preflight_bal = rep.total_margin_balance;
    }

    let now = crate::limitoco::now_ms();
    let mut guard = state.limitoco.lock().await;
    if guard.config.mode == target {
        guard.refresh_credential_status();
        return Json(json!({"ok": true, "state": &*guard})).into_response();
    }

    // Save current mode's ledger cleanly (paused) before switching
    let prev_path = state.active_path(&guard.config.mode);
    guard.config.running = false;
    guard.running = false;
    guard.status_text = "已暂停".into();
    let _ = guard.save(&prev_path);

    // Load target mode's isolated ledger
    let next_path = state.active_path(target);
    let mut next_state = if next_path.exists() {
        crate::limitoco::LimitOcoState::load(&next_path)
    } else {
        let mut cfg = crate::limitoco::LimitOcoConfig::default();
        cfg.mode = target.into();
        cfg.proxy_url = cur_proxy;
        if target == "live" && preflight_bal > 0.0 {
            cfg.capital = preflight_bal;
        }
        crate::limitoco::LimitOcoState::new_with_config(cfg, now)
    };
    next_state.config.mode = target.into();
    next_state.config.running = false;
    next_state.sync_config(next_state.config.clone(), now);
    next_state.log_event(
        now,
        "MODE",
        "",
        "",
        format!(
            "切换至{}模式（已默认暂停，确认参数后点击启动）",
            if target == "live" { "币安实盘 (LIVE)" } else { "影子模拟 (SHADOW)" }
        ),
    );
    if let Err(e) = next_state.save(&next_path) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"ok": false, "error": format!("保存状态失败: {e}")}))).into_response();
    }
    *guard = next_state;
    Json(json!({"ok": true, "state": &*guard})).into_response()
}

pub(super) async fn limitoco_start(State(state): State<AppState>) -> Response {
    let _gate = match state.limitoco_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            return (StatusCode::CONFLICT, Json(json!({"ok": false, "error": "引擎正在扫描，请稍候"}))).into_response();
        }
    };
    let (mut snapshot, active_path) = {
        let mut guard = state.limitoco.lock().await;
        if guard.config.mode == "live" && crate::limitoco::BinanceCredentials::from_env().is_none() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "未配置 BINANCE_API_KEY / BINANCE_API_SECRET，无法启动实盘"})),
            )
                .into_response();
        }
        let now = crate::limitoco::now_ms();
        let mut cfg = guard.config.clone();
        cfg.running = true;
        guard.sync_config(cfg, now);
        let is_live = guard.config.mode == "live";
        guard.log_event(
            now,
            "START",
            "",
            "",
            if is_live {
                "启动币安 USD-M 实盘引擎 (全仓单向 · V3.3)".into()
            } else {
                "启动 Limit-OCO V3.3 影子引擎".into()
            },
        );
        let p = state.active_path(&guard.config.mode);
        let _ = guard.save(&p);
        (guard.clone(), p)
    };
    let peer_syms = state.squeeze_live_symbols().await;
    crate::limitoco::step_once_with_peer_lock(&mut snapshot, &active_path, true, &peer_syms).await;
    let mut guard = state.limitoco.lock().await;
    *guard = snapshot;
    let _ = guard.save(&active_path);
    Json(json!({ "ok": true, "state": &*guard })).into_response()
}

pub(super) async fn limitoco_stop(State(state): State<AppState>) -> Response {
    let mut guard = state.limitoco.lock().await;
    let now = crate::limitoco::now_ms();
    let mut cfg = guard.config.clone();
    cfg.running = false;
    guard.sync_config(cfg, now);
    guard.log_event(now, "STOP", "", "", "已暂停引擎（现有持仓与挂单保持不动）".into());
    let p = state.active_path(&guard.config.mode);
    if let Err(e) = guard.save(&p) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"ok": false, "error": format!("保存状态失败: {e}")}))).into_response();
    }
    Json(json!({ "ok": true, "state": &*guard })).into_response()
}

pub(super) async fn limitoco_step(State(state): State<AppState>) -> Response {
    let _gate = match state.limitoco_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            return (StatusCode::CONFLICT, Json(json!({"ok": false, "error": "引擎正在扫描，请稍候"}))).into_response();
        }
    };
    let (mut snapshot, active_path) = {
        let guard = state.limitoco.lock().await;
        (guard.clone(), state.active_path(&guard.config.mode))
    };
    let peer_syms = state.squeeze_live_symbols().await;
    crate::limitoco::step_once_with_peer_lock(&mut snapshot, &active_path, true, &peer_syms).await;
    let mut guard = state.limitoco.lock().await;
    if guard.started_at == snapshot.started_at && guard.config.mode == snapshot.config.mode {
        *guard = snapshot;
        let _ = guard.save(&active_path);
    }
    Json(json!({ "ok": true, "state": &*guard })).into_response()
}

#[derive(serde::Deserialize, Default)]
pub(super) struct LimitOcoResetBody {
    capital: Option<f64>,
}

pub(super) async fn limitoco_reset(
    State(state): State<AppState>,
    body: Option<Json<LimitOcoResetBody>>,
) -> Response {
    let _gate = match state.limitoco_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            return (StatusCode::CONFLICT, Json(json!({"ok": false, "error": "引擎正在扫描，请稍候"}))).into_response();
        }
    };
    let mut guard = state.limitoco.lock().await;
    if guard.config.mode == "live" && (!guard.positions.is_empty() || !guard.pending.is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "实盘存在活跃持仓或挂单，请先执行「一键平仓」后再重置记账"})),
        )
            .into_response();
    }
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
    let fresh = crate::limitoco::LimitOcoState::new_with_config(cfg.clone(), now);
    let p = state.active_path(&cfg.mode);
    if let Err(e) = fresh.save(&p) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"ok": false, "error": format!("重置保存失败: {e}")}))).into_response();
    }
    *guard = fresh;
    Json(json!({ "ok": true, "state": &*guard })).into_response()
}

pub(super) async fn limitoco_flatten(State(state): State<AppState>) -> Response {
    let _gate = match state.limitoco_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            return (StatusCode::CONFLICT, Json(json!({"ok": false, "error": "引擎正在扫描，请稍候"}))).into_response();
        }
    };
    let (mut snapshot, active_path) = {
        let guard = state.limitoco.lock().await;
        (guard.clone(), state.active_path(&guard.config.mode))
    };
    match crate::limitoco::flatten_all(&mut snapshot, &active_path).await {
        Ok(msg) => {
            let mut guard = state.limitoco.lock().await;
            *guard = snapshot;
            Json(json!({ "ok": true, "message": msg, "state": &*guard })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("平仓失败: {e}") })),
        )
            .into_response(),
    }
}
