//! Configuration, risk tier presets, and state models for Limit-OCO V2.

use super::{now_ms, utc_day_str, ENGINE_VERSION, HOUR_MS, STRATEGY_ID};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

// ---------------------------------------------------------------------------
// 配置与风险档位
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RiskTierPreset {
    pub id: String,
    pub label: String,
    pub risk_per_trade: f64,
    pub max_pos_lev: f64,
    pub max_total_gross_lev: f64,
    pub bt_ann_pct: f64,
    #[serde(alias = "bt_ret_23m_pct")]
    pub bt_ret_35m_pct: f64,
    pub bt_max_dd_pct: f64,
    pub bt_worst_day_pct: f64,
    pub bt_sharpe: f64,
    /// V3.1 分策略独立 1R（None = 沿用 risk_per_trade）。
    #[serde(default)]
    pub a_risk_per_trade: Option<f64>,
    #[serde(default)]
    pub b_risk_per_trade: Option<f64>,
    #[serde(default)]
    pub c_risk_per_trade: Option<f64>,
    /// 策略 D 风险与杠杆（None = 预设不改动 D）。
    #[serde(default)]
    pub d_risk_per_trade: Option<f64>,
    #[serde(default)]
    pub d_max_pos_lev: Option<f64>,
    #[serde(default)]
    pub d_max_gross_lev: Option<f64>,
}

pub fn tier_presets() -> Vec<RiskTierPreset> {
    vec![
        RiskTierPreset {
            id: "1.0x".into(),
            label: "1.0x 稳健基线".into(),
            risk_per_trade: 0.008,
            max_pos_lev: 1.5,
            max_total_gross_lev: 4.5,
            bt_ann_pct: 80.2,
            bt_ret_35m_pct: 428.4,
            bt_max_dd_pct: 15.5,
            bt_worst_day_pct: -5.1,
            bt_sharpe: 2.03,
            a_risk_per_trade: None, b_risk_per_trade: None, c_risk_per_trade: None,
            d_risk_per_trade: None, d_max_pos_lev: None, d_max_gross_lev: None,
        },
        RiskTierPreset {
            id: "1.5x".into(),
            label: "1.5x 甜点默认".into(),
            risk_per_trade: 0.012,
            max_pos_lev: 2.2,
            max_total_gross_lev: 6.0,
            bt_ann_pct: 134.6,
            bt_ret_35m_pct: 1015.0,
            bt_max_dd_pct: 22.4,
            bt_worst_day_pct: -7.6,
            bt_sharpe: 2.04,
            a_risk_per_trade: None, b_risk_per_trade: None, c_risk_per_trade: None,
            d_risk_per_trade: None, d_max_pos_lev: None, d_max_gross_lev: None,
        },
        RiskTierPreset {
            id: "2.0x".into(),
            label: "2.0x 进取翻倍".into(),
            risk_per_trade: 0.016,
            max_pos_lev: 3.0,
            max_total_gross_lev: 8.0,
            bt_ann_pct: 175.0,
            bt_ret_35m_pct: 1641.1,
            bt_max_dd_pct: 29.0,
            bt_worst_day_pct: -10.1,
            bt_sharpe: 1.93,
            a_risk_per_trade: None, b_risk_per_trade: None, c_risk_per_trade: None,
            d_risk_per_trade: None, d_max_pos_lev: None, d_max_gross_lev: None,
        },
        RiskTierPreset {
            id: "2.5x".into(),
            label: "2.5x 高波激进".into(),
            risk_per_trade: 0.020,
            max_pos_lev: 3.5,
            max_total_gross_lev: 9.0,
            bt_ann_pct: 236.3,
            bt_ret_35m_pct: 2973.7,
            bt_max_dd_pct: 35.1,
            bt_worst_day_pct: -12.5,
            bt_sharpe: 1.93,
            a_risk_per_trade: None, b_risk_per_trade: None, c_risk_per_trade: None,
            d_risk_per_trade: None, d_max_pos_lev: None, d_max_gross_lev: None,
        },
        // V3.2 跨袖再平衡预设（35m 严格因果回测 Stress 口径，verify_dir2_final.py 含 B 6h-OI 缩半仓 + D OI/Vol≥0.12）
        smooth_preset("smooth", "旗舰慢涨 A0.6/B0.8/C1.0/D0.6", [0.006, 0.008, 0.010, 0.006], 1.88, 5.0, 1.0, 2.5, 122.6, 862.4, 9.56, -3.56, 3.228),
        smooth_preset("smooth+", "稳健成长 A0.8/B1.0/C1.2/D0.8", [0.008, 0.010, 0.012, 0.008], 2.25, 6.0, 1.2, 2.8, 179.6, 1733.7, 12.64, -4.54, 3.185),
        smooth_preset("rp24", "风险平价 A0.35/B0.9/C1.35/D0.6", [0.0035, 0.009, 0.0135, 0.006], 2.53, 6.75, 1.0, 2.5, 93.2, 544.0, 10.7, -3.2, 3.032),
    ]
}

#[allow(clippy::too_many_arguments)]
fn smooth_preset(id: &str, label: &str, r: [f64; 4], mpl: f64, mgl: f64, dmpl: f64, dmgl: f64, ann: f64, ret: f64, dd: f64, wd: f64, sh: f64) -> RiskTierPreset {
    RiskTierPreset {
        id: id.into(),
        label: label.into(),
        risk_per_trade: r[0],
        max_pos_lev: mpl,
        max_total_gross_lev: mgl,
        bt_ann_pct: ann,
        bt_ret_35m_pct: ret,
        bt_max_dd_pct: dd,
        bt_worst_day_pct: wd,
        bt_sharpe: sh,
        a_risk_per_trade: Some(r[0]),
        b_risk_per_trade: Some(r[1]),
        c_risk_per_trade: Some(r[2]),
        d_risk_per_trade: Some(r[3]),
        d_max_pos_lev: Some(dmpl),
        d_max_gross_lev: Some(dmgl),
    }
}

fn d_mode() -> String { "shadow".into() }
fn d_margin_mode() -> String { "全仓 · 单向".into() }
fn d_capital() -> f64 { 10_000.0 }
fn d_tier() -> String { "1.0x".into() }
fn d_rpt() -> f64 { 0.008 }
fn d_max_pos_lev() -> f64 { 1.5 }
fn d_max_gross_lev() -> f64 { 4.5 }
fn d_true() -> bool { true }
fn d_max_total_pos() -> usize { 5 }
fn d_a_max_pos() -> usize { 3 }
fn d_a_max_ss() -> usize { 2 }
fn d_a_max_ss_short() -> usize { 3 }
fn d_a_tp1_rr() -> f64 { 1.2 }
fn d_a_tp2_rr() -> f64 { 1.8 }
fn d_a_tp1_frac() -> f64 { 0.50 }
fn d_b_max_pos() -> usize { 2 }
fn d_b_max_ss() -> usize { 2 }
fn d_c_max_pos() -> usize { 3 }
fn d_c_coin_drop24() -> f64 { 0.10 }
fn d_c_rsi2_max() -> f64 { 10.0 }
fn d_c_limit_atr() -> f64 { 0.75 }
fn d_c_sl_atr() -> f64 { 4.0 }
fn d_c_tp_rr() -> f64 { 0.50 }
fn d_c_max_sl() -> f64 { 0.22 }
fn d_c_pend_runaway_frac() -> f64 { 0.60 }
fn d_c_cooldown() -> i64 { 48 }
fn d_d_max_pos() -> usize { 2 }
fn d_d_rpt() -> f64 { 0.005 }
fn d_d_max_pos_lev() -> f64 { 1.0 }
fn d_d_max_gross_lev() -> f64 { 2.5 }
fn d_d_top_n() -> usize { 150 }
fn d_d_min_vol() -> f64 { 3_000_000.0 }
fn d_d_vol_mult() -> f64 { 2.0 }
fn d_d_max_fr_bp() -> f64 { -0.75 }
fn d_d_sl_atr() -> f64 { 3.0 }
fn d_d_min_sl() -> f64 { 0.01 }
fn d_d_max_sl() -> f64 { 0.22 }
fn d_d_ema_exit() -> usize { 18 }
fn d_d_ema_min_hold() -> usize { 6 }
fn d_d_max_hold() -> usize { 168 }
fn d_d_cooldown() -> i64 { 72 }
fn d_min_sl() -> f64 { 0.005 }
fn d_max_sl() -> f64 { 0.14 }
fn d_b_max_sl() -> f64 { 0.20 }
fn d_cooldown() -> i64 { 72 }
fn d_daily_loss_r() -> f64 { 6.0 }
fn d_btc_crash_guard_pct() -> f64 { 0.06 }
fn d_b_btc_surge_guard_pct() -> f64 { 0.02 }
fn d_a_vol_mult() -> f64 { 1.20 }
fn d_b_rsi2_min() -> f64 { 87.5 }
fn d_b_inv_sl_ref() -> f64 { 0.09 }
fn d_b_oi_surge_chg6() -> f64 { 0.010 }
fn d_b_oi_surge_mult() -> f64 { 0.50 }
fn d_d_min_oi_to_vol24() -> f64 { 0.12 }
fn d_one() -> f64 { 1.0 }
fn d_b_pend_runaway_frac() -> f64 { 0.60 }
fn d_top_n() -> usize { 80 }
fn d_min_vol() -> f64 { 15_000_000.0 }
fn d_split_jump() -> f64 { 0.35 }
fn d_split_hours() -> usize { 72 }
fn d_entry_pen() -> f64 { 0.0005 }
fn d_tp_pen() -> f64 { 0.0002 }
fn d_maker_fee() -> f64 { 0.0002 }
fn d_sl_cost() -> f64 { 0.0010 }
fn d_time_cost() -> f64 { 0.0008 }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LimitOcoConfig {
    /// Execution mode: `"shadow"` (paper ledger) or `"live"` (real Binance USD-M Futures orders).
    #[serde(default = "d_mode")]
    pub mode: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default = "d_capital")]
    pub capital: f64,
    #[serde(default = "d_tier")]
    pub risk_tier: String,
    #[serde(default = "d_rpt")]
    pub risk_per_trade: f64,
    /// V3.1 策略 A/B/C 独立单笔风险（None = 沿用 risk_per_trade，旧 JSON 零中断）。
    #[serde(default)]
    pub a_risk_per_trade: Option<f64>,
    #[serde(default)]
    pub b_risk_per_trade: Option<f64>,
    #[serde(default)]
    pub c_risk_per_trade: Option<f64>,
    #[serde(default = "d_max_pos_lev")]
    pub max_pos_lev: f64,
    #[serde(default = "d_max_gross_lev")]
    pub max_total_gross_lev: f64,
    #[serde(default = "d_true")]
    pub compounding: bool,
    #[serde(default = "d_max_total_pos")]
    pub max_total_positions: usize,
    #[serde(default = "d_a_max_pos")]
    pub sleeve_a_max_pos: usize,
    /// Sleeve A 做多同向上限（默认 2，兼容旧 JSON 字段名）。
    #[serde(default = "d_a_max_ss")]
    pub sleeve_a_max_same_side: usize,
    /// Sleeve A 做空同向上限（V2.3 在 G6 防地板追空兜底下默认 3，激活原第 3 个死槽）。
    #[serde(default = "d_a_max_ss_short")]
    pub sleeve_a_max_same_side_short: usize,
    /// Sleeve A 纯 Maker 两段阶梯止盈：第一段止盈 R 倍数（默认 1.2R）。
    #[serde(default = "d_a_tp1_rr")]
    pub a_tp1_rr: f64,
    /// Sleeve A 纯 Maker 两段阶梯止盈：第二段止盈 R 倍数（默认 1.8R；若 <= a_tp1_rr 则退化为单段止盈）。
    #[serde(default = "d_a_tp2_rr")]
    pub a_tp2_rr: f64,
    /// Sleeve A 第一段止盈仓位比例（默认 0.50 即 50% @ TP1 + 50% @ TP2）。
    #[serde(default = "d_a_tp1_frac")]
    pub a_tp1_frac: f64,
    #[serde(default = "d_b_max_pos")]
    pub sleeve_b_max_pos: usize,
    #[serde(default = "d_b_max_ss")]
    pub sleeve_b_max_same_side: usize,
    /// 策略 C（V2.6 G6 恐慌瀑布狙击多）最大并发槽位（默认 3）。
    #[serde(default = "d_c_max_pos")]
    pub sleeve_c_max_pos: usize,
    /// 策略 C 个币 24h 最小跌幅阈值（默认 0.10 即 <= -10%）。
    #[serde(default = "d_c_coin_drop24")]
    pub c_coin_drop24_pct: f64,
    /// 策略 C 因果日线 RSI(2) 上限（默认 10.0；设为 100 关闭 RSI 过滤）。
    #[serde(default = "d_c_rsi2_max")]
    pub c_rsi2_max: f64,
    /// 策略 C 被动限价挂买距离（默认 0.75 ATR，挂在信号收盘价下方）。
    #[serde(default = "d_c_limit_atr")]
    pub c_limit_atr: f64,
    /// 策略 C 宽止损倍数（默认 4.0 ATR）。
    #[serde(default = "d_c_sl_atr")]
    pub c_sl_atr: f64,
    /// 策略 C 止盈 R 倍数（默认 0.50R，对应恐慌期约 +5.6% 反弹）。
    #[serde(default = "d_c_tp_rr")]
    pub c_tp_rr: f64,
    /// 策略 C 专属最大止损比例上限（默认 22%）。
    #[serde(default = "d_c_max_sl")]
    pub c_max_sl_pct: f64,
    /// 策略 C 挂单跑飞撤单比例（从信号收盘价向 TP 反弹比例，默认 0.60）。
    #[serde(default = "d_c_pend_runaway_frac")]
    pub c_pend_runaway_frac: f64,
    /// 策略 C 单币平仓冷却小时数（默认 48h）。
    #[serde(default = "d_c_cooldown")]
    pub c_cooldown_hours: i64,
    /// 策略 D（V3.0 负费率轧空突破做多）独立并发槽位上限（默认 2，不挤占 A/B/C 的 5 仓）。
    #[serde(default = "d_d_max_pos")]
    pub sleeve_d_max_pos: usize,
    /// 策略 D 独立单笔风险比例（默认 0.005 即 0.5%R，不随主策略风险档位放大）。
    #[serde(default = "d_d_rpt")]
    pub d_risk_per_trade: f64,
    /// 策略 D 单仓杠杆上限（默认 1.0x）。
    #[serde(default = "d_d_max_pos_lev")]
    pub d_max_pos_lev: f64,
    /// 策略 D 独立总杠杆上限（默认 2.5x）。
    #[serde(default = "d_d_max_gross_lev")]
    pub d_max_gross_lev: f64,
    /// 策略 D 纯加密流动性池 Top-N（默认 150，剔除 BTC/ETH/大宗/美股）。
    #[serde(default = "d_d_top_n")]
    pub d_top_n_liquid: usize,
    /// 策略 D 7d 日均成交额下限（默认 $3M）。
    #[serde(default = "d_d_min_vol")]
    pub d_min_daily_vol_usd: f64,
    /// 策略 D 7d 突破放量倍数下限（默认 2.0x）。
    #[serde(default = "d_d_vol_mult")]
    pub d_vol_mult: f64,
    /// 策略 D 最大负资金费率阈值（默认 -0.75bp，即 <= -0.75bp）。
    #[serde(default = "d_d_max_fr_bp")]
    pub d_max_funding_bp: f64,
    /// 策略 D 仅允许正常 8h 资金费结算周期（默认 true，过滤 1h/2h/4h 末期爆拉币）。
    #[serde(default = "d_true")]
    pub d_only_8h_funding: bool,
    /// 策略 D 初始硬止损倍数（默认 3.0 ATR24）。
    #[serde(default = "d_d_sl_atr")]
    pub d_sl_atr: f64,
    /// 策略 D 最小止损比例（默认 1%）。
    #[serde(default = "d_d_min_sl")]
    pub d_min_sl_pct: f64,
    /// 策略 D 最大止损比例（默认 22%）。
    #[serde(default = "d_d_max_sl")]
    pub d_max_sl_pct: f64,
    /// 策略 D 移动离场均线周期（默认 EMA18，35m 回测与主策略组合夏普 3.19）。
    #[serde(default = "d_d_ema_exit")]
    pub d_ema_exit_period: usize,
    /// 策略 D 启用 EMA 离场的最小持仓小时数（默认 6h）。
    #[serde(default = "d_d_ema_min_hold")]
    pub d_ema_min_hold: usize,
    /// 策略 D 最长持仓小时数（默认 168h）。
    #[serde(default = "d_d_max_hold")]
    pub d_max_hold_hours: usize,
    /// 策略 D 单币平仓冷却小时数（默认 72h）。
    #[serde(default = "d_d_cooldown")]
    pub d_cooldown_hours: i64,
    #[serde(default = "d_min_sl")]
    pub min_sl_pct: f64,
    #[serde(default = "d_max_sl")]
    pub max_sl_pct: f64,
    /// Sleeve B 专属最大止损比例上限（V2.2 宽止损 4.5 ATR 默认 20%；Sleeve A 仍使用 `max_sl_pct = 14%`）。
    #[serde(default = "d_b_max_sl")]
    pub b_max_sl_pct: f64,
    #[serde(default = "d_cooldown")]
    pub cooldown_hours: i64,
    #[serde(default = "d_daily_loss_r")]
    pub daily_loss_limit_r: f64,
    /// BTC 24h 暴跌防地板追空守卫阈值（默认 0.06 即 -6%；设为 0 关闭）。
    #[serde(default = "d_btc_crash_guard_pct")]
    pub btc_crash_guard_pct: f64,
    /// 策略 B 防 BTC 6h 急拉逼空守卫阈值（V2.4 默认 0.02 即 +2.0%；设为 0 关闭）。
    #[serde(default = "d_b_btc_surge_guard_pct")]
    pub b_btc_surge_guard_pct: f64,
    /// 策略 A 突破量能倍数下限（V2.5 M2_D_C3 默认 1.20x，宽高原中心 1.05..1.25）。
    #[serde(default = "d_a_vol_mult")]
    pub a_vol_mult: f64,
    /// 策略 B 因果日线 RSI(2) 下限（V2.5 M2_D_C3 默认 87.5）。
    #[serde(default = "d_b_rsi2_min")]
    pub b_rsi2_min: f64,
    /// 策略 B 连续反比波动率仓位基准 SL 比例（V2.5 M2_D_C3 默认 0.09，权重 `clip(ref / SL%, 0.50, 1.25)`；设为 0 关闭）。
    #[serde(default = "d_b_inv_sl_ref")]
    pub b_inv_sl_ref: f64,
    /// 策略 B 近 6h 币本位持仓量 (OI) 暴增阈值（V3.2 默认 0.010 即 +1.0%；超出则按 `b_oi_surge_risk_mult` 缩仓；设为 0 关闭）。
    #[serde(default = "d_b_oi_surge_chg6")]
    pub b_oi_surge_chg6_pct: f64,
    /// 策略 B 触发 6h OI 暴增时的风险缩放倍数（V3.2 默认 0.50x）。
    #[serde(default = "d_b_oi_surge_mult")]
    pub b_oi_surge_risk_mult: f64,
    /// 策略 D 最小存量持仓杠杆密度（OI市值 / 24h成交额，V3.2 默认 0.12，过滤低 OI 伪突破；设为 0 关闭）。
    #[serde(default = "d_d_min_oi_to_vol24")]
    pub d_min_oi_to_vol24: f64,
    /// Sleeve B 挂单半途跑飞撤单阈值（占 TP 距离比例，默认 0.60；Sleeve A 固定 1.0）。
    #[serde(default = "d_b_pend_runaway_frac")]
    pub b_pend_runaway_frac: f64,
    #[serde(default = "d_top_n")]
    pub top_n_liquid: usize,
    #[serde(default = "d_min_vol")]
    pub min_daily_vol_usd: f64,
    #[serde(default = "d_split_jump")]
    pub split_jump_pct: f64,
    #[serde(default = "d_split_hours")]
    pub split_block_hours: usize,
    #[serde(default = "d_true")]
    pub enabled_a: bool,
    #[serde(default = "d_true")]
    pub enabled_b: bool,
    #[serde(default = "d_true")]
    pub enabled_c: bool,
    #[serde(default = "d_true")]
    pub enabled_d: bool,
    #[serde(default = "d_entry_pen")]
    pub entry_pen: f64,
    #[serde(default = "d_tp_pen")]
    pub tp_pen: f64,
    #[serde(default = "d_maker_fee")]
    pub maker_fee: f64,
    #[serde(default = "d_sl_cost")]
    pub sl_cost: f64,
    #[serde(default = "d_time_cost")]
    pub time_exit_cost: f64,
    #[serde(default)]
    pub proxy_url: String,
}

impl Default for LimitOcoConfig {
    fn default() -> Self {
        Self {
            mode: d_mode(),
            running: false,
            capital: d_capital(),
            risk_tier: d_tier(),
            risk_per_trade: d_rpt(),
            a_risk_per_trade: None,
            b_risk_per_trade: None,
            c_risk_per_trade: None,
            max_pos_lev: d_max_pos_lev(),
            max_total_gross_lev: d_max_gross_lev(),
            compounding: true,
            max_total_positions: d_max_total_pos(),
            sleeve_a_max_pos: d_a_max_pos(),
            sleeve_a_max_same_side: d_a_max_ss(),
            sleeve_a_max_same_side_short: d_a_max_ss_short(),
            a_tp1_rr: d_a_tp1_rr(),
            a_tp2_rr: d_a_tp2_rr(),
            a_tp1_frac: d_a_tp1_frac(),
            sleeve_b_max_pos: d_b_max_pos(),
            sleeve_b_max_same_side: d_b_max_ss(),
            sleeve_c_max_pos: d_c_max_pos(),
            c_coin_drop24_pct: d_c_coin_drop24(),
            c_rsi2_max: d_c_rsi2_max(),
            c_limit_atr: d_c_limit_atr(),
            c_sl_atr: d_c_sl_atr(),
            c_tp_rr: d_c_tp_rr(),
            c_max_sl_pct: d_c_max_sl(),
            c_pend_runaway_frac: d_c_pend_runaway_frac(),
            c_cooldown_hours: d_c_cooldown(),
            sleeve_d_max_pos: d_d_max_pos(),
            d_risk_per_trade: d_d_rpt(),
            d_max_pos_lev: d_d_max_pos_lev(),
            d_max_gross_lev: d_d_max_gross_lev(),
            d_top_n_liquid: d_d_top_n(),
            d_min_daily_vol_usd: d_d_min_vol(),
            d_vol_mult: d_d_vol_mult(),
            d_max_funding_bp: d_d_max_fr_bp(),
            d_only_8h_funding: true,
            d_sl_atr: d_d_sl_atr(),
            d_min_sl_pct: d_d_min_sl(),
            d_max_sl_pct: d_d_max_sl(),
            d_ema_exit_period: d_d_ema_exit(),
            d_ema_min_hold: d_d_ema_min_hold(),
            d_max_hold_hours: d_d_max_hold(),
            d_cooldown_hours: d_d_cooldown(),
            min_sl_pct: d_min_sl(),
            max_sl_pct: d_max_sl(),
            b_max_sl_pct: d_b_max_sl(),
            cooldown_hours: d_cooldown(),
            daily_loss_limit_r: d_daily_loss_r(),
            btc_crash_guard_pct: d_btc_crash_guard_pct(),
            b_btc_surge_guard_pct: d_b_btc_surge_guard_pct(),
            a_vol_mult: d_a_vol_mult(),
            b_rsi2_min: d_b_rsi2_min(),
            b_inv_sl_ref: d_b_inv_sl_ref(),
            b_oi_surge_chg6_pct: d_b_oi_surge_chg6(),
            b_oi_surge_risk_mult: d_b_oi_surge_mult(),
            d_min_oi_to_vol24: d_d_min_oi_to_vol24(),
            b_pend_runaway_frac: d_b_pend_runaway_frac(),
            top_n_liquid: d_top_n(),
            min_daily_vol_usd: d_min_vol(),
            split_jump_pct: d_split_jump(),
            split_block_hours: d_split_hours(),
            enabled_a: true,
            enabled_b: true,
            enabled_c: true,
            enabled_d: true,
            entry_pen: d_entry_pen(),
            tp_pen: d_tp_pen(),
            maker_fee: d_maker_fee(),
            sl_cost: d_sl_cost(),
            time_exit_cost: d_time_cost(),
            proxy_url: String::new(),
        }
    }
}

impl LimitOcoConfig {
    pub fn max_pos_for(&self, sleeve: &str) -> usize {
        match sleeve {
            "A" => self.sleeve_a_max_pos,
            "C" => self.sleeve_c_max_pos,
            "D" => self.sleeve_d_max_pos,
            _ => self.sleeve_b_max_pos,
        }
    }

    pub fn cooldown_hours_for(&self, sleeve: &str) -> i64 {
        match sleeve {
            "C" => self.c_cooldown_hours,
            "D" => self.d_cooldown_hours,
            _ => self.cooldown_hours,
        }
    }

    pub fn max_sl_pct_for(&self, sleeve: &str) -> f64 {
        match sleeve {
            "B" => self.b_max_sl_pct,
            "C" => self.c_max_sl_pct,
            "D" => self.d_max_sl_pct,
            _ => self.max_sl_pct,
        }
    }

    pub fn max_same_side_for(&self, sleeve: &str, side: i8) -> usize {
        match sleeve {
            "A" => {
                if side == -1 {
                    self.sleeve_a_max_same_side_short
                } else {
                    self.sleeve_a_max_same_side
                }
            }
            "C" => self.sleeve_c_max_pos,
            "D" => self.sleeve_d_max_pos,
            _ => self.sleeve_b_max_same_side,
        }
    }

    pub fn a_has_ladder(&self) -> bool {
        self.a_tp2_rr > self.a_tp1_rr + 1e-6 && self.a_tp1_frac > 0.05 && self.a_tp1_frac < 0.95
    }

    /// 策略 B 连续反比波动率风险权重（V2.5 `M2_D_C3`：`clip(b_inv_sl_ref / max(sl_dist, 0.01), 0.50, 1.25)`）。
    /// 策略 A 或 `b_inv_sl_ref <= 0` 时固定返回 `1.0`。
    pub fn risk_scale_for(&self, sleeve: &str, sl_dist: f64) -> f64 {
        if sleeve == "B" && self.b_inv_sl_ref > 0.0 {
            (self.b_inv_sl_ref / sl_dist.max(0.01)).clamp(0.50, 1.25)
        } else {
            1.0
        }
    }

    /// V3.1 分策略单笔风险比例：A/B/C 未单独设置时回落到 `risk_per_trade`，D 独立。
    pub fn risk_per_trade_for(&self, sleeve: &str) -> f64 {
        match sleeve {
            "A" => self.a_risk_per_trade.unwrap_or(self.risk_per_trade),
            "B" => self.b_risk_per_trade.unwrap_or(self.risk_per_trade),
            "C" => self.c_risk_per_trade.unwrap_or(self.risk_per_trade),
            "D" => self.d_risk_per_trade,
            _ => self.risk_per_trade,
        }
    }

    pub fn apply_tier_preset(&mut self, tier: &str) {
        let t = tier.trim();
        if let Some(p) = tier_presets().into_iter().find(|x| x.id == t) {
            self.risk_tier = p.id;
            self.risk_per_trade = p.risk_per_trade;
            self.max_pos_lev = p.max_pos_lev;
            self.max_total_gross_lev = p.max_total_gross_lev;
            self.a_risk_per_trade = p.a_risk_per_trade;
            self.b_risk_per_trade = p.b_risk_per_trade;
            self.c_risk_per_trade = p.c_risk_per_trade;
            if let Some(v) = p.d_risk_per_trade { self.d_risk_per_trade = v; }
            if let Some(v) = p.d_max_pos_lev { self.d_max_pos_lev = v; }
            if let Some(v) = p.d_max_gross_lev { self.d_max_gross_lev = v; }
        } else if t == "custom" {
            self.risk_tier = "custom".into();
        }
    }

    pub fn sanitize(&mut self) {
        self.mode = if self.mode.trim().eq_ignore_ascii_case("live") {
            "live".into()
        } else {
            "shadow".into()
        };
        if !self.capital.is_finite() || self.capital <= 0.0 {
            self.capital = d_capital();
        }
        self.capital = self.capital.clamp(100.0, 100_000_000.0);
        if !self.risk_per_trade.is_finite() {
            self.risk_per_trade = d_rpt();
        }
        self.risk_per_trade = self.risk_per_trade.clamp(0.002, 0.05);
        for f in [&mut self.a_risk_per_trade, &mut self.b_risk_per_trade, &mut self.c_risk_per_trade] {
            *f = match *f {
                Some(v) if v.is_finite() && v > 0.0 => Some(v.clamp(0.001, 0.05)),
                _ => None,
            };
        }
        if !self.max_pos_lev.is_finite() {
            self.max_pos_lev = d_max_pos_lev();
        }
        self.max_pos_lev = self.max_pos_lev.clamp(0.5, 10.0);
        if !self.max_total_gross_lev.is_finite() {
            self.max_total_gross_lev = d_max_gross_lev();
        }
        self.max_total_gross_lev = self.max_total_gross_lev.clamp(1.0, 20.0);
        self.max_total_positions = self.max_total_positions.clamp(1, 12);
        self.sleeve_a_max_pos = self.sleeve_a_max_pos.clamp(1, 8);
        self.sleeve_a_max_same_side = self.sleeve_a_max_same_side.clamp(1, 6);
        self.sleeve_a_max_same_side_short = self.sleeve_a_max_same_side_short.clamp(1, 6);
        if !self.a_tp1_rr.is_finite() || self.a_tp1_rr <= 0.0 {
            self.a_tp1_rr = d_a_tp1_rr();
        }
        self.a_tp1_rr = self.a_tp1_rr.clamp(0.4, 5.0);
        if !self.a_tp2_rr.is_finite() || self.a_tp2_rr < 0.0 {
            self.a_tp2_rr = d_a_tp2_rr();
        }
        self.a_tp2_rr = self.a_tp2_rr.clamp(0.0, 8.0);
        if !self.a_tp1_frac.is_finite() || self.a_tp1_frac <= 0.0 {
            self.a_tp1_frac = d_a_tp1_frac();
        }
        self.a_tp1_frac = self.a_tp1_frac.clamp(0.10, 1.0);
        self.sleeve_b_max_pos = self.sleeve_b_max_pos.clamp(1, 8);
        self.sleeve_b_max_same_side = self.sleeve_b_max_same_side.clamp(1, 6);
        self.sleeve_c_max_pos = self.sleeve_c_max_pos.clamp(1, 6);
        if !self.c_coin_drop24_pct.is_finite() || self.c_coin_drop24_pct <= 0.0 {
            self.c_coin_drop24_pct = d_c_coin_drop24();
        }
        self.c_coin_drop24_pct = self.c_coin_drop24_pct.clamp(0.03, 0.40);
        if !self.c_rsi2_max.is_finite() || self.c_rsi2_max <= 0.0 {
            self.c_rsi2_max = d_c_rsi2_max();
        }
        self.c_rsi2_max = self.c_rsi2_max.clamp(1.0, 100.0);
        if !self.c_limit_atr.is_finite() || self.c_limit_atr <= 0.0 {
            self.c_limit_atr = d_c_limit_atr();
        }
        self.c_limit_atr = self.c_limit_atr.clamp(0.10, 2.50);
        if !self.c_sl_atr.is_finite() || self.c_sl_atr <= 0.0 {
            self.c_sl_atr = d_c_sl_atr();
        }
        self.c_sl_atr = self.c_sl_atr.clamp(2.0, 8.0);
        if !self.c_tp_rr.is_finite() || self.c_tp_rr <= 0.0 {
            self.c_tp_rr = d_c_tp_rr();
        }
        self.c_tp_rr = self.c_tp_rr.clamp(0.25, 3.0);
        if !self.c_max_sl_pct.is_finite() || self.c_max_sl_pct <= 0.0 {
            self.c_max_sl_pct = d_c_max_sl();
        }
        self.c_max_sl_pct = self.c_max_sl_pct.clamp(0.06, 0.35);
        if !self.c_pend_runaway_frac.is_finite() || self.c_pend_runaway_frac <= 0.0 {
            self.c_pend_runaway_frac = d_c_pend_runaway_frac();
        }
        self.c_pend_runaway_frac = self.c_pend_runaway_frac.clamp(0.10, 1.0);
        self.c_cooldown_hours = self.c_cooldown_hours.clamp(0, 240);
        self.sleeve_d_max_pos = self.sleeve_d_max_pos.clamp(1, 6);
        if !self.d_risk_per_trade.is_finite() || self.d_risk_per_trade <= 0.0 {
            self.d_risk_per_trade = d_d_rpt();
        }
        self.d_risk_per_trade = self.d_risk_per_trade.clamp(0.001, 0.03);
        if !self.d_max_pos_lev.is_finite() || self.d_max_pos_lev <= 0.0 {
            self.d_max_pos_lev = d_d_max_pos_lev();
        }
        self.d_max_pos_lev = self.d_max_pos_lev.clamp(0.3, 5.0);
        if !self.d_max_gross_lev.is_finite() || self.d_max_gross_lev <= 0.0 {
            self.d_max_gross_lev = d_d_max_gross_lev();
        }
        self.d_max_gross_lev = self.d_max_gross_lev.clamp(0.5, 10.0);
        self.d_top_n_liquid = self.d_top_n_liquid.clamp(20, 200);
        if !self.d_min_daily_vol_usd.is_finite() || self.d_min_daily_vol_usd <= 0.0 {
            self.d_min_daily_vol_usd = d_d_min_vol();
        }
        self.d_min_daily_vol_usd = self.d_min_daily_vol_usd.clamp(500_000.0, 100_000_000.0);
        if !self.d_vol_mult.is_finite() || self.d_vol_mult <= 0.0 {
            self.d_vol_mult = d_d_vol_mult();
        }
        self.d_vol_mult = self.d_vol_mult.clamp(1.0, 10.0);
        if !self.d_max_funding_bp.is_finite() {
            self.d_max_funding_bp = d_d_max_fr_bp();
        }
        self.d_max_funding_bp = self.d_max_funding_bp.clamp(-50.0, 5.0);
        if !self.d_sl_atr.is_finite() || self.d_sl_atr <= 0.0 {
            self.d_sl_atr = d_d_sl_atr();
        }
        self.d_sl_atr = self.d_sl_atr.clamp(1.5, 6.0);
        if !self.d_min_sl_pct.is_finite() || self.d_min_sl_pct <= 0.0 {
            self.d_min_sl_pct = d_d_min_sl();
        }
        self.d_min_sl_pct = self.d_min_sl_pct.clamp(0.003, 0.05);
        if !self.d_max_sl_pct.is_finite() || self.d_max_sl_pct <= 0.0 {
            self.d_max_sl_pct = d_d_max_sl();
        }
        self.d_max_sl_pct = self.d_max_sl_pct.clamp(self.d_min_sl_pct + 0.02, 0.35);
        if !self.b_oi_surge_chg6_pct.is_finite() || self.b_oi_surge_chg6_pct < 0.0 {
            self.b_oi_surge_chg6_pct = d_b_oi_surge_chg6();
        }
        self.b_oi_surge_chg6_pct = self.b_oi_surge_chg6_pct.clamp(0.0, 0.50);
        if !self.b_oi_surge_risk_mult.is_finite() || self.b_oi_surge_risk_mult <= 0.0 {
            self.b_oi_surge_risk_mult = d_b_oi_surge_mult();
        }
        self.b_oi_surge_risk_mult = self.b_oi_surge_risk_mult.clamp(0.10, 1.0);
        if !self.d_min_oi_to_vol24.is_finite() || self.d_min_oi_to_vol24 < 0.0 {
            self.d_min_oi_to_vol24 = d_d_min_oi_to_vol24();
        }
        self.d_min_oi_to_vol24 = self.d_min_oi_to_vol24.clamp(0.0, 2.0);
        self.d_ema_exit_period = self.d_ema_exit_period.clamp(8, 72);
        self.d_ema_min_hold = self.d_ema_min_hold.clamp(1, 48);
        self.d_max_hold_hours = self.d_max_hold_hours.clamp(24, 336);
        self.d_cooldown_hours = self.d_cooldown_hours.clamp(0, 240);
        self.min_sl_pct = self.min_sl_pct.clamp(0.002, 0.05);
        self.max_sl_pct = self.max_sl_pct.clamp(0.04, 0.25);
        if !self.b_max_sl_pct.is_finite() || self.b_max_sl_pct <= 0.0 {
            self.b_max_sl_pct = d_b_max_sl();
        }
        self.b_max_sl_pct = self.b_max_sl_pct.clamp(0.06, 0.30);
        if !self.btc_crash_guard_pct.is_finite() || self.btc_crash_guard_pct < 0.0 {
            self.btc_crash_guard_pct = d_btc_crash_guard_pct();
        }
        self.btc_crash_guard_pct = self.btc_crash_guard_pct.clamp(0.0, 0.50);
        if !self.b_btc_surge_guard_pct.is_finite() || self.b_btc_surge_guard_pct < 0.0 {
            self.b_btc_surge_guard_pct = d_b_btc_surge_guard_pct();
        }
        self.b_btc_surge_guard_pct = self.b_btc_surge_guard_pct.clamp(0.0, 0.30);
        if !self.a_vol_mult.is_finite() || self.a_vol_mult <= 0.0 {
            self.a_vol_mult = d_a_vol_mult();
        }
        self.a_vol_mult = self.a_vol_mult.clamp(0.5, 5.0);
        if !self.b_rsi2_min.is_finite() || self.b_rsi2_min <= 0.0 {
            self.b_rsi2_min = d_b_rsi2_min();
        }
        self.b_rsi2_min = self.b_rsi2_min.clamp(50.0, 99.0);
        if !self.b_inv_sl_ref.is_finite() || self.b_inv_sl_ref < 0.0 {
            self.b_inv_sl_ref = d_b_inv_sl_ref();
        }
        self.b_inv_sl_ref = self.b_inv_sl_ref.clamp(0.0, 0.30);
        self.cooldown_hours = self.cooldown_hours.clamp(0, 240);
        self.daily_loss_limit_r = self.daily_loss_limit_r.clamp(0.0, 20.0);
        if !self.b_pend_runaway_frac.is_finite() || self.b_pend_runaway_frac <= 0.0 {
            self.b_pend_runaway_frac = d_b_pend_runaway_frac();
        }
        self.b_pend_runaway_frac = self.b_pend_runaway_frac.clamp(0.10, 1.0);
        self.top_n_liquid = self.top_n_liquid.clamp(20, 150);
        self.min_daily_vol_usd = self.min_daily_vol_usd.clamp(1_000_000.0, 200_000_000.0);
        self.proxy_url = self.proxy_url.trim().to_string();
    }
}

// ---------------------------------------------------------------------------
// 核心数据模型
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bar1h {
    pub open_time_ms: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub quote_volume: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BtcRegime {
    pub bar_ts: i64,
    pub price: f64,
    pub ema168: f64,
    pub ema336: f64,
    pub bull_ok: bool,
    pub short_ok: bool,
    #[serde(default)]
    pub ret6h: f64,
    #[serde(default)]
    pub ret24h: f64,
    #[serde(default)]
    pub crash_guard_active: bool,
    #[serde(default)]
    pub b_surge_guard_active: bool,
    pub funding_rate: f64,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UniversePreviewRow {
    pub symbol: String,
    pub daily_qv7_m: f64,
    pub price: f64,
    pub ret24h: f64,
    pub funding_bp: f64,
    pub is_commodity: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CandidateRadarRow {
    pub sleeve: String,
    pub symbol: String,
    pub side: i8,
    pub price: f64,
    pub trigger_px: f64,
    pub gap_pct: f64,
    pub metric_label: String,
    pub funding_bp: f64,
    /// `"ready"` (all gates passed) | `"near"` (approaching trigger) | `"blocked"` (gated by risk/filter)
    pub status: String,
    pub blocker: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct UniverseInfo {
    pub total_perps: usize,
    pub excluded_stocks: usize,
    pub eligible_count: usize,
    pub liquid_count: usize,
    pub top80_preview: Vec<UniversePreviewRow>,
    #[serde(default)]
    pub radar: Vec<CandidateRadarRow>,
    #[serde(default)]
    pub radar_ready_count: usize,
    #[serde(default)]
    pub radar_near_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SleeveStat {
    pub open: usize,
    pub max: usize,
    pub pending: usize,
    pub trades: usize,
    pub wins: usize,
    pub win_rate: f64,
    pub sum_r: f64,
    pub net_pnl: f64,
    pub pf: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenPosition {
    pub sleeve: String,
    pub symbol: String,
    pub asset_class: String,
    pub side: i8,
    pub entry_ts: i64,
    pub last_fund_ts: i64,
    pub entry_px: f64,
    pub mark_px: f64,
    pub qty: f64,
    #[serde(default)]
    pub orig_qty: f64,
    pub notional: f64,
    pub risk_usd: f64,
    pub sl_px: f64,
    pub tp_px: f64,
    #[serde(default)]
    pub tp2_px: f64,
    #[serde(default)]
    pub tp1_frac: f64,
    #[serde(default)]
    pub tp1_qty: f64,
    #[serde(default)]
    pub tp2_qty: f64,
    pub sl_pct: f64,
    pub tp_pct: f64,
    pub max_hold_bars: usize,
    pub max_hold_hours: usize,
    pub hold_bars: usize,
    pub hold_hours: i64,
    pub fee_usd: f64,
    pub funding_usd: f64,
    pub unreal_pnl: f64,
    pub unreal_r: f64,
    pub progress_pct: f64,
    pub reason: String,
    #[serde(default)]
    pub sl_order_id: Option<i64>,
    #[serde(default)]
    pub tp_order_id: Option<i64>,
    #[serde(default)]
    pub tp2_order_id: Option<i64>,
    #[serde(default)]
    pub tp1_filled: bool,
    #[serde(default)]
    pub tp1_fill_px: f64,
    #[serde(default)]
    pub tp1_filled_qty: f64,
    #[serde(default)]
    pub partial_realized_pnl: f64,
    #[serde(default)]
    pub partial_exit_fee: f64,
    #[serde(default)]
    pub is_live: bool,
    /// 策略 D 专属均线移动离场价（A/B/C 为 0）。
    #[serde(default)]
    pub ema_exit_px: f64,
    /// 策略 D 专属均线离场周期（如 18，A/B/C 为 0）。
    #[serde(default)]
    pub ema_exit_period: usize,
    /// 策略 D 启用均线离场的最小持仓小时数（如 6，A/B/C 为 0）。
    #[serde(default)]
    pub ema_min_hold: usize,
}

impl OpenPosition {
    pub fn is_ema_trailing(&self) -> bool {
        self.sleeve == "D" || self.ema_exit_period > 0
    }

    pub fn has_ladder(&self) -> bool {
        self.tp2_px > 0.0 && (self.tp2_px - self.tp_px).abs() > 1e-12
    }

    pub fn effective_orig_qty(&self) -> f64 {
        if self.orig_qty > 0.0 {
            self.orig_qty
        } else if self.tp1_filled {
            self.qty + self.tp1_filled_qty
        } else {
            self.qty
        }
    }

    pub fn effective_tp_target(&self) -> f64 {
        if self.has_ladder() {
            self.tp2_px
        } else {
            self.tp_px
        }
    }

    pub fn expected_exit_px_for(&self, reason: &str, actual_exit_px: f64) -> f64 {
        let orig = self.effective_orig_qty().max(1e-12);
        let q1 = if self.tp1_filled_qty > 0.0 {
            self.tp1_filled_qty
        } else if self.tp1_qty > 0.0 {
            self.tp1_qty
        } else if self.has_ladder() {
            orig * if self.tp1_frac > 0.0 { self.tp1_frac } else { 0.5 }
        } else {
            0.0
        };
        let q2 = (orig - q1).max(0.0);
        match reason {
            "SL" | "FILL_BAR_SL" if self.sl_px > 0.0 => self.sl_px,
            "TP1+SL" if self.has_ladder() && self.sl_px > 0.0 && self.tp_px > 0.0 => {
                (q1 * self.tp_px + q2 * self.sl_px) / orig
            }
            "TP" if self.has_ladder() && self.tp_px > 0.0 && self.tp2_px > 0.0 => {
                (q1 * self.tp_px + q2 * self.tp2_px) / orig
            }
            "TP" if self.tp_px > 0.0 => self.tp_px,
            _ => actual_exit_px,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingOrder {
    pub sleeve: String,
    pub symbol: String,
    pub side: i8,
    pub limit_px: f64,
    pub mark_px: f64,
    pub dist_to_fill_pct: f64,
    pub sl_px: f64,
    pub tp_px: f64,
    #[serde(default)]
    pub tp2_px: f64,
    #[serde(default)]
    pub tp1_frac: f64,
    pub sl_pct: f64,
    pub tp_pct: f64,
    pub expire_hours: usize,
    pub max_hold_bars: usize,
    pub age_hours: usize,
    pub score: f64,
    pub funding_bp: f64,
    pub created_ts: i64,
    pub reason: String,
    #[serde(default)]
    pub exchange_order_id: Option<i64>,
    #[serde(default)]
    pub client_order_id: Option<String>,
    #[serde(default)]
    pub order_qty: f64,
    /// 信号触发时的已收盘 K 线价格（供策略 C 以信号收盘价而非深挂单价锚定跑飞撤单阈值）。
    #[serde(default)]
    pub signal_close: f64,
    /// V3.2 信号级风险乘数（例如 B 6h OI 暴增缩仓为 0.50x，默认 1.0）。
    #[serde(default = "d_one")]
    pub risk_mult: f64,
}

impl PendingOrder {
    pub fn effective_risk_mult(&self) -> f64 {
        if self.risk_mult.is_finite() && self.risk_mult > 0.0 {
            self.risk_mult.clamp(0.10, 2.0)
        } else {
            1.0
        }
    }

    pub fn has_ladder(&self) -> bool {
        self.tp2_px > 0.0
            && (self.tp2_px - self.tp_px).abs() > 1e-12
            && self.tp1_frac > 0.05
            && self.tp1_frac < 0.95
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClosedTrade {
    pub sleeve: String,
    pub symbol: String,
    pub side: i8,
    pub entry_ts: i64,
    pub exit_ts: i64,
    pub hold_hours: i64,
    pub entry_px: f64,
    pub exit_px: f64,
    pub sl_px: f64,
    pub tp_px: f64,
    #[serde(default)]
    pub tp2_px: f64,
    pub sl_pct: f64,
    pub tp_pct: f64,
    pub qty: f64,
    pub notional: f64,
    pub risk_usd: f64,
    pub net_pnl: f64,
    pub r_mult: f64,
    pub fee_usd: f64,
    pub funding_usd: f64,
    #[serde(default)]
    pub expected_exit_px: f64,
    #[serde(default)]
    pub slippage_usd: f64,
    #[serde(default)]
    pub slippage_bps: f64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShadowEvent {
    pub ts: i64,
    pub kind: String,
    pub symbol: String,
    pub sleeve: String,
    pub msg: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SignalFunnel {
    pub bars_scanned: u64,
    pub a_raw_cross: u64,
    pub a_vol_blocked: u64,
    pub a_btc_blocked: u64,
    #[serde(default)]
    pub a_crash_blocked: u64,
    pub a_fund_blocked: u64,
    pub a_sl_rejected: u64,
    pub a_placed: u64,
    pub b_raw_rip: u64,
    #[serde(default)]
    pub b_surge_blocked: u64,
    pub b_rsi_blocked: u64,
    pub b_fund_blocked: u64,
    pub b_sl_rejected: u64,
    pub b_placed: u64,
    #[serde(default)]
    pub c_raw_panic: u64,
    #[serde(default)]
    pub c_rsi_blocked: u64,
    #[serde(default)]
    pub c_fund_blocked: u64,
    #[serde(default)]
    pub c_sl_rejected: u64,
    #[serde(default)]
    pub c_placed: u64,
    #[serde(default)]
    pub d_raw_breakout: u64,
    #[serde(default)]
    pub d_vol_blocked: u64,
    #[serde(default)]
    pub d_trend_blocked: u64,
    #[serde(default)]
    pub d_fund_blocked: u64,
    #[serde(default)]
    pub d_interval_blocked: u64,
    #[serde(default)]
    pub d_sl_rejected: u64,
    #[serde(default)]
    pub d_oi_blocked: u64,
    #[serde(default)]
    pub d_entered: u64,
    pub filled: u64,
    pub expired: u64,
    pub runaway: u64,
    pub breaker_skipped: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalOrder {
    pub sleeve: String,
    pub symbol: String,
    pub side: i8,
    pub limit_px: f64,
    pub sl_px: f64,
    pub tp_px: f64,
    #[serde(default)]
    pub tp2_px: f64,
    #[serde(default)]
    pub tp1_frac: f64,
    pub expire_bars: usize,
    pub max_hold_bars: usize,
    pub score: f64,
    pub sl_pct: f64,
    pub tp_pct: f64,
    pub signal_close: f64,
    pub atr24: f64,
    pub funding_rate: f64,
    pub reason: String,
    /// 策略 D 专属：市价突破入场 + 均线移动出场（非挂单 GTX）。
    #[serde(default)]
    pub is_market_entry: bool,
    #[serde(default)]
    pub ema_exit_px: f64,
    /// V3.2 信号级风险乘数（B 6h OI 暴增缩仓为 0.50x，默认 1.0）。
    #[serde(default = "d_one")]
    pub risk_mult: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OiMetricsSnapshot {
    pub oi_chg6: Option<f64>,
    pub oi_to_vol24: Option<f64>,
    pub oi_usd: Option<f64>,
}

impl SignalOrder {
    pub fn effective_risk_mult(&self) -> f64 {
        if self.risk_mult.is_finite() && self.risk_mult > 0.0 {
            self.risk_mult.clamp(0.10, 2.0)
        } else {
            1.0
        }
    }

    pub fn has_ladder(&self) -> bool {
        self.tp2_px > 0.0
            && (self.tp2_px - self.tp_px).abs() > 1e-12
            && self.tp1_frac > 0.05
            && self.tp1_frac < 0.95
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LimitOcoState {
    pub strategy: String,
    pub version: String,
    #[serde(default = "d_mode")]
    pub mode: String,
    #[serde(default)]
    pub api_configured: bool,
    #[serde(default)]
    pub masked_key: String,
    #[serde(default)]
    pub available_balance: f64,
    #[serde(default = "d_margin_mode")]
    pub margin_mode: String,
    #[serde(default)]
    pub last_live_sync_ms: i64,
    pub running: bool,
    pub status_text: String,
    pub capital: f64,
    pub cash: f64,
    pub equity: f64,
    pub pnl: f64,
    pub pnl_pct: f64,
    pub realized_pnl: f64,
    pub unrealized_pnl: f64,
    pub total_fees: f64,
    pub total_funding: f64,
    #[serde(default)]
    pub total_slippage_usd: f64,
    pub peak_equity: f64,
    pub max_dd_pct: f64,
    pub gross_notional: f64,
    pub net_notional: f64,
    pub gross_leverage: f64,
    pub win_rate: f64,
    pub profit_factor: f64,
    pub avg_r: f64,
    pub total_r: f64,
    pub started_at: i64,
    pub last_update: i64,
    pub last_bar_ms: i64,
    pub next_bar_ms: i64,
    pub scan_duration_ms: u64,
    pub last_error: Option<String>,
    pub days_elapsed: f64,
    pub daily_utc_day: String,
    pub daily_r_pnl: f64,
    pub daily_breaker_active: bool,
    pub btc_regime: BtcRegime,
    pub universe: UniverseInfo,
    pub sleeve_stats: BTreeMap<String, SleeveStat>,
    pub positions: BTreeMap<String, OpenPosition>,
    pub pending: BTreeMap<String, PendingOrder>,
    pub cooldowns: BTreeMap<String, i64>,
    /// `[ts_ms, equity, gross_leverage]` (live mode tracks pure-strategy equity `capital + strategy_pnl`)
    pub history: Vec<(i64, f64, f64)>,
    /// Whether `history` / `pnl` / `max_dd_pct` have been migrated to the pure-strategy ledger
    /// (excluding manual exchange trades and deposit/withdrawal transfers).
    #[serde(default)]
    pub pure_strategy_curve: bool,
    pub trades: Vec<ClosedTrade>,
    pub events: Vec<ShadowEvent>,
    pub funnel: SignalFunnel,
    pub config: LimitOcoConfig,
    #[serde(default = "tier_presets")]
    pub tier_presets: Vec<RiskTierPreset>,
}

impl Default for LimitOcoState {
    fn default() -> Self {
        Self::new_with_config(LimitOcoConfig::default(), now_ms())
    }
}

impl LimitOcoState {
    pub fn new_with_config(mut cfg: LimitOcoConfig, ts: i64) -> Self {
        cfg.sanitize();
        let cap = cfg.capital;
        let mut sleeve_stats = BTreeMap::new();
        sleeve_stats.insert(
            "A".into(),
            SleeveStat { max: cfg.sleeve_a_max_pos, ..Default::default() },
        );
        sleeve_stats.insert(
            "B".into(),
            SleeveStat { max: cfg.sleeve_b_max_pos, ..Default::default() },
        );
        sleeve_stats.insert(
            "C".into(),
            SleeveStat { max: cfg.sleeve_c_max_pos, ..Default::default() },
        );
        sleeve_stats.insert(
            "D".into(),
            SleeveStat { max: cfg.sleeve_d_max_pos, ..Default::default() },
        );
        let mut st = Self {
            strategy: STRATEGY_ID.into(),
            version: ENGINE_VERSION.into(),
            mode: cfg.mode.clone(),
            api_configured: false,
            masked_key: String::new(),
            available_balance: cap,
            margin_mode: d_margin_mode(),
            last_live_sync_ms: 0,
            running: cfg.running,
            status_text: if cfg.running { "运行中".into() } else { "待启动".into() },
            capital: cap,
            cash: cap,
            equity: cap,
            pnl: 0.0,
            pnl_pct: 0.0,
            realized_pnl: 0.0,
            unrealized_pnl: 0.0,
            total_fees: 0.0,
            total_funding: 0.0,
            total_slippage_usd: 0.0,
            peak_equity: cap,
            max_dd_pct: 0.0,
            gross_notional: 0.0,
            net_notional: 0.0,
            gross_leverage: 0.0,
            win_rate: 0.0,
            profit_factor: 0.0,
            avg_r: 0.0,
            total_r: 0.0,
            started_at: ts,
            last_update: ts,
            last_bar_ms: 0,
            next_bar_ms: (ts.div_euclid(HOUR_MS) + 1) * HOUR_MS,
            scan_duration_ms: 0,
            last_error: None,
            days_elapsed: 0.0,
            daily_utc_day: utc_day_str(ts),
            daily_r_pnl: 0.0,
            daily_breaker_active: false,
            btc_regime: BtcRegime {
                label: "等待首次扫描".into(),
                ..Default::default()
            },
            universe: UniverseInfo::default(),
            sleeve_stats,
            positions: BTreeMap::new(),
            pending: BTreeMap::new(),
            cooldowns: BTreeMap::new(),
            history: vec![(ts, cap, 0.0)],
            pure_strategy_curve: true,
            trades: Vec::new(),
            events: Vec::new(),
            funnel: SignalFunnel::default(),
            config: cfg.clone(),
            tier_presets: tier_presets(),
        };
        st.refresh_credential_status();
        st.log_event(
            ts,
            "INIT",
            "",
            "",
            format!(
                "初始化 Limit-OCO V3.2 ({}) · 本金 ${:.0} · 档位 {} ({:.1}%R) · 策略D {:.1}%R",
                if cfg.mode == "live" { "实盘" } else { "影子" },
                cap,
                cfg.risk_tier,
                cfg.risk_per_trade * 100.0,
                cfg.d_risk_per_trade * 100.0
            ),
        );
        st
    }

    pub fn refresh_credential_status(&mut self) {
        if let Some(c) = super::BinanceCredentials::from_env() {
            self.api_configured = true;
            self.masked_key = c.masked_key();
        } else {
            self.api_configured = false;
            self.masked_key.clear();
        }
    }

    /// Net unrealized + partial/fee/funding PnL of currently open strategy-tracked positions.
    /// Continuous with `record_closed_trade`: when a position closes, its value transfers 1:1
    /// from `strategy_open_net_pnl()` into `realized_pnl` with zero jump.
    pub fn strategy_open_net_pnl(&self) -> f64 {
        self.positions
            .values()
            .map(|p| p.unreal_pnl + p.partial_realized_pnl - p.partial_exit_fee - p.fee_usd + p.funding_usd)
            .sum()
    }

    /// Pure strategy cumulative net PnL (closed strategy trades + open strategy positions),
    /// completely immune to manual exchange trades and deposit/withdrawal transfers.
    pub fn strategy_pnl(&self) -> f64 {
        self.realized_pnl + self.strategy_open_net_pnl()
    }

    /// Pure strategy equity curve value (`capital + strategy_pnl()`).
    pub fn strategy_equity(&self) -> f64 {
        self.capital + self.strategy_pnl()
    }

    /// Equity value plotted on `history` (`strategy_equity()` in live mode; `equity` in shadow mode).
    pub fn curve_equity(&self) -> f64 {
        if self.mode == "live" {
            self.strategy_equity()
        } else {
            self.equity
        }
    }

    /// One-time migration for legacy live JSON ledgers whose `history` recorded raw Binance
    /// `total_margin_balance` (polluted by manual trades or transfers). Rebuilds `history`,
    /// `peak_equity`, `max_dd_pct`, `pnl`, and `pnl_pct` strictly from strategy `trades` + open `positions`.
    pub fn rebuild_pure_strategy_curve(&mut self) {
        let cap = self.capital.max(1e-9);
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        let round3 = |v: f64| (v * 1000.0).round() / 1000.0;

        let mut sorted_trades: Vec<&ClosedTrade> = self.trades.iter().collect();
        sorted_trades.sort_by_key(|t| (t.exit_ts, t.entry_ts));

        // Account for any archived trades beyond the 500-trade ring buffer if present
        let trades_sum: f64 = sorted_trades.iter().map(|t| t.net_pnl).sum();
        let archived_base = self.realized_pnl - trades_sum;
        let start_ts = self.started_at.min(
            sorted_trades
                .first()
                .map(|t| t.entry_ts)
                .unwrap_or(self.started_at),
        );

        let mut hist: Vec<(i64, f64, f64)> = Vec::with_capacity(sorted_trades.len() + 2);
        hist.push((start_ts, round2(cap + archived_base), 0.0));

        let mut cum = archived_base;
        for t in sorted_trades {
            cum += t.net_pnl;
            let eq = round2(cap + cum);
            if let Some(last) = hist.last_mut() {
                if t.exit_ts <= last.0 {
                    last.1 = eq;
                    continue;
                }
            }
            hist.push((t.exit_ts, eq, 0.0));
        }

        let strat_pnl = self.strategy_pnl();
        let strat_eq = cap + strat_pnl;
        let tip_ts = self.last_update.max(hist.last().map(|x| x.0).unwrap_or(start_ts));
        let tip_pt = (tip_ts, round2(strat_eq), round3(self.gross_leverage));
        if let Some(last) = hist.last_mut() {
            if tip_ts <= last.0 {
                *last = tip_pt;
            } else {
                hist.push(tip_pt);
            }
        }

        let mut peak = cap;
        let mut max_dd = 0.0f64;
        for &(_, eq, _) in &hist {
            if eq > peak {
                peak = eq;
            }
            if peak > 0.0 {
                let dd = (peak - eq) / peak * 100.0;
                if dd > max_dd {
                    max_dd = dd;
                }
            }
        }

        self.history = hist;
        self.peak_equity = peak;
        self.max_dd_pct = max_dd;
        self.unrealized_pnl = self.positions.values().map(|p| p.unreal_pnl).sum();
        self.pnl = strat_pnl;
        self.pnl_pct = strat_pnl / cap * 100.0;
        self.pure_strategy_curve = true;
    }

    pub fn load(path: &Path) -> Self {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(mut st) = serde_json::from_slice::<Self>(&bytes) {
                // One-time migration from v2.0 (-3R default) to v2.1 (-6R calibrated default)
                if st.version.starts_with("v2.0-") && (st.config.daily_loss_limit_r - 3.0).abs() < 1e-9 {
                    st.config.daily_loss_limit_r = d_daily_loss_r();
                }
                st.config.sanitize();
                st.mode = st.config.mode.clone();
                st.margin_mode = d_margin_mode();
                st.strategy = STRATEGY_ID.into();
                st.version = ENGINE_VERSION.into();
                st.tier_presets = tier_presets();
                st.sleeve_stats
                    .entry("C".into())
                    .or_insert_with(|| SleeveStat {
                        max: st.config.sleeve_c_max_pos,
                        ..Default::default()
                    })
                    .max = st.config.sleeve_c_max_pos;
                st.sleeve_stats
                    .entry("D".into())
                    .or_insert_with(|| SleeveStat {
                        max: st.config.sleeve_d_max_pos,
                        ..Default::default()
                    })
                    .max = st.config.sleeve_d_max_pos;
                if st.mode == "live" && !st.pure_strategy_curve {
                    st.rebuild_pure_strategy_curve();
                } else {
                    st.pure_strategy_curve = true;
                }
                st.refresh_credential_status();
                return st;
            }
        }
        Self::default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let bytes = serde_json::to_vec(self)?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn sync_config(&mut self, mut cfg: LimitOcoConfig, ts: i64) {
        cfg.sanitize();
        self.mode = cfg.mode.clone();
        self.running = cfg.running;
        self.status_text = if cfg.running {
            if cfg.mode == "live" { "实盘运行中".into() } else { "影子运行中".into() }
        } else {
            "已暂停".into()
        };
        self.config = cfg;
        self.refresh_credential_status();
        self.tier_presets = tier_presets();
        if let Some(a) = self.sleeve_stats.get_mut("A") {
            a.max = self.config.sleeve_a_max_pos;
        }
        if let Some(b) = self.sleeve_stats.get_mut("B") {
            b.max = self.config.sleeve_b_max_pos;
        }
        self.sleeve_stats
            .entry("C".into())
            .or_insert_with(|| SleeveStat {
                max: self.config.sleeve_c_max_pos,
                ..Default::default()
            })
            .max = self.config.sleeve_c_max_pos;
        self.sleeve_stats
            .entry("D".into())
            .or_insert_with(|| SleeveStat {
                max: self.config.sleeve_d_max_pos,
                ..Default::default()
            })
            .max = self.config.sleeve_d_max_pos;
        self.last_update = ts;
    }

    pub fn log_event(&mut self, ts: i64, kind: &str, symbol: &str, sleeve: &str, msg: String) {
        self.events.push(ShadowEvent {
            ts,
            kind: kind.into(),
            symbol: symbol.into(),
            sleeve: sleeve.into(),
            msg,
        });
        if self.events.len() > 140 {
            let drain = self.events.len() - 140;
            self.events.drain(0..drain);
        }
    }

    pub(super) fn roll_daily_breaker(&mut self, ts: i64) {
        let day = utc_day_str(ts);
        if self.daily_utc_day != day {
            self.daily_utc_day = day.clone();
            self.daily_r_pnl = 0.0;
            if self.daily_breaker_active {
                self.daily_breaker_active = false;
                self.log_event(
                    ts,
                    "BREAKER",
                    "",
                    "",
                    format!("新 UTC 交易日 ({day}) 开始，日内熔断已自动解除"),
                );
            }
        }
    }

    /// Idempotently absorb open positions, closed trades, and active cooldowns from a legacy
    /// standalone `SqueezeState` of the same execution mode (`live` -> `live`, `shadow` -> `shadow`)
    /// into unified Sleeve `"D"`. Clears migrated items from `sq` and pauses `sq` so subsequent
    /// restarts are a strict no-op.
    pub fn migrate_legacy_squeeze(
        &mut self,
        sq: &mut crate::squeeze::SqueezeState,
        ts_ms: i64,
    ) -> (usize, usize) {
        if self.config.mode != sq.config.mode {
            return (0, 0);
        }
        let mut pos_n = 0usize;
        let mut tr_n = 0usize;

        let legacy_positions = std::mem::take(&mut sq.positions);
        for (sym, spos) in legacy_positions {
            if self.positions.contains_key(&sym) {
                continue;
            }
            let sl_pct = if spos.sl_pct <= 1.0 {
                spos.sl_pct * 100.0
            } else {
                spos.sl_pct
            };
            let ema_p = self.config.d_ema_exit_period;
            let ema_mh = self.config.d_ema_min_hold;
            let mode_cn = if spos.is_live { "实盘" } else { "影子" };
            let sl_id = spos.sl_order_id;
            let entry_px = spos.entry_px;
            let ema_px = spos.ema_exit_px;
            let fee_usd = spos.fee_usd;
            let funding_usd = spos.funding_usd;

            self.total_fees += fee_usd;
            self.total_funding += funding_usd;
            self.positions.insert(
                sym.clone(),
                OpenPosition {
                    sleeve: "D".into(),
                    symbol: spos.symbol,
                    asset_class: "crypto".into(),
                    side: spos.side,
                    entry_ts: spos.entry_ts,
                    last_fund_ts: spos.last_fund_ts,
                    entry_px,
                    mark_px: spos.mark_px,
                    qty: spos.qty,
                    orig_qty: spos.qty,
                    notional: spos.notional,
                    risk_usd: spos.risk_usd,
                    sl_px: spos.sl_px,
                    tp_px: 0.0,
                    tp2_px: 0.0,
                    tp1_frac: 1.0,
                    tp1_qty: spos.qty,
                    tp2_qty: 0.0,
                    sl_pct,
                    tp_pct: 0.0,
                    max_hold_bars: spos.max_hold_hours,
                    max_hold_hours: spos.max_hold_hours,
                    hold_bars: spos.hold_bars,
                    hold_hours: spos.hold_hours,
                    fee_usd,
                    funding_usd,
                    unreal_pnl: spos.unreal_pnl,
                    unreal_r: spos.unreal_r,
                    progress_pct: 0.0,
                    reason: spos.reason,
                    sl_order_id: sl_id,
                    tp_order_id: None,
                    tp2_order_id: None,
                    tp1_filled: false,
                    tp1_fill_px: 0.0,
                    tp1_filled_qty: 0.0,
                    partial_realized_pnl: 0.0,
                    partial_exit_fee: 0.0,
                    ema_exit_px: ema_px,
                    ema_exit_period: ema_p,
                    ema_min_hold: ema_mh,
                    is_live: spos.is_live,
                },
            );
            self.log_event(
                ts_ms,
                "MIGRATE",
                &sym,
                "D",
                format!(
                    "[D] 自动接管旧轧空{mode_cn}持仓 {sym} 做多 @ {entry_px:.6} · Algo SL {:?} / EMA{ema_p} {ema_px:.6}",
                    sl_id
                ),
            );
            pos_n += 1;
        }

        let legacy_trades = std::mem::take(&mut sq.trades);
        for strd in legacy_trades {
            let exists = self.trades.iter().any(|t| {
                t.symbol == strd.symbol && t.entry_ts == strd.entry_ts && t.exit_ts == strd.exit_ts
            });
            if exists {
                continue;
            }
            let sl_pct = if strd.sl_pct <= 1.0 {
                strd.sl_pct * 100.0
            } else {
                strd.sl_pct
            };
            self.realized_pnl += strd.net_pnl;
            self.total_fees += strd.fee_usd;
            self.total_funding += strd.funding_usd;
            self.total_slippage_usd += strd.slippage_usd;
            self.trades.push(ClosedTrade {
                sleeve: "D".into(),
                symbol: strd.symbol,
                side: strd.side,
                entry_ts: strd.entry_ts,
                exit_ts: strd.exit_ts,
                hold_hours: strd.hold_hours,
                entry_px: strd.entry_px,
                exit_px: strd.exit_px,
                sl_px: strd.sl_px,
                tp_px: 0.0,
                tp2_px: 0.0,
                sl_pct,
                tp_pct: 0.0,
                qty: strd.qty,
                notional: strd.notional,
                risk_usd: strd.risk_usd,
                net_pnl: strd.net_pnl,
                r_mult: strd.r_mult,
                fee_usd: strd.fee_usd,
                funding_usd: strd.funding_usd,
                expected_exit_px: strd.expected_exit_px,
                slippage_usd: strd.slippage_usd,
                slippage_bps: strd.slippage_bps,
                reason: strd.reason,
            });
            tr_n += 1;
        }

        let legacy_cds = std::mem::take(&mut sq.cooldowns);
        for (sym, until) in legacy_cds {
            if until > ts_ms {
                let key = format!("D:{sym}");
                let cur = self.cooldowns.get(&key).copied().unwrap_or(0);
                if until > cur {
                    self.cooldowns.insert(key, until);
                }
            }
        }

        if pos_n > 0 || tr_n > 0 {
            self.trades.sort_by_key(|t| (t.exit_ts, t.entry_ts));
            sq.config.running = false;
            sq.running = false;
            sq.status_text = "已合并至主引擎策略 D".into();
            self.recompute_stats(&std::collections::HashMap::new(), ts_ms, false);
            if self.mode == "live" {
                self.rebuild_pure_strategy_curve();
            }
        }
        (pos_n, tr_n)
    }
}

