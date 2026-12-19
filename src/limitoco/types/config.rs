//! Risk tier presets, serde defaults, and `LimitOcoConfig` sanitization.

use serde::{Deserialize, Serialize};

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
        // V3.3 跨袖再平衡预设（35m 严格因果回测 Stress 口径，含 A空 SNIPER_4F + B 6h-OI 缩半仓 + D OI/Vol≥0.12 + D 纯分段止盈 30%@1.4R 无抬损）
        smooth_preset("smooth", "旗舰慢涨 A0.6/B0.8/C1.0/D0.6", [0.006, 0.008, 0.010, 0.006], 1.88, 5.0, 1.0, 2.5, 115.2, 773.7, 8.00, -3.23, 3.673),
        smooth_preset("smooth+", "稳健成长 A0.8/B1.0/C1.2/D0.8", [0.008, 0.010, 0.012, 0.008], 2.25, 6.0, 1.2, 2.8, 168.4, 1532.4, 10.42, -4.10, 3.632),
        smooth_preset("rp24", "风险平价 A0.35/B0.9/C1.35/D0.6", [0.0035, 0.009, 0.0135, 0.006], 2.53, 6.75, 1.0, 2.5, 96.8, 579.2, 7.42, -3.17, 3.808),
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

pub(super) fn d_mode() -> String { "shadow".into() }
pub(super) fn d_margin_mode() -> String { "全仓 · 单向".into() }
fn d_capital() -> f64 { 10_000.0 }
fn d_tier() -> String { "1.0x".into() }
fn d_rpt() -> f64 { 0.008 }
fn d_max_pos_lev() -> f64 { 1.5 }
fn d_max_gross_lev() -> f64 { 4.5 }
fn d_true() -> bool { true }
fn d_false() -> bool { false }
fn d_max_total_pos() -> usize { 5 }
fn d_a_max_pos() -> usize { 3 }
fn d_a_max_ss() -> usize { 2 }
fn d_a_max_ss_short() -> usize { 3 }
fn d_a_tp1_rr() -> f64 { 1.2 }
fn d_a_tp2_rr() -> f64 { 1.8 }
pub(super) fn d_a_tp1_frac() -> f64 { 0.75 }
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
pub(super) fn d_d_max_sl() -> f64 { 0.08 }
fn d_d_btc_down_scale() -> f64 { 0.50 }
fn d_d_ema_exit() -> usize { 18 }
pub(super) fn d_d_ema_min_hold() -> usize { 3 }
fn d_d_max_hold() -> usize { 168 }
fn d_d_cooldown() -> i64 { 72 }
fn d_e_max_pos() -> usize { 3 }
fn d_e_rpt() -> f64 { 0.005 }
fn d_e_max_pos_lev() -> f64 { 1.5 }
fn d_e_max_gross_lev() -> f64 { 2.25 }
fn d_e_min_eff_r() -> f64 { 0.65 }
fn d_e_min_qv12() -> f64 { 5_000_000.0 }
fn d_e_min_sl() -> f64 { 0.01 }
fn d_e_max_sl() -> f64 { 0.30 }
fn d_e_max_hold() -> usize { 24 }
fn d_e_cooldown() -> i64 { 12 }
fn d_e_fc1_age_min() -> f64 { 18.0 }
fn d_e_fc1_age_max() -> f64 { 168.0 }
fn d_e_fc1_win() -> usize { 18 }
fn d_e_fc1_min_fr_bp() -> f64 { 0.0 }
fn d_e_fc1_sl_atr() -> f64 { 2.5 }
fn d_e_fc1_tp_rr() -> f64 { 1.3 }
fn d_e_fc2_age_min() -> f64 { 12.0 }
fn d_e_fc2_age_max() -> f64 { 336.0 }
fn d_e_fc2_win() -> usize { 12 }
fn d_e_fc2_max_fr_bp() -> f64 { -10.0 }
fn d_e_fc2_sl_atr() -> f64 { 2.4 }
fn d_e_fc2_tp_rr() -> f64 { 1.4 }
fn d_min_sl() -> f64 { 0.005 }
fn d_max_sl() -> f64 { 0.14 }
fn d_b_max_sl() -> f64 { 0.20 }
fn d_cooldown() -> i64 { 72 }
pub(super) fn d_daily_loss_r() -> f64 { 6.0 }
fn d_btc_crash_guard_pct() -> f64 { 0.06 }
fn d_b_btc_surge_guard_pct() -> f64 { 0.02 }
fn d_b_btc_3h_evac_pct() -> f64 { 0.025 }
fn d_a_vol_mult() -> f64 { 1.20 }
fn d_a_long_vol_mult() -> f64 { 2.50 }
fn d_b_rsi2_min() -> f64 { 87.5 }
fn d_b_inv_sl_ref() -> f64 { 0.09 }
fn d_b_oi_surge_chg6() -> f64 { 0.010 }
fn d_b_oi_surge_mult() -> f64 { 0.50 }
fn d_d_min_oi_to_vol24() -> f64 { 0.12 }
fn d_a_sniper_oi_drop_pct() -> f64 { -0.02 }
fn d_a_sniper_oi_boost() -> f64 { 1.40 }
fn d_a_sniper_taker_ls_max() -> f64 { 1.15 }
fn d_a_sniper_vol_cut() -> f64 { 2.50 }
fn d_a_sniper_min_oiv() -> f64 { 0.15 }
fn d_a_sniper_penalty_mult() -> f64 { 0.50 }
fn d_a_sniper_min_mult() -> f64 { 0.20 }
fn d_a_sniper_max_mult() -> f64 { 1.40 }
fn d_d_tp1_rr() -> f64 { 1.40 }
fn d_d_tp1_frac() -> f64 { 0.30 }
fn d_d_tp2_rr() -> f64 { 3.00 }
fn d_d_tp2_frac() -> f64 { 0.30 }
pub(super) fn d_one() -> f64 { 1.0 }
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
    /// Sleeve A 第一段止盈仓位比例（V3.6.1 默认 0.75 即 75% @ TP1 + 25% @ TP2）。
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
    /// 策略 D 最大止损比例（V3.6 默认 8%，屏蔽高 ATR 暴走扫损标的）。
    #[serde(default = "d_d_max_sl")]
    pub d_max_sl_pct: f64,
    /// 策略 D 在 BTC 宏观空头体制（EMA168 < EMA336）下的单笔风险缩放倍数（V3.6 默认 0.50；0=空头停开，1.0=不缩仓）。
    #[serde(default = "d_d_btc_down_scale")]
    pub d_btc_down_scale: f64,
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
    /// 策略 B 持仓浮亏遇 BTC 3h 急拉主动市价撤离阈值（V3.5 默认 0.025 即 +2.5%；设为 0 关闭）。
    #[serde(default = "d_b_btc_3h_evac_pct")]
    pub b_btc_3h_evac_pct: f64,
    /// 策略 A 空单突破量能倍数下限（V2.5 默认 1.20x）。
    #[serde(default = "d_a_vol_mult")]
    pub a_vol_mult: f64,
    /// 策略 A 多单突破量能倍数下限（V3.4 默认 2.50x，过滤弱放量假突破多单）。
    #[serde(default = "d_a_long_vol_mult")]
    pub a_long_vol_mult: f64,
    /// 策略 B/C 暴跌互斥保护（V3.4 默认开启）：持仓含 C 或 BTC 24h <= -crash_guard 时暂停新开 B 挂单。
    #[serde(default = "d_true")]
    pub b_cb_mutex_pause: bool,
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
    /// V3.3 策略 A 空单 4 因子因果动态权重总开关（`SNIPER_4F`，默认开启）。
    #[serde(default = "d_true")]
    pub a_sniper_enabled: bool,
    /// V3.3 策略 A 空单 `SNIPER_4F` 影子观察开关（默认 false 直接生效；设为 true 仅打日志不改实盘仓位）。
    #[serde(default = "d_false")]
    pub a_sniper_shadow_only: bool,
    /// V3.3 策略 A 空单 6h 币本位 OI 缩减加权阈值（默认 -0.02 即 -2%，低于阈值触发 `a_sniper_oi_boost`）。
    #[serde(default = "d_a_sniper_oi_drop_pct")]
    pub a_sniper_oi_drop_pct: f64,
    /// V3.3 策略 A 空单 6h OI 缩减（真去杠杆确认）时的加权倍数（默认 1.40x）。
    #[serde(default = "d_a_sniper_oi_boost")]
    pub a_sniper_oi_boost: f64,
    /// V3.3 策略 A 空单主动买卖比 (`takerlongshortRatio`, `<= bar_close - 5m`) 逆风降权阈值（默认 1.15）。
    #[serde(default = "d_a_sniper_taker_ls_max")]
    pub a_sniper_taker_ls_max: f64,
    /// V3.3 策略 A 空单弱量比降权阈值（默认 2.50x，低于阈值乘以 `a_sniper_penalty_mult`）。
    #[serde(default = "d_a_sniper_vol_cut")]
    pub a_sniper_vol_cut: f64,
    /// V3.3 策略 A 空单低存量杠杆密度降权阈值（`OI/24hVol < 0.15` 乘以 `a_sniper_penalty_mult`；设为 0 关闭）。
    #[serde(default = "d_a_sniper_min_oiv")]
    pub a_sniper_min_oiv: f64,
    /// V3.3 策略 A 空单单项逆风因子降权倍数（默认 0.50x）。
    #[serde(default = "d_a_sniper_penalty_mult")]
    pub a_sniper_penalty_mult: f64,
    /// V3.3 策略 A 空单 `SNIPER_4F` 合成乘数下限（默认 0.20x，绝不硬跳 0x 引发顶槽效应）。
    #[serde(default = "d_a_sniper_min_mult")]
    pub a_sniper_min_mult: f64,
    /// V3.3 策略 A 空单 `SNIPER_4F` 合成乘数上限（默认 1.40x）。
    #[serde(default = "d_a_sniper_max_mult")]
    pub a_sniper_max_mult: f64,
    /// V3.3 策略 D 纯分段止盈 TP1 盈亏比目标（默认 1.40R，不改原硬止损；设为 0 关闭退化为纯 EMA18）。
    #[serde(default = "d_d_tp1_rr")]
    pub d_tp1_rr: f64,
    /// V3.3 策略 D TP1 止盈比例（默认 0.30 即 30% 落袋，余仓继续由 TP2/EMA18 与原硬止损管理）。
    #[serde(default = "d_d_tp1_frac")]
    pub d_tp1_frac: f64,
    /// V3.6.2 策略 D 第二段纯分段止盈 TP2 盈亏比目标（默认 3.00R，不改原硬止损；设为 0 关闭）。
    #[serde(default = "d_d_tp2_rr")]
    pub d_tp2_rr: f64,
    /// V3.6.2 策略 D TP2 止盈比例（默认 0.30 即原仓 30% 落袋，余下 40% 由 EMA18 追踪）。
    #[serde(default = "d_d_tp2_frac")]
    pub d_tp2_frac: f64,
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
    /// V3.7 策略 E（新币 0.5~14d 双体制 `FC1_SpotW18` 空 + `FC2_Hi12Fm10` 轧空多）总开关（默认 true）。
    #[serde(default = "d_true")]
    pub enabled_e: bool,
    /// V3.7 策略 E 实盘影子观察开关（默认 false 直接生效；设为 true 在实盘模式下仅打信号日志不发真实单）。
    #[serde(default = "d_false")]
    pub e_shadow_only: bool,
    /// V3.7 策略 E 子策略 FC1（有币安现货新币 18~168h 破 18h 新低顺势做空）开关（默认 true）。
    #[serde(default = "d_true")]
    pub e_fc1_enabled: bool,
    /// V3.7 策略 E 子策略 FC2（深度负费率 <= -10bp 新币 12~336h 破 12h 新高轧空做多）开关（默认 true）。
    #[serde(default = "d_true")]
    pub e_fc2_enabled: bool,
    /// 策略 E 独立并发槽位上限（默认 3，不挤占 A/B/C 5 仓与 D 2 仓）。
    #[serde(default = "d_e_max_pos")]
    pub sleeve_e_max_pos: usize,
    /// 策略 E 独立单笔风险比例（默认 0.005 即 0.5%R，对齐 Astra Gate 2 `0.5x (FC1+FC2)` 验证档位）。
    #[serde(default = "d_e_rpt")]
    pub e_risk_per_trade: f64,
    /// 策略 E 单仓杠杆上限（默认 1.5x）。
    #[serde(default = "d_e_max_pos_lev")]
    pub e_max_pos_lev: f64,
    /// 策略 E 独立总杠杆上限（默认 2.25x，且同时受账户全局 `max_total_gross_lev` 约束）。
    #[serde(default = "d_e_max_gross_lev")]
    pub e_max_gross_lev: f64,
    /// 策略 E 防蚂蚁仓最小有效风险比例（默认 0.65，单仓杠杆截断后不足 0.65R 则放弃开仓）。
    #[serde(default = "d_e_min_eff_r")]
    pub e_min_eff_r: f64,
    /// 策略 E 近 12h 累计成交额门槛（默认 $5,000,000，对应日化 $10M 流动性底线）。
    #[serde(default = "d_e_min_qv12")]
    pub e_min_qv12_usd: f64,
    /// 策略 E 最小止损比例（默认 1%）。
    #[serde(default = "d_e_min_sl")]
    pub e_min_sl_pct: f64,
    /// 策略 E 最大止损比例（默认 30%）。
    #[serde(default = "d_e_max_sl")]
    pub e_max_sl_pct: f64,
    /// 策略 E 最长持仓小时数（默认 24h，绝不扛单）。
    #[serde(default = "d_e_max_hold")]
    pub e_max_hold_hours: usize,
    /// 策略 E 单币平仓冷却小时数（默认 12h）。
    #[serde(default = "d_e_cooldown")]
    pub e_cooldown_hours: i64,
    #[serde(default = "d_e_fc1_age_min")]
    pub e_fc1_age_min_h: f64,
    #[serde(default = "d_e_fc1_age_max")]
    pub e_fc1_age_max_h: f64,
    #[serde(default = "d_e_fc1_win")]
    pub e_fc1_win_h: usize,
    #[serde(default = "d_true")]
    pub e_fc1_req_spot: bool,
    #[serde(default = "d_e_fc1_min_fr_bp")]
    pub e_fc1_min_funding_bp: f64,
    #[serde(default = "d_e_fc1_sl_atr")]
    pub e_fc1_sl_atr: f64,
    #[serde(default = "d_e_fc1_tp_rr")]
    pub e_fc1_tp_rr: f64,
    #[serde(default = "d_e_fc2_age_min")]
    pub e_fc2_age_min_h: f64,
    #[serde(default = "d_e_fc2_age_max")]
    pub e_fc2_age_max_h: f64,
    #[serde(default = "d_e_fc2_win")]
    pub e_fc2_win_h: usize,
    #[serde(default = "d_e_fc2_max_fr_bp")]
    pub e_fc2_max_funding_bp: f64,
    #[serde(default = "d_e_fc2_sl_atr")]
    pub e_fc2_sl_atr: f64,
    #[serde(default = "d_e_fc2_tp_rr")]
    pub e_fc2_tp_rr: f64,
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
            d_btc_down_scale: d_d_btc_down_scale(),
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
            b_btc_3h_evac_pct: d_b_btc_3h_evac_pct(),
            a_vol_mult: d_a_vol_mult(),
            a_long_vol_mult: d_a_long_vol_mult(),
            b_cb_mutex_pause: true,
            b_rsi2_min: d_b_rsi2_min(),
            b_inv_sl_ref: d_b_inv_sl_ref(),
            b_oi_surge_chg6_pct: d_b_oi_surge_chg6(),
            b_oi_surge_risk_mult: d_b_oi_surge_mult(),
            d_min_oi_to_vol24: d_d_min_oi_to_vol24(),
            a_sniper_enabled: true,
            a_sniper_shadow_only: false,
            a_sniper_oi_drop_pct: d_a_sniper_oi_drop_pct(),
            a_sniper_oi_boost: d_a_sniper_oi_boost(),
            a_sniper_taker_ls_max: d_a_sniper_taker_ls_max(),
            a_sniper_vol_cut: d_a_sniper_vol_cut(),
            a_sniper_min_oiv: d_a_sniper_min_oiv(),
            a_sniper_penalty_mult: d_a_sniper_penalty_mult(),
            a_sniper_min_mult: d_a_sniper_min_mult(),
            a_sniper_max_mult: d_a_sniper_max_mult(),
            d_tp1_rr: d_d_tp1_rr(),
            d_tp1_frac: d_d_tp1_frac(),
            d_tp2_rr: d_d_tp2_rr(),
            d_tp2_frac: d_d_tp2_frac(),
            b_pend_runaway_frac: d_b_pend_runaway_frac(),
            top_n_liquid: d_top_n(),
            min_daily_vol_usd: d_min_vol(),
            split_jump_pct: d_split_jump(),
            split_block_hours: d_split_hours(),
            enabled_a: true,
            enabled_b: true,
            enabled_c: true,
            enabled_d: true,
            enabled_e: true,
            e_shadow_only: false,
            e_fc1_enabled: true,
            e_fc2_enabled: true,
            sleeve_e_max_pos: d_e_max_pos(),
            e_risk_per_trade: d_e_rpt(),
            e_max_pos_lev: d_e_max_pos_lev(),
            e_max_gross_lev: d_e_max_gross_lev(),
            e_min_eff_r: d_e_min_eff_r(),
            e_min_qv12_usd: d_e_min_qv12(),
            e_min_sl_pct: d_e_min_sl(),
            e_max_sl_pct: d_e_max_sl(),
            e_max_hold_hours: d_e_max_hold(),
            e_cooldown_hours: d_e_cooldown(),
            e_fc1_age_min_h: d_e_fc1_age_min(),
            e_fc1_age_max_h: d_e_fc1_age_max(),
            e_fc1_win_h: d_e_fc1_win(),
            e_fc1_req_spot: true,
            e_fc1_min_funding_bp: d_e_fc1_min_fr_bp(),
            e_fc1_sl_atr: d_e_fc1_sl_atr(),
            e_fc1_tp_rr: d_e_fc1_tp_rr(),
            e_fc2_age_min_h: d_e_fc2_age_min(),
            e_fc2_age_max_h: d_e_fc2_age_max(),
            e_fc2_win_h: d_e_fc2_win(),
            e_fc2_max_funding_bp: d_e_fc2_max_fr_bp(),
            e_fc2_sl_atr: d_e_fc2_sl_atr(),
            e_fc2_tp_rr: d_e_fc2_tp_rr(),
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
            "E" => self.sleeve_e_max_pos,
            _ => self.sleeve_b_max_pos,
        }
    }

    pub fn cooldown_hours_for(&self, sleeve: &str) -> i64 {
        match sleeve {
            "C" => self.c_cooldown_hours,
            "D" => self.d_cooldown_hours,
            "E" => self.e_cooldown_hours,
            _ => self.cooldown_hours,
        }
    }

    pub fn max_sl_pct_for(&self, sleeve: &str) -> f64 {
        match sleeve {
            "B" => self.b_max_sl_pct,
            "C" => self.c_max_sl_pct,
            "D" => self.d_max_sl_pct,
            "E" => self.e_max_sl_pct,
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
            "E" => self.sleeve_e_max_pos,
            _ => self.sleeve_b_max_same_side,
        }
    }

    pub fn a_has_ladder(&self) -> bool {
        self.a_tp2_rr > self.a_tp1_rr + 1e-6 && self.a_tp1_frac > 0.05 && self.a_tp1_frac < 0.95
    }

    pub fn d_has_partial_tp(&self) -> bool {
        self.d_tp1_rr >= 0.30 && self.d_tp1_frac > 0.05 && self.d_tp1_frac < 0.95
    }

    pub fn d_has_partial_tp2(&self) -> bool {
        self.d_has_partial_tp()
            && self.d_tp2_rr > self.d_tp1_rr + 1e-6
            && self.d_tp2_frac > 0.05
            && (self.d_tp1_frac + self.d_tp2_frac) < 0.95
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

    /// 策略 A 分方向突破量能门槛（V3.4：做多默认 2.50x，做空保持 1.20x）。
    pub fn a_vol_mult_for_side(&self, side: i8) -> f64 {
        if side == 1 { self.a_long_vol_mult } else { self.a_vol_mult }
    }

    /// 策略 B/C 暴跌互斥门控（V3.4）：持仓含 C 或 BTC 处于暴跌守卫体制时暂停新开 B 单。
    pub fn b_paused_by_cb_mutex(&self, has_open_c: bool, btc_crash_guard_active: bool) -> bool {
        self.b_cb_mutex_pause && (has_open_c || btc_crash_guard_active)
    }

    /// 策略 B 持仓浮亏遇 BTC 3h 急拉主动撤离触发条件（V3.5，严格因果已收盘 BTC 3h 涨幅）。
    pub fn b_evac_triggered(&self, btc_ret3h: f64) -> bool {
        self.b_btc_3h_evac_pct > 0.0 && btc_ret3h.is_finite() && btc_ret3h >= self.b_btc_3h_evac_pct
    }

    /// 策略 B 急拉避险统一门控（V3.6.3）：BTC 6h 涨幅达 `b_btc_surge_guard_pct` 或 BTC 3h 涨幅触发 `b_evac_triggered` 时统一拦截新开 B 单，
    /// 杜绝 `B_V_EXIT` 平仓同一整点反手重开新 B 空单。
    pub fn b_surge_guard_triggered(&self, btc_ret3h: f64, btc_ret6h: f64) -> bool {
        (self.b_btc_surge_guard_pct > 0.0 && btc_ret6h.is_finite() && btc_ret6h >= self.b_btc_surge_guard_pct)
            || self.b_evac_triggered(btc_ret3h)
    }

    /// 策略 D 在当前 BTC 宏观体制下的风险缩放倍数（V3.6：`btc_ema168 < btc_ema336` 时按 `d_btc_down_scale` 缩放，否则 1.0）。
    /// EMA 尚未就绪（<= 0 或非有限数）时保守返回 1.0，避免冷启动误触发。
    pub fn d_regime_risk_scale(&self, btc_ema168: f64, btc_ema336: f64) -> f64 {
        if btc_ema168.is_finite()
            && btc_ema336.is_finite()
            && btc_ema168 > 0.0
            && btc_ema336 > 0.0
            && btc_ema168 < btc_ema336
        {
            self.d_btc_down_scale
        } else {
            1.0
        }
    }

    /// V3.1 分策略单笔风险比例：A/B/C 未单独设置时回落到 `risk_per_trade`，D 与 E 各自独立。
    pub fn risk_per_trade_for(&self, sleeve: &str) -> f64 {
        match sleeve {
            "A" => self.a_risk_per_trade.unwrap_or(self.risk_per_trade),
            "B" => self.b_risk_per_trade.unwrap_or(self.risk_per_trade),
            "C" => self.c_risk_per_trade.unwrap_or(self.risk_per_trade),
            "D" => self.d_risk_per_trade,
            "E" => self.e_risk_per_trade,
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
        if !self.d_btc_down_scale.is_finite() || self.d_btc_down_scale < 0.0 {
            self.d_btc_down_scale = d_d_btc_down_scale();
        }
        self.d_btc_down_scale = self.d_btc_down_scale.clamp(0.0, 1.0);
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
        if !self.a_sniper_oi_drop_pct.is_finite() || self.a_sniper_oi_drop_pct > 0.0 {
            self.a_sniper_oi_drop_pct = d_a_sniper_oi_drop_pct();
        }
        self.a_sniper_oi_drop_pct = self.a_sniper_oi_drop_pct.clamp(-0.30, 0.0);
        if !self.a_sniper_oi_boost.is_finite() || self.a_sniper_oi_boost < 1.0 {
            self.a_sniper_oi_boost = d_a_sniper_oi_boost();
        }
        self.a_sniper_oi_boost = self.a_sniper_oi_boost.clamp(1.0, 2.0);
        if !self.a_sniper_taker_ls_max.is_finite() || self.a_sniper_taker_ls_max <= 0.0 {
            self.a_sniper_taker_ls_max = d_a_sniper_taker_ls_max();
        }
        self.a_sniper_taker_ls_max = self.a_sniper_taker_ls_max.clamp(0.50, 3.0);
        if !self.a_sniper_vol_cut.is_finite() || self.a_sniper_vol_cut < 0.0 {
            self.a_sniper_vol_cut = d_a_sniper_vol_cut();
        }
        self.a_sniper_vol_cut = self.a_sniper_vol_cut.clamp(0.0, 10.0);
        if !self.a_sniper_min_oiv.is_finite() || self.a_sniper_min_oiv < 0.0 {
            self.a_sniper_min_oiv = d_a_sniper_min_oiv();
        }
        self.a_sniper_min_oiv = self.a_sniper_min_oiv.clamp(0.0, 2.0);
        if !self.a_sniper_penalty_mult.is_finite() || self.a_sniper_penalty_mult <= 0.0 {
            self.a_sniper_penalty_mult = d_a_sniper_penalty_mult();
        }
        self.a_sniper_penalty_mult = self.a_sniper_penalty_mult.clamp(0.10, 1.0);
        if !self.a_sniper_min_mult.is_finite() || self.a_sniper_min_mult <= 0.0 {
            self.a_sniper_min_mult = d_a_sniper_min_mult();
        }
        self.a_sniper_min_mult = self.a_sniper_min_mult.clamp(0.05, 1.0);
        if !self.a_sniper_max_mult.is_finite() || self.a_sniper_max_mult < self.a_sniper_min_mult {
            self.a_sniper_max_mult = d_a_sniper_max_mult().max(self.a_sniper_min_mult);
        }
        self.a_sniper_max_mult = self.a_sniper_max_mult.clamp(self.a_sniper_min_mult, 2.0);
        if !self.d_tp1_rr.is_finite() || self.d_tp1_rr < 0.0 {
            self.d_tp1_rr = d_d_tp1_rr();
        }
        if self.d_tp1_rr > 0.0 && self.d_tp1_rr < 0.30 {
            self.d_tp1_rr = 0.0;
        }
        self.d_tp1_rr = self.d_tp1_rr.clamp(0.0, 5.0);
        if !self.d_tp1_frac.is_finite() || self.d_tp1_frac <= 0.0 {
            self.d_tp1_frac = d_d_tp1_frac();
        }
        self.d_tp1_frac = self.d_tp1_frac.clamp(0.10, 0.70);
        if !self.d_tp2_rr.is_finite() || self.d_tp2_rr < 0.0 {
            self.d_tp2_rr = d_d_tp2_rr();
        }
        self.d_tp2_rr = self.d_tp2_rr.clamp(0.0, 10.0);
        if !self.d_tp2_frac.is_finite() || self.d_tp2_frac < 0.0 {
            self.d_tp2_frac = d_d_tp2_frac();
        }
        let max_tp2 = (0.85 - self.d_tp1_frac).max(0.0).min(0.50);
        self.d_tp2_frac = self.d_tp2_frac.clamp(0.0, max_tp2);
        self.d_ema_exit_period = self.d_ema_exit_period.clamp(8, 72);
        self.d_ema_min_hold = self.d_ema_min_hold.clamp(1, 48);
        self.d_max_hold_hours = self.d_max_hold_hours.clamp(24, 336);
        self.d_cooldown_hours = self.d_cooldown_hours.clamp(0, 240);
        self.sleeve_e_max_pos = self.sleeve_e_max_pos.clamp(1, 6);
        if !self.e_risk_per_trade.is_finite() || self.e_risk_per_trade <= 0.0 {
            self.e_risk_per_trade = d_e_rpt();
        }
        self.e_risk_per_trade = self.e_risk_per_trade.clamp(0.001, 0.03);
        if !self.e_max_pos_lev.is_finite() || self.e_max_pos_lev <= 0.0 {
            self.e_max_pos_lev = d_e_max_pos_lev();
        }
        self.e_max_pos_lev = self.e_max_pos_lev.clamp(0.3, 5.0);
        if !self.e_max_gross_lev.is_finite() || self.e_max_gross_lev <= 0.0 {
            self.e_max_gross_lev = d_e_max_gross_lev();
        }
        self.e_max_gross_lev = self.e_max_gross_lev.clamp(0.5, 10.0);
        if !self.e_min_eff_r.is_finite() || self.e_min_eff_r <= 0.0 {
            self.e_min_eff_r = d_e_min_eff_r();
        }
        self.e_min_eff_r = self.e_min_eff_r.clamp(0.20, 1.0);
        if !self.e_min_qv12_usd.is_finite() || self.e_min_qv12_usd <= 0.0 {
            self.e_min_qv12_usd = d_e_min_qv12();
        }
        self.e_min_qv12_usd = self.e_min_qv12_usd.clamp(500_000.0, 100_000_000.0);
        if !self.e_min_sl_pct.is_finite() || self.e_min_sl_pct <= 0.0 {
            self.e_min_sl_pct = d_e_min_sl();
        }
        self.e_min_sl_pct = self.e_min_sl_pct.clamp(0.003, 0.05);
        if !self.e_max_sl_pct.is_finite() || self.e_max_sl_pct <= 0.0 {
            self.e_max_sl_pct = d_e_max_sl();
        }
        self.e_max_sl_pct = self.e_max_sl_pct.clamp(self.e_min_sl_pct + 0.02, 0.45);
        self.e_max_hold_hours = self.e_max_hold_hours.clamp(4, 168);
        self.e_cooldown_hours = self.e_cooldown_hours.clamp(0, 240);
        if !self.e_fc1_age_min_h.is_finite() || self.e_fc1_age_min_h < 4.0 {
            self.e_fc1_age_min_h = d_e_fc1_age_min();
        }
        self.e_fc1_age_min_h = self.e_fc1_age_min_h.clamp(4.0, 168.0);
        if !self.e_fc1_age_max_h.is_finite() || self.e_fc1_age_max_h <= self.e_fc1_age_min_h {
            self.e_fc1_age_max_h = d_e_fc1_age_max().max(self.e_fc1_age_min_h + 6.0);
        }
        self.e_fc1_age_max_h = self.e_fc1_age_max_h.clamp(self.e_fc1_age_min_h + 6.0, 360.0);
        self.e_fc1_win_h = self.e_fc1_win_h.clamp(6, 72);
        if !self.e_fc1_min_funding_bp.is_finite() {
            self.e_fc1_min_funding_bp = d_e_fc1_min_fr_bp();
        }
        self.e_fc1_min_funding_bp = self.e_fc1_min_funding_bp.clamp(-20.0, 50.0);
        if !self.e_fc1_sl_atr.is_finite() || self.e_fc1_sl_atr <= 0.0 {
            self.e_fc1_sl_atr = d_e_fc1_sl_atr();
        }
        self.e_fc1_sl_atr = self.e_fc1_sl_atr.clamp(1.0, 6.0);
        if !self.e_fc1_tp_rr.is_finite() || self.e_fc1_tp_rr <= 0.0 {
            self.e_fc1_tp_rr = d_e_fc1_tp_rr();
        }
        self.e_fc1_tp_rr = self.e_fc1_tp_rr.clamp(0.4, 5.0);
        if !self.e_fc2_age_min_h.is_finite() || self.e_fc2_age_min_h < 4.0 {
            self.e_fc2_age_min_h = d_e_fc2_age_min();
        }
        self.e_fc2_age_min_h = self.e_fc2_age_min_h.clamp(4.0, 168.0);
        if !self.e_fc2_age_max_h.is_finite() || self.e_fc2_age_max_h <= self.e_fc2_age_min_h {
            self.e_fc2_age_max_h = d_e_fc2_age_max().max(self.e_fc2_age_min_h + 6.0);
        }
        self.e_fc2_age_max_h = self.e_fc2_age_max_h.clamp(self.e_fc2_age_min_h + 6.0, 360.0);
        self.e_fc2_win_h = self.e_fc2_win_h.clamp(6, 72);
        if !self.e_fc2_max_funding_bp.is_finite() {
            self.e_fc2_max_funding_bp = d_e_fc2_max_fr_bp();
        }
        self.e_fc2_max_funding_bp = self.e_fc2_max_funding_bp.clamp(-100.0, 5.0);
        if !self.e_fc2_sl_atr.is_finite() || self.e_fc2_sl_atr <= 0.0 {
            self.e_fc2_sl_atr = d_e_fc2_sl_atr();
        }
        self.e_fc2_sl_atr = self.e_fc2_sl_atr.clamp(1.0, 6.0);
        if !self.e_fc2_tp_rr.is_finite() || self.e_fc2_tp_rr <= 0.0 {
            self.e_fc2_tp_rr = d_e_fc2_tp_rr();
        }
        self.e_fc2_tp_rr = self.e_fc2_tp_rr.clamp(0.4, 5.0);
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
        if !self.b_btc_3h_evac_pct.is_finite() || self.b_btc_3h_evac_pct < 0.0 {
            self.b_btc_3h_evac_pct = d_b_btc_3h_evac_pct();
        }
        self.b_btc_3h_evac_pct = self.b_btc_3h_evac_pct.clamp(0.0, 0.20);
        if !self.a_vol_mult.is_finite() || self.a_vol_mult <= 0.0 {
            self.a_vol_mult = d_a_vol_mult();
        }
        self.a_vol_mult = self.a_vol_mult.clamp(0.5, 5.0);
        if !self.a_long_vol_mult.is_finite() || self.a_long_vol_mult <= 0.0 {
            self.a_long_vol_mult = d_a_long_vol_mult();
        }
        self.a_long_vol_mult = self.a_long_vol_mult.clamp(0.5, 5.0);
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

