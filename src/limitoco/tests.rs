use super::*;
use std::collections::HashMap;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn contract_classification_excludes_us_stocks_and_keeps_commodities() {
        assert_eq!(
            classify_binance_contract(&json!({"symbol":"BTCUSDT","status":"TRADING","contractType":"PERPETUAL","quoteAsset":"USDT"})),
            "crypto"
        );
        assert_eq!(
            classify_binance_contract(&json!({"symbol":"XAUUSDT","status":"TRADING","contractType":"PERPETUAL","quoteAsset":"USDT","underlyingSubType":["TRADFI"]})),
            "commodity"
        );
        assert_eq!(
            classify_binance_contract(&json!({"symbol":"CLUSDT","status":"TRADING","contractType":"PERPETUAL","quoteAsset":"USDT"})),
            "commodity"
        );
        assert_eq!(
            classify_binance_contract(&json!({"symbol":"NVDAUSDT","status":"TRADING","contractType":"PERPETUAL","quoteAsset":"USDT"})),
            "stock"
        );
        assert_eq!(
            classify_binance_contract(&json!({"symbol":"FOOEQUSDT","status":"TRADING","contractType":"PERPETUAL","quoteAsset":"USDT","underlyingSubType":["EQUITY"]})),
            "stock"
        );
        assert_eq!(
            classify_binance_contract(&json!({"symbol":"USDCUSDT","status":"TRADING","contractType":"PERPETUAL","quoteAsset":"USDT"})),
            "excluded"
        );
    }

    #[test]
    fn truncation_invariance_proves_zero_lookahead() {
        let closes: Vec<f64> = (0..520)
            .map(|i| 100.0 + 15.0 * ((i as f64) / 25.0).sin() + 0.03 * (i as f64))
            .collect();
        let bars_full = make_bars(&closes, 0.005, 2_000_000.0, 1_700_000_000_000);
        let funding_full: Vec<(i64, f64)> = (0..520)
            .step_by(8)
            .map(|i| (bars_full[i].open_time_ms, 0.0001 * (i as f64).cos()))
            .collect();

        let cut = 381usize;
        let idx = cut - 1;
        let cut_close = bars_full[idx].open_time_ms + HOUR_MS;
        let bars_trunc = &bars_full[..cut];
        let funding_trunc: Vec<(i64, f64)> = funding_full
            .iter()
            .copied()
            .filter(|&(t, _)| t <= cut_close + 5_000)
            .collect();

        let full = compute_indicators(&bars_full, &funding_full, 0.35, 72);
        let trunc = compute_indicators(bars_trunc, &funding_trunc, 0.35, 72);

        assert!((full.ema168[idx] - trunc.ema168[idx]).abs() < 1e-12);
        assert!((full.ema336[idx] - trunc.ema336[idx]).abs() < 1e-12);
        assert!((full.atr24[idx] - trunc.atr24[idx]).abs() < 1e-12);
        assert!((full.rsi2_d[idx] - trunc.rsi2_d[idx]).abs() < 1e-12);
        assert!((full.avg_qv24[idx] - trunc.avg_qv24[idx]).abs() < 1e-12);
        assert!((full.avg_daily_qv7[idx] - trunc.avg_daily_qv7[idx]).abs() < 1e-12);
        assert_eq!(full.split_block[idx], trunc.split_block[idx]);
        assert!((full.last_funding[idx] - trunc.last_funding[idx]).abs() < 1e-12);
    }

    #[test]
    fn funding_alignment_captures_bar_close_jitter_without_future_leak() {
        let bars = make_bars(&[100.0; 10], 0.002, 1_000_000.0, 0);
        // Bar 0 closes at HOUR_MS; Binance stamps the bar-close settlement at HOUR_MS + 1ms (e.g. PARTIUSDT -3.78bp).
        // Future settlement at 2*HOUR_MS + 2ms MUST NOT leak into bar 0.
        let ind = compute_indicators(
            &bars,
            &[
                (0, 0.00005),
                (HOUR_MS + 1, -0.000378),
                (2 * HOUR_MS + 2, -0.0012),
            ],
            0.35,
            72,
        );
        assert!((ind.last_funding[0] - (-0.000378)).abs() < 1e-12);
        assert!((ind.last_funding[1] - (-0.0012)).abs() < 1e-12);
    }

    #[test]
    fn sleeve_a_btc_ema336_guard_and_sleeve_b_short_rip() {
        let cfg = LimitOcoConfig::default();
        let mut closes = vec![100.0; 350];
        for i in 0..10 {
            closes.push(100.0 + ((i + 1) as f64) * 0.2);
        }
        let mut bars = make_bars(&closes, 0.006, 1_500_000.0, 1_700_000_000_000);
        let last_idx = bars.len() - 1;
        bars[last_idx] = Bar1h {
            open_time_ms: bars[last_idx].open_time_ms,
            open: 102.0,
            high: 106.0,
            low: 101.8,
            close: 105.5,
            volume: 30_000.0,
            quote_volume: 3_500_000.0,
        };
        let ind = compute_indicators(&bars, &[(bars[0].open_time_ms, 0.00002)], 0.35, 72);

        // Fix 1: BTC < EMA336 blocks A_Long
        let btc_chop = BtcRegime {
            bar_ts: bars[last_idx].open_time_ms,
            price: 95_000.0,
            ema168: 94_000.0,
            ema336: 98_000.0,
            bull_ok: false,
            short_ok: false,
            ..Default::default()
        };
        let (sig_blk, tag_blk) = detect_sleeve_a("ETHUSDT", &bars, &ind, last_idx, &btc_chop, &cfg);
        assert!(sig_blk.is_none());
        assert_eq!(tag_blk, "a_btc_blocked");

        // BTC > EMA168 & EMA336 allows A_Long
        let btc_bull = BtcRegime { bull_ok: true, ..btc_chop };
        let (sig_ok, tag_ok) = detect_sleeve_a("ETHUSDT", &bars, &ind, last_idx, &btc_bull, &cfg);
        assert_eq!(tag_ok, "ok");
        let s = sig_ok.unwrap();
        assert_eq!(s.side, 1);
        assert!((s.tp_pct / s.sl_pct - 1.2).abs() < 1e-6);

        // Sleeve B ShortRip: downtrend (< EMA336) + 72h +10% rip + RSI2=100
        let mut b_closes: Vec<f64> = (0..300).map(|i| 200.0 - 0.25 * (i as f64)).collect();
        let rip_base = *b_closes.last().unwrap();
        for k in 1..=72 {
            b_closes.push(rip_base * (1.0 + 0.10 * (k as f64) / 72.0));
        }
        let b_bars = make_bars(&b_closes, 0.005, 2_000_000.0, 1_700_000_000_000);
        let b_ind = compute_indicators(&b_bars, &[(b_bars[0].open_time_ms, 0.0001)], 0.35, 72);
        let (sig_b, tag_b) = detect_sleeve_b("SOLUSDT", &b_bars, &b_ind, b_bars.len() - 1, &cfg);
        assert_eq!(tag_b, "ok");
        let sb = sig_b.unwrap();
        assert_eq!(sb.side, -1);
        assert!((sb.tp_pct / sb.sl_pct - 0.40).abs() < 1e-6);
    }

    #[test]
    fn sleeve_a_btc_24h_crash_guard_blocks_floor_shorts_at_minus_6pct() {
        use super::super::signals::build_btc_regime;

        // Legacy config JSON without `btc_crash_guard_pct` must default to 0.06 (-6%).
        let legacy: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live"}"#).unwrap();
        assert!((legacy.btc_crash_guard_pct - 0.06).abs() < 1e-12);

        let cfg = LimitOcoConfig::default();
        let t0 = 1_735_689_600_000i64;

        // Build a clean 7d-low breakdown bar for XMRUSDT with positive funding (+4bp)
        let mut xmr_closes = vec![100.0; 360];
        xmr_closes.push(94.0);
        let mut xmr_bars = make_bars(&xmr_closes, 0.008, 2_000_000.0, t0);
        let last = xmr_bars.len() - 1;
        xmr_bars[last].quote_volume = 5_000_000.0; // 2.5x volume
        let xmr_ind = compute_indicators(&xmr_bars, &[(t0, 0.0004)], 0.35, 72);

        // Case 1: BTC downtrend with moderate 24h drop (-4.5%) -> guard OFF, Sleeve A Short ALLOWED
        let mut btc_mod = vec![60_000.0; 361];
        for i in 0..24 {
            let frac = (i + 1) as f64 / 24.0;
            btc_mod[337 + i] = 60_000.0 * (1.0 - 0.045 * frac);
        }
        let btc_mod_bars = make_bars(&btc_mod, 0.004, 100_000_000.0, t0);
        let btc_mod_ind = compute_indicators(&btc_mod_bars, &[], 0.35, 72);
        let reg_mod = build_btc_regime(&btc_mod_bars, &btc_mod_ind, last, btc_mod_bars[last].open_time_ms, &cfg);
        assert!(reg_mod.short_ok);
        assert!(!reg_mod.crash_guard_active);
        let (sig_ok, tag_ok) = detect_sleeve_a("XMRUSDT", &xmr_bars, &xmr_ind, last, &reg_mod, &cfg);
        assert_eq!(tag_ok, "ok");
        assert_eq!(sig_ok.unwrap().side, -1);

        // Case 2: BTC systemic panic crash (-6.5% in 24h) -> guard ACTIVE, Sleeve A floor short BLOCKED
        let mut btc_crash = vec![60_000.0; 361];
        for i in 0..24 {
            let frac = (i + 1) as f64 / 24.0;
            btc_crash[337 + i] = 60_000.0 * (1.0 - 0.065 * frac);
        }
        let btc_crash_bars = make_bars(&btc_crash, 0.004, 100_000_000.0, t0);
        let btc_crash_ind = compute_indicators(&btc_crash_bars, &[], 0.35, 72);
        let reg_crash = build_btc_regime(&btc_crash_bars, &btc_crash_ind, last, btc_crash_bars[last].open_time_ms, &cfg);
        assert!(reg_crash.short_ok);
        assert!(reg_crash.crash_guard_active);
        assert!(reg_crash.label.contains("暴跌防追空"));
        let (sig_blk, tag_blk) = detect_sleeve_a("XMRUSDT", &xmr_bars, &xmr_ind, last, &reg_crash, &cfg);
        assert!(sig_blk.is_none());
        assert_eq!(tag_blk, "a_crash_blocked");
    }

    #[test]
    fn shadow_lifecycle_fill_tp_cooldown_and_daily_breaker() {
        let cfg = LimitOcoConfig {
            running: true,
            capital: 10_000.0,
            risk_tier: "1.5x".into(),
            risk_per_trade: 0.012,
            max_pos_lev: 2.2,
            max_total_gross_lev: 6.0,
            cooldown_hours: 72,
            daily_loss_limit_r: 2.0,
            ..Default::default()
        };
        let t0 = 1_735_689_600_000i64; // 2025-01-01 00:00 UTC
        let mut st = LimitOcoState::new_with_config(cfg, t0);

        let btc_bars = make_bars(&[100_000.0; 365], 0.002, 50_000_000.0, t0);
        let mut eth_bars = make_bars(&[100.0; 365], 0.004, 5_000_000.0, t0);

        st.pending.insert(
            "ETHUSDT".into(),
            PendingOrder {
                sleeve: "A".into(),
                symbol: "ETHUSDT".into(),
                side: 1,
                limit_px: 99.0,
                mark_px: 100.0,
                dist_to_fill_pct: 1.0,
                sl_px: 95.0,
                tp_px: 107.8,
                sl_pct: 4.04,
                tp_pct: 8.89,
                expire_hours: 12,
                max_hold_bars: 168,
                age_hours: 0,
                score: 2.0,
                funding_bp: 0.0,
                created_ts: btc_bars[350].open_time_ms,
                reason: "test".into(),
                exchange_order_id: None,
                client_order_id: None,
                order_qty: 0.0,
            },
        );

        let b351_ts = eth_bars[351].open_time_ms;
        eth_bars[351] = Bar1h {
            open_time_ms: b351_ts,
            open: 100.0,
            high: 101.0,
            low: 98.5,
            close: 100.2,
            volume: 50_000.0,
            quote_volume: 5_000_000.0,
        };
        let mut bm = HashMap::new();
        bm.insert("BTCUSDT".into(), btc_bars.clone());
        bm.insert("ETHUSDT".into(), eth_bars.clone());
        let mut ac = HashMap::new();
        ac.insert("BTCUSDT".into(), "crypto".into());
        ac.insert("ETHUSDT".into(), "crypto".into());

        st.process_closed_bar(b351_ts, &bm, &HashMap::new(), &ac, None);
        assert!(st.positions.contains_key("ETHUSDT"));
        assert!((st.positions["ETHUSDT"].risk_usd - 120.0).abs() < 0.05);

        let b352_ts = eth_bars[352].open_time_ms;
        eth_bars[352] = Bar1h {
            open_time_ms: b352_ts,
            open: 100.2,
            high: 108.5,
            low: 100.0,
            close: 108.0,
            volume: 50_000.0,
            quote_volume: 5_000_000.0,
        };
        bm.insert("ETHUSDT".into(), eth_bars);
        st.process_closed_bar(b352_ts, &bm, &HashMap::new(), &ac, None);
        assert!(!st.positions.contains_key("ETHUSDT"));
        assert_eq!(st.trades.len(), 1);
        assert_eq!(st.trades[0].reason, "TP");
        assert!(st.trades[0].r_mult > 2.1);
        assert_eq!(st.cooldowns["A:ETHUSDT"], b352_ts + HOUR_MS + 72 * HOUR_MS);

        // Trigger daily breaker via simulated SLs on same UTC day
        let dummy = OpenPosition {
            sleeve: "B".into(),
            symbol: "SOLUSDT".into(),
            asset_class: "crypto".into(),
            side: -1,
            entry_ts: b352_ts,
            last_fund_ts: b352_ts,
            entry_px: 100.0,
            mark_px: 100.0,
            qty: 20.0,
            notional: 2000.0,
            risk_usd: 100.0,
            sl_px: 105.0,
            tp_px: 92.5,
            sl_pct: 5.0,
            tp_pct: 7.5,
            max_hold_bars: 96,
            max_hold_hours: 96,
            hold_bars: 1,
            hold_hours: 1,
            fee_usd: 0.4,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: "test".into(),
            sl_order_id: None,
            tp_order_id: None,
            is_live: false,
        };
        for k in 1..=5 {
            st.record_closed_trade(b352_ts + k * HOUR_MS, &dummy, 105.0, 2.1, -100.0, "SL");
        }
        assert!(st.daily_breaker_active);
        st.roll_daily_breaker(b352_ts + 2 * DAY_MS);
        assert!(!st.daily_breaker_active);
    }

    #[test]
    fn gtx_passivity_rejects_impossible_post_only_orders() {
        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), 1_735_689_600_000);
        // Short signal @ 0.045752 when live market is already 0.046100 -> MUST be rejected (GTX Sell must be > mark!)
        let short_sig = SignalOrder {
            sleeve: "B".into(),
            symbol: "SKYUSDT".into(),
            side: -1,
            limit_px: 0.045752,
            sl_px: 0.048928,
            tp_px: 0.040988,
            expire_bars: 12,
            max_hold_bars: 96,
            score: 0.126,
            sl_pct: 0.069,
            tp_pct: 0.104,
            signal_close: 0.04554,
            atr24: 0.00106,
            funding_rate: 0.00005,
            reason: "test".into(),
        };
        assert!(!st.place_pending(short_sig.clone(), 1_735_689_600_000, Some(0.0461)));
        assert!(st.pending.is_empty());
        assert_eq!(st.events.last().unwrap().kind, "GTX_REJECT");

        // Same Short signal @ 0.045752 when live market is 0.04550 (below ask) -> ACCEPTED!
        assert!(st.place_pending(short_sig, 1_735_689_600_000, Some(0.04550)));
        assert!(st.pending.contains_key("SKYUSDT"));
        assert!(st.pending["SKYUSDT"].dist_to_fill_pct > 0.0);

        // Long signal @ 100.0 when live market is already 99.5 -> MUST be rejected (GTX Buy must be < mark!)
        let long_sig = SignalOrder {
            sleeve: "A".into(),
            symbol: "ETHUSDT".into(),
            side: 1,
            limit_px: 100.0,
            sl_px: 95.0,
            tp_px: 111.0,
            expire_bars: 12,
            max_hold_bars: 168,
            score: 2.0,
            sl_pct: 0.05,
            tp_pct: 0.11,
            signal_close: 100.5,
            atr24: 1.4,
            funding_rate: 0.0,
            reason: "test".into(),
        };
        assert!(!st.place_pending(long_sig, 1_735_689_600_000, Some(99.5)));
        assert!(!st.pending.contains_key("ETHUSDT"));
    }

    #[test]
    fn intrabar_marks_fill_resting_gtx_and_close_oco_immediately() {
        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), 1_735_689_600_000);
        let sig = SignalOrder {
            sleeve: "B".into(),
            symbol: "SKYUSDT".into(),
            side: -1,
            limit_px: 0.045752,
            sl_px: 0.048928,
            tp_px: 0.040988,
            expire_bars: 12,
            max_hold_bars: 96,
            score: 0.126,
            sl_pct: 0.0694,
            tp_pct: 0.1041,
            signal_close: 0.04554,
            atr24: 0.00106,
            funding_rate: 0.00005,
            reason: "test".into(),
        };
        // Legitimately placed at 01:00 while mark was 0.04554 (below sell limit)
        assert!(st.place_pending(sig, 1_735_689_600_000, Some(0.04554)));
        assert!(st.pending.contains_key("SKYUSDT"));

        // 15 minutes later mark rises to 0.0461 -> fills immediately into active short position!
        let mut marks = HashMap::new();
        marks.insert("SKYUSDT".into(), 0.0461);
        let mut ac = HashMap::new();
        ac.insert("SKYUSDT".into(), "crypto".into());
        st.process_intrabar_marks(&marks, &ac, 1_735_689_600_000 + 15 * 60_000);
        assert!(!st.pending.contains_key("SKYUSDT"));
        assert!(st.positions.contains_key("SKYUSDT"));
        assert!((st.positions["SKYUSDT"].entry_px - 0.045752).abs() < 1e-9);

        // Later mark drops to 0.04090 (< tp_px * 0.9998) -> TP triggers immediately!
        marks.insert("SKYUSDT".into(), 0.04090);
        st.process_intrabar_marks(&marks, &ac, 1_735_689_600_000 + 45 * 60_000);
        assert!(!st.positions.contains_key("SKYUSDT"));
        assert_eq!(st.trades.len(), 1);
        assert_eq!(st.trades[0].reason, "TP");
        assert!(st.trades[0].r_mult > 1.4);
    }

    #[test]
    fn sleeve_b_partial_runaway_cancels_at_60pct_while_sleeve_a_stays_at_100pct() {
        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), 1_735_689_600_000);
        assert!((st.config.b_pend_runaway_frac - 0.60).abs() < 1e-9);
        assert!((st.config.daily_loss_limit_r - 6.0).abs() < 1e-9);

        // Sleeve B short: limit=100, tp=90 -> 60% runaway threshold = 94.0
        let sig_b = SignalOrder {
            sleeve: "B".into(),
            symbol: "BSYMUSDT".into(),
            side: -1,
            limit_px: 100.0,
            sl_px: 111.11,
            tp_px: 90.0,
            expire_bars: 12,
            max_hold_bars: 96,
            score: 0.10,
            sl_pct: 0.1111,
            tp_pct: 0.10,
            signal_close: 99.0,
            atr24: 4.0,
            funding_rate: 0.0,
            reason: "test_b".into(),
        };
        // Sleeve A short: limit=100, tp=90 -> stays at 100% (90.0)
        let sig_a = SignalOrder {
            sleeve: "A".into(),
            symbol: "ASYMUSDT".into(),
            side: -1,
            limit_px: 100.0,
            sl_px: 108.33,
            tp_px: 90.0,
            expire_bars: 12,
            max_hold_bars: 168,
            score: 3.0,
            sl_pct: 0.0833,
            tp_pct: 0.10,
            signal_close: 99.0,
            atr24: 3.0,
            funding_rate: 0.0,
            reason: "test_a".into(),
        };
        assert!(st.place_pending(sig_b, 1_735_689_600_000, Some(99.0)));
        assert!(st.place_pending(sig_a, 1_735_689_600_000, Some(99.0)));

        // Mark drops to 95.0 (50% of TP): neither should cancel
        let mut marks = HashMap::new();
        marks.insert("BSYMUSDT".into(), 95.0);
        marks.insert("ASYMUSDT".into(), 95.0);
        let mut ac = HashMap::new();
        ac.insert("BSYMUSDT".into(), "crypto".into());
        ac.insert("ASYMUSDT".into(), "crypto".into());
        st.process_intrabar_marks(&marks, &ac, 1_735_689_600_000 + 5 * 60_000);
        assert!(st.pending.contains_key("BSYMUSDT"));
        assert!(st.pending.contains_key("ASYMUSDT"));

        // Mark drops to 93.8 (62% of TP): Sleeve B MUST cancel as RUNAWAY; Sleeve A MUST remain
        marks.insert("BSYMUSDT".into(), 93.8);
        marks.insert("ASYMUSDT".into(), 93.8);
        st.process_intrabar_marks(&marks, &ac, 1_735_689_600_000 + 10 * 60_000);
        assert!(!st.pending.contains_key("BSYMUSDT"), "Sleeve B should cancel at >=60% TP distance");
        assert!(st.pending.contains_key("ASYMUSDT"), "Sleeve A must stay resting until full TP");
        assert_eq!(st.funnel.runaway, 1);
        assert_eq!(st.events.last().unwrap().kind, "RUNAWAY");

        // Mark drops to 89.9 (past full TP): now Sleeve A cancels
        marks.insert("ASYMUSDT".into(), 89.9);
        st.process_intrabar_marks(&marks, &ac, 1_735_689_600_000 + 15 * 60_000);
        assert!(!st.pending.contains_key("ASYMUSDT"));
        assert_eq!(st.funnel.runaway, 2);
    }

    #[test]
    fn v20_state_load_migrates_breaker_3r_to_6r_and_defaults_brun_60() {
        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), 1_735_689_600_000);
        st.version = "v2.0-rust-ultrawr-dyn80-sl14".into();
        st.config.daily_loss_limit_r = 3.0;
        let tmp = std::env::temp_dir().join(format!("stars_limitoco_mig_{}.json", std::process::id()));
        // Strip b_pend_runaway_frac to simulate legacy v2.0 persisted file
        let mut val = serde_json::to_value(&st).unwrap();
        val["config"].as_object_mut().unwrap().remove("b_pend_runaway_frac");
        std::fs::write(&tmp, serde_json::to_vec(&val).unwrap()).unwrap();

        let loaded = LimitOcoState::load(&tmp);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(loaded.version, ENGINE_VERSION);
        assert!((loaded.config.daily_loss_limit_r - 6.0).abs() < 1e-9);
        assert!((loaded.config.b_pend_runaway_frac - 0.60).abs() < 1e-9);
    }

    #[test]
    fn binance_precision_rounding_and_hmac_signing_are_exact() {
        use super::binance::{parse_symbol_filter, round_price, round_qty_floor, RoundMode};
        let sym_json = json!({
            "symbol": "ETHUSDT",
            "filters": [
                {"filterType": "PRICE_FILTER", "tickSize": "0.01"},
                {"filterType": "LOT_SIZE", "stepSize": "0.001", "minQty": "0.001"},
                {"filterType": "MIN_NOTIONAL", "notional": "20"}
            ]
        });
        let flt = parse_symbol_filter(&sym_json);
        assert_eq!(flt.price_decimals, 2);
        assert_eq!(flt.qty_decimals, 3);
        assert!((flt.min_notional - 20.0).abs() < 1e-9);

        let (p_up, s_up) = round_price(1729.451, &flt, RoundMode::Ceil);
        assert!((p_up - 1729.46).abs() < 1e-9);
        assert_eq!(s_up, "1729.46");

        let (p_dn, s_dn) = round_price(1729.459, &flt, RoundMode::Floor);
        assert!((p_dn - 1729.45).abs() < 1e-9);
        assert_eq!(s_dn, "1729.45");

        let (q, qs) = round_qty_floor(0.2689, &flt);
        assert!((q - 0.268).abs() < 1e-9);
        assert_eq!(qs, "0.268");

        // Verify Binance Algo Order API response parsing (STOP_MARKET migrated off /fapi/v1/order)
        let algo = super::binance::parse_algo_order(&json!({
            "algoId": 145110023,
            "clientAlgoId": "stars_sl_a_VVVUSDT_12345",
            "symbol": "VVVUSDT",
            "side": "BUY",
            "algoStatus": "NEW",
            "type": "STOP_MARKET",
            "triggerPrice": "25.025",
            "actualPrice": "0.00000"
        }));
        assert_eq!(algo.order_id, 145110023);
        assert_eq!(algo.client_order_id, "stars_sl_a_VVVUSDT_12345");
        assert_eq!(algo.status, "NEW");
        assert!((algo.stop_price - 25.025).abs() < 1e-9);
    }

    #[test]
    fn sleeve_b_v22_requires_positive_funding_and_uses_wide_sl_tight_tp() {
        let mut bars = Vec::with_capacity(420);
        let t0 = 1_735_689_600_000i64;
        // 350 bars drifting down from 200 -> 100 so EMA336 stays well above 110,
        // then 72h rip +10% (from 100 -> 110) with high daily RSI2 >= 90 and ~3.8% ATR (4.5*ATR ~= 17% SL)
        for i in 0..420usize {
            let close = if i < 348 {
                200.0 - (i as f64) * (100.0 / 348.0)
            } else {
                100.0 + ((i - 347) as f64) * (10.0 / 72.0)
            };
            bars.push(Bar1h {
                open_time_ms: t0 + (i as i64) * HOUR_MS,
                open: close,
                high: close * 1.022,
                low: close * 0.978,
                close,
                volume: 50_000.0,
                quote_volume: 5_000_000.0,
            });
        }
        let idx = bars.len() - 1;
        let cfg = LimitOcoConfig::default();
        assert!((cfg.b_max_sl_pct - 0.20).abs() < 1e-9);
        assert!((cfg.max_sl_pct_for("B") - 0.20).abs() < 1e-9);
        assert!((cfg.max_sl_pct_for("A") - 0.14).abs() < 1e-9);

        // Negative funding (-1bp) must now be blocked under V2.2 PosF Sleeve B
        let neg_ind = compute_indicators(&bars, &[(bars[idx].open_time_ms, -0.0001)], 0.35, 72);
        let (sig_neg, tag_neg) = detect_sleeve_b("RIPUSDT", &bars, &neg_ind, idx, &cfg);
        assert!(sig_neg.is_none());
        assert_eq!(tag_neg, "b_fund_blocked");

        // Positive funding (+1bp) passes, uses SL=4.5*ATR / TP=0.40R, and accepts 14% < SL <= 20%
        let pos_ind = compute_indicators(&bars, &[(bars[idx].open_time_ms, 0.0001)], 0.35, 72);
        let (sig_pos, tag_pos) = detect_sleeve_b("RIPUSDT", &bars, &pos_ind, idx, &cfg);
        assert_eq!(tag_pos, "ok");
        let sig = sig_pos.expect("expected valid V2.2 Sleeve B signal");
        assert_eq!(sig.side, -1);
        let atr = pos_ind.atr24[idx];
        let expected_lim = bars[idx].close + 0.20 * atr;
        let expected_r = 4.5 * atr;
        assert!((sig.limit_px - expected_lim).abs() < 1e-9);
        assert!((sig.sl_px - (expected_lim + expected_r)).abs() < 1e-9);
        assert!((sig.tp_px - (expected_lim - 0.40 * expected_r)).abs() < 1e-9);
        assert!(sig.sl_pct > 0.14 && sig.sl_pct <= 0.20);
    }

    #[test]
    fn live_free2x_queue_and_score_priority_replacement() {
        use super::live_exec::{excess_live_pending_to_cancel, plan_live_pending_slot};

        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), 1_735_689_600_000);
        let mk_pos = |sym: &str, slv: &str| OpenPosition {
            sleeve: slv.into(),
            symbol: sym.into(),
            asset_class: "crypto".into(),
            side: -1,
            entry_ts: 1,
            last_fund_ts: 1,
            entry_px: 100.0,
            mark_px: 100.0,
            qty: 1.0,
            notional: 100.0,
            risk_usd: 10.0,
            sl_px: 110.0,
            tp_px: 96.0,
            sl_pct: 10.0,
            tp_pct: 4.0,
            max_hold_bars: 96,
            max_hold_hours: 96,
            hold_bars: 1,
            hold_hours: 1,
            fee_usd: 0.0,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: "t".into(),
            sl_order_id: Some(1),
            tp_order_id: Some(2),
            is_live: true,
        };
        let mk_pend = |sym: &str, slv: &str, score: f64| PendingOrder {
            sleeve: slv.into(),
            symbol: sym.into(),
            side: -1,
            limit_px: 101.0,
            mark_px: 100.0,
            dist_to_fill_pct: 1.0,
            sl_px: 110.0,
            tp_px: 97.4,
            sl_pct: 8.9,
            tp_pct: 3.56,
            expire_hours: 12,
            max_hold_bars: 96,
            age_hours: 1,
            score,
            funding_bp: 1.0,
            created_ts: 1,
            reason: "t".into(),
            exchange_order_id: Some(10),
            client_order_id: Some("cid".into()),
            order_qty: 1.0,
        };

        // Sleeve B max=2, open=1 -> free=1 -> free_2x allows 2 racing pending orders
        st.positions.insert("OPEN1".into(), mk_pos("OPEN1", "B"));
        assert_eq!(plan_live_pending_slot(&st, "B", -1, 0.10), Ok(None));
        st.pending.insert("P1".into(), mk_pend("P1", "B", 0.10));
        assert_eq!(plan_live_pending_slot(&st, "B", -1, 0.15), Ok(None));
        st.pending.insert("P2".into(), mk_pend("P2", "B", 0.15));

        // Queue is now full (2/2): lower-score rejected, higher-score replaces lowest-score P1
        assert_eq!(plan_live_pending_slot(&st, "B", -1, 0.08), Err(()));
        assert_eq!(plan_live_pending_slot(&st, "B", -1, 0.25), Ok(Some("P1".into())));

        // If 3 pending somehow exist with free=1, excess_live_pending_to_cancel trims lowest score only
        st.pending.insert("P3".into(), mk_pend("P3", "B", 0.25));
        assert_eq!(excess_live_pending_to_cancel(&st), vec!["P1".to_string()]);

        // Once 2nd Sleeve B position opens (free=0), ALL remaining B pending orders cancel immediately
        st.positions.insert("OPEN2".into(), mk_pos("OPEN2", "B"));
        assert_eq!(plan_live_pending_slot(&st, "B", -1, 0.99), Err(()));
        let mut canceled = excess_live_pending_to_cancel(&st);
        canceled.sort();
        assert_eq!(canceled, vec!["P1".to_string(), "P2".to_string(), "P3".to_string()]);
    }

    #[test]
    fn history_curve_records_at_5min_resolution_and_updates_live_tip() {
        let t0 = 1_735_689_600_000i64; // exact 5m boundary (00:00:00 UTC)
        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), t0);
        assert_eq!(st.history.len(), 1);

        // Regression test: continuous 30s ticks over 15 minutes MUST append 1 point per 5m bucket
        // (never sliding-window overwrite forever!)
        for step in 1..=30i64 {
            st.record_history_point(t0 + step * 30_000, 10_000.0 + (step as f64) * 5.0, 0.5);
        }
        // Buckets covered: 00:00 (initial), 00:05, 00:10, 00:15 -> 4 distinct points
        assert_eq!(st.history.len(), 4);
        assert!((st.history.last().unwrap().1 - 10_150.0).abs() < 1e-6);

        // 10s later in the same 00:15 bucket -> updates live tip in place
        st.record_history_point(t0 + 15 * 60_000 + 10_000, 10_275.25, 0.61);
        assert_eq!(st.history.len(), 4);
        assert!((st.history.last().unwrap().1 - 10_275.25).abs() < 1e-6);
    }

    #[test]
    fn live_p0_helpers_cover_algo_sl_trigger_vwap_and_cross_leverage() {
        use super::binance::BinanceTradeFill;
        use super::live_exec::{closing_fills_vwap, is_algo_sl_triggered, live_target_leverage};

        // Algo SL status matching covers TRIGGERING / EXECUTED in addition to terminal states
        assert!(is_algo_sl_triggered("TRIGGERING"));
        assert!(is_algo_sl_triggered("TRIGGERED"));
        assert!(is_algo_sl_triggered("FINISHED"));
        assert!(is_algo_sl_triggered("EXECUTED"));
        assert!(!is_algo_sl_triggered("NEW"));
        assert!(!is_algo_sl_triggered("WORKING"));

        // Quantity-weighted VWAP across multi-fill SL execution (like MONUSDT)
        let fills = vec![
            BinanceTradeFill {
                symbol: "MONUSDT".into(),
                order_id: 1,
                price: 0.00959,
                qty: 100_000.0,
                realized_pnl: -120.0,
                commission: 0.48,
                commission_asset: "USDT".into(),
                time: 1000,
            },
            BinanceTradeFill {
                symbol: "MONUSDT".into(),
                order_id: 1,
                price: 0.00962,
                qty: 190_010.0,
                realized_pnl: -235.0,
                commission: 0.91,
                commission_asset: "USDT".into(),
                time: 1001,
            },
        ];
        let vwap = closing_fills_vwap(&fills).expect("expected VWAP");
        let expected = (0.00959 * 100_000.0 + 0.00962 * 190_010.0) / 290_010.0;
        assert!((vwap - expected).abs() < 1e-9);

        // Cross margin leverage covers max_total_gross_lev (6x..10x) instead of capping at 3x
        assert_eq!(live_target_leverage(4.5), 6);
        assert_eq!(live_target_leverage(6.0), 6);
        assert_eq!(live_target_leverage(8.0), 8);
        assert_eq!(live_target_leverage(12.0), 10);
    }

    #[test]
    fn closed_trade_records_exit_slippage_usd_and_bps() {
        let t0 = 1_735_689_600_000i64;
        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), t0);

        // 1) Short SL adverse slippage (MONUSDT-like: SL 0.00902, actual fill 0.0096093)
        let short_pos = OpenPosition {
            sleeve: "B".into(),
            symbol: "MONUSDT".into(),
            asset_class: "crypto".into(),
            side: -1,
            entry_ts: t0,
            last_fund_ts: t0,
            entry_px: 0.00839,
            mark_px: 0.0096093,
            qty: 290_010.0,
            notional: 290_010.0 * 0.00839,
            risk_usd: 181.6,
            sl_px: 0.00902,
            tp_px: 0.00813,
            sl_pct: 0.075,
            tp_pct: 0.031,
            max_hold_bars: 96,
            max_hold_hours: 96,
            hold_bars: 1,
            hold_hours: 1,
            fee_usd: 0.49,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: "test".into(),
            sl_order_id: None,
            tp_order_id: None,
            is_live: true,
        };
        let pnl_sl = short_pos.qty * (short_pos.entry_px - 0.0096093);
        st.record_closed_trade(t0 + HOUR_MS, &short_pos, 0.0096093, 1.39, pnl_sl, "SL");
        let tr_sl = st.trades.last().unwrap();
        let expected_slip_usd = 290_010.0 * (0.00902 - 0.0096093); // ~ -$170.90
        let expected_slip_bps = (0.00902 - 0.0096093) / 0.00902 * 10_000.0; // ~ -653.3 bp
        assert!((tr_sl.expected_exit_px - 0.00902).abs() < 1e-12);
        assert!((tr_sl.slippage_usd - expected_slip_usd).abs() < 1e-6);
        assert!((tr_sl.slippage_bps - expected_slip_bps).abs() < 1e-6);

        // 2) Long TP filled exactly at limit TP -> 0 slippage
        let long_pos = OpenPosition {
            side: 1,
            symbol: "BTCUSDT".into(),
            entry_px: 100_000.0,
            sl_px: 95_000.0,
            tp_px: 106_000.0,
            qty: 0.1,
            ..short_pos
        };
        st.record_closed_trade(t0 + 2 * HOUR_MS, &long_pos, 106_000.0, 2.12, 600.0, "TP");
        let tr_tp = st.trades.last().unwrap();
        assert!((tr_tp.expected_exit_px - 106_000.0).abs() < 1e-12);
        assert!(tr_tp.slippage_usd.abs() < 1e-9);
        assert!(tr_tp.slippage_bps.abs() < 1e-9);

        // Cumulative slippage equals sum of both trades
        assert!((st.total_slippage_usd - expected_slip_usd).abs() < 1e-6);
    }

    #[test]
    fn same_tick_newly_filled_guard_prevents_stale_manual_close_race() {
        use super::live_exec::should_skip_stale_position_reconcile;
        use std::collections::HashSet;

        let ts_ms = 1_796_408_630_276i64;
        let mut newly_filled = HashSet::new();
        newly_filled.insert("XRPUSDT".to_string());

        // Just promoted in Step 1 of this tick -> MUST skip Step 2 stale-snapshot reconciliation
        assert!(should_skip_stale_position_reconcile("XRPUSDT", ts_ms, ts_ms, &newly_filled));
        // Even if set were empty, identical entry_ts == ts_ms still guards against same-tick race
        assert!(should_skip_stale_position_reconcile("XRPUSDT", ts_ms, ts_ms, &HashSet::new()));
        // Positions from earlier ticks are reconciled normally
        assert!(!should_skip_stale_position_reconcile("ZROUSDT", ts_ms - 10_000, ts_ms, &newly_filled));
    }

    #[test]
    fn repair_zero_duration_manual_trade_fixes_xrp_and_is_idempotent() {
        use super::binance::BinanceTradeFill;
        use super::live_exec::{apply_repaired_manual_trade, select_closing_fills_for_qty};

        let entry_ts = 1_796_408_630_276i64;
        let close_ts = entry_ts + 6 * HOUR_MS + 120_000;
        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), entry_ts - HOUR_MS);

        // Reproduce the exact bogus zero-duration MANUAL XRPUSDT trade created by the legacy race
        let pos = OpenPosition {
            sleeve: "A".into(),
            symbol: "XRPUSDT".into(),
            asset_class: "crypto".into(),
            side: -1,
            entry_ts,
            last_fund_ts: entry_ts,
            entry_px: 0.7881,
            mark_px: 0.78764302,
            qty: 6930.5,
            notional: 5461.92705,
            risk_usd: 293.0296251062077,
            sl_px: 0.8303811665978224,
            tp_px: 0.7372896458376238,
            sl_pct: 5.364949447763269,
            tp_pct: 6.447196315489941,
            max_hold_bars: 168,
            max_hold_hours: 168,
            hold_bars: 0,
            hold_hours: 0,
            fee_usd: 5461.92705 * 0.0002,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: "test".into(),
            sl_order_id: None,
            tp_order_id: None,
            is_live: true,
        };
        st.total_fees += pos.fee_usd;
        let bogus_pnl = pos.qty * (pos.entry_px - pos.mark_px);
        let bogus_exit_fee = pos.qty * pos.mark_px * st.config.sl_cost;
        st.record_closed_trade(entry_ts, &pos, pos.mark_px, bogus_exit_fee, bogus_pnl, "MANUAL");
        assert_eq!(st.trades.len(), 1);
        assert_eq!(st.trades[0].entry_ts, st.trades[0].exit_ts);
        assert!(st.trades[0].net_pnl < 0.0);

        // Simulated Binance userTrades: opening fill (realized_pnl=0), actual 2-tranche close, plus a later unrelated trade
        let raw_fills = vec![
            BinanceTradeFill {
                symbol: "XRPUSDT".into(),
                order_id: 100,
                price: 0.7881,
                qty: 6930.5,
                realized_pnl: 0.0,
                commission: 1.0924,
                commission_asset: "USDT".into(),
                time: entry_ts - 1000,
            },
            BinanceTradeFill {
                symbol: "XRPUSDT".into(),
                order_id: 201,
                price: 0.7280,
                qty: 3000.0,
                realized_pnl: 180.30,
                commission: 1.092,
                commission_asset: "USDT".into(),
                time: close_ts - 500,
            },
            BinanceTradeFill {
                symbol: "XRPUSDT".into(),
                order_id: 202,
                price: 0.7290,
                qty: 3930.5,
                realized_pnl: 232.29255,
                commission: 1.43266725,
                commission_asset: "USDT".into(),
                time: close_ts,
            },
            // Subsequent unrelated trade after flat -> must NOT be merged!
            BinanceTradeFill {
                symbol: "XRPUSDT".into(),
                order_id: 300,
                price: 0.7400,
                qty: 1000.0,
                realized_pnl: -25.0,
                commission: 0.37,
                commission_asset: "USDT".into(),
                time: close_ts + HOUR_MS,
            },
        ];

        let closing = select_closing_fills_for_qty(&raw_fills, entry_ts, pos.qty);
        assert_eq!(closing.len(), 2);
        assert_eq!(closing[0].order_id, 201);
        assert_eq!(closing[1].order_id, 202);

        let funding_usd = 0.85;
        let res = apply_repaired_manual_trade(&mut st, 0, &closing, funding_usd);
        assert!(res.is_some());
        st.recompute_stats(&HashMap::new(), close_ts + 5_000, false);

        let tr = &st.trades[0];
        let expected_gross = 180.30 + 232.29255;
        let expected_fee = pos.notional * st.config.maker_fee + 1.092 + 1.43266725;
        let expected_net = expected_gross - expected_fee + funding_usd;
        assert_eq!(tr.exit_ts, close_ts);
        assert_eq!(tr.hold_hours, 6);
        assert!((tr.net_pnl - expected_net).abs() < 1e-6);
        assert!((st.realized_pnl - expected_net).abs() < 1e-6);
        assert!((st.total_fees - expected_fee).abs() < 1e-6);
        assert!((st.total_funding - funding_usd).abs() < 1e-6);
        assert!((st.win_rate - 100.0).abs() < 1e-6);
        assert!((st.sleeve_stats["A"].net_pnl - expected_net).abs() < 1e-6);

        // Strictly idempotent: calling repair a second time is a no-op
        assert!(apply_repaired_manual_trade(&mut st, 0, &closing, funding_usd).is_none());
    }

    #[test]
    fn candidate_radar_classifies_near_ready_and_crash_blocked() {
        use super::signals::build_candidate_radar;
        use std::collections::BTreeMap;

        let t0 = 1_735_689_600_000i64;
        let cfg = LimitOcoConfig::default();

        // 1) NEAR_SHORT: downtrend below EMA168, close within ~1% above 7d low -> "near" ("待破7d低")
        let mut c_near: Vec<f64> = (0..380).map(|i| 120.0 - (i as f64) * 0.08).collect();
        // Put a 7d low dip at bar 320, then recover slightly so last close is ~1% above prev_lo
        c_near[320] = 88.5;
        let last_near = 89.4;
        c_near[379] = last_near;
        let b_near = make_bars(&c_near, 0.004, 5_000_000.0, t0);
        let f_pos = vec![(t0 + 370 * HOUR_MS, 0.0001)];
        let ind_near = compute_indicators(&b_near, &f_pos, cfg.split_jump_pct, cfg.split_block_hours);

        // 2) RIP_B: downtrend below EMA336, +4.5% bounce over last 72h -> Sleeve B "near" ("72h待达+6%")
        let mut c_rip: Vec<f64> = (0..380).map(|i| 150.0 - (i as f64) * 0.18).collect();
        let base72 = c_rip[307];
        for j in 308..380 {
            let frac = (j - 307) as f64 / 72.0;
            c_rip[j] = base72 * (1.0 + 0.045 * frac);
        }
        let b_rip = make_bars(&c_rip, 0.004, 5_000_000.0, t0);
        let ind_rip = compute_indicators(&b_rip, &f_pos, cfg.split_jump_pct, cfg.split_block_hours);

        let top_liquid = vec!["NEARUSDT".to_string(), "RIPUSDT".to_string()];
        let mut sliced = HashMap::new();
        sliced.insert("NEARUSDT".to_string(), (b_near.as_slice(), ind_near, 379usize));
        sliced.insert("RIPUSDT".to_string(), (b_rip.as_slice(), ind_rip, 379usize));

        let open_syms: BTreeMap<String, OpenPosition> = BTreeMap::new();
        let pend_syms: BTreeMap<String, PendingOrder> = BTreeMap::new();
        let cooldowns: BTreeMap<String, i64> = BTreeMap::new();
        let bar_close_ms = t0 + 380 * HOUR_MS;

        // Normal bear BTC regime -> both NEARUSDT (A) and RIPUSDT (B) are "near"
        let btc_bear = BtcRegime {
            bar_ts: t0 + 379 * HOUR_MS,
            price: 50_000.0,
            ema168: 55_000.0,
            ema336: 58_000.0,
            bull_ok: false,
            short_ok: true,
            ret24h: -0.02,
            crash_guard_active: false,
            funding_rate: 0.0001,
            label: "空头趋势".into(),
        };
        let (rows, ready_n, near_n) = build_candidate_radar(
            &top_liquid,
            &sliced,
            &btc_bear,
            &cfg,
            &open_syms,
            &pend_syms,
            &cooldowns,
            bar_close_ms,
        );
        assert_eq!(ready_n, 0);
        assert_eq!(near_n, 2);
        assert!(rows.iter().any(|r| r.symbol == "NEARUSDT" && r.sleeve == "A" && r.status == "near"));
        assert!(rows.iter().any(|r| r.symbol == "RIPUSDT" && r.sleeve == "B" && r.status == "near"));

        // Crash-guarded BTC regime -> NEARUSDT (A) flips to "blocked" ("暴跌防追空"), RIPUSDT (B) stays "near"
        let btc_crash = BtcRegime {
            ret24h: -0.14,
            crash_guard_active: true,
            ..btc_bear
        };
        let (rows2, _ready2, near2) = build_candidate_radar(
            &top_liquid,
            &sliced,
            &btc_crash,
            &cfg,
            &open_syms,
            &pend_syms,
            &cooldowns,
            bar_close_ms,
        );
        assert_eq!(near2, 1);
        assert!(rows2.iter().any(|r| r.symbol == "NEARUSDT" && r.status == "blocked" && r.blocker == "暴跌防追空"));
        assert!(rows2.iter().any(|r| r.symbol == "RIPUSDT" && r.sleeve == "B" && r.status == "near"));
    }
}
