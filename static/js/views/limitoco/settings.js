import { apiPost, showToast } from "../../core/api.js";
import { esc, fmtNum, fmtUsd } from "../../core/fmt.js";

export function renderSettingsView(ctx) {
  const { root, data: d } = ctx;
  const isLive = d.mode === "live";
  const cfg = d.config || {};
  const presets = d.tier_presets || [];

  root.innerHTML = `
    <div class="ap-page-head">
      <div>
        <h1 class="ap-page-title">策略与风控设置</h1>
        <div class="ap-page-sub">Limit-OCO V3.7 · A 7d突破(75%@1.2R/空SNIPER4F) + B 高胜率急拉空(3h撤离修复) + C G6恐慌狙击多 + D 负费率轧空多 + E 新币0.5~14d双体制(FC1现货空/FC2深负费率多)</div>
      </div>
    </div>

    <div class="ap-settings-grid">
      <div class="ap-stack">
        <section class="ap-card">
          <div class="ap-card-head">
            <div>
              <h2 class="ap-card-title">风险档位预设</h2>
              <div class="ap-card-sub">选择固定 R 风险档位，支持随时平滑切换</div>
            </div>
            <input type="hidden" id="lo-f-tier" value="${esc(cfg.risk_tier || "1.0x")}" />
          </div>
          <div class="tier-grid" id="lo-tiers">
            ${presets.map((p) => `
              <button type="button" class="tier-card ${cfg.risk_tier === p.id ? "active" : ""}" data-tier="${esc(p.id)}">
                <div class="ap-sleeve-top">
                  <strong style="font-size:14px">${esc(p.label)}</strong>
                  <span class="pill blue">${p.a_risk_per_trade != null ? [p.a_risk_per_trade, p.b_risk_per_trade, p.c_risk_per_trade, p.d_risk_per_trade].map((v) => (v * 100).toFixed(2).replace(/0$/, "")).join("/") : (p.risk_per_trade * 100).toFixed(1)}%R</span>
                </div>
                <div class="tier-metrics">
                  <span>年化 <b>+${p.bt_ann_pct}%</b></span>
                  <span>夏普 <b>${p.bt_sharpe}</b></span>
                  <span>${p.a_risk_per_trade != null ? "Stress " : ""}回撤 <b>-${p.bt_max_dd_pct}%</b></span>
                  <span>35月 <b>+${p.bt_ret_35m_pct}%</b></span>
                </div>
              </button>
            `).join("")}
          </div>
        </section>

        <section class="ap-card">
          <div class="ap-card-head">
            <div>
              <h2 class="ap-card-title">精细参数</h2>
              <div class="ap-card-sub">策略 A (阶梯 1.2R/1.8R) + 策略 B (反比SL) + 策略 C (G6暴跌狙击多) + 策略 D (负费率轧空 · Top150 · EMA18 追踪)</div>
            </div>
            <button type="button" class="pm-btn sm" id="lo-btn-def">恢复 1.0x 默认</button>
          </div>
          <div class="form-grid">
            <div class="field"><label>${isLive ? "记账起点本金 (USDT)" : "影子本金 (USDT)"}</label><input id="lo-f-cap" type="number" step="500" min="100" value="${cfg.capital ?? 10000}" /></div>
            <div class="field"><label>单笔风险 1R (%)</label><input id="lo-f-rpt" type="number" step="0.1" min="0.2" max="5" value="${((cfg.risk_per_trade ?? 0.008) * 100).toFixed(2)}" /></div>
            <div class="field"><label>A 独立 1R (%，空=统一)</label><input id="lo-f-arpt" type="number" step="0.05" min="0.1" max="5" placeholder="统一" value="${cfg.a_risk_per_trade != null ? (cfg.a_risk_per_trade * 100).toFixed(2) : ""}" /></div>
            <div class="field"><label>B 独立 1R (%，空=统一)</label><input id="lo-f-brpt" type="number" step="0.05" min="0.1" max="5" placeholder="统一" value="${cfg.b_risk_per_trade != null ? (cfg.b_risk_per_trade * 100).toFixed(2) : ""}" /></div>
            <div class="field"><label>C 独立 1R (%，空=统一)</label><input id="lo-f-crpt" type="number" step="0.05" min="0.1" max="5" placeholder="统一" value="${cfg.c_risk_per_trade != null ? (cfg.c_risk_per_trade * 100).toFixed(2) : ""}" /></div>
            <div class="field"><label>单仓杠杆上限 (x)</label><input id="lo-f-poslev" type="number" step="0.1" min="0.5" max="10" value="${cfg.max_pos_lev ?? 1.5}" /></div>
            <div class="field"><label>总杠杆上限 (x)</label><input id="lo-f-grosslev" type="number" step="0.5" min="1" max="20" value="${cfg.max_total_gross_lev ?? 4.5}" /></div>
            <div class="field"><label>A 最大止损 (%)</label><input id="lo-f-maxsl" type="number" step="1" min="4" max="25" value="${((cfg.max_sl_pct ?? 0.14) * 100).toFixed(1)}" /></div>
            <div class="field"><label>B 最大止损 (%)</label><input id="lo-f-bmaxsl" type="number" step="1" min="6" max="30" value="${((cfg.b_max_sl_pct ?? 0.20) * 100).toFixed(1)}" /></div>
            <div class="field"><label>A 空单量比 (x)</label><input id="lo-f-avolm" type="number" step="0.05" min="0.5" max="5" value="${(cfg.a_vol_mult ?? 1.2).toFixed(2)}" /></div>
            <div class="field"><label>A 多单量比 (x)</label><input id="lo-f-alvolm" type="number" step="0.05" min="0.5" max="5" value="${(cfg.a_long_vol_mult ?? 2.5).toFixed(2)}" /></div>
            <div class="field"><label>A 阶梯 TP1 (R)</label><input id="lo-f-atp1" type="number" step="0.1" min="0.4" max="5" value="${(cfg.a_tp1_rr ?? 1.2).toFixed(1)}" /></div>
            <div class="field"><label>A 阶梯 TP2 (R)</label><input id="lo-f-atp2" type="number" step="0.1" min="0" max="8" value="${(cfg.a_tp2_rr ?? 1.8).toFixed(1)}" /></div>
            <div class="field"><label>A TP1 落袋比例 (%)</label><input id="lo-f-atp1frac" type="number" step="5" min="10" max="100" value="${Math.round((cfg.a_tp1_frac ?? 0.75) * 100)}" /></div>
            <div class="field"><label>A 多单同向上限</label><input id="lo-f-assl" type="number" min="1" max="6" value="${cfg.sleeve_a_max_same_side ?? 2}" /></div>
            <div class="field"><label>A 空单同向上限</label><input id="lo-f-asss" type="number" min="1" max="6" value="${cfg.sleeve_a_max_same_side_short ?? 3}" /></div>
            <div class="field"><label>单币冷却 (h)</label><input id="lo-f-cool" type="number" step="6" min="0" max="240" value="${cfg.cooldown_hours ?? 72}" /></div>
            <div class="field"><label>UTC 日内熔断 (R)</label><input id="lo-f-brk" type="number" step="0.5" min="0" max="20" value="${cfg.daily_loss_limit_r ?? 6.0}" /></div>
            <div class="field"><label>B 日RSI2下限</label><input id="lo-f-brsi" type="number" step="0.5" min="50" max="99" value="${(cfg.b_rsi2_min ?? 87.5).toFixed(1)}" /></div>
            <div class="field"><label>B 反比仓位基准SL (%)</label><input id="lo-f-binvsl" type="number" step="0.5" min="0" max="30" value="${((cfg.b_inv_sl_ref ?? 0.09) * 100).toFixed(1)}" /></div>
            <div class="field"><label>B BTC6h急拉守卫 (%)</label><input id="lo-f-bsurge" type="number" step="0.5" min="0" max="30" value="${((cfg.b_btc_surge_guard_pct ?? 0.02) * 100).toFixed(1)}" /></div>
            <div class="field"><label>B BTC3h浮亏撤离 (%，0=关)</label><input id="lo-f-bevac" type="number" step="0.1" min="0" max="20" value="${((cfg.b_btc_3h_evac_pct ?? 0.025) * 100).toFixed(1)}" /></div>
            <div class="field"><label>B 6h-OI 暴增阈值 (%，0=关)</label><input id="lo-f-boichg" type="number" step="0.1" min="0" max="20" value="${((cfg.b_oi_surge_chg6_pct ?? 0.01) * 100).toFixed(1)}" /></div>
            <div class="field"><label>B OI 暴增缩仓倍数 (x)</label><input id="lo-f-boimult" type="number" step="0.05" min="0.1" max="1" value="${(cfg.b_oi_surge_risk_mult ?? 0.5).toFixed(2)}" /></div>
            <div class="field"><label>B 跑飞撤单 (%)</label><input id="lo-f-brun" type="number" step="5" min="10" max="100" value="${Math.round((cfg.b_pend_runaway_frac ?? 0.6) * 100)}" /></div>
            <div class="field"><label>最大并发持仓</label><input id="lo-f-maxpos" type="number" min="1" max="12" value="${cfg.max_total_positions ?? 5}" /></div>
            <div class="field"><label>策略 B 槽位上限</label><input id="lo-f-bmax" type="number" min="1" max="6" value="${cfg.sleeve_b_max_pos ?? 2}" /></div>
            <div class="field"><label>策略 C 槽位上限</label><input id="lo-f-cmax" type="number" min="1" max="6" value="${cfg.sleeve_c_max_pos ?? 3}" /></div>
            <div class="field"><label>C 币种24h跌幅 (%)</label><input id="lo-f-cdrop" type="number" step="1" min="3" max="40" value="${((cfg.c_coin_drop24_pct ?? 0.10) * 100).toFixed(0)}" /></div>
            <div class="field"><label>C 日RSI2上限</label><input id="lo-f-crsi" type="number" step="1" min="1" max="100" value="${(cfg.c_rsi2_max ?? 10).toFixed(0)}" /></div>
            <div class="field"><label>C 挂单偏移 (ATR)</label><input id="lo-f-clim" type="number" step="0.05" min="0.1" max="2.5" value="${(cfg.c_limit_atr ?? 0.75).toFixed(2)}" /></div>
            <div class="field"><label>C 止盈目标 (R)</label><input id="lo-f-ctp" type="number" step="0.05" min="0.25" max="3.0" value="${(cfg.c_tp_rr ?? 0.50).toFixed(2)}" /></div>
            <div class="field"><label>策略 D 独立槽位</label><input id="lo-f-dmax" type="number" min="1" max="5" value="${cfg.sleeve_d_max_pos ?? 2}" /></div>
            <div class="field"><label>D 单笔风险 1R (%)</label><input id="lo-f-drpt" type="number" step="0.1" min="0.2" max="2.5" value="${((cfg.d_risk_per_trade ?? 0.005) * 100).toFixed(2)}" /></div>
            <div class="field"><label>D Top-N 池</label><input id="lo-f-dtopn" type="number" step="10" min="50" max="200" value="${cfg.d_top_n_liquid ?? 150}" /></div>
            <div class="field"><label>D 费率上限 (bp)</label><input id="lo-f-dfund" type="number" step="0.25" min="-20" max="0" value="${(cfg.d_max_funding_bp ?? -0.75).toFixed(2)}" /></div>
            <div class="field"><label>D 最小 OI/24h成交额比 (0=关)</label><input id="lo-f-doiv" type="number" step="0.01" min="0" max="1" value="${(cfg.d_min_oi_to_vol24 ?? 0.12).toFixed(2)}" /></div>
            <div class="field"><label>D 最大止损 (%)</label><input id="lo-f-dmaxsl" type="number" step="1" min="3" max="35" value="${((cfg.d_max_sl_pct ?? 0.08) * 100).toFixed(1)}" /></div>
            <div class="field"><label>D BTC空头缩仓倍数 (x，0=停开)</label><input id="lo-f-ddownscale" type="number" step="0.05" min="0" max="1" value="${(cfg.d_btc_down_scale ?? 0.5).toFixed(2)}" /></div>
            <div class="field"><label>D TP1 止盈目标 (R，0=关)</label><input id="lo-f-dtp1rr" type="number" step="0.1" min="0" max="5" value="${(cfg.d_tp1_rr ?? 1.4).toFixed(1)}" /></div>
            <div class="field"><label>D TP1 落袋比例 (%)</label><input id="lo-f-dtp1frac" type="number" step="5" min="10" max="70" value="${Math.round((cfg.d_tp1_frac ?? 0.3) * 100)}" /></div>
            <div class="field"><label>D TP2 止盈目标 (R，0=关)</label><input id="lo-f-dtp2rr" type="number" step="0.1" min="0" max="10" value="${(cfg.d_tp2_rr ?? 3.0).toFixed(1)}" /></div>
            <div class="field"><label>D TP2 落袋比例 (%)</label><input id="lo-f-dtp2frac" type="number" step="5" min="0" max="50" value="${Math.round((cfg.d_tp2_frac ?? 0.3) * 100)}" /></div>
            <div class="field"><label>D 离场 EMA (h)</label><input id="lo-f-dema" type="number" step="1" min="6" max="48" value="${cfg.d_ema_exit_period ?? 18}" /></div>
            <div class="field"><label>D EMA 最小持仓 (h)</label><input id="lo-f-demamin" type="number" step="1" min="1" max="48" value="${cfg.d_ema_min_hold ?? 3}" /></div>
            <div class="field"><label>策略 E 新币独立槽位</label><input id="lo-f-emax" type="number" min="1" max="6" value="${cfg.sleeve_e_max_pos ?? 3}" /></div>
            <div class="field"><label>E 新币单笔风险 1R (%)</label><input id="lo-f-erpt" type="number" step="0.1" min="0.1" max="2.5" value="${((cfg.e_risk_per_trade ?? 0.005) * 100).toFixed(2)}" /></div>
            <div class="field"><label>E 12h成交额门槛 ($M)</label><input id="lo-f-eqv12" type="number" step="0.5" min="0.5" max="50" value="${((cfg.e_min_qv12_usd ?? 5000000) / 1e6).toFixed(1)}" /></div>
            <div class="field"><label>E 最长持仓 (h)</label><input id="lo-f-ehold" type="number" step="2" min="4" max="72" value="${cfg.e_max_hold_hours ?? 24}" /></div>
            <div class="field"><label>E FC1 止盈目标 (R)</label><input id="lo-f-efc1tp" type="number" step="0.1" min="0.5" max="4" value="${(cfg.e_fc1_tp_rr ?? 1.3).toFixed(1)}" /></div>
            <div class="field"><label>E FC2 费率上限 (bp)</label><input id="lo-f-efc2fund" type="number" step="1" min="-50" max="0" value="${(cfg.e_fc2_max_funding_bp ?? -10.0).toFixed(1)}" /></div>
            <div class="field"><label>E FC2 止盈目标 (R)</label><input id="lo-f-efc2tp" type="number" step="0.1" min="0.5" max="4" value="${(cfg.e_fc2_tp_rr ?? 1.4).toFixed(1)}" /></div>
            <div class="field"><label>A-C Top-N 流动性池</label><input id="lo-f-topn" type="number" step="5" min="20" max="150" value="${cfg.top_n_liquid ?? 80}" /></div>
            <div class="field" style="grid-column: 1 / -1"><label>行情代理 URL</label><input id="lo-f-proxy" type="text" value="${esc(cfg.proxy_url || "")}" placeholder="直连留空" /></div>
          </div>
          <div class="check-grid">
            <label class="check-row"><div><strong>复利滚存</strong><small>1R 随权益自动缩放</small></div><input id="lo-f-comp" type="checkbox" ${cfg.compounding !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>策略 A · 7d 突破</strong><small>量比 多2.5/空1.2x · 对称费率 ≤0/≥0 · 阶梯 1.2R/1.8R</small></div><input id="lo-f-ena" type="checkbox" ${cfg.enabled_a !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>策略 B · 3d 急拉空</strong><small>RSI2≥87.5 · 反比SL仓位 · BTC6h守卫</small></div><input id="lo-f-enb" type="checkbox" ${cfg.enabled_b !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>B/C 暴跌互斥保护</strong><small>持 C 仓或 BTC 24h≤-6% 时暂停新挂 B 单，防双向共振回撤</small></div><input id="lo-f-bcbmut" type="checkbox" ${cfg.b_cb_mutex_pause !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>策略 C · G6 恐慌狙击多</strong><small>BTC≤-6% · 币种≤-10% · 负费率 · 4ATR/0.5R</small></div><input id="lo-f-enc" type="checkbox" ${cfg.enabled_c !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>策略 D · 负费率轧空多</strong><small>Top150纯加密 · 费率≤-0.75bp · 市价+EMA18</small></div><input id="lo-f-end" type="checkbox" ${cfg.enabled_d !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>D 仅限 8h 结算周期</strong><small>排除币安提频至 1h/4h 的极端妖币</small></div><input id="lo-f-d8h" type="checkbox" ${cfg.d_only_8h_funding !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>A 空单 SNIPER_4F 动态权重</strong><small>OI6h/TakerLS/量比/OI密度 4 因子缩放 [0.2x, 1.4x]</small></div><input id="lo-f-asniper" type="checkbox" ${cfg.a_sniper_enabled !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>A SNIPER_4F 影子观察模式</strong><small>开启后仅打日志不改实盘仓位，默认关闭(直接生效)</small></div><input id="lo-f-asnipershadow" type="checkbox" ${cfg.a_sniper_shadow_only ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>策略 E · 新币 0.5~14d 双体制</strong><small>独立 3 仓 · 最长 24h · 防蚂蚁仓 ≥0.65R · 与老币零冲突</small></div><input id="lo-f-ene" type="checkbox" ${cfg.enabled_e !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>E 子策略 FC1 · 有现货新币破低空</strong><small>18~168h · 有币安现货 · 费率≥0 · 2.5ATR12/1.3R</small></div><input id="lo-f-efc1" type="checkbox" ${cfg.e_fc1_enabled !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>E 子策略 FC2 · 深负费率新币轧空多</strong><small>12~336h · 费率≤-10bp · 破12h高 · 2.4ATR12/1.4R</small></div><input id="lo-f-efc2" type="checkbox" ${cfg.e_fc2_enabled !== false ? "checked" : ""} /></label>
            <label class="check-row"><div><strong>E 实盘影子观察模式</strong><small>开启后实盘仅记录新币触发信号不发真实单，默认关闭</small></div><input id="lo-f-eshadow" type="checkbox" ${cfg.e_shadow_only ? "checked" : ""} /></label>
          </div>
        </section>
      </div>

      <aside class="ap-sticky">
        <div class="ap-card" style="padding:22px 24px">
          <div class="ap-seg full" style="margin-bottom:18px">
            <button type="button" id="btn-mode-live" class="${isLive ? "active-live" : ""}">币安实盘</button>
            <button type="button" id="btn-mode-shadow" class="${!isLive ? "active-shadow" : ""}">影子模拟</button>
          </div>

          <div class="ap-eyebrow" style="margin-bottom:12px">实时风控试算</div>
          <div class="ap-kv-rows" id="lo-sim" style="margin-bottom:20px"></div>

          <div style="display:flex;flex-direction:column;gap:8px">
            <button type="button" class="pm-btn primary lg block" id="lo-btn-save">保存配置</button>
            <button type="button" class="pm-btn sm block" id="lo-btn-reset">重置当前账本</button>
          </div>
        </div>

        <div class="ap-card" style="padding:22px 24px">
          <div class="ap-hero-top" style="margin-bottom:8px">
            <h2 class="ap-card-title" style="font-size:15px">币安 API 连接</h2>
            <span class="pill ${d.api_configured ? "pos" : "warn"}">${d.api_configured ? "已配置" : "未配置"}</span>
          </div>
          <div class="ap-card-sub" style="margin-bottom:14px">
            ${d.api_configured ? `Key: <code>${esc(d.masked_key)}</code>` : "请在服务端设置 BINANCE_API_KEY / SECRET"}
          </div>
          ${ctx.preflightMsg ? `<div class="pm-banner ${ctx.preflightOk ? "pos" : "neg"}" style="margin-bottom:12px;padding:9px 12px;font-size:12px"><span>${esc(ctx.preflightMsg)}</span></div>` : ""}
          <button type="button" class="pm-btn sm block" id="btn-preflight">测试币安连接</button>
        </div>
      </aside>
    </div>
  `;

  const updateSim = () => {
    const cap = Math.max(100, Number(document.getElementById("lo-f-cap")?.value) || 10000);
    const rpt = Math.max(0.2, Number(document.getElementById("lo-f-rpt")?.value) || 0.8) / 100;
    const posLev = Math.max(0.5, Number(document.getElementById("lo-f-poslev")?.value) || 1.5);
    const grossLev = Math.max(1, Number(document.getElementById("lo-f-grosslev")?.value) || 4.5);
    const brkR = Math.max(0, Number(document.getElementById("lo-f-brk")?.value) || 6.0);
    const aTp1 = Math.max(0.4, Number(document.getElementById("lo-f-atp1")?.value) || 1.2);
    const aTp2 = Math.max(0, Number(document.getElementById("lo-f-atp2")?.value) || 0);
    const aBlendR = aTp2 > aTp1 ? 0.5 * (aTp1 + aTp2) : aTp1;
    const aTpLbl = aTp2 > aTp1 ? `策略 A 阶梯 (${aTp1.toFixed(1)}/${aTp2.toFixed(1)}R)` : `策略 A 止盈 (${aTp1.toFixed(1)}R)`;
    const cTp = Math.max(0.25, Number(document.getElementById("lo-f-ctp")?.value) || 0.50);
    const dRpt = Math.max(0.2, Number(document.getElementById("lo-f-drpt")?.value) || 0.5) / 100;
    const eRpt = Math.max(0.1, Number(document.getElementById("lo-f-erpt")?.value) || 0.5) / 100;
    const sOf = (k) => { const v = Number(document.getElementById(`lo-f-${k}rpt`)?.value); return v > 0 ? v / 100 : rpt; };
    const oneR = cap * sOf("a");
    const bOneR = cap * sOf("b");
    const cOneR = cap * sOf("c");
    const dOneR = cap * dRpt;
    const eOneR = cap * eRpt;
    const sim = document.getElementById("lo-sim");
    if (sim) {
      sim.innerHTML = `
        <div class="ap-kv"><span class="k">A/B/C 单笔止损 (1R)</span><span class="v warn">-${fmtUsd(oneR, 0)} / -${fmtUsd(bOneR, 0)} / -${fmtUsd(cOneR, 0)}</span></div>
        <div class="ap-kv"><span class="k">策略 D 轧空 / E 新币 1R</span><span class="v"><b style="color:var(--purple)">-${fmtUsd(dOneR, 0)}</b> / <b style="color:var(--cyan)">-${fmtUsd(eOneR, 0)}</b></span></div>
        <div class="ap-kv"><span class="k">${aTpLbl}</span><span class="v pos">+${fmtUsd(oneR * aBlendR)}</span></div>
        <div class="ap-kv"><span class="k">策略 B 止盈 (0.40R)</span><span class="v info">+${fmtUsd(bOneR * 0.4)}</span></div>
        <div class="ap-kv"><span class="k">策略 C 止盈 (${cTp.toFixed(2)}R)</span><span class="v pos">+${fmtUsd(cOneR * cTp)}</span></div>
        <div class="ap-kv"><span class="k">单仓 / 总名义</span><span class="v">${fmtUsd(cap * posLev, 0)} / ${fmtUsd(cap * grossLev, 0)}</span></div>
        <div class="ap-kv"><span class="k">日内熔断 (-${fmtNum(brkR, 1)}R)</span><span class="v neg">-${fmtUsd(oneR * brkR)}</span></div>
      `;
    }
  };
  updateSim();

  ["lo-f-cap", "lo-f-rpt", "lo-f-arpt", "lo-f-brpt", "lo-f-crpt", "lo-f-drpt", "lo-f-erpt", "lo-f-poslev", "lo-f-grosslev", "lo-f-brk", "lo-f-atp1", "lo-f-atp2", "lo-f-ctp"].forEach((id) => {
    document.getElementById(id)?.addEventListener("input", updateSim);
  });

  root.querySelectorAll("#lo-tiers [data-tier]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const p = presets.find((x) => x.id === btn.dataset.tier);
      if (!p) return;
      document.getElementById("lo-f-tier").value = p.id;
      document.getElementById("lo-f-rpt").value = (p.risk_per_trade * 100).toFixed(2);
      document.getElementById("lo-f-poslev").value = p.max_pos_lev;
      document.getElementById("lo-f-grosslev").value = p.max_total_gross_lev;
      ["a", "b", "c"].forEach((k) => {
        const el = document.getElementById(`lo-f-${k}rpt`);
        const v = p[`${k}_risk_per_trade`];
        if (el) el.value = v != null ? (v * 100).toFixed(2) : "";
      });
      if (p.d_risk_per_trade != null) document.getElementById("lo-f-drpt").value = (p.d_risk_per_trade * 100).toFixed(2);
      root.querySelectorAll("#lo-tiers .tier-card").forEach((c) => c.classList.toggle("active", c === btn));
      updateSim();
    });
  });

  document.getElementById("btn-preflight")?.addEventListener("click", async () => {
    if (ctx.isBusy()) return;
    ctx.setBusy(true);
    try {
      const rep = await apiPost("/api/limitoco/preflight", {});
      const msg = rep.message || (rep.ok ? "连接成功" : "连接失败");
      ctx.setPreflight(!!rep.ok, msg);
      showToast(msg, rep.ok ? "pos" : "neg", 4500);
      if (ctx.isTab("settings")) ctx.renderSettings();
    } catch (e) {
      ctx.setPreflight(false, e.message);
      if (ctx.isTab("settings")) ctx.renderSettings();
    } finally {
      ctx.setBusy(false);
    }
  });

  document.getElementById("btn-mode-shadow")?.addEventListener("click", () => ctx.switchMode("shadow"));
  document.getElementById("btn-mode-live")?.addEventListener("click", () => ctx.switchMode("live"));

  document.getElementById("lo-btn-reset")?.addEventListener("click", () => {
    const cap = Math.max(100, Number(document.getElementById("lo-f-cap")?.value) || 10000);
    if (confirm(`确认以 ${fmtUsd(cap, 0)} 重置当前账本？`)) {
      ctx.runAction("/api/limitoco/reset", { capital: cap }, "账本已重置");
    }
  });

  document.getElementById("lo-btn-def")?.addEventListener("click", () => {
    const def = presets.find((x) => x.id === "1.0x");
    if (def) {
      document.getElementById("lo-f-tier").value = "1.0x";
      document.getElementById("lo-f-rpt").value = (def.risk_per_trade * 100).toFixed(2);
      document.getElementById("lo-f-poslev").value = def.max_pos_lev;
      document.getElementById("lo-f-grosslev").value = def.max_total_gross_lev;
      ["a", "b", "c"].forEach((k) => { const el = document.getElementById(`lo-f-${k}rpt`); if (el) el.value = ""; });
    }
    document.getElementById("lo-f-maxsl").value = "14.0";
    document.getElementById("lo-f-bmaxsl").value = "20.0";
    document.getElementById("lo-f-avolm").value = "1.20";
    const alVolEl = document.getElementById("lo-f-alvolm");
    if (alVolEl) alVolEl.value = "2.50";
    const bCbMutEl = document.getElementById("lo-f-bcbmut");
    if (bCbMutEl) bCbMutEl.checked = true;
    document.getElementById("lo-f-atp1").value = "1.2";
    document.getElementById("lo-f-atp2").value = "1.8";
    const aTp1FracEl = document.getElementById("lo-f-atp1frac");
    if (aTp1FracEl) aTp1FracEl.value = "75";
    document.getElementById("lo-f-assl").value = "2";
    document.getElementById("lo-f-asss").value = "3";
    document.getElementById("lo-f-cool").value = "72";
    document.getElementById("lo-f-brk").value = "6.0";
    document.getElementById("lo-f-brsi").value = "87.5";
    document.getElementById("lo-f-binvsl").value = "9.0";
    document.getElementById("lo-f-bsurge").value = "2.0";
    const bEvacEl = document.getElementById("lo-f-bevac");
    if (bEvacEl) bEvacEl.value = "2.5";
    document.getElementById("lo-f-boichg").value = "1.0";
    document.getElementById("lo-f-boimult").value = "0.50";
    document.getElementById("lo-f-doiv").value = "0.12";
    const dMaxSlEl = document.getElementById("lo-f-dmaxsl");
    if (dMaxSlEl) dMaxSlEl.value = "8.0";
    const dDownEl = document.getElementById("lo-f-ddownscale");
    if (dDownEl) dDownEl.value = "0.50";
    document.getElementById("lo-f-dtp1rr").value = "1.4";
    document.getElementById("lo-f-dtp1frac").value = "30";
    const dTp2RrEl = document.getElementById("lo-f-dtp2rr");
    if (dTp2RrEl) dTp2RrEl.value = "3.0";
    const dTp2FracEl = document.getElementById("lo-f-dtp2frac");
    if (dTp2FracEl) dTp2FracEl.value = "30";
    const dEmaMinEl = document.getElementById("lo-f-demamin");
    if (dEmaMinEl) dEmaMinEl.value = "3";
    const asniperEl = document.getElementById("lo-f-asniper");
    if (asniperEl) asniperEl.checked = true;
    const ashadowEl = document.getElementById("lo-f-asnipershadow");
    if (ashadowEl) ashadowEl.checked = false;
    document.getElementById("lo-f-brun").value = "60";
    document.getElementById("lo-f-maxpos").value = "5";
    document.getElementById("lo-f-bmax").value = "2";
    document.getElementById("lo-f-cmax").value = "3";
    document.getElementById("lo-f-cdrop").value = "10";
    document.getElementById("lo-f-crsi").value = "10";
    document.getElementById("lo-f-clim").value = "0.75";
    document.getElementById("lo-f-ctp").value = "0.50";
    document.getElementById("lo-f-dmax").value = "2";
    document.getElementById("lo-f-drpt").value = "0.50";
    document.getElementById("lo-f-dtopn").value = "150";
    document.getElementById("lo-f-dfund").value = "-0.75";
    document.getElementById("lo-f-dema").value = "18";
    const eMaxEl = document.getElementById("lo-f-emax");
    if (eMaxEl) eMaxEl.value = "3";
    const eRptEl = document.getElementById("lo-f-erpt");
    if (eRptEl) eRptEl.value = "0.50";
    const eQv12El = document.getElementById("lo-f-eqv12");
    if (eQv12El) eQv12El.value = "5.0";
    const eHoldEl = document.getElementById("lo-f-ehold");
    if (eHoldEl) eHoldEl.value = "24";
    const eFc1TpEl = document.getElementById("lo-f-efc1tp");
    if (eFc1TpEl) eFc1TpEl.value = "1.3";
    const eFc2FundEl = document.getElementById("lo-f-efc2fund");
    if (eFc2FundEl) eFc2FundEl.value = "-10.0";
    const eFc2TpEl = document.getElementById("lo-f-efc2tp");
    if (eFc2TpEl) eFc2TpEl.value = "1.4";
    const eneEl = document.getElementById("lo-f-ene");
    if (eneEl) eneEl.checked = true;
    const efc1El = document.getElementById("lo-f-efc1");
    if (efc1El) efc1El.checked = true;
    const efc2El = document.getElementById("lo-f-efc2");
    if (efc2El) efc2El.checked = true;
    const eshadowEl = document.getElementById("lo-f-eshadow");
    if (eshadowEl) eshadowEl.checked = false;
    document.getElementById("lo-f-topn").value = "80";
    updateSim();
    showToast("已恢复 1.0x 默认值，请点击保存", "info");
  });

  document.getElementById("lo-btn-save")?.addEventListener("click", () => {
    const bMax = parseInt(document.getElementById("lo-f-bmax")?.value || "2", 10);
    const aSsLong = parseInt(document.getElementById("lo-f-assl")?.value || "2", 10);
    const aSsShort = parseInt(document.getElementById("lo-f-asss")?.value || "3", 10);
    const aVolMult = Number(document.getElementById("lo-f-avolm")?.value) || 1.2;
    const aLongVolMult = Number(document.getElementById("lo-f-alvolm")?.value) || 2.5;
    const aTp1 = Number(document.getElementById("lo-f-atp1")?.value) || 1.2;
    const aTp2Raw = Number(document.getElementById("lo-f-atp2")?.value);
    const aTp2 = Number.isFinite(aTp2Raw) ? aTp2Raw : 1.8;
    const aTp1FracRaw = Number(document.getElementById("lo-f-atp1frac")?.value);
    const aTp1Frac = Number.isFinite(aTp1FracRaw) && aTp1FracRaw > 0 ? Math.min(1.0, Math.max(0.1, aTp1FracRaw / 100)) : 0.75;
    const bRsiMin = Number(document.getElementById("lo-f-brsi")?.value) || 87.5;
    const bInvSlRaw = Number(document.getElementById("lo-f-binvsl")?.value);
    const bInvSlRef = Number.isFinite(bInvSlRaw) ? Math.max(0, bInvSlRaw) / 100 : 0.09;
    const bSurgeRaw = Number(document.getElementById("lo-f-bsurge")?.value);
    const bSurgePct = Number.isFinite(bSurgeRaw) ? Math.max(0, bSurgeRaw) / 100 : 0.02;
    const bEvacRaw = Number(document.getElementById("lo-f-bevac")?.value);
    const bEvacPct = Number.isFinite(bEvacRaw) ? Math.max(0, bEvacRaw) / 100 : 0.025;
    const bOiChgRaw = Number(document.getElementById("lo-f-boichg")?.value);
    const bOiChgPct = Number.isFinite(bOiChgRaw) ? Math.max(0, bOiChgRaw) / 100 : 0.01;
    const bOiMultRaw = Number(document.getElementById("lo-f-boimult")?.value);
    const bOiMult = Number.isFinite(bOiMultRaw) && bOiMultRaw > 0 ? Math.min(1, Math.max(0.1, bOiMultRaw)) : 0.5;
    const dOivRaw = Number(document.getElementById("lo-f-doiv")?.value);
    const dMinOiv = Number.isFinite(dOivRaw) ? Math.max(0, dOivRaw) : 0.12;
    const dMaxSlRaw = Number(document.getElementById("lo-f-dmaxsl")?.value);
    const dMaxSlPct = Number.isFinite(dMaxSlRaw) && dMaxSlRaw > 0 ? Math.min(0.35, Math.max(0.03, dMaxSlRaw / 100)) : 0.08;
    const dDownScaleStr = document.getElementById("lo-f-ddownscale")?.value?.trim();
    const dDownScaleRaw = dDownScaleStr === "" || dDownScaleStr == null ? NaN : Number(dDownScaleStr);
    const dDownScale = Number.isFinite(dDownScaleRaw) ? Math.min(1, Math.max(0, dDownScaleRaw)) : 0.50;
    const dTp1RrRaw = Number(document.getElementById("lo-f-dtp1rr")?.value);
    const dTp1Rr = Number.isFinite(dTp1RrRaw) ? Math.max(0, dTp1RrRaw) : 1.4;
    const dTp1FracRaw = Number(document.getElementById("lo-f-dtp1frac")?.value);
    const dTp1Frac = Number.isFinite(dTp1FracRaw) && dTp1FracRaw > 0 ? Math.min(0.7, Math.max(0.1, dTp1FracRaw / 100)) : 0.30;
    const dTp2RrStr = document.getElementById("lo-f-dtp2rr")?.value?.trim();
    const dTp2RrRaw = dTp2RrStr === "" || dTp2RrStr == null ? NaN : Number(dTp2RrStr);
    const dTp2Rr = Number.isFinite(dTp2RrRaw) ? Math.min(10, Math.max(0, dTp2RrRaw)) : 3.0;
    const dTp2FracStr = document.getElementById("lo-f-dtp2frac")?.value?.trim();
    const dTp2FracRaw = dTp2FracStr === "" || dTp2FracStr == null ? NaN : Number(dTp2FracStr);
    const dTp2Frac = Number.isFinite(dTp2FracRaw) ? Math.min(0.5, Math.max(0, dTp2FracRaw / 100)) : 0.30;
    const dEmaMinHold = Math.max(1, parseInt(document.getElementById("lo-f-demamin")?.value || "3", 10) || 3);
    const payload = {
      risk_tier: document.getElementById("lo-f-tier")?.value || "1.0x",
      capital: Number(document.getElementById("lo-f-cap")?.value) || 10000,
      risk_per_trade: (Number(document.getElementById("lo-f-rpt")?.value) || 0.8) / 100,
      a_risk_per_trade: (Number(document.getElementById("lo-f-arpt")?.value) || 0) / 100,
      b_risk_per_trade: (Number(document.getElementById("lo-f-brpt")?.value) || 0) / 100,
      c_risk_per_trade: (Number(document.getElementById("lo-f-crpt")?.value) || 0) / 100,
      max_pos_lev: Number(document.getElementById("lo-f-poslev")?.value) || 1.5,
      max_total_gross_lev: Number(document.getElementById("lo-f-grosslev")?.value) || 4.5,
      max_sl_pct: (Number(document.getElementById("lo-f-maxsl")?.value) || 14) / 100,
      b_max_sl_pct: (Number(document.getElementById("lo-f-bmaxsl")?.value) || 20) / 100,
      a_vol_mult: aVolMult,
      a_long_vol_mult: aLongVolMult,
      b_cb_mutex_pause: !!document.getElementById("lo-f-bcbmut")?.checked,
      a_tp1_rr: aTp1,
      a_tp2_rr: aTp2,
      a_tp1_frac: aTp1Frac,
      sleeve_a_max_same_side: aSsLong,
      sleeve_a_max_same_side_short: aSsShort,
      cooldown_hours: parseInt(document.getElementById("lo-f-cool")?.value || "72", 10),
      daily_loss_limit_r: Number(document.getElementById("lo-f-brk")?.value) || 6.0,
      b_rsi2_min: bRsiMin,
      b_inv_sl_ref: bInvSlRef,
      b_oi_surge_chg6_pct: bOiChgPct,
      b_oi_surge_risk_mult: bOiMult,
      b_btc_surge_guard_pct: bSurgePct,
      b_btc_3h_evac_pct: bEvacPct,
      b_pend_runaway_frac: (Number(document.getElementById("lo-f-brun")?.value) || 60) / 100,
      max_total_positions: parseInt(document.getElementById("lo-f-maxpos")?.value || "5", 10),
      sleeve_b_max_pos: bMax,
      sleeve_b_max_same_side: bMax,
      sleeve_c_max_pos: parseInt(document.getElementById("lo-f-cmax")?.value || "3", 10),
      c_coin_drop24_pct: (Number(document.getElementById("lo-f-cdrop")?.value) || 10) / 100,
      c_rsi2_max: Number(document.getElementById("lo-f-crsi")?.value) || 10,
      c_limit_atr: Number(document.getElementById("lo-f-clim")?.value) || 0.75,
      c_tp_rr: Number(document.getElementById("lo-f-ctp")?.value) || 0.50,
      sleeve_d_max_pos: parseInt(document.getElementById("lo-f-dmax")?.value || "2", 10),
      d_risk_per_trade: (Number(document.getElementById("lo-f-drpt")?.value) || 0.5) / 100,
      d_top_n_liquid: parseInt(document.getElementById("lo-f-dtopn")?.value || "150", 10),
      d_max_funding_bp: Number(document.getElementById("lo-f-dfund")?.value ?? -0.75),
      d_min_oi_to_vol24: dMinOiv,
      d_max_sl_pct: dMaxSlPct,
      d_btc_down_scale: dDownScale,
      d_tp1_rr: dTp1Rr,
      d_tp1_frac: dTp1Frac,
      d_tp2_rr: dTp2Rr,
      d_tp2_frac: dTp2Frac,
      a_sniper_enabled: !!document.getElementById("lo-f-asniper")?.checked,
      a_sniper_shadow_only: !!document.getElementById("lo-f-asnipershadow")?.checked,
      d_ema_exit_period: parseInt(document.getElementById("lo-f-dema")?.value || "18", 10),
      d_ema_min_hold: dEmaMinHold,
      d_only_8h_funding: !!document.getElementById("lo-f-d8h")?.checked,
      top_n_liquid: parseInt(document.getElementById("lo-f-topn")?.value || "80", 10),
      proxy_url: (document.getElementById("lo-f-proxy")?.value || "").trim(),
      compounding: !!document.getElementById("lo-f-comp")?.checked,
      enabled_a: !!document.getElementById("lo-f-ena")?.checked,
      enabled_b: !!document.getElementById("lo-f-enb")?.checked,
      enabled_c: !!document.getElementById("lo-f-enc")?.checked,
      enabled_d: !!document.getElementById("lo-f-end")?.checked,
      enabled_e: !!document.getElementById("lo-f-ene")?.checked,
      e_fc1_enabled: !!document.getElementById("lo-f-efc1")?.checked,
      e_fc2_enabled: !!document.getElementById("lo-f-efc2")?.checked,
      e_shadow_only: !!document.getElementById("lo-f-eshadow")?.checked,
      sleeve_e_max_pos: parseInt(document.getElementById("lo-f-emax")?.value || "3", 10),
      e_risk_per_trade: (Number(document.getElementById("lo-f-erpt")?.value) || 0.5) / 100,
      e_min_qv12_usd: (Number(document.getElementById("lo-f-eqv12")?.value) || 5.0) * 1e6,
      e_max_hold_hours: parseInt(document.getElementById("lo-f-ehold")?.value || "24", 10),
      e_fc1_tp_rr: Number(document.getElementById("lo-f-efc1tp")?.value) || 1.3,
      e_fc2_max_funding_bp: Number(document.getElementById("lo-f-efc2fund")?.value ?? -10.0),
      e_fc2_tp_rr: Number(document.getElementById("lo-f-efc2tp")?.value) || 1.4,
    };
    ctx.runAction("/api/limitoco/config", payload, "配置已保存");
  });
}
