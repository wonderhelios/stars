mod collector;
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
    let mut initial_state = if live_path.exists() {
        let live_st = limitoco::LimitOcoState::load(&live_path);
        if live_st.config.mode == "live" && live_st.config.running {
            live_st
        } else {
            limitoco::LimitOcoState::load(&shadow_path)
        }
    } else {
        limitoco::LimitOcoState::load(&shadow_path)
    };
    let mut initial_squeeze = if squeeze_live_path.exists() {
        let live_sq = squeeze::SqueezeState::load(&squeeze_live_path);
        if live_sq.config.mode == "live" && (live_sq.config.running || !live_sq.positions.is_empty()) {
            live_sq
        } else {
            squeeze::SqueezeState::load(&squeeze_path)
        }
    } else {
        squeeze::SqueezeState::load(&squeeze_path)
    };

    // One-time idempotent migration: absorb any legacy standalone Squeeze positions/trades
    // of the matching mode (live->live or shadow->shadow) into unified Sleeve D!
    let mig_now = limitoco::now_ms();
    let (mig_pos, mig_tr) = if initial_state.config.mode == "live" && squeeze_live_path.exists() {
        let mut live_sq = squeeze::SqueezeState::load(&squeeze_live_path);
        let res = initial_state.migrate_legacy_squeeze(&mut live_sq, mig_now);
        if res.0 > 0 || res.1 > 0 {
            let _ = initial_state.save(&live_path);
            let _ = live_sq.save(&squeeze_live_path);
            if initial_squeeze.config.mode == "live" {
                initial_squeeze = live_sq;
            }
        }
        res
    } else if initial_state.config.mode == "shadow" && squeeze_path.exists() {
        let mut sh_sq = squeeze::SqueezeState::load(&squeeze_path);
        let res = initial_state.migrate_legacy_squeeze(&mut sh_sq, mig_now);
        if res.0 > 0 || res.1 > 0 {
            let _ = initial_state.save(&shadow_path);
            let _ = sh_sq.save(&squeeze_path);
            if initial_squeeze.config.mode == "shadow" {
                initial_squeeze = sh_sq;
            }
        }
        res
    } else {
        (0, 0)
    };
    if mig_pos > 0 || mig_tr > 0 {
        info!(
            "V3.0 自动迁移旧轧空账本至策略 D ({} 模式): 接管 {} 个持仓、{} 笔历史成交",
            initial_state.config.mode, mig_pos, mig_tr
        );
    }

    let collector_dir = collector::default_collector_dir(&shadow_path);
    let collector_enabled = collector::collector_enabled_from_env();
    let collector_handle = collector::CollectorHandle::new(collector_dir.clone(), collector_enabled);

    let mode_tag = initial_state.config.mode.clone();
    let sq_mode_tag = initial_squeeze.config.mode.clone();
    let limitoco_arc = Arc::new(Mutex::new(initial_state));
    let state = AppState {
        auth_token,
        limitoco: limitoco_arc.clone(),
        shadow_path: Arc::new(shadow_path.clone()),
        live_path: Arc::new(live_path.clone()),
        limitoco_gate: Arc::new(Mutex::new(())),
        squeeze: Arc::new(Mutex::new(initial_squeeze)),
        squeeze_path: Arc::new(squeeze_path.clone()),
        squeeze_live_path: Arc::new(squeeze_live_path.clone()),
        squeeze_gate: Arc::new(Mutex::new(())),
        live_marks: Arc::new(Mutex::new((0, std::collections::HashMap::new()))),
        collector: collector_handle.clone(),
    };

    scheduler::spawn_all(&state);
    collector::spawn_collector(collector_handle, limitoco_arc);

    let app = web::router(state);
    let addr = std::env::var("STARS_BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:3000".into());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    let _ = sq_mode_tag;
    info!("stars Limit-OCO V3.3 Unified A+B+C+D (mode={mode_tag}) listening on http://{addr}");
    info!(
        "limitoco shadow/live: {} | {} | collector(enabled={}): {}",
        shadow_path.display(),
        live_path.display(),
        collector_enabled,
        collector_dir.display()
    );
    axum::serve(listener, app).await?;
    Ok(())
}
