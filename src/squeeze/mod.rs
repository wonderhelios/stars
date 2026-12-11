//! 独立影子策略：负费率轧空突破做多（Line A · Short-Squeeze Breakout Long）。
//!
//! 与主策略 Limit-OCO V2.2 账本、配置、定时任务与冷却完全隔离（不共享单向持仓账户，零串仓阻塞）：
//!   - 标的池：币安 USD-M 纯加密永续（严格剔除 BTC/ETH、大宗商品、美股代币与稳定币），
//!     按 7 日日均成交额动态取 Top-80（>= $15M，可配 Top-150 / $3M）
//!   - 信号条件（1h 整点收盘严格因果）：
//!     1) 新突破 7 日（168h）高点：`close > prev_hi168 && prev_close <= prev_hi168`
//!     2) 放量确认：`bar_qv >= 2.0 * avg_qv24[idx-1]`
//!     3) 趋势过滤：`close > EMA168`
//!     4) 负资金费率：`latest_settled_funding <= -0.75bp`（严格 `< bar_close`）
//!     5) 仅正常 8h 结算周期标的（剔除已被币安调短至 4h/2h/1h 的末期爆拉币）
//!   - 出场与风控（单笔默认 0.5%R，最多 3 仓，单仓 1.0x / 总杠杆 2.5x，72h 单币冷却）：
//!     - 初始硬止损：`3.0 * ATR24`（1%~22%）
//!     - 趋势移动出场：持仓 >= 6h 后 1h 收盘跌破 `EMA24` 平仓，最长持仓 `168h`
//!     - 严格整点对齐资金费计提（杜绝毫秒抖动与止损当根误计）

mod engine;
mod feed;
mod live_exec;
pub(crate) mod types;

pub use feed::step_once_with_peer_lock;
pub use live_exec::flatten_all_live;
pub use types::{squeeze_tier_presets, SqueezeConfig, SqueezeState};

pub const SQUEEZE_STRATEGY_ID: &str = "binance_neg_funding_squeeze_long_shadow";
pub const SQUEEZE_VERSION: &str = "v1.1-rust-squeeze-dual-starsq-mutex";

#[cfg(test)]
mod tests;
