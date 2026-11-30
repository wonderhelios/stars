//! Single background tokio loop for Limit-OCO V2.1 (60s intrabar tick + hourly bar scan).

use crate::web::AppState;
use std::time::Duration;

pub fn spawn_all(state: &AppState) {
    let st = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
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
}
