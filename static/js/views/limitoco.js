import { apiGet, apiPost, showToast } from "../core/api.js";
import {
  esc,
  filterRange,
  fmtBj,
  fmtNum,
  fmtPct,
  fmtPx,
  fmtSignedUsd,
  fmtUsd,
  signCls,
} from "../core/fmt.js";
import { renderLineChart } from "../core/chart.js";
import { bindPager, paginate, renderPagerHtml } from "../core/pager.js";

export function createLimitOcoView() {
  let root = null;
  let data = null;
  let tab = "board"; // board | markets | settings
  let subTab = "positions"; // positions | orders | radar | history | activity
  let range = "all";
  let tradeFilter = "all";
  let pgTrades = 1;
  let pgEvents = 1;
  let busy = false;
  let preflightMsg = "";
  let preflightOk = null;
  let cdTimer = null;

  function syncNavbar() {
    if (!data) return;
    const isLive = data.mode === "live";
    const badge = document.getElementById("nav-mode-badge");
    if (badge) {
      badge.className = `pm-mode-badge ${isLive ? "live" : "shadow"}`;
      badge.innerHTML = `<span class="dot"></span>${isLive ? "实盘 LIVE" : "影子模拟"}`;
    }
    const runBtn = document.getElementById("btn-toggle-run");
    if (runBtn) {
      runBtn.textContent = data.running ? "暂停" : (isLive ? "启动实盘" : "启动");
      runBtn.className = data.running ? "pm-btn ghost sm" : (isLive ? "pm-btn pos sm" : "pm-btn primary sm");
    }
    updateCountdown();
  }

  function updateCountdown() {
    const el = document.getElementById("nav-countdown");
    if (el && data?.next_bar_ms) {
      const rem = Math.max(0, data.next_bar_ms - Date.now());
      const mins = Math.floor(rem / 60000);
      const secs = Math.floor((rem % 60000) / 1000);
      el.textContent = `1h ${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
    }
    const fEl = document.getElementById("nav-freshness");
    const fTxt = document.getElementById("nav-fresh-txt");
    if (fEl && fTxt && data) {
      const syncTs = Math.max(Number(data.last_live_sync_ms) || 0, Number(data.last_update) || 0);
      if (!syncTs) {
        fEl.className = "pm-fresh";
        fTxt.textContent = "未同步";
      } else {
        const ageSec = Math.max(0, Math.floor((Date.now() - syncTs) / 1000));
        const ageStr = ageSec < 60 ? `${ageSec}s前` : ageSec < 3600 ? `${Math.floor(ageSec / 60)}m前` : `${Math.floor(ageSec / 3600)}h前`;
        fTxt.textContent = data.running ? ageStr : `暂停 · ${ageStr}`;
        if (!data.running) fEl.className = "pm-fresh";
        else if (ageSec <= 75) fEl.className = "pm-fresh ok";
        else if (ageSec <= 180) fEl.className = "pm-fresh warn";
        else fEl.className = "pm-fresh stale";
      }
    }
  }

  async function load() {
    data = await apiGet("/api/limitoco");
    const foot = document.getElementById("foot-updated");
    const syncTs = Math.max(Number(data.last_live_sync_ms) || 0, Number(data.last_update) || 0);
    if (foot) foot.textContent = `同步于 ${fmtBj(syncTs || Date.now())}`;
    syncNavbar();
    render();
  }

  async function runAction(url, payload, okMsg) {
    if (busy) return;
    busy = true;
    try {
      const res = await apiPost(url, payload);
      if (res?.ok === false) {
        showToast(res.error || "操作失败", "neg", 5000);
      } else {
        showToast(res?.message || okMsg, "pos");
      }
      await load();
    } catch (e) {
      showToast(e.message || "请求失败", "neg", 5000);
    } finally {
      busy = false;
    }
  }

  function switchMode(targetMode) {
    if (!data || data.mode === targetMode) return;
    if (targetMode === "shadow") {
      if (confirm("切换回影子模拟模式？（实盘引擎将先暂停，已有实盘仓位请自行确认）")) {
        runAction("/api/limitoco/mode", { mode: "shadow" }, "已切换至影子模式");
      }
    } else {
      if (confirm("确认切换至「币安实盘 LIVE」模式？（系统将先校验 API 与单向全仓模式，切换后默认暂停，点击启动才会发真实订单）")) {
        runAction("/api/limitoco/mode", { mode: "live" }, "已切换至币安实盘模式");
      }
    }
  }

  function triggerFlatten() {
    if (!data) return;
    const isLive = data.mode === "live";
    const msg = isLive
      ? "【实盘警告】确认立即撤销所有策略挂单、市价平掉所有策略持仓并暂停实盘？"
      : "确认撤销所有影子挂单、平掉所有影子持仓并暂停？";
    if (confirm(msg)) runAction("/api/limitoco/flatten", {}, "已平仓并暂停");
  }

  function render() {
    if (!root || !data) return;
    if (tab === "board") renderBoard();
    else if (tab === "markets") renderMarkets();
    else renderSettings();
  }

  function sleevePillCls(s) {
    if (s === "A") return "warn";
    if (s === "C") return "pos";
    if (s === "D") return "purple";
    return "blue";
  }

  function sleeveAvatarCls(s) {
    if (s === "A") return "a";
    if (s === "C") return "c";
    if (s === "D") return "d";
    return "b";
  }

  function calcTradeSlippage(t) {
    const qty = Number(t.qty) || 0;
    const exitPx = Number(t.exit_px) || 0;
    const expPx = Number(t.expected_exit_px) || 0;
    if (expPx > 0) {
      return {
        usd: Number(t.slippage_usd) || 0,
        bps: Number(t.slippage_bps) || 0,
        tracked: true,
      };
    }
    // Fallback for historical trades recorded before explicit slippage fields existed
    const refPx = (t.reason === "SL" || t.reason === "FILL_BAR_SL")
      ? (Number(t.sl_px) || 0)
      : t.reason === "TP"
        ? (Number(t.tp_px) || 0)
        : 0;
    if (refPx > 0 && qty > 0 && exitPx > 0) {
      const diff = t.side === 1 ? exitPx - refPx : refPx - exitPx;
      return {
        usd: qty * diff,
        bps: (diff / refPx) * 10000,
        tracked: true,
      };
    }
    return { usd: 0, bps: 0, tracked: false };
  }

  function renderSubPanel(posList, pendList, radarList, allTrades, eventsAll) {
    const cfg = data?.config || {};
    const btc = data?.btc_regime || {};
    const uni = data?.universe || {};
    const radarActionable = (Number(uni.radar_ready_count) || 0) + (Number(uni.radar_near_count) || 0);
    const takerFeeRate = (Number(cfg.taker_fee_bps) || 5.0) / 10000;
    const makerFeeRate = (Number(cfg.maker_fee_bps) || 2.0) / 10000;

    if (subTab === "positions") {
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
            const emaMinHold = Number(p.ema_min_hold) || Number(cfg.d_ema_min_hold) || 6;
            const emaPx = Number(p.ema_exit_px) || 0;
            const hasLadder = !isEmaTrail && (Number(p.tp2_px) || 0) > 0 && Math.abs((Number(p.tp2_px) || 0) - (Number(p.tp_px) || 0)) > 1e-12;
            const tp1Done = !!p.tp1_filled;
            const ocoTag = isEmaTrail
              ? (p.is_live ? (p.sl_order_id ? `Algo SL · EMA${emaPeriod}` : "止损补挂中") : `影子 · EMA${emaPeriod}`)
              : p.is_live
                ? (p.sl_order_id ? (hasLadder ? (tp1Done ? "TP1已成 · 冲TP2" : "阶梯 OCO") : "OCO 已保护") : "止损补挂中")
                : (hasLadder ? (tp1Done ? "影子 · TP1已成" : "影子阶梯") : "影子 OCO");

            const qty = Number(p.qty) || 0;
            const entryPx = Number(p.entry_px) || 0;
            const slPx = Number(p.sl_px) || 0;
            const tpPx = Number(p.tp_px) || 0;
            const tp2Px = Number(p.tp2_px) || 0;
            const baseFee = Number(p.fee_usd) || 0;
            const baseFund = Number(p.funding_usd) || 0;
            const partPnl = Number(p.partial_realized_pnl) || 0;
            const partFee = Number(p.partial_exit_fee) || 0;
            const riskBase = Math.max(Number(p.risk_usd) || 0, 1e-9);
            const slGross = partPnl + qty * (p.side === 1 ? slPx - entryPx : entryPx - slPx);
            const slNet = slGross - baseFee - partFee - qty * slPx * takerFeeRate + baseFund;
            let tpNet = 0;
            if (isEmaTrail) {
              const emaGross = emaPx > 0 ? qty * (emaPx - entryPx) : 0;
              tpNet = emaPx > 0 ? emaGross - baseFee - qty * emaPx * takerFeeRate + baseFund : 0;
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
              ? (emaPx > 0 ? `EMA${emaPeriod} ${fmtPx(emaPx)}` : `EMA${emaPeriod} 追踪`)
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

    if (subTab === "orders") {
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
                    - oQty * o.limit_px * makerFeeRate - oQty * o.sl_px * takerFeeRate;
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
                return `
                  <tr>
                    <td><span class="pill ${sleevePillCls(o.sleeve)}">${esc(o.sleeve)}</span> <b>${esc(o.symbol.replace("USDT", ""))}</b></td>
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

    if (subTab === "radar") {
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
      const bSurgeLabel = bSurgeThresh > 0 ? ` · BTC6h<+${(bSurgeThresh * 100).toFixed(1).replace(/\.0$/, "")}%` : "";
      const bRsiMin = Number(cfg.b_rsi2_min ?? 87.5);
      const bRsiLabel = bRsiMin.toFixed(1).replace(/\.0$/, "");
      const bGate = !cfg.enabled_b
        ? "已关闭"
        : btc.b_surge_guard_active
          ? `BTC急拉避险暂停 (BTC6h ${fmtPct((btc.ret6h || 0) * 100, 1, true)})`
          : `扫描中 (72h≥+6% · RSI2≥${bRsiLabel} · 正费率${bSurgeLabel})`;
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
      const readyN = Number(uni.radar_ready_count) || 0;
      const nearN = Number(uni.radar_near_count) || 0;
      const blockedN = Math.max(0, radarList.length - readyN - nearN);
      return `
        <div class="ap-filter-bar">
          <span class="ap-cost-summary">
            <span>策略 A：<b class="${btc.crash_guard_active ? "warn" : ""}">${esc(aGate)}</b></span>
            <span class="sep">·</span>
            <span>策略 B：<b class="${btc.b_surge_guard_active ? "warn" : ""}">${esc(bGate)}</b></span>
            <span class="sep">·</span>
            <span>策略 C：<b class="${btc.crash_guard_active && cfg.enabled_c ? "pos" : ""}">${esc(cGate)}</b></span>
            <span class="sep">·</span>
            <span>策略 D：<b style="color:var(--purple)">${esc(dGate)}</b></span>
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

    if (subTab === "history") {
      const filteredTrades = tradeFilter === "all" ? allTrades : allTrades.filter((t) => t.sleeve === tradeFilter);
      const sumSlip = filteredTrades.reduce((acc, t) => acc + calcTradeSlippage(t).usd, 0);
      const sumFees = filteredTrades.reduce((acc, t) => acc + (Number(t.fee_usd) || 0), 0);
      const sumFund = filteredTrades.reduce((acc, t) => acc + (Number(t.funding_usd) || 0), 0);
      const tradesPage = paginate(filteredTrades, pgTrades, 10);
      pgTrades = tradesPage.page;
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
            <button type="button" data-f="all" class="${tradeFilter === "all" ? "active" : ""}">全部</button>
            <button type="button" data-f="A" class="${tradeFilter === "A" ? "active" : ""}">策略 A</button>
            <button type="button" data-f="B" class="${tradeFilter === "B" ? "active" : ""}">策略 B</button>
            <button type="button" data-f="C" class="${tradeFilter === "C" ? "active" : ""}">策略 C</button>
            <button type="button" data-f="D" class="${tradeFilter === "D" ? "active" : ""}">策略 D</button>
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
    const eventsPage = paginate(eventsAll, pgEvents, 10);
    pgEvents = eventsPage.page;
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

  function renderBoard() {
    const d = data;
    const isLive = d.mode === "live";
    const cfg = d.config || {};
    const btc = d.btc_regime || {};
    const slvA = d.sleeve_stats?.A || {};
    const slvB = d.sleeve_stats?.B || {};
    const slvC = d.sleeve_stats?.C || {};
    const slvD = d.sleeve_stats?.D || {};
    const uni = d.universe || {};
    const posList = Object.values(d.positions || {});
    const abcOpen = posList.filter((p) => p.sleeve !== "D").length;
    const dOpen = posList.filter((p) => p.sleeve === "D").length;
    const pendList = Object.values(d.pending || {});
    const radarList = uni.radar || [];
    const radarActionable = (Number(uni.radar_ready_count) || 0) + (Number(uni.radar_near_count) || 0);
    const allTrades = (d.trades || []).slice().reverse();
    const eventsAll = (d.events || []).slice().reverse();
    const presets = d.tier_presets || [];
    const btcPillCls = btc.bull_ok ? "pos" : btc.crash_guard_active ? "warn" : btc.short_ok ? "neg" : "warn";
    const eqBase = cfg.compounding !== false ? (Number(d.equity) || Number(d.capital) || 10000) : (Number(d.capital) || 10000);
    const oneR = eqBase * (Number(cfg.risk_per_trade) || 0.008);
    const rptOf = (k) => Number(cfg[`${k}_risk_per_trade`] ?? cfg.risk_per_trade ?? 0.008);
    const perSleeve = cfg.a_risk_per_trade != null || cfg.b_risk_per_trade != null || cfg.c_risk_per_trade != null;
    const abcPct = perSleeve
      ? ["a", "b", "c"].map((k) => (rptOf(k) * 100).toFixed(2).replace(/0$/, "")).join("/") + "%"
      : `${((cfg.risk_per_trade ?? 0.008) * 100).toFixed(1)}%`;
    const abcUsd = perSleeve
      ? ["a", "b", "c"].map((k) => fmtUsd(eqBase * rptOf(k), 0)).join("/")
      : fmtUsd(oneR, 0);
    const tierShort = { "smooth": "慢涨", "smooth+": "成长", "rp24": "平价" };
    const dOneR = eqBase * (Number(cfg.d_risk_per_trade) || 0.005);

    root.innerHTML = `
      ${d.last_error ? `<div class="pm-banner neg"><span>${esc(d.last_error)}</span><button type="button" class="pm-btn sm" id="bn-retry">重试扫描</button></div>` : ""}
      ${d.daily_breaker_active ? `<div class="pm-banner warn"><span>今日已触发 UTC 日内熔断 (${fmtNum(d.daily_r_pnl, 2)}R ≤ -${cfg.daily_loss_limit_r ?? 6}R)，暂停开新仓至次日 UTC 00:00</span></div>` : ""}

      <div class="ap-stack">
        <!-- Row 1: Apple Editorial Hero + Stocks Chart Bento Pair -->
        <section class="ap-hero-grid">
          <div class="ap-hero-card">
            <div>
              <div class="ap-hero-top">
                <span class="ap-eyebrow">${isLive ? "币安 USD-M 实盘总权益" : "影子模拟总权益"}</span>
                <span class="pill ${isLive ? "pos" : "blue"}">${esc(tierShort[cfg.risk_tier] || cfg.risk_tier || "1.0x")} · ${abcPct}R</span>
              </div>
              <div class="ap-hero-num">${fmtUsd(d.equity)}</div>
              <div class="ap-hero-sub">
                <span class="${signCls(d.pnl)}">${isLive ? "纯策略 " : ""}${fmtSignedUsd(d.pnl)} (${fmtPct(d.pnl_pct, 2, true)})</span>
                <span class="sep">·</span>
                <span class="meta">${isLive ? "策略浮盈" : "实时浮盈"} <b class="${signCls(d.unrealized_pnl)}">${fmtSignedUsd(d.unrealized_pnl)}</b></span>
                ${isLive ? `<span class="sep">·</span><span class="meta">可用 ${fmtUsd(d.available_balance, 0)}</span>` : ""}
              </div>
            </div>

            <div class="ap-kpi-strip">
              <div class="ap-kpi">
                <span>胜率</span>
                <strong>${allTrades.length ? fmtPct(d.win_rate, 1) : "—"}</strong>
              </div>
              <div class="ap-kpi">
                <span>盈亏比</span>
                <strong>${allTrades.length ? fmtNum(d.profit_factor, 2) : "—"}</strong>
              </div>
              <div class="ap-kpi">
                <span>累计 R</span>
                <strong class="${signCls(d.total_r)}">${d.total_r >= 0 ? "+" : ""}${fmtNum(d.total_r, 2)}R</strong>
              </div>
              <div class="ap-kpi">
                <span>最大回撤</span>
                <strong>${fmtPct(d.max_dd_pct, 2)}</strong>
              </div>
            </div>
          </div>

          <div class="ap-chart-card">
            <div class="ap-chart-head">
              <div>
                <div class="ap-eyebrow">${isLive ? "纯策略收益曲线" : "收益曲线"}</div>
                <div class="ap-chart-val ${signCls(d.pnl)}">${fmtSignedUsd(d.pnl)}</div>
              </div>
              <div class="ap-seg" id="lo-range">
                <button type="button" data-r="24h" class="${range === "24h" ? "active" : ""}">1D</button>
                <button type="button" data-r="7d" class="${range === "7d" ? "active" : ""}">1W</button>
                <button type="button" data-r="30d" class="${range === "30d" ? "active" : ""}">1M</button>
                <button type="button" data-r="all" class="${range === "all" ? "active" : ""}">ALL</button>
              </div>
            </div>
            <div class="ap-chart-box" id="lo-chart"></div>
          </div>
        </section>

        <!-- Row 2: Apple 3-Card Bento Strip (Controls · Market & Risk · Sleeves) -->
        <section class="ap-bento-3">
          <div class="ap-bento-card">
            <div style="display:flex;flex-direction:column;gap:8px">
              <div class="ap-hero-top">
                <span class="ap-eyebrow">运行与风险档位</span>
                <span class="mono muted" style="font-size:12px">${esc(cfg.risk_tier || "1.0x")} 档</span>
              </div>
              <div class="ap-seg full">
                <button type="button" id="side-mode-live" class="${isLive ? "active-live" : ""}">币安实盘</button>
                <button type="button" id="side-mode-shadow" class="${!isLive ? "active-shadow" : ""}">影子模拟</button>
              </div>
              <div class="ap-tier-pills" id="side-tier-chips">
                ${presets.map((p) => `
                  <button type="button" class="ap-tier-pill ${cfg.risk_tier === p.id ? "active" : ""}" data-tier="${esc(p.id)}" title="${esc(p.label)}">${esc(tierShort[p.id] || p.id)}</button>
                `).join("")}
              </div>
            </div>
            <div class="ap-kv-rows">
              <div class="ap-kv">
                <span class="k">A/B/C 风险 / 单笔 1R</span>
                <span class="v">${abcPct} · ${abcUsd}</span>
              </div>
              <div class="ap-kv">
                <span class="k">D 轧空独立 1R</span>
                <span class="v" style="color:var(--purple)">${((cfg.d_risk_per_trade ?? 0.005) * 100).toFixed(1)}% · ${fmtUsd(dOneR, 0)}</span>
              </div>
              <div class="ap-kv">
                <span class="k">单仓 / 总杠杆上限</span>
                <span class="v">${fmtNum(cfg.max_pos_lev ?? 1.5, 1)}x / ${fmtNum(cfg.max_total_gross_lev ?? 4.5, 1)}x</span>
              </div>
              <div class="ap-kv">
                <span class="k">复利 / 单币冷却</span>
                <span class="v">${cfg.compounding !== false ? "开启" : "关闭"} · ${cfg.cooldown_hours ?? 72}h / C ${cfg.c_cooldown_hours ?? 48}h</span>
              </div>
            </div>
            <div class="ap-action-row">
              <button type="button" class="pm-btn ${d.running ? "dark" : (isLive ? "pos" : "primary")} sm" style="flex:1" id="side-btn-toggle">
                ${d.running ? "运行中 · 暂停" : (isLive ? "启动实盘" : "启动策略")}
              </button>
              <button type="button" class="pm-btn sm" id="side-btn-step">扫描</button>
              <button type="button" class="pm-btn danger sm" id="side-btn-flatten">全平</button>
            </div>
          </div>

          <div class="ap-bento-card">
            <div style="display:flex;flex-direction:column;gap:8px">
              <div class="ap-hero-top">
                <span class="ap-eyebrow">市场体制与实时风控</span>
                <span class="mono muted" style="font-size:12px">Top-${uni.liquid_count || 80} / D-${cfg.d_top_n_liquid || 150}</span>
              </div>
              <div class="pill ${btcPillCls} ap-regime-pill" title="${esc(btc.label || "—")}">${esc(btc.label || "—")}</div>
            </div>
            <div class="ap-kv-rows">
              <div class="ap-kv">
                <span class="k">BTC 现价 / 6h / 24h</span>
                <span class="v">${btc.price ? fmtUsd(btc.price, 0) : "—"} · <b class="${btc.b_surge_guard_active ? "warn" : signCls(btc.ret6h)}">${btc.price ? fmtPct((btc.ret6h || 0) * 100, 1, true) : "—"}</b> / <b class="${signCls(btc.ret24h)}">${btc.price ? fmtPct((btc.ret24h || 0) * 100, 1, true) : "—"}</b></span>
              </div>
              <div class="ap-kv">
                <span class="k">BTC EMA168 / 336</span>
                <span class="v">${btc.ema168 ? fmtUsd(btc.ema168, 0) : "—"} / ${btc.ema336 ? fmtUsd(btc.ema336, 0) : "—"}</span>
              </div>
              <div class="ap-kv">
                <span class="k">当前杠杆 / 净敞口</span>
                <span class="v">${fmtNum(d.gross_leverage, 2)}x · ${fmtSignedUsd(d.net_notional, 0)}</span>
              </div>
              <div class="ap-kv">
                <span class="k">并发槽位 (A-C / D)</span>
                <span class="v">${abcOpen}/${cfg.max_total_positions || 5} 仓 · <b style="color:var(--purple)">${dOpen}/${cfg.sleeve_d_max_pos || 2} 仓</b></span>
              </div>
              <div class="ap-kv">
                <span class="k">今日盈亏 / 熔断</span>
                <span class="v ${signCls(d.daily_r_pnl)}">${d.daily_r_pnl >= 0 ? "+" : ""}${fmtNum(d.daily_r_pnl, 2)}R <span class="muted">/ -${cfg.daily_loss_limit_r ?? 6}R</span></span>
              </div>
              <div class="ap-kv">
                <span class="k">${isLive ? "账户钱包 / 已实现" : "已实现盈亏"}</span>
                <span class="v ${isLive ? "" : signCls(d.realized_pnl)}">${isLive ? `${fmtUsd(d.cash, 0)} · ${fmtSignedUsd(d.realized_pnl, 0)}` : fmtSignedUsd(d.realized_pnl)}</span>
              </div>
            </div>
          </div>

          <div class="ap-bento-card" style="gap:8px">
            <div class="ap-hero-top">
              <span class="ap-eyebrow">四策略引擎 V3.2</span>
              <button type="button" id="lo-jump-radar" class="pill ${radarActionable > 0 ? "pos" : radarList.length > 0 ? "warn" : ""}" style="border:none;cursor:pointer">
                ${radarActionable > 0 ? `候选逼近 ${radarActionable}` : radarList.length > 0 ? `0 逼近 · ${radarList.length} 被拦` : "暂无候选"}
              </button>
            </div>
            <div style="display:flex;flex-direction:column;gap:5px">
              <div class="ap-sleeve-row">
                <div class="ap-sleeve-top">
                  <span class="ap-sleeve-name">策略 A · 7d 突破</span>
                  <span class="pill warn">${slvA.open || 0}/${slvA.max || 3} 仓</span>
                </div>
                <div class="ap-sleeve-meta">
                  <span>量比 ${Number(cfg.a_vol_mult ?? 1.2).toFixed(1)}x · 阶梯 ${cfg.a_tp1_rr ?? 1.2}/${cfg.a_tp2_rr ?? 1.8}R · ${slvA.trades || 0} 笔</span>
                  <b class="${signCls(slvA.sum_r)}">${slvA.sum_r >= 0 ? "+" : ""}${fmtNum(slvA.sum_r || 0, 2)}R</b>
                </div>
              </div>
              <div class="ap-sleeve-row">
                <div class="ap-sleeve-top">
                  <span class="ap-sleeve-name">策略 B · 高胜率急拉空</span>
                  <span class="pill blue">${slvB.open || 0}/${slvB.max || 2} 仓</span>
                </div>
                <div class="ap-sleeve-meta">
                  <span>4.5ATR/0.4R · 6h守卫${((cfg.b_btc_surge_guard_pct ?? 0.02) * 100).toFixed(0)}%${(cfg.b_oi_surge_chg6_pct ?? 0.01) > 0 ? ` · OI>${((cfg.b_oi_surge_chg6_pct ?? 0.01) * 100).toFixed(1)}%→${Number(cfg.b_oi_surge_risk_mult ?? 0.5).toFixed(1)}x` : ""} · ${slvB.trades || 0} 笔</span>
                  <b class="${signCls(slvB.sum_r)}">${slvB.sum_r >= 0 ? "+" : ""}${fmtNum(slvB.sum_r || 0, 2)}R</b>
                </div>
              </div>
              <div class="ap-sleeve-row">
                <div class="ap-sleeve-top">
                  <span class="ap-sleeve-name">策略 C · G6 恐慌狙击多</span>
                  <span class="pill pos">${slvC.open || 0}/${slvC.max ?? cfg.sleeve_c_max_pos ?? 3} 仓</span>
                </div>
                <div class="ap-sleeve-meta">
                  <span>BTC≤-${Math.round((cfg.btc_crash_guard_pct ?? 0.06) * 100)}% · ${Number(cfg.c_sl_atr ?? 4.0).toFixed(0)}ATR/${Number(cfg.c_tp_rr ?? 0.50).toFixed(1)}R · ${slvC.trades || 0} 笔</span>
                  <b class="${signCls(slvC.sum_r)}">${slvC.sum_r >= 0 ? "+" : ""}${fmtNum(slvC.sum_r || 0, 2)}R</b>
                </div>
              </div>
              <div class="ap-sleeve-row">
                <div class="ap-sleeve-top">
                  <span class="ap-sleeve-name">策略 D · 负费率轧空多</span>
                  <span class="pill purple">${slvD.open || 0}/${slvD.max ?? cfg.sleeve_d_max_pos ?? 2} 仓</span>
                </div>
                <div class="ap-sleeve-meta">
                  <span>≤${Number(cfg.d_max_funding_bp ?? -0.75).toFixed(2)}bp${(cfg.d_min_oi_to_vol24 ?? 0.12) > 0 ? ` · OI/V≥${Number(cfg.d_min_oi_to_vol24 ?? 0.12).toFixed(2)}` : ""} · EMA${cfg.d_ema_exit_period ?? 18} · ${((cfg.d_risk_per_trade ?? 0.005) * 100).toFixed(1)}%R · ${slvD.trades || 0} 笔</span>
                  <b class="${signCls(slvD.sum_r)}">${slvD.sum_r >= 0 ? "+" : ""}${fmtNum(slvD.sum_r || 0, 2)}R</b>
                </div>
              </div>
            </div>
          </div>
        </section>

        <!-- Row 3: Full-Width Porcelain Activity Card -->
        <section class="ap-card flush" id="lo-activity-card">
          <div class="ap-bar-head">
            <div class="ap-seg" id="pm-subtabs">
              <button type="button" class="${subTab === "positions" ? "active" : ""}" data-sub="positions">持仓 (${posList.length})</button>
              <button type="button" class="${subTab === "orders" ? "active" : ""}" data-sub="orders">挂单 (${pendList.length})</button>
              <button type="button" class="${subTab === "radar" ? "active" : ""}" data-sub="radar">候选 (${radarActionable})</button>
              <button type="button" class="${subTab === "history" ? "active" : ""}" data-sub="history">历史成交 (${allTrades.length})</button>
              <button type="button" class="${subTab === "activity" ? "active" : ""}" data-sub="activity">运行日志</button>
            </div>
            <span class="ap-bar-meta">
              净敞口 ${fmtSignedUsd(d.net_notional, 0)} · 更新 ${fmtBj(d.last_update || Date.now()).slice(6)}
            </span>
          </div>
          <div id="pm-subpanel">${renderSubPanel(posList, pendList, radarList, allTrades, eventsAll)}</div>
        </section>
      </div>
    `;

    // Bind board events
    root.querySelectorAll("#lo-range button").forEach((b) => {
      b.addEventListener("click", () => {
        range = b.dataset.r;
        renderBoard();
      });
    });
    root.querySelectorAll("#pm-subtabs button").forEach((b) => {
      b.addEventListener("click", () => {
        subTab = b.dataset.sub;
        renderBoard();
      });
    });
    const jumpToRadar = () => {
      subTab = "radar";
      renderBoard();
      document.getElementById("lo-activity-card")?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    };
    document.getElementById("lo-jump-radar")?.addEventListener("click", jumpToRadar);
    document.getElementById("lo-empty-radar")?.addEventListener("click", jumpToRadar);
    root.querySelectorAll("#lo-trade-filter button").forEach((b) => {
      b.addEventListener("click", () => {
        tradeFilter = b.dataset.f;
        pgTrades = 1;
        renderBoard();
      });
    });
    bindPager(root, "lo-pg-tr", (p) => { pgTrades = p; renderBoard(); });
    bindPager(root, "lo-pg-ev", (p) => { pgEvents = p; renderBoard(); });

    document.getElementById("bn-retry")?.addEventListener("click", () => runAction("/api/limitoco/step", {}, "扫描完成"));
    document.getElementById("side-mode-live")?.addEventListener("click", () => switchMode("live"));
    document.getElementById("side-mode-shadow")?.addEventListener("click", () => switchMode("shadow"));
    document.getElementById("side-btn-step")?.addEventListener("click", () => runAction("/api/limitoco/step", {}, "扫描完成"));
    document.getElementById("side-btn-toggle")?.addEventListener("click", () => {
      const next = !data.running;
      runAction(next ? "/api/limitoco/start" : "/api/limitoco/stop", {}, next ? "引擎已启动" : "引擎已暂停");
    });
    document.getElementById("side-btn-flatten")?.addEventListener("click", triggerFlatten);

    root.querySelectorAll("#side-tier-chips [data-tier]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const tierId = btn.dataset.tier;
        if (tierId === cfg.risk_tier) return;
        const p = presets.find((x) => x.id === tierId);
        if (!p) return;
        const rDesc = p.a_risk_per_trade != null
          ? `A/B/C/D ${[p.a_risk_per_trade, p.b_risk_per_trade, p.c_risk_per_trade, p.d_risk_per_trade].map((v) => (v * 100).toFixed(2)).join("/")}%R`
          : `A/B/C ${(p.risk_per_trade * 100).toFixed(1)}%R`;
        if (confirm(`确认将风险档位切换为 ${p.label}（${rDesc} · 单仓 ${p.max_pos_lev}x · 总杠杆 ${p.max_total_gross_lev}x）？`)) {
          runAction("/api/limitoco/config", { risk_tier: p.id }, `已切换至 ${p.label}`);
        }
      });
    });

    const startCap = Number(d.capital) || 10000;
    const pts = (d.history || []).map(([ts, eq]) => ({ ts, val: Number(eq) - startCap }));
    renderLineChart(document.getElementById("lo-chart"), filterRange(pts, range), {
      zeroLine: 0,
      formatY: (v) => fmtSignedUsd(v, 0),
      formatTip: (v) => `盈亏 ${fmtSignedUsd(v)}`,
    });
  }

  function renderMarkets() {
    const d = data;
    const fn = d.funnel || {};
    const uni = d.universe || {};
    const rows = uni.top80_preview || [];

    root.innerHTML = `
      <div class="ap-page-head">
        <div>
          <h1 class="ap-page-title">Top-${uni.liquid_count || 80} 流动性市场</h1>
          <div class="ap-page-sub">全市场永续 ${uni.total_perps || 0} 个 · 最近扫描 ${d.scan_duration_ms || 0}ms · 排除美股代币、保留黄金白银大宗</div>
        </div>
        <button type="button" class="pm-btn dark sm" id="mk-btn-step">立即重扫</button>
      </div>

      <section class="ap-funnel-strip">
        <div class="ap-funnel-tile"><span>扫描币×时</span><strong>${fn.bars_scanned || 0}</strong></div>
        <div class="ap-funnel-tile"><span>A 信号/挂单</span><strong>${fn.a_raw_cross || 0}/${fn.a_placed || 0}</strong></div>
        <div class="ap-funnel-tile"><span>B 信号/挂单</span><strong>${fn.b_raw_rip || 0}/${fn.b_placed || 0}</strong></div>
        <div class="ap-funnel-tile"><span>C 恐慌/挂单</span><strong>${fn.c_raw_panic || 0}/${fn.c_placed || 0}</strong></div>
        <div class="ap-funnel-tile"><span>D 轧空/开仓</span><strong>${fn.d_raw_breakout || 0}/${fn.d_entered || 0}</strong></div>
        <div class="ap-funnel-tile"><span>成交/撤单</span><strong>${fn.filled || 0}/${(fn.expired || 0) + (fn.runaway || 0)}</strong></div>
        <div class="ap-funnel-tile"><span>防追空/B避险</span><strong>${fn.a_crash_blocked || 0}/${fn.b_surge_blocked || 0}</strong></div>
        <div class="ap-funnel-tile"><span>费率/非8h拦</span><strong>${(fn.a_fund_blocked || 0) + (fn.b_fund_blocked || 0) + (fn.c_fund_blocked || 0) + (fn.d_fund_blocked || 0) + (fn.d_interval_blocked || 0)}</strong></div>
        <div class="ap-funnel-tile"><span>SL 超限</span><strong>${(fn.a_sl_rejected || 0) + (fn.b_sl_rejected || 0) + (fn.c_sl_rejected || 0) + (fn.d_sl_rejected || 0)}</strong></div>
        <div class="ap-funnel-tile"><span>冷却中</span><strong>${Object.keys(d.cooldowns || {}).length}</strong></div>
      </section>

      ${rows.length ? `
        <section class="ap-market-grid">
          ${rows.map((r) => {
            const sym = r.symbol.replace("USDT", "");
            return `
              <div class="ap-market-card">
                <div class="ap-market-top">
                  <div class="ap-market-sym">
                    <div class="ap-avatar ${r.is_commodity ? "a" : ""}">${esc(sym.slice(0, 2))}</div>
                    <span>${esc(sym)}</span>
                    ${r.is_commodity ? `<span class="pill warn">大宗</span>` : ""}
                  </div>
                  <span class="pill ${signCls(r.ret24h)}">${fmtPct(r.ret24h, 2, true)}</span>
                </div>
                <div class="ap-market-px">${fmtPx(r.price)}</div>
                <div class="ap-market-foot">
                  <span>7d日均 $${fmtNum(r.daily_qv7_m, 0)}M</span>
                  <span class="${r.funding_bp >= 0 ? "pos" : "neg"}">${r.funding_bp >= 0 ? "+" : ""}${fmtNum(r.funding_bp, 2)}bp</span>
                </div>
              </div>
            `;
          }).join("")}
        </section>
      ` : `<div class="ap-card"><div class="empty">正在等待流动性池快照…</div></div>`}
    `;

    document.getElementById("mk-btn-step")?.addEventListener("click", () => runAction("/api/limitoco/step", {}, "扫描完成"));
  }

  function renderSettings() {
    const d = data;
    const isLive = d.mode === "live";
    const cfg = d.config || {};
    const presets = d.tier_presets || [];

    root.innerHTML = `
      <div class="ap-page-head">
        <div>
          <h1 class="ap-page-title">策略与风控设置</h1>
          <div class="ap-page-sub">Limit-OCO V3.2 · A 7d突破 + B 高胜率急拉空(6hOI缩仓) + C G6恐慌狙击多 + D 负费率轧空多(OI/Vol过滤)</div>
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
              <div class="field"><label>A 突破量比 (x)</label><input id="lo-f-avolm" type="number" step="0.05" min="0.5" max="5" value="${(cfg.a_vol_mult ?? 1.2).toFixed(2)}" /></div>
              <div class="field"><label>A 阶梯 TP1 (R)</label><input id="lo-f-atp1" type="number" step="0.1" min="0.4" max="5" value="${(cfg.a_tp1_rr ?? 1.2).toFixed(1)}" /></div>
              <div class="field"><label>A 阶梯 TP2 (R)</label><input id="lo-f-atp2" type="number" step="0.1" min="0" max="8" value="${(cfg.a_tp2_rr ?? 1.8).toFixed(1)}" /></div>
              <div class="field"><label>A 多单同向上限</label><input id="lo-f-assl" type="number" min="1" max="6" value="${cfg.sleeve_a_max_same_side ?? 2}" /></div>
              <div class="field"><label>A 空单同向上限</label><input id="lo-f-asss" type="number" min="1" max="6" value="${cfg.sleeve_a_max_same_side_short ?? 3}" /></div>
              <div class="field"><label>单币冷却 (h)</label><input id="lo-f-cool" type="number" step="6" min="0" max="240" value="${cfg.cooldown_hours ?? 72}" /></div>
              <div class="field"><label>UTC 日内熔断 (R)</label><input id="lo-f-brk" type="number" step="0.5" min="0" max="20" value="${cfg.daily_loss_limit_r ?? 6.0}" /></div>
              <div class="field"><label>B 日RSI2下限</label><input id="lo-f-brsi" type="number" step="0.5" min="50" max="99" value="${(cfg.b_rsi2_min ?? 87.5).toFixed(1)}" /></div>
              <div class="field"><label>B 反比仓位基准SL (%)</label><input id="lo-f-binvsl" type="number" step="0.5" min="0" max="30" value="${((cfg.b_inv_sl_ref ?? 0.09) * 100).toFixed(1)}" /></div>
              <div class="field"><label>B BTC6h急拉守卫 (%)</label><input id="lo-f-bsurge" type="number" step="0.5" min="0" max="30" value="${((cfg.b_btc_surge_guard_pct ?? 0.02) * 100).toFixed(1)}" /></div>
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
              <div class="field"><label>D 离场 EMA (h)</label><input id="lo-f-dema" type="number" step="1" min="6" max="48" value="${cfg.d_ema_exit_period ?? 18}" /></div>
              <div class="field"><label>A-C Top-N 流动性池</label><input id="lo-f-topn" type="number" step="5" min="20" max="150" value="${cfg.top_n_liquid ?? 80}" /></div>
              <div class="field" style="grid-column: 1 / -1"><label>行情代理 URL</label><input id="lo-f-proxy" type="text" value="${esc(cfg.proxy_url || "")}" placeholder="直连留空" /></div>
            </div>
            <div class="check-grid">
              <label class="check-row"><div><strong>复利滚存</strong><small>1R 随权益自动缩放</small></div><input id="lo-f-comp" type="checkbox" ${cfg.compounding !== false ? "checked" : ""} /></label>
              <label class="check-row"><div><strong>策略 A · 7d 突破</strong><small>量比 1.2x · 对称费率 ≤0/≥0 · 阶梯 1.2R/1.8R</small></div><input id="lo-f-ena" type="checkbox" ${cfg.enabled_a !== false ? "checked" : ""} /></label>
              <label class="check-row"><div><strong>策略 B · 3d 急拉空</strong><small>RSI2≥87.5 · 反比SL仓位 · BTC6h守卫</small></div><input id="lo-f-enb" type="checkbox" ${cfg.enabled_b !== false ? "checked" : ""} /></label>
              <label class="check-row"><div><strong>策略 C · G6 恐慌狙击多</strong><small>BTC≤-6% · 币种≤-10% · 负费率 · 4ATR/0.5R</small></div><input id="lo-f-enc" type="checkbox" ${cfg.enabled_c !== false ? "checked" : ""} /></label>
              <label class="check-row"><div><strong>策略 D · 负费率轧空多</strong><small>Top150纯加密 · 费率≤-0.75bp · 市价+EMA18</small></div><input id="lo-f-end" type="checkbox" ${cfg.enabled_d !== false ? "checked" : ""} /></label>
              <label class="check-row"><div><strong>D 仅限 8h 结算周期</strong><small>排除币安提频至 1h/4h 的极端妖币</small></div><input id="lo-f-d8h" type="checkbox" ${cfg.d_only_8h_funding !== false ? "checked" : ""} /></label>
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
            ${preflightMsg ? `<div class="pm-banner ${preflightOk ? "pos" : "neg"}" style="margin-bottom:12px;padding:9px 12px;font-size:12px"><span>${esc(preflightMsg)}</span></div>` : ""}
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
      const sOf = (k) => { const v = Number(document.getElementById(`lo-f-${k}rpt`)?.value); return v > 0 ? v / 100 : rpt; };
      const oneR = cap * sOf("a");
      const bOneR = cap * sOf("b");
      const cOneR = cap * sOf("c");
      const dOneR = cap * dRpt;
      const sim = document.getElementById("lo-sim");
      if (sim) {
        sim.innerHTML = `
          <div class="ap-kv"><span class="k">A/B/C 单笔止损 (1R)</span><span class="v warn">-${fmtUsd(oneR, 0)} / -${fmtUsd(bOneR, 0)} / -${fmtUsd(cOneR, 0)}</span></div>
          <div class="ap-kv"><span class="k">策略 D 独立 1R (轧空)</span><span class="v" style="color:var(--purple)">-${fmtUsd(dOneR)}</span></div>
          <div class="ap-kv"><span class="k">${aTpLbl}</span><span class="v pos">+${fmtUsd(oneR * aBlendR)}</span></div>
          <div class="ap-kv"><span class="k">策略 B 止盈 (0.40R)</span><span class="v info">+${fmtUsd(bOneR * 0.4)}</span></div>
          <div class="ap-kv"><span class="k">策略 C 止盈 (${cTp.toFixed(2)}R)</span><span class="v pos">+${fmtUsd(cOneR * cTp)}</span></div>
          <div class="ap-kv"><span class="k">单仓 / 总名义</span><span class="v">${fmtUsd(cap * posLev, 0)} / ${fmtUsd(cap * grossLev, 0)}</span></div>
          <div class="ap-kv"><span class="k">日内熔断 (-${fmtNum(brkR, 1)}R)</span><span class="v neg">-${fmtUsd(oneR * brkR)}</span></div>
        `;
      }
    };
    updateSim();

    ["lo-f-cap", "lo-f-rpt", "lo-f-arpt", "lo-f-brpt", "lo-f-crpt", "lo-f-drpt", "lo-f-poslev", "lo-f-grosslev", "lo-f-brk", "lo-f-atp1", "lo-f-atp2", "lo-f-ctp"].forEach((id) => {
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
      if (busy) return;
      busy = true;
      try {
        const rep = await apiPost("/api/limitoco/preflight", {});
        preflightOk = !!rep.ok;
        preflightMsg = rep.message || (rep.ok ? "连接成功" : "连接失败");
        showToast(preflightMsg, rep.ok ? "pos" : "neg", 4500);
        renderSettings();
      } catch (e) {
        preflightOk = false;
        preflightMsg = e.message;
        renderSettings();
      } finally {
        busy = false;
      }
    });

    document.getElementById("btn-mode-shadow")?.addEventListener("click", () => switchMode("shadow"));
    document.getElementById("btn-mode-live")?.addEventListener("click", () => switchMode("live"));

    document.getElementById("lo-btn-reset")?.addEventListener("click", () => {
      const cap = Math.max(100, Number(document.getElementById("lo-f-cap")?.value) || 10000);
      if (confirm(`确认以 ${fmtUsd(cap, 0)} 重置当前账本？`)) {
        runAction("/api/limitoco/reset", { capital: cap }, "账本已重置");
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
      document.getElementById("lo-f-atp1").value = "1.2";
      document.getElementById("lo-f-atp2").value = "1.8";
      document.getElementById("lo-f-assl").value = "2";
      document.getElementById("lo-f-asss").value = "3";
      document.getElementById("lo-f-cool").value = "72";
      document.getElementById("lo-f-brk").value = "6.0";
      document.getElementById("lo-f-brsi").value = "87.5";
      document.getElementById("lo-f-binvsl").value = "9.0";
      document.getElementById("lo-f-bsurge").value = "2.0";
      document.getElementById("lo-f-boichg").value = "1.0";
      document.getElementById("lo-f-boimult").value = "0.50";
      document.getElementById("lo-f-doiv").value = "0.12";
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
      document.getElementById("lo-f-topn").value = "80";
      updateSim();
      showToast("已恢复 1.0x 默认值，请点击保存", "info");
    });

    document.getElementById("lo-btn-save")?.addEventListener("click", () => {
      const bMax = parseInt(document.getElementById("lo-f-bmax")?.value || "2", 10);
      const aSsLong = parseInt(document.getElementById("lo-f-assl")?.value || "2", 10);
      const aSsShort = parseInt(document.getElementById("lo-f-asss")?.value || "3", 10);
      const aVolMult = Number(document.getElementById("lo-f-avolm")?.value) || 1.2;
      const aTp1 = Number(document.getElementById("lo-f-atp1")?.value) || 1.2;
      const aTp2Raw = Number(document.getElementById("lo-f-atp2")?.value);
      const aTp2 = Number.isFinite(aTp2Raw) ? aTp2Raw : 1.8;
      const bRsiMin = Number(document.getElementById("lo-f-brsi")?.value) || 87.5;
      const bInvSlRaw = Number(document.getElementById("lo-f-binvsl")?.value);
      const bInvSlRef = Number.isFinite(bInvSlRaw) ? Math.max(0, bInvSlRaw) / 100 : 0.09;
      const bSurgeRaw = Number(document.getElementById("lo-f-bsurge")?.value);
      const bSurgePct = Number.isFinite(bSurgeRaw) ? Math.max(0, bSurgeRaw) / 100 : 0.02;
      const bOiChgRaw = Number(document.getElementById("lo-f-boichg")?.value);
      const bOiChgPct = Number.isFinite(bOiChgRaw) ? Math.max(0, bOiChgRaw) / 100 : 0.01;
      const bOiMultRaw = Number(document.getElementById("lo-f-boimult")?.value);
      const bOiMult = Number.isFinite(bOiMultRaw) && bOiMultRaw > 0 ? Math.min(1, Math.max(0.1, bOiMultRaw)) : 0.5;
      const dOivRaw = Number(document.getElementById("lo-f-doiv")?.value);
      const dMinOiv = Number.isFinite(dOivRaw) ? Math.max(0, dOivRaw) : 0.12;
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
        a_tp1_rr: aTp1,
        a_tp2_rr: aTp2,
        sleeve_a_max_same_side: aSsLong,
        sleeve_a_max_same_side_short: aSsShort,
        cooldown_hours: parseInt(document.getElementById("lo-f-cool")?.value || "72", 10),
        daily_loss_limit_r: Number(document.getElementById("lo-f-brk")?.value) || 6.0,
        b_rsi2_min: bRsiMin,
        b_inv_sl_ref: bInvSlRef,
        b_oi_surge_chg6_pct: bOiChgPct,
        b_oi_surge_risk_mult: bOiMult,
        b_btc_surge_guard_pct: bSurgePct,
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
        d_ema_exit_period: parseInt(document.getElementById("lo-f-dema")?.value || "18", 10),
        d_only_8h_funding: !!document.getElementById("lo-f-d8h")?.checked,
        top_n_liquid: parseInt(document.getElementById("lo-f-topn")?.value || "80", 10),
        proxy_url: (document.getElementById("lo-f-proxy")?.value || "").trim(),
        compounding: !!document.getElementById("lo-f-comp")?.checked,
        enabled_a: !!document.getElementById("lo-f-ena")?.checked,
        enabled_b: !!document.getElementById("lo-f-enb")?.checked,
        enabled_c: !!document.getElementById("lo-f-enc")?.checked,
        enabled_d: !!document.getElementById("lo-f-end")?.checked,
      };
      runAction("/api/limitoco/config", payload, "配置已保存");
    });
  }

  return {
    async mount(el, initialTab = "board") {
      root = el;
      tab = initialTab;
      cdTimer = setInterval(updateCountdown, 1000);
      await load();
    },
    setTab(next) {
      tab = next;
      render();
    },
    async refresh() {
      await load();
    },
    async poll() {
      if (!data || busy) return;
      if (tab === "settings") {
        const next = await apiGet("/api/limitoco");
        data = next;
        syncNavbar();
        return;
      }
      await load();
    },
    toggleRun() {
      if (!data) return;
      const next = !data.running;
      runAction(next ? "/api/limitoco/start" : "/api/limitoco/stop", {}, next ? "引擎已启动" : "引擎已暂停");
    },
    destroy() {
      if (cdTimer) clearInterval(cdTimer);
    },
  };
}
