//! Binance USD-M Futures signed REST client for Limit-OCO V2.1 live execution.
//!
//! Safety guarantees:
//! - Credentials are loaded strictly from environment variables (`BINANCE_API_KEY` +
//!   `BINANCE_API_SECRET`) or an explicit key file (`BINANCE_KEY_FILE`), never persisted
//!   to state JSON or exposed over HTTP.
//! - Enforces One-Way position mode (`dualSidePosition == false`) and Cross margin (`CROSSED`).
//! - All orders carry `stars_` clientOrderId prefixes so manual orders on the same
//!   account are never touched.
//! - Strict tickSize / stepSize / minNotional rounding with zero scientific notation.

use super::now_ms;
use anyhow::{bail, Context, Result};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

type HmacSha256 = Hmac<Sha256>;

pub const CLIENT_OID_PREFIX: &str = "stars_";
pub const SQUEEZE_CLIENT_OID_PREFIX: &str = "starsq_";

#[derive(Clone)]
pub struct BinanceCredentials {
    pub api_key: String,
    api_secret: String,
}

impl std::fmt::Debug for BinanceCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BinanceCredentials")
            .field("api_key_prefix", &self.masked_key())
            .finish()
    }
}

impl BinanceCredentials {
    pub fn from_env() -> Option<Self> {
        let key = std::env::var("BINANCE_API_KEY").ok().map(|s| s.trim().to_string()).unwrap_or_default();
        let secret = std::env::var("BINANCE_API_SECRET").ok().map(|s| s.trim().to_string()).unwrap_or_default();
        if !key.is_empty() && !secret.is_empty() {
            return Some(Self { api_key: key, api_secret: secret });
        }
        if let Ok(path) = std::env::var("BINANCE_KEY_FILE") {
            let p = path.trim();
            if !p.is_empty() {
                if let Some(c) = Self::from_file(Path::new(p)) {
                    return Some(c);
                }
            }
        }
        None
    }

    pub fn from_file(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let k = v.get("api_key").or_else(|| v.get("BINANCE_API_KEY")).and_then(|x| x.as_str()).unwrap_or("").trim();
            let s = v.get("api_secret").or_else(|| v.get("BINANCE_API_SECRET")).and_then(|x| x.as_str()).unwrap_or("").trim();
            if !k.is_empty() && !s.is_empty() {
                return Some(Self { api_key: k.to_string(), api_secret: s.to_string() });
            }
        }
        let mut k = String::new();
        let mut s = String::new();
        for line in raw.lines() {
            let l = line.trim();
            if let Some((a, b)) = l.split_once('=') {
                let ak = a.trim();
                let bv = b.trim().trim_matches('"').trim_matches('\'');
                if ak == "BINANCE_API_KEY" || ak == "api_key" {
                    k = bv.to_string();
                } else if ak == "BINANCE_API_SECRET" || ak == "api_secret" {
                    s = bv.to_string();
                }
            }
        }
        if !k.is_empty() && !s.is_empty() {
            Some(Self { api_key: k, api_secret: s })
        } else {
            None
        }
    }

    pub fn masked_key(&self) -> String {
        if self.api_key.len() <= 8 {
            "****".into()
        } else {
            format!("{}…{}", &self.api_key[..4], &self.api_key[self.api_key.len() - 4..])
        }
    }

    pub fn sign(&self, query: &str) -> String {
        let mut mac = HmacSha256::new_from_slice(self.api_secret.as_bytes())
            .expect("HMAC accepts key of any size");
        mac.update(query.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SymbolFilter {
    pub tick_size: f64,
    pub step_size: f64,
    pub min_qty: f64,
    pub min_notional: f64,
    pub price_decimals: usize,
    pub qty_decimals: usize,
}

impl Default for SymbolFilter {
    fn default() -> Self {
        Self {
            tick_size: 0.0001,
            step_size: 0.001,
            min_qty: 0.001,
            min_notional: 5.0,
            price_decimals: 4,
            qty_decimals: 3,
        }
    }
}

pub fn decimals_for_step(step_str: &str) -> usize {
    let s = step_str.trim().trim_end_matches('0');
    match s.split_once('.') {
        Some((_, frac)) => frac.len(),
        None => 0,
    }
}

pub fn parse_symbol_filter(sym_info: &Value) -> SymbolFilter {
    let mut f = SymbolFilter::default();
    if let Some(arr) = sym_info.get("filters").and_then(|v| v.as_array()) {
        for flt in arr {
            let ftype = flt.get("filterType").and_then(|v| v.as_str()).unwrap_or("");
            match ftype {
                "PRICE_FILTER" => {
                    if let Some(ts) = flt.get("tickSize").and_then(|v| v.as_str()) {
                        if let Ok(v) = ts.parse::<f64>() {
                            if v > 0.0 {
                                f.tick_size = v;
                                f.price_decimals = decimals_for_step(ts);
                            }
                        }
                    }
                }
                "LOT_SIZE" => {
                    if let Some(ss) = flt.get("stepSize").and_then(|v| v.as_str()) {
                        if let Ok(v) = ss.parse::<f64>() {
                            if v > 0.0 {
                                f.step_size = v;
                                f.qty_decimals = decimals_for_step(ss);
                            }
                        }
                    }
                    if let Some(mq) = flt.get("minQty").and_then(|v| v.as_str()).and_then(|s| s.parse::<f64>().ok()) {
                        if mq > 0.0 {
                            f.min_qty = mq;
                        }
                    }
                }
                "MIN_NOTIONAL" | "NOTIONAL" => {
                    if let Some(mn) = flt
                        .get("notional")
                        .or_else(|| flt.get("minNotional"))
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<f64>().ok())
                    {
                        if mn > 0.0 {
                            f.min_notional = mn;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    f
}

#[derive(Clone, Copy, Debug)]
pub enum RoundMode {
    Floor,
    Ceil,
    Nearest,
}

pub fn round_price(px: f64, flt: &SymbolFilter, mode: RoundMode) -> (f64, String) {
    let tick = flt.tick_size.max(1e-12);
    let steps = px / tick;
    let k = match mode {
        RoundMode::Floor => (steps + 1e-9).floor(),
        RoundMode::Ceil => (steps - 1e-9).ceil(),
        RoundMode::Nearest => steps.round(),
    };
    let val = (k.max(1.0)) * tick;
    (val, format!("{:.*}", flt.price_decimals, val))
}

pub fn round_qty_floor(qty: f64, flt: &SymbolFilter) -> (f64, String) {
    let step = flt.step_size.max(1e-12);
    let k = ((qty / step) + 1e-9).floor().max(0.0);
    let val = k * step;
    (val, format!("{:.*}", flt.qty_decimals, val))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BinanceLivePosition {
    pub symbol: String,
    pub position_amt: f64,
    pub entry_price: f64,
    pub mark_price: f64,
    pub unrealized_profit: f64,
    pub leverage: u32,
    pub isolated: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BinanceAccountSummary {
    pub total_wallet_balance: f64,
    pub total_unrealized_profit: f64,
    pub total_margin_balance: f64,
    pub available_balance: f64,
    pub positions: HashMap<String, BinanceLivePosition>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BinanceOrder {
    pub order_id: i64,
    pub client_order_id: String,
    pub symbol: String,
    pub status: String,
    pub side: String,
    pub order_type: String,
    pub price: f64,
    pub avg_price: f64,
    pub stop_price: f64,
    pub orig_qty: f64,
    pub executed_qty: f64,
    pub update_time: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BinanceTradeFill {
    pub symbol: String,
    pub order_id: i64,
    pub price: f64,
    pub qty: f64,
    pub realized_pnl: f64,
    pub commission: f64,
    pub commission_asset: String,
    pub time: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LivePreflightReport {
    pub ok: bool,
    pub api_configured: bool,
    pub masked_key: String,
    pub one_way_mode: bool,
    pub total_margin_balance: f64,
    pub available_balance: f64,
    pub open_positions_count: usize,
    pub open_orders_count: usize,
    pub time_offset_ms: i64,
    pub message: String,
}

#[derive(Clone)]
pub struct BinanceClient {
    http: reqwest::Client,
    base: String,
    creds: BinanceCredentials,
    time_offset_ms: Arc<AtomicI64>,
}

impl BinanceClient {
    pub fn new(http: reqwest::Client, base: String, creds: BinanceCredentials) -> Self {
        Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            creds,
            time_offset_ms: Arc::new(AtomicI64::new(0)),
        }
    }

    pub fn masked_key(&self) -> String {
        self.creds.masked_key()
    }

    pub async fn sync_time(&self) -> Result<i64> {
        let url = format!("{}/fapi/v1/time", self.base);
        let resp = self.http.get(&url).send().await.context("请求币安服务器时间失败")?;
        let v: Value = resp.json().await.context("解析币安时间失败")?;
        let server_ts = v.get("serverTime").and_then(|x| x.as_i64()).context("缺少 serverTime")?;
        let offset = server_ts - now_ms();
        self.time_offset_ms.store(offset, Ordering::Relaxed);
        Ok(offset)
    }

    fn signed_query(&self, params: &[(&str, String)]) -> String {
        let ts = now_ms() + self.time_offset_ms.load(Ordering::Relaxed);
        let mut pairs: Vec<String> = params
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        pairs.push("recvWindow=5000".into());
        pairs.push(format!("timestamp={ts}"));
        let qs = pairs.join("&");
        let sig = self.creds.sign(&qs);
        format!("{qs}&signature={sig}")
    }

    async fn send_signed(
        &self,
        method: reqwest::Method,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<Value> {
        let qs = self.signed_query(params);
        let url = format!("{}{}?{}", self.base, path, qs);
        let resp = self
            .http
            .request(method, &url)
            .header("X-MBX-APIKEY", &self.creds.api_key)
            .send()
            .await
            .with_context(|| format!("币安签名请求失败: {path}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let json_val: Value = serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.clone()));
        if !status.is_success() {
            let code = json_val.get("code").and_then(|c| c.as_i64()).unwrap_or(status.as_u16() as i64);
            let msg = json_val.get("msg").and_then(|m| m.as_str()).unwrap_or(&text);
            bail!("Binance API error {code}: {msg}");
        }
        Ok(json_val)
    }

    pub async fn is_dual_side_position(&self) -> Result<bool> {
        let v = self.send_signed(reqwest::Method::GET, "/fapi/v1/positionSide/dual", &[]).await?;
        Ok(v.get("dualSidePosition").and_then(|x| x.as_bool()).unwrap_or(false))
    }

    pub async fn ensure_cross_and_leverage(&self, symbol: &str, leverage: u32) -> Result<()> {
        let lev = leverage.clamp(1, 20);
        // Set CROSSED margin; ignore -4046 ("No need to change margin type.")
        if let Err(e) = self
            .send_signed(
                reqwest::Method::POST,
                "/fapi/v1/marginType",
                &[("symbol", symbol.to_string()), ("marginType", "CROSSED".into())],
            )
            .await
        {
            let msg = e.to_string();
            if !msg.contains("-4046") {
                return Err(e);
            }
        }
        self.send_signed(
            reqwest::Method::POST,
            "/fapi/v1/leverage",
            &[("symbol", symbol.to_string()), ("leverage", lev.to_string())],
        )
        .await?;
        Ok(())
    }

    pub async fn fetch_account(&self) -> Result<BinanceAccountSummary> {
        let v = self.send_signed(reqwest::Method::GET, "/fapi/v2/account", &[]).await?;
        let pf = |key: &str| -> f64 {
            v.get(key)
                .and_then(|x| x.as_str())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        let mut positions = HashMap::new();
        if let Some(arr) = v.get("positions").and_then(|x| x.as_array()) {
            for item in arr {
                let sym = item.get("symbol").and_then(|x| x.as_str()).unwrap_or("").to_uppercase();
                let amt = item.get("positionAmt").and_then(|x| x.as_str()).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                if sym.is_empty() || amt.abs() < 1e-12 {
                    continue;
                }
                let entry_price = item.get("entryPrice").and_then(|x| x.as_str()).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                let upnl = item.get("unrealizedProfit").and_then(|x| x.as_str()).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
                let lev = item.get("leverage").and_then(|x| x.as_str()).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
                let isolated = item.get("isolated").and_then(|x| x.as_bool()).unwrap_or(false);
                positions.insert(
                    sym.clone(),
                    BinanceLivePosition {
                        symbol: sym,
                        position_amt: amt,
                        entry_price,
                        mark_price: entry_price,
                        unrealized_profit: upnl,
                        leverage: lev,
                        isolated,
                    },
                );
            }
        }
        Ok(BinanceAccountSummary {
            total_wallet_balance: pf("totalWalletBalance"),
            total_unrealized_profit: pf("totalUnrealizedProfit"),
            total_margin_balance: pf("totalMarginBalance"),
            available_balance: pf("availableBalance"),
            positions,
        })
    }

    pub async fn fetch_open_orders(&self, symbol: Option<&str>) -> Result<Vec<BinanceOrder>> {
        let params: Vec<(&str, String)> = match symbol {
            Some(s) => vec![("symbol", s.to_string())],
            None => vec![],
        };
        let v = self.send_signed(reqwest::Method::GET, "/fapi/v1/openOrders", &params).await?;
        let mut out = Vec::new();
        if let Some(arr) = v.as_array() {
            for item in arr {
                out.push(parse_order(item));
            }
        }
        Ok(out)
    }

    pub async fn query_order(&self, symbol: &str, order_id: i64) -> Result<BinanceOrder> {
        let v = self
            .send_signed(
                reqwest::Method::GET,
                "/fapi/v1/order",
                &[("symbol", symbol.to_string()), ("orderId", order_id.to_string())],
            )
            .await?;
        Ok(parse_order(&v))
    }

    pub async fn place_gtx_limit(
        &self,
        symbol: &str,
        side: i8,
        qty_str: &str,
        price_str: &str,
        client_oid: &str,
    ) -> Result<BinanceOrder> {
        let side_s = if side == 1 { "BUY" } else { "SELL" };
        let v = self
            .send_signed(
                reqwest::Method::POST,
                "/fapi/v1/order",
                &[
                    ("symbol", symbol.to_string()),
                    ("side", side_s.into()),
                    ("type", "LIMIT".into()),
                    ("timeInForce", "GTX".into()),
                    ("quantity", qty_str.to_string()),
                    ("price", price_str.to_string()),
                    ("newClientOrderId", client_oid.to_string()),
                ],
            )
            .await?;
        Ok(parse_order(&v))
    }

    pub async fn place_stop_market_close(
        &self,
        symbol: &str,
        pos_side: i8,
        stop_px_str: &str,
        client_oid: &str,
    ) -> Result<BinanceOrder> {
        let close_side = if pos_side == 1 { "SELL" } else { "BUY" };
        // Binance USD-M Futures migrated STOP_MARKET / conditional orders to `/fapi/v1/algoOrder` (error -4120 on `/fapi/v1/order`).
        let v = self
            .send_signed(
                reqwest::Method::POST,
                "/fapi/v1/algoOrder",
                &[
                    ("algoType", "CONDITIONAL".into()),
                    ("symbol", symbol.to_string()),
                    ("side", close_side.into()),
                    ("type", "STOP_MARKET".into()),
                    ("triggerPrice", stop_px_str.to_string()),
                    ("closePosition", "true".into()),
                    ("workingType", "MARK_PRICE".into()),
                    ("priceProtect", "TRUE".into()),
                    ("clientAlgoId", client_oid.to_string()),
                ],
            )
            .await?;
        Ok(parse_algo_order(&v))
    }

    pub async fn fetch_open_algo_orders(&self, symbol: Option<&str>) -> Result<Vec<BinanceOrder>> {
        let params: Vec<(&str, String)> = match symbol {
            Some(s) => vec![("symbol", s.to_string())],
            None => vec![],
        };
        let v = self.send_signed(reqwest::Method::GET, "/fapi/v1/openAlgoOrders", &params).await?;
        let mut out = Vec::new();
        let arr_opt = v
            .as_array()
            .or_else(|| v.get("orders").and_then(|x| x.as_array()));
        if let Some(arr) = arr_opt {
            for item in arr {
                out.push(parse_algo_order(item));
            }
        }
        Ok(out)
    }

    pub async fn query_algo_order(&self, algo_id: i64) -> Result<BinanceOrder> {
        let v = self
            .send_signed(
                reqwest::Method::GET,
                "/fapi/v1/algoOrder",
                &[("algoId", algo_id.to_string())],
            )
            .await?;
        Ok(parse_algo_order(&v))
    }

    pub async fn cancel_algo_order(&self, algo_id: i64) -> Result<bool> {
        match self
            .send_signed(
                reqwest::Method::DELETE,
                "/fapi/v1/algoOrder",
                &[("algoId", algo_id.to_string())],
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(e) if e.to_string().contains("-2011") || e.to_string().contains("-2013") => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub async fn place_tp_limit_reduce(
        &self,
        symbol: &str,
        pos_side: i8,
        qty_str: &str,
        tp_px_str: &str,
        client_oid: &str,
    ) -> Result<BinanceOrder> {
        let close_side = if pos_side == 1 { "SELL" } else { "BUY" };
        let v = self
            .send_signed(
                reqwest::Method::POST,
                "/fapi/v1/order",
                &[
                    ("symbol", symbol.to_string()),
                    ("side", close_side.into()),
                    ("type", "LIMIT".into()),
                    ("timeInForce", "GTC".into()),
                    ("reduceOnly", "true".into()),
                    ("quantity", qty_str.to_string()),
                    ("price", tp_px_str.to_string()),
                    ("newClientOrderId", client_oid.to_string()),
                ],
            )
            .await?;
        Ok(parse_order(&v))
    }

    pub async fn place_market_entry(
        &self,
        symbol: &str,
        side: i8,
        qty_str: &str,
        client_oid: &str,
    ) -> Result<BinanceOrder> {
        let ord_side = if side == 1 { "BUY" } else { "SELL" };
        let v = self
            .send_signed(
                reqwest::Method::POST,
                "/fapi/v1/order",
                &[
                    ("symbol", symbol.to_string()),
                    ("side", ord_side.into()),
                    ("type", "MARKET".into()),
                    ("quantity", qty_str.to_string()),
                    ("newOrderRespType", "RESULT".into()),
                    ("newClientOrderId", client_oid.to_string()),
                ],
            )
            .await?;
        Ok(parse_order(&v))
    }

    pub async fn place_market_close(
        &self,
        symbol: &str,
        pos_side: i8,
        qty_str: &str,
        client_oid: &str,
    ) -> Result<BinanceOrder> {
        let close_side = if pos_side == 1 { "SELL" } else { "BUY" };
        let v = self
            .send_signed(
                reqwest::Method::POST,
                "/fapi/v1/order",
                &[
                    ("symbol", symbol.to_string()),
                    ("side", close_side.into()),
                    ("type", "MARKET".into()),
                    ("reduceOnly", "true".into()),
                    ("quantity", qty_str.to_string()),
                    ("newClientOrderId", client_oid.to_string()),
                ],
            )
            .await?;
        Ok(parse_order(&v))
    }

    pub async fn cancel_order(&self, symbol: &str, order_id: i64) -> Result<bool> {
        match self
            .send_signed(
                reqwest::Method::DELETE,
                "/fapi/v1/order",
                &[("symbol", symbol.to_string()), ("orderId", order_id.to_string())],
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(e) if e.to_string().contains("-2011") => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub async fn fetch_recent_trades(&self, symbol: &str, start_ms: i64) -> Result<Vec<BinanceTradeFill>> {
        let v = self
            .send_signed(
                reqwest::Method::GET,
                "/fapi/v1/userTrades",
                &[
                    ("symbol", symbol.to_string()),
                    ("startTime", start_ms.max(0).to_string()),
                    ("limit", "100".into()),
                ],
            )
            .await?;
        let mut out = Vec::new();
        if let Some(arr) = v.as_array() {
            for item in arr {
                let pf = |k: &str| -> f64 {
                    item.get(k).and_then(|x| x.as_str()).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0)
                };
                out.push(BinanceTradeFill {
                    symbol: item.get("symbol").and_then(|x| x.as_str()).unwrap_or(symbol).to_uppercase(),
                    order_id: item.get("orderId").and_then(|x| x.as_i64()).unwrap_or(0),
                    price: pf("price"),
                    qty: pf("qty"),
                    realized_pnl: pf("realizedPnl"),
                    commission: pf("commission"),
                    commission_asset: item.get("commissionAsset").and_then(|x| x.as_str()).unwrap_or("USDT").into(),
                    time: item.get("time").and_then(|x| x.as_i64()).unwrap_or(0),
                });
            }
        }
        Ok(out)
    }

    /// Fetch settled funding fee cashflows (`incomeType=FUNDING_FEE`) for a symbol since `start_ms`.
    /// Positive `income` means we received funding; negative means we paid funding.
    pub async fn fetch_funding_income(&self, symbol: &str, start_ms: i64) -> Result<Vec<(i64, f64)>> {
        let v = self
            .send_signed(
                reqwest::Method::GET,
                "/fapi/v1/income",
                &[
                    ("symbol", symbol.to_string()),
                    ("incomeType", "FUNDING_FEE".into()),
                    ("startTime", start_ms.max(0).to_string()),
                    ("limit", "100".into()),
                ],
            )
            .await?;
        let mut out = Vec::new();
        if let Some(arr) = v.as_array() {
            for item in arr {
                let ts = item.get("time").and_then(|x| x.as_i64()).unwrap_or(0);
                let inc = item
                    .get("income")
                    .and_then(|x| x.as_str())
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0);
                if ts > 0 && inc.is_finite() && inc.abs() > 0.0 {
                    out.push((ts, inc));
                }
            }
        }
        out.sort_by_key(|x| x.0);
        Ok(out)
    }

    pub async fn preflight_check(&self) -> LivePreflightReport {
        let mut rep = LivePreflightReport {
            api_configured: true,
            masked_key: self.masked_key(),
            ..Default::default()
        };
        match self.sync_time().await {
            Ok(off) => rep.time_offset_ms = off,
            Err(e) => {
                rep.message = format!("无法连接币安时间接口: {e}");
                return rep;
            }
        }
        match self.is_dual_side_position().await {
            Ok(dual) => {
                rep.one_way_mode = !dual;
                if dual {
                    rep.message = "币安账户当前为双向持仓模式 (Hedge)，请先在币安网页/App 切换为「单向持仓 (One-Way)」后再启用实盘".into();
                    return rep;
                }
            }
            Err(e) => {
                rep.message = format!("查询持仓模式失败（请检查 API Key 合约交易权限与 IP 白名单）: {e}");
                return rep;
            }
        }
        let acct = match self.fetch_account().await {
            Ok(a) => a,
            Err(e) => {
                rep.message = format!("查询账户余额失败: {e}");
                return rep;
            }
        };
        let orders = self.fetch_open_orders(None).await.unwrap_or_default();
        let algo_orders = self.fetch_open_algo_orders(None).await.unwrap_or_default();
        rep.total_margin_balance = acct.total_margin_balance;
        rep.available_balance = acct.available_balance;
        rep.open_positions_count = acct.positions.len();
        rep.open_orders_count = orders.len() + algo_orders.len();
        rep.ok = true;
        rep.message = format!(
            "预检通过 · 单向全仓 · 权益 ${:.2}（可用 ${:.2}）· 现有 {} 仓 / {} 挂单",
            acct.total_margin_balance,
            acct.available_balance,
            acct.positions.len(),
            orders.len()
        );
        rep
    }
}

fn parse_order(v: &Value) -> BinanceOrder {
    let pf = |k: &str| -> f64 {
        v.get(k).and_then(|x| x.as_str()).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0)
    };
    BinanceOrder {
        order_id: v.get("orderId").and_then(|x| x.as_i64()).unwrap_or(0),
        client_order_id: v.get("clientOrderId").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        symbol: v.get("symbol").and_then(|x| x.as_str()).unwrap_or("").to_uppercase(),
        status: v.get("status").and_then(|x| x.as_str()).unwrap_or("").to_uppercase(),
        side: v.get("side").and_then(|x| x.as_str()).unwrap_or("").to_uppercase(),
        order_type: v.get("type").and_then(|x| x.as_str()).unwrap_or("").to_uppercase(),
        price: pf("price"),
        avg_price: pf("avgPrice"),
        stop_price: pf("stopPrice"),
        orig_qty: pf("origQty"),
        executed_qty: pf("executedQty"),
        update_time: v.get("updateTime").and_then(|x| x.as_i64()).unwrap_or(0),
    }
}

pub(crate) fn parse_algo_order(v: &Value) -> BinanceOrder {
    let pf = |k: &str| -> f64 {
        v.get(k)
            .and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()))
            .unwrap_or(0.0)
    };
    let trigger_px = pf("triggerPrice");
    let actual_px = pf("actualPrice");
    BinanceOrder {
        order_id: v.get("algoId").and_then(|x| x.as_i64()).unwrap_or(0),
        client_order_id: v.get("clientAlgoId").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        symbol: v.get("symbol").and_then(|x| x.as_str()).unwrap_or("").to_uppercase(),
        status: v
            .get("algoStatus")
            .or_else(|| v.get("status"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_uppercase(),
        side: v.get("side").and_then(|x| x.as_str()).unwrap_or("").to_uppercase(),
        order_type: v
            .get("orderType")
            .or_else(|| v.get("type"))
            .and_then(|x| x.as_str())
            .unwrap_or("STOP_MARKET")
            .to_uppercase(),
        price: pf("price"),
        avg_price: if actual_px > 0.0 { actual_px } else { trigger_px },
        stop_price: trigger_px,
        orig_qty: pf("quantity"),
        executed_qty: pf("actualQty"),
        update_time: v.get("updateTime").and_then(|x| x.as_i64()).unwrap_or(0),
    }
}

pub fn make_client_oid_with_prefix(
    prefix: &str,
    kind: &str,
    sleeve: &str,
    symbol: &str,
    ts_ms: i64,
) -> String {
    let sym_short: String = symbol.chars().take(10).collect();
    let tag = format!("{prefix}{kind}_{}_{sym_short}_{}", sleeve.to_lowercase(), ts_ms % 100_000_000);
    tag.chars().take(35).collect()
}

pub fn make_client_oid(kind: &str, sleeve: &str, symbol: &str, ts_ms: i64) -> String {
    make_client_oid_with_prefix(CLIENT_OID_PREFIX, kind, sleeve, symbol, ts_ms)
}
