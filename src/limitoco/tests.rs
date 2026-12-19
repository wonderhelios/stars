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
            volume: 38_000.0,
            quote_volume: 4_000_000.0,
        };
        let ind = compute_indicators(&bars, &[(bars[0].open_time_ms, 0.0)], 0.35, 72);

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
        let btc_calm = BtcRegime::default();
        let (sig_b, tag_b) = detect_sleeve_b("SOLUSDT", &b_bars, &b_ind, b_bars.len() - 1, &btc_calm, &cfg);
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
                tp2_px: 0.0,
                tp1_frac: 1.0,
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
                signal_close: 0.0,
                risk_mult: 1.0,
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
            orig_qty: 20.0,
            notional: 2000.0,
            risk_usd: 100.0,
            sl_px: 105.0,
            tp_px: 92.5,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            tp1_qty: 20.0,
            tp2_qty: 0.0,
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
            tp2_px: 0.0,
            tp1_frac: 1.0,
            expire_bars: 12,
            max_hold_bars: 96,
            score: 0.126,
            sl_pct: 0.069,
            tp_pct: 0.104,
            signal_close: 0.04554,
            atr24: 0.00106,
            funding_rate: 0.00005,
            reason: "test".into(),
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio: 0.0,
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
            tp2_px: 0.0,
            tp1_frac: 1.0,
            expire_bars: 12,
            max_hold_bars: 168,
            score: 2.0,
            sl_pct: 0.05,
            tp_pct: 0.11,
            signal_close: 100.5,
            atr24: 1.4,
            funding_rate: 0.0,
            reason: "test".into(),
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio: 0.0,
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
            tp2_px: 0.0,
            tp1_frac: 1.0,
            expire_bars: 12,
            max_hold_bars: 96,
            score: 0.126,
            sl_pct: 0.0694,
            tp_pct: 0.1041,
            signal_close: 0.04554,
            atr24: 0.00106,
            funding_rate: 0.00005,
            reason: "test".into(),
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio: 0.0,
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
            tp2_px: 0.0,
            tp1_frac: 1.0,
            expire_bars: 12,
            max_hold_bars: 96,
            score: 0.10,
            sl_pct: 0.1111,
            tp_pct: 0.10,
            signal_close: 99.0,
            atr24: 4.0,
            funding_rate: 0.0,
            reason: "test_b".into(),
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio: 0.0,
        };
        // Sleeve A short: limit=100, tp=90 -> stays at 100% (90.0)
        let sig_a = SignalOrder {
            sleeve: "A".into(),
            symbol: "ASYMUSDT".into(),
            side: -1,
            limit_px: 100.0,
            sl_px: 108.33,
            tp_px: 90.0,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            expire_bars: 12,
            max_hold_bars: 168,
            score: 3.0,
            sl_pct: 0.0833,
            tp_pct: 0.10,
            signal_close: 99.0,
            atr24: 3.0,
            funding_rate: 0.0,
            reason: "test_a".into(),
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio: 3.0,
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
        let btc_calm = BtcRegime::default();
        let neg_ind = compute_indicators(&bars, &[(bars[idx].open_time_ms, -0.0001)], 0.35, 72);
        let (sig_neg, tag_neg) = detect_sleeve_b("RIPUSDT", &bars, &neg_ind, idx, &btc_calm, &cfg);
        assert!(sig_neg.is_none());
        assert_eq!(tag_neg, "b_fund_blocked");

        // Positive funding (+1bp) passes, uses SL=4.5*ATR / TP=0.40R, and accepts 14% < SL <= 20%
        let pos_ind = compute_indicators(&bars, &[(bars[idx].open_time_ms, 0.0001)], 0.35, 72);
        let (sig_pos, tag_pos) = detect_sleeve_b("RIPUSDT", &bars, &pos_ind, idx, &btc_calm, &cfg);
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
            orig_qty: 1.0,
            notional: 100.0,
            risk_usd: 10.0,
            sl_px: 110.0,
            tp_px: 96.0,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            tp1_qty: 1.0,
            tp2_qty: 0.0,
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
            tp2_px: 0.0,
            tp1_frac: 1.0,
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
            signal_close: 0.0,
            risk_mult: 1.0,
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
            orig_qty: 290_010.0,
            notional: 290_010.0 * 0.00839,
            risk_usd: 181.6,
            sl_px: 0.00902,
            tp_px: 0.00813,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            tp1_qty: 290_010.0,
            tp2_qty: 0.0,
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
            orig_qty: 0.1,
            tp1_qty: 0.1,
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
            orig_qty: 6930.5,
            notional: 5461.92705,
            risk_usd: 293.0296251062077,
            sl_px: 0.8303811665978224,
            tp_px: 0.7372896458376238,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            tp1_qty: 6930.5,
            tp2_qty: 0.0,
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
            ret3h: 0.0,
            ret6h: -0.005,
            ret24h: -0.02,
            crash_guard_active: false,
            b_surge_guard_active: false,
            funding_rate: 0.0001,
            label: "空头趋势".into(),
        };
        let empty_d: Vec<String> = Vec::new();
        let empty_f: HashMap<String, Vec<(i64, f64)>> = HashMap::new();
        let (rows, ready_n, near_n) = build_candidate_radar(
            &top_liquid,
            &empty_d,
            &sliced,
            &empty_f,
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

        // Crash-guarded BTC regime -> NEARUSDT (A) flips to "blocked" ("暴跌防追空"),
        // and under V3.4 CB crash mutex (default on) RIPUSDT (B) also flips to "blocked" ("CB暴跌互斥").
        let btc_crash = BtcRegime {
            ret24h: -0.14,
            crash_guard_active: true,
            ..btc_bear
        };
        let (rows2, _ready2, near2) = build_candidate_radar(
            &top_liquid,
            &empty_d,
            &sliced,
            &empty_f,
            &btc_crash,
            &cfg,
            &open_syms,
            &pend_syms,
            &cooldowns,
            bar_close_ms,
        );
        assert_eq!(near2, 0);
        assert!(rows2.iter().any(|r| r.symbol == "NEARUSDT" && r.status == "blocked" && r.blocker == "暴跌防追空"));
        assert!(rows2.iter().any(|r| r.symbol == "RIPUSDT" && r.sleeve == "B" && r.status == "blocked" && r.blocker == "CB暴跌互斥"));

        // With b_cb_mutex_pause disabled, RIPUSDT (B) stays "near" during crash guard.
        let mut cfg_no_mutex = cfg.clone();
        cfg_no_mutex.b_cb_mutex_pause = false;
        let (rows3, _ready3, near3) = build_candidate_radar(
            &top_liquid,
            &empty_d,
            &sliced,
            &empty_f,
            &btc_crash,
            &cfg_no_mutex,
            &open_syms,
            &pend_syms,
            &cooldowns,
            bar_close_ms,
        );
        assert_eq!(near3, 1);
        assert!(rows3.iter().any(|r| r.symbol == "RIPUSDT" && r.sleeve == "B" && r.status == "near"));
    }

    #[test]
    fn xaut_is_classified_as_commodity() {
        let xaut = json!({
            "symbol": "XAUTUSDT",
            "status": "TRADING",
            "contractType": "PERPETUAL",
            "quoteAsset": "USDT"
        });
        assert_eq!(classify_binance_contract(&xaut), "commodity");
    }

    #[test]
    fn sleeve_a_asymmetric_same_side_caps_long2_short3() {
        use super::live_exec::{excess_live_pending_to_cancel, plan_live_pending_slot};

        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), 1_735_689_600_000);
        assert_eq!(st.config.max_same_side_for("A", 1), 2);
        assert_eq!(st.config.max_same_side_for("A", -1), 3);
        assert_eq!(st.config.max_same_side_for("B", -1), 2);

        let mk_pos = |sym: &str, side: i8| OpenPosition {
            sleeve: "A".into(),
            symbol: sym.into(),
            asset_class: "crypto".into(),
            side,
            entry_ts: 1,
            last_fund_ts: 1,
            entry_px: 100.0,
            mark_px: 100.0,
            qty: 1.0,
            orig_qty: 1.0,
            notional: 100.0,
            risk_usd: 10.0,
            sl_px: if side == 1 { 95.0 } else { 105.0 },
            tp_px: if side == 1 { 106.0 } else { 94.0 },
            tp2_px: if side == 1 { 109.0 } else { 91.0 },
            tp1_frac: 0.5,
            tp1_qty: 0.5,
            tp2_qty: 0.5,
            sl_pct: 5.0,
            tp_pct: 6.0,
            max_hold_bars: 168,
            max_hold_hours: 168,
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
            tp2_order_id: Some(3),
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
        };
        let mk_pend = |sym: &str, side: i8, score: f64| PendingOrder {
            sleeve: "A".into(),
            symbol: sym.into(),
            side,
            limit_px: 100.0,
            mark_px: 100.0,
            dist_to_fill_pct: 0.5,
            sl_px: if side == 1 { 95.0 } else { 105.0 },
            tp_px: if side == 1 { 106.0 } else { 94.0 },
            tp2_px: if side == 1 { 109.0 } else { 91.0 },
            tp1_frac: 0.5,
            sl_pct: 5.0,
            tp_pct: 6.0,
            expire_hours: 12,
            max_hold_bars: 168,
            age_hours: 1,
            score,
            funding_bp: 0.0,
            created_ts: 1,
            reason: "t".into(),
            exchange_order_id: Some(10),
            client_order_id: Some("cid".into()),
            order_qty: 1.0,
            signal_close: 0.0,
            risk_mult: 1.0,
        };

        // 2 open A shorts -> STILL 1 short slot free (short cap=3) -> free_2x allows 2 racing shorts!
        st.positions.insert("S1".into(), mk_pos("S1", -1));
        st.positions.insert("S2".into(), mk_pos("S2", -1));
        assert_eq!(plan_live_pending_slot(&st, "A", -1, 2.0), Ok(None));
        st.pending.insert("PS1".into(), mk_pend("PS1", -1, 2.0));
        assert_eq!(plan_live_pending_slot(&st, "A", -1, 2.5), Ok(None));
        st.pending.insert("PS2".into(), mk_pend("PS2", -1, 2.5));
        assert_eq!(excess_live_pending_to_cancel(&st), Vec::<String>::new());

        // 3rd A short opens -> now 3/3 short slots full -> all remaining short pendings cancel
        st.positions.insert("S3".into(), mk_pos("S3", -1));
        assert_eq!(plan_live_pending_slot(&st, "A", -1, 9.0), Err(()));
        let mut canc = excess_live_pending_to_cancel(&st);
        canc.sort();
        assert_eq!(canc, vec!["PS1".to_string(), "PS2".to_string()]);

        // Now verify Long stays capped at 2!
        st.positions.clear();
        st.pending.clear();
        st.positions.insert("L1".into(), mk_pos("L1", 1));
        st.positions.insert("L2".into(), mk_pos("L2", 1));
        assert_eq!(plan_live_pending_slot(&st, "A", 1, 9.0), Err(()));
        st.pending.insert("PL1".into(), mk_pend("PL1", 1, 3.0));
        assert_eq!(excess_live_pending_to_cancel(&st), vec!["PL1".to_string()]);
    }

    #[test]
    fn sleeve_a_v23_signal_emits_12_18_ladder_and_degrades_when_disabled() {
        let t0 = 1_735_689_600_000i64;
        let mut closes = vec![100.0; 360];
        // Gentle uptrend above EMA168 & EMA336, then breakout bar at idx 359
        for i in 0..359 {
            closes[i] = 100.0 + (i as f64) * 0.05;
        }
        closes[359] = closes[358] + 2.5;
        let mut bars = make_bars(&closes, 0.008, 2_000_000.0, t0);
        bars[359].quote_volume = 5_000_000.0; // > 1.3x avg_qv24
        let ind = compute_indicators(&bars, &[(t0 + 350 * HOUR_MS, 0.0)], 0.35, 72);
        let btc_bull = BtcRegime {
            bar_ts: bars[359].open_time_ms,
            price: 100_000.0,
            ema168: 95_000.0,
            ema336: 90_000.0,
            bull_ok: true,
            short_ok: false,
            ret3h: 0.0,
            ret6h: 0.005,
            ret24h: 0.02,
            crash_guard_active: false,
            b_surge_guard_active: false,
            funding_rate: 0.0,
            label: "多头".into(),
        };

        let cfg = LimitOcoConfig::default();
        assert!(cfg.a_has_ladder());
        let (sig_opt, tag) = detect_sleeve_a("SOLUSDT", &bars, &ind, 359, &btc_bull, &cfg);
        assert_eq!(tag, "ok");
        let sig = sig_opt.expect("expected Sleeve A ladder signal");
        assert!(sig.has_ladder());
        let r = (sig.limit_px - sig.sl_px).abs();
        assert!((sig.tp_px - (sig.limit_px + 1.2 * r)).abs() < 1e-9);
        assert!((sig.tp2_px - (sig.limit_px + 1.8 * r)).abs() < 1e-9);
        assert!((sig.tp1_frac - 0.75).abs() < 1e-9);

        // When a_tp2_rr <= a_tp1_rr, cleanly falls back to single TP
        let mut cfg_single = cfg.clone();
        cfg_single.a_tp2_rr = 0.0;
        assert!(!cfg_single.a_has_ladder());
        let (sig2_opt, _) = detect_sleeve_a("SOLUSDT", &bars, &ind, 359, &btc_bull, &cfg_single);
        let sig2 = sig2_opt.expect("expected single-TP Sleeve A signal");
        assert!(!sig2.has_ladder());
        assert_eq!(sig2.tp2_px, 0.0);
        assert!((sig2.tp1_frac - 1.0).abs() < 1e-9);
    }

    #[test]
    fn shadow_ladder_tp1_then_tp2_and_tp1_then_sl_preserve_exact_cash_and_r() {
        let t0 = 1_735_689_600_000i64;
        let mut cfg = LimitOcoConfig::default();
        cfg.apply_tier_preset("1.0x"); // 0.8%R => $80 on $10,000
        cfg.entry_pen = 0.0;
        cfg.tp_pen = 0.0;

        // --- Scenario A: TP1 (1.2R) fills on bar 352, TP2 (1.8R) fills on bar 353 ---
        let mut st = LimitOcoState::new_with_config(cfg.clone(), t0);
        let btc_bars = make_bars(&[100_000.0; 365], 0.002, 50_000_000.0, t0);
        let mut eth_bars = make_bars(&[100.0; 365], 0.002, 5_000_000.0, t0);
        // Short @ 100, SL @ 105 (5%), TP1 @ 94 (1.2R), TP2 @ 91 (1.8R), 50/50
        st.pending.insert(
            "ETHUSDT".into(),
            PendingOrder {
                sleeve: "A".into(),
                symbol: "ETHUSDT".into(),
                side: -1,
                limit_px: 100.0,
                mark_px: 99.5,
                dist_to_fill_pct: 0.5,
                sl_px: 105.0,
                tp_px: 94.0,
                tp2_px: 91.0,
                tp1_frac: 0.5,
                sl_pct: 5.0,
                tp_pct: 6.0,
                expire_hours: 12,
                max_hold_bars: 168,
                age_hours: 0,
                score: 2.0,
                funding_bp: 0.0,
                created_ts: btc_bars[350].open_time_ms,
                reason: "ladder_test".into(),
                exchange_order_id: None,
                client_order_id: None,
                order_qty: 0.0,
                signal_close: 0.0,
                risk_mult: 1.0,
            },
        );
        let mut ac = HashMap::new();
        ac.insert("BTCUSDT".into(), "crypto".into());
        ac.insert("ETHUSDT".into(), "crypto".into());

        // Bar 351: fills GTX short @ 100 (open=99.5 < 100, high=100.5 >= 100, low=99.0)
        let b351_ts = eth_bars[351].open_time_ms;
        eth_bars[351] = Bar1h { open_time_ms: b351_ts, open: 99.5, high: 100.5, low: 99.0, close: 99.2, volume: 1000.0, quote_volume: 100_000.0 };
        let mut bm = HashMap::new();
        bm.insert("BTCUSDT".into(), btc_bars.clone());
        bm.insert("ETHUSDT".into(), eth_bars.clone());
        st.process_closed_bar(b351_ts, &bm, &HashMap::new(), &ac, None);
        assert!(st.positions.contains_key("ETHUSDT"));
        let orig_qty = st.positions["ETHUSDT"].orig_qty;
        assert!((orig_qty - 16.0).abs() < 1e-6); // $80 / 5% = $1600 notional / 100 = 16 qty

        // Bar 352: hits TP1 (94.0) but NOT TP2 (91.0) -> 50% realized, 50% still open!
        let b352_ts = eth_bars[352].open_time_ms;
        eth_bars[352] = Bar1h { open_time_ms: b352_ts, open: 99.2, high: 99.5, low: 93.8, close: 94.0, volume: 1000.0, quote_volume: 100_000.0 };
        bm.insert("ETHUSDT".into(), eth_bars.clone());
        st.process_closed_bar(b352_ts, &bm, &HashMap::new(), &ac, None);
        assert!(st.positions.contains_key("ETHUSDT"));
        assert!(st.trades.is_empty());
        let p = &st.positions["ETHUSDT"];
        assert!(p.tp1_filled);
        assert!((p.qty - 8.0).abs() < 1e-6);
        assert!((p.partial_realized_pnl - 48.0).abs() < 1e-6); // 8 * (100 - 94) = +48
        assert_eq!(st.events.last().unwrap().kind, "TP1");

        // Bar 353: hits TP2 (91.0) -> remaining 50% closes, consolidated trade = "TP", blended +1.5R (~$120 gross)
        let b353_ts = eth_bars[353].open_time_ms;
        eth_bars[353] = Bar1h { open_time_ms: b353_ts, open: 94.0, high: 94.5, low: 90.8, close: 91.0, volume: 1000.0, quote_volume: 100_000.0 };
        bm.insert("ETHUSDT".into(), eth_bars.clone());
        st.process_closed_bar(b353_ts, &bm, &HashMap::new(), &ac, None);
        assert!(!st.positions.contains_key("ETHUSDT"));
        assert_eq!(st.trades.len(), 1);
        let tr = &st.trades[0];
        assert_eq!(tr.reason, "TP");
        assert!((tr.qty - 16.0).abs() < 1e-6);
        assert!((tr.exit_px - 92.5).abs() < 1e-6); // VWAP of 8@94 + 8@91
        assert!(tr.slippage_usd.abs() < 1e-6); // Zero fake slippage on ladder TP!
        assert!((st.cash - (st.capital + st.realized_pnl)).abs() < 1e-6);
        assert!((tr.r_mult - 1.49).abs() < 0.02); // +1.50R gross minus tiny Maker fees

        // --- Scenario B: TP1 fills on bar 352, then price reverses to static original SL (105) on bar 353 ---
        let mut st2 = LimitOcoState::new_with_config(cfg.clone(), t0);
        st2.pending.insert(
            "ETHUSDT".into(),
            PendingOrder {
                sleeve: "A".into(),
                symbol: "ETHUSDT".into(),
                side: -1,
                limit_px: 100.0,
                mark_px: 99.5,
                dist_to_fill_pct: 0.5,
                sl_px: 105.0,
                tp_px: 94.0,
                tp2_px: 91.0,
                tp1_frac: 0.5,
                sl_pct: 5.0,
                tp_pct: 6.0,
                expire_hours: 12,
                max_hold_bars: 168,
                age_hours: 0,
                score: 2.0,
                funding_bp: 0.0,
                created_ts: btc_bars[350].open_time_ms,
                reason: "ladder_sl_test".into(),
                exchange_order_id: None,
                client_order_id: None,
                order_qty: 0.0,
                signal_close: 0.0,
                risk_mult: 1.0,
            },
        );
        bm.insert("ETHUSDT".into(), eth_bars.clone());
        st2.process_closed_bar(b351_ts, &bm, &HashMap::new(), &ac, None);
        st2.process_closed_bar(b352_ts, &bm, &HashMap::new(), &ac, None);
        assert!(st2.positions["ETHUSDT"].tp1_filled);

        // Bar 353 spikes up to 105.5 -> remaining 50% hits static SL @ 105.0 -> "TP1+SL", gross = +48 - 40 = +8!
        eth_bars[353] = Bar1h { open_time_ms: b353_ts, open: 94.0, high: 105.5, low: 94.0, close: 105.0, volume: 1000.0, quote_volume: 100_000.0 };
        bm.insert("ETHUSDT".into(), eth_bars.clone());
        st2.process_closed_bar(b353_ts, &bm, &HashMap::new(), &ac, None);
        assert!(!st2.positions.contains_key("ETHUSDT"));
        assert_eq!(st2.trades.len(), 1);
        let tr2 = &st2.trades[0];
        assert_eq!(tr2.reason, "TP1+SL");
        assert!((tr2.exit_px - 99.5).abs() < 1e-6); // VWAP of 8@94 + 8@105
        assert!(tr2.slippage_usd.abs() < 1e-6);
        assert!(tr2.net_pnl > 0.0); // +8 gross - ~1.31 fees = +$6.69 (+0.08R)
        assert!((st2.cash - (st2.capital + st2.realized_pnl)).abs() < 1e-6);

        // --- Scenario C: Same bar touches BOTH SL and TP1 -> conservative Hard SL wins 100% ---
        let mut st3 = LimitOcoState::new_with_config(cfg, t0);
        st3.pending.insert(
            "ETHUSDT".into(),
            PendingOrder {
                sleeve: "A".into(),
                symbol: "ETHUSDT".into(),
                side: -1,
                limit_px: 100.0,
                mark_px: 99.5,
                dist_to_fill_pct: 0.5,
                sl_px: 105.0,
                tp_px: 94.0,
                tp2_px: 91.0,
                tp1_frac: 0.5,
                sl_pct: 5.0,
                tp_pct: 6.0,
                expire_hours: 12,
                max_hold_bars: 168,
                age_hours: 0,
                score: 2.0,
                funding_bp: 0.0,
                created_ts: btc_bars[350].open_time_ms,
                reason: "sl_first".into(),
                exchange_order_id: None,
                client_order_id: None,
                order_qty: 0.0,
                signal_close: 0.0,
                risk_mult: 1.0,
            },
        );
        eth_bars[352] = Bar1h { open_time_ms: b352_ts, open: 99.2, high: 106.0, low: 90.0, close: 92.0, volume: 1000.0, quote_volume: 100_000.0 };
        bm.insert("ETHUSDT".into(), eth_bars);
        st3.process_closed_bar(b351_ts, &bm, &HashMap::new(), &ac, None);
        st3.process_closed_bar(b352_ts, &bm, &HashMap::new(), &ac, None);
        assert_eq!(st3.trades.len(), 1);
        assert_eq!(st3.trades[0].reason, "SL");
        assert!(st3.trades[0].r_mult < -0.95);
    }

    #[test]
    fn live_ladder_split_qtys_exit_classification_and_v22_migration() {
        use super::binance::SymbolFilter;
        use super::live_exec::{classify_live_exit_reason, mark_live_tp1_filled, split_ladder_qtys};

        // 1) Exact dust-free split on odd integer step_size
        let flt = SymbolFilter {
            tick_size: 0.01,
            price_decimals: 2,
            step_size: 1.0,
            qty_decimals: 0,
            min_qty: 1.0,
            min_notional: 20.0,
        };
        let (q1, q1s, q2, q2s) = split_ladder_qtys(101.0, 0.5, 1.12, 1.18, &flt).expect("should split");
        assert_eq!((q1, q1s.as_str(), q2, q2s.as_str()), (50.0, "50", 51.0, "51"));
        assert!((q1 + q2 - 101.0).abs() < 1e-9);

        // 2) Graceful single-TP fallback when split falls below min_notional ($20)
        assert!(split_ladder_qtys(30.0, 0.5, 1.12, 1.18, &flt).is_none()); // 15 * 1.12 = $16.8 < $20
        // 3) Graceful single-TP fallback when tick rounding collapses tp1 == tp2
        assert!(split_ladder_qtys(100.0, 0.5, 1.121, 1.124, &flt).is_none());

        // 4) Exit reason matrix (all 8 ladder + single-TP cases)
        assert_eq!(classify_live_exit_reason(true, false, true, true, false), "TP");
        assert_eq!(classify_live_exit_reason(true, true, false, true, false), "TP");
        assert_eq!(classify_live_exit_reason(true, true, false, false, true), "TP1+SL");
        assert_eq!(classify_live_exit_reason(true, false, true, false, true), "TP1+SL");
        assert_eq!(classify_live_exit_reason(true, false, false, false, true), "SL");
        assert_eq!(classify_live_exit_reason(true, true, false, false, false), "TP1+MANUAL");
        assert_eq!(classify_live_exit_reason(true, false, false, false, false), "MANUAL");
        assert_eq!(classify_live_exit_reason(false, false, true, false, false), "TP");

        // 5) mark_live_tp1_filled is strictly idempotent
        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), 1_735_689_600_000);
        let mut pos = OpenPosition {
            sleeve: "A".into(),
            symbol: "ZROUSDT".into(),
            asset_class: "crypto".into(),
            side: -1,
            entry_ts: 1_735_689_600_000,
            last_fund_ts: 1_735_689_600_000,
            entry_px: 1.0,
            mark_px: 0.94,
            qty: 1000.0,
            orig_qty: 1000.0,
            notional: 1000.0,
            risk_usd: 50.0,
            sl_px: 1.05,
            tp_px: 0.94,
            tp2_px: 0.91,
            tp1_frac: 0.5,
            tp1_qty: 500.0,
            tp2_qty: 500.0,
            sl_pct: 5.0,
            tp_pct: 6.0,
            max_hold_bars: 168,
            max_hold_hours: 168,
            hold_bars: 2,
            hold_hours: 2,
            fee_usd: 0.2,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: "t".into(),
            sl_order_id: Some(1),
            tp_order_id: Some(2),
            tp2_order_id: Some(3),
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
        };
        mark_live_tp1_filled(&mut st, &mut pos, 0.94, 500.0, 1_735_693_200_000);
        let fees_after_1 = st.total_fees;
        assert!(pos.tp1_filled);
        assert!(pos.tp_order_id.is_none());
        assert!((pos.partial_realized_pnl - 30.0).abs() < 1e-6);
        // Second call is a complete no-op
        mark_live_tp1_filled(&mut st, &mut pos, 0.94, 500.0, 1_735_693_300_000);
        assert!((st.total_fees - fees_after_1).abs() < 1e-9);
        assert!((pos.partial_realized_pnl - 30.0).abs() < 1e-6);

        // 6) Legacy V2.2 persisted state loads cleanly: config upgrades to V2.3 defaults,
        //    while existing open positions without tp2_px stay safely single-TP!
        let mut legacy_pos = pos.clone();
        legacy_pos.tp2_px = 0.0;
        legacy_pos.tp1_filled = false;
        legacy_pos.tp2_order_id = None;
        st.positions.insert("VVVUSDT".into(), legacy_pos);
        let mut val = serde_json::to_value(&st).unwrap();
        for k in ["sleeve_a_max_same_side_short", "a_tp1_rr", "a_tp2_rr", "a_tp1_frac"] {
            val["config"].as_object_mut().unwrap().remove(k);
        }
        for k in ["orig_qty", "tp2_px", "tp1_frac", "tp1_qty", "tp2_qty", "tp2_order_id", "tp1_filled", "tp1_filled_qty", "tp1_fill_px", "partial_realized_pnl", "partial_exit_fee"] {
            val["positions"]["VVVUSDT"].as_object_mut().unwrap().remove(k);
        }
        let tmp = std::env::temp_dir().join(format!("stars_v22_to_v23_{}.json", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec(&val).unwrap()).unwrap();
        let loaded = LimitOcoState::load(&tmp);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(loaded.config.sleeve_a_max_same_side, 2);
        assert_eq!(loaded.config.sleeve_a_max_same_side_short, 3);
        assert!((loaded.config.a_tp1_rr - 1.2).abs() < 1e-9);
        assert!((loaded.config.a_tp2_rr - 1.8).abs() < 1e-9);
        assert!(loaded.config.a_has_ladder());
        assert!(!loaded.positions["VVVUSDT"].has_ladder());
        assert!((loaded.positions["VVVUSDT"].effective_orig_qty() - 1000.0).abs() < 1e-6);
    }

    #[test]
    fn v24_symmetric_long_funding_and_b_btc_6h_surge_guard() {
        use super::signals::{build_btc_regime, build_candidate_radar};
        use std::collections::BTreeMap;

        let t0 = 1_735_689_600_000i64;
        let cfg = LimitOcoConfig::default();
        assert!((cfg.b_btc_surge_guard_pct - 0.02).abs() < 1e-12);

        // 1) Sleeve A Long: positive funding (+0.1bp) MUST be blocked; 0.0bp & negative funding PASS
        let mut closes = vec![100.0; 360];
        for i in 0..359 {
            closes[i] = 100.0 + (i as f64) * 0.05;
        }
        closes[359] = closes[358] + 2.5;
        let mut a_bars = make_bars(&closes, 0.008, 2_000_000.0, t0);
        a_bars[359].quote_volume = 5_000_000.0;
        let btc_bull = BtcRegime {
            bar_ts: a_bars[359].open_time_ms,
            price: 100_000.0,
            ema168: 95_000.0,
            ema336: 90_000.0,
            bull_ok: true,
            short_ok: false,
            ret3h: 0.0,
            ret6h: 0.005,
            ret24h: 0.02,
            crash_guard_active: false,
            b_surge_guard_active: false,
            funding_rate: 0.0,
            label: "多头".into(),
        };
        let ind_pos = compute_indicators(&a_bars, &[(t0 + 350 * HOUR_MS, 0.00001)], 0.35, 72);
        let (sig_pos, tag_pos) = detect_sleeve_a("SOLUSDT", &a_bars, &ind_pos, 359, &btc_bull, &cfg);
        assert!(sig_pos.is_none());
        assert_eq!(tag_pos, "a_fund_blocked");

        let ind_zero = compute_indicators(&a_bars, &[(t0 + 350 * HOUR_MS, 0.0)], 0.35, 72);
        let (sig_zero, tag_zero) = detect_sleeve_a("SOLUSDT", &a_bars, &ind_zero, 359, &btc_bull, &cfg);
        assert_eq!(tag_zero, "ok");
        assert_eq!(sig_zero.unwrap().side, 1);

        let ind_neg = compute_indicators(&a_bars, &[(t0 + 350 * HOUR_MS, -0.00005)], 0.35, 72);
        let (sig_neg, tag_neg) = detect_sleeve_a("SOLUSDT", &a_bars, &ind_neg, 359, &btc_bull, &cfg);
        assert_eq!(tag_neg, "ok");
        assert_eq!(sig_neg.unwrap().side, 1);

        // 2) Sleeve B BTC 6h surge guard: +1.5% allowed (like ZRO/UNI), +2.6% blocked (like PIEVERSE/BLESS)
        let mut b_closes = Vec::with_capacity(420);
        for i in 0..420usize {
            let c = if i < 348 {
                200.0 - (i as f64) * (100.0 / 348.0)
            } else {
                100.0 + ((i - 347) as f64) * (10.0 / 72.0)
            };
            b_closes.push(c);
        }
        let b_bars = make_bars(&b_closes, 0.015, 5_000_000.0, t0);
        let b_idx = b_bars.len() - 1;
        let b_ind = compute_indicators(&b_bars, &[(b_bars[b_idx].open_time_ms, 0.0001)], 0.35, 72);

        // Build BTC series with +1.5% over last 6h -> guard OFF
        let mut btc_mild = vec![50_000.0; 420];
        for k in 1..=6 {
            btc_mild[b_idx - 6 + k] = 50_000.0 * (1.0 + 0.015 * (k as f64) / 6.0);
        }
        let btc_mild_bars = make_bars(&btc_mild, 0.003, 100_000_000.0, t0);
        let btc_mild_ind = compute_indicators(&btc_mild_bars, &[], 0.35, 72);
        let reg_mild = build_btc_regime(&btc_mild_bars, &btc_mild_ind, b_idx, btc_mild_bars[b_idx].open_time_ms, &cfg);
        assert!(!reg_mild.b_surge_guard_active);
        let (sb_ok, tb_ok) = detect_sleeve_b("VVVUSDT", &b_bars, &b_ind, b_idx, &reg_mild, &cfg);
        assert_eq!(tb_ok, "ok");
        assert!(sb_ok.is_some());

        // Build BTC series with +2.6% over last 6h -> guard ACTIVE, blocks Sleeve B & shows in Radar!
        let mut btc_surge = vec![50_000.0; 420];
        for k in 1..=6 {
            btc_surge[b_idx - 6 + k] = 50_000.0 * (1.0 + 0.026 * (k as f64) / 6.0);
        }
        let btc_surge_bars = make_bars(&btc_surge, 0.003, 100_000_000.0, t0);
        let btc_surge_ind = compute_indicators(&btc_surge_bars, &[], 0.35, 72);
        let reg_surge = build_btc_regime(&btc_surge_bars, &btc_surge_ind, b_idx, btc_surge_bars[b_idx].open_time_ms, &cfg);
        assert!(reg_surge.b_surge_guard_active);
        assert!(reg_surge.ret6h >= 0.02);
        assert!(reg_surge.label.contains("B避险"));
        let (sb_blk, tb_blk) = detect_sleeve_b("BLESSUSDT", &b_bars, &b_ind, b_idx, &reg_surge, &cfg);
        assert!(sb_blk.is_none());
        assert_eq!(tb_blk, "b_surge_blocked");

        let top = vec!["BLESSUSDT".to_string()];
        let mut sliced = HashMap::new();
        sliced.insert("BLESSUSDT".to_string(), (b_bars.as_slice(), b_ind, b_idx));
        let empty_d: Vec<String> = Vec::new();
        let empty_f: HashMap<String, Vec<(i64, f64)>> = HashMap::new();
        let (radar, ready_n, near_n) = build_candidate_radar(
            &top,
            &empty_d,
            &sliced,
            &empty_f,
            &reg_surge,
            &cfg,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            b_bars[b_idx].open_time_ms + HOUR_MS,
        );
        assert_eq!(ready_n, 0);
        assert_eq!(near_n, 0);
        assert!(radar.iter().any(|r| r.symbol == "BLESSUSDT" && r.status == "blocked" && r.blocker == "BTC急拉避险"));

        // 3) Legacy V2.3 JSON without `b_btc_surge_guard_pct` defaults cleanly to 0.02 (+2.0%)
        let legacy: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live"}"#).unwrap();
        assert!((legacy.b_btc_surge_guard_pct - 0.02).abs() < 1e-12);
    }

    #[test]
    fn v25_m2_d_c3_vol_rsi_and_b_inv_sl_sizing() {
        let cfg = LimitOcoConfig::default();
        assert!((cfg.a_vol_mult - 1.20).abs() < 1e-12);
        assert!((cfg.b_rsi2_min - 87.5).abs() < 1e-12);
        assert!((cfg.b_inv_sl_ref - 0.09).abs() < 1e-12);

        // 1) risk_scale_for("B", sl_dist) = clip(0.09 / max(sl_dist, 0.01), 0.50, 1.25); A always 1.0
        assert!((cfg.risk_scale_for("A", 0.05) - 1.0).abs() < 1e-12);
        assert!((cfg.risk_scale_for("A", 0.14) - 1.0).abs() < 1e-12);
        assert!((cfg.risk_scale_for("B", 0.06) - 1.25).abs() < 1e-12); // 0.09/0.06 = 1.50 -> 1.25
        assert!((cfg.risk_scale_for("B", 0.09) - 1.00).abs() < 1e-12); // exact 1.00
        assert!((cfg.risk_scale_for("B", 0.15) - 0.60).abs() < 1e-12); // 0.09/0.15 = 0.60
        assert!((cfg.risk_scale_for("B", 0.20) - 0.50).abs() < 1e-12); // 0.09/0.20 = 0.45 -> 0.50
        let mut cfg_off = cfg.clone();
        cfg_off.b_inv_sl_ref = 0.0;
        assert!((cfg_off.risk_scale_for("B", 0.18) - 1.0).abs() < 1e-12);

        // 2) Sleeve A: a_long_vol_mult defaults to 2.50x (blocks 1.25x long), and when lowered to 1.20x passes 1.25x while blocking 1.15x
        let t0 = 1_750_000_000_000i64;
        let mut up_px: Vec<f64> = (0..380).map(|i| 100.0 + (i as f64) * 0.05).collect();
        let a_idx = up_px.len() - 1;
        up_px[a_idx - 1] = 117.0;
        up_px[a_idx] = 126.0;
        let mut a_bars_pass = make_bars(&up_px, 0.005, 5_000_000.0, t0);
        a_bars_pass[a_idx].quote_volume = 5_000_000.0 * 1.25;
        let a_ind_pass = compute_indicators(&a_bars_pass, &[], 0.35, 72);
        let btc_bull = BtcRegime {
            bar_ts: a_bars_pass[a_idx].open_time_ms,
            price: 100_000.0,
            ema168: 95_000.0,
            ema336: 90_000.0,
            bull_ok: true,
            short_ok: false,
            ret3h: 0.0,
            ret6h: 0.005,
            ret24h: 0.01,
            crash_guard_active: false,
            b_surge_guard_active: false,
            funding_rate: 0.0,
            label: "多头".into(),
        };
        let mut cfg_v25 = cfg.clone();
        cfg_v25.a_long_vol_mult = 1.20;
        let (sa_ok, ta_ok) = detect_sleeve_a("ETHUSDT", &a_bars_pass, &a_ind_pass, a_idx, &btc_bull, &cfg_v25);
        assert!(sa_ok.is_some(), "1.25x vol should pass V2.5 a_long_vol_mult=1.20, got {ta_ok}");

        let mut a_bars_low = a_bars_pass.clone();
        a_bars_low[a_idx].quote_volume = 5_000_000.0 * 1.15;
        let a_ind_low = compute_indicators(&a_bars_low, &[], 0.35, 72);
        let (sa_blk, ta_blk) = detect_sleeve_a("ETHUSDT", &a_bars_low, &a_ind_low, a_idx, &btc_bull, &cfg_v25);
        assert!(sa_blk.is_none());
        assert_eq!(ta_blk, "a_vol_blocked");

        // 3) Sleeve B b_rsi2_min = 87.5 passes rsi2 = 88.5 while blocking 86.0
        let mut b_px = vec![100.0; 400];
        for i in 0..320 {
            b_px[i] = 100.0 - (i as f64) * 0.15;
        }
        for i in 320..400 {
            b_px[i] = 52.0 + ((i - 320) as f64) * 0.08;
        }
        let b_idx = 399;
        let b_bars = make_bars(&b_px, 0.004, 10_000_000.0, t0);
        let mut b_ind = compute_indicators(&b_bars, &[], 0.35, 72);
        let btc_calm = BtcRegime {
            bar_ts: b_bars[b_idx].open_time_ms,
            price: 90_000.0,
            ema168: 92_000.0,
            ema336: 95_000.0,
            bull_ok: false,
            short_ok: true,
            ret3h: 0.0,
            ret6h: 0.005,
            ret24h: 0.0,
            crash_guard_active: false,
            b_surge_guard_active: false,
            funding_rate: 0.0,
            label: "空头".into(),
        };
        b_ind.rsi2_d[b_idx] = 88.5;
        let (sb_ok, tb_ok) = detect_sleeve_b("SOLUSDT", &b_bars, &b_ind, b_idx, &btc_calm, &cfg);
        assert!(sb_ok.is_some(), "RSI2=88.5 should pass V2.5 b_rsi2_min=87.5, got {tb_ok}");
        b_ind.rsi2_d[b_idx] = 86.0;
        let (sb_blk, tb_blk) = detect_sleeve_b("SOLUSDT", &b_bars, &b_ind, b_idx, &btc_calm, &cfg);
        assert!(sb_blk.is_none());
        assert_eq!(tb_blk, "b_rsi_blocked");

        // 4) Shadow fill scales Sleeve B position risk_usd by risk_scale_for("B", sl_dist)
        let mut st = LimitOcoState::new_with_config(cfg.clone(), t0);
        st.pending.insert(
            "HIGHVOLUSDT".into(),
            PendingOrder {
                sleeve: "B".into(),
                symbol: "HIGHVOLUSDT".into(),
                side: -1,
                limit_px: 100.0,
                mark_px: 99.0,
                dist_to_fill_pct: 1.0,
                sl_px: 118.0, // sl_dist = 0.18 -> scale = 0.09/0.18 = 0.50
                tp_px: 92.8,
                tp2_px: 0.0,
                tp1_frac: 1.0,
                sl_pct: 18.0,
                tp_pct: 7.2,
                expire_hours: 12,
                max_hold_bars: 96,
                age_hours: 1,
                score: 0.10,
                funding_bp: 0.5,
                created_ts: t0,
                reason: "test".into(),
                exchange_order_id: None,
                client_order_id: None,
                order_qty: 0.0,
                signal_close: 0.0,
                risk_mult: 1.0,
            },
        );
        let mut marks = HashMap::new();
        marks.insert("HIGHVOLUSDT".into(), 100.2); // exceeds limit_px * (1 + entry_pen)
        let mut cls = HashMap::new();
        cls.insert("HIGHVOLUSDT".into(), "crypto".into());
        st.process_intrabar_marks(&marks, &cls, t0 + 60_000);
        let pos = st.positions.get("HIGHVOLUSDT").expect("B pending should fill intrabar");
        let expected_risk = cfg.capital * cfg.risk_per_trade * 0.50;
        assert!(
            (pos.risk_usd - expected_risk).abs() < 1e-6,
            "expected scaled risk_usd={expected_risk}, got {}",
            pos.risk_usd
        );

        // 5) Legacy V2.4 JSON without V2.5 fields defaults cleanly to M2_D_C3 values
        let legacy: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live","b_btc_surge_guard_pct":0.02}"#).unwrap();
        assert!((legacy.a_vol_mult - 1.20).abs() < 1e-12);
        assert!((legacy.b_rsi2_min - 87.5).abs() < 1e-12);
        assert!((legacy.b_inv_sl_ref - 0.09).abs() < 1e-12);
    }

    #[test]
    fn sleeve_c_v26_g6_panic_sniper_gates_runaway_and_legacy_upgrade() {
        let cfg = LimitOcoConfig::default();
        assert!(cfg.enabled_c);
        assert_eq!(cfg.sleeve_c_max_pos, 3);
        assert!((cfg.c_coin_drop24_pct - 0.10).abs() < 1e-12);
        assert!((cfg.c_rsi2_max - 10.0).abs() < 1e-12);
        assert!((cfg.c_limit_atr - 0.75).abs() < 1e-12);
        assert!((cfg.c_sl_atr - 4.0).abs() < 1e-12);
        assert!((cfg.c_tp_rr - 0.50).abs() < 1e-12);
        assert!((cfg.c_max_sl_pct - 0.22).abs() < 1e-12);
        assert_eq!(cfg.cooldown_hours_for("C"), 48);
        assert_eq!(cfg.cooldown_hours_for("A"), 72);

        // Build 360 bars where last 24h drops -14% smoothly (no >=35% single-bar split jump)
        let t0 = 1_750_000_000_000i64;
        let mut bars = Vec::new();
        for i in 0..360usize {
            let px = if i < 336 {
                100.0
            } else {
                let step = (i - 335) as f64 / 24.0;
                100.0 * (1.0 - 0.14 * step)
            };
            bars.push(Bar1h {
                open_time_ms: t0 + (i as i64) * HOUR_MS,
                open: px * 1.005,
                high: px * 1.015,
                low: px * 0.985,
                close: px,
                volume: 1_000_000.0,
                quote_volume: 1_000_000.0 * px,
            });
        }
        let idx = bars.len() - 1;
        let neg_fev = vec![(bars[idx].open_time_ms + HOUR_MS - 1000, -0.0002)];
        let pos_fev = vec![(bars[idx].open_time_ms + HOUR_MS - 1000, 0.0002)];
        let mut ind_neg = compute_indicators(&bars, &neg_fev, cfg.split_jump_pct, cfg.split_block_hours);
        let ind_pos = compute_indicators(&bars, &pos_fev, cfg.split_jump_pct, cfg.split_block_hours);

        let btc_calm = BtcRegime {
            bar_ts: bars[idx].open_time_ms,
            price: 60_000.0,
            ema168: 62_000.0,
            ema336: 64_000.0,
            bull_ok: false,
            short_ok: true,
            ret3h: 0.0,
            ret6h: -0.01,
            ret24h: -0.02,
            crash_guard_active: false,
            b_surge_guard_active: false,
            funding_rate: 0.0,
            label: "空头".into(),
        };
        let btc_panic = BtcRegime {
            ret24h: -0.075,
            crash_guard_active: true,
            ..btc_calm.clone()
        };

        // 1) Calm BTC blocks Sleeve C
        let (s0, tag0) = detect_sleeve_c("SOLUSDT", &bars, &ind_neg, idx, &btc_calm, &cfg);
        assert!(s0.is_none());
        assert_eq!(tag0, "c_no_btc_panic");

        // 2) Positive funding blocks Sleeve C
        let (s1, tag1) = detect_sleeve_c("SOLUSDT", &bars, &ind_pos, idx, &btc_panic, &cfg);
        assert!(s1.is_none());
        assert_eq!(tag1, "c_fund_blocked");

        // 3) High RSI2 blocks Sleeve C
        ind_neg.rsi2_d[idx] = 25.0;
        let (s2, tag2) = detect_sleeve_c("SOLUSDT", &bars, &ind_neg, idx, &btc_panic, &cfg);
        assert!(s2.is_none());
        assert_eq!(tag2, "c_rsi_blocked");

        // 4) All gates satisfied -> fires valid passive GTX Long order
        ind_neg.rsi2_d[idx] = 5.0;
        let (s_ok, tag_ok) = detect_sleeve_c("SOLUSDT", &bars, &ind_neg, idx, &btc_panic, &cfg);
        assert_eq!(tag_ok, "ok");
        let sig = s_ok.expect("Sleeve C should fire during G6 panic");
        assert_eq!(sig.sleeve, "C");
        assert_eq!(sig.side, 1);
        assert_eq!(sig.max_hold_bars, 72);
        assert!(sig.limit_px < sig.signal_close);
        assert!(sig.sl_px < sig.limit_px && sig.tp_px > sig.signal_close);

        // 5) Sleeve C runaway threshold anchors at signal_close (NOT deep limit_px),
        //    so bar-1 price hovering at signal_close never triggers premature runaway cancel.
        let mut st = LimitOcoState::new_with_config(cfg.clone(), t0);
        assert!(st.place_pending(sig.clone(), t0, None));
        let pend = st.pending.get("SOLUSDT").unwrap();
        let (runaway_px, frac) = st.pending_runaway_px(pend);
        assert!((frac - 0.60).abs() < 1e-9);
        assert!(
            runaway_px > sig.signal_close && runaway_px < sig.tp_px,
            "Sleeve C runaway_px={runaway_px} must sit strictly between signal_close={} and tp_px={}",
            sig.signal_close,
            sig.tp_px
        );

        // 6) Live pending queue honors Sleeve C max_pos = 3
        assert!(super::live_exec::plan_live_pending_slot(&st, "C", 1, 0.20).is_ok());

        // 7) Legacy V2.5 JSON state (no C fields, no C in sleeve_stats) loads seamlessly with V2.6 defaults
        let legacy_cfg: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live","a_vol_mult":1.2,"b_rsi2_min":87.5}"#).unwrap();
        assert!(legacy_cfg.enabled_c);
        assert_eq!(legacy_cfg.sleeve_c_max_pos, 3);
        assert!((legacy_cfg.c_limit_atr - 0.75).abs() < 1e-12);
        assert!((legacy_cfg.c_tp_rr - 0.50).abs() < 1e-12);
        let dir = std::env::temp_dir().join(format!("stars_v26_upgrade_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("legacy_v25.json");
        let mut v25_state = LimitOcoState::new_with_config(cfg, t0);
        v25_state.sleeve_stats.remove("C");
        v25_state.save(&path).unwrap();
        let loaded = LimitOcoState::load(&path);
        assert!(loaded.sleeve_stats.contains_key("C"));
        assert_eq!(loaded.sleeve_stats["C"].max, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_pure_strategy_curve_excludes_manual_trades_and_transfers() {
        let t0 = 1_750_000_000_000i64;
        let mut cfg = LimitOcoConfig::default();
        cfg.mode = "live".into();
        cfg.capital = 15_000.0;
        let mut st = LimitOcoState::new_with_config(cfg, t0);
        st.last_live_sync_ms = t0 + 5 * HOUR_MS;
        st.last_update = t0 + 5 * HOUR_MS;
        // Simulate polluted legacy live state: manual trades lost -$651 on Binance,
        // while strategy made +$400 then -$100 (+$300 realized) + open position net +$51 = +$351.
        st.pure_strategy_curve = false;
        st.equity = 14_700.0;
        st.cash = 14_650.0;
        st.realized_pnl = 300.0;
        st.history = vec![
            (t0, 15_000.0, 0.0),
            (t0 + HOUR_MS, 14_200.0, 0.2), // manual crash pollution
            (t0 + 5 * HOUR_MS, 14_700.0, 0.1),
        ];
        st.trades = vec![
            ClosedTrade {
                sleeve: "A".into(),
                symbol: "SOLUSDT".into(),
                side: -1,
                entry_ts: t0 + 60_000,
                exit_ts: t0 + 2 * HOUR_MS,
                hold_hours: 2,
                entry_px: 100.0,
                exit_px: 90.0,
                sl_px: 105.0,
                tp_px: 90.0,
                tp2_px: 0.0,
                sl_pct: 5.0,
                tp_pct: 10.0,
                qty: 40.0,
                notional: 4000.0,
                risk_usd: 200.0,
                net_pnl: 400.0,
                r_mult: 2.0,
                fee_usd: 2.0,
                funding_usd: 0.0,
                expected_exit_px: 90.0,
                slippage_usd: 0.0,
                slippage_bps: 0.0,
                reason: "TP".into(),
            },
            ClosedTrade {
                sleeve: "B".into(),
                symbol: "DOGEUSDT".into(),
                side: -1,
                entry_ts: t0 + 2 * HOUR_MS,
                exit_ts: t0 + 4 * HOUR_MS,
                hold_hours: 2,
                entry_px: 0.20,
                exit_px: 0.21,
                sl_px: 0.21,
                tp_px: 0.19,
                tp2_px: 0.0,
                sl_pct: 5.0,
                tp_pct: 5.0,
                qty: 10_000.0,
                notional: 2000.0,
                risk_usd: 100.0,
                net_pnl: -100.0,
                r_mult: -1.0,
                fee_usd: 1.0,
                funding_usd: 0.0,
                expected_exit_px: 0.21,
                slippage_usd: 0.0,
                slippage_bps: 0.0,
                reason: "SL".into(),
            },
        ];
        st.positions.insert(
            "JCTUSDT".into(),
            OpenPosition {
                sleeve: "B".into(),
                symbol: "JCTUSDT".into(),
                asset_class: "crypto".into(),
                side: -1,
                entry_ts: t0 + 4 * HOUR_MS,
                last_fund_ts: t0 + 4 * HOUR_MS,
                entry_px: 1.00,
                mark_px: 0.95,
                qty: 1000.0,
                orig_qty: 1000.0,
                notional: 950.0,
                risk_usd: 100.0,
                sl_px: 1.10,
                tp_px: 0.90,
                tp2_px: 0.0,
                tp1_frac: 1.0,
                tp1_qty: 1000.0,
                tp2_qty: 0.0,
                sl_pct: 10.0,
                tp_pct: 10.0,
                max_hold_bars: 96,
                max_hold_hours: 96,
                hold_bars: 1,
                hold_hours: 1,
                fee_usd: 1.0,
                funding_usd: 2.0,
                unreal_pnl: 50.0,
                unreal_r: 0.5,
                progress_pct: 50.0,
                reason: "test".into(),
                sl_order_id: Some(1),
                tp_order_id: Some(2),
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

        let dir = std::env::temp_dir().join(format!("stars_pure_curve_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("live_state.json");
        st.save(&path).unwrap();

        let mut loaded = LimitOcoState::load(&path);
        assert!(loaded.pure_strategy_curve);
        // Real Binance equity is preserved for margin sizing, while PnL & curve are 100% pure strategy
        assert!((loaded.equity - 14_700.0).abs() < 1e-6);
        assert!((loaded.pnl - 351.0).abs() < 1e-6, "got pnl={}", loaded.pnl);
        assert!((loaded.strategy_equity() - 15_351.0).abs() < 1e-6);
        assert_eq!(loaded.history.len(), 4);
        assert!((loaded.history[0].1 - 15_000.0).abs() < 1e-6);
        assert!((loaded.history[1].1 - 15_400.0).abs() < 1e-6);
        assert!((loaded.history[2].1 - 15_300.0).abs() < 1e-6);
        assert!((loaded.history[3].1 - 15_351.0).abs() < 1e-6);
        // Pure strategy DD is (15400 - 15300) / 15400 = 0.64935%, NOT polluted 5.33% manual DD
        assert!((loaded.max_dd_pct - (100.0 / 15_400.0 * 100.0)).abs() < 1e-3);

        // Live mark refresh keeps pure-strategy PnL immune to arbitrary wallet cash transfers
        loaded.cash = 20_000.0; // simulate +$5,350 deposit
        let mut marks = HashMap::new();
        marks.insert("JCTUSDT".into(), 0.94); // unreal becomes +60 -> open net +61 -> total +361
        loaded.recompute_stats(&marks, t0 + 6 * HOUR_MS, true);
        assert!((loaded.pnl - 361.0).abs() < 1e-6);
        assert!((loaded.history.last().unwrap().1 - 15_361.0).abs() < 1e-6);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sleeve_d_v30_squeeze_detection_ema18_exit_independent_slots_and_v26_upgrade() {
        let cfg = LimitOcoConfig::default();
        assert!(cfg.enabled_d);
        assert_eq!(cfg.sleeve_d_max_pos, 2);
        assert!((cfg.d_risk_per_trade - 0.005).abs() < 1e-12);
        assert_eq!(cfg.d_top_n_liquid, 150);
        assert!((cfg.d_max_funding_bp - (-0.75)).abs() < 1e-12);
        assert!(cfg.d_only_8h_funding);
        assert_eq!(cfg.d_ema_exit_period, 18);
        assert_eq!(cfg.d_ema_min_hold, 3);

        // Build 380 1h bars: steady uptrend above EMA168, fresh 7d breakout on bar 360 with 3x volume
        let t0 = 1_750_000_000_000i64 - (1_750_000_000_000i64 % HOUR_MS);
        let mut closes: Vec<f64> = (0..380)
            .map(|i| {
                if i < 360 {
                    10.0 + (i as f64) * 0.01
                } else if i == 360 {
                    14.2 // fresh breakout above 7d high (~13.66)
                } else if i < 366 {
                    14.3 // holds above EMA18 during first 5 bars
                } else {
                    12.8 // drops cleanly below EMA18 once hold_bars >= 6
                }
            })
            .collect();
        closes[359] = 13.50;
        let mut bars = make_bars(&closes, 0.008, 300_000.0, t0); // ~$7.2M/day (> $3M D threshold, < $15M A/B/C threshold!)
        bars[360].quote_volume = 900_000.0; // 3.0x avg_qv24
        // Make sure bar 366 doesn't trigger hard SL (SL ~ 14.2 - 3*0.23 ~ 13.5) — use small bar range on 360..366
        for b in &mut bars[361..370] {
            b.high = b.close * 1.003;
            b.low = b.close * 0.997;
        }
        // Keep bar 366 above hard SL while strictly below EMA18
        let break_ts = bars[360].open_time_ms;
        let break_close = break_ts + HOUR_MS;
        let fev_8h = vec![
            (break_close - 16 * HOUR_MS + 3, -0.0002),
            (break_close - 8 * HOUR_MS + 2, -0.0002),
            (break_close + 4, -0.0002), // -2.0bp (<= -0.75bp), 8h interval
        ];
        let fev_4h = vec![
            (break_close - 8 * HOUR_MS, -0.0002),
            (break_close - 4 * HOUR_MS, -0.0002),
            (break_close, -0.0002), // 4h escalated coin -> MUST be blocked
        ];
        let fev_pos = vec![
            (break_close - 8 * HOUR_MS, 0.0001),
            (break_close, 0.0001),
        ];

        let ind_8h = compute_indicators(&bars[..=360], &fev_8h, cfg.split_jump_pct, cfg.split_block_hours);
        let ind_4h = compute_indicators(&bars[..=360], &fev_4h, cfg.split_jump_pct, cfg.split_block_hours);
        let ind_pos = compute_indicators(&bars[..=360], &fev_pos, cfg.split_jump_pct, cfg.split_block_hours);

        // 1) Major / commodity exclusion
        assert_eq!(detect_sleeve_d("BTCUSDT", "crypto", &bars[..=360], &ind_8h, &fev_8h, 360, &cfg).1, "non_crypto");
        assert_eq!(detect_sleeve_d("ETHUSDT", "crypto", &bars[..=360], &ind_8h, &fev_8h, 360, &cfg).1, "non_crypto");
        assert_eq!(detect_sleeve_d("XAUUSDT", "commodity", &bars[..=360], &ind_8h, &fev_8h, 360, &cfg).1, "non_crypto");

        // 2) Funding & 8h interval gates
        assert_eq!(detect_sleeve_d("AXSUSDT", "crypto", &bars[..=360], &ind_pos, &fev_pos, 360, &cfg).1, "d_fund_blocked");
        assert_eq!(detect_sleeve_d("AXSUSDT", "crypto", &bars[..=360], &ind_4h, &fev_4h, 360, &cfg).1, "d_interval_blocked");

        // 3) Valid 8h negative-funding crypto breakout passes with market entry + EMA18 exit px
        let (sig_opt, tag) = detect_sleeve_d("AXSUSDT", "crypto", &bars[..=360], &ind_8h, &fev_8h, 360, &cfg);
        assert_eq!(tag, "ok");
        let sig = sig_opt.expect("Sleeve D breakout should pass");
        assert_eq!(sig.sleeve, "D");
        assert_eq!(sig.side, 1);
        assert!(sig.is_market_entry);
        assert_eq!(sig.tp_px, 0.0);
        assert!(sig.ema_exit_px > 0.0);

        // 4) Full shadow engine lifecycle: enters at market even when A/B/C already holds 5/5 slots!
        let mut st = LimitOcoState::new_with_config(cfg.clone(), t0);
        for k in 0..5 {
            let s = format!("FILL{k}USDT");
            st.positions.insert(
                s.clone(),
                OpenPosition {
                    sleeve: "A".into(),
                    symbol: s,
                    asset_class: "crypto".into(),
                    side: -1,
                    entry_ts: t0,
                    last_fund_ts: t0,
                    entry_px: 100.0,
                    mark_px: 100.0,
                    qty: 1.0,
                    orig_qty: 1.0,
                    notional: 100.0,
                    risk_usd: 10.0,
                    sl_px: 110.0,
                    tp_px: 88.0,
                    tp2_px: 0.0,
                    tp1_frac: 1.0,
                    tp1_qty: 1.0,
                    tp2_qty: 0.0,
                    sl_pct: 10.0,
                    tp_pct: 12.0,
                    max_hold_bars: 168,
                    max_hold_hours: 168,
                    hold_bars: 1,
                    hold_hours: 1,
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
                    is_live: false,
                },
            );
        }

        let btc_bars = make_bars(&[60_000.0; 380], 0.003, 50_000_000.0, t0);
        // Set bar 366 close strictly between SL (~13.56) and EMA18 (~14.08) so EMA18 triggers cleanly!
        let mut bm = HashMap::new();
        bm.insert("BTCUSDT".into(), btc_bars);
        // Adjust bar 366 close to 13.85 (above SL ~13.5, below EMA18 ~14.1)
        bars[366].close = 13.85;
        bars[366].open = 14.10;
        bars[366].high = 14.15;
        bars[366].low = 13.80;
        bm.insert("AXSUSDT".into(), bars.clone());
        let mut fm = HashMap::new();
        fm.insert("AXSUSDT".into(), fev_8h);
        let mut ac = HashMap::new();
        ac.insert("BTCUSDT".into(), "crypto".into());
        ac.insert("AXSUSDT".into(), "crypto".into());

        st.process_closed_bar(bars[360].open_time_ms, &bm, &fm, &ac, None);
        assert!(st.positions.contains_key("AXSUSDT"), "Sleeve D should open independently of 5/5 A-C slots");
        let dpos = &st.positions["AXSUSDT"];
        assert_eq!(dpos.sleeve, "D");
        assert!(dpos.is_ema_trailing());
        assert!(dpos.has_d_partial_tp());
        assert!(dpos.has_d_partial_tp2());
        assert!(!dpos.has_ladder());
        assert!((dpos.tp1_frac - 0.30).abs() < 1e-12);
        let exp_tp1 = dpos.entry_px + 1.40 * (dpos.entry_px - dpos.sl_px);
        let exp_tp2 = dpos.entry_px + 3.00 * (dpos.entry_px - dpos.sl_px);
        assert!((dpos.tp_px - exp_tp1).abs() < 1e-9);
        assert!((dpos.tp2_px - exp_tp2).abs() < 1e-9);
        // Independent 0.5%R sizing ($50 on $10,000), NOT 0.8%R ($80)
        assert!((dpos.risk_usd - 50.0).abs() < 2.0, "expected ~50 risk_usd, got {}", dpos.risk_usd);
        assert_eq!(st.funnel.d_entered, 1);

        // Step bars 361..=365 (hold_bars 1..5): stays open
        for idx in 361..=365 {
            st.process_closed_bar(bars[idx].open_time_ms, &bm, &fm, &ac, None);
            assert!(st.positions.contains_key("AXSUSDT"), "should still hold at bar {idx}");
        }
        // Step bar 366 (hold_bars == 6 && close < EMA18): MUST close with reason "EMA18"
        st.process_closed_bar(bars[366].open_time_ms, &bm, &fm, &ac, None);
        assert!(!st.positions.contains_key("AXSUSDT"));
        let tr = st.trades.last().expect("expected EMA18 closed trade");
        assert_eq!(tr.sleeve, "D");
        assert_eq!(tr.reason, "EMA18");

        // 5) Legacy V2.6 JSON upgrades seamlessly with Sleeve D defaults & sleeve_stats["D"]
        let legacy_cfg: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live","enabled_c":true}"#).unwrap();
        assert!(legacy_cfg.enabled_d);
        assert_eq!(legacy_cfg.sleeve_d_max_pos, 2);
        assert!((legacy_cfg.d_risk_per_trade - 0.005).abs() < 1e-12);
        let dir = std::env::temp_dir().join(format!("stars_v30_upgrade_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("legacy_v26.json");
        let mut v26 = LimitOcoState::new_with_config(cfg, t0);
        v26.sleeve_stats.remove("D");
        v26.save(&path).unwrap();
        let loaded = LimitOcoState::load(&path);
        assert!(loaded.sleeve_stats.contains_key("D"));
        assert_eq!(loaded.sleeve_stats["D"].max, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_legacy_squeeze_transfers_live_woousdt_position_idempotently() {
        let t0 = 1_796_961_635_797i64;
        let mut lcfg = LimitOcoConfig::default();
        lcfg.mode = "live".into();
        lcfg.capital = 14_750.0;
        let mut st = LimitOcoState::new_with_config(lcfg, t0 - HOUR_MS);
        st.last_live_sync_ms = t0;
        st.equity = 14_741.19;

        let mut scfg = crate::squeeze::SqueezeConfig::default();
        scfg.mode = "live".into();
        scfg.running = true;
        let mut sq = crate::squeeze::SqueezeState::new_with_config(scfg, t0 - HOUR_MS);
        sq.positions.insert(
            "WOOUSDT".into(),
            crate::squeeze::types::SqueezePosition {
                symbol: "WOOUSDT".into(),
                side: 1,
                entry_ts: t0,
                last_fund_ts: 1_796_961_600_000,
                entry_px: 0.01423,
                mark_px: 0.01436912,
                ema_exit_px: 0.01252076,
                qty: 40_999.0,
                notional: 589.12,
                risk_usd: 73.70,
                sl_px: 0.012405,
                sl_pct: 0.12657467,
                max_hold_hours: 168,
                hold_bars: 0,
                hold_hours: 0,
                fee_usd: 0.4658,
                funding_usd: 0.0,
                unreal_pnl: 5.70,
                unreal_r: 0.077,
                peak_r: 0.61,
                entry_funding_bp: -9.9341,
                entry_vol_ratio: 6.58,
                funding_interval_h: 8,
                reason: "7d突破 · 量比6.6x · 费率-9.93bp (8h结算)".into(),
                sl_order_id: Some(2000001848188172),
                is_live: true,
            },
        );

        let (p_n, t_n) = st.migrate_legacy_squeeze(&mut sq, t0 + 60_000);
        assert_eq!((p_n, t_n), (1, 0));
        assert!(sq.positions.is_empty());
        assert!(!sq.config.running);
        let woo = st.positions.get("WOOUSDT").expect("WOOUSDT must be migrated to Sleeve D");
        assert_eq!(woo.sleeve, "D");
        assert!(woo.is_ema_trailing());
        assert_eq!(woo.ema_exit_period, 18);
        assert_eq!(woo.ema_min_hold, 3);
        assert_eq!(woo.sl_order_id, Some(2000001848188172));
        assert_eq!(woo.tp_order_id, None);
        assert!((woo.sl_pct - 12.657467).abs() < 1e-4);
        assert_eq!(st.sleeve_stats["D"].open, 1);

        // Second invocation is a strict no-op
        assert_eq!(st.migrate_legacy_squeeze(&mut sq, t0 + 120_000), (0, 0));
    }

    #[test]
    fn v31_smooth_presets_apply_per_sleeve_risk_and_uniform_tiers_clear() {
        let mut cfg = LimitOcoConfig::default();
        cfg.apply_tier_preset("smooth");
        cfg.sanitize();
        assert_eq!(cfg.risk_tier, "smooth");
        assert!((cfg.risk_per_trade_for("A") - 0.006).abs() < 1e-12);
        assert!((cfg.risk_per_trade_for("B") - 0.008).abs() < 1e-12);
        assert!((cfg.risk_per_trade_for("C") - 0.010).abs() < 1e-12);
        assert!((cfg.risk_per_trade_for("D") - 0.006).abs() < 1e-12);
        assert!((cfg.max_pos_lev - 1.88).abs() < 1e-12);
        assert!((cfg.max_total_gross_lev - 5.0).abs() < 1e-12);
        assert!((cfg.d_max_pos_lev - 1.0).abs() < 1e-12);
        assert!((cfg.d_max_gross_lev - 2.5).abs() < 1e-12);

        cfg.apply_tier_preset("smooth+");
        assert!((cfg.risk_per_trade_for("C") - 0.012).abs() < 1e-12);
        assert!((cfg.d_max_gross_lev - 2.8).abs() < 1e-12);
        cfg.apply_tier_preset("rp24");
        assert!((cfg.risk_per_trade_for("A") - 0.0035).abs() < 1e-12);
        assert!((cfg.risk_per_trade_for("C") - 0.0135).abs() < 1e-12);

        cfg.apply_tier_preset("2.0x");
        assert!(cfg.a_risk_per_trade.is_none() && cfg.b_risk_per_trade.is_none() && cfg.c_risk_per_trade.is_none());
        for s in ["A", "B", "C"] {
            assert!((cfg.risk_per_trade_for(s) - 0.016).abs() < 1e-12);
        }
    }

    #[test]
    fn v31_legacy_json_without_per_sleeve_fields_inherits_uniform_risk() {
        let legacy = json!({"mode": "live", "risk_tier": "2.0x", "risk_per_trade": 0.016});
        let mut cfg: LimitOcoConfig = serde_json::from_value(legacy).unwrap();
        cfg.sanitize();
        assert!(cfg.a_risk_per_trade.is_none());
        assert!((cfg.risk_per_trade_for("B") - 0.016).abs() < 1e-12);
        // Invalid overrides are dropped / clamped by sanitize.
        cfg.a_risk_per_trade = Some(f64::NAN);
        cfg.b_risk_per_trade = Some(-1.0);
        cfg.c_risk_per_trade = Some(0.5);
        cfg.sanitize();
        assert!(cfg.a_risk_per_trade.is_none() && cfg.b_risk_per_trade.is_none());
        assert_eq!(cfg.c_risk_per_trade, Some(0.05));
    }

    #[test]
    fn v32_parse_oi_hist_snapshot_is_strictly_causal_and_sorts_unsorted_rows() {
        let bar_ts = 1_735_689_600_000i64;
        let bar_close = bar_ts + HOUR_MS;
        let qv24 = 20_000_000.0;
        // Deliberately unsorted 5m OI rows, including bar_close and future points AFTER (bar_close - 5m) that MUST be ignored!
        let rows = vec![
            (bar_close + 300_000, 9_999.0, 999_000_000.0), // future bar -> forbidden
            (bar_close, 8_888.0, 888_000_000.0),           // exact bar_close (> bar_close - 5m) -> forbidden (matches backtest t+55m)
            (bar_close - 300_000, 1_050.0, 5_000_000.0),   // 5m before close: latest valid snapshot!
            (bar_close - 6 * HOUR_MS - 300_000, 1_000.0, 4_500_000.0), // 6h prior
            (bar_close - 3_600_000, 1_020.0, 4_800_000.0),
        ];
        let snap = crate::limitoco::signals::parse_oi_hist_snapshot(&rows, bar_close, qv24).unwrap();
        assert!((snap.oi_chg6.unwrap() - 0.05).abs() < 1e-12);
        assert!((snap.oi_to_vol24.unwrap() - 0.25).abs() < 1e-12);

        // Stale snapshot (> 2h old) must return None cleanly rather than forward-filling
        let stale = vec![(bar_close - 3 * HOUR_MS, 1_000.0, 5_000_000.0)];
        assert!(crate::limitoco::signals::parse_oi_hist_snapshot(&stale, bar_close, qv24).is_none());
    }

    #[test]
    fn v32_apply_oi_filter_and_scale_b_halves_risk_and_d_blocks_low_oiv() {
        let cfg = LimitOcoConfig::default();
        assert!((cfg.b_oi_surge_chg6_pct - 0.010).abs() < 1e-12);
        assert!((cfg.b_oi_surge_risk_mult - 0.50).abs() < 1e-12);
        assert!((cfg.d_min_oi_to_vol24 - 0.12).abs() < 1e-12);

        let mk_sig = |slv: &str| SignalOrder {
            sleeve: slv.into(),
            symbol: "TESTUSDT".into(),
            side: if slv == "B" { -1 } else { 1 },
            limit_px: 100.0,
            sl_px: if slv == "B" { 109.0 } else { 90.0 },
            tp_px: if slv == "B" { 96.4 } else { 0.0 },
            tp2_px: 0.0,
            tp1_frac: 1.0,
            expire_bars: 12,
            max_hold_bars: 96,
            score: 1.0,
            sl_pct: 0.09,
            tp_pct: 0.036,
            signal_close: 100.0,
            atr24: 2.0,
            funding_rate: 0.0001,
            reason: "base".into(),
            is_market_entry: slv == "D",
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio: 0.0,
        };

        // 1. Sleeve B with 6h OI +2.5% (> +1.0%) -> scaled to 0.50x
        let mut sig_b_surge = mk_sig("B");
        let snap_surge = OiMetricsSnapshot { oi_chg6: Some(0.025), oi_to_vol24: Some(0.30), oi_usd: Some(3e6) };
        let res = crate::limitoco::signals::apply_oi_filter_and_scale(&cfg, &mut sig_b_surge, Some(&snap_surge)).unwrap();
        assert!(res.is_some());
        assert!((sig_b_surge.risk_mult - 0.50).abs() < 1e-12);

        // 2. Sleeve B with 6h OI +0.4% (<= +1.0%) -> stays 1.0x
        let mut sig_b_calm = mk_sig("B");
        let snap_calm = OiMetricsSnapshot { oi_chg6: Some(0.004), oi_to_vol24: Some(0.30), oi_usd: Some(3e6) };
        let res2 = crate::limitoco::signals::apply_oi_filter_and_scale(&cfg, &mut sig_b_calm, Some(&snap_calm)).unwrap();
        assert!(res2.is_none());
        assert!((sig_b_calm.risk_mult - 1.0).abs() < 1e-12);

        // 3. Sleeve D with OI/Vol 0.08 (< 0.12) -> blocked; with 0.25 -> passes
        let mut sig_d_low = mk_sig("D");
        let snap_low = OiMetricsSnapshot { oi_chg6: Some(0.0), oi_to_vol24: Some(0.08), oi_usd: Some(1e6) };
        assert_eq!(
            crate::limitoco::signals::apply_oi_filter_and_scale(&cfg, &mut sig_d_low, Some(&snap_low)),
            Err("d_oi_blocked")
        );
        let mut sig_d_ok = mk_sig("D");
        let snap_ok = OiMetricsSnapshot { oi_chg6: Some(0.0), oi_to_vol24: Some(0.25), oi_usd: Some(5e6) };
        assert!(crate::limitoco::signals::apply_oi_filter_and_scale(&cfg, &mut sig_d_ok, Some(&snap_ok)).is_ok());

        // 4. Fail open safely when OI snapshot is unavailable
        let mut sig_d_none = mk_sig("D");
        assert!(crate::limitoco::signals::apply_oi_filter_and_scale(&cfg, &mut sig_d_none, None).is_ok());
    }

    #[test]
    fn v32_legacy_json_without_oi_fields_defaults_seamlessly() {
        let legacy_cfg = json!({"mode": "live", "risk_tier": "smooth+", "risk_per_trade": 0.008});
        let mut cfg: LimitOcoConfig = serde_json::from_value(legacy_cfg).unwrap();
        cfg.sanitize();
        assert!((cfg.b_oi_surge_chg6_pct - 0.010).abs() < 1e-12);
        assert!((cfg.b_oi_surge_risk_mult - 0.50).abs() < 1e-12);
        assert!((cfg.d_min_oi_to_vol24 - 0.12).abs() < 1e-12);

        let legacy_pend = json!({
            "sleeve": "B", "symbol": "JCTUSDT", "side": -1,
            "limit_px": 0.000863, "mark_px": 0.00086, "dist_to_fill_pct": 0.3,
            "sl_px": 0.000986, "tp_px": 0.000813, "sl_pct": 14.2, "tp_pct": 5.8,
            "expire_hours": 12, "max_hold_bars": 96, "age_hours": 1, "score": 0.1,
            "funding_bp": 1.0, "created_ts": 1700000000000i64, "reason": "legacy"
        });
        let p: PendingOrder = serde_json::from_value(legacy_pend).unwrap();
        assert!((p.effective_risk_mult() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn v33_parse_taker_ls_snapshot_strict_causal_5m_cutoff() {
        let bar_close = 1_750_000_000_000i64;
        let rows = vec![
            (bar_close - 15 * 60_000, 0.92),
            (bar_close - 5 * 60_000, 1.24),  // exact cutoff (<= bar_close - 5m) -> MUST pick this
            (bar_close - 4 * 60_000, 0.50),  // too late (> cutoff) -> MUST ignore
            (bar_close, 0.40),               // bar_close -> MUST ignore
            (bar_close + 5 * 60_000, 0.30),  // future -> MUST ignore
        ];
        let snap = crate::limitoco::signals::parse_taker_ls_snapshot(&rows, bar_close, 42).unwrap();
        assert!((snap.buy_sell_ratio - 1.24).abs() < 1e-12);
        assert_eq!(snap.timestamp_ms, bar_close - 5 * 60_000);
        assert_eq!(snap.latency_ms, 42);

        // Stale snapshot (> 2h before cutoff) must return None
        let stale = vec![(bar_close - 3 * HOUR_MS, 1.30)];
        assert!(crate::limitoco::signals::parse_taker_ls_snapshot(&stale, bar_close, 10).is_none());
    }

    #[test]
    fn v33_apply_a_sniper_4f_factors_clamping_shadow_and_fail_open() {
        use super::TakerLsSnapshot;
        let bar_close = 1_750_000_000_000i64;
        let cfg = LimitOcoConfig::default();
        assert!(cfg.a_sniper_enabled);
        assert!(!cfg.a_sniper_shadow_only);

        let mk_a = |side: i8, vol_ratio: f64| SignalOrder {
            sleeve: "A".into(),
            symbol: "NEARUSDT".into(),
            side,
            limit_px: 2.50,
            sl_px: if side == -1 { 2.75 } else { 2.25 },
            tp_px: if side == -1 { 2.20 } else { 2.80 },
            tp2_px: if side == -1 { 2.05 } else { 2.95 },
            tp1_frac: 0.50,
            expire_bars: 12,
            max_hold_bars: 168,
            score: vol_ratio,
            sl_pct: 0.10,
            tp_pct: 0.12,
            signal_close: 2.48,
            atr24: 0.08,
            funding_rate: 0.0001,
            reason: "7d向下放量跌破".into(),
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 1.0,
            vol_ratio,
        };

        // 1. A Long is untouched
        let mut a_long = mk_a(1, 1.5);
        assert!(crate::limitoco::signals::apply_a_sniper_4f(&cfg, &mut a_long, None, None, bar_close).is_none());
        assert!((a_long.risk_mult - 1.0).abs() < 1e-12);

        // 2. Strong deleveraging crash breakdown: oi_chg6=-3.5%, taker_ls=0.80, vol=3.5x, oiv=0.40 -> 1.40x boost
        let mut s_boost = mk_a(-1, 3.5);
        let oi_drop = OiMetricsSnapshot { oi_chg6: Some(-0.035), oi_to_vol24: Some(0.40), oi_usd: Some(4e7) };
        let tkr_sell = TakerLsSnapshot { buy_sell_ratio: 0.80, timestamp_ms: bar_close - 5 * 60_000, latency_ms: 25 };
        let log1 = crate::limitoco::signals::apply_a_sniper_4f(&cfg, &mut s_boost, Some(&oi_drop), Some(&tkr_sell), bar_close).unwrap();
        assert!((s_boost.risk_mult - 1.40).abs() < 1e-12);
        assert!(log1.contains("1.40x"));

        // 3. All 3 penalties triggered (taker_ls=1.30, vol=1.8x, oiv=0.10 -> 0.5^3 = 0.125 -> floor clamped to 0.20x)
        let mut s_floor = mk_a(-1, 1.8);
        let oi_weak = OiMetricsSnapshot { oi_chg6: Some(0.01), oi_to_vol24: Some(0.10), oi_usd: Some(5e6) };
        let tkr_buy = TakerLsSnapshot { buy_sell_ratio: 1.30, timestamp_ms: bar_close - 5 * 60_000, latency_ms: 30 };
        let log2 = crate::limitoco::signals::apply_a_sniper_4f(&cfg, &mut s_floor, Some(&oi_weak), Some(&tkr_buy), bar_close).unwrap();
        assert!((s_floor.risk_mult - 0.20).abs() < 1e-12);
        assert!(log2.contains("0.20x"));

        // 4. Fail-open when OI & taker_ls are None (only vol_ratio < 2.5 applies -> 0.50x)
        let mut s_failopen = mk_a(-1, 2.0);
        let log3 = crate::limitoco::signals::apply_a_sniper_4f(&cfg, &mut s_failopen, None, None, bar_close).unwrap();
        assert!((s_failopen.risk_mult - 0.50).abs() < 1e-12);
        assert!(log3.contains("fail-open"));

        // 5. Shadow-only mode logs counterfactual 0.20x without modifying risk_mult (stays 1.0x)
        let mut cfg_shadow = LimitOcoConfig::default();
        cfg_shadow.a_sniper_shadow_only = true;
        let mut s_sh = mk_a(-1, 1.8);
        let log4 = crate::limitoco::signals::apply_a_sniper_4f(&cfg_shadow, &mut s_sh, Some(&oi_weak), Some(&tkr_buy), bar_close).unwrap();
        assert!((s_sh.risk_mult - 1.0).abs() < 1e-12);
        assert!(log4.contains("影子"));
        assert!(log4.contains("0.20x"));
    }

    #[test]
    fn v33_effective_risk_mult_never_promotes_zero_or_negative_to_full_size() {
        let mut sig = SignalOrder {
            sleeve: "A".into(),
            symbol: "TESTUSDT".into(),
            side: -1,
            limit_px: 100.0,
            sl_px: 110.0,
            tp_px: 88.0,
            tp2_px: 82.0,
            tp1_frac: 0.5,
            expire_bars: 12,
            max_hold_bars: 168,
            score: 2.0,
            sl_pct: 0.10,
            tp_pct: 0.12,
            signal_close: 99.0,
            atr24: 3.0,
            funding_rate: 0.0,
            reason: "t".into(),
            is_market_entry: false,
            ema_exit_px: 0.0,
            risk_mult: 0.0,
            vol_ratio: 2.0,
        };
        assert_eq!(sig.effective_risk_mult(), 0.0);
        sig.risk_mult = -0.25;
        assert_eq!(sig.effective_risk_mult(), 0.0);
        sig.risk_mult = 0.20;
        assert!((sig.effective_risk_mult() - 0.20).abs() < 1e-12);
        sig.risk_mult = f64::NAN;
        assert!((sig.effective_risk_mult() - 1.0).abs() < 1e-12);

        // Zero risk_mult must also be skipped by place_pending WITHOUT emitting a misleading SIGNAL log
        sig.risk_mult = 0.0;
        let mut st = LimitOcoState::new_with_config(LimitOcoConfig::default(), 1_735_689_600_000);
        let ev_before = st.events.len();
        assert!(!st.place_pending(sig.clone(), 1_735_689_600_000, Some(99.0)));
        assert!(st.pending.is_empty());
        assert_eq!(st.events.len(), ev_before);

        // apply_a_sniper_4f must NEVER promote a 0.0 risk_mult signal back up to a_sniper_min_mult (0.20)
        let cfg = LimitOcoConfig::default();
        let mut zero_a = sig;
        zero_a.risk_mult = 0.0;
        let _ = crate::limitoco::signals::apply_a_sniper_4f(&cfg, &mut zero_a, None, None, 1_750_000_000_000);
        assert_eq!(zero_a.risk_mult, 0.0);

        // aggregate_closing_fills must reject partial userTrades (< 98% of orig_qty) so delayed fills never wipe remaining PnL
        let partial_fills = vec![super::binance::BinanceTradeFill {
            symbol: "ETCUSDT".into(),
            order_id: 10,
            time: 1_750_000_000_000,
            price: 114.0,
            qty: 3.0,
            realized_pnl: 42.0,
            commission: 0.068,
            commission_asset: "USDT".into(),
        }];
        assert!(super::live_exec::aggregate_closing_fills(&partial_fills, 10.0, super::live_exec::LIVE_TAKER_FEE, None).is_none());
        let full_fills = vec![
            partial_fills[0].clone(),
            super::binance::BinanceTradeFill {
                symbol: "ETCUSDT".into(),
                order_id: 11,
                time: 1_750_000_001_000,
                price: 98.0,
                qty: 7.0,
                realized_pnl: -14.0,
                commission: 0.55,
                commission_asset: "USDT".into(),
            },
        ];
        let agg = super::live_exec::aggregate_closing_fills(&full_fills, 10.0, super::live_exec::LIVE_TAKER_FEE, None).unwrap();
        assert!((agg.pnl_gross - 28.0).abs() < 1e-9);
        assert!((agg.vwap_px.unwrap() - 102.8).abs() < 1e-9);

        // BNB commission converts via BNBUSDT mark price when available, and falls back to pure 5bp LIVE_TAKER_FEE otherwise
        let bnb_fill = super::binance::BinanceTradeFill {
            symbol: "FFUSDT".into(),
            order_id: 12,
            time: 1_750_000_002_000,
            price: 0.047,
            qty: 50_000.0,
            realized_pnl: -200.0,
            commission: 0.0017625, // ~4.5bp on $2350 at BNB=$600 -> $1.0575
            commission_asset: "BNB".into(),
        };
        let fee_bnb = super::live_exec::fill_commission_usd(&bnb_fill, super::live_exec::LIVE_TAKER_FEE, Some(600.0));
        assert!((fee_bnb - 1.0575).abs() < 1e-6);
        let fee_fallback = super::live_exec::fill_commission_usd(&bnb_fill, super::live_exec::LIVE_TAKER_FEE, None);
        assert!((fee_fallback - (0.047 * 50_000.0 * 0.0005)).abs() < 1e-6);
    }

    #[test]
    fn v33_strategy_d_pure_partial_tp_and_legacy_compat() {
        // 1. Legacy JSON config without V3.3 fields deserializes cleanly with V3.3 defaults
        let legacy_cfg = json!({"mode": "live", "risk_tier": "smooth+", "risk_per_trade": 0.008});
        let mut cfg: LimitOcoConfig = serde_json::from_value(legacy_cfg).unwrap();
        cfg.sanitize();
        assert!(cfg.a_sniper_enabled);
        assert!(!cfg.a_sniper_shadow_only);
        assert!((cfg.d_tp1_rr - 1.40).abs() < 1e-12);
        assert!((cfg.d_tp1_frac - 0.30).abs() < 1e-12);
        assert!(cfg.d_has_partial_tp());

        // 2. Shadow Strategy D position with 30% @ +1.4R TP1 + EMA18 exit (NO SL change!)
        let mut st = LimitOcoState::new_with_config(cfg, 1_735_689_600_000);
        // entry=100, sl=90 (1R=10), tp1=114 (+1.4R), orig_qty=10 (risk=$100, tp1_qty=3, tp2_qty=7)
        let mut d_pos = OpenPosition {
            sleeve: "D".into(),
            symbol: "ETCUSDT".into(),
            asset_class: "crypto".into(),
            side: 1,
            entry_ts: 1_735_689_600_000,
            last_fund_ts: 1_735_689_600_000,
            entry_px: 100.0,
            mark_px: 100.0,
            qty: 10.0,
            orig_qty: 10.0,
            notional: 1000.0,
            risk_usd: 100.0,
            sl_px: 90.0,
            tp_px: 114.0,
            tp2_px: 0.0,
            tp1_frac: 0.30,
            tp1_qty: 3.0,
            tp2_qty: 7.0,
            sl_pct: 10.0,
            tp_pct: 14.0,
            max_hold_bars: 168,
            max_hold_hours: 168,
            hold_bars: 10,
            hold_hours: 10,
            fee_usd: 0.8,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: "test_d".into(),
            sl_order_id: Some(9001),
            tp_order_id: Some(9002),
            tp2_order_id: None,
            tp1_filled: false,
            tp2_filled: false,
            tp1_fill_px: 0.0,
            tp1_filled_qty: 0.0,
            partial_realized_pnl: 0.0,
            partial_exit_fee: 0.0,
            ema_exit_px: 102.0,
            ema_exit_period: 18,
            ema_min_hold: 6,
            is_live: false,
        };
        assert!(d_pos.is_ema_trailing());
        assert!(d_pos.has_d_partial_tp());
        assert!(d_pos.has_partial_tp());
        assert!(!d_pos.has_ladder());

        // Trigger TP1 fill (30% @ 114 -> +$42 gross); SL must remain untouched at 90.0!
        st.apply_shadow_tp1_fill(1_735_693_200_000, &mut d_pos);
        assert!(d_pos.tp1_filled);
        assert!((d_pos.sl_px - 90.0).abs() < 1e-12);
        assert!((d_pos.qty - 7.0).abs() < 1e-12);
        assert!((d_pos.tp1_filled_qty - 3.0).abs() < 1e-12);
        assert!((d_pos.partial_realized_pnl - 42.0).abs() < 1e-9);

        // Remaining 70% closes at 98.0 via EMA18 -> combined gross = +42 + 7*(98-100) = +$28 (instead of -$20!)
        let rem_pnl = d_pos.qty * (98.0 - d_pos.entry_px);
        let rem_fee = d_pos.qty * 98.0 * st.config.time_exit_cost;
        let (c_px, c_fee, c_pnl) = LimitOcoState::combine_exit_with_partial(&d_pos, 98.0, rem_fee, rem_pnl);
        assert!((c_pnl - 28.0).abs() < 1e-9);
        assert!((c_px - 102.8).abs() < 1e-9);
        st.record_closed_trade(1_735_696_800_000, &d_pos, c_px, c_fee, c_pnl, "TP1+EMA18");
        assert_eq!(st.trades.len(), 1);
        assert_eq!(st.trades[0].reason, "TP1+EMA18");
        assert!(st.trades[0].net_pnl > 25.0);

        // 3. Expected exit px for TP1+SL on D partial TP computes exact qty-weighted blend: 0.3*114 + 0.7*90 = 97.2
        assert!((d_pos.expected_exit_px_for("TP1+SL", 97.0) - 97.2).abs() < 1e-9);

        // 4. Legacy live D position (tp_px == 0.0, like existing ETCUSDT) has !has_d_partial_tp()
        let mut legacy_d = d_pos.clone();
        legacy_d.tp_px = 0.0;
        legacy_d.tp1_frac = 1.0;
        legacy_d.tp1_filled = false;
        assert!(!legacy_d.has_d_partial_tp());
        assert!(!legacy_d.has_partial_tp());
    }

    #[test]
    fn v34_al25_and_cb_mutex_gates_and_legacy_compat() {
        // 1. Legacy V3.3 JSON without V3.4 fields deserializes seamlessly to defaults (2.50x / true)
        let mut cfg: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live","a_vol_mult":1.20}"#).unwrap();
        cfg.sanitize();
        assert!((cfg.a_vol_mult - 1.20).abs() < 1e-12);
        assert!((cfg.a_long_vol_mult - 2.50).abs() < 1e-12);
        assert!(cfg.b_cb_mutex_pause);
        assert!((cfg.a_vol_mult_for_side(1) - 2.50).abs() < 1e-12);
        assert!((cfg.a_vol_mult_for_side(-1) - 1.20).abs() < 1e-12);

        // 2. Sleeve A Long requires >= 2.5x while Sleeve A Short still passes at 1.25x
        let t0 = 1_750_000_000_000i64;
        let mut up_px: Vec<f64> = (0..380).map(|i| 100.0 + (i as f64) * 0.05).collect();
        let idx = up_px.len() - 1;
        up_px[idx - 1] = 117.0;
        up_px[idx] = 126.0;
        let mut long_22 = make_bars(&up_px, 0.005, 5_000_000.0, t0);
        long_22[idx].quote_volume = 5_000_000.0 * 2.2;
        let ind_22 = compute_indicators(&long_22, &[], 0.35, 72);
        let btc_bull = BtcRegime {
            bar_ts: long_22[idx].open_time_ms,
            price: 100_000.0,
            ema168: 95_000.0,
            ema336: 90_000.0,
            bull_ok: true,
            short_ok: false,
            ret3h: 0.0,
            ret6h: 0.005,
            ret24h: 0.01,
            crash_guard_active: false,
            b_surge_guard_active: false,
            funding_rate: 0.0,
            label: "多头".into(),
        };
        let (s_blk, t_blk) = detect_sleeve_a("ETHUSDT", &long_22, &ind_22, idx, &btc_bull, &cfg);
        assert!(s_blk.is_none());
        assert_eq!(t_blk, "a_vol_blocked");

        let mut long_26 = long_22.clone();
        long_26[idx].quote_volume = 5_000_000.0 * 2.6;
        let ind_26 = compute_indicators(&long_26, &[], 0.35, 72);
        let (s_ok, t_ok) = detect_sleeve_a("ETHUSDT", &long_26, &ind_26, idx, &btc_bull, &cfg);
        assert!(s_ok.is_some(), "2.6x long breakout must pass V3.4 a_long_vol_mult=2.50, got {t_ok}");

        // Short breakout at 1.3x still passes (a_vol_mult = 1.20 unchanged)
        let mut dn_px: Vec<f64> = (0..380).map(|i| 200.0 - (i as f64) * 0.1).collect();
        dn_px[idx - 1] = 165.0;
        dn_px[idx] = 152.0;
        let mut short_13 = make_bars(&dn_px, 0.005, 5_000_000.0, t0);
        short_13[idx].quote_volume = 5_000_000.0 * 1.30;
        let ind_s13 = compute_indicators(&short_13, &[], 0.35, 72);
        let btc_bear = BtcRegime {
            bar_ts: short_13[idx].open_time_ms,
            price: 80_000.0,
            ema168: 85_000.0,
            ema336: 90_000.0,
            bull_ok: false,
            short_ok: true,
            ret3h: 0.0,
            ret6h: -0.01,
            ret24h: -0.02,
            crash_guard_active: false,
            b_surge_guard_active: false,
            funding_rate: 0.0,
            label: "空头".into(),
        };
        let (ss_ok, ts_ok) = detect_sleeve_a("SOLUSDT", &short_13, &ind_s13, idx, &btc_bear, &cfg);
        assert!(ss_ok.is_some(), "1.3x short breakout must still pass a_vol_mult=1.20, got {ts_ok}");

        // 3. CB crash mutex gate: blocks B when has_open_c || btc_crash_guard_active, allows otherwise or when disabled
        assert!(!cfg.b_paused_by_cb_mutex(false, false));
        assert!(cfg.b_paused_by_cb_mutex(true, false));
        assert!(cfg.b_paused_by_cb_mutex(false, true));
        assert!(cfg.b_paused_by_cb_mutex(true, true));
        let mut cfg_off = cfg.clone();
        cfg_off.b_cb_mutex_pause = false;
        assert!(!cfg_off.b_paused_by_cb_mutex(true, true));
    }

    #[test]
    fn v35_sleeve_b_btc3h_evac_shadow_and_live_compat() {
        // 1. Legacy V3.4 JSON without `b_btc_3h_evac_pct` defaults seamlessly to 0.025 (+2.5%),
        //    and `sanitize()` handles negative / overflow / disabled (0.0) cleanly.
        let mut cfg: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live","b_cb_mutex_pause":true}"#).unwrap();
        cfg.sanitize();
        assert!((cfg.b_btc_3h_evac_pct - 0.025).abs() < 1e-12);
        assert!(cfg.b_evac_triggered(0.025));
        assert!(cfg.b_evac_triggered(0.031));
        assert!(!cfg.b_evac_triggered(0.0249));

        let mut cfg_clamp = cfg.clone();
        cfg_clamp.b_btc_3h_evac_pct = -0.05;
        cfg_clamp.sanitize();
        assert!((cfg_clamp.b_btc_3h_evac_pct - 0.025).abs() < 1e-12);
        cfg_clamp.b_btc_3h_evac_pct = 0.50;
        cfg_clamp.sanitize();
        assert!((cfg_clamp.b_btc_3h_evac_pct - 0.20).abs() < 1e-12);
        cfg_clamp.b_btc_3h_evac_pct = 0.0;
        cfg_clamp.sanitize();
        assert_eq!(cfg_clamp.b_btc_3h_evac_pct, 0.0);
        assert!(!cfg_clamp.b_evac_triggered(0.10));

        // 2. Build 360 bars where BTC surges +3.0% over the last 3 closed bars (idx-3 -> idx)
        let t0 = 1_760_000_000_000i64;
        let mut btc_px: Vec<f64> = (0..360).map(|_| 50_000.0).collect();
        let last = btc_px.len() - 1;
        btc_px[last - 3] = 50_000.0;
        btc_px[last - 2] = 50_500.0;
        btc_px[last - 1] = 51_000.0;
        btc_px[last] = 51_500.0; // +3.0% 3h return
        let btc_bars = make_bars(&btc_px, 0.002, 100_000_000.0, t0);
        let btc_ind = compute_indicators(&btc_bars, &[], 0.35, 72);
        let bar_ts = btc_bars[last].open_time_ms;
        let bar_close_ms = bar_ts + HOUR_MS;
        let reg = crate::limitoco::signals::build_btc_regime(&btc_bars, &btc_ind, last, bar_ts, &cfg);
        assert!((reg.ret3h - 0.03).abs() < 1e-9);

        // Helper to build a tracked short position
        let make_short = |sleeve: &str, sym: &str, entry_ts: i64, entry_px: f64, sl_px: f64, tp_px: f64| OpenPosition {
            sleeve: sleeve.into(),
            symbol: sym.into(),
            asset_class: "CRYPTO".into(),
            side: -1,
            entry_ts,
            last_fund_ts: entry_ts,
            entry_px,
            mark_px: entry_px,
            qty: 100.0,
            orig_qty: 100.0,
            notional: 100.0 * entry_px,
            risk_usd: 100.0 * (sl_px - entry_px),
            sl_px,
            tp_px,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            tp1_qty: 0.0,
            tp2_qty: 0.0,
            sl_pct: (sl_px - entry_px) / entry_px,
            tp_pct: (entry_px - tp_px) / entry_px,
            max_hold_bars: 96,
            max_hold_hours: 96,
            hold_bars: 4,
            hold_hours: 4,
            fee_usd: 0.2,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: "test".into(),
            sl_order_id: Some(101),
            tp_order_id: Some(102),
            tp2_order_id: None,
            tp1_filled: false,
            tp2_filled: false,
            tp1_fill_px: 0.0,
            tp1_filled_qty: 0.0,
            partial_realized_pnl: 0.0,
            partial_exit_fee: 0.0,
            is_live: true,
            ema_exit_px: 0.0,
            ema_exit_period: 0,
            ema_min_hold: 0,
        };

        // 3 altcoin series:
        // - B_REDUSDT (B short, entry 10.0, sl 11.0, tp 9.6): closes at 10.3 -> underwater (-30.2 < 0) -> MUST EVACUATE
        // - B_WINUSDT (B short, entry 10.0, sl 11.0, tp 9.6): closes at 9.8  -> profitable (+19.8 > 0) -> MUST STAY OPEN
        // - A_REDUSDT (A short, entry 10.0, sl 11.0, tp 8.8): closes at 10.3 -> Sleeve A -> MUST STAY OPEN
        // - B_NEWUSDT (B short, entry_ts >= bar_close_ms): opened after bar closed -> MUST STAY OPEN
        let mut bars_by_sym: HashMap<String, Vec<Bar1h>> = HashMap::new();
        bars_by_sym.insert("BTCUSDT".into(), btc_bars.clone());
        let mut px_red: Vec<f64> = (0..360).map(|_| 10.0).collect();
        px_red[last] = 10.3;
        bars_by_sym.insert("B_REDUSDT".into(), make_bars(&px_red, 0.005, 5_000_000.0, t0));
        bars_by_sym.insert("A_REDUSDT".into(), make_bars(&px_red, 0.005, 5_000_000.0, t0));
        bars_by_sym.insert("B_NEWUSDT".into(), make_bars(&px_red, 0.005, 5_000_000.0, t0));
        let mut px_win: Vec<f64> = (0..360).map(|_| 10.0).collect();
        px_win[last] = 9.8;
        bars_by_sym.insert("B_WINUSDT".into(), make_bars(&px_win, 0.005, 5_000_000.0, t0));

        // 3. Test live evaluator `evaluate_live_closed_bar_exits`
        let mut live_st = LimitOcoState::new_with_config(cfg.clone(), bar_ts - 5 * HOUR_MS);
        live_st.positions.insert("B_REDUSDT".into(), make_short("B", "B_REDUSDT", bar_ts - 4 * HOUR_MS, 10.0, 11.0, 9.6));
        live_st.positions.insert("B_WINUSDT".into(), make_short("B", "B_WINUSDT", bar_ts - 4 * HOUR_MS, 10.0, 11.0, 9.6));
        live_st.positions.insert("A_REDUSDT".into(), make_short("A", "A_REDUSDT", bar_ts - 4 * HOUR_MS, 10.0, 11.0, 8.8));
        live_st.positions.insert("B_NEWUSDT".into(), make_short("B", "B_NEWUSDT", bar_close_ms + 1_000, 10.0, 11.0, 9.6));

        // Stale window (`allow_b_evac = false`) must NOT trigger B_V_EXIT
        let stale_exits = live_st.evaluate_live_closed_bar_exits(bar_ts, &bars_by_sym, false);
        assert!(stale_exits.is_empty(), "stale restart window must not fire B_V_EXIT");

        // Fresh hourly close (`allow_b_evac = true`) must fire ONLY on underwater existing B short
        let live_exits = live_st.evaluate_live_closed_bar_exits(bar_ts, &bars_by_sym, true);
        assert_eq!(live_exits, vec![("B_REDUSDT".to_string(), "B_V_EXIT".to_string())]);

        // 4. Test shadow closed-bar processor (`process_closed_bar_with_opts`) parity
        let mut sh_cfg = cfg.clone();
        sh_cfg.mode = "shadow".into();
        let mut sh_st = LimitOcoState::new_with_config(sh_cfg, bar_ts - 5 * HOUR_MS);
        sh_st.positions.insert("B_REDUSDT".into(), make_short("B", "B_REDUSDT", bar_ts - 4 * HOUR_MS, 10.0, 11.0, 9.6));
        sh_st.positions.insert("B_WINUSDT".into(), make_short("B", "B_WINUSDT", bar_ts - 4 * HOUR_MS, 10.0, 11.0, 9.6));
        sh_st.positions.insert("A_REDUSDT".into(), make_short("A", "A_REDUSDT", bar_ts - 4 * HOUR_MS, 10.0, 11.0, 8.8));
        let empty_f = HashMap::new();
        let asset_cls: HashMap<String, String> = bars_by_sym.keys().map(|k| (k.clone(), "CRYPTO".into())).collect();
        sh_st.process_closed_bar_with_opts(bar_ts, &bars_by_sym, &empty_f, &asset_cls, None, false);

        assert!(!sh_st.positions.contains_key("B_REDUSDT"), "underwater B short must evacuate on BTC 3h +3%");
        assert!(sh_st.positions.contains_key("B_WINUSDT"), "profitable B short must remain open");
        assert!(sh_st.positions.contains_key("A_REDUSDT"), "Sleeve A short must remain open");
        assert_eq!(sh_st.trades.len(), 1);
        assert_eq!(sh_st.trades[0].symbol, "B_REDUSDT");
        assert_eq!(sh_st.trades[0].reason, "B_V_EXIT");
        assert!(sh_st.trades[0].net_pnl < 0.0, "evacuated underwater short must record negative net_pnl");

        // 5. Below threshold (BTC 3h = +2.0% < 2.5%): underwater B short must stay open
        let mut btc_calm_px = btc_px.clone();
        btc_calm_px[last] = 51_000.0; // +2.0% < +2.5%
        bars_by_sym.insert("BTCUSDT".into(), make_bars(&btc_calm_px, 0.002, 100_000_000.0, t0));
        let mut sh_calm = LimitOcoState::new_with_config(cfg.clone(), bar_ts - 5 * HOUR_MS);
        sh_calm.positions.insert("B_REDUSDT".into(), make_short("B", "B_REDUSDT", bar_ts - 4 * HOUR_MS, 10.0, 11.0, 9.6));
        let calm_exits = sh_calm.evaluate_live_closed_bar_exits(bar_ts, &bars_by_sym, true);
        assert!(calm_exits.is_empty(), "BTC 3h +2.0% below 2.5% threshold must not fire B_V_EXIT");
    }

    #[test]
    fn v36_sleeve_d_down05_sl08_scaling_filter_and_legacy_migration() {
        // 1. Default & sanitize behavior for V3.6 fields (`d_max_sl_pct = 0.08`, `d_btc_down_scale = 0.50`)
        let mut cfg: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live"}"#).unwrap();
        cfg.sanitize();
        assert!((cfg.d_max_sl_pct - 0.08).abs() < 1e-12);
        assert!((cfg.d_btc_down_scale - 0.50).abs() < 1e-12);
        assert!((cfg.d_regime_risk_scale(46_000.0, 48_000.0) - 0.50).abs() < 1e-12);
        assert!((cfg.d_regime_risk_scale(50_000.0, 48_000.0) - 1.00).abs() < 1e-12);
        assert!((cfg.d_regime_risk_scale(0.0, 48_000.0) - 1.00).abs() < 1e-12);

        let mut cfg_clamp = cfg.clone();
        cfg_clamp.d_btc_down_scale = -0.20;
        cfg_clamp.sanitize();
        assert!((cfg_clamp.d_btc_down_scale - 0.50).abs() < 1e-12);
        cfg_clamp.d_btc_down_scale = 1.80;
        cfg_clamp.sanitize();
        assert!((cfg_clamp.d_btc_down_scale - 1.00).abs() < 1e-12);
        cfg_clamp.d_btc_down_scale = 0.0;
        cfg_clamp.sanitize();
        assert_eq!(cfg_clamp.d_btc_down_scale, 0.0);

        // 2. Seamless live JSON state migration:
        //    - Legacy V3.5 state with untouched `d_max_sl_pct = 0.22` migrates to 0.08 & `d_btc_down_scale = 0.50`
        //    - Custom pre-V3.6 `d_max_sl_pct = 0.15` is preserved
        //    - Post-V3.6 user-chosen `d_max_sl_pct = 0.22` is NOT overwritten on reload
        let tmp_dir = std::env::temp_dir().join(format!("stars_v36_mig_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let p_v35 = tmp_dir.join("v35_default.json");
        let p_custom = tmp_dir.join("v35_custom.json");
        let p_v36 = tmp_dir.join("v36_override.json");

        let mut st_v35 = LimitOcoState::default();
        st_v35.version = "v3.5-rust-abcd-al25-cbmutex-bevac".into();
        st_v35.config.d_max_sl_pct = 0.22;
        let mut raw_v35 = serde_json::to_value(&st_v35).unwrap();
        raw_v35["config"].as_object_mut().unwrap().remove("d_btc_down_scale");
        std::fs::write(&p_v35, serde_json::to_vec(&raw_v35).unwrap()).unwrap();
        let loaded_v35 = LimitOcoState::load(&p_v35);
        assert_eq!(loaded_v35.version, crate::limitoco::ENGINE_VERSION);
        assert!((loaded_v35.config.d_max_sl_pct - 0.08).abs() < 1e-12);
        assert!((loaded_v35.config.d_btc_down_scale - 0.50).abs() < 1e-12);

        let mut st_custom = st_v35.clone();
        st_custom.config.d_max_sl_pct = 0.15;
        st_custom.save(&p_custom).unwrap();
        let loaded_custom = LimitOcoState::load(&p_custom);
        assert!((loaded_custom.config.d_max_sl_pct - 0.15).abs() < 1e-12);

        let mut st_v36 = LimitOcoState::default();
        st_v36.version = "v3.6-rust-abcd-ddown05-sl08".into();
        st_v36.config.d_max_sl_pct = 0.22;
        st_v36.config.a_tp1_frac = 0.50;
        st_v36.save(&p_v36).unwrap();
        let loaded_v36 = LimitOcoState::load(&p_v36);
        assert!((loaded_v36.config.d_max_sl_pct - 0.22).abs() < 1e-12);
        assert!((loaded_v36.config.a_tp1_frac - 0.75).abs() < 1e-12);

        // Post-v3.6.1 custom a_tp1_frac = 0.50 must NOT be overwritten on reload
        let p_v361 = tmp_dir.join("v361_override.json");
        let mut st_v361 = LimitOcoState::default();
        st_v361.config.a_tp1_frac = 0.50;
        st_v361.save(&p_v361).unwrap();
        let loaded_v361 = LimitOcoState::load(&p_v361);
        assert!((loaded_v361.config.a_tp1_frac - 0.50).abs() < 1e-12);
        let _ = std::fs::remove_dir_all(&tmp_dir);

        // 3. `detect_sleeve_d` rejects high-volatility SL > 8% (e.g. ~12% like live WOOUSDT)
        //    and accepts normal volatility SL <= 8%
        let t0 = 1_760_000_000_000i64;
        let mut alt_px: Vec<f64> = (0..361).map(|i| 10.0 + (i as f64) * 0.005).collect();
        // Flat ceiling over prev 168 bars then fresh 7d breakout on bar 360
        for p in &mut alt_px[192..360] {
            *p = 11.0;
        }
        alt_px[360] = 11.4;
        let mut bars_hi_vol = make_bars(&alt_px, 0.020, 5_000_000.0, t0); // range=4% -> 3*ATR ~ 12% > 8%
        bars_hi_vol[360].quote_volume = 15_000_000.0; // 3x vol surge
        let mut bars_ok_vol = make_bars(&alt_px, 0.006, 5_000_000.0, t0); // range=1.2% -> 3*ATR ~ 3.6% <= 8%
        bars_ok_vol[360].quote_volume = 15_000_000.0;
        let break_close = bars_ok_vol[360].open_time_ms + HOUR_MS;
        let fev_8h = vec![
            (break_close - 16 * HOUR_MS, -0.0002),
            (break_close - 8 * HOUR_MS, -0.0002),
            (break_close, -0.0002),
        ];

        let d_cfg = LimitOcoConfig::default();
        let ind_hi = compute_indicators(&bars_hi_vol, &fev_8h, d_cfg.split_jump_pct, d_cfg.split_block_hours);
        let (sig_hi, tag_hi) = detect_sleeve_d("WOOUSDT", "crypto", &bars_hi_vol, &ind_hi, &fev_8h, 360, &d_cfg);
        assert!(sig_hi.is_none(), "high-vol >8% SL must be rejected by V3.6 d_max_sl_pct=0.08");
        assert_eq!(tag_hi, "d_sl_rejected");

        let ind_ok = compute_indicators(&bars_ok_vol, &fev_8h, d_cfg.split_jump_pct, d_cfg.split_block_hours);
        let (sig_ok, tag_ok) = detect_sleeve_d("CFXUSDT", "crypto", &bars_ok_vol, &ind_ok, &fev_8h, 360, &d_cfg);
        assert!(sig_ok.is_some(), "normal <=8% SL must pass: tag={tag_ok}");

        // 4. Shadow & Live signal collection scale Sleeve D risk by 0.5x in BTC bear trend (EMA168 < EMA336),
        //    keep 1.0x in BTC bull trend (EMA168 > EMA336), and skip completely when `d_btc_down_scale == 0.0`.
        let btc_bear_px: Vec<f64> = (0..361).map(|i| 60_000.0 - (i as f64) * 50.0).collect();
        let btc_bull_px: Vec<f64> = (0..361).map(|i| 40_000.0 + (i as f64) * 50.0).collect();
        let bar_ts = bars_ok_vol[360].open_time_ms;

        let mut base_cfg = LimitOcoConfig::default();
        base_cfg.mode = "shadow".into();
        base_cfg.enabled_a = false;
        base_cfg.enabled_b = false;
        base_cfg.enabled_c = false;
        base_cfg.enabled_d = true;
        base_cfg.d_min_oi_to_vol24 = 0.0; // isolate V3.6 regime scale check
        base_cfg.d_risk_per_trade = 0.008;

        let mut fund_map = HashMap::new();
        fund_map.insert("CFXUSDT".into(), fev_8h.clone());
        let mut cls_map = HashMap::new();
        cls_map.insert("BTCUSDT".into(), "crypto".into());
        cls_map.insert("CFXUSDT".into(), "crypto".into());

        // Bear regime -> 0.5x risk_usd in Shadow + 0.5x risk_mult in Live signal collector
        let mut bars_bear = HashMap::new();
        bars_bear.insert("BTCUSDT".into(), make_bars(&btc_bear_px, 0.002, 100_000_000.0, t0));
        bars_bear.insert("CFXUSDT".into(), bars_ok_vol.clone());

        let mut st_bear = LimitOcoState::new_with_config(base_cfg.clone(), bar_ts - HOUR_MS);
        st_bear.process_closed_bar_with_opts(bar_ts, &bars_bear, &fund_map, &cls_map, None, true);
        let pos_bear = st_bear.positions.get("CFXUSDT").expect("Sleeve D must enter at 0.5x in bear trend");
        let expected_bear_risk = base_cfg.capital * base_cfg.d_risk_per_trade * 0.50;
        assert!(
            (pos_bear.risk_usd - expected_bear_risk).abs() < 0.5,
            "expected bear scaled risk_usd≈{expected_bear_risk}, got {}",
            pos_bear.risk_usd
        );
        assert!(pos_bear.reason.contains("BTC空头0.50x"), "reason={}", pos_bear.reason);

        let mut st_bear_live = LimitOcoState::new_with_config(base_cfg.clone(), bar_ts - HOUR_MS);
        let live_sigs_bear = st_bear_live.scan_closed_bar_signals(bar_ts, &bars_bear, &fund_map, &cls_map, true);
        let d_sig_bear = live_sigs_bear.iter().find(|s| s.sleeve == "D").expect("live D signal in bear");
        assert!((d_sig_bear.risk_mult - 0.50).abs() < 1e-12);

        // Bear regime with `d_btc_down_scale = 0.0` -> D entry skipped in both Shadow & Live
        let mut pause_cfg = base_cfg.clone();
        pause_cfg.d_btc_down_scale = 0.0;
        let mut st_pause = LimitOcoState::new_with_config(pause_cfg.clone(), bar_ts - HOUR_MS);
        st_pause.process_closed_bar_with_opts(bar_ts, &bars_bear, &fund_map, &cls_map, None, true);
        assert!(!st_pause.positions.contains_key("CFXUSDT"), "d_btc_down_scale=0 must pause D in bear");
        let mut st_pause_live = LimitOcoState::new_with_config(pause_cfg, bar_ts - HOUR_MS);
        assert!(st_pause_live.scan_closed_bar_signals(bar_ts, &bars_bear, &fund_map, &cls_map, true).is_empty());

        // Bull regime -> full 1.0x risk_usd in Shadow + 1.0x risk_mult in Live
        let mut bars_bull = HashMap::new();
        bars_bull.insert("BTCUSDT".into(), make_bars(&btc_bull_px, 0.002, 100_000_000.0, t0));
        bars_bull.insert("CFXUSDT".into(), bars_ok_vol);

        let mut st_bull = LimitOcoState::new_with_config(base_cfg.clone(), bar_ts - HOUR_MS);
        st_bull.process_closed_bar_with_opts(bar_ts, &bars_bull, &fund_map, &cls_map, None, true);
        let pos_bull = st_bull.positions.get("CFXUSDT").expect("Sleeve D must enter at 1.0x in bull trend");
        let expected_bull_risk = base_cfg.capital * base_cfg.d_risk_per_trade;
        assert!(
            (pos_bull.risk_usd - expected_bull_risk).abs() < 0.5,
            "expected bull full risk_usd≈{expected_bull_risk}, got {}",
            pos_bull.risk_usd
        );
        assert!(!pos_bull.reason.contains("BTC空头"));

        let mut st_bull_live = LimitOcoState::new_with_config(base_cfg, bar_ts - HOUR_MS);
        let live_sigs_bull = st_bull_live.scan_closed_bar_signals(bar_ts, &bars_bull, &fund_map, &cls_map, true);
        let d_sig_bull = live_sigs_bull.iter().find(|s| s.sleeve == "D").expect("live D signal in bull");
        assert!((d_sig_bull.risk_mult - 1.00).abs() < 1e-12);
    }

    #[test]
    fn v362_sleeve_d_ema_min3h_and_partial_tp2_full_lifecycle() {
        use super::live_exec::{classify_d_live_exit_reason, mark_live_d_tp2_filled, mark_live_tp1_filled};

        // 1. Default & sanitize checks (`d_ema_min_hold=3`, `d_tp2_rr=3.0`, `d_tp2_frac=0.30`, cap sum<=0.85)
        let mut cfg: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live"}"#).unwrap();
        cfg.sanitize();
        assert_eq!(cfg.d_ema_min_hold, 3);
        assert!((cfg.d_tp2_rr - 3.00).abs() < 1e-12);
        assert!((cfg.d_tp2_frac - 0.30).abs() < 1e-12);
        assert!(cfg.d_has_partial_tp());
        assert!(cfg.d_has_partial_tp2());

        let mut cfg_cap = cfg.clone();
        cfg_cap.d_tp1_frac = 0.60;
        cfg_cap.d_tp2_frac = 0.50;
        cfg_cap.sanitize();
        assert!(cfg_cap.d_tp1_frac + cfg_cap.d_tp2_frac <= 0.85 + 1e-12);
        assert!((cfg_cap.d_tp2_frac - 0.25).abs() < 1e-12);

        let mut cfg_off = cfg.clone();
        cfg_off.d_tp2_rr = 0.0;
        cfg_off.sanitize();
        assert!(!cfg_off.d_has_partial_tp2());

        // 2. One-time migration from V3.6.1 -> V3.6.2:
        //    - Legacy `d_ema_min_hold == 6` migrates to 3; missing `d_tp2_rr`/`d_tp2_frac` default to 3.0/0.30
        //    - Custom pre-V3.6.2 `d_ema_min_hold == 8` is preserved
        //    - Post-V3.6.2 user-chosen `d_ema_min_hold == 6` is NOT overwritten
        let tmp_dir = std::env::temp_dir().join(format!("stars_v362_mig_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let p_v361 = tmp_dir.join("v361_default.json");
        let p_custom = tmp_dir.join("v361_custom.json");
        let p_v362 = tmp_dir.join("v362_override.json");

        let mut st_v361 = LimitOcoState::default();
        st_v361.version = "v3.6.1-rust-abcd-ddown05-sl08-atp75".into();
        st_v361.config.d_ema_min_hold = 6;
        let mut raw_v361 = serde_json::to_value(&st_v361).unwrap();
        raw_v361["config"].as_object_mut().unwrap().remove("d_tp2_rr");
        raw_v361["config"].as_object_mut().unwrap().remove("d_tp2_frac");
        std::fs::write(&p_v361, serde_json::to_vec(&raw_v361).unwrap()).unwrap();
        let loaded_v361 = LimitOcoState::load(&p_v361);
        assert_eq!(loaded_v361.version, crate::limitoco::ENGINE_VERSION);
        assert_eq!(loaded_v361.config.d_ema_min_hold, 3);
        assert!((loaded_v361.config.d_tp2_rr - 3.00).abs() < 1e-12);
        assert!((loaded_v361.config.d_tp2_frac - 0.30).abs() < 1e-12);

        let mut st_custom = st_v361.clone();
        st_custom.config.d_ema_min_hold = 8;
        st_custom.save(&p_custom).unwrap();
        assert_eq!(LimitOcoState::load(&p_custom).config.d_ema_min_hold, 8);

        let mut st_v362 = LimitOcoState::default();
        st_v362.config.d_ema_min_hold = 6;
        st_v362.save(&p_v362).unwrap();
        assert_eq!(LimitOcoState::load(&p_v362).config.d_ema_min_hold, 6);
        let _ = std::fs::remove_dir_all(&tmp_dir);

        // 3. Shadow Sleeve D full lifecycle: TP1 (30%@1.4R) -> TP2 (30%@3.0R) -> remaining 40% EMA18 exit
        let mut sh = LimitOcoState::new_with_config(cfg.clone(), 1_760_000_000_000);
        let start_cash = sh.cash;
        // entry=100, sl=90 (1R=10), tp1=114 (+1.4R), tp2=130 (+3.0R), orig_qty=10 (risk=$100, tp1=3, tp2=3, tail=4)
        let mut d_pos = OpenPosition {
            sleeve: "D".into(),
            symbol: "WLDUSDT".into(),
            asset_class: "crypto".into(),
            side: 1,
            entry_ts: 1_760_000_000_000,
            last_fund_ts: 1_760_000_000_000,
            entry_px: 100.0,
            mark_px: 100.0,
            qty: 10.0,
            orig_qty: 10.0,
            notional: 1000.0,
            risk_usd: 100.0,
            sl_px: 90.0,
            tp_px: 114.0,
            tp2_px: 130.0,
            tp1_frac: 0.30,
            tp1_qty: 3.0,
            tp2_qty: 3.0,
            sl_pct: 10.0,
            tp_pct: 14.0,
            max_hold_bars: 168,
            max_hold_hours: 168,
            hold_bars: 3,
            hold_hours: 3,
            fee_usd: 0.8,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: "test_v362".into(),
            sl_order_id: Some(7001),
            tp_order_id: Some(7002),
            tp2_order_id: Some(7003),
            tp1_filled: false,
            tp2_filled: false,
            tp1_fill_px: 0.0,
            tp1_filled_qty: 0.0,
            partial_realized_pnl: 0.0,
            partial_exit_fee: 0.0,
            ema_exit_px: 115.0,
            ema_exit_period: 18,
            ema_min_hold: 3,
            is_live: false,
        };
        assert!(d_pos.is_ema_trailing());
        assert!(d_pos.has_d_partial_tp());
        assert!(d_pos.has_d_partial_tp2());
        assert!(!d_pos.has_ladder(), "Sleeve D TP2 must NEVER be classified as Sleeve A full-exit ladder");

        // TP1 fills: 3 @ 114 -> +$42 gross, rem qty = 7
        sh.apply_shadow_tp1_fill(1_760_003_600_000, &mut d_pos);
        assert!(d_pos.tp1_filled && !d_pos.tp2_filled);
        assert!((d_pos.qty - 7.0).abs() < 1e-12);
        assert!((d_pos.tp1_filled_qty - 3.0).abs() < 1e-12);
        assert!((d_pos.partial_realized_pnl - 42.0).abs() < 1e-9);

        // TP2 fills: 3 @ 130 -> +$90 gross, cumulative partial = +$132 gross, VWAP = (3*114+3*130)/6 = 122, rem qty = 4
        sh.apply_shadow_d_tp2_fill(1_760_007_200_000, &mut d_pos);
        assert!(d_pos.tp1_filled && d_pos.tp2_filled);
        assert!((d_pos.sl_px - 90.0).abs() < 1e-12);
        assert!((d_pos.qty - 4.0).abs() < 1e-12);
        assert!((d_pos.tp1_filled_qty - 6.0).abs() < 1e-12);
        assert!((d_pos.tp1_fill_px - 122.0).abs() < 1e-9);
        assert!((d_pos.partial_realized_pnl - 132.0).abs() < 1e-9);

        // Remaining 40% exits at 112 via EMA18 -> rem gross = 4*12 = +$48, total gross = +$180, VWAP = (6*122 + 4*112)/10 = 118.0
        let rem_pnl = d_pos.qty * (112.0 - d_pos.entry_px);
        let rem_fee = d_pos.qty * 112.0 * sh.config.time_exit_cost;
        let (c_px, c_fee, c_pnl) = LimitOcoState::combine_exit_with_partial(&d_pos, 112.0, rem_fee, rem_pnl);
        assert!((c_pnl - 180.0).abs() < 1e-9);
        assert!((c_px - 118.0).abs() < 1e-9);
        let reason = d_pos.format_partial_exit_reason("EMA18");
        assert_eq!(reason, "TP1+TP2+EMA18");
        sh.record_closed_trade(1_760_010_800_000, &d_pos, c_px, c_fee, c_pnl, &reason);
        assert_eq!(sh.trades.len(), 1);
        assert_eq!(sh.trades[0].reason, "TP1+TP2+EMA18");
        // Verify cash never double-counted partial fills: cash delta == total gross - total exit fee
        assert!(((sh.cash - start_cash) - (c_pnl - c_fee)).abs() < 1e-9);
        // Expected exit px for TP1+TP2+SL: (3*114 + 3*130 + 4*90)/10 = 109.2
        assert!((d_pos.expected_exit_px_for("TP1+TP2+SL", 109.0) - 109.2).abs() < 1e-9);

        // 4. Live exit classification & idempotency of mark_live_tp1_filled + mark_live_d_tp2_filled
        assert_eq!(classify_d_live_exit_reason(true, false, true, false, true), "TP1+TP2+SL");
        assert_eq!(classify_d_live_exit_reason(true, false, false, true, true), "TP1+TP2+SL");
        assert_eq!(classify_d_live_exit_reason(true, false, true, false, false), "TP1+TP2+MANUAL");
        assert_eq!(classify_d_live_exit_reason(false, false, false, true, true), "TP2+SL");
        assert_eq!(classify_d_live_exit_reason(false, true, false, false, true), "TP1+SL");
        assert_eq!(classify_d_live_exit_reason(false, false, false, false, true), "SL");

        let mut live_st = LimitOcoState::new_with_config(cfg, 1_760_000_000_000);
        let mut lpos = d_pos;
        lpos.is_live = true;
        lpos.qty = 10.0;
        lpos.tp1_filled = false;
        lpos.tp2_filled = false;
        lpos.tp1_filled_qty = 0.0;
        lpos.tp1_fill_px = 0.0;
        lpos.partial_realized_pnl = 0.0;
        lpos.partial_exit_fee = 0.0;
        mark_live_tp1_filled(&mut live_st, &mut lpos, 114.0, 3.0, 1_760_003_600_000);
        mark_live_d_tp2_filled(&mut live_st, &mut lpos, 130.0, 3.0, 1_760_007_200_000);
        let snap_pnl = lpos.partial_realized_pnl;
        let snap_fee = live_st.total_fees;
        // Calling again must be a strict no-op
        mark_live_d_tp2_filled(&mut live_st, &mut lpos, 130.0, 3.0, 1_760_007_300_000);
        assert!((lpos.partial_realized_pnl - snap_pnl).abs() < 1e-12);
        assert!((live_st.total_fees - snap_fee).abs() < 1e-12);
        assert!((lpos.tp1_filled_qty - 6.0).abs() < 1e-12);
        assert!((lpos.tp1_fill_px - 122.0).abs() < 1e-9);
    }

    #[test]
    fn v363_b_evac_unifies_surge_guard_and_cancels_resting_b_pending() {
        use crate::limitoco::signals::{build_btc_regime, build_candidate_radar};
        use std::collections::BTreeMap;

        // Reproduces the 2026-12-19 01:00 live incident:
        // BTC dipped over [t-6..t-3] then V-rebounded +3.06% over [t-3..t] while net 6h return stayed +1.00% (< +2.0%).
        let t0 = 1_760_000_000_000i64;
        let n = 420usize;
        let last = n - 1;
        let mut cfg = LimitOcoConfig::default();
        cfg.sanitize();
        assert!((cfg.b_btc_surge_guard_pct - 0.02).abs() < 1e-12);
        assert!((cfg.b_btc_3h_evac_pct - 0.025).abs() < 1e-12);

        let mut btc_px = vec![50_000.0; n];
        btc_px[last - 6] = 50_000.0;
        btc_px[last - 5] = 49_500.0;
        btc_px[last - 4] = 49_200.0;
        btc_px[last - 3] = 49_000.0;
        btc_px[last - 2] = 49_500.0;
        btc_px[last - 1] = 50_000.0;
        btc_px[last] = 50_500.0; // ret6h = +1.00% (< 2.0%), ret3h = +3.061% (>= 2.5%)
        let btc_bars = make_bars(&btc_px, 0.002, 100_000_000.0, t0);
        let btc_ind = compute_indicators(&btc_bars, &[], 0.35, 72);
        let bar_ts = btc_bars[last].open_time_ms;
        let bar_close_ms = bar_ts + HOUR_MS;

        let reg = build_btc_regime(&btc_bars, &btc_ind, last, bar_ts, &cfg);
        assert!((reg.ret6h - 0.01).abs() < 1e-9);
        assert!(reg.ret3h > 0.03);
        assert!(reg.b_surge_guard_active, "BTC 3h >= 2.5% must activate b_surge_guard_active even when 6h < 2.0%");
        assert!(reg.label.contains("B避险 3h+3.1%"), "label should surface 3h trigger: {}", reg.label);

        // Exact +2.50% boundary vs +2.49% below boundary vs 0.0 disabled
        assert!(cfg.b_surge_guard_triggered(0.025, 0.0045));
        assert!(!cfg.b_surge_guard_triggered(0.0249, 0.0044));
        let mut cfg_no_evac = cfg.clone();
        cfg_no_evac.b_btc_3h_evac_pct = 0.0;
        assert!(!cfg_no_evac.b_surge_guard_triggered(0.031, 0.01));

        // Build a qualifying Sleeve B rip-short candidate (`XPLUSDT`: below EMA336, 72h >= +6%, daily RSI2 >= 90, funding >= 0)
        let mut xpl_closes = Vec::with_capacity(n);
        for i in 0..n {
            let c = if i < 348 {
                200.0 - (i as f64) * (100.0 / 348.0)
            } else {
                100.0 + ((i - 347) as f64) * (10.0 / 72.0)
            };
            xpl_closes.push(c);
        }
        let xpl_bars = make_bars(&xpl_closes, 0.015, 5_000_000.0, t0);
        let xpl_fund = vec![(xpl_bars[last].open_time_ms, 0.0001)];
        let xpl_ind = compute_indicators(&xpl_bars, &xpl_fund, 0.35, 72);

        // Sanity: without 3h evac guard, XPLUSDT WOULD qualify as a ready Sleeve B signal
        let reg_no_evac = build_btc_regime(&btc_bars, &btc_ind, last, bar_ts, &cfg_no_evac);
        assert!(!reg_no_evac.b_surge_guard_active);
        let (sig_unblocked, tag_unblocked) = detect_sleeve_b("XPLUSDT", &xpl_bars, &xpl_ind, last, &reg_no_evac, &cfg_no_evac);
        assert_eq!(tag_unblocked, "ok");
        assert!(sig_unblocked.is_some());

        // With unified V3.6.3 guard, XPLUSDT is blocked in both detector and radar
        let (sig_blocked, tag_blocked) = detect_sleeve_b("XPLUSDT", &xpl_bars, &xpl_ind, last, &reg, &cfg);
        assert!(sig_blocked.is_none());
        assert_eq!(tag_blocked, "b_surge_blocked");

        let top = vec!["XPLUSDT".to_string()];
        let mut sliced = HashMap::new();
        sliced.insert("XPLUSDT".to_string(), (xpl_bars.as_slice(), xpl_ind, last));
        let (radar, ready_n, _) = build_candidate_radar(
            &top,
            &Vec::new(),
            &sliced,
            &HashMap::new(),
            &reg,
            &cfg,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            bar_close_ms,
        );
        assert_eq!(ready_n, 0);
        assert!(radar.iter().any(|r| r.symbol == "XPLUSDT" && r.status == "blocked" && r.blocker == "BTC急拉避险"));

        // Full same-bar integration check (Shadow + Live):
        // 1) Underwater open B short (`FETUSDT`) evacuates via `B_V_EXIT`;
        // 2) Pre-existing unfilled resting B pending (`OLD_BPENDUSDT`) is cancelled, while A pending (`A_PENDUSDT`) stays;
        // 3) New B candidate (`XPLUSDT`) is NOT placed in the same bar (`allow_new_signals = true`).
        let mut fet_px = vec![10.0; n];
        fet_px[last] = 10.35; // underwater short
        let other_px = vec![20.0; n];

        let mut bars_by_sym: HashMap<String, Vec<Bar1h>> = HashMap::new();
        bars_by_sym.insert("BTCUSDT".into(), btc_bars);
        bars_by_sym.insert("XPLUSDT".into(), xpl_bars);
        bars_by_sym.insert("FETUSDT".into(), make_bars(&fet_px, 0.005, 25_000_000.0, t0));
        bars_by_sym.insert("OLD_BPENDUSDT".into(), make_bars(&other_px, 0.005, 25_000_000.0, t0));
        bars_by_sym.insert("A_PENDUSDT".into(), make_bars(&other_px, 0.005, 25_000_000.0, t0));

        let mut funding_by_sym: HashMap<String, Vec<(i64, f64)>> = HashMap::new();
        funding_by_sym.insert("XPLUSDT".into(), xpl_fund);
        let asset_cls: HashMap<String, String> = bars_by_sym.keys().map(|k| (k.clone(), "crypto".into())).collect();

        let fet_pos = OpenPosition {
            sleeve: "B".into(),
            symbol: "FETUSDT".into(),
            asset_class: "crypto".into(),
            side: -1,
            entry_ts: bar_ts - 4 * HOUR_MS,
            last_fund_ts: bar_ts - 4 * HOUR_MS,
            entry_px: 10.0,
            mark_px: 10.0,
            qty: 100.0,
            orig_qty: 100.0,
            notional: 1_000.0,
            risk_usd: 100.0,
            sl_px: 11.0,
            tp_px: 9.6,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            tp1_qty: 0.0,
            tp2_qty: 0.0,
            sl_pct: 0.10,
            tp_pct: 0.04,
            max_hold_bars: 96,
            max_hold_hours: 96,
            hold_bars: 4,
            hold_hours: 4,
            fee_usd: 0.2,
            funding_usd: 0.0,
            unreal_pnl: 0.0,
            unreal_r: 0.0,
            progress_pct: 0.0,
            reason: "test".into(),
            sl_order_id: Some(11),
            tp_order_id: Some(12),
            tp2_order_id: None,
            tp1_filled: false,
            tp2_filled: false,
            tp1_fill_px: 0.0,
            tp1_filled_qty: 0.0,
            partial_realized_pnl: 0.0,
            partial_exit_fee: 0.0,
            is_live: false,
            ema_exit_px: 0.0,
            ema_exit_period: 0,
            ema_min_hold: 0,
        };

        let make_pend = |sleeve: &str, sym: &str, side: i8, lim: f64, sl: f64, tp: f64| PendingOrder {
            sleeve: sleeve.into(),
            symbol: sym.into(),
            side,
            limit_px: lim,
            mark_px: 20.0,
            dist_to_fill_pct: 10.0,
            sl_px: sl,
            tp_px: tp,
            tp2_px: 0.0,
            tp1_frac: 1.0,
            sl_pct: 8.0,
            tp_pct: 4.0,
            expire_hours: 12,
            max_hold_bars: 96,
            age_hours: 2,
            score: 0.10,
            funding_bp: 1.0,
            created_ts: bar_ts - 2 * HOUR_MS,
            reason: "resting".into(),
            exchange_order_id: None,
            client_order_id: None,
            order_qty: 0.0,
            signal_close: 20.0,
            risk_mult: 1.0,
        };

        // Shadow path
        let mut sh_cfg = cfg.clone();
        sh_cfg.mode = "shadow".into();
        let mut sh_st = LimitOcoState::new_with_config(sh_cfg, bar_ts - 5 * HOUR_MS);
        sh_st.positions.insert("FETUSDT".into(), fet_pos.clone());
        sh_st.pending.insert("OLD_BPENDUSDT".into(), make_pend("B", "OLD_BPENDUSDT", -1, 23.0, 25.0, 22.0));
        sh_st.pending.insert("A_PENDUSDT".into(), make_pend("A", "A_PENDUSDT", 1, 17.5, 16.0, 20.5));
        sh_st.process_closed_bar_with_opts(bar_ts, &bars_by_sym, &funding_by_sym, &asset_cls, None, true);

        assert!(!sh_st.positions.contains_key("FETUSDT"), "FETUSDT must evacuate on B_V_EXIT");
        assert_eq!(sh_st.trades.len(), 1);
        assert_eq!(sh_st.trades[0].reason, "B_V_EXIT");
        assert!(!sh_st.pending.contains_key("OLD_BPENDUSDT"), "resting B pending order must cancel on B_V_EXIT");
        assert!(sh_st.pending.contains_key("A_PENDUSDT"), "non-B pending order must remain untouched");
        assert!(!sh_st.pending.contains_key("XPLUSDT"), "new B entry must be blocked on same bar as B_V_EXIT");
        assert!(sh_st.funnel.b_surge_blocked >= 1);

        // Live path (`evaluate_live_closed_bar_exits` + `scan_closed_bar_signals` on the same bar)
        let mut live_cfg = cfg.clone();
        live_cfg.mode = "live".into();
        let mut live_st = LimitOcoState::new_with_config(live_cfg, bar_ts - 5 * HOUR_MS);
        let mut live_fet = fet_pos;
        live_fet.is_live = true;
        live_st.positions.insert("FETUSDT".into(), live_fet);
        let exits = live_st.evaluate_live_closed_bar_exits(bar_ts, &bars_by_sym, true);
        assert_eq!(exits, vec![("FETUSDT".to_string(), "B_V_EXIT".to_string())]);
        live_st.positions.remove("FETUSDT"); // simulate executed evacuation freeing B slot before scan
        let live_sigs = live_st.scan_closed_bar_signals(bar_ts, &bars_by_sym, &funding_by_sym, &asset_cls, true);
        assert!(
            live_sigs.iter().all(|s| s.sleeve != "B"),
            "live signal scan must emit zero Sleeve B orders in the same hour B_V_EXIT fired"
        );
    }

    #[test]
    fn v37_sleeve_e_new_listing_fc1_fc2_causal_and_independent_slots() {
        let t0 = 1_780_000_000_000_i64; // exact hour boundary
        let t0_snapped = (t0 / HOUR_MS) * HOUR_MS;

        // Build 25 hours of BTC + two new-listing altcoins (age = 25h at idx = 24):
        // - VCUNLOCKUSDT: has Binance Spot, settled funding +1.0bp (< bar_close), breaks below 18h low -> FC1 Short (-1)
        // - SQUEEZEUSDT: Perp-Only (no Spot), settled funding -15.0bp (< bar_close), breaks above 12h high -> FC2 Long (+1)
        let mut btc_bars = Vec::new();
        let mut vc_bars = Vec::new();
        let mut sq_bars = Vec::new();
        for k in 0..25 {
            let ts = t0_snapped + (k as i64) * HOUR_MS;
            btc_bars.push(Bar1h {
                open_time_ms: ts,
                open: 80_000.0,
                high: 80_400.0,
                low: 79_600.0,
                close: 80_000.0,
                volume: 1_000.0,
                quote_volume: 80_000_000.0,
            });
            let vc_cl = if k == 24 { 9.50 } else { 10.00 };
            let vc_lo = if k == 24 { 9.45 } else { 9.80 };
            vc_bars.push(Bar1h {
                open_time_ms: ts,
                open: 10.00,
                high: 10.20,
                low: vc_lo,
                close: vc_cl,
                volume: 80_000.0,
                quote_volume: 800_000.0, // 12h sum = $9.6M >= $5M
            });
            let sq_cl = if k == 24 { 2.15 } else { 2.00 };
            let sq_hi = if k == 24 { 2.18 } else { 2.05 };
            sq_bars.push(Bar1h {
                open_time_ms: ts,
                open: 2.00,
                high: sq_hi,
                low: 1.95,
                close: sq_cl,
                volume: 350_000.0,
                quote_volume: 700_000.0, // 12h sum = $8.4M >= $5M
            });
        }

        let cfg = LimitOcoConfig::default();
        assert!(cfg.enabled_e && cfg.e_fc1_enabled && cfg.e_fc2_enabled && !cfg.e_shadow_only);
        assert_eq!(cfg.sleeve_e_max_pos, 3);
        assert!((cfg.e_risk_per_trade - 0.005).abs() < 1e-12);

        let bar24_open = t0_snapped + 24 * HOUR_MS;
        let bar24_close = bar24_open + HOUR_MS;

        // Strict `< bar_close` causality check: funding stamped AT `bar24_close` must NOT be visible at idx=24!
        let future_only_fund = vec![(bar24_close, 0.0005)];
        let vc_ind_f = compute_indicators(&vc_bars, &future_only_fund, cfg.split_jump_pct, cfg.split_block_hours);
        let (sig_future, tag_future) = detect_sleeve_e(
            "VCUNLOCKUSDT",
            "crypto",
            t0_snapped,
            true,
            &vc_bars,
            &vc_ind_f,
            &future_only_fund,
            24,
            &cfg,
        );
        assert!(sig_future.is_none(), "settlement at bar_close must be excluded by strict < bar_close rule");
        assert_eq!(tag_future, "e_fund_blocked");

        // Causal funding settled at `bar24_open` (< bar24_close):
        let vc_fund = vec![(bar24_open, 0.0001)]; // +1.0 bp >= 0
        let vc_ind = compute_indicators(&vc_bars, &vc_fund, cfg.split_jump_pct, cfg.split_block_hours);

        // Perp-Only (has_bn_spot = false) must block FC1 short
        let (sig_nospot, tag_nospot) = detect_sleeve_e(
            "VCUNLOCKUSDT",
            "crypto",
            t0_snapped,
            false,
            &vc_bars,
            &vc_ind,
            &vc_fund,
            24,
            &cfg,
        );
        assert!(sig_nospot.is_none());
        assert_eq!(tag_nospot, "e_spot_blocked");

        // With Spot present -> FC1 Short fires cleanly
        let (sig_fc1, tag_fc1) = detect_sleeve_e(
            "VCUNLOCKUSDT",
            "crypto",
            t0_snapped,
            true,
            &vc_bars,
            &vc_ind,
            &vc_fund,
            24,
            &cfg,
        );
        assert_eq!(tag_fc1, "ok");
        let s1 = sig_fc1.expect("FC1 short signal");
        assert_eq!(s1.sleeve, "E");
        assert_eq!(s1.side, -1);
        assert!(s1.is_market_entry);
        assert_eq!(s1.max_hold_bars, 24);
        assert!(s1.sl_px > s1.limit_px && s1.tp_px < s1.limit_px);

        // FC2 Long: mild negative funding (-5bp > -10bp) blocked, deep negative (-15bp <= -10bp) fires
        let sq_mild = vec![(bar24_open, -0.0005)];
        let sq_ind_m = compute_indicators(&sq_bars, &sq_mild, cfg.split_jump_pct, cfg.split_block_hours);
        assert_eq!(
            detect_sleeve_e("SQUEEZEUSDT", "crypto", t0_snapped, false, &sq_bars, &sq_ind_m, &sq_mild, 24, &cfg).1,
            "e_fund_blocked"
        );
        let sq_deep = vec![(bar24_open, -0.0015)];
        let sq_ind = compute_indicators(&sq_bars, &sq_deep, cfg.split_jump_pct, cfg.split_block_hours);
        let (sig_fc2, tag_fc2) = detect_sleeve_e(
            "SQUEEZEUSDT",
            "crypto",
            t0_snapped,
            false,
            &sq_bars,
            &sq_ind,
            &sq_deep,
            24,
            &cfg,
        );
        assert_eq!(tag_fc2, "ok");
        let s2 = sig_fc2.expect("FC2 long signal");
        assert_eq!(s2.sleeve, "E");
        assert_eq!(s2.side, 1);
        assert!(s2.sl_px < s2.limit_px && s2.tp_px > s2.limit_px);

        // Full shadow ledger test: verify independent slots (even when 5 A/B/C positions are already open!) + TP exit
        let mut st = LimitOcoState::new_with_config(cfg.clone(), t0_snapped);
        st.onboard_by_sym.insert("VCUNLOCKUSDT".into(), t0_snapped);
        st.onboard_by_sym.insert("SQUEEZEUSDT".into(), t0_snapped);
        st.spot_syms.insert("VCUNLOCKUSDT".into());
        for i in 0..5 {
            let sym = format!("OLDABC{i}USDT");
            st.positions.insert(
                sym.clone(),
                OpenPosition {
                    sleeve: "A".into(),
                    symbol: sym,
                    asset_class: "crypto".into(),
                    side: 1,
                    entry_ts: t0_snapped,
                    last_fund_ts: t0_snapped,
                    entry_px: 100.0,
                    mark_px: 100.0,
                    qty: 5.0,
                    orig_qty: 5.0,
                    notional: 500.0,
                    risk_usd: 50.0,
                    sl_px: 90.0,
                    tp_px: 112.0,
                    tp2_px: 0.0,
                    tp1_frac: 1.0,
                    tp1_qty: 5.0,
                    tp2_qty: 0.0,
                    sl_pct: 10.0,
                    tp_pct: 12.0,
                    max_hold_bars: 168,
                    max_hold_hours: 168,
                    hold_bars: 1,
                    hold_hours: 1,
                    fee_usd: 0.1,
                    funding_usd: 0.0,
                    unreal_pnl: 0.0,
                    unreal_r: 0.0,
                    progress_pct: 0.0,
                    reason: "abc".into(),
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
                    is_live: false,
                },
            );
        }

        let mut bars_map = HashMap::new();
        bars_map.insert("BTCUSDT".into(), btc_bars);
        bars_map.insert("VCUNLOCKUSDT".into(), vc_bars);
        bars_map.insert("SQUEEZEUSDT".into(), sq_bars);
        let mut fund_map = HashMap::new();
        fund_map.insert("VCUNLOCKUSDT".into(), vc_fund);
        fund_map.insert("SQUEEZEUSDT".into(), sq_deep);
        let mut cls_map = HashMap::new();
        cls_map.insert("BTCUSDT".into(), "crypto".into());
        cls_map.insert("VCUNLOCKUSDT".into(), "crypto".into());
        cls_map.insert("SQUEEZEUSDT".into(), "crypto".into());

        st.process_closed_bar(bar24_open, &bars_map, &fund_map, &cls_map, None);
        assert!(st.positions.contains_key("VCUNLOCKUSDT"), "FC1 short must open despite 5 A/B/C slots full");
        assert!(st.positions.contains_key("SQUEEZEUSDT"), "FC2 long must open despite 5 A/B/C slots full");
        assert_eq!(st.positions["VCUNLOCKUSDT"].side, -1);
        assert_eq!(st.positions["SQUEEZEUSDT"].side, 1);
        assert_eq!(st.sleeve_stats["E"].open, 2);
        assert_eq!(st.sleeve_stats["E"].max, 3);

        // Legacy pre-V3.7 JSON config without any `e_*` keys must deserialize seamlessly via serde defaults
        let legacy_cfg: LimitOcoConfig = serde_json::from_str(r#"{"mode":"live","running":true,"capital":15000.0}"#).unwrap();
        assert!(legacy_cfg.enabled_e);
        assert_eq!(legacy_cfg.sleeve_e_max_pos, 3);
        assert!((legacy_cfg.e_risk_per_trade - 0.005).abs() < 1e-12);

        // Spot bookTicker resolver: handles direct match, 1000x scaled match, halted 0-bid rejection, and ticker-collision parity rejection
        let bt_json = serde_json::json!([
            {"symbol": "VCUNLOCKUSDT", "bidPrice": "9.49", "askPrice": "9.51"},
            {"symbol": "MEMEUSDT", "bidPrice": "0.00100", "askPrice": "0.00102"},
            {"symbol": "BOBUSDT", "bidPrice": "25.0", "askPrice": "25.1"},
            {"symbol": "HALTEDUSDT", "bidPrice": "0.00000000", "askPrice": "0.00000000"}
        ]);
        let mut elig = HashMap::new();
        for s in ["VCUNLOCKUSDT", "1000MEMEUSDT", "1000000BOBUSDT", "HALTEDUSDT"] {
            elig.insert(s.to_string(), "crypto".to_string());
        }
        let mut marks = HashMap::new();
        marks.insert("VCUNLOCKUSDT".into(), 9.50);
        marks.insert("1000MEMEUSDT".into(), 1.01); // 0.00101 * 1000 = 1.01 -> parity 1.00 OK!
        marks.insert("1000000BOBUSDT".into(), 0.05); // 25.05 * 1e6 != 0.05 -> collision REJECTED!
        marks.insert("HALTEDUSDT".into(), 1.20);
        let resolved = crate::limitoco::feed::resolve_active_spot_perp_symbols(&bt_json, &elig, &marks);
        assert!(resolved.contains("VCUNLOCKUSDT"));
        assert!(resolved.contains("1000MEMEUSDT"));
        assert!(!resolved.contains("1000000BOBUSDT"), "must reject ticker collision failing price parity");
        assert!(!resolved.contains("HALTEDUSDT"), "must reject halted/delisted 0-bid spot pair");
    }
}
