//! Zero-trading-impact 24/7 market microstructure collector for next-generation short-horizon strategies:
//!   1) Real-time Binance USD-M Futures forced liquidations (`wss://fstream.binance.com/market/stream?streams=!forceOrder@arr/!markPrice@arr@1s`),
//!      enriched at millisecond arrival with live Spot/Index dislocation, Perp BBO spread/depth, funding, PIT rank, and 60s/5m cascade totals.
//!   2) 15-second cross-market Spot-Perp basis & top-of-book depth snapshots (`/fapi/v1/ticker/bookTicker` + Spot `/api/v3/ticker/bookTicker`),
//!      including automatic `1000*` / `1M*` denomination scaling (`1000PEPEUSDT` <-> `PEPEUSDT`) with price-sanity guards.
//!   3) Append-only daily JSONL files with automatic background `.jsonl.gz` compression for completed UTC days and 90-day retention cap.

mod storage;
mod ws;

pub use storage::CollectorFileInfo;

use crate::limitoco::{now_ms, utc_day_str, DAY_MS, FAPI_BASE_DEFAULT, STABLE_OR_FX_EXCLUDED, US_STOCK_SYMBOLS};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use storage::{maintain_and_scan_storage, DailyJsonlAppender};
use tokio::sync::Mutex;
use tracing::{info, warn};
use ws::{WsEvent, WsStream};

const FSTREAM_DEFAULT_URL: &str =
    "wss://fstream.binance.com/market/stream?streams=!forceOrder@arr/!markPrice@arr@1s";
const SPOT_BASE_PRIMARY: &str = "https://api.binance.com";
const SPOT_BASE_FALLBACK: &str = "https://data-api.binance.vision";

const DEFAULT_POLL_SECS: u64 = 15;
const DEFAULT_TOP_N_BASIS: usize = 160;
const BASIS_DISLOCATION_SAVE_BPS: f64 = 25.0;
const RECENT_LIQ_ACTIVE_WINDOW_MS: i64 = 30 * 60_000;
const QV24_REFRESH_MS: i64 = 15 * 60_000;
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(25);
const RECENT_LIQ_BUFFER_CAP: usize = 40;

#[derive(Clone, Debug, Default)]
struct MarkSnap {
    mark_px: f64,
    index_px: f64,
    funding_bp: f64,
    next_funding_ms: i64,
}

#[derive(Clone, Debug, Default)]
struct BookSnap {
    bid: f64,
    bid_qty: f64,
    ask: f64,
    ask_qty: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiquidationRecord {
    pub ts: i64,
    pub event_ts: i64,
    pub trade_ts: i64,
    pub sym: String,
    /// Raw Binance liquidation order side (`"SELL"` = forced long liquidation, `"BUY"` = forced short liquidation).
    pub side: String,
    /// Human-unambiguous tag: `"LONG_LIQ"` or `"SHORT_LIQ"`.
    pub pos_side: String,
    pub status: String,
    pub qty: f64,
    pub px: f64,
    pub avg_px: f64,
    pub usd: f64,
    pub mark_px: f64,
    pub index_px: f64,
    pub spot_mid: f64,
    pub perp_bid: f64,
    pub perp_ask: f64,
    pub perp_spread_bps: f64,
    pub perp_top_usd: f64,
    pub liq_vs_spot_bps: Option<f64>,
    pub liq_vs_index_bps: Option<f64>,
    pub basis_spot_bps: Option<f64>,
    pub basis_index_bps: Option<f64>,
    pub funding_bp: f64,
    pub next_funding_ms: i64,
    pub qv24_usd: f64,
    pub pit_rank: usize,
    pub liq_long_60s_usd: f64,
    pub liq_short_60s_usd: f64,
    pub liq_long_5m_usd: f64,
    pub liq_short_5m_usd: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BasisTickRow {
    pub ts: i64,
    pub sym: String,
    pub rk: usize,
    pub qv24: f64,
    pub p_bid: f64,
    pub p_ask: f64,
    pub p_b_usd: f64,
    pub p_a_usd: f64,
    pub p_sp_bp: f64,
    pub mark: f64,
    pub idx: f64,
    pub s_bid: f64,
    pub s_ask: f64,
    pub s_sp_bp: Option<f64>,
    pub bs_spot_bp: Option<f64>,
    pub bs_idx_bp: Option<f64>,
    pub mk_idx_bp: Option<f64>,
    pub fr_bp: f64,
    pub nf_ms: i64,
    pub lq_l60: f64,
    pub lq_s60: f64,
    pub lq_l300: f64,
    pub lq_s300: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct BasisExtremeRow {
    pub sym: String,
    pub pit_rank: usize,
    pub qv24_m: f64,
    pub perp_mid: f64,
    pub spot_mid: f64,
    pub index_px: f64,
    pub basis_spot_bps: Option<f64>,
    pub basis_index_bps: Option<f64>,
    pub perp_spread_bps: f64,
    pub funding_bp: f64,
    pub liq_5m_usd: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct CollectorStatus {
    pub enabled: bool,
    pub data_dir: String,
    pub poll_interval_secs: u64,
    pub keep_days: u64,
    pub started_at_ms: i64,
    pub utc_day: String,
    pub ws_connected: bool,
    pub ws_reconnects: u64,
    pub last_ws_msg_ms: i64,
    pub last_ws_error: Option<String>,
    pub ws_tracked_marks: usize,
    pub last_basis_poll_ms: i64,
    pub last_basis_error: Option<String>,
    pub spot_source: String,
    pub perp_books_tracked: usize,
    pub spot_pairs_matched: usize,
    pub basis_snapshots_total: u64,
    pub basis_rows_today: u64,
    pub liq_events_total: u64,
    pub liq_events_today: u64,
    pub liq_usd_today: f64,
    pub liq_long_usd_today: f64,
    pub liq_short_usd_today: f64,
    pub total_disk_bytes: u64,
    pub total_disk_mb: f64,
    pub files: Vec<CollectorFileInfo>,
    pub top_basis_extremes: Vec<BasisExtremeRow>,
    pub recent_liquidations: Vec<LiquidationRecord>,
}

struct CollectorInner {
    enabled: bool,
    data_dir: PathBuf,
    poll_interval_secs: u64,
    keep_days: u64,
    started_at_ms: i64,
    utc_day: String,

    ws_connected: bool,
    ws_reconnects: u64,
    last_ws_msg_ms: i64,
    last_ws_error: Option<String>,

    last_basis_poll_ms: i64,
    last_basis_error: Option<String>,
    spot_source: String,
    spot_pairs_matched: usize,

    basis_snapshots_total: u64,
    basis_rows_today: u64,
    liq_events_total: u64,
    liq_events_today: u64,
    liq_usd_today: f64,
    liq_long_usd_today: f64,
    liq_short_usd_today: f64,

    last_qv24_refresh_ms: i64,
    marks: HashMap<String, MarkSnap>,
    perp_books: HashMap<String, BookSnap>,
    spot_books: HashMap<String, BookSnap>,
    qv24_usd: HashMap<String, f64>,
    pit_ranks: HashMap<String, usize>,
    liq_windows: HashMap<String, VecDeque<(i64, bool, f64)>>,
    last_liq_ts: HashMap<String, i64>,

    top_basis_extremes: Vec<BasisExtremeRow>,
    recent_liquidations: VecDeque<LiquidationRecord>,
    files: Vec<CollectorFileInfo>,
    total_disk_bytes: u64,

    liq_appender: DailyJsonlAppender,
    basis_appender: DailyJsonlAppender,
}

#[derive(Clone)]
pub struct CollectorHandle {
    inner: Arc<Mutex<CollectorInner>>,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn parse_f64_field(obj: &Value, key: &str) -> f64 {
    obj.get(key)
        .and_then(|v| v.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| v.as_f64()))
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

fn is_eligible_usdt_perp(sym: &str) -> bool {
    sym.ends_with("USDT")
        && !STABLE_OR_FX_EXCLUDED.contains(&sym)
        && !US_STOCK_SYMBOLS.contains(&sym)
}

/// Match a USD-M Futures symbol (including `1000PEPEUSDT` / `1MBABYDOGEUSDT`) to its Binance Spot BBO,
/// scaling Spot prices into the Futures contract's denomination with a 2x sanity band.
fn match_scaled_spot_book(
    perp_sym: &str,
    ref_perp_px: f64,
    spot_books: &HashMap<String, BookSnap>,
) -> Option<(f64, f64)> {
    let candidates: [(&str, Option<&str>, f64); 4] = [
        ("", Some(perp_sym), 1.0),
        ("1000", perp_sym.strip_prefix("1000"), 1_000.0),
        ("1M", perp_sym.strip_prefix("1M"), 1_000_000.0),
        ("1000000", perp_sym.strip_prefix("1000000"), 1_000_000.0),
    ];
    for (_, maybe_spot_sym, mult) in candidates {
        let Some(spot_sym) = maybe_spot_sym else {
            continue;
        };
        let Some(sb) = spot_books.get(spot_sym) else {
            continue;
        };
        if sb.bid <= 0.0 || sb.ask < sb.bid {
            continue;
        }
        let s_bid = sb.bid * mult;
        let s_ask = sb.ask * mult;
        let s_mid = 0.5 * (s_bid + s_ask);
        if ref_perp_px > 0.0 {
            let ratio = s_mid / ref_perp_px;
            if !(0.5..=2.0).contains(&ratio) {
                continue;
            }
        }
        return Some((s_bid, s_ask));
    }
    None
}

impl CollectorInner {
    fn new(data_dir: PathBuf, enabled: bool, poll_interval_secs: u64, keep_days: u64, now: i64) -> Self {
        if enabled {
            let _ = std::fs::create_dir_all(&data_dir);
        }
        let liq_appender = DailyJsonlAppender::new(&data_dir, "liquidations", "liq");
        let basis_appender = DailyJsonlAppender::new(&data_dir, "basis", "basis");
        Self {
            enabled,
            data_dir,
            poll_interval_secs,
            keep_days,
            started_at_ms: now,
            utc_day: utc_day_str(now),
            ws_connected: false,
            ws_reconnects: 0,
            last_ws_msg_ms: 0,
            last_ws_error: None,
            last_basis_poll_ms: 0,
            last_basis_error: None,
            spot_source: SPOT_BASE_PRIMARY.into(),
            spot_pairs_matched: 0,
            basis_snapshots_total: 0,
            basis_rows_today: 0,
            liq_events_total: 0,
            liq_events_today: 0,
            liq_usd_today: 0.0,
            liq_long_usd_today: 0.0,
            liq_short_usd_today: 0.0,
            last_qv24_refresh_ms: 0,
            marks: HashMap::new(),
            perp_books: HashMap::new(),
            spot_books: HashMap::new(),
            qv24_usd: HashMap::new(),
            pit_ranks: HashMap::new(),
            liq_windows: HashMap::new(),
            last_liq_ts: HashMap::new(),
            top_basis_extremes: Vec::new(),
            recent_liquidations: VecDeque::with_capacity(RECENT_LIQ_BUFFER_CAP),
            files: Vec::new(),
            total_disk_bytes: 0,
            liq_appender,
            basis_appender,
        }
    }

    fn roll_day_if_needed(&mut self, ts_ms: i64) -> bool {
        let day = utc_day_str(ts_ms);
        if day != self.utc_day {
            self.utc_day = day;
            self.basis_rows_today = 0;
            self.liq_events_today = 0;
            self.liq_usd_today = 0.0;
            self.liq_long_usd_today = 0.0;
            self.liq_short_usd_today = 0.0;
            return true;
        }
        false
    }

    fn rolling_liq_sums(&mut self, sym: &str, now_ts: i64) -> (f64, f64, f64, f64) {
        let Some(q) = self.liq_windows.get_mut(sym) else {
            return (0.0, 0.0, 0.0, 0.0);
        };
        let cutoff_5m = now_ts - 300_000;
        while let Some(&(t, _, _)) = q.front() {
            if t < cutoff_5m {
                q.pop_front();
            } else {
                break;
            }
        }
        let cutoff_60s = now_ts - 60_000;
        let (mut l60, mut s60, mut l300, mut s300) = (0.0, 0.0, 0.0, 0.0);
        for &(t, is_long_liq, usd) in q.iter() {
            if is_long_liq {
                l300 += usd;
                if t >= cutoff_60s {
                    l60 += usd;
                }
            } else {
                s300 += usd;
                if t >= cutoff_60s {
                    s60 += usd;
                }
            }
        }
        (round2(l60), round2(s60), round2(l300), round2(s300))
    }

    fn apply_mark_item(&mut self, item: &Value) {
        let sym = item.get("s").or_else(|| item.get("symbol")).and_then(|v| v.as_str()).unwrap_or("");
        if !sym.ends_with("USDT") {
            return;
        }
        let mark_px = parse_f64_field(item, "p").max(parse_f64_field(item, "markPrice"));
        if mark_px <= 0.0 {
            return;
        }
        let index_px = {
            let i1 = parse_f64_field(item, "i");
            if i1 > 0.0 { i1 } else { parse_f64_field(item, "indexPrice") }
        };
        let fr = if item.get("r").is_some() {
            parse_f64_field(item, "r")
        } else {
            parse_f64_field(item, "lastFundingRate")
        };
        let nf = item
            .get("T")
            .or_else(|| item.get("nextFundingTime"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        self.marks.insert(
            sym.to_string(),
            MarkSnap {
                mark_px,
                index_px,
                funding_bp: fr * 10_000.0,
                next_funding_ms: nf,
            },
        );
    }

    fn build_and_record_liquidation(&mut self, ev: &Value, recv_ts: i64) -> Option<(LiquidationRecord, bool)> {
        let o = ev.get("o")?;
        let sym = o.get("s").and_then(|v| v.as_str())?.to_uppercase();
        if !sym.ends_with("USDT") {
            return None;
        }
        let side = o.get("S").and_then(|v| v.as_str()).unwrap_or("").to_uppercase();
        let is_long_liq = side == "SELL";
        let pos_side = if is_long_liq { "LONG_LIQ" } else { "SHORT_LIQ" }.to_string();
        let status = o.get("X").and_then(|v| v.as_str()).unwrap_or("FILLED").to_string();
        let raw_qty = parse_f64_field(o, "q");
        let filled_qty = parse_f64_field(o, "z");
        let qty = if filled_qty > 0.0 { filled_qty } else { raw_qty };
        let px = parse_f64_field(o, "p");
        let avg_px = parse_f64_field(o, "ap");
        let eff_px = if avg_px > 0.0 { avg_px } else { px };
        if qty <= 0.0 || eff_px <= 0.0 {
            return None;
        }
        let usd = round2(qty * eff_px);
        let event_ts = ev.get("E").and_then(|v| v.as_i64()).unwrap_or(recv_ts);
        let trade_ts = o.get("T").and_then(|v| v.as_i64()).unwrap_or(event_ts);

        let rolled_day = self.roll_day_if_needed(recv_ts);

        self.liq_windows
            .entry(sym.clone())
            .or_default()
            .push_back((recv_ts, is_long_liq, usd));
        self.last_liq_ts.insert(sym.clone(), recv_ts);
        let (l60, s60, l300, s300) = self.rolling_liq_sums(&sym, recv_ts);

        let mk = self.marks.get(&sym).cloned().unwrap_or_default();
        let pb = self.perp_books.get(&sym).cloned().unwrap_or_default();
        let perp_mid = if pb.bid > 0.0 && pb.ask >= pb.bid {
            0.5 * (pb.bid + pb.ask)
        } else if mk.mark_px > 0.0 {
            mk.mark_px
        } else {
            eff_px
        };
        let perp_spread_bps = if pb.bid > 0.0 && pb.ask >= pb.bid && perp_mid > 0.0 {
            round2((pb.ask - pb.bid) / perp_mid * 10_000.0)
        } else {
            0.0
        };
        let perp_top_usd = if pb.bid > 0.0 && pb.ask > 0.0 {
            round2(pb.bid * pb.bid_qty + pb.ask * pb.ask_qty)
        } else {
            0.0
        };
        let spot_mid = match_scaled_spot_book(&sym, perp_mid, &self.spot_books)
            .map(|(sb, sa)| 0.5 * (sb + sa))
            .unwrap_or(0.0);

        let liq_vs_spot_bps = (spot_mid > 0.0).then(|| round2((eff_px / spot_mid - 1.0) * 10_000.0));
        let liq_vs_index_bps = (mk.index_px > 0.0).then(|| round2((eff_px / mk.index_px - 1.0) * 10_000.0));
        let basis_spot_bps = (spot_mid > 0.0 && perp_mid > 0.0).then(|| round2((perp_mid / spot_mid - 1.0) * 10_000.0));
        let basis_index_bps = (mk.index_px > 0.0 && perp_mid > 0.0).then(|| round2((perp_mid / mk.index_px - 1.0) * 10_000.0));

        let rec = LiquidationRecord {
            ts: recv_ts,
            event_ts,
            trade_ts,
            sym: sym.clone(),
            side,
            pos_side,
            status,
            qty,
            px,
            avg_px: eff_px,
            usd,
            mark_px: mk.mark_px,
            index_px: mk.index_px,
            spot_mid,
            perp_bid: pb.bid,
            perp_ask: pb.ask,
            perp_spread_bps,
            perp_top_usd,
            liq_vs_spot_bps,
            liq_vs_index_bps,
            basis_spot_bps,
            basis_index_bps,
            funding_bp: round2(mk.funding_bp),
            next_funding_ms: mk.next_funding_ms,
            qv24_usd: round2(self.qv24_usd.get(&sym).copied().unwrap_or(0.0)),
            pit_rank: self.pit_ranks.get(&sym).copied().unwrap_or(0),
            liq_long_60s_usd: l60,
            liq_short_60s_usd: s60,
            liq_long_5m_usd: l300,
            liq_short_5m_usd: s300,
        };

        let mut rotated = rolled_day;
        if self.enabled {
            match self.liq_appender.append_one(recv_ts, &rec) {
                Ok(r) => rotated |= r,
                Err(e) => self.last_ws_error = Some(format!("写入强平日志失败: {e}")),
            }
        }

        self.liq_events_total += 1;
        self.liq_events_today += 1;
        self.liq_usd_today += usd;
        if is_long_liq {
            self.liq_long_usd_today += usd;
        } else {
            self.liq_short_usd_today += usd;
        }
        if self.recent_liquidations.len() >= RECENT_LIQ_BUFFER_CAP {
            self.recent_liquidations.pop_back();
        }
        self.recent_liquidations.push_front(rec.clone());
        Some((rec, rotated))
    }

    /// Parse a raw or combined-stream JSON text frame from `fstream.binance.com/market/stream`.
    /// Returns `true` if a UTC day rollover occurred and background `.jsonl.gz` maintenance should run.
    fn ingest_ws_text(&mut self, text: &str, recv_ts: i64) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        self.last_ws_msg_ms = recv_ts;
        let payload = v.get("data").unwrap_or(&v);
        let mut need_maint = false;

        match payload {
            Value::Array(arr) => {
                for item in arr {
                    let ev_type = item.get("e").and_then(|x| x.as_str()).unwrap_or("");
                    if ev_type == "markPriceUpdate" {
                        self.apply_mark_item(item);
                    } else if ev_type == "forceOrder" {
                        if let Some((_, rot)) = self.build_and_record_liquidation(item, recv_ts) {
                            need_maint |= rot;
                        }
                    }
                }
            }
            Value::Object(_) => {
                let ev_type = payload.get("e").and_then(|x| x.as_str()).unwrap_or("");
                if ev_type == "markPriceUpdate" {
                    self.apply_mark_item(payload);
                } else if ev_type == "forceOrder" {
                    if let Some((_, rot)) = self.build_and_record_liquidation(payload, recv_ts) {
                        need_maint |= rot;
                    }
                }
            }
            _ => {}
        }
        need_maint
    }

    fn ingest_qv24_array(&mut self, arr: &[Value], ts_ms: i64) {
        let mut ranked: Vec<(f64, String)> = Vec::new();
        for item in arr {
            let sym = item.get("symbol").and_then(|v| v.as_str()).unwrap_or("");
            if !is_eligible_usdt_perp(sym) {
                continue;
            }
            let qv = parse_f64_field(item, "quoteVolume");
            if qv > 0.0 {
                ranked.push((qv, sym.to_string()));
            }
        }
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        self.qv24_usd.clear();
        self.pit_ranks.clear();
        for (idx, (qv, sym)) in ranked.into_iter().enumerate() {
            self.qv24_usd.insert(sym.clone(), qv);
            self.pit_ranks.insert(sym, idx + 1);
        }
        self.last_qv24_refresh_ms = ts_ms;
    }

    /// Recompute cross-market Spot-Perp basis & top-of-book depth across active symbols and append to daily JSONL.
    fn process_basis_poll(
        &mut self,
        perp_arr: &[Value],
        spot_arr: &[Value],
        premium_fallback: Option<&[Value]>,
        spot_source: &str,
        ts_ms: i64,
    ) -> bool {
        let mut need_maint = self.roll_day_if_needed(ts_ms);

        if let Some(pm_arr) = premium_fallback {
            for item in pm_arr {
                self.apply_mark_item(item);
            }
        }

        self.perp_books.clear();
        for item in perp_arr {
            let sym = item.get("symbol").and_then(|v| v.as_str()).unwrap_or("");
            if !is_eligible_usdt_perp(sym) {
                continue;
            }
            let bid = parse_f64_field(item, "bidPrice");
            let ask = parse_f64_field(item, "askPrice");
            if bid <= 0.0 || ask < bid {
                continue;
            }
            self.perp_books.insert(
                sym.to_string(),
                BookSnap {
                    bid,
                    bid_qty: parse_f64_field(item, "bidQty"),
                    ask,
                    ask_qty: parse_f64_field(item, "askQty"),
                },
            );
        }

        if !spot_arr.is_empty() {
            self.spot_books.clear();
            self.spot_source = spot_source.to_string();
            for item in spot_arr {
                let sym = item.get("symbol").and_then(|v| v.as_str()).unwrap_or("");
                if !sym.ends_with("USDT") {
                    continue;
                }
                let bid = parse_f64_field(item, "bidPrice");
                let ask = parse_f64_field(item, "askPrice");
                if bid <= 0.0 || ask < bid {
                    continue;
                }
                self.spot_books.insert(
                    sym.to_string(),
                    BookSnap {
                        bid,
                        bid_qty: parse_f64_field(item, "bidQty"),
                        ask,
                        ask_qty: parse_f64_field(item, "askQty"),
                    },
                );
            }
        }

        let mut syms: Vec<String> = self.perp_books.keys().cloned().collect();
        syms.sort_by(|a, b| {
            let ra = self.pit_ranks.get(a).copied().unwrap_or(9999);
            let rb = self.pit_ranks.get(b).copied().unwrap_or(9999);
            ra.cmp(&rb).then_with(|| a.cmp(b))
        });

        let mut rows_to_save: Vec<BasisTickRow> = Vec::with_capacity(DEFAULT_TOP_N_BASIS + 16);
        let mut extremes: Vec<BasisExtremeRow> = Vec::new();
        let mut matched_spot_n = 0usize;

        for sym in syms {
            let Some(pb) = self.perp_books.get(&sym).cloned() else {
                continue;
            };
            let perp_mid = 0.5 * (pb.bid + pb.ask);
            if perp_mid <= 0.0 {
                continue;
            }
            let p_sp_bp = round2((pb.ask - pb.bid) / perp_mid * 10_000.0);
            let mk = self.marks.get(&sym).cloned().unwrap_or_default();

            let (s_bid, s_ask, s_sp_bp, spot_mid) =
                if let Some((sb, sa)) = match_scaled_spot_book(&sym, perp_mid, &self.spot_books) {
                    matched_spot_n += 1;
                    let sm = 0.5 * (sb + sa);
                    let sp = (sm > 0.0).then(|| round2((sa - sb) / sm * 10_000.0));
                    (sb, sa, sp, sm)
                } else {
                    (0.0, 0.0, None, 0.0)
                };

            let bs_spot_bp = (spot_mid > 0.0).then(|| round2((perp_mid / spot_mid - 1.0) * 10_000.0));
            let bs_idx_bp = (mk.index_px > 0.0).then(|| round2((perp_mid / mk.index_px - 1.0) * 10_000.0));
            let mk_idx_bp = (mk.mark_px > 0.0 && mk.index_px > 0.0)
                .then(|| round2((mk.mark_px / mk.index_px - 1.0) * 10_000.0));

            let rk = self.pit_ranks.get(&sym).copied().unwrap_or(0);
            let qv24 = self.qv24_usd.get(&sym).copied().unwrap_or(0.0);
            let (l60, s60, l300, s300) = self.rolling_liq_sums(&sym, ts_ms);
            let recent_liq = self
                .last_liq_ts
                .get(&sym)
                .map(|&t| ts_ms - t <= RECENT_LIQ_ACTIVE_WINDOW_MS)
                .unwrap_or(false);
            let big_basis = bs_spot_bp.map(|b| b.abs() >= BASIS_DISLOCATION_SAVE_BPS).unwrap_or(false)
                || bs_idx_bp.map(|b| b.abs() >= BASIS_DISLOCATION_SAVE_BPS).unwrap_or(false);
            let in_top = if self.pit_ranks.is_empty() {
                rows_to_save.len() < DEFAULT_TOP_N_BASIS
            } else {
                rk > 0 && rk <= DEFAULT_TOP_N_BASIS
            };

            if in_top || big_basis || recent_liq {
                rows_to_save.push(BasisTickRow {
                    ts: ts_ms,
                    sym: sym.clone(),
                    rk,
                    qv24: round2(qv24),
                    p_bid: pb.bid,
                    p_ask: pb.ask,
                    p_b_usd: round2(pb.bid * pb.bid_qty),
                    p_a_usd: round2(pb.ask * pb.ask_qty),
                    p_sp_bp,
                    mark: mk.mark_px,
                    idx: mk.index_px,
                    s_bid,
                    s_ask,
                    s_sp_bp,
                    bs_spot_bp,
                    bs_idx_bp,
                    mk_idx_bp,
                    fr_bp: round2(mk.funding_bp),
                    nf_ms: mk.next_funding_ms,
                    lq_l60: l60,
                    lq_s60: s60,
                    lq_l300: l300,
                    lq_s300: s300,
                });
            }

            // Rank liquid symbols (qv24 >= $5M or unranked warmup) for live extreme basis monitor
            if (qv24 >= 5_000_000.0 || self.pit_ranks.is_empty()) && p_sp_bp <= 80.0 {
                if bs_spot_bp.is_some() || bs_idx_bp.is_some() {
                    extremes.push(BasisExtremeRow {
                        sym,
                        pit_rank: rk,
                        qv24_m: round2(qv24 / 1e6),
                        perp_mid,
                        spot_mid,
                        index_px: mk.index_px,
                        basis_spot_bps: bs_spot_bp,
                        basis_index_bps: bs_idx_bp,
                        perp_spread_bps: p_sp_bp,
                        funding_bp: round2(mk.funding_bp),
                        liq_5m_usd: round2(l300 + s300),
                    });
                }
            }
        }

        extremes.sort_by(|a, b| {
            let ba = a.basis_spot_bps.or(a.basis_index_bps).unwrap_or(0.0).abs();
            let bb = b.basis_spot_bps.or(b.basis_index_bps).unwrap_or(0.0).abs();
            bb.partial_cmp(&ba).unwrap_or(std::cmp::Ordering::Equal)
        });
        extremes.truncate(10);
        self.top_basis_extremes = extremes;
        self.spot_pairs_matched = matched_spot_n;
        self.last_basis_poll_ms = ts_ms;
        self.last_basis_error = None;

        if self.enabled && !rows_to_save.is_empty() {
            match self.basis_appender.append_batch(ts_ms, &rows_to_save) {
                Ok(r) => {
                    need_maint |= r;
                    self.basis_snapshots_total += 1;
                    self.basis_rows_today += rows_to_save.len() as u64;
                }
                Err(e) => {
                    self.last_basis_error = Some(format!("写入基差快照失败: {e}"));
                }
            }
        }
        need_maint
    }
}

impl CollectorHandle {
    #[cfg(test)]
    pub fn new_disabled_for_test(dir: PathBuf) -> Self {
        Self {
            inner: Arc::new(Mutex::new(CollectorInner::new(
                dir,
                false,
                DEFAULT_POLL_SECS,
                90,
                now_ms(),
            ))),
        }
    }

    pub fn new(data_dir: PathBuf, enabled: bool) -> Self {
        let poll_secs = std::env::var("STARS_COLLECTOR_POLL_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&v| (5..=300).contains(&v))
            .unwrap_or(DEFAULT_POLL_SECS);
        let keep_days = std::env::var("STARS_COLLECTOR_KEEP_DAYS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&v| (3..=3650).contains(&v))
            .unwrap_or(90);
        Self {
            inner: Arc::new(Mutex::new(CollectorInner::new(
                data_dir,
                enabled,
                poll_secs,
                keep_days,
                now_ms(),
            ))),
        }
    }

    pub async fn status_snapshot(&self) -> CollectorStatus {
        let g = self.inner.lock().await;
        CollectorStatus {
            enabled: g.enabled,
            data_dir: g.data_dir.display().to_string(),
            poll_interval_secs: g.poll_interval_secs,
            keep_days: g.keep_days,
            started_at_ms: g.started_at_ms,
            utc_day: g.utc_day.clone(),
            ws_connected: g.ws_connected,
            ws_reconnects: g.ws_reconnects,
            last_ws_msg_ms: g.last_ws_msg_ms,
            last_ws_error: g.last_ws_error.clone(),
            ws_tracked_marks: g.marks.len(),
            last_basis_poll_ms: g.last_basis_poll_ms,
            last_basis_error: g.last_basis_error.clone(),
            spot_source: g.spot_source.clone(),
            perp_books_tracked: g.perp_books.len(),
            spot_pairs_matched: g.spot_pairs_matched,
            basis_snapshots_total: g.basis_snapshots_total,
            basis_rows_today: g.basis_rows_today,
            liq_events_total: g.liq_events_total,
            liq_events_today: g.liq_events_today,
            liq_usd_today: round2(g.liq_usd_today),
            liq_long_usd_today: round2(g.liq_long_usd_today),
            liq_short_usd_today: round2(g.liq_short_usd_today),
            total_disk_bytes: g.total_disk_bytes,
            total_disk_mb: round2(g.total_disk_bytes as f64 / (1024.0 * 1024.0)),
            files: g.files.clone(),
            top_basis_extremes: g.top_basis_extremes.clone(),
            recent_liquidations: g.recent_liquidations.iter().cloned().collect(),
        }
    }

    async fn trigger_storage_maintenance(&self) {
        let (dir, enabled, keep_days) = {
            let g = self.inner.lock().await;
            (g.data_dir.clone(), g.enabled, g.keep_days)
        };
        if !enabled {
            return;
        }
        let now = now_ms();
        let today = utc_day_str(now);
        let min_keep_day = utc_day_str(now - (keep_days as i64) * DAY_MS);
        if let Ok((files, total_bytes)) =
            tokio::task::spawn_blocking(move || maintain_and_scan_storage(&dir, &today, &min_keep_day)).await
        {
            let mut g = self.inner.lock().await;
            g.files = files;
            g.total_disk_bytes = total_bytes;
        }
    }
}

fn resolve_ws_proxy(fallback_proxy: &str) -> String {
    for key in [
        "STARS_COLLECTOR_PROXY",
        "ALL_PROXY",
        "all_proxy",
        "BINANCE_PROXY",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                return v.trim().to_string();
            }
        }
    }
    fallback_proxy.trim().to_string()
}

fn resolve_http_proxy(fallback_proxy: &str) -> String {
    let raw = [
        "STARS_COLLECTOR_HTTP_PROXY",
        "BINANCE_PROXY",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "STARS_COLLECTOR_PROXY",
    ]
    .into_iter()
    .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
    .unwrap_or_else(|| fallback_proxy.trim().to_string());

    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("socks5h://")
        .or_else(|| trimmed.strip_prefix("socks5://"))
    {
        // `reqwest` is compiled without the `socks` feature; mixed-port proxies (e.g. Clash 7897) accept HTTP on the same port.
        format!("http://{rest}")
    } else {
        trimmed.to_string()
    }
}

fn build_collector_http(proxy_url: &str) -> Result<reqwest::Client> {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .pool_max_idle_per_host(8)
        .user_agent("stars-collector-rust/1.0");
    if !proxy_url.is_empty() {
        b = b.proxy(reqwest::Proxy::all(proxy_url).context("无效的采集器代理地址")?);
    }
    b.build().context("初始化采集器 HTTP 客户端失败")
}

async fn fetch_json_array(client: &reqwest::Client, url: &str) -> Result<Vec<Value>> {
    let resp = client.get(url).send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {} {}", resp.status(), url);
    }
    let val = resp.json::<Value>().await?;
    match val {
        Value::Array(v) => Ok(v),
        _ => anyhow::bail!("非数组响应: {url}"),
    }
}

/// Spawn the independent background collector tasks (WebSocket liquidation+mark stream & 15s Spot-Perp basis poller).
pub fn spawn_collector(handle: CollectorHandle, limitoco: Arc<Mutex<crate::limitoco::LimitOcoState>>) {
    let ws_handle = handle.clone();
    let ws_lim = limitoco.clone();

    // Task 1: Real-time WebSocket stream (`!forceOrder@arr` + `!markPrice@arr@1s`) with auto-reconnect
    tokio::spawn(async move {
        let enabled = ws_handle.inner.lock().await.enabled;
        if !enabled {
            return;
        }
        ws_handle.trigger_storage_maintenance().await;

        let ws_url = std::env::var("STARS_FSTREAM_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| FSTREAM_DEFAULT_URL.to_string());

        let mut backoff_secs = 1u64;
        loop {
            let cfg_proxy = ws_lim.lock().await.config.proxy_url.clone();
            let proxy = resolve_ws_proxy(&cfg_proxy);

            match WsStream::connect(&ws_url, &proxy).await {
                Ok(mut ws) => {
                    {
                        let mut g = ws_handle.inner.lock().await;
                        g.ws_connected = true;
                        g.last_ws_error = None;
                    }
                    info!("collector WebSocket connected: {ws_url}");
                    backoff_secs = 1;

                    loop {
                        match tokio::time::timeout(WS_IDLE_TIMEOUT, ws.next_event()).await {
                            Ok(Ok(WsEvent::Text(txt))) => {
                                let need_maint = ws_handle.inner.lock().await.ingest_ws_text(&txt, now_ms());
                                if need_maint {
                                    ws_handle.trigger_storage_maintenance().await;
                                }
                            }
                            Ok(Ok(WsEvent::Closed)) => {
                                let mut g = ws_handle.inner.lock().await;
                                g.ws_connected = false;
                                g.ws_reconnects += 1;
                                g.last_ws_error = Some("对端主动关闭 WebSocket，正在重连".into());
                                break;
                            }
                            Ok(Err(e)) => {
                                let mut g = ws_handle.inner.lock().await;
                                g.ws_connected = false;
                                g.ws_reconnects += 1;
                                g.last_ws_error = Some(format!("WS 读取中断: {e}"));
                                break;
                            }
                            Err(_) => {
                                let mut g = ws_handle.inner.lock().await;
                                g.ws_connected = false;
                                g.ws_reconnects += 1;
                                g.last_ws_error = Some("WS 25s 无心跳超时，自动重连".into());
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    let mut g = ws_handle.inner.lock().await;
                    g.ws_connected = false;
                    g.ws_reconnects += 1;
                    g.last_ws_error = Some(format!("WS 连接失败: {e}"));
                    warn!("collector WS connect error (retry in {backoff_secs}s): {e}");
                }
            }

            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(30);
        }
    });

    // Task 2: 15-second Perp BBO + Spot BBO basis poller & 15-minute PIT liquidity rank refresher
    tokio::spawn(async move {
        let (enabled, poll_secs) = {
            let g = handle.inner.lock().await;
            (g.enabled, g.poll_interval_secs)
        };
        if !enabled {
            return;
        }

        let fapi_base = std::env::var("BINANCE_FAPI_BASE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| FAPI_BASE_DEFAULT.to_string())
            .trim_end_matches('/')
            .to_string();
        let spot_primary = std::env::var("BINANCE_SPOT_BASE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| SPOT_BASE_PRIMARY.to_string())
            .trim_end_matches('/')
            .to_string();

        let mut cached_proxy = String::from("__uninit__");
        let mut client_opt: Option<reqwest::Client> = None;
        let mut tick_count = 0u64;

        loop {
            let cfg_proxy = limitoco.lock().await.config.proxy_url.clone();
            let proxy = resolve_http_proxy(&cfg_proxy);
            if proxy != cached_proxy || client_opt.is_none() {
                match build_collector_http(&proxy) {
                    Ok(c) => {
                        cached_proxy = proxy;
                        client_opt = Some(c);
                    }
                    Err(e) => {
                        handle.inner.lock().await.last_basis_error = Some(format!("{e}"));
                        tokio::time::sleep(Duration::from_secs(poll_secs)).await;
                        continue;
                    }
                }
            }
            let client = client_opt.as_ref().expect("client built");
            let now = now_ms();

            let (need_qv24, need_premium_fallback) = {
                let g = handle.inner.lock().await;
                let qv_stale = g.pit_ranks.is_empty() || (now - g.last_qv24_refresh_ms >= QV24_REFRESH_MS);
                let ws_stale = g.marks.is_empty() || (now - g.last_ws_msg_ms >= 15_000);
                (qv_stale, ws_stale)
            };

            if need_qv24 {
                let qv_url = format!("{fapi_base}/fapi/v1/ticker/24hr");
                if let Ok(arr) = fetch_json_array(client, &qv_url).await {
                    handle.inner.lock().await.ingest_qv24_array(&arr, now_ms());
                }
            }

            let fapi_book_url = format!("{fapi_base}/fapi/v1/ticker/bookTicker");
            let spot_book_url = format!("{spot_primary}/api/v3/ticker/bookTicker");
            let fapi_prem_url = format!("{fapi_base}/fapi/v1/premiumIndex");

            let (perp_res, spot_res, prem_res) = tokio::join!(
                fetch_json_array(client, &fapi_book_url),
                async {
                    match fetch_json_array(client, &spot_book_url).await {
                        Ok(v) => Ok((v, spot_primary.clone())),
                        Err(_) => {
                            let fb = format!("{SPOT_BASE_FALLBACK}/api/v3/ticker/bookTicker");
                            fetch_json_array(client, &fb)
                                .await
                                .map(|v| (v, SPOT_BASE_FALLBACK.to_string()))
                        }
                    }
                },
                async {
                    if need_premium_fallback {
                        fetch_json_array(client, &fapi_prem_url).await.ok()
                    } else {
                        None
                    }
                }
            );

            match perp_res {
                Ok(perp_arr) => {
                    let (spot_arr, spot_src) = match spot_res {
                        Ok((v, s)) => (v, s),
                        Err(_) => (Vec::new(), spot_primary.clone()),
                    };
                    let need_maint = handle.inner.lock().await.process_basis_poll(
                        &perp_arr,
                        &spot_arr,
                        prem_res.as_deref(),
                        &spot_src,
                        now_ms(),
                    );
                    tick_count += 1;
                    // Refresh on-disk file sizes every ~2 minutes (8 polls * 15s) or on day rollover
                    if need_maint || tick_count == 1 || tick_count % 8 == 0 {
                        handle.trigger_storage_maintenance().await;
                    }
                }
                Err(e) => {
                    handle.inner.lock().await.last_basis_error = Some(format!("拉取合约盘口失败: {e}"));
                }
            }

            tokio::time::sleep(Duration::from_secs(poll_secs)).await;
        }
    });
}

pub fn default_collector_dir(shadow_path: &Path) -> PathBuf {
    if let Ok(v) = std::env::var("STARS_COLLECTOR_DIR") {
        if !v.trim().is_empty() {
            return PathBuf::from(v.trim());
        }
    }
    shadow_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("collector")
}

pub fn collector_enabled_from_env() -> bool {
    match std::env::var("STARS_COLLECTOR_ENABLED") {
        Ok(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"),
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use std::io::Read;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "stars_collector_test_{}_{}_{}",
            tag,
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[tokio::test]
    async fn ws_frame_codec_round_trips_7bit_16bit_and_64bit_payloads() {
        for len in [0usize, 42, 300, 70_000] {
            let payload: Vec<u8> = (0..len).map(|i| ((i * 31 + 7) & 0xff) as u8).collect();
            let mask = [0x12, 0x34, 0x56, 0x78];
            let wire = ws::encode_client_masked_frame(0x1, &payload, mask);
            let mut cursor = std::io::Cursor::new(wire);
            let (fin, op, decoded) = ws::read_raw_ws_frame(&mut cursor).await.unwrap();
            assert!(fin);
            assert_eq!(op, 0x1);
            assert_eq!(decoded, payload);
        }
    }

    #[test]
    fn collector_enriches_force_order_and_scales_1000_spot_basis() {
        let dir = temp_test_dir("enrich");
        let ts = 1_797_659_200_000i64;
        let mut inner = CollectorInner::new(dir.clone(), true, 15, 90, ts);

        // Seed PIT 24h volume ranking
        let qv = serde_json::json!([
            {"symbol": "BTCUSDT", "quoteVolume": "9000000000"},
            {"symbol": "1000PEPEUSDT", "quoteVolume": "450000000"},
            {"symbol": "USDCUSDT", "quoteVolume": "5000000000"} // stablecoin excluded
        ]);
        inner.ingest_qv24_array(qv.as_array().unwrap(), ts);
        assert_eq!(inner.pit_ranks.get("BTCUSDT"), Some(&1));
        assert_eq!(inner.pit_ranks.get("1000PEPEUSDT"), Some(&2));
        assert!(!inner.pit_ranks.contains_key("USDCUSDT"));

        // Seed combined WS `!markPrice@arr@1s`
        let ws_mark = r#"{"stream":"!markPrice@arr@1s","data":[{"e":"markPriceUpdate","E":1797659200000,"s":"1000PEPEUSDT","p":"0.01000","i":"0.01020","r":"-0.0005","T":1797667200000}]}"#;
        assert!(!inner.ingest_ws_text(ws_mark, ts));

        // Seed 15s Perp BBO (`0.00999 / 0.01001` -> mid `0.01000`) & Spot `PEPEUSDT` (`0.00001019 / 0.00001021` -> scaled mid `0.01020`)
        let perp_bbo = serde_json::json!([
            {"symbol": "1000PEPEUSDT", "bidPrice": "0.00999", "bidQty": "500000", "askPrice": "0.01001", "askQty": "500000"}
        ]);
        let spot_bbo = serde_json::json!([
            {"symbol": "PEPEUSDT", "bidPrice": "0.00001019", "bidQty": "1000000000", "askPrice": "0.00001021", "askQty": "1000000000"}
        ]);
        inner.process_basis_poll(
            perp_bbo.as_array().unwrap(),
            spot_bbo.as_array().unwrap(),
            None,
            SPOT_BASE_PRIMARY,
            ts,
        );
        assert_eq!(inner.spot_pairs_matched, 1);
        assert_eq!(inner.basis_rows_today, 1);
        // Basis: (0.01000 / 0.01020 - 1) * 10000 = -196.08 bp
        let ext = &inner.top_basis_extremes[0];
        assert_eq!(ext.sym, "1000PEPEUSDT");
        assert!((ext.basis_spot_bps.unwrap() - (-196.08)).abs() < 0.05);

        // Ingest forced long liquidation (`SELL` @ `0.00990`, 2,000,000 contracts = $19,800)
        let ws_liq = r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","E":1797659201000,"o":{"s":"1000PEPEUSDT","S":"SELL","o":"LIMIT","f":"IOC","q":"2000000","p":"0.00988","ap":"0.00990","X":"FILLED","l":"2000000","z":"2000000","T":1797659200990}}}"#;
        inner.ingest_ws_text(ws_liq, ts + 1000);
        assert_eq!(inner.liq_events_today, 1);
        let rec = inner.recent_liquidations.front().unwrap();
        assert_eq!(rec.pos_side, "LONG_LIQ");
        assert!((rec.usd - 19_800.0).abs() < 1e-6);
        assert_eq!(rec.pit_rank, 2);
        assert!((rec.funding_bp - (-5.0)).abs() < 1e-6);
        // Dislocation vs spot: (0.00990 / 0.01020 - 1) * 10000 = -294.12 bp
        assert!((rec.liq_vs_spot_bps.unwrap() - (-294.12)).abs() < 0.05);
        assert!((rec.liq_long_60s_usd - 19_800.0).abs() < 1e-6);
        assert_eq!(rec.liq_short_60s_usd, 0.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daily_storage_rotates_compresses_previous_days_and_prunes_expired() {
        let dir = temp_test_dir("rotate");
        let today_ms = 1_797_659_200_000i64; // 2026-12-19 UTC
        let yest_ms = today_ms - DAY_MS;     // 2026-12-18 UTC
        let old_ms = today_ms - 100 * DAY_MS;

        let mut app = DailyJsonlAppender::new(&dir, "liquidations", "liq");
        app.append_one(old_ms, &serde_json::json!({"sym":"OLDUSDT","usd":100})).unwrap();
        app.append_one(yest_ms, &serde_json::json!({"sym":"YESTUSDT","usd":2500})).unwrap();
        let rotated = app.append_one(today_ms, &serde_json::json!({"sym":"TODAYUSDT","usd":4200})).unwrap();
        assert!(rotated);

        let today_str = utc_day_str(today_ms);
        let min_keep = utc_day_str(today_ms - 90 * DAY_MS);
        let (files, total_bytes) = maintain_and_scan_storage(&dir, &today_str, &min_keep);
        assert!(total_bytes > 0);
        // Expired (>90d) pruned, yesterday compressed to .jsonl.gz, today kept as active .jsonl
        assert_eq!(files.len(), 2);
        assert!(files.iter().any(|f| f.name == format!("liq_{}.jsonl", today_str)));
        let yest_gz_name = format!("liq_{}.jsonl.gz", utc_day_str(yest_ms));
        assert!(files.iter().any(|f| f.name == yest_gz_name));

        // Verify .jsonl.gz decompresses cleanly back to exact NDJSON
        let gz_file = std::fs::File::open(dir.join("liquidations").join(yest_gz_name)).unwrap();
        let mut dec = GzDecoder::new(gz_file);
        let mut out = String::new();
        dec.read_to_string(&mut out).unwrap();
        assert!(out.contains("\"YESTUSDT\""));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
