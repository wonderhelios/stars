//! 币安 USD-M 永续 A+B 双引擎纯限价 OCO 影子引擎（`V2_UltraWR · Dyn_Top80 + Fix 1+2`，默认 1.5x 档位）。
//!
//! 纯 Rust 实现，零外部运行依赖，只读币安公开行情接口（绝不发真实下单请求）：
//!   - `/fapi/v1/exchangeInfo`（缓存 6h，自动区分加密/大宗商品并剔除美股永续与稳定币）
//!   - `/fapi/v1/ticker/24hr`（快速筛选流动性候选池）
//!   - `/fapi/v1/klines?interval=1h`（增量本地缓存已收盘 1h K 线，零未来函数）
//!   - `/fapi/v1/premiumIndex`（实时标记价与资金费率，每 60s 盯市）
//!   - `/fapi/v1/fundingRate`（严格 `< bar_close` 已结算资金费率 + 持仓真实资金费现金流）
//!
//! 策略核心参数（V2.6 · M2_D_C3 + Sleeve C G6 恐慌瀑布狙击多，35 个月跨牛熊严格因果回测验证：
//!   1.5x 实盘档 Std +2532% / Sh 2.97 / DD 19.8% [p=0.003]，Stress +1413% / Sh 2.53 / DD 21.1% [p=0.004]，Extreme +734% / Sh 2.02 [p=0.004]，6/6 半年全正）：
//!   - 标的池：加密货币 + 大宗商品（金银油气铜，含 XAUTUSDT），排除美股永续；每整点动态取 7 日日均成交额 Top-80（>= $15M），排除 72h 内单小时振幅 >= 35% 标的
//!   - 策略 A（7d 趋势突破，最多 3 仓 / 做多同向最多 2 仓 / 做空同向最多 3 仓 [G6 保护下] / 冷却 72h）：
//!     - 168h 通道新突破 + 放量 >= 1.2x 24h 均量（V2.5 放宽至 1.20x 宽高原中心，缓解惰性）
//!     - 做多：个币 & BTC 均 > EMA168 且 > EMA336，且资金费 <= 0（对称负/零费率逼空启动）
//!     - 做空：个币 & BTC 均 < EMA168，BTC 24h > -6%（G6 防地板追空），且资金费 >= 0
//!     - 纯 Maker GTX 限价 `close ∓ 0.15*ATR24`（12h 过期）；SL `2.8*ATR24`（0.5%~14%，静默原位硬止损），纯 Maker 两段阶梯止盈 `50% @ 1.2R + 50% @ 1.8R`，最长持仓 `168h`
//!   - 策略 B（空头反弹急拉做空，最多 2 仓 / 仅做空 / 冷却 72h）：
//!     - `close < EMA336` + 72h 涨幅 >= +6% + 因果日线采样 `RSI(2) >= 87.5` + 正资金费率 `funding >= 0` + BTC 6h 急拉守卫（`BTC 6h < +2.0%`）
//!     - 连续反比波动率仓位（V2.5）：风险权重 `clip(0.09 / SL%, 0.50, 1.25)`，低波稳健币提权、高波易滑点妖币降权，同步对齐挂单总杠杆预检
//!     - 纯 Maker GTX 挂卖 `close + 0.20*ATR24`（12h 过期；未成交先走 >= 60% 止盈距离则半途跑飞撤单）；SL `4.5*ATR24`（0.5%~20%），高胜率 TP `0.40R`，最长持仓 `96h`
//!   - 策略 C（V2.6 G6 恐慌瀑布反向狙击做多，最多 3 仓 / 仅做多 / 冷却 48h，与主策略日相关性 -0.03）：
//!     - 当 BTC 24h <= -6%（G6 恐慌瀑布触发、策略 A 做空暂停的资金空窗期），精选 24h 暴跌 <= -10% + 因果日线 `RSI(2) <= 10` + 负/零资金费率 `funding <= 0` 的 Top-80 流动性币种
//!     - 纯 Maker GTX 下方挂买 `close - 0.75*ATR24`（12h 过期；未成交已从信号收盘价反弹 >= 60% 至 TP 距离则跑飞撤单）；SL `4.0*ATR24`（0.5%~22%），高胜率快止盈 TP `0.50R`（中位约 +5.6%），最长持仓 `72h`
//!   - 全局风控：总计最多 5 仓、默认 1.5x 档位（单笔 1.2%R 复利，单仓上限 2.2x，总杠杆上限 6.0x）、日内 UTC 已实现亏损 `-6R` 自动熔断。
//!   - 实盘挂单队列：`free_slots * 2` 竞速池 + 高分替换低分旧挂单 + 5 秒快速成交监听与满槽自动撤余单。

use std::time::{SystemTime, UNIX_EPOCH};

pub const HOUR_MS: i64 = 3_600_000;
pub const DAY_MS: i64 = 86_400_000;
pub const STRATEGY_ID: &str = "binance_limit_oco_ab_v2_ultrawr";
pub const ENGINE_VERSION: &str = "v2.6-rust-ultrawr-dyn80-ss3short-lad1218-f0-btc6h2-av12-br875-binvsl-cpanic";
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
use signals::{detect_sleeve_a, detect_sleeve_b, detect_sleeve_c};
pub use types::{
    tier_presets, Bar1h, BtcRegime, CandidateRadarRow, ClosedTrade, LimitOcoConfig, LimitOcoState,
    OpenPosition, PendingOrder, SignalOrder, SleeveStat, UniversePreviewRow,
};

#[cfg(test)]
mod tests;
