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
  let subTab = "positions"; // positions | orders | history | activity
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
    if (foot) foot.textContent = `数据同步 ${fmtBj(syncTs || Date.now())}`;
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

  function renderSubPanel(posList, pendList, allTrades, eventsAll) {
    if (subTab === "positions") {
      if (!posList.length) {
        return `<div class="empty">当前空仓，等待下一个整点收盘信号。</div>`;
      }
      return `
        <div class="pm-pos-list">
          <div class="pm-pos-head">
            <span>市场 / 方向</span>
            <span>现价 / 开仓</span>
            <span>OCO 区间 (SL — TP)</span>
            <span>仓位 / 持仓</span>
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
            const ocoTag = p.is_live ? (p.sl_order_id ? "OCO 已挂" : "止损补挂中") : "影子 OCO";
            return `
              <div class="pm-pos-row">
                <div class="pm-coin-cell">
                  <div class="pm-avatar ${p.sleeve === "A" ? "a" : "b"}">${esc(abbr)}</div>
                  <div class="pm-coin-info">
                    <div class="pm-coin-title">
                      <span>${esc(symShort)}</span>
                      <span class="pill ${p.side === 1 ? "pos" : "neg"}">${p.side === 1 ? "做多" : "做空"}</span>
                    </div>
                    <div class="pm-coin-sub">
                      <span>策略 ${esc(p.sleeve)}</span>
                      <span>·</span>
                      <span class="${p.is_live && !p.sl_order_id ? "warn" : ""}">${ocoTag}</span>
                    </div>
                  </div>
                </div>

                <div class="pm-price-cell">
                  <span class="mark">${fmtPx(p.mark_px)}</span>
                  <span class="entry">开 ${fmtPx(p.entry_px)}</span>
                </div>

                <div class="pm-oco-cell">
                  <div class="pm-oco-rail">
                    <div class="pm-oco-center"></div>
                    <div class="pm-oco-fill" style="left:${fillLeft.toFixed(1)}%;width:${fillW.toFixed(1)}%;background:${barCol}"></div>
                    <div class="pm-oco-dot" style="left:${marker.toFixed(1)}%;background:${barCol}"></div>
                  </div>
                  <div class="pm-oco-bounds">
                    <span class="neg">SL ${fmtPx(p.sl_px)}</span>
                    <span class="pos">TP ${fmtPx(p.tp_px)}</span>
                  </div>
                </div>

                <div class="pm-size-cell">
                  <span>${fmtUsd(p.notional, 0)}</span>
                  <span class="sub">${p.hold_hours}h / ${p.max_hold_hours}h</span>
                </div>

                <div class="pm-pnl-cell">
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
            <thead><tr><th>标的</th><th>方向</th><th class="num">挂单价</th><th class="num">现价</th><th class="num">距成交</th><th class="num">SL / TP</th><th>时效</th></tr></thead>
            <tbody>
              ${pendList.map((o) => `
                <tr>
                  <td><span class="pill ${o.sleeve === "A" ? "warn" : "blue"}">${esc(o.sleeve)}</span> <b>${esc(o.symbol.replace("USDT", ""))}</b></td>
                  <td><span class="pill ${o.side === 1 ? "pos" : "neg"}">${o.side === 1 ? "做多" : "做空"}</span></td>
                  <td class="num info">${fmtPx(o.limit_px)}</td>
                  <td class="num">${fmtPx(o.mark_px)}</td>
                  <td class="num warn">${fmtPct(o.dist_to_fill_pct, 2)}</td>
                  <td class="num"><span class="neg">${fmtPx(o.sl_px)}</span> / <span class="pos">${fmtPx(o.tp_px)}</span></td>
                  <td class="mono muted">${o.age_hours}h/${o.expire_hours}h</td>
                </tr>
              `).join("")}
            </tbody>
          </table>
        </div>
      `;
    }

    if (subTab === "history") {
      const filteredTrades = tradeFilter === "all" ? allTrades : allTrades.filter((t) => t.sleeve === tradeFilter);
      const tradesPage = paginate(filteredTrades, pgTrades, 10);
      pgTrades = tradesPage.page;
      return `
        <div class="pm-filter-bar">
          <span class="muted" style="font-size:12px">共 ${filteredTrades.length} 笔已平仓交易</span>
          <div class="pm-range-pills" id="lo-trade-filter">
            <button type="button" data-f="all" class="${tradeFilter === "all" ? "active" : ""}">全部</button>
            <button type="button" data-f="A" class="${tradeFilter === "A" ? "active" : ""}">策略 A</button>
            <button type="button" data-f="B" class="${tradeFilter === "B" ? "active" : ""}">策略 B</button>
          </div>
        </div>
        ${tradesPage.rows.length ? `
          <div class="table-wrap">
            <table class="tbl">
              <thead><tr><th>平仓时间</th><th>标的</th><th>方向</th><th>触发</th><th class="num">开仓 → 平仓</th><th class="num">持仓</th><th class="num">R 倍数</th><th class="num">净盈亏</th></tr></thead>
              <tbody>
                ${tradesPage.rows.map((t) => `
                  <tr>
                    <td class="mono muted">${fmtBj(t.exit_ts)}</td>
                    <td><span class="pill ${t.sleeve === "A" ? "warn" : "blue"}">${esc(t.sleeve)}</span> <b>${esc(t.symbol.replace("USDT", ""))}</b></td>
                    <td><span class="pill ${t.side === 1 ? "pos" : "neg"}">${t.side === 1 ? "多" : "空"}</span></td>
                    <td><span class="pill ${t.reason === "TP" ? "pos" : t.reason === "SL" ? "neg" : ""}">${esc(t.reason)}</span></td>
                    <td class="num">${fmtPx(t.entry_px)} → ${fmtPx(t.exit_px)}</td>
                    <td class="num muted">${t.hold_hours}h</td>
                    <td class="num ${signCls(t.r_mult)}"><b>${t.r_mult >= 0 ? "+" : ""}${fmtNum(t.r_mult, 2)}R</b></td>
                    <td class="num ${signCls(t.net_pnl)}"><b>${fmtSignedUsd(t.net_pnl)}</b></td>
                  </tr>
                `).join("")}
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
            <span><span class="pill ${e.kind === "TP" || e.kind === "FILL" ? "pos" : e.kind === "SL" || e.kind === "ERROR" ? "neg" : e.kind === "SIGNAL" ? "blue" : ""}">${esc(e.kind)}</span></span>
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
    const posList = Object.values(d.positions || {});
    const pendList = Object.values(d.pending || {});
    const allTrades = (d.trades || []).slice().reverse();
    const eventsAll = (d.events || []).slice().reverse();
    const presets = d.tier_presets || [];
    const btcPillCls = btc.bull_ok ? "pos" : btc.short_ok ? "neg" : "warn";
    const eqBase = cfg.compounding !== false ? (Number(d.equity) || Number(d.capital) || 10000) : (Number(d.capital) || 10000);
    const oneR = eqBase * (Number(cfg.risk_per_trade) || 0.008);

    root.innerHTML = `
      ${d.last_error ? `<div class="pm-banner neg"><span>${esc(d.last_error)}</span><button type="button" class="pm-btn sm" id="bn-retry">重试扫描</button></div>` : ""}
      ${d.daily_breaker_active ? `<div class="pm-banner warn"><span>今日已触发 UTC 日内熔断 (${fmtNum(d.daily_r_pnl, 2)}R ≤ -${cfg.daily_loss_limit_r ?? 6}R)，暂停开新仓至次日 UTC 00:00</span></div>` : ""}

      <div class="pm-workspace">
        <!-- LEFT MAIN STAGE -->
        <div class="pm-col-main">
          <!-- Polymarket Top Portfolio + Profit/Loss Pair -->
          <div class="pm-top-pair">
            <section class="pm-port-card">
              <div>
                <div class="pm-port-eyebrow">
                  <span>${isLive ? "币安实盘权益" : "影子模拟权益"}</span>
                  <span class="pill ${isLive ? "pos" : "blue"}">${esc(cfg.risk_tier || "1.0x")} · ${((cfg.risk_per_trade ?? 0.008) * 100).toFixed(1)}%R</span>
                </div>
                <div class="pm-port-value">${fmtUsd(d.equity)}</div>
                <div class="pm-port-delta">
                  <span class="${signCls(d.pnl)}">${fmtSignedUsd(d.pnl)} (${fmtPct(d.pnl_pct, 2, true)})</span>
                  <span class="sub">浮盈 <b class="${signCls(d.unrealized_pnl)}">${fmtSignedUsd(d.unrealized_pnl)}</b></span>
                </div>
              </div>

              <div class="pm-kpi-row">
                <div class="pm-kpi">
                  <span>胜率</span>
                  <strong>${allTrades.length ? fmtPct(d.win_rate, 1) : "—"}</strong>
                </div>
                <div class="pm-kpi">
                  <span>盈亏比</span>
                  <strong>${allTrades.length ? fmtNum(d.profit_factor, 2) : "—"}</strong>
                </div>
                <div class="pm-kpi">
                  <span>累计 R</span>
                  <strong class="${signCls(d.total_r)}">${d.total_r >= 0 ? "+" : ""}${fmtNum(d.total_r, 2)}R</strong>
                </div>
                <div class="pm-kpi">
                  <span>最大回撤</span>
                  <strong>${fmtPct(d.max_dd_pct, 2)}</strong>
                </div>
              </div>
            </section>

            <section class="pm-chart-card">
              <div class="pm-chart-top">
                <div>
                  <div class="pm-chart-label">盈亏曲线 · Profit / Loss</div>
                  <div class="pm-chart-val ${signCls(d.pnl)}">${fmtSignedUsd(d.pnl)}</div>
                </div>
                <div class="pm-range-pills" id="lo-range">
                  <button type="button" data-r="24h" class="${range === "24h" ? "active" : ""}">1D</button>
                  <button type="button" data-r="7d" class="${range === "7d" ? "active" : ""}">1W</button>
                  <button type="button" data-r="30d" class="${range === "30d" ? "active" : ""}">1M</button>
                  <button type="button" data-r="all" class="${range === "all" ? "active" : ""}">ALL</button>
                </div>
              </div>
              <div class="pm-chart-box" id="lo-chart"></div>
            </section>
          </div>

          <!-- Polymarket Unified Tabbed Positions / Orders / History / Activity -->
          <section class="pm-card flush">
            <div class="pm-subtabs-bar">
              <div class="pm-subtabs" id="pm-subtabs">
                <button type="button" class="pm-subtab ${subTab === "positions" ? "active" : ""}" data-sub="positions">
                  持仓 <span class="cnt">${posList.length}</span>
                </button>
                <button type="button" class="pm-subtab ${subTab === "orders" ? "active" : ""}" data-sub="orders">
                  挂单 <span class="cnt">${pendList.length}</span>
                </button>
                <button type="button" class="pm-subtab ${subTab === "history" ? "active" : ""}" data-sub="history">
                  历史成交 <span class="cnt">${allTrades.length}</span>
                </button>
                <button type="button" class="pm-subtab ${subTab === "activity" ? "active" : ""}" data-sub="activity">
                  运行日志
                </button>
              </div>
              <span class="pm-subtabs-meta">
                净敞口 ${fmtSignedUsd(d.net_notional, 0)} · 更新 ${fmtBj(d.last_update || Date.now()).slice(6)}
              </span>
            </div>
            <div id="pm-subpanel">${renderSubPanel(posList, pendList, allTrades, eventsAll)}</div>
          </section>
        </div>

        <!-- RIGHT STICKY CONTROL TICKET (Polymarket Signature Panel) -->
        <aside class="pm-col-side">
          <div class="pm-ticket">
            <div class="pm-ticket-tabs">
              <button type="button" class="pm-ticket-tab ${isLive ? "active-live" : ""}" id="side-mode-live">币安实盘</button>
              <button type="button" class="pm-ticket-tab ${!isLive ? "active-shadow" : ""}" id="side-mode-shadow">影子模拟</button>
            </div>
            <div class="pm-ticket-body">
              <div class="pm-ticket-status">
                <span class="pm-status-pill">
                  <span class="pm-status-dot ${d.running ? "on" : ""}"></span>
                  ${d.running ? (isLive ? "实盘运行中" : "影子运行中") : "引擎已暂停"}
                </span>
                <button type="button" class="pm-btn ghost sm" id="side-btn-step">立即扫描</button>
              </div>

              <div>
                <div class="pm-chip-label">
                  <span>快速切换档位</span>
                  <span class="mono muted">1R ≈ ${fmtUsd(oneR, 0)}</span>
                </div>
                <div class="pm-tier-chips" id="side-tier-chips">
                  ${presets.map((p) => `
                    <button type="button" class="pm-tier-chip ${cfg.risk_tier === p.id ? "active" : ""}" data-tier="${esc(p.id)}">${esc(p.id)}</button>
                  `).join("")}
                </div>
              </div>

              <div class="pm-kv-list">
                <div class="pm-kv">
                  <span class="k">BTC 趋势体制</span>
                  <span class="pill ${btcPillCls}">${esc(btc.label || "—")}</span>
                </div>
                <div class="pm-kv">
                  <span class="k">BTC 现价 / EMA168</span>
                  <span class="v">${btc.price ? fmtUsd(btc.price, 0) : "—"} / ${btc.ema168 ? fmtUsd(btc.ema168, 0) : "—"}</span>
                </div>
                <div class="pm-kv">
                  <span class="k">杠杆 / 持仓槽位</span>
                  <span class="v">${fmtNum(d.gross_leverage, 2)}x · ${posList.length}/${cfg.max_total_positions || 5} 仓</span>
                </div>
                <div class="pm-kv">
                  <span class="k">今日盈亏 / 熔断</span>
                  <span class="v ${signCls(d.daily_r_pnl)}">${d.daily_r_pnl >= 0 ? "+" : ""}${fmtNum(d.daily_r_pnl, 2)}R <span class="muted">/ -${cfg.daily_loss_limit_r ?? 6}R</span></span>
                </div>
                ${isLive ? `
                  <div class="pm-kv">
                    <span class="k">可用保证金</span>
                    <span class="v">${fmtUsd(d.available_balance, 0)}</span>
                  </div>
                ` : `
                  <div class="pm-kv">
                    <span class="k">已实现盈亏</span>
                    <span class="v ${signCls(d.realized_pnl)}">${fmtSignedUsd(d.realized_pnl)}</span>
                  </div>
                `}
              </div>

              <div class="pm-ticket-actions">
                <button type="button" class="pm-btn ${d.running ? "ghost" : (isLive ? "pos" : "primary")} lg block" id="side-btn-toggle">
                  ${d.running ? "运行中 · 点击暂停" : (isLive ? "启动币安实盘" : "启动影子策略")}
                </button>
                <button type="button" class="pm-btn danger sm block" id="side-btn-flatten">一键平仓并暂停</button>
              </div>
            </div>
          </div>

          <!-- Sleeves Outcome Summary Card -->
          <div class="pm-card flush">
            <div class="pm-sleeve-item">
              <div class="pm-sleeve-top">
                <div>
                  <div class="pm-sleeve-name">策略 A · 7d 突破</div>
                  <div class="pm-sleeve-desc">2.8 ATR SL · 1.2R TP · 168h</div>
                </div>
                <span class="pill warn">${slvA.open || 0}/${slvA.max || 3} 仓</span>
              </div>
              <div class="pm-sleeve-nums">
                <span>${slvA.trades || 0} 笔 · 胜率 ${slvA.trades ? fmtPct(slvA.win_rate, 1) : "—"}</span>
                <b class="${signCls(slvA.sum_r)}">${slvA.sum_r >= 0 ? "+" : ""}${fmtNum(slvA.sum_r || 0, 2)}R</b>
              </div>
            </div>

            <div class="pm-sleeve-item">
              <div class="pm-sleeve-top">
                <div>
                  <div class="pm-sleeve-name">策略 B · 3d 急拉做空</div>
                  <div class="pm-sleeve-desc">4.5 ATR SL · 0.40R TP · 正费率</div>
                </div>
                <span class="pill blue">${slvB.open || 0}/${slvB.max || 2} 仓</span>
              </div>
              <div class="pm-sleeve-nums">
                <span>${slvB.trades || 0} 笔 · 胜率 ${slvB.trades ? fmtPct(slvB.win_rate, 1) : "—"}</span>
                <b class="${signCls(slvB.sum_r)}">${slvB.sum_r >= 0 ? "+" : ""}${fmtNum(slvB.sum_r || 0, 2)}R</b>
              </div>
            </div>
          </div>
        </aside>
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
        if (confirm(`确认将风险档位切换为 ${p.label}（${(p.risk_per_trade * 100).toFixed(1)}%R · 单仓 ${p.max_pos_lev}x · 总杠杆 ${p.max_total_gross_lev}x）？`)) {
          runAction("/api/limitoco/config", {
            risk_tier: p.id,
            risk_per_trade: p.risk_per_trade,
            max_pos_lev: p.max_pos_lev,
            max_total_gross_lev: p.max_total_gross_lev,
          }, `已切换至 ${p.id} 档位`);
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
      <div class="pm-card-head" style="margin-bottom:14px">
        <div>
          <h2 class="pm-card-title" style="font-size:18px">Top-${uni.liquid_count || 80} 流动性监控池</h2>
          <div class="pm-card-sub">全市场永续 ${uni.total_perps || 0} 个 · 最近扫描耗时 ${d.scan_duration_ms || 0}ms · 排除美股代币、保留大宗商品</div>
        </div>
        <button type="button" class="pm-btn ghost sm" id="mk-btn-step">立即重扫</button>
      </div>

      <section class="pm-funnel-strip">
        <div class="pm-funnel-tile"><span>扫描币×时</span><strong>${fn.bars_scanned || 0}</strong></div>
        <div class="pm-funnel-tile"><span>A 信号/挂单</span><strong>${fn.a_raw_cross || 0}/${fn.a_placed || 0}</strong></div>
        <div class="pm-funnel-tile"><span>B 信号/挂单</span><strong>${fn.b_raw_rip || 0}/${fn.b_placed || 0}</strong></div>
        <div class="pm-funnel-tile"><span>成交/撤单</span><strong>${fn.filled || 0}/${(fn.expired || 0) + (fn.runaway || 0)}</strong></div>
        <div class="pm-funnel-tile"><span>BTC 拦截</span><strong>${fn.a_btc_blocked || 0}</strong></div>
        <div class="pm-funnel-tile"><span>费率过滤</span><strong>${(fn.a_fund_blocked || 0) + (fn.b_fund_blocked || 0)}</strong></div>
        <div class="pm-funnel-tile"><span>SL 超限</span><strong>${(fn.a_sl_rejected || 0) + (fn.b_sl_rejected || 0)}</strong></div>
        <div class="pm-funnel-tile"><span>冷却中</span><strong>${Object.keys(d.cooldowns || {}).length}</strong></div>
      </section>

      ${rows.length ? `
        <section class="pm-market-grid">
          ${rows.map((r) => {
            const sym = r.symbol.replace("USDT", "");
            return `
              <div class="pm-market-card">
                <div class="pm-market-top">
                  <div class="pm-market-sym">
                    <div class="pm-avatar ${r.is_commodity ? "a" : ""}">${esc(sym.slice(0, 2))}</div>
                    <span>${esc(sym)}</span>
                    ${r.is_commodity ? `<span class="pill warn">大宗</span>` : ""}
                  </div>
                  <span class="pill ${signCls(r.ret24h)}">${fmtPct(r.ret24h, 2, true)}</span>
                </div>
                <div class="pm-market-px">${fmtPx(r.price)}</div>
                <div class="pm-market-foot">
                  <span>7d日均 $${fmtNum(r.daily_qv7_m, 0)}M</span>
                  <span class="${r.funding_bp >= 0 ? "pos" : "neg"}">费率 ${r.funding_bp >= 0 ? "+" : ""}${fmtNum(r.funding_bp, 2)}bp</span>
                </div>
              </div>
            `;
          }).join("")}
        </section>
      ` : `<div class="pm-card"><div class="empty">正在等待流动性池快照…</div></div>`}
    `;

    document.getElementById("mk-btn-step")?.addEventListener("click", () => runAction("/api/limitoco/step", {}, "扫描完成"));
  }

  function renderSettings() {
    const d = data;
    const isLive = d.mode === "live";
    const cfg = d.config || {};
    const presets = d.tier_presets || [];

    root.innerHTML = `
      <div class="pm-workspace">
        <div class="pm-col-main">
          <section class="pm-card">
            <div class="pm-card-head">
              <div>
                <h2 class="pm-card-title">风险档位预设</h2>
                <div class="pm-card-sub">单笔固定 R 风险 · 全仓单向持仓 · 支持随时平滑切换</div>
              </div>
              <input type="hidden" id="lo-f-tier" value="${esc(cfg.risk_tier || "1.0x")}" />
            </div>
            <div class="tier-grid" id="lo-tiers">
              ${presets.map((p) => `
                <button type="button" class="tier-card ${cfg.risk_tier === p.id ? "active" : ""}" data-tier="${esc(p.id)}">
                  <div class="pm-sleeve-top">
                    <strong style="font-size:13.5px">${esc(p.label)}</strong>
                    <span class="pill blue">${(p.risk_per_trade * 100).toFixed(1)}%R</span>
                  </div>
                  <div class="tier-metrics">
                    <span>年化 <b>+${p.bt_ann_pct}%</b></span>
                    <span>夏普 <b>${p.bt_sharpe}</b></span>
                    <span>回撤 <b>-${p.bt_max_dd_pct}%</b></span>
                    <span>35月 <b>+${p.bt_ret_35m_pct}%</b></span>
                  </div>
                </button>
              `).join("")}
            </div>
          </section>

          <section class="pm-card">
            <div class="pm-card-head">
              <div>
                <h2 class="pm-card-title">策略与风控参数</h2>
                <div class="pm-card-sub">Limit-OCO V2.2 · Sleeve A (2.8ATR/1.2R) + Sleeve B 高胜率正费率 (4.5ATR/0.40R)</div>
              </div>
              <button type="button" class="pm-btn ghost sm" id="lo-btn-def">恢复 1.0x 默认</button>
            </div>
            <div class="form-grid">
              <div class="field"><label>${isLive ? "记账起点本金 (USDT)" : "影子本金 (USDT)"}</label><input id="lo-f-cap" type="number" step="500" min="100" value="${cfg.capital ?? 10000}" /></div>
              <div class="field"><label>单笔风险 1R (%)</label><input id="lo-f-rpt" type="number" step="0.1" min="0.2" max="5" value="${((cfg.risk_per_trade ?? 0.008) * 100).toFixed(2)}" /></div>
              <div class="field"><label>单仓杠杆上限 (x)</label><input id="lo-f-poslev" type="number" step="0.1" min="0.5" max="10" value="${cfg.max_pos_lev ?? 1.5}" /></div>
              <div class="field"><label>总杠杆上限 (x)</label><input id="lo-f-grosslev" type="number" step="0.5" min="1" max="20" value="${cfg.max_total_gross_lev ?? 4.5}" /></div>
              <div class="field"><label>A 最大止损 (%)</label><input id="lo-f-maxsl" type="number" step="1" min="4" max="25" value="${((cfg.max_sl_pct ?? 0.14) * 100).toFixed(1)}" /></div>
              <div class="field"><label>B 最大止损 (%)</label><input id="lo-f-bmaxsl" type="number" step="1" min="6" max="30" value="${((cfg.b_max_sl_pct ?? 0.20) * 100).toFixed(1)}" /></div>
              <div class="field"><label>单币冷却 (h)</label><input id="lo-f-cool" type="number" step="6" min="0" max="240" value="${cfg.cooldown_hours ?? 72}" /></div>
              <div class="field"><label>UTC 日内熔断 (R)</label><input id="lo-f-brk" type="number" step="0.5" min="0" max="20" value="${cfg.daily_loss_limit_r ?? 6.0}" /></div>
              <div class="field"><label>B 跑飞撤单 (%)</label><input id="lo-f-brun" type="number" step="5" min="10" max="100" value="${Math.round((cfg.b_pend_runaway_frac ?? 0.6) * 100)}" /></div>
              <div class="field"><label>最大并发持仓</label><input id="lo-f-maxpos" type="number" min="1" max="12" value="${cfg.max_total_positions ?? 5}" /></div>
              <div class="field"><label>策略 B 槽位上限</label><input id="lo-f-bmax" type="number" min="1" max="6" value="${cfg.sleeve_b_max_pos ?? 2}" /></div>
              <div class="field"><label>Top-N 流动性池</label><input id="lo-f-topn" type="number" step="5" min="20" max="150" value="${cfg.top_n_liquid ?? 80}" /></div>
              <div class="field" style="grid-column: 1 / -1"><label>行情代理 URL</label><input id="lo-f-proxy" type="text" value="${esc(cfg.proxy_url || "")}" placeholder="直连留空" /></div>
            </div>
            <div class="check-grid">
              <label class="check-row"><div><strong>复利滚存</strong><small>1R 随权益自动缩放</small></div><input id="lo-f-comp" type="checkbox" ${cfg.compounding !== false ? "checked" : ""} /></label>
              <label class="check-row"><div><strong>策略 A · 7d 突破</strong><small>2.8ATR / 1.2R · 最多 3 仓</small></div><input id="lo-f-ena" type="checkbox" ${cfg.enabled_a !== false ? "checked" : ""} /></label>
              <label class="check-row"><div><strong>策略 B · 3d 急拉做空</strong><small>4.5ATR / 0.40R · 正费率</small></div><input id="lo-f-enb" type="checkbox" ${cfg.enabled_b !== false ? "checked" : ""} /></label>
            </div>
          </section>
        </div>

        <!-- RIGHT STICKY LIVE RISK PREVIEW & API STATUS -->
        <aside class="pm-col-side">
          <div class="pm-ticket">
            <div class="pm-ticket-tabs">
              <button type="button" class="pm-ticket-tab ${isLive ? "active-live" : ""}" id="btn-mode-live">币安实盘</button>
              <button type="button" class="pm-ticket-tab ${!isLive ? "active-shadow" : ""}" id="btn-mode-shadow">影子模拟</button>
            </div>
            <div class="pm-ticket-body">
              <div>
                <div class="pm-chip-label">
                  <span>实时风控试算</span>
                  <span class="mono muted">${isLive ? "实盘" : "影子"}</span>
                </div>
                <div class="pm-kv-list" id="lo-sim" style="padding:10px 0"></div>
              </div>

              <div class="pm-ticket-actions">
                <button type="button" class="pm-btn primary lg block" id="lo-btn-save">保存配置</button>
                <button type="button" class="pm-btn ghost sm block" id="lo-btn-reset">重置当前账本</button>
              </div>
            </div>
          </div>

          <div class="pm-card">
            <div class="pm-card-head" style="margin-bottom:10px">
              <h2 class="pm-card-title">币安 API 连接</h2>
              <span class="pill ${d.api_configured ? "pos" : "warn"}">${d.api_configured ? "已配置" : "未配置"}</span>
            </div>
            <div class="pm-card-sub" style="margin-bottom:12px">
              ${d.api_configured ? `API Key: <code>${esc(d.masked_key)}</code>` : "请在服务端设置 BINANCE_API_KEY / SECRET"}
            </div>
            ${preflightMsg ? `<div class="pm-banner ${preflightOk ? "pos" : "neg"}" style="margin-bottom:12px;padding:8px 12px;font-size:12px"><span>${esc(preflightMsg)}</span></div>` : ""}
            <button type="button" class="pm-btn ghost sm block" id="btn-preflight">测试币安连接</button>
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
      const oneR = cap * rpt;
      const sim = document.getElementById("lo-sim");
      if (sim) {
        sim.innerHTML = `
          <div class="pm-kv"><span class="k">单笔止损 (1R)</span><span class="v warn">-${fmtUsd(oneR)}</span></div>
          <div class="pm-kv"><span class="k">策略 A 止盈 (1.2R)</span><span class="v pos">+${fmtUsd(oneR * 1.2)}</span></div>
          <div class="pm-kv"><span class="k">策略 B 止盈 (0.40R)</span><span class="v info">+${fmtUsd(oneR * 0.4)}</span></div>
          <div class="pm-kv"><span class="k">单仓 / 总名义上限</span><span class="v">${fmtUsd(cap * posLev, 0)} / ${fmtUsd(cap * grossLev, 0)}</span></div>
          <div class="pm-kv"><span class="k">日内熔断 (-${fmtNum(brkR, 1)}R)</span><span class="v neg">-${fmtUsd(oneR * brkR)}</span></div>
        `;
      }
    };
    updateSim();

    ["lo-f-cap", "lo-f-rpt", "lo-f-poslev", "lo-f-grosslev", "lo-f-brk"].forEach((id) => {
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
      }
      document.getElementById("lo-f-maxsl").value = "14.0";
      document.getElementById("lo-f-bmaxsl").value = "20.0";
      document.getElementById("lo-f-cool").value = "72";
      document.getElementById("lo-f-brk").value = "6.0";
      document.getElementById("lo-f-brun").value = "60";
      document.getElementById("lo-f-maxpos").value = "5";
      document.getElementById("lo-f-bmax").value = "2";
      document.getElementById("lo-f-topn").value = "80";
      updateSim();
      showToast("已恢复 1.0x 默认值，请点击保存", "info");
    });

    document.getElementById("lo-btn-save")?.addEventListener("click", () => {
      const bMax = parseInt(document.getElementById("lo-f-bmax")?.value || "2", 10);
      const payload = {
        risk_tier: document.getElementById("lo-f-tier")?.value || "1.0x",
        capital: Number(document.getElementById("lo-f-cap")?.value) || 10000,
        risk_per_trade: (Number(document.getElementById("lo-f-rpt")?.value) || 0.8) / 100,
        max_pos_lev: Number(document.getElementById("lo-f-poslev")?.value) || 1.5,
        max_total_gross_lev: Number(document.getElementById("lo-f-grosslev")?.value) || 4.5,
        max_sl_pct: (Number(document.getElementById("lo-f-maxsl")?.value) || 14) / 100,
        b_max_sl_pct: (Number(document.getElementById("lo-f-bmaxsl")?.value) || 20) / 100,
        cooldown_hours: parseInt(document.getElementById("lo-f-cool")?.value || "72", 10),
        daily_loss_limit_r: Number(document.getElementById("lo-f-brk")?.value) || 6.0,
        b_pend_runaway_frac: (Number(document.getElementById("lo-f-brun")?.value) || 60) / 100,
        max_total_positions: parseInt(document.getElementById("lo-f-maxpos")?.value || "5", 10),
        sleeve_b_max_pos: bMax,
        sleeve_b_max_same_side: bMax,
        top_n_liquid: parseInt(document.getElementById("lo-f-topn")?.value || "80", 10),
        proxy_url: (document.getElementById("lo-f-proxy")?.value || "").trim(),
        compounding: !!document.getElementById("lo-f-comp")?.checked,
        enabled_a: !!document.getElementById("lo-f-ena")?.checked,
        enabled_b: !!document.getElementById("lo-f-enb")?.checked,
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
