import {
  esc,
  fmtBj,
  fmtNum,
  fmtPct,
  fmtPx,
  fmtSignedUsd,
  fmtUsd,
  signCls,
} from "../../core/fmt.js";
import { paginate, renderPagerHtml } from "../../core/pager.js";
import { calcTradeSlippage, sleeveAvatarCls, sleevePillCls } from "./display.js";

export function renderSubPanel(ctx, posList, pendList, radarList, allTrades, eventsAll) {
  const cfg = ctx.data?.config || {};
  const btc = ctx.data?.btc_regime || {};
  const uni = ctx.data?.universe || {};
  const radarActionable = (Number(uni.radar_ready_count) || 0) + (Number(uni.radar_near_count) || 0);
  const makerFeeRate = Number(cfg.maker_fee) > 0 ? Number(cfg.maker_fee) : 0.0002;
  const slCostRate = Number(cfg.sl_cost) > 0 ? Number(cfg.sl_cost) : 0.0010;
  const emaExitCostRate = Number(cfg.time_exit_cost) > 0 ? Number(cfg.time_exit_cost) : 0.0008;

  if (ctx.subTab === "positions") {
    if (!posList.length) {
      const hint = radarActionable > 0
        ? `当前空仓 · 有 <b class="pos">${radarActionable}</b> 个候选逼近开仓 <button type="button" class="pm-btn sm" id="lo-empty-radar" style="margin-left:8px">查看候选</button>`
        : radarList.length > 0
          ? `当前空仓 · 暂无逼近候选（${radarList.length} 个被风控拦截）<button type="button" class="pm-btn sm" id="lo-empty-radar" style="margin-left:8px">查看原因</button>`
          : `当前空仓，暂无逼近开仓的候选，等待下一个整点收盘扫描。`;
      return `<div class="empty">${hint}</div>`;
    }
    return `
      <div>
        <div class="ap-pos-head">
          <span>市场与方向</span>
          <span>现价 / 开仓</span>
          <span>风控区间 (SL — TP / EMA · 预估净盈亏)</span>
          <span>仓位与持仓</span>
          <span class="r">未实现盈亏</span>
        </div>
        ${posList.map((p) => {
          const symShort = p.symbol.replace("USDT", "");
          const abbr = symShort.slice(0, 2).toUpperCase();
          const prog = Math.max(-100, Math.min(100, Number(p.progress_pct) || 0));
          const marker = 50 + prog * 0.5;
          const fillLeft = prog >= 0 ? 50 : marker;
          const fillW = Math.abs(prog) * 0.5;
          const barCol = prog >= 0 ? "var(--pos)" : "var(--neg)";
          const isEmaTrail = p.sleeve === "D" || (Number(p.ema_exit_period) || 0) > 0;
          const emaPeriod = Number(p.ema_exit_period) || Number(cfg.d_ema_exit_period) || 18;
          const emaMinHold = Number(p.ema_min_hold) || Number(cfg.d_ema_min_hold) || 3;
          const emaPx = Number(p.ema_exit_px) || 0;
          const tpPx = Number(p.tp_px) || 0;
          const tp2Px = Number(p.tp2_px) || 0;
          const hasDPartialTp = isEmaTrail && tpPx > 0 && (Number(p.tp1_frac) || 1) > 0.05 && (Number(p.tp1_frac) || 1) < 0.95;
          const hasDPartialTp2 = hasDPartialTp && tp2Px > tpPx + 1e-12 && (Number(p.tp2_qty) || 0) > 0;
          const hasLadder = !isEmaTrail && tp2Px > 0 && Math.abs(tp2Px - tpPx) > 1e-12;
          const tp1Done = !!p.tp1_filled;
          const tp2Done = !!p.tp2_filled;
          const dTpTag = hasDPartialTp2
            ? (tp1Done && tp2Done
              ? `TP1✓+TP2✓+EMA${emaPeriod}`
              : tp1Done
                ? (p.is_live && !p.tp2_order_id ? `TP1✓+TP2补挂中+EMA${emaPeriod}` : `TP1✓+TP2+EMA${emaPeriod}`)
                : (p.is_live && (!p.tp_order_id || !p.tp2_order_id) ? `TP1/TP2补挂中+EMA${emaPeriod}` : `TP1+TP2+EMA${emaPeriod}`))
            : hasDPartialTp
              ? (tp1Done
                ? `TP1✓+EMA${emaPeriod}`
                : (p.is_live && !p.tp_order_id ? `TP1补挂中+EMA${emaPeriod}` : `TP1+EMA${emaPeriod}`))
              : `EMA${emaPeriod}`;
          const ocoTag = isEmaTrail
            ? (p.is_live ? (p.sl_order_id ? `Algo SL · ${dTpTag}` : "止损补挂中") : `影子 · ${dTpTag}`)
            : p.is_live
              ? (p.sl_order_id ? (hasLadder ? (tp1Done ? "TP1已成 · 冲TP2" : "阶梯 OCO") : "OCO 已保护") : "止损补挂中")
              : (hasLadder ? (tp1Done ? "影子 · TP1已成" : "影子阶梯") : "影子 OCO");

          const qty = Number(p.qty) || 0;
          const entryPx = Number(p.entry_px) || 0;
          const slPx = Number(p.sl_px) || 0;
          const baseFee = Number(p.fee_usd) || 0;
          const baseFund = Number(p.funding_usd) || 0;
          const partPnl = Number(p.partial_realized_pnl) || 0;
          const partFee = Number(p.partial_exit_fee) || 0;
          const riskBase = Math.max(Number(p.risk_usd) || 0, 1e-9);
          const slGross = partPnl + qty * (p.side === 1 ? slPx - entryPx : entryPx - slPx);
          const slNet = slGross - baseFee - partFee - qty * slPx * slCostRate + baseFund;
          let tpNet = 0;
          if (isEmaTrail) {
            const emaGross = emaPx > 0 ? partPnl + qty * (emaPx - entryPx) : 0;
            tpNet = emaPx > 0 ? emaGross - baseFee - partFee - qty * emaPx * emaExitCostRate + baseFund : 0;
          } else if (hasLadder && !tp1Done) {
            const frac1 = (Number(p.tp1_frac) || 0.5);
            const q1 = (Number(p.tp1_qty) || 0) > 0 ? Number(p.tp1_qty) : qty * frac1;
            const q2 = Math.max(0, qty - q1);
            const g1 = q1 * (p.side === 1 ? tpPx - entryPx : entryPx - tpPx);
            const g2 = q2 * (p.side === 1 ? tp2Px - entryPx : entryPx - tp2Px);
            tpNet = g1 + g2 - baseFee - (q1 * tpPx + q2 * tp2Px) * makerFeeRate + baseFund;
          } else if (hasLadder && tp1Done) {
            const g2 = qty * (p.side === 1 ? tp2Px - entryPx : entryPx - tp2Px);
            tpNet = partPnl + g2 - baseFee - partFee - qty * tp2Px * makerFeeRate + baseFund;
          } else {
            const tpGross = qty * (p.side === 1 ? tpPx - entryPx : entryPx - tpPx);
            tpNet = tpGross - baseFee - qty * tpPx * makerFeeRate + baseFund;
          }
          const slR = slNet / riskBase;
          const tpR = tpNet / riskBase;
          const rightPxLabel = isEmaTrail
            ? (hasDPartialTp2
              ? (tp1Done && tp2Done
                ? `EMA${emaPeriod} ${emaPx > 0 ? fmtPx(emaPx) : "追踪"} (TP1✓TP2✓)`
                : tp1Done
                  ? `TP2 ${fmtPx(tp2Px)} / EMA${emaPeriod}${emaPx > 0 ? ` ${fmtPx(emaPx)}` : ""} (TP1✓)`
                  : `TP1 ${fmtPx(tpPx)} · TP2 ${fmtPx(tp2Px)} / EMA${emaPeriod}`)
              : hasDPartialTp
                ? (tp1Done
                  ? `EMA${emaPeriod} ${emaPx > 0 ? fmtPx(emaPx) : "追踪"} (TP1✓)`
                  : `TP1 ${fmtPx(tpPx)} / EMA${emaPeriod}${emaPx > 0 ? ` ${fmtPx(emaPx)}` : ""}`)
                : (emaPx > 0 ? `EMA${emaPeriod} ${fmtPx(emaPx)}` : `EMA${emaPeriod} 追踪`))
            : hasLadder
              ? (tp1Done ? `TP2 ${fmtPx(tp2Px)} (TP1✓)` : `TP1 ${fmtPx(tpPx)} / TP2 ${fmtPx(tp2Px)}`)
              : `TP ${fmtPx(tpPx)}`;
          const rightPnlHtml = isEmaTrail
            ? (emaPx > 0
              ? `<span class="ap-oco-pnl ${signCls(tpNet)}">${fmtSignedUsd(tpNet, 0)} <span class="r-tag">(${tpR >= 0 ? "+" : ""}${fmtNum(tpR, 2)}R · ≥${emaMinHold}h)</span></span>`
              : `<span class="ap-oco-pnl muted">趋势追踪 · 满${emaMinHold}h生效</span>`)
            : `<span class="ap-oco-pnl pos">${fmtSignedUsd(tpNet, 0)} <span class="r-tag">(${tpR >= 0 ? "+" : ""}${fmtNum(tpR, 2)}R)</span></span>`;

          return `
            <div class="ap-pos-row">
              <div class="ap-coin-cell">
                <div class="ap-avatar ${sleeveAvatarCls(p.sleeve)}">${esc(abbr)}</div>
                <div>
                  <div class="ap-coin-title">
                    <span>${esc(symShort)}</span>
                    <span class="pill ${p.side === 1 ? "pos" : "neg"}">${p.side === 1 ? "做多" : "做空"}</span>
                  </div>
                  <div class="ap-coin-sub">策略 ${esc(p.sleeve)} · <span class="${p.is_live && !p.sl_order_id ? "warn" : tp1Done ? "pos" : ""}">${ocoTag}</span></div>
                </div>
              </div>

              <div class="ap-price-cell">
                <span class="mark">${fmtPx(p.mark_px)}</span>
                <span class="entry">开 ${fmtPx(p.entry_px)}</span>
              </div>

              <div class="ap-oco-cell">
                <div class="ap-oco-rail">
                  <div class="ap-oco-center"></div>
                  <div class="ap-oco-fill" style="left:${fillLeft.toFixed(1)}%;width:${fillW.toFixed(1)}%;background:${barCol}"></div>
                  <div class="ap-oco-dot" style="left:${marker.toFixed(1)}%;background:${barCol}"></div>
                </div>
                <div class="ap-oco-bounds">
                  <div class="ap-oco-end">
                    <span class="ap-oco-px">SL ${fmtPx(p.sl_px)}</span>
                    <span class="ap-oco-pnl ${slNet >= 0 ? "pos" : "neg"}">${fmtSignedUsd(slNet, 0)} <span class="r-tag">(${slR >= 0 ? "+" : ""}${fmtNum(slR, 2)}R)</span></span>
                  </div>
                  <div class="ap-oco-end right">
                    <span class="ap-oco-px">${rightPxLabel}</span>
                    ${rightPnlHtml}
                  </div>
                </div>
              </div>

              <div class="ap-size-cell">
                <span>${fmtUsd(p.notional, 0)}</span>
                <span class="sub">${p.hold_hours}h / ${p.max_hold_hours}h</span>
              </div>

              <div class="ap-pnl-cell">
                <span class="usd ${signCls(p.unreal_pnl)}">${fmtSignedUsd(p.unreal_pnl)}</span>
                <span class="pill ${signCls(p.unreal_r)}">${p.unreal_r >= 0 ? "+" : ""}${fmtNum(p.unreal_r, 2)}R</span>
              </div>
            </div>
          `;
        }).join("")}
      </div>
    `;
  }

  if (ctx.subTab === "orders") {
    if (!pendList.length) {
      return `<div class="empty">暂无待成交 GTX 挂单（12h 有效 · Post-Only · free×2 竞速队列）。</div>`;
    }
    return `
      <div class="table-wrap">
        <table class="tbl">
          <thead><tr><th>标的</th><th>方向</th><th class="num">挂单价</th><th class="num">现价</th><th class="num">距成交</th><th class="num">SL / TP (预估盈亏)</th><th>时效</th></tr></thead>
          <tbody>
            ${pendList.map((o) => {
              const oQty = Number(o.order_qty) || 0;
              const hasLad = (Number(o.tp2_px) || 0) > 0 && Math.abs((Number(o.tp2_px) || 0) - (Number(o.tp_px) || 0)) > 1e-12;
              let estHtml = "";
              if (oQty > 0) {
                const slEst = oQty * (o.side === 1 ? o.sl_px - o.limit_px : o.limit_px - o.sl_px)
                  - oQty * o.limit_px * makerFeeRate - oQty * o.sl_px * slCostRate;
                let tpEst = 0;
                if (hasLad) {
                  const f1 = Number(o.tp1_frac) || 0.5;
                  const q1 = oQty * f1;
                  const q2 = oQty - q1;
                  tpEst = q1 * (o.side === 1 ? o.tp_px - o.limit_px : o.limit_px - o.tp_px)
                    + q2 * (o.side === 1 ? o.tp2_px - o.limit_px : o.limit_px - o.tp2_px)
                    - oQty * o.limit_px * makerFeeRate - (q1 * o.tp_px + q2 * o.tp2_px) * makerFeeRate;
                } else {
                  tpEst = oQty * (o.side === 1 ? o.tp_px - o.limit_px : o.limit_px - o.tp_px)
                    - oQty * o.limit_px * makerFeeRate - oQty * o.tp_px * makerFeeRate;
                }
                estHtml = `<div style="font-size:11px;margin-top:2px"><span class="neg">${fmtSignedUsd(slEst, 0)}</span> / <span class="pos">${fmtSignedUsd(tpEst, 0)}</span></div>`;
              }
              const tpPxHtml = hasLad
                ? `<span class="pos">${fmtPx(o.tp_px)} / ${fmtPx(o.tp2_px)}</span>`
                : `<span class="pos">${fmtPx(o.tp_px)}</span>`;
              const rMult = Number(o.risk_mult);
              const rMultPill = Number.isFinite(rMult) && Math.abs(rMult - 1.0) > 0.01
                ? ` <span class="pill ${rMult > 1.0 ? "pos" : "warn"}" title="信号级动态风险权重">${rMult.toFixed(2)}x</span>`
                : "";
              return `
                <tr>
                  <td><span class="pill ${sleevePillCls(o.sleeve)}">${esc(o.sleeve)}</span> <b>${esc(o.symbol.replace("USDT", ""))}</b>${rMultPill}</td>
                  <td><span class="pill ${o.side === 1 ? "pos" : "neg"}">${o.side === 1 ? "做多" : "做空"}</span></td>
                  <td class="num info">${fmtPx(o.limit_px)}</td>
                  <td class="num">${fmtPx(o.mark_px)}</td>
                  <td class="num warn">${fmtPct(o.dist_to_fill_pct, 2)}</td>
                  <td class="num"><div><span class="neg">${fmtPx(o.sl_px)}</span> / ${tpPxHtml}</div>${estHtml}</td>
                  <td class="mono muted">${o.age_hours}h/${o.expire_hours}h</td>
                </tr>
              `;
            }).join("")}
          </tbody>
        </table>
      </div>
    `;
  }

  if (ctx.subTab === "radar") {
    const aGate = !cfg.enabled_a
      ? "已关闭"
      : btc.bull_ok
        ? "多头活跃"
        : btc.crash_guard_active
          ? `暴跌防追空暂停 (BTC24h ${fmtPct((btc.ret24h || 0) * 100, 1, true)})`
          : btc.short_ok
            ? "空头活跃"
            : "BTC震荡观望";
    const bSurgeThresh = Number(cfg.b_btc_surge_guard_pct ?? 0.02);
    const bEvacThresh = Number(cfg.b_btc_3h_evac_pct ?? 0.025);
    const b6hHit = bSurgeThresh > 0 && Number(btc.ret6h || 0) >= bSurgeThresh;
    const b3hHit = bEvacThresh > 0 && Number(btc.ret3h || 0) >= bEvacThresh;
    const bSurgeLabel = [
      bSurgeThresh > 0 ? `BTC6h<+${(bSurgeThresh * 100).toFixed(1).replace(/\.0$/, "")}%` : "",
      bEvacThresh > 0 ? `3h<+${(bEvacThresh * 100).toFixed(1).replace(/\.0$/, "")}%` : "",
    ].filter(Boolean).join("/");
    const bSurgeSuffix = bSurgeLabel ? ` · ${bSurgeLabel}` : "";
    const bRsiMin = Number(cfg.b_rsi2_min ?? 87.5);
    const bRsiLabel = bRsiMin.toFixed(1).replace(/\.0$/, "");
    const bCbMutexActive = cfg.b_cb_mutex_pause !== false && (btc.crash_guard_active || posList.some((p) => p.sleeve === "C"));
    const bGate = !cfg.enabled_b
      ? "已关闭"
      : btc.b_surge_guard_active
        ? (!b6hHit && b3hHit
            ? `BTC急拉避险暂停 (BTC3h ${fmtPct((btc.ret3h || 0) * 100, 1, true)})`
            : `BTC急拉避险暂停 (BTC6h ${fmtPct((btc.ret6h || 0) * 100, 1, true)})`)
        : bCbMutexActive
          ? "CB暴跌互斥暂停 (持C或BTC≤-6%)"
          : `扫描中 (72h≥+6% · RSI2≥${bRsiLabel} · 正费率${bSurgeSuffix})`;
    const cDropPct = Math.round((Number(cfg.c_coin_drop24_pct ?? 0.10)) * 100);
    const cRsiMax = Math.round(Number(cfg.c_rsi2_max ?? 10));
    const cGate = !cfg.enabled_c
      ? "已关闭"
      : btc.crash_guard_active
        ? `G6恐慌狙击激活 (24h≤-${cDropPct}% · RSI2≤${cRsiMax} · 负费率)`
        : `待命 (BTC24h ${fmtPct((btc.ret24h || 0) * 100, 1, true)}，≤-${Math.round((Number(cfg.btc_crash_guard_pct ?? 0.06)) * 100)}%触发)`;
    const dGate = !cfg.enabled_d
      ? "已关闭"
      : `Top-${cfg.d_top_n_liquid ?? 150} 扫描中 (费率≤${Number(cfg.d_max_funding_bp ?? -0.75).toFixed(2)}bp · ${cfg.d_only_8h_funding !== false ? "8h" : "全周期"} · EMA${cfg.d_ema_exit_period ?? 18})`;
    const eGate = cfg.enabled_e === false
      ? "已关闭"
      : `${cfg.e_shadow_only ? "影子观察" : "0.5~14d新币扫描"} (${[cfg.e_fc1_enabled !== false ? "FC1现货破18h低空" : "", cfg.e_fc2_enabled !== false ? `FC2≤${Number(cfg.e_fc2_max_funding_bp ?? -10).toFixed(0)}bp轧空多` : ""].filter(Boolean).join("+") || "子策略全关"} · ${cfg.e_max_hold_hours ?? 24}h)`;
    const readyN = Number(uni.radar_ready_count) || 0;
    const nearN = Number(uni.radar_near_count) || 0;
    const blockedN = Math.max(0, radarList.length - readyN - nearN);
    return `
      <div class="ap-filter-bar">
        <span class="ap-cost-summary">
          <span>策略 A：<b class="${btc.crash_guard_active ? "warn" : ""}">${esc(aGate)}</b></span>
          <span class="sep">·</span>
          <span>策略 B：<b class="${btc.b_surge_guard_active || bCbMutexActive ? "warn" : ""}">${esc(bGate)}</b></span>
          <span class="sep">·</span>
          <span>策略 C：<b class="${btc.crash_guard_active && cfg.enabled_c ? "pos" : ""}">${esc(cGate)}</b></span>
          <span class="sep">·</span>
          <span>策略 D：<b style="color:var(--purple)">${esc(dGate)}</b></span>
          <span class="sep">·</span>
          <span>策略 E：<b style="color:var(--cyan)">${esc(eGate)}</b></span>
        </span>
        <span class="mono muted" style="font-size:12px">达标 ${readyN} · 逼近 ${nearN} · 拦截 ${blockedN}</span>
      </div>
      ${radarList.length ? `
        <div class="table-wrap">
          <table class="tbl">
            <thead><tr><th>标的</th><th>方向</th><th class="num">收盘价 / 触发位</th><th>触发进度</th><th class="num">资金费率</th><th>状态</th></tr></thead>
            <tbody>
              ${radarList.map((r) => {
                const stCls = r.status === "ready" ? "pos" : r.status === "near" ? "blue" : "warn";
                const frCls = r.funding_bp >= 0 ? "pos" : "neg";
                return `
                  <tr>
                    <td><span class="pill ${sleevePillCls(r.sleeve)}">${esc(r.sleeve)}</span> <b>${esc(r.symbol.replace("USDT", ""))}</b></td>
                    <td><span class="pill ${r.side === 1 ? "pos" : "neg"}">${r.side === 1 ? "做多" : "做空"}</span></td>
                    <td class="num">${fmtPx(r.price)} <span class="muted">/ ${fmtPx(r.trigger_px)}</span></td>
                    <td class="mono" style="font-size:12px">${esc(r.metric_label)}</td>
                    <td class="num ${frCls}">${r.funding_bp >= 0 ? "+" : ""}${fmtNum(r.funding_bp, 2)}bp</td>
                    <td><span class="pill ${stCls}">${esc(r.blocker)}</span></td>
                  </tr>
                `;
              }).join("")}
            </tbody>
          </table>
        </div>
      ` : `<div class="empty">当前 Top-${uni.liquid_count || 80} 中暂无逼近开仓阈值的候选（点击「扫描」可立即刷新）。</div>`}
    `;
  }

  if (ctx.subTab === "history") {
    const filteredTrades = ctx.tradeFilter === "all" ? allTrades : allTrades.filter((t) => t.sleeve === ctx.tradeFilter);
    const sumSlip = filteredTrades.reduce((acc, t) => acc + calcTradeSlippage(t).usd, 0);
    const sumFees = filteredTrades.reduce((acc, t) => acc + (Number(t.fee_usd) || 0), 0);
    const sumFund = filteredTrades.reduce((acc, t) => acc + (Number(t.funding_usd) || 0), 0);
    const tradesPage = paginate(filteredTrades, ctx.pgTrades, 10);
    ctx.setPgTrades(tradesPage.page);
    return `
      <div class="ap-filter-bar">
        <span class="ap-cost-summary">
          <span>共 ${filteredTrades.length} 笔</span>
          ${filteredTrades.length ? `
            <span class="sep">·</span>
            <span>滑点 <b class="${Math.abs(sumSlip) < 0.05 ? "" : signCls(sumSlip)}">${fmtSignedUsd(sumSlip, 2)}</b></span>
            <span class="sep">·</span>
            <span>手续费 <b class="neg">-${fmtUsd(sumFees, 2)}</b></span>
            <span class="sep">·</span>
            <span>资金费 <b class="${Math.abs(sumFund) < 0.01 ? "" : signCls(sumFund)}">${fmtSignedUsd(sumFund, 2)}</b></span>
          ` : ""}
        </span>
        <div class="ap-seg" id="lo-trade-filter">
          <button type="button" data-f="all" class="${ctx.tradeFilter === "all" ? "active" : ""}">全部</button>
          <button type="button" data-f="A" class="${ctx.tradeFilter === "A" ? "active" : ""}">策略 A</button>
          <button type="button" data-f="B" class="${ctx.tradeFilter === "B" ? "active" : ""}">策略 B</button>
          <button type="button" data-f="C" class="${ctx.tradeFilter === "C" ? "active" : ""}">策略 C</button>
          <button type="button" data-f="D" class="${ctx.tradeFilter === "D" ? "active" : ""}">策略 D</button>
          <button type="button" data-f="E" class="${ctx.tradeFilter === "E" ? "active" : ""}">策略 E</button>
        </div>
      </div>
      ${tradesPage.rows.length ? `
        <div class="table-wrap">
          <table class="tbl">
            <thead><tr><th>平仓时间</th><th>标的</th><th>方向</th><th>触发</th><th class="num">开仓 → 平仓</th><th class="num">滑点</th><th class="num">持仓</th><th class="num">R 倍数</th><th class="num">净盈亏</th></tr></thead>
            <tbody>
              ${tradesPage.rows.map((t) => {
                const sl = calcTradeSlippage(t);
                const slipCell = !sl.tracked
                  ? `<span class="muted">—</span>`
                  : (Math.abs(sl.usd) < 0.05 && Math.abs(sl.bps) < 0.5)
                    ? `<span class="muted">0</span>`
                    : `<span class="${signCls(sl.usd)}">${fmtSignedUsd(sl.usd, 2)}</span> <span class="muted" style="font-size:11px">(${sl.bps >= 0 ? "+" : ""}${fmtNum(sl.bps, 0)}bp)</span>`;
                return `
                  <tr>
                    <td class="mono muted">${fmtBj(t.exit_ts)}</td>
                    <td><span class="pill ${sleevePillCls(t.sleeve)}">${esc(t.sleeve)}</span> <b>${esc(t.symbol.replace("USDT", ""))}</b></td>
                    <td><span class="pill ${t.side === 1 ? "pos" : "neg"}">${t.side === 1 ? "多" : "空"}</span></td>
                    <td><span class="pill ${t.reason === "TP" ? "pos" : t.reason === "SL" || t.reason === "FILL_BAR_SL" ? "neg" : (t.reason && (t.reason.startsWith("TP1+") || t.reason.startsWith("EMA")) ? (t.net_pnl >= 0 ? "pos" : "warn") : "")}">${esc(t.reason)}</span></td>
                    <td class="num">${fmtPx(t.entry_px)} → ${fmtPx(t.exit_px)}</td>
                    <td class="num">${slipCell}</td>
                    <td class="num muted">${t.hold_hours}h</td>
                    <td class="num ${signCls(t.r_mult)}"><b>${t.r_mult >= 0 ? "+" : ""}${fmtNum(t.r_mult, 2)}R</b></td>
                    <td class="num ${signCls(t.net_pnl)}"><b>${fmtSignedUsd(t.net_pnl)}</b></td>
                  </tr>
                `;
              }).join("")}
            </tbody>
          </table>
        </div>
        ${renderPagerHtml("lo-pg-tr", tradesPage.page, tradesPage.totalPages, tradesPage.total)}
      ` : `<div class="empty">暂无已平仓交易记录。</div>`}
    `;
  }

  // activity
  const eventsPage = paginate(eventsAll, ctx.pgEvents, 10);
  ctx.setPgEvents(eventsPage.page);
  return eventsPage.rows.length ? `
    <div class="feed">
      ${eventsPage.rows.map((e) => `
        <div class="feed-item">
          <span class="feed-ts">${fmtBj(e.ts)}</span>
          <span><span class="pill ${e.kind === "TP" || e.kind === "TP1" || e.kind === "FILL" ? "pos" : e.kind === "SL" || e.kind === "ERROR" ? "neg" : e.kind === "SIGNAL" ? "blue" : ""}">${esc(e.kind)}</span></span>
          <span>${esc(e.msg)}</span>
        </div>
      `).join("")}
    </div>
    ${renderPagerHtml("lo-pg-ev", eventsPage.page, eventsPage.totalPages, eventsPage.total)}
  ` : `<div class="empty">尚无运行日志。</div>`;
}
