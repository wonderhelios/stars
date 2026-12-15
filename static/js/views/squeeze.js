import { apiGet, apiPost, showToast } from "../core/api.js";
import {
  buildPnlCurve,
  esc,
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

export function createSqueezeView() {
  let root = null;
  let data = null;
  let tab = "board"; // board | markets | settings
  let subTab = "positions"; // positions | history | activity
  let range = "all";
  let pgTrades = 1;
  let pgEvents = 1;
  let busy = false;
  let cdTimer = null;
  let preflightMsg = "";
  let preflightOk = false;

  function syncNavbar() {
    if (!data) return;
    const isLive = data.mode === "live";
    const badge = document.getElementById("nav-mode-badge");
    if (badge) {
      badge.className = `pm-mode-badge ${isLive ? "live" : "shadow"}`;
      badge.innerHTML = `<span class="dot"></span>${isLive ? "轧空实盘" : "轧空影子"}`;
    }
    const runBtn = document.getElementById("btn-toggle-run");
    if (runBtn) {
      runBtn.textContent = data.running ? "暂停" : isLive ? "启动实盘" : "启动影子";
      runBtn.className = data.running ? "pm-btn ghost sm" : isLive ? "pm-btn pos sm" : "pm-btn primary sm";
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
      const syncTs = Number(data.last_update) || 0;
      if (!syncTs) {
        fEl.className = "pm-fresh";
        fTxt.textContent = "未同步";
      } else {
        const ageSec = Math.max(0, Math.floor((Date.now() - syncTs) / 1000));
        const ageStr =
          ageSec < 60
            ? `${ageSec}s前`
            : ageSec < 3600
              ? `${Math.floor(ageSec / 60)}m前`
              : `${Math.floor(ageSec / 3600)}h前`;
        fTxt.textContent = data.running ? ageStr : `暂停 · ${ageStr}`;
        if (!data.running) fEl.className = "pm-fresh";
        else if (ageSec <= 75) fEl.className = "pm-fresh ok";
        else if (ageSec <= 180) fEl.className = "pm-fresh warn";
        else fEl.className = "pm-fresh stale";
      }
    }
  }

  async function load() {
    data = await apiGet("/api/squeeze");
    const foot = document.getElementById("foot-updated");
    if (foot) foot.textContent = `${data.mode === "live" ? "轧空实盘" : "轧空影子"} · 同步于 ${fmtBj(data.last_update || Date.now())}`;
    syncNavbar();
    render();
  }

  async function switchMode(target) {
    if (!data || busy || data.mode === target) return;
    if (target === "live") {
      const ok = confirm(
        "确认将「负费率轧空」切换为币安 USD-M 实盘模式？\n\n同账户安全隔离：\n• 独立订单前缀 starsq_，全平不影响主策略\n• 跨引擎同币互斥锁（自动避开主策略持仓/挂单）\n• 首次实盘默认 0.5x-T150 (0.5%R · 最多2仓 · EMA18)，切换后默认暂停，确认参数后再点启动。"
      );
      if (!ok) return;
    }
    await runAction(
      "/api/squeeze/mode",
      { mode: target },
      target === "live" ? "轧空已切至币安实盘（默认暂停）" : "轧空已切至影子模拟"
    );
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

  function triggerFlatten() {
    if (!data) return;
    const isLive = data.mode === "live";
    const msg = isLive
      ? "确认紧急撤销所有 starsq_ 止损单、市价平掉全部轧空实盘仓位并暂停？（主策略 Limit-OCO 仓位不受影响）"
      : "确认平掉所有负费率轧空影子持仓并暂停引擎？";
    if (confirm(msg)) {
      runAction("/api/squeeze/flatten", {}, isLive ? "轧空实盘已全平并暂停" : "轧空影子已全平并暂停");
    }
  }

  function render() {
    if (!root || !data) return;
    if (tab === "board") renderBoard();
    else if (tab === "markets") renderMarkets();
    else renderSettings();
  }

  function renderSubPanel(posList, allTrades, eventsAll) {
    const cfg = data?.config || {};
    const slCostRate = (Number(cfg.sl_cost_bps) || 12.0) / 10000;
    const exitCostRate = (Number(cfg.exit_cost_bps) || 8.0) / 10000;
    const emaN = cfg.ema_exit_period || 24;

    if (subTab === "positions") {
      if (!posList.length) {
        return `<div class="empty">当前空仓，等待下一个整点 7d 负费率放量突破信号。</div>`;
      }
      return `
        <div>
          <div class="ap-pos-head">
            <span>市场与开仓特征</span>
            <span>现价 / 开仓</span>
            <span>止损 SL — 趋势线 EMA${emaN} (触发预估净盈亏)</span>
            <span>仓位与持仓</span>
            <span class="r">未实现盈亏</span>
          </div>
          ${posList
            .map((p) => {
              const symShort = p.symbol.replace("USDT", "");
              const abbr = symShort.slice(0, 2).toUpperCase();
              const qty = Number(p.qty) || 0;
              const entryPx = Number(p.entry_px) || 0;
              const markPx = Number(p.mark_px) || entryPx;
              const slPx = Number(p.sl_px) || 0;
              const emaPx = Number(p.ema_exit_px) || entryPx;
              const baseFee = Number(p.fee_usd) || 0;
              const baseFund = Number(p.funding_usd) || 0;
              const riskBase = Math.max(Number(p.risk_usd) || 0, 1e-9);

              const slNet = qty * (slPx - entryPx) - baseFee - qty * slPx * slCostRate + baseFund;
              const emaNet = qty * (emaPx - entryPx) - baseFee - qty * emaPx * exitCostRate + baseFund;
              const slR = slNet / riskBase;
              const emaR = emaNet / riskBase;

              // Visual rail: map current price relative to [SL .. max(entry + 2R, mark)]
              const loBound = slPx;
              const hiBound = Math.max(entryPx + (entryPx - slPx) * 2.0, markPx * 1.02, emaPx * 1.02);
              const span = Math.max(hiBound - loBound, 1e-12);
              const entryPct = Math.max(5, Math.min(95, ((entryPx - loBound) / span) * 100));
              const markerPct = Math.max(2, Math.min(98, ((markPx - loBound) / span) * 100));
              const fillLeft = Math.min(entryPct, markerPct);
              const fillW = Math.abs(markerPct - entryPct);
              const barCol = markPx >= entryPx ? "var(--pos)" : "var(--neg)";

              return `
                <div class="ap-pos-row">
                  <div class="ap-coin-cell">
                    <div class="ap-avatar b">${esc(abbr)}</div>
                    <div>
                      <div class="ap-coin-title">
                        <span>${esc(symShort)}</span>
                        <span class="pill pos">轧空多</span>
                        <span class="pill blue">${p.funding_interval_h || 8}h</span>
                      </div>
                      <div class="ap-coin-sub">${p.is_live ? (p.sl_order_id ? `<span class="pos">Algo SL</span> · ` : `<span class="warn">待补SL</span> · `) : ""}费率 ${fmtNum(p.entry_funding_bp, 2)}bp · 量比 ${fmtNum(p.entry_vol_ratio, 1)}x · 资金费 <b class="${signCls(baseFund)}">${fmtSignedUsd(baseFund, 2)}</b></div>
                    </div>
                  </div>

                  <div class="ap-price-cell">
                    <span class="mark">${fmtPx(markPx)}</span>
                    <span class="entry">开 ${fmtPx(entryPx)}</span>
                  </div>

                  <div class="ap-oco-cell">
                    <div class="ap-oco-rail">
                      <div class="ap-oco-center" style="left:${entryPct.toFixed(1)}%"></div>
                      <div class="ap-oco-fill" style="left:${fillLeft.toFixed(1)}%;width:${fillW.toFixed(1)}%;background:${barCol}"></div>
                      <div class="ap-oco-dot" style="left:${markerPct.toFixed(1)}%;background:${barCol}"></div>
                    </div>
                    <div class="ap-oco-bounds">
                      <div class="ap-oco-end">
                        <span class="ap-oco-px">SL ${fmtPx(slPx)}</span>
                        <span class="ap-oco-pnl neg">${fmtSignedUsd(slNet, 0)} <span class="r-tag">(${fmtNum(slR, 2)}R)</span></span>
                      </div>
                      <div class="ap-oco-end right">
                        <span class="ap-oco-px">EMA${emaN} ${fmtPx(emaPx)}</span>
                        <span class="ap-oco-pnl ${signCls(emaNet)}">${fmtSignedUsd(emaNet, 0)} <span class="r-tag">(${emaR >= 0 ? "+" : ""}${fmtNum(emaR, 2)}R)</span></span>
                      </div>
                    </div>
                  </div>

                  <div class="ap-size-cell">
                    <span>${fmtUsd(p.notional, 0)}</span>
                    <span class="sub">${p.hold_hours}h / ${p.max_hold_hours}h · 峰 ${p.peak_r >= 0 ? "+" : ""}${fmtNum(p.peak_r, 1)}R</span>
                  </div>

                  <div class="ap-pnl-cell">
                    <span class="usd ${signCls(p.unreal_pnl)}">${fmtSignedUsd(p.unreal_pnl)}</span>
                    <span class="pill ${signCls(p.unreal_r)}">${p.unreal_r >= 0 ? "+" : ""}${fmtNum(p.unreal_r, 2)}R</span>
                  </div>
                </div>
              `;
            })
            .join("")}
        </div>
      `;
    }

    if (subTab === "radar") {
      const openSet = new Set(posList.map((p) => p.symbol));
      const cands = (data?.universe?.preview || [])
        .filter((r) => r.qualifies_funding && !openSet.has(r.symbol))
        .slice()
        .sort((a, b) => (Number(b.dist_to_hi168_pct) || -999) - (Number(a.dist_to_hi168_pct) || -999))
        .slice(0, 16);
      const nearN = cands.filter((r) => (Number(r.dist_to_hi168_pct) || -999) >= -10.0).length;
      return `
        <div class="ap-filter-bar">
          <span class="ap-cost-summary">
            <span>合格 8h 负费率标的 <b>${data?.universe?.neg_funding_8h_count || 0}</b> 个</span>
            <span class="sep">·</span>
            <span>逼近 7d 新高 (≤10%) <b class="${nearN > 0 ? "pos" : ""}">${nearN}</b> 个</span>
          </span>
          <span class="mono muted" style="font-size:12px">按距 7d 新高排序</span>
        </div>
        ${cands.length ? `
          <div class="table-wrap">
            <table class="tbl">
              <thead><tr><th>标的</th><th class="num">现价</th><th class="num">24h 涨跌</th><th class="num">距 7d 新高</th><th class="num">资金费率</th><th>状态</th></tr></thead>
              <tbody>
                ${cands.map((r) => {
                  const dist = Number(r.dist_to_hi168_pct) || 0;
                  const isNear = dist >= -10.0;
                  return `
                    <tr>
                      <td><span class="pill blue">${r.funding_interval_h || 8}h</span> <b>${esc(r.symbol.replace("USDT", ""))}</b></td>
                      <td class="num">${fmtPx(r.price)}</td>
                      <td class="num ${signCls(r.ret24h)}">${fmtPct(r.ret24h, 1, true)}</td>
                      <td class="num ${isNear ? "pos" : "muted"}"><b>${fmtPct(dist, 1, true)}</b></td>
                      <td class="num neg">${fmtNum(r.funding_bp, 2)}bp</td>
                      <td><span class="pill ${dist >= -3.0 ? "pos" : isNear ? "blue" : ""}">${dist >= 0 ? "已破7d高" : dist >= -3.0 ? "极近突破" : isNear ? "逼近7d高" : "观察池"}</span></td>
                    </tr>
                  `;
                }).join("")}
              </tbody>
            </table>
          </div>
        ` : `<div class="empty">当前纯加密 Top-${data?.universe?.liquid_count || 150} 中暂无合格 8h 负费率候选。</div>`}
      `;
    }

    if (subTab === "history") {
      const sumSlip = allTrades.reduce((a, t) => a + (Number(t.slippage_usd) || 0), 0);
      const sumFees = allTrades.reduce((a, t) => a + (Number(t.fee_usd) || 0), 0);
      const sumFund = allTrades.reduce((a, t) => a + (Number(t.funding_usd) || 0), 0);
      const tradesPage = paginate(allTrades, pgTrades, 10);
      pgTrades = tradesPage.page;
      return `
        <div class="ap-filter-bar">
          <span class="ap-cost-summary">
            <span>共 ${allTrades.length} 笔</span>
            ${
              allTrades.length
                ? `
              <span class="sep">·</span>
              <span>滑点 <b class="${Math.abs(sumSlip) < 0.05 ? "" : signCls(sumSlip)}">${fmtSignedUsd(sumSlip, 2)}</b></span>
              <span class="sep">·</span>
              <span>手续费 <b class="neg">-${fmtUsd(sumFees, 2)}</b></span>
              <span class="sep">·</span>
              <span>资金费 <b class="${Math.abs(sumFund) < 0.01 ? "" : signCls(sumFund)}">${fmtSignedUsd(sumFund, 2)}</b></span>
            `
                : ""
            }
          </span>
          <span class="mono muted" style="font-size:12px">价格 ${data.price_r >= 0 ? "+" : ""}${fmtNum(data.price_r, 2)}R · 资金费 ${data.funding_r >= 0 ? "+" : ""}${fmtNum(data.funding_r, 2)}R</span>
        </div>
        ${
          tradesPage.rows.length
            ? `
          <div class="table-wrap">
            <table class="tbl">
              <thead><tr><th>平仓时间</th><th>标的</th><th>出场</th><th class="num">开仓 → 平仓</th><th class="num">入场费率 / 量比</th><th class="num">资金费</th><th class="num">滑点</th><th class="num">持仓</th><th class="num">R 倍数</th><th class="num">净盈亏</th></tr></thead>
              <tbody>
                ${tradesPage.rows
                  .map((t) => {
                    const slipUsd = Number(t.slippage_usd) || 0;
                    const slipBps = Number(t.slippage_bps) || 0;
                    const slipCell =
                      Math.abs(slipUsd) < 0.05 && Math.abs(slipBps) < 0.5
                        ? `<span class="muted">0</span>`
                        : `<span class="${signCls(slipUsd)}">${fmtSignedUsd(slipUsd, 2)}</span> <span class="muted" style="font-size:11px">(${slipBps >= 0 ? "+" : ""}${fmtNum(slipBps, 0)}bp)</span>`;
                    return `
                      <tr>
                        <td class="mono muted">${fmtBj(t.exit_ts)}</td>
                        <td><span class="pill blue">${t.funding_interval_h || 8}h</span> <b>${esc(t.symbol.replace("USDT", ""))}</b></td>
                        <td><span class="pill ${t.reason === "SL" ? "neg" : t.net_pnl >= 0 ? "pos" : ""}">${esc(t.reason)}</span></td>
                        <td class="num">${fmtPx(t.entry_px)} → ${fmtPx(t.exit_px)}</td>
                        <td class="num muted">${fmtNum(t.entry_funding_bp, 2)}bp · ${fmtNum(t.entry_vol_ratio, 1)}x</td>
                        <td class="num ${Math.abs(t.funding_usd) < 0.01 ? "muted" : signCls(t.funding_usd)}">${fmtSignedUsd(t.funding_usd, 2)}</td>
                        <td class="num">${slipCell}</td>
                        <td class="num muted">${t.hold_hours}h</td>
                        <td class="num ${signCls(t.r_mult)}"><b>${t.r_mult >= 0 ? "+" : ""}${fmtNum(t.r_mult, 2)}R</b></td>
                        <td class="num ${signCls(t.net_pnl)}"><b>${fmtSignedUsd(t.net_pnl)}</b></td>
                      </tr>
                    `;
                  })
                  .join("")}
              </tbody>
            </table>
          </div>
          ${renderPagerHtml("sq-pg-tr", tradesPage.page, tradesPage.totalPages, tradesPage.total)}
        `
            : `<div class="empty">暂无已平仓交易记录。</div>`
        }
      `;
    }

    // activity
    const eventsPage = paginate(eventsAll, pgEvents, 10);
    pgEvents = eventsPage.page;
    return eventsPage.rows.length
      ? `
      <div class="feed">
        ${eventsPage.rows
          .map(
            (e) => `
          <div class="feed-item">
            <span class="feed-ts">${fmtBj(e.ts)}</span>
            <span><span class="pill ${e.kind === "ENTRY" || e.kind.startsWith("EMA") ? "pos" : e.kind === "SL" || e.kind === "ERROR" ? "neg" : "blue"}">${esc(e.kind)}</span></span>
            <span>${esc(e.msg)}</span>
          </div>
        `
          )
          .join("")}
      </div>
      ${renderPagerHtml("sq-pg-ev", eventsPage.page, eventsPage.totalPages, eventsPage.total)}
    `
      : `<div class="empty">尚无运行日志。</div>`;
  }

  function renderBoard() {
    const d = data;
    const isLive = d.mode === "live";
    const cfg = d.config || {};
    const uni = d.universe || {};
    const fn = d.funnel || {};
    const posList = Object.values(d.positions || {});
    const openSet = new Set(posList.map((p) => p.symbol));
    const sqNearCount = (uni.preview || []).filter(
      (r) => r.qualifies_funding && !openSet.has(r.symbol) && (Number(r.dist_to_hi168_pct) || -999) >= -10.0
    ).length;
    const allTrades = (d.trades || []).slice().reverse();
    const eventsAll = (d.events || []).slice().reverse();
    const presets = d.tier_presets || [];
    const eqBase =
      cfg.compounding !== false
        ? Number(d.equity) || Number(d.capital) || 10000
        : Number(d.capital) || 10000;
    const oneR = eqBase * (Number(cfg.risk_per_trade) || 0.005);
    const sqCurve = buildPnlCurve(d.history, Number(d.capital) || 10000, d.pnl, d.pnl_pct, range);

    root.innerHTML = `
      ${d.last_error ? `<div class="pm-banner neg"><span>${esc(d.last_error)}</span><button type="button" class="pm-btn sm" id="sq-bn-retry">重试扫描</button></div>` : ""}
      ${d.daily_breaker_active ? `<div class="pm-banner warn"><span>今日已触发 UTC 日内熔断 (${fmtNum(d.daily_r_pnl, 2)}R ≤ -${cfg.daily_loss_limit_r ?? 4}R)，暂停开新仓至次日 UTC 00:00</span></div>` : ""}

      <div class="ap-stack">
        <!-- Row 1: Hero + Equity Chart -->
        <section class="ap-hero-grid">
          <div class="ap-hero-card">
            <div>
              <div class="ap-hero-top">
                <span class="ap-eyebrow">${isLive ? "负费率轧空 · 币安实盘总权益" : "负费率轧空 · 独立影子总权益"}</span>
                <span class="pill ${isLive ? "pos" : "blue"}">${esc(cfg.risk_tier || "0.5x-T80")} · ${((cfg.risk_per_trade ?? 0.005) * 100).toFixed(1)}%R</span>
              </div>
              <div class="ap-hero-num">${fmtUsd(d.equity)}</div>
              <div class="ap-hero-sub">
                <span class="${signCls(d.pnl)}">${isLive ? "纯策略 " : ""}${fmtSignedUsd(d.pnl)} (${fmtPct(d.pnl_pct, 2, true)})</span>
                <span class="sep">·</span>
                <span class="meta">${isLive ? "策略浮盈" : "实时浮盈"} <b class="${signCls(d.unrealized_pnl)}">${fmtSignedUsd(d.unrealized_pnl)}</b></span>
                ${isLive ? `<span class="sep">·</span><span class="meta">可用 ${fmtUsd(d.available_balance, 0)}</span>` : `<span class="sep">·</span><span class="meta">累计资金费 <b class="${signCls(d.total_funding)}">${fmtSignedUsd(d.total_funding, 2)}</b></span>`}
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
                <div class="ap-eyebrow">${isLive ? "纯策略收益" : "影子收益"} · ${esc(sqCurve.rangeLabel)}</div>
                <div class="ap-chart-val ${signCls(sqCurve.pnl)}">${fmtSignedUsd(sqCurve.pnl)}<span class="ap-chart-pct">(${fmtPct(sqCurve.pct, 2, true)})</span></div>
              </div>
              <div class="ap-seg" id="sq-range">
                <button type="button" data-r="24h" class="${range === "24h" ? "active" : ""}">24H</button>
                <button type="button" data-r="7d" class="${range === "7d" ? "active" : ""}">7D</button>
                <button type="button" data-r="30d" class="${range === "30d" ? "active" : ""}">30D</button>
                <button type="button" data-r="all" class="${range === "all" ? "active" : ""}">ALL</button>
              </div>
            </div>
            <div class="ap-chart-box" id="sq-chart"></div>
          </div>
        </section>

        <!-- Row 2: 3-Card Bento Strip -->
        <section class="ap-bento-3">
          <div class="ap-bento-card">
            <div style="display:flex;flex-direction:column;gap:10px">
              <div class="ap-hero-top">
                <span class="ap-eyebrow">运行与风险档位</span>
                <span class="mono muted" style="font-size:12px">1R ≈ ${fmtUsd(oneR, 0)}</span>
              </div>
              <div class="ap-seg full">
                <button type="button" id="sq-side-mode-live" class="${isLive ? "active-live" : ""}">币安实盘</button>
                <button type="button" id="sq-side-mode-shadow" class="${!isLive ? "active-shadow" : ""}">影子模拟</button>
              </div>
              <div class="ap-tier-pills" id="sq-tier-chips">
                ${presets
                  .map(
                    (p) => `
                  <button type="button" class="ap-tier-pill ${cfg.risk_tier === p.id ? "active" : ""}" data-tier="${esc(p.id)}">${esc(p.id)}</button>
                `
                  )
                  .join("")}
              </div>
            </div>
            <div class="muted" style="font-size:11.5px;line-height:1.45">
              ${isLive ? "同账户安全隔离 · starsq_ 独立止损 · 跨引擎同币互斥" : "独立卫星账本 · 切换实盘自动启用 starsq_ 同账户互斥保护"}
            </div>
            <div class="ap-action-row">
              <button type="button" class="pm-btn ${d.running ? "dark" : isLive ? "pos" : "primary"} sm" style="flex:1" id="sq-btn-toggle">
                ${d.running ? "运行中 · 暂停" : isLive ? "启动轧空实盘" : "启动轧空影子"}
              </button>
              <button type="button" class="pm-btn sm" id="sq-btn-step">扫描</button>
              <button type="button" class="pm-btn danger sm" id="sq-btn-flatten">全平</button>
            </div>
          </div>

          <div class="ap-bento-card">
            <div class="ap-hero-top">
              <span class="ap-eyebrow">风控与信号池状态</span>
              <button type="button" id="sq-jump-radar" class="pill ${sqNearCount > 0 ? "pos" : "blue"}" style="border:none;cursor:pointer">
                ${sqNearCount > 0 ? `逼近突破 ${sqNearCount} · 池 ${uni.neg_funding_8h_count || 0}` : `负费率8h候选 ${uni.neg_funding_8h_count || 0}`}
              </button>
            </div>
            <div class="ap-kv-rows">
              <div class="ap-kv">
                <span class="k">纯加密流动性池</span>
                <span class="v">Top-${uni.liquid_count || cfg.top_n_liquid || 80} (≥$${fmtNum((cfg.min_daily_vol_usd || 15e6) / 1e6, 0)}M)</span>
              </div>
              <div class="ap-kv">
                <span class="k">当前杠杆 / 槽位</span>
                <span class="v">${fmtNum(d.gross_leverage, 2)}x · ${posList.length}/${cfg.max_positions || 3} 仓</span>
              </div>
              <div class="ap-kv">
                <span class="k">今日盈亏 / 熔断</span>
                <span class="v ${signCls(d.daily_r_pnl)}">${d.daily_r_pnl >= 0 ? "+" : ""}${fmtNum(d.daily_r_pnl, 2)}R <span class="muted">/ -${cfg.daily_loss_limit_r ?? 4}R</span></span>
              </div>
              <div class="ap-kv">
                <span class="k">已实现 / 价格R·费率R</span>
                <span class="v ${signCls(d.realized_pnl)}">${fmtSignedUsd(d.realized_pnl, 0)} <span class="muted">(${fmtNum(d.price_r, 1)} / ${fmtNum(d.funding_r, 1)}R)</span></span>
              </div>
            </div>
          </div>

          <div class="ap-bento-card" style="gap:10px">
            <div class="ap-hero-top">
              <span class="ap-eyebrow">策略 C · 负费率轧空规则</span>
              <span class="pill ${cfg.only_8h_funding !== false ? "pos" : "warn"}">${cfg.only_8h_funding !== false ? "仅 8h 结算" : "全结算周期"}</span>
            </div>
            <div class="ap-sleeve-list">
              <div class="ap-sleeve-row">
                <div class="ap-sleeve-top">
                  <span class="ap-sleeve-name">入场 · 7d 突破做多</span>
                  <span class="pill blue">费率 ≤ ${fmtNum(cfg.max_funding_bp ?? -0.75, 2)}bp</span>
                </div>
                <div class="ap-sleeve-meta">
                  <span>放量 ≥ ${fmtNum(cfg.vol_mult ?? 2.0, 1)}x · &gt;EMA168 · 仅加密</span>
                  <b>开仓 ${fn.entered || 0} 笔</b>
                </div>
              </div>
              <div class="ap-sleeve-row">
                <div class="ap-sleeve-top">
                  <span class="ap-sleeve-name">出场 · 硬止损 + 均线追踪</span>
                  <span class="pill warn">${fmtNum(cfg.sl_atr ?? 3.0, 1)}ATR / EMA${cfg.ema_exit_period || 24}</span>
                </div>
                <div class="ap-sleeve-meta">
                  <span>持满 ${cfg.ema_min_hold || 6}h 启用 EMA · 最长 ${cfg.max_hold_hours || 168}h</span>
                  <b>非8h拦 ${fn.interval_blocked || 0}</b>
                </div>
              </div>
            </div>
          </div>
        </section>

        <!-- Row 3: Positions / Radar / History / Logs -->
        <section class="ap-card flush" id="sq-activity-card">
          <div class="ap-bar-head">
            <div class="ap-seg" id="sq-subtabs">
              <button type="button" class="${subTab === "positions" ? "active" : ""}" data-sub="positions">持仓 (${posList.length})</button>
              <button type="button" class="${subTab === "radar" ? "active" : ""}" data-sub="radar">候选 (${sqNearCount})</button>
              <button type="button" class="${subTab === "history" ? "active" : ""}" data-sub="history">历史成交 (${allTrades.length})</button>
              <button type="button" class="${subTab === "activity" ? "active" : ""}" data-sub="activity">运行日志</button>
            </div>
            <span class="ap-bar-meta">
              总名义 ${fmtUsd(d.gross_notional, 0)} · 更新 ${fmtBj(d.last_update || Date.now()).slice(6)}
            </span>
          </div>
          <div id="sq-subpanel">${renderSubPanel(posList, allTrades, eventsAll)}</div>
        </section>
      </div>
    `;

    root.querySelectorAll("#sq-range button").forEach((b) => {
      b.addEventListener("click", () => {
        range = b.dataset.r;
        renderBoard();
      });
    });
    root.querySelectorAll("#sq-subtabs button").forEach((b) => {
      b.addEventListener("click", () => {
        subTab = b.dataset.sub;
        renderBoard();
      });
    });
    document.getElementById("sq-jump-radar")?.addEventListener("click", () => {
      subTab = "radar";
      renderBoard();
      document.getElementById("sq-activity-card")?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    });
    bindPager(root, "sq-pg-tr", (p) => {
      pgTrades = p;
      renderBoard();
    });
    bindPager(root, "sq-pg-ev", (p) => {
      pgEvents = p;
      renderBoard();
    });

    document.getElementById("sq-bn-retry")?.addEventListener("click", () => runAction("/api/squeeze/step", {}, "扫描完成"));
    document.getElementById("sq-side-mode-live")?.addEventListener("click", () => switchMode("live"));
    document.getElementById("sq-side-mode-shadow")?.addEventListener("click", () => switchMode("shadow"));
    document.getElementById("sq-btn-step")?.addEventListener("click", () => runAction("/api/squeeze/step", {}, "扫描完成"));
    document.getElementById("sq-btn-toggle")?.addEventListener("click", () => {
      const next = !data.running;
      const lbl = data.mode === "live" ? "轧空实盘" : "轧空影子";
      runAction(next ? "/api/squeeze/start" : "/api/squeeze/stop", {}, next ? `${lbl}已启动` : `${lbl}已暂停`);
    });
    document.getElementById("sq-btn-flatten")?.addEventListener("click", triggerFlatten);

    root.querySelectorAll("#sq-tier-chips [data-tier]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const tierId = btn.dataset.tier;
        if (tierId === cfg.risk_tier) return;
        const p = presets.find((x) => x.id === tierId);
        if (!p) return;
        if (
          confirm(
            `确认切换为 ${p.label}（${(p.risk_per_trade * 100).toFixed(1)}%R · Top-${p.top_n_liquid} ≥$${(p.min_daily_vol_usd / 1e6).toFixed(0)}M · 单仓 ${p.max_pos_lev}x）？`
          )
        ) {
          runAction("/api/squeeze/config", { risk_tier: p.id }, `已切换至 ${p.id}`);
        }
      });
    });

    renderLineChart(document.getElementById("sq-chart"), sqCurve.points, {
      zeroLine: 0,
      formatY: (v) => fmtSignedUsd(v, 0),
      formatTip: (v) => `${sqCurve.rangeLabel}盈亏 ${fmtSignedUsd(v)}`,
    });
  }

  function renderMarkets() {
    const d = data;
    const cfg = d.config || {};
    const fn = d.funnel || {};
    const uni = d.universe || {};
    const rows = uni.preview || [];

    root.innerHTML = `
      <div class="ap-page-head">
        <div>
          <h1 class="ap-page-title">负费率轧空监控池 (Top-${uni.liquid_count || cfg.top_n_liquid || 80})</h1>
          <div class="ap-page-sub">纯加密永续 ${uni.crypto_eligible || 0} 个（严格剔除 BTC/ETH、大宗商品与美股） · 当前满足负费率8h条件 <b>${uni.neg_funding_8h_count || 0}</b> 个 · 扫描 ${d.scan_duration_ms || 0}ms</div>
        </div>
        <button type="button" class="pm-btn dark sm" id="sq-mk-step">立即重扫</button>
      </div>

      <section class="ap-funnel-strip">
        <div class="ap-funnel-tile"><span>扫描币×时</span><strong>${fn.bars_scanned || 0}</strong></div>
        <div class="ap-funnel-tile"><span>7d 新高突破</span><strong>${fn.raw_breakout || 0}</strong></div>
        <div class="ap-funnel-tile"><span>量比拦截</span><strong>${fn.vol_blocked || 0}</strong></div>
        <div class="ap-funnel-tile"><span>EMA168拦截</span><strong>${fn.trend_blocked || 0}</strong></div>
        <div class="ap-funnel-tile"><span>费率拦截</span><strong>${fn.fund_blocked || 0}</strong></div>
        <div class="ap-funnel-tile"><span>非8h拦截</span><strong>${fn.interval_blocked || 0}</strong></div>
        <div class="ap-funnel-tile"><span>SL 超限</span><strong>${fn.sl_rejected || 0}</strong></div>
        <div class="ap-funnel-tile"><span>已开仓 / 冷却</span><strong>${fn.entered || 0}/${Object.keys(d.cooldowns || {}).length}</strong></div>
      </section>

      ${
        rows.length
          ? `
        <section class="ap-market-grid">
          ${rows
            .map((r) => {
              const sym = r.symbol.replace("USDT", "");
              const intBadge =
                r.funding_interval_h >= 7
                  ? `<span class="pill ${r.qualifies_funding ? "pos" : ""}">${r.funding_interval_h}h</span>`
                  : r.funding_interval_h > 0
                    ? `<span class="pill warn">${r.funding_interval_h}h·过滤</span>`
                    : `<span class="pill">—</span>`;
              return `
                <div class="ap-market-card">
                  <div class="ap-market-top">
                    <div class="ap-market-sym">
                      <div class="ap-avatar ${r.qualifies_funding ? "b" : ""}">${esc(sym.slice(0, 2))}</div>
                      <span>${esc(sym)}</span>
                      ${intBadge}
                    </div>
                    <span class="pill ${r.funding_bp <= (cfg.max_funding_bp ?? -0.75) ? "pos" : r.funding_bp < 0 ? "blue" : ""}">${r.funding_bp >= 0 ? "+" : ""}${fmtNum(r.funding_bp, 2)}bp</span>
                  </div>
                  <div class="ap-market-px">${fmtPx(r.price)}</div>
                  <div class="ap-market-foot">
                    <span>7d均 $${fmtNum(r.daily_qv7_m, 0)}M</span>
                    <span class="${r.dist_to_hi168_pct >= -1.5 ? "pos" : "muted"}">距7d高 ${fmtPct(r.dist_to_hi168_pct, 1, true)}</span>
                  </div>
                </div>
              `;
            })
            .join("")}
        </section>
      `
          : `<div class="ap-card"><div class="empty">点击「立即重扫」或启动引擎后，将在此按负费率优先展示候选币对。</div></div>`
      }
    `;

    document.getElementById("sq-mk-step")?.addEventListener("click", () => runAction("/api/squeeze/step", {}, "扫描完成"));
  }

  function renderSettings() {
    const d = data;
    const cfg = d.config || {};
    const presets = d.tier_presets || [];

    const isLive = d.mode === "live";
    root.innerHTML = `
      <div class="ap-page-head">
        <div>
          <h1 class="ap-page-title">负费率轧空 · ${isLive ? "实盘与风控配置" : "影子配置"}</h1>
          <div class="ap-page-sub">${isLive ? "币安实盘共享账本（squeeze_live.json）· starsq_ 前缀隔离 + 跨引擎同币互斥锁" : "独立影子账本（squeeze_shadow.json）· 可随时一键切换同账户币安实盘"}</div>
        </div>
      </div>

      <div class="ap-settings-grid">
        <div class="ap-stack">
          <section class="ap-card">
            <div class="ap-card-head">
              <div>
                <h2 class="ap-card-title">卫星档位预设</h2>
                <div class="ap-card-sub">35 个月零偏差纯加密回测（2024–2026，含恶劣滑点压力测试）</div>
              </div>
              <input type="hidden" id="sq-f-tier" value="${esc(cfg.risk_tier || "0.5x-T80")}" />
            </div>
            <div class="tier-grid" id="sq-tiers">
              ${presets
                .map(
                  (p) => `
                <button type="button" class="tier-card ${cfg.risk_tier === p.id ? "active" : ""}" data-tier="${esc(p.id)}">
                  <div class="ap-sleeve-top">
                    <strong style="font-size:14px">${esc(p.label)}</strong>
                    <span class="pill blue">${(p.risk_per_trade * 100).toFixed(1)}%R</span>
                  </div>
                  <div class="tier-metrics">
                    <span>35月 <b>+${p.bt_ret_35m_pct}%</b></span>
                    <span>夏普 <b>${p.bt_sharpe}</b></span>
                    <span>回撤 <b>-${p.bt_max_dd_pct}%</b></span>
                    <span>压力夏普 <b>${p.bt_stress_sharpe}</b></span>
                  </div>
                </button>
              `
                )
                .join("")}
            </div>
          </section>

          <section class="ap-card">
            <div class="ap-card-head">
              <div>
                <h2 class="ap-card-title">策略与执行参数</h2>
                <div class="ap-card-sub">默认 Top-80 ($15M+) · 费率 ≤ -0.75bp · 仅 8h 结算 · 3.0ATR 止损 · EMA24 出场</div>
              </div>
              <button type="button" class="pm-btn sm" id="sq-btn-def">恢复推荐默认</button>
            </div>
            <div class="form-grid">
              <div class="field"><label>${isLive ? "记账起点本金 (USDT)" : "影子本金 (USDT)"}</label><input id="sq-f-cap" type="number" step="500" min="100" value="${cfg.capital ?? 10000}" /></div>
              <div class="field"><label>单笔风险 1R (%)</label><input id="sq-f-rpt" type="number" step="0.1" min="0.1" max="3" value="${((cfg.risk_per_trade ?? 0.005) * 100).toFixed(2)}" /></div>
              <div class="field"><label>单仓杠杆上限 (x)</label><input id="sq-f-poslev" type="number" step="0.1" min="0.3" max="5" value="${cfg.max_pos_lev ?? 1.0}" /></div>
              <div class="field"><label>总杠杆上限 (x)</label><input id="sq-f-grosslev" type="number" step="0.5" min="0.5" max="10" value="${cfg.max_total_gross_lev ?? 2.5}" /></div>
              <div class="field"><label>最大并发持仓</label><input id="sq-f-maxpos" type="number" min="1" max="8" value="${cfg.max_positions ?? 3}" /></div>
              <div class="field"><label>Top-N 纯加密池</label><input id="sq-f-topn" type="number" step="10" min="20" max="200" value="${cfg.top_n_liquid ?? 80}" /></div>
              <div class="field"><label>7d日均成交下限 ($M)</label><input id="sq-f-minvol" type="number" step="1" min="0.5" max="100" value="${((cfg.min_daily_vol_usd ?? 15e6) / 1e6).toFixed(1)}" /></div>
              <div class="field"><label>负费率上限 (bp)</label><input id="sq-f-maxfr" type="number" step="0.25" min="-50" max="5" value="${(cfg.max_funding_bp ?? -0.75).toFixed(2)}" /></div>
              <div class="field"><label>放量倍数 (x)</label><input id="sq-f-volm" type="number" step="0.2" min="1" max="10" value="${(cfg.vol_mult ?? 2.0).toFixed(1)}" /></div>
              <div class="field"><label>初始止损 (ATR24)</label><input id="sq-f-slatr" type="number" step="0.5" min="1.5" max="6" value="${(cfg.sl_atr ?? 3.0).toFixed(1)}" /></div>
              <div class="field"><label>最大止损宽度 (%)</label><input id="sq-f-maxsl" type="number" step="1" min="5" max="35" value="${((cfg.max_sl_pct ?? 0.22) * 100).toFixed(1)}" /></div>
              <div class="field"><label>EMA 出场周期 (h)</label><input id="sq-f-ema" type="number" step="4" min="8" max="72" value="${cfg.ema_exit_period ?? 24}" /></div>
              <div class="field"><label>EMA 最小持仓 (h)</label><input id="sq-f-emamin" type="number" step="1" min="1" max="48" value="${cfg.ema_min_hold ?? 6}" /></div>
              <div class="field"><label>最长持仓 (h)</label><input id="sq-f-maxhold" type="number" step="24" min="24" max="336" value="${cfg.max_hold_hours ?? 168}" /></div>
              <div class="field"><label>单币冷却 (h)</label><input id="sq-f-cool" type="number" step="12" min="0" max="240" value="${cfg.cooldown_hours ?? 72}" /></div>
              <div class="field"><label>UTC 日内熔断 (R)</label><input id="sq-f-brk" type="number" step="0.5" min="0" max="15" value="${cfg.daily_loss_limit_r ?? 4.0}" /></div>
              <div class="field"><label>模拟开仓成本 (bp)</label><input id="sq-f-ecost" type="number" step="1" min="0" max="50" value="${cfg.entry_cost_bps ?? 8.0}" /></div>
              <div class="field"><label>模拟止损成本 (bp)</label><input id="sq-f-scost" type="number" step="1" min="0" max="80" value="${cfg.sl_cost_bps ?? 12.0}" /></div>
              <div class="field" style="grid-column: 1 / -1"><label>行情代理 URL</label><input id="sq-f-proxy" type="text" value="${esc(cfg.proxy_url || "")}" placeholder="直连留空" /></div>
            </div>
            <div class="check-grid">
              <label class="check-row"><div><strong>复利滚存</strong><small>1R 随影子权益缩放</small></div><input id="sq-f-comp" type="checkbox" ${cfg.compounding !== false ? "checked" : ""} /></label>
              <label class="check-row"><div><strong>仅 8h 正常结算</strong><small>排除 1h/2h/4h 末期爆拉币</small></div><input id="sq-f-only8h" type="checkbox" ${cfg.only_8h_funding !== false ? "checked" : ""} /></label>
              <label class="check-row"><div><strong>价格 &gt; EMA168</strong><small>确保处于中期上升结构</small></div><input id="sq-f-e168" type="checkbox" ${cfg.req_above_e168 !== false ? "checked" : ""} /></label>
            </div>
          </section>
        </div>

        <aside class="ap-sticky">
          <div class="ap-card" style="padding:22px 24px">
            <div class="ap-seg full" style="margin-bottom:16px">
              <button type="button" id="sq-btn-mode-live" class="${isLive ? "active-live" : ""}">币安实盘</button>
              <button type="button" id="sq-btn-mode-shadow" class="${!isLive ? "active-shadow" : ""}">影子模拟</button>
            </div>
            <div class="ap-hero-top" style="margin-bottom:12px">
              <span class="ap-eyebrow">${isLive ? "实盘风控试算" : "影子风控试算"}</span>
              <span class="pill ${isLive ? "pos" : "blue"}">${isLive ? "starsq_ 实盘" : "影子模拟"}</span>
            </div>
            <div class="ap-kv-rows" id="sq-sim" style="margin-bottom:20px"></div>

            <div style="display:flex;flex-direction:column;gap:8px">
              <button type="button" class="pm-btn primary lg block" id="sq-btn-save">保存配置</button>
              <div class="ap-action-row">
                <button type="button" class="pm-btn sm" style="flex:1" id="sq-btn-reset">重置当前账本</button>
                <button type="button" class="pm-btn danger sm" style="flex:1" id="sq-btn-flat">一键全平</button>
              </div>
            </div>
          </div>

          <div class="ap-card" style="padding:22px 24px">
            <div class="ap-hero-top" style="margin-bottom:8px">
              <h2 class="ap-card-title" style="font-size:15px">币安 API 连接</h2>
              <span class="pill ${d.api_configured ? "pos" : "warn"}">${d.api_configured ? "已配置" : "未配置"}</span>
            </div>
            <div class="ap-card-sub" style="margin-bottom:14px">
              ${d.api_configured ? `Key: <code>${esc(d.masked_key)}</code>（与主策略共享单账户）` : "请在服务端设置 BINANCE_API_KEY / SECRET"}
            </div>
            ${preflightMsg ? `<div class="pm-banner ${preflightOk ? "pos" : "neg"}" style="margin-bottom:12px;padding:9px 12px;font-size:12px"><span>${esc(preflightMsg)}</span></div>` : ""}
            <button type="button" class="pm-btn sm block" id="sq-btn-preflight">测试币安连接</button>
          </div>
        </aside>
      </div>
    `;

    function updateSim() {
      const cap = Math.max(100, Number(document.getElementById("sq-f-cap")?.value) || 10000);
      const rpt = Math.max(0.1, Number(document.getElementById("sq-f-rpt")?.value) || 0.5) / 100;
      const posLev = Math.max(0.3, Number(document.getElementById("sq-f-poslev")?.value) || 1.0);
      const grossLev = Math.max(0.5, Number(document.getElementById("sq-f-grosslev")?.value) || 2.5);
      const brk = Number(document.getElementById("sq-f-brk")?.value) || 4.0;
      const topN = parseInt(document.getElementById("sq-f-topn")?.value || "80", 10);
      const minVol = Number(document.getElementById("sq-f-minvol")?.value) || 15;
      const oneR = cap * rpt;
      const simEl = document.getElementById("sq-sim");
      if (simEl) {
        simEl.innerHTML = `
          <div class="ap-kv"><span class="k">单笔止损 (1R)</span><span class="v neg">-${fmtUsd(oneR, 0)} (${(rpt * 100).toFixed(1)}%)</span></div>
          <div class="ap-kv"><span class="k">单仓名义上限</span><span class="v">${fmtUsd(cap * posLev, 0)} (${posLev.toFixed(1)}x)</span></div>
          <div class="ap-kv"><span class="k">组合总敞口上限</span><span class="v">${fmtUsd(cap * grossLev, 0)} (${grossLev.toFixed(1)}x)</span></div>
          <div class="ap-kv"><span class="k">UTC 日内熔断</span><span class="v warn">-${fmtUsd(oneR * brk, 0)} (-${brk.toFixed(1)}R)</span></div>
          <div class="ap-kv"><span class="k">标的流动性门槛</span><span class="v">Top-${topN} · ≥$${minVol.toFixed(0)}M/d</span></div>
        `;
      }
    }
    updateSim();

    ["sq-f-cap", "sq-f-rpt", "sq-f-poslev", "sq-f-grosslev", "sq-f-brk", "sq-f-topn", "sq-f-minvol"].forEach((id) => {
      document.getElementById(id)?.addEventListener("input", updateSim);
    });

    root.querySelectorAll("#sq-tiers [data-tier]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const p = presets.find((x) => x.id === btn.dataset.tier);
        if (!p) return;
        document.getElementById("sq-f-tier").value = p.id;
        document.getElementById("sq-f-rpt").value = (p.risk_per_trade * 100).toFixed(2);
        document.getElementById("sq-f-poslev").value = p.max_pos_lev;
        document.getElementById("sq-f-grosslev").value = p.max_total_gross_lev;
        document.getElementById("sq-f-topn").value = p.top_n_liquid;
        document.getElementById("sq-f-minvol").value = (p.min_daily_vol_usd / 1e6).toFixed(1);
        document.getElementById("sq-f-only8h").checked = !!p.only_8h_funding;
        root.querySelectorAll("#sq-tiers [data-tier]").forEach((x) => x.classList.toggle("active", x === btn));
        updateSim();
      });
    });

    document.getElementById("sq-btn-def")?.addEventListener("click", () => {
      document.getElementById("sq-f-tier").value = "0.5x-T80";
      document.getElementById("sq-f-rpt").value = "0.50";
      document.getElementById("sq-f-poslev").value = "1.0";
      document.getElementById("sq-f-grosslev").value = "2.5";
      document.getElementById("sq-f-maxpos").value = "3";
      document.getElementById("sq-f-topn").value = "80";
      document.getElementById("sq-f-minvol").value = "15.0";
      document.getElementById("sq-f-maxfr").value = "-0.75";
      document.getElementById("sq-f-volm").value = "2.0";
      document.getElementById("sq-f-slatr").value = "3.0";
      document.getElementById("sq-f-maxsl").value = "22.0";
      document.getElementById("sq-f-ema").value = "24";
      document.getElementById("sq-f-emamin").value = "6";
      document.getElementById("sq-f-maxhold").value = "168";
      document.getElementById("sq-f-cool").value = "72";
      document.getElementById("sq-f-brk").value = "4.0";
      document.getElementById("sq-f-ecost").value = "8";
      document.getElementById("sq-f-scost").value = "12";
      document.getElementById("sq-f-comp").checked = true;
      document.getElementById("sq-f-only8h").checked = true;
      document.getElementById("sq-f-e168").checked = true;
      updateSim();
      showToast("已恢复 0.5x-T80 推荐默认值，请点击保存", "info");
    });

    document.getElementById("sq-btn-save")?.addEventListener("click", () => {
      const payload = {
        risk_tier: document.getElementById("sq-f-tier")?.value || "0.5x-T80",
        capital: Number(document.getElementById("sq-f-cap")?.value) || 10000,
        risk_per_trade: (Number(document.getElementById("sq-f-rpt")?.value) || 0.5) / 100,
        max_pos_lev: Number(document.getElementById("sq-f-poslev")?.value) || 1.0,
        max_total_gross_lev: Number(document.getElementById("sq-f-grosslev")?.value) || 2.5,
        max_positions: parseInt(document.getElementById("sq-f-maxpos")?.value || "3", 10),
        top_n_liquid: parseInt(document.getElementById("sq-f-topn")?.value || "80", 10),
        min_daily_vol_usd: (Number(document.getElementById("sq-f-minvol")?.value) || 15) * 1e6,
        max_funding_bp: Number(document.getElementById("sq-f-maxfr")?.value ?? -0.75),
        vol_mult: Number(document.getElementById("sq-f-volm")?.value) || 2.0,
        sl_atr: Number(document.getElementById("sq-f-slatr")?.value) || 3.0,
        max_sl_pct: (Number(document.getElementById("sq-f-maxsl")?.value) || 22) / 100,
        ema_exit_period: parseInt(document.getElementById("sq-f-ema")?.value || "24", 10),
        ema_min_hold: parseInt(document.getElementById("sq-f-emamin")?.value || "6", 10),
        max_hold_hours: parseInt(document.getElementById("sq-f-maxhold")?.value || "168", 10),
        cooldown_hours: parseInt(document.getElementById("sq-f-cool")?.value || "72", 10),
        daily_loss_limit_r: Number(document.getElementById("sq-f-brk")?.value) || 4.0,
        entry_cost_bps: Number(document.getElementById("sq-f-ecost")?.value ?? 8.0),
        sl_cost_bps: Number(document.getElementById("sq-f-scost")?.value ?? 12.0),
        proxy_url: (document.getElementById("sq-f-proxy")?.value || "").trim(),
        compounding: !!document.getElementById("sq-f-comp")?.checked,
        only_8h_funding: !!document.getElementById("sq-f-only8h")?.checked,
        req_above_e168: !!document.getElementById("sq-f-e168")?.checked,
      };
      runAction("/api/squeeze/config", payload, "轧空影子配置已保存");
    });

    document.getElementById("sq-btn-mode-live")?.addEventListener("click", () => switchMode("live"));
    document.getElementById("sq-btn-mode-shadow")?.addEventListener("click", () => switchMode("shadow"));
    document.getElementById("sq-btn-preflight")?.addEventListener("click", async () => {
      if (busy) return;
      busy = true;
      try {
        const rep = await apiPost("/api/squeeze/preflight", {});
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

    document.getElementById("sq-btn-reset")?.addEventListener("click", () => {
      const cap = Math.max(100, Number(document.getElementById("sq-f-cap")?.value) || 10000);
      if (confirm(`确认以 ${fmtUsd(cap, 0)} 重置当前轧空账本？`)) {
        runAction("/api/squeeze/reset", { capital: cap }, "轧空账本已重置");
      }
    });

    document.getElementById("sq-btn-flat")?.addEventListener("click", triggerFlatten);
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
        const next = await apiGet("/api/squeeze");
        data = next;
        syncNavbar();
        return;
      }
      await load();
    },
    toggleRun() {
      if (!data) return;
      const next = !data.running;
      const lbl = data.mode === "live" ? "轧空实盘" : "轧空影子";
      runAction(next ? "/api/squeeze/start" : "/api/squeeze/stop", {}, next ? `${lbl}已启动` : `${lbl}已暂停`);
    },
    destroy() {
      if (cdTimer) clearInterval(cdTimer);
      cdTimer = null;
    },
  };
}
