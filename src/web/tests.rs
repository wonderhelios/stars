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
        let st = AppState {
            auth_token: token.map(|s| s.to_string()),
            limitoco: Arc::new(Mutex::new(crate::limitoco::LimitOcoState::default())),
            shadow_path: Arc::new(shadow_path),
            live_path: Arc::new(live_path),
            limitoco_gate: Arc::new(Mutex::new(())),
            squeeze: Arc::new(Mutex::new(crate::squeeze::SqueezeState::default())),
            squeeze_path: Arc::new(squeeze_path),
            squeeze_gate: Arc::new(Mutex::new(())),
            live_marks: Arc::new(Mutex::new((0, std::collections::HashMap::new()))),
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
            "/js/views/squeeze.js",
            "/api/health",
        ] {
            let res = app
                .clone()
                .oneshot(Request::builder().uri(asset).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK, "asset {asset} failed");
        }

        // Protected API rejects missing token
        let unauth = app
            .clone()
            .oneshot(Request::builder().uri("/api/limitoco").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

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
                        serde_json::json!({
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
                            "sleeve_b_max_pos": 3,
                            "sleeve_c_max_pos": 3,
                            "c_coin_drop24_pct": 0.10,
                            "c_rsi2_max": 10.0,
                            "c_limit_atr": 0.75,
                            "c_tp_rr": 0.50,
                            "enabled_c": true,
                            "max_total_positions": 6
                        })
                        .to_string(),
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
}
