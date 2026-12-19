//! 币安 USD-M 永续 A+B 双引擎纯限价 OCO 影子引擎（`V2_UltraWR · Dyn_Top80 + Fix 1+2`，默认 1.5x 档位）。
//!
//! 纯 Rust 实现，零外部运行依赖，只读币安公开行情接口（绝不发真实下单请求）：
//!   - `/fapi/v1/exchangeInfo`（缓存 6h，自动区分加密/大宗商品并剔除美股永续与稳定币）
//!   - `/fapi/v1/ticker/24hr`（快速筛选流动性候选池）
//!   - `/fapi/v1/klines?interval=1h`（增量本地缓存已收盘 1h K 线，零未来函数）
//!   - `/fapi/v1/premiumIndex`（实时标记价与资金费率，每 60s 盯市）
//!   - `/fapi/v1/fundingRate`（严格 `< bar_close` 已结算资金费率 + 持仓真实资金费现金流）
//!
//! 策略核心参数（V3.0 · A+B+C+D 四策略统一实盘引擎）：
//!   - 策略 A（7d 趋势突破，最多 3 仓 / 做多同向最多 2 仓 / 做空同向最多 3 仓 [G6 保护下] / 冷却 72h）：
//!     - Top-80 (>= $15M，含大宗)，168h 通道突破 + 量比 >= 1.2x + 对称费率（多<=0 / 空>=0），Maker GTX 限价 + 2.8ATR 止损 + 1.2R/1.8R 两段阶梯止盈
//!   - 策略 B（空头反弹急拉做空，最多 2 仓 / 仅做空 / 冷却 72h）：
//!     - Top-80，`close < EMA336` + 72h >= +6% + 日 RSI2 >= 87.5 + 正费率 + BTC 6h < +2% 守卫 + 反比波动率仓位，Maker GTX + 4.5ATR 止损 / 0.40R 止盈
//!   - 策略 C（G6 恐慌瀑布反向狙击做多，最多 3 仓 / 仅做多 / 冷却 48h）：
//!     - Top-80，BTC 24h <= -6% + 币种 24h <= -10% + 日 RSI2 <= 10 + 费率 <= 0，Maker GTX 挂 -0.75ATR + 4.0ATR 止损 / 0.50R 止盈
//!   - 策略 D（负费率轧空突破做多，独立最多 2 仓 / 仅做多 / 冷却 72h / 独立 0.5%R 风险预算）：
//!     - Top-150 纯加密 (>= $3M，剔除 BTC/ETH/大宗/美股)，7d 放量突破 (>= 2.0x) + >EMA168 + 费率 <= -0.75bp + 仅 8h 正常结算
//!     - 市价开多 + Algo STOP_MARKET 3.0ATR 硬止损 + 持满 3h 后整点收盘跌破 EMA18 移动出场（最长 168h），不与 A/B/C 争抢槽位且天然同币互斥。
//!   - 策略 E（V3.7 新币 0.5~14d 双体制袖珍引擎，独立最多 3 仓 / 冷却 12h / 独立 0.5%R 风险预算 / 最长持仓 24h）：
//!     - FC1_SpotW18（有币安现货新币 18h~168h 破 18h 新低顺势做空 VC/空投抛压，费率 >= 0，2.5 ATR12 硬止损 / 1.3R 止盈）
//!     - FC2_Hi12Fm10（深度负费率 <= -10bp 新币 12h~336h 破 12h 新高轧空做多，2.4 ATR12 硬止损 / 1.4R 止盈）
//!     - 与老币 A/B/C/D (>=340h) 天然零标的冲突，内置 >=0.65R 防蚂蚁仓守卫。

use std::time::{SystemTime, UNIX_EPOCH};

pub const HOUR_MS: i64 = 3_600_000;
pub const DAY_MS: i64 = 86_400_000;
pub const STRATEGY_ID: &str = "binance_limit_oco_ab_v2_ultrawr";
pub const ENGINE_VERSION: &str = "v3.7.0-rust-abcde-newlisting";
pub(crate) const FAPI_BASE_DEFAULT: &str = "https://fapi.binance.com";
pub(crate) const MAX_BARS_CACHE: usize = 700;
pub(crate) const COLD_FETCH_LIMIT: usize = 650;

pub(crate) const COMMODITY_SYMBOLS: &[&str] = &[
    "XAUUSDT", "XAUTUSDT", "XAGUSDT", "CLUSDT", "BZUSDT", "NATGASUSDT", "COPPERUSDT", "PAXGUSDT",
    "XPTUSDT", "XPDUSDT",
];

pub(crate) const STABLE_OR_FX_EXCLUDED: &[&str] = &[
    "USDCUSDT", "BUSDUSDT", "USDPUSDT", "TUSDUSDT", "FDUSDUSDT", "EURUSDT",
    "DAIUSDT", "USD1USDT", "USDEUSDT", "GBPUSDT", "AUDUSDT", "AEURUSDT",
];

pub(crate) const US_STOCK_SYMBOLS: &[&str] = &[
    "AAPLUSDT", "NVDAUSDT", "TSLAUSDT", "MSFTUSDT", "AMZNUSDT", "GOOGLUSDT", "GOOGUSDT",
    "METAUSDT", "MSTRUSDT", "COINUSDT", "PLTRUSDT", "AMDUSDT", "INTCUSDT", "NFLXUSDT",
    "ORCLUSDT", "HOODUSDT", "MUUSDT", "CRCLUSDT", "SOXLUSDT", "SNDKUSDT", "SPYUSDT",
    "QQQUSDT", "IWMUSDT", "CRWDUSDT", "ARMUSDT", "AVGOUSDT", "SMCIUSDT", "LLYUSDT",
    "JPMUSDT", "BACUSDT", "XOMUSDT", "BABAUSDT", "PDDUSDT", "NIOUSDT", "TSMUSDT",
    "PYPLUSDT", "SHOPUSDT", "UBERUSDT", "SNOWUSDT", "MARAUSDT", "RIOTUSDT", "CLSKUSDT",
    "GMEUSDT", "AMCUSDT", "RDDTUSDT", "ASMLUSDT", "DISUSDT", "BAUSDT", "NKEUSDT",
    "WMTUSDT", "COSTUSDT", "VUSDT", "MAUSDT", "KOUSDT", "PEPUSDT", "MCDUSDT",
    "UNHUSDT", "JNJUSDT", "PFEUSDT", "MRNAUSDT", "CVXUSDT", "OXYUSDT", "CATUSDT",
    "GEUSDT", "LMTUSDT", "RTXUSDT", "IBMUSDT", "CSCOUSDT", "QCOMUSDT", "TXNUSDT",
    "ADBEUSDT", "CRMUSDT", "NOWUSDT", "PANWUSDT", "ABNBUSDT", "BKNGUSDT", "DASHUSDT",
    "SPOTUSDT", "ROKUUSDT", "SQUSDT", "XYZUSDT", "SOFIUSDT", "AFRMUSDT", "UPSTUSDT",
    "CVNAUSDT", "DKNGUSDT", "RBLXUSDT", "UUSDT", "NETUSDT", "DDOGUSDT", "MDBUSDT",
    "OKTAUSDT", "ZSUSDT", "FTNTUSDT", "ANETUSDT", "MRVLUSDT", "KLACUSDT", "LRCXUSDT",
    "AMATUSDT", "ONUSDT", "MCHPUSDT", "NXPIUSDT", "STMUSDT", "GFSUSDT", "SLVUSDT",
    "GLDUSDT", "TLTUSDT", "TQQQUSDT", "SQQQUSDT", "UVXYUSDT",
];

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// UTC calendar day string `YYYY-MM-DD` (Howard Hinnant civil-from-days algorithm, zero external crate).
pub fn utc_day_str(ts_ms: i64) -> String {
    let z = ts_ms.div_euclid(DAY_MS) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}")
}


pub mod binance;
mod engine;
pub(crate) mod feed;
pub(crate) mod live_exec;
pub(crate) mod signals;
mod types;

pub use binance::BinanceCredentials;
pub use feed::{fetch_live_marks_fast, step_once_with_peer_lock};
pub use live_exec::{flatten_all, preflight_live};
pub use signals::{classify_binance_contract, compute_indicators};
#[cfg(test)]
use signals::{detect_sleeve_a, detect_sleeve_b, detect_sleeve_c, detect_sleeve_d, detect_sleeve_e};
pub use types::{
    tier_presets, Bar1h, BtcRegime, CandidateRadarRow, ClosedTrade, LimitOcoConfig, LimitOcoState,
    OiMetricsSnapshot, OpenPosition, PendingOrder, SignalOrder, SleeveStat, TakerLsSnapshot,
    UniversePreviewRow,
};

#[cfg(test)]
mod tests;
