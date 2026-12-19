use super::*;

#[cfg(test)]
mod web_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use serde_json::Value;
    use std::path::PathBuf;
    use std::sync::Arc;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    fn test_state(token: Option<&str>) -> (AppState, PathBuf) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "stars_web_test_{}_{}_{}",
            std::process::id(),
            crate::limitoco::now_ms(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let shadow_path = dir.join("limitoco_shadow.json");
        let live_path = dir.join("limitoco_live.json");
        let squeeze_path = dir.join("squeeze_shadow.json");
        let squeeze_live_path = dir.join("squeeze_live.json");
        let st = AppState {
            auth_token: token.map(|s| s.to_string()),
            limitoco: Arc::new(Mutex::new(crate::limitoco::LimitOcoState::default())),
            shadow_path: Arc::new(shadow_path),
            live_path: Arc::new(live_path),
            limitoco_gate: Arc::new(Mutex::new(())),
            squeeze: Arc::new(Mutex::new(crate::squeeze::SqueezeState::default())),
            squeeze_path: Arc::new(squeeze_path),
            squeeze_live_path: Arc::new(squeeze_live_path),
            squeeze_gate: Arc::new(Mutex::new(())),
            live_marks: Arc::new(Mutex::new((0, std::collections::HashMap::new()))),
            collector: crate::collector::CollectorHandle::new_disabled_for_test(dir.join("collector")),
        };
        (st, dir)
    }

    async fn read_json(resp: axum::response::Response) -> Value {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn static_assets_and_health_are_served_without_auth() {
        let (st, dir) = test_state(Some("secret-token"));
        let app = router(st);

        for asset in [
            "/",
            "/css/tokens.css",
            "/css/base.css",
            "/css/components.css",
            "/js/main.js",
            "/js/core/api.js",
            "/js/core/fmt.js",
            "/js/core/chart.js",
            "/js/core/pager.js",
            "/js/views/limitoco.js",
            "/js/views/limitoco/display.js",
            "/js/views/limitoco/panels.js",
            "/js/views/limitoco/board.js",
            "/js/views/limitoco/settings.js",
            "/js/views/squeeze.js",
            "/api/health",
        ] {
            let res = app
                .clone()
                .oneshot(Request::builder().uri(asset).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK, "asset {asset} failed");
            if asset.ends_with(".js") {
                let ct = res
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                assert!(ct.contains("text/javascript"), "asset {asset} bad content-type: {ct}");
            }
        }

        // Protected API rejects missing token
        for ep in ["/api/limitoco", "/api/collector"] {
            let unauth = app
                .clone()
                .oneshot(Request::builder().uri(ep).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
        }

        // `/api/collector` authorized request returns telemetry JSON
        let col_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/collector")
                    .header(header::AUTHORIZATION, "Bearer secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(col_resp.status(), StatusCode::OK);
        let col_v = read_json(col_resp).await;
        assert_eq!(col_v["enabled"], false);
        assert_eq!(col_v["poll_interval_secs"], 15);

        // Authorized request succeeds
        let auth = app
            .oneshot(
                Request::builder()
                    .uri("/api/limitoco")
                    .header(header::AUTHORIZATION, "Bearer secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(auth.status(), StatusCode::OK);
        let v = read_json(auth).await;
        assert_eq!(v["mode"], "shadow");
        assert_eq!(v["config"]["risk_tier"], "1.0x");
        assert_eq!(v["config"]["daily_loss_limit_r"], 6.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn limitoco_config_reset_and_flatten_round_trip() {
        let (st, dir) = test_state(None);
        let app = router(st);

        let save = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/limitoco/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{
                            "risk_tier": "1.5x",
                            "capital": 25000.0,
                            "daily_loss_limit_r": 6.0,
                            "a_vol_mult": 1.2,
                            "b_rsi2_min": 87.5,
                            "b_inv_sl_ref": 0.09,
                            "b_btc_surge_guard_pct": 0.02,
                            "b_pend_runaway_frac": 0.60,
                            "sleeve_a_max_same_side": 2,
                            "sleeve_a_max_same_side_short": 3,
                            "a_tp1_rr": 1.2,
                            "a_tp2_rr": 1.8,
                            "a_tp1_frac": 0.75,
                            "sleeve_b_max_pos": 3,
                            "sleeve_c_max_pos": 3,
                            "c_coin_drop24_pct": 0.10,
                            "c_rsi2_max": 10.0,
                            "c_limit_atr": 0.75,
                            "c_tp_rr": 0.50,
                            "enabled_c": true,
                            "enabled_d": true,
                            "sleeve_d_max_pos": 2,
                            "d_risk_per_trade": 0.005,
                            "b_oi_surge_chg6_pct": 0.012,
                            "b_oi_surge_risk_mult": 0.45,
                            "d_min_oi_to_vol24": 0.13,
                            "d_max_sl_pct": 0.09,
                            "d_btc_down_scale": 0.45,
                            "a_sniper_enabled": true,
                            "a_sniper_shadow_only": true,
                            "a_long_vol_mult": 2.6,
                            "b_cb_mutex_pause": false,
                            "b_btc_3h_evac_pct": 0.028,
                            "d_tp1_rr": 1.4,
                            "d_tp1_frac": 0.30,
                            "d_tp2_rr": 3.0,
                            "d_tp2_frac": 0.30,
                            "d_top_n_liquid": 150,
                            "d_max_funding_bp": -0.75,
                            "d_ema_exit_period": 18,
                            "d_ema_min_hold": 3,
                            "enabled_e": true,
                            "e_shadow_only": true,
                            "e_fc1_enabled": true,
                            "e_fc2_enabled": false,
                            "sleeve_e_max_pos": 3,
                            "e_risk_per_trade": 0.006,
                            "e_min_qv12_usd": 6000000.0,
                            "e_max_hold_hours": 24,
                            "e_fc1_tp_rr": 1.3,
                            "e_fc2_max_funding_bp": -12.0,
                            "e_fc2_tp_rr": 1.4,
                            "max_total_positions": 6
                        }"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save.status(), StatusCode::OK);
        let sv = read_json(save).await;
        assert_eq!(sv["ok"], true);
        assert_eq!(sv["config"]["risk_tier"], "1.5x");
        assert_eq!(sv["config"]["sleeve_a_max_same_side"], 2);
        assert_eq!(sv["config"]["sleeve_a_max_same_side_short"], 3);
        assert_eq!(sv["config"]["a_tp1_rr"], 1.2);
        assert_eq!(sv["config"]["a_tp2_rr"], 1.8);
        assert_eq!(sv["config"]["a_tp1_frac"], 0.75);
        assert_eq!(sv["config"]["sleeve_b_max_pos"], 3);
        assert_eq!(sv["config"]["a_vol_mult"], 1.2);
        assert_eq!(sv["config"]["b_rsi2_min"], 87.5);
        assert_eq!(sv["config"]["b_inv_sl_ref"], 0.09);
        assert_eq!(sv["config"]["b_btc_surge_guard_pct"], 0.02);
        assert_eq!(sv["config"]["b_pend_runaway_frac"], 0.6);
        assert_eq!(sv["config"]["enabled_c"], true);
        assert_eq!(sv["config"]["sleeve_c_max_pos"], 3);
        assert_eq!(sv["config"]["c_coin_drop24_pct"], 0.1);
        assert_eq!(sv["config"]["c_rsi2_max"], 10.0);
        assert_eq!(sv["config"]["c_limit_atr"], 0.75);
        assert_eq!(sv["config"]["c_tp_rr"], 0.5);
        assert_eq!(sv["config"]["enabled_d"], true);
        assert_eq!(sv["config"]["sleeve_d_max_pos"], 2);
        assert_eq!(sv["config"]["d_risk_per_trade"], 0.005);
        assert_eq!(sv["config"]["b_oi_surge_chg6_pct"], 0.012);
        assert_eq!(sv["config"]["b_oi_surge_risk_mult"], 0.45);
        assert_eq!(sv["config"]["d_min_oi_to_vol24"], 0.13);
        assert_eq!(sv["config"]["d_max_sl_pct"], 0.09);
        assert_eq!(sv["config"]["d_btc_down_scale"], 0.45);
        assert_eq!(sv["config"]["a_sniper_enabled"], true);
        assert_eq!(sv["config"]["a_sniper_shadow_only"], true);
        assert_eq!(sv["config"]["a_long_vol_mult"], 2.6);
        assert_eq!(sv["config"]["b_cb_mutex_pause"], false);
        assert_eq!(sv["config"]["b_btc_3h_evac_pct"], 0.028);
        assert_eq!(sv["config"]["d_tp1_rr"], 1.4);
        assert_eq!(sv["config"]["enabled_e"], true);
        assert_eq!(sv["config"]["e_shadow_only"], true);
        assert_eq!(sv["config"]["e_fc1_enabled"], true);
        assert_eq!(sv["config"]["e_fc2_enabled"], false);
        assert_eq!(sv["config"]["sleeve_e_max_pos"], 3);
        assert_eq!(sv["config"]["e_risk_per_trade"], 0.006);
        assert_eq!(sv["config"]["e_min_qv12_usd"], 6000000.0);
        assert_eq!(sv["config"]["e_max_hold_hours"], 24);
        assert_eq!(sv["config"]["e_fc2_max_funding_bp"], -12.0);
        assert_eq!(sv["config"]["d_tp1_frac"], 0.3);
        assert_eq!(sv["config"]["d_tp2_rr"], 3.0);
        assert_eq!(sv["config"]["d_tp2_frac"], 0.3);
        assert!(sv["config"]["a_risk_per_trade"].is_null());
        assert_eq!(sv["config"]["d_top_n_liquid"], 150);
        assert_eq!(sv["config"]["d_max_funding_bp"], -0.75);
        assert_eq!(sv["config"]["d_ema_exit_period"], 18);
        assert_eq!(sv["config"]["d_ema_min_hold"], 3);

        let flat = app
            .clone()
            .oneshot(Request::builder().method("POST").uri("/api/limitoco/flatten").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(flat.status(), StatusCode::OK);

        let rst = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/limitoco/reset")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"capital":15000}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rst.status(), StatusCode::OK);
        let rv = read_json(rst).await;
        assert_eq!(rv["state"]["capital"], 15000.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn squeeze_shadow_api_auth_config_reset_and_flatten_round_trip() {
        let (st, dir) = test_state(Some("sq-secret"));
        let app = router(st);

        // Unauthorized rejected
        let unauth = app
            .clone()
            .oneshot(Request::builder().uri("/api/squeeze").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Authorized GET status
        let get_st = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/squeeze")
                    .header(header::AUTHORIZATION, "Bearer sq-secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_st.status(), StatusCode::OK);
        let v = read_json(get_st).await;
        assert_eq!(v["mode"], "shadow");
        assert_eq!(v["config"]["risk_tier"], "0.5x-T80");
        assert_eq!(v["config"]["only_8h_funding"], true);
        assert_eq!(v["config"]["max_funding_bp"], -0.75);

        // Save config switching to 0.5x-T150 preset
        let save = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/squeeze/config")
                    .header(header::AUTHORIZATION, "Bearer sq-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "risk_tier": "0.5x-T150",
                            "capital": 12000.0
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save.status(), StatusCode::OK);
        let sv = read_json(save).await;
        assert_eq!(sv["config"]["risk_tier"], "0.5x-T150");
        assert_eq!(sv["config"]["top_n_liquid"], 150);
        assert_eq!(sv["config"]["min_daily_vol_usd"], 3_000_000.0);

        // Reset ledger
        let rst = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/squeeze/reset")
                    .header(header::AUTHORIZATION, "Bearer sq-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"capital":8000}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rst.status(), StatusCode::OK);
        let rv = read_json(rst).await;
        assert_eq!(rv["state"]["capital"], 8000.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn same_account_symbol_mutex_tracks_only_live_engines() {
        let (st, dir) = test_state(None);
        // Both in shadow mode -> peer symbol lock sets stay empty
        assert!(st.limitoco_live_symbols().await.is_empty());
        assert!(st.squeeze_live_symbols().await.is_empty());

        // Switch Limit-OCO to live with 1 open pos + 1 pending order -> Squeeze sees BOTH blocked
        {
            let mut lg = st.limitoco.lock().await;
            lg.config.mode = "live".into();
            lg.mode = "live".into();
            lg.positions.insert(
                "JCTUSDT".into(),
                crate::limitoco::OpenPosition {
                    sleeve: "B".into(),
                    symbol: "JCTUSDT".into(),
                    asset_class: "crypto".into(),
                    side: -1,
                    entry_ts: 1,
                    last_fund_ts: 1,
                    entry_px: 1.0,
                    mark_px: 1.0,
                    qty: 100.0,
                    orig_qty: 100.0,
                    notional: 100.0,
                    risk_usd: 10.0,
                    sl_px: 1.1,
                    tp_px: 0.9,
                    tp2_px: 0.0,
                    tp1_frac: 1.0,
                    tp1_qty: 100.0,
                    tp2_qty: 0.0,
                    sl_pct: 10.0,
                    tp_pct: 10.0,
                    max_hold_bars: 96,
                    max_hold_hours: 96,
                    hold_bars: 0,
                    hold_hours: 0,
                    fee_usd: 0.0,
                    funding_usd: 0.0,
                    unreal_pnl: 0.0,
                    unreal_r: 0.0,
                    progress_pct: 0.0,
                    reason: "t".into(),
                    sl_order_id: None,
                    tp_order_id: None,
                    tp2_order_id: None,
                    tp1_filled: false,
                    tp2_filled: false,
                    tp1_fill_px: 0.0,
                    tp1_filled_qty: 0.0,
                    partial_realized_pnl: 0.0,
                    partial_exit_fee: 0.0,
                    ema_exit_px: 0.0,
                    ema_exit_period: 0,
                    ema_min_hold: 0,
                    is_live: true,
                },
            );
            lg.pending.insert(
                "LITUSDT".into(),
                crate::limitoco::PendingOrder {
                    sleeve: "B".into(),
                    symbol: "LITUSDT".into(),
                    side: -1,
                    limit_px: 2.0,
                    mark_px: 1.9,
                    dist_to_fill_pct: 5.0,
                    sl_px: 2.2,
                    tp_px: 1.9,
                    tp2_px: 0.0,
                    tp1_frac: 1.0,
                    sl_pct: 10.0,
                    tp_pct: 5.0,
                    expire_hours: 12,
                    max_hold_bars: 96,
                    age_hours: 0,
                    score: 0.1,
                    funding_bp: 0.5,
                    created_ts: 1,
                    reason: "t".into(),
                    exchange_order_id: Some(1),
                    client_order_id: Some("stars_e_b_LITUSDT_1".into()),
                    order_qty: 10.0,
                    signal_close: 1.95,
                    risk_mult: 1.0,
                },
            );
        }
        let lim_syms = st.limitoco_live_symbols().await;
        assert!(lim_syms.contains("JCTUSDT"));
        assert!(lim_syms.contains("LITUSDT"));
        assert_eq!(lim_syms.len(), 2);

        // Switch Squeeze to live with 1 open pos -> Limit-OCO sees WOOUSDT blocked
        {
            let mut sg = st.squeeze.lock().await;
            sg.config.mode = "live".into();
            sg.mode = "live".into();
            sg.positions.insert(
                "WOOUSDT".into(),
                crate::squeeze::types::SqueezePosition {
                    symbol: "WOOUSDT".into(),
                    side: 1,
                    entry_ts: 1,
                    last_fund_ts: 1,
                    entry_px: 0.2,
                    mark_px: 0.21,
                    ema_exit_px: 0.19,
                    qty: 500.0,
                    notional: 105.0,
                    risk_usd: 10.0,
                    sl_px: 0.18,
                    sl_pct: 0.1,
                    max_hold_hours: 168,
                    hold_bars: 1,
                    hold_hours: 1,
                    fee_usd: 0.1,
                    funding_usd: 0.2,
                    unreal_pnl: 5.0,
                    unreal_r: 0.5,
                    peak_r: 0.5,
                    entry_funding_bp: -2.0,
                    entry_vol_ratio: 3.0,
                    funding_interval_h: 8,
                    reason: "t".into(),
                    sl_order_id: Some(99),
                    is_live: true,
                },
            );
        }
        let sq_syms = st.squeeze_live_symbols().await;
        assert!(sq_syms.contains("WOOUSDT"));
        assert_eq!(sq_syms.len(), 1);

        let _ = std::fs::remove_dir_all(dir);
    }
}
