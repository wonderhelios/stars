//! Background tokio loops:
//! - Limit-OCO V2.2 live mode with resting GTX pending orders: 10s fast fill-watcher & excess-cancel cadence.
//! - Otherwise (shadow mode or live with 0 pending): 30s calm sync + hourly bar scan.
//! - Squeeze shadow strategy: independent 30s loop (staggered 15s past the hour to avoid API weight bursts).

use crate::web::AppState;
use std::time::Duration;

pub fn spawn_all(state: &AppState) {
    let st = state.clone();
    tokio::spawn(async move {
        loop {
            let sleep_secs = {
                let guard = st.limitoco.lock().await;
                if guard.config.running && guard.config.mode == "live" && !guard.pending.is_empty() {
                    10
                } else {
                    30
                }
            };
            tokio::time::sleep(Duration::from_secs(sleep_secs)).await;
            let should_run = st.limitoco.lock().await.config.running;
            if !should_run {
                continue;
            }
            let Ok(_gate) = st.limitoco_gate.try_lock() else {
                continue;
            };
            let (mut snapshot, active_path) = {
                let guard = st.limitoco.lock().await;
                let path = st.active_path(&guard.config.mode);
                (guard.clone(), path)
            };
            crate::limitoco::step_once(&mut snapshot, &active_path, false).await;
            let mut guard = st.limitoco.lock().await;
            if guard.started_at == snapshot.started_at && guard.config.mode == snapshot.config.mode {
                let latest_cfg = guard.config.clone();
                let cur_running = snapshot.config.running;
                *guard = snapshot;
                let mut merged = latest_cfg;
                // Preserve emergency auto-pause from live execution (e.g. Hedge mode detection)
                if !cur_running {
                    merged.running = false;
                }
                guard.sync_config(merged, crate::limitoco::now_ms());
                let _ = guard.save(&active_path);
            }
        }
    });

    // Independent 30s shadow loop for Negative-Funding Short-Squeeze Breakout Long
    let sq = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let should_run = sq.squeeze.lock().await.config.running;
            if !should_run {
                continue;
            }
            let Ok(_gate) = sq.squeeze_gate.try_lock() else {
                continue;
            };
            let mut snapshot = sq.squeeze.lock().await.clone();
            crate::squeeze::step_once(&mut snapshot, &sq.squeeze_path, false).await;
            let mut guard = sq.squeeze.lock().await;
            if guard.started_at == snapshot.started_at {
                let latest_cfg = guard.config.clone();
                *guard = snapshot;
                guard.sync_config(latest_cfg, crate::limitoco::now_ms());
                let _ = guard.save(&sq.squeeze_path);
            }
        }
    });
}
