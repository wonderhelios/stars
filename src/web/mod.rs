//! HTTP API + shared state for Stars Limit-OCO V2.1.

mod assets;
mod limitoco;
mod squeeze;

use axum::{
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;
use tower_http::{compression::CompressionLayer, cors::CorsLayer};

#[derive(Clone)]
pub struct AppState {
    pub auth_token: Option<String>,
    pub limitoco: Arc<Mutex<crate::limitoco::LimitOcoState>>,
    pub shadow_path: Arc<PathBuf>,
    pub live_path: Arc<PathBuf>,
    pub limitoco_gate: Arc<Mutex<()>>,
    pub squeeze: Arc<Mutex<crate::squeeze::SqueezeState>>,
    pub squeeze_path: Arc<PathBuf>,
    pub squeeze_live_path: Arc<PathBuf>,
    pub squeeze_gate: Arc<Mutex<()>>,
    /// Short-lived (5s) public Binance mark-price cache for real-time open-position PnL on UI refresh.
    pub live_marks: Arc<Mutex<(i64, HashMap<String, f64>)>>,
    /// Independent 24/7 real-time liquidation & Spot-Perp basis collector.
    pub collector: crate::collector::CollectorHandle,
}

impl AppState {
    pub fn active_path(&self, mode: &str) -> PathBuf {
        if mode.eq_ignore_ascii_case("live") {
            (*self.live_path).clone()
        } else {
            (*self.shadow_path).clone()
        }
    }

    pub fn squeeze_active_path(&self, mode: &str) -> PathBuf {
        if mode.eq_ignore_ascii_case("live") {
            (*self.squeeze_live_path).clone()
        } else {
            (*self.squeeze_path).clone()
        }
    }

    /// Symbols currently owned (open positions or resting GTX pending orders) by live Limit-OCO.
    /// Used by Squeeze live mode to prevent same-account One-Way symbol collisions.
    pub async fn limitoco_live_symbols(&self) -> HashSet<String> {
        let g = self.limitoco.lock().await;
        if g.config.mode != "live" {
            return HashSet::new();
        }
        let mut s: HashSet<String> = g.positions.keys().cloned().collect();
        for k in g.pending.keys() {
            s.insert(k.clone());
        }
        s
    }

    /// Symbols currently owned (open positions) by live Squeeze.
    /// Used by Limit-OCO live mode to prevent same-account One-Way symbol collisions.
    pub async fn squeeze_live_symbols(&self) -> HashSet<String> {
        let g = self.squeeze.lock().await;
        if g.config.mode != "live" {
            return HashSet::new();
        }
        g.positions.keys().cloned().collect()
    }

    /// Return 5-second cached Binance mark prices (refreshing via fast public endpoint when stale).
    pub(super) async fn cached_live_marks(&self, proxy_url: &str) -> Option<(i64, HashMap<String, f64>)> {
        let now = crate::limitoco::now_ms();
        {
            let g = self.live_marks.lock().await;
            if now - g.0 < 5_000 && !g.1.is_empty() {
                return Some((g.0, g.1.clone()));
            }
        }
        let fresh = crate::limitoco::fetch_live_marks_fast(proxy_url).await.ok()?;
        if fresh.is_empty() {
            return None;
        }
        let mut g = self.live_marks.lock().await;
        *g = (now, fresh.clone());
        Some((now, fresh))
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(assets::index_html))
        .route("/css/tokens.css", get(assets::css_tokens))
        .route("/css/base.css", get(assets::css_base))
        .route("/css/components.css", get(assets::css_components))
        .route("/js/main.js", get(assets::js_main))
        .route("/js/core/api.js", get(assets::js_core_api))
        .route("/js/core/fmt.js", get(assets::js_core_fmt))
        .route("/js/core/chart.js", get(assets::js_core_chart))
        .route("/js/core/pager.js", get(assets::js_core_pager))
        .route("/js/views/limitoco.js", get(assets::js_view_limitoco))
        .route("/js/views/limitoco/display.js", get(assets::js_view_limitoco_display))
        .route("/js/views/limitoco/panels.js", get(assets::js_view_limitoco_panels))
        .route("/js/views/limitoco/board.js", get(assets::js_view_limitoco_board))
        .route("/js/views/limitoco/settings.js", get(assets::js_view_limitoco_settings))
        .route("/js/views/squeeze.js", get(assets::js_view_squeeze))
        .route("/api/health", get(health))
        .route("/api/collector", get(collector_status))
        .route("/api/limitoco", get(limitoco::limitoco_status))
        .route("/api/limitoco/config", get(limitoco::limitoco_config_get).post(limitoco::limitoco_config_save))
        .route("/api/limitoco/mode", post(limitoco::limitoco_switch_mode))
        .route("/api/limitoco/preflight", post(limitoco::limitoco_preflight))
        .route("/api/limitoco/start", post(limitoco::limitoco_start))
        .route("/api/limitoco/stop", post(limitoco::limitoco_stop))
        .route("/api/limitoco/step", post(limitoco::limitoco_step))
        .route("/api/limitoco/reset", post(limitoco::limitoco_reset))
        .route("/api/limitoco/flatten", post(limitoco::limitoco_flatten))
        .route("/api/squeeze", get(squeeze::squeeze_status))
        .route("/api/squeeze/config", get(squeeze::squeeze_config_get).post(squeeze::squeeze_config_save))
        .route("/api/squeeze/mode", post(squeeze::squeeze_switch_mode))
        .route("/api/squeeze/preflight", post(squeeze::squeeze_preflight))
        .route("/api/squeeze/start", post(squeeze::squeeze_start))
        .route("/api/squeeze/stop", post(squeeze::squeeze_stop))
        .route("/api/squeeze/step", post(squeeze::squeeze_step))
        .route("/api/squeeze/reset", post(squeeze::squeeze_reset))
        .route("/api/squeeze/flatten", post(squeeze::squeeze_flatten))
        .layer(axum::middleware::from_fn({
            let token = state.auth_token.clone();
            move |req: axum::http::Request<axum::body::Body>, next: axum::middleware::Next| {
                let token = token.clone();
                async move { require_auth(token, req, next).await }
            }
        }))
        .layer(CompressionLayer::new())
        .layer(CorsLayer::permissive())
        .with_state(state)
}

async fn require_auth(
    token: Option<String>,
    req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path().to_string();
    let protected = path.starts_with("/api/") && path != "/api/health";
    let Some(expected) = token else {
        return next.run(req).await;
    };
    if !protected || expected.is_empty() {
        return next.run(req).await;
    }
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| t.trim() == expected.trim())
        .unwrap_or(false);
    if ok {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "未授权：请先登录（服务端 STARS_TOKEN）"})),
        )
            .into_response()
    }
}

async fn health() -> &'static str {
    "ok"
}

async fn collector_status(axum::extract::State(state): axum::extract::State<AppState>) -> Response {
    Json(state.collector.status_snapshot().await).into_response()
}

#[cfg(test)]
mod tests;
