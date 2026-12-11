mod limitoco;
mod scheduler;
mod squeeze;
mod web;

use crate::web::AppState;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let auth_token = std::env::var("STARS_TOKEN").ok().filter(|v| !v.trim().is_empty());
    if auth_token.is_none() {
        warn!("未设置 STARS_TOKEN：HTTP 接口【没有任何鉴权】，公网部署时请务必设置");
    }

    let shadow_path = PathBuf::from(
        std::env::var("STARS_LIMITOCO")
            .unwrap_or_else(|_| "/var/lib/stars/limitoco_shadow.json".to_string()),
    );
    let live_path = PathBuf::from(
        std::env::var("STARS_LIMITOCO_LIVE").unwrap_or_else(|_| {
            shadow_path
                .with_file_name("limitoco_live.json")
                .to_string_lossy()
                .into_owned()
        }),
    );
    let squeeze_path = PathBuf::from(
        std::env::var("STARS_SQUEEZE").unwrap_or_else(|_| {
            shadow_path
                .with_file_name("squeeze_shadow.json")
                .to_string_lossy()
                .into_owned()
        }),
    );
    let squeeze_live_path = PathBuf::from(
        std::env::var("STARS_SQUEEZE_LIVE").unwrap_or_else(|_| {
            shadow_path
                .with_file_name("squeeze_live.json")
                .to_string_lossy()
                .into_owned()
        }),
    );

    // Prefer persisted live ledger if it was actively left in live mode; otherwise load shadow ledger.
    let initial_state = if live_path.exists() {
        let live_st = limitoco::LimitOcoState::load(&live_path);
        if live_st.config.mode == "live" && live_st.config.running {
            live_st
        } else {
            limitoco::LimitOcoState::load(&shadow_path)
        }
    } else {
        limitoco::LimitOcoState::load(&shadow_path)
    };
    let initial_squeeze = if squeeze_live_path.exists() {
        let live_sq = squeeze::SqueezeState::load(&squeeze_live_path);
        if live_sq.config.mode == "live" && live_sq.config.running {
            live_sq
        } else {
            squeeze::SqueezeState::load(&squeeze_path)
        }
    } else {
        squeeze::SqueezeState::load(&squeeze_path)
    };

    let mode_tag = initial_state.config.mode.clone();
    let sq_mode_tag = initial_squeeze.config.mode.clone();
    let state = AppState {
        auth_token,
        limitoco: Arc::new(Mutex::new(initial_state)),
        shadow_path: Arc::new(shadow_path.clone()),
        live_path: Arc::new(live_path.clone()),
        limitoco_gate: Arc::new(Mutex::new(())),
        squeeze: Arc::new(Mutex::new(initial_squeeze)),
        squeeze_path: Arc::new(squeeze_path.clone()),
        squeeze_live_path: Arc::new(squeeze_live_path.clone()),
        squeeze_gate: Arc::new(Mutex::new(())),
        live_marks: Arc::new(Mutex::new((0, std::collections::HashMap::new()))),
    };

    scheduler::spawn_all(&state);

    let app = web::router(state);
    let addr = std::env::var("STARS_BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:3000".into());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    info!("stars Limit-OCO V2.6 (mode={mode_tag}) + Squeeze (mode={sq_mode_tag}) listening on http://{addr}");
    info!(
        "limitoco shadow/live: {} | {} || squeeze shadow/live: {} | {}",
        shadow_path.display(),
        live_path.display(),
        squeeze_path.display(),
        squeeze_live_path.display()
    );
    axum::serve(listener, app).await?;
    Ok(())
}
