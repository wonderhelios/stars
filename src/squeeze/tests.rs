use super::engine::{causal_funding_interval_hours, snap_hour, strict_funding_sum};
use super::*;
use crate::limitoco::{Bar1h, HOUR_MS};
use std::collections::HashMap;

fn make_bars(closes: &[f64], spread: f64, qv: f64, start_ms: i64) -> Vec<Bar1h> {
    closes
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let o = if i > 0 { closes[i - 1] } else { c };
            Bar1h {
                open_time_ms: start_ms + (i as i64) * HOUR_MS,
                open: o,
                high: o.max(c) * (1.0 + spread),
                low: o.min(c) * (1.0 - spread),
                close: c,
                volume: qv / c.max(1e-9),
                quote_volume: qv,
            }
        })
        .collect()
}

#[test]
fn funding_interval_handles_ms_jitter_and_distinguishes_8h_vs_4h() {
    let base = 1_735_689_600_000i64; // exact UTC hour
    // Normal 8h settlements with Binance +1..15ms jitter
    let fev_8h = vec![
        (base + 3, -0.0001),
        (base + 8 * HOUR_MS + 14, -0.00012),
        (base + 16 * HOUR_MS + 7, -0.00015),
    ];
    assert_eq!(causal_funding_interval_hours(&fev_8h, base + 17 * HOUR_MS), Some(8));

    // Escalated 4h settlement -> rejected by only_8h_funding
    let fev_4h = vec![
        (base + 5, -0.0002),
        (base + 4 * HOUR_MS + 11, -0.0005),
    ];
    assert_eq!(causal_funding_interval_hours(&fev_4h, base + 5 * HOUR_MS), Some(4));

    // Strict causal funding sum NEVER credits entry-hour jittered settlement (t = base + 8h + 15ms)
    let entry_h = snap_hour(base + 8 * HOUR_MS);
    assert_eq!(strict_funding_sum(&fev_8h, entry_h, base + 8 * HOUR_MS), 0.0);
    // Only credits the NEXT settlement once bar reaches base + 16h
    assert!((strict_funding_sum(&fev_8h, entry_h, base + 16 * HOUR_MS) - (-0.00015)).abs() < 1e-12);
}

#[test]
fn squeeze_filters_commodities_4h_interval_and_runs_full_ema24_lifecycle() {
    let t0 = 1_735_689_600_000i64; // exact UTC 00:00
    let mut cfg = SqueezeConfig::default();
    cfg.running = true;
    cfg.capital = 10_000.0;
    let mut st = SqueezeState::new_with_config(cfg, t0);

    // 360 flat bars at 100.0, then a fresh 7d breakout on bar 360 with 3x volume
    let mut closes = vec![100.0; 360];
    closes.push(104.0); // idx 360: fresh 7d high breakout
    // Hold 9 bars above EMA24 (across the next 8h funding settlement at sig_ts + 9h), then drop below EMA24 on idx 370
    for _ in 0..9 {
        closes.push(106.0);
    }
    closes.push(101.0); // idx 370: still above SL, drops below EMA24 (~103.x)

    let mut bars_ok = make_bars(&closes, 0.006, 2_000_000.0, t0);
    bars_ok[360].quote_volume = 6_000_000.0; // 3x avg_qv24

    let bars_4h = bars_ok.clone();
    let bars_xau = bars_ok.clone();

    let mut bars_map = HashMap::new();
    bars_map.insert("SOLUSDT".into(), bars_ok);
    bars_map.insert("FASTUSDT".into(), bars_4h);
    bars_map.insert("XAUUSDT".into(), bars_xau);

    let sig_ts = t0 + 360 * HOUR_MS;
    let mut fund_map = HashMap::new();
    // SOLUSDT: authentic 8h settlements with Binance +1..15ms jitter:
    //   - sig_ts - 7h + 9ms  (-1.2bp)
    //   - sig_ts + 1h + 13ms (-2.0bp): exact bar_close jitter -> MUST be seen by signal & 8h interval,
    //                                  and MUST NOT be credited as phantom entry-bar funding!
    //   - sig_ts + 9h + 5ms  (-2.5bp): settled during hold -> MUST be credited!
    fund_map.insert(
        "SOLUSDT".into(),
        vec![
            (sig_ts - 7 * HOUR_MS + 9, -0.00012),
            (sig_ts + HOUR_MS + 13, -0.00020),
            (sig_ts + 9 * HOUR_MS + 5, -0.00025),
        ],
    );
    // FASTUSDT: escalated 4h funding -> MUST be blocked by only_8h_funding!
    fund_map.insert(
        "FASTUSDT".into(),
        vec![
            (sig_ts - 3 * HOUR_MS + 4, -0.00020),
            (sig_ts + HOUR_MS + 6, -0.00025),
        ],
    );
    // XAUUSDT: commodity -> MUST be excluded!
    fund_map.insert(
        "XAUUSDT".into(),
        vec![
            (sig_ts - 7 * HOUR_MS, -0.00020),
            (sig_ts + HOUR_MS, -0.00020),
        ],
    );

    let mut classes = HashMap::new();
    classes.insert("SOLUSDT".into(), "crypto".into());
    classes.insert("FASTUSDT".into(), "crypto".into());
    classes.insert("XAUUSDT".into(), "commodity".into());

    // Signal bar 360: enters ONLY SOLUSDT and captures its +13ms bar-close funding rate (-2.0bp)
    st.process_closed_bar_with_opts(sig_ts, &bars_map, &fund_map, &classes, None, true);
    assert!(st.positions.contains_key("SOLUSDT"), "SOLUSDT should enter");
    assert!((st.positions["SOLUSDT"].entry_funding_bp - (-2.0)).abs() < 1e-9);
    assert_eq!(st.positions["SOLUSDT"].funding_interval_h, 8);
    assert!(!st.positions.contains_key("FASTUSDT"), "4h-interval coin must be blocked");
    assert!(!st.positions.contains_key("XAUUSDT"), "commodity must be excluded");
    assert_eq!(st.funnel.interval_blocked, 1);

    // Next bar (361 = sig_ts + 1h): entry-hour jittered funding (+13ms) MUST NOT be credited!
    st.process_closed_bar_with_opts(sig_ts + HOUR_MS, &bars_map, &fund_map, &classes, None, true);
    assert_eq!(st.positions["SOLUSDT"].funding_usd, 0.0, "no phantom entry-bar funding");

    // Advance bars 362..=370: accrues real -2.5bp funding at sig_ts + 9h, then closes on EMA24 at bar 370
    for step in 2..=10i64 {
        st.process_closed_bar_with_opts(sig_ts + step * HOUR_MS, &bars_map, &fund_map, &classes, None, true);
    }
    assert!(st.positions.is_empty(), "SOLUSDT should exit via EMA24 after >=6 bars");
    assert_eq!(st.trades.len(), 1);
    let tr = &st.trades[0];
    assert_eq!(tr.symbol, "SOLUSDT");
    assert_eq!(tr.reason, "EMA24");
    assert!(tr.funding_usd > 0.0, "long must receive positive cashflow from negative funding");
    assert!(st.cooldowns.contains_key("SOLUSDT"));
}

#[test]
fn squeeze_client_oid_prefix_is_disjoint_from_limitoco_and_pure_curve_is_immune() {
    use crate::limitoco::binance::{
        make_client_oid, make_client_oid_with_prefix, CLIENT_OID_PREFIX, SQUEEZE_CLIENT_OID_PREFIX,
    };

    let lo_id = make_client_oid("sl", "B", "SOLUSDT", 1_750_000_000_000);
    let sq_id = make_client_oid_with_prefix(SQUEEZE_CLIENT_OID_PREFIX, "sl", "sq", "SOLUSDT", 1_750_000_000_000);
    assert!(lo_id.starts_with(CLIENT_OID_PREFIX));
    assert!(sq_id.starts_with(SQUEEZE_CLIENT_OID_PREFIX));
    assert!(!sq_id.starts_with(CLIENT_OID_PREFIX), "starsq_ MUST NOT match stars_ prefix!");
    assert!(!lo_id.starts_with(SQUEEZE_CLIENT_OID_PREFIX));

    // Legacy squeeze_shadow.json without `mode` / `pure_strategy_curve` defaults cleanly to shadow
    let legacy_cfg: SqueezeConfig = serde_json::from_str(r#"{"capital":2000,"top_n_liquid":150}"#).unwrap();
    assert_eq!(legacy_cfg.mode, "shadow");
    assert_eq!(legacy_cfg.top_n_liquid, 150);

    // Live Squeeze pure-strategy curve ignores external Binance balance / Limit-OCO PnL shifts
    let t0 = 1_750_000_000_000i64;
    let mut cfg = SqueezeConfig::default();
    cfg.mode = "live".into();
    cfg.capital = 15_000.0;
    let mut st = SqueezeState::new_with_config(cfg, t0);
    st.last_live_sync_ms = t0 + HOUR_MS;
    st.equity = 14_000.0; // e.g. Limit-OCO or withdrawal changed exchange equity by -$1,000
    st.realized_pnl = 250.0;
    st.recompute_stats(&HashMap::new(), t0 + 2 * HOUR_MS, true);
    assert!((st.pnl - 250.0).abs() < 1e-6);
    assert!((st.strategy_equity() - 15_250.0).abs() < 1e-6);
    assert!((st.history.last().unwrap().1 - 15_250.0).abs() < 1e-6);
}
