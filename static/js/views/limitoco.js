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
  let tab = "board"; // board | activity | settings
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
      el.textContent = `下根 1h ${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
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

  function render() {
    if (!root || !data) return;
    if (tab === "board") renderBoard();
    else if (tab === "activity") renderActivity();
    else renderSettings();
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
    const btcPillCls = btc.bull_ok ? "pos" : btc.short_ok ? "neg" : "warn";

    root.innerHTML = `
      ${d.last_error ? `<div class="pm-banner neg"><span>${esc(d.last_error)}</span><button type="button" class="pm-btn sm" id="bn-retry">重试扫描</button></div>` : ""}
      ${d.daily_breaker_active ? `<div class="pm-banner warn"><span>今日已触发 UTC 日内熔断 (${fmtNum(d.daily_r_pnl, 2)}R ≤ -${cfg.daily_loss_limit_r ?? 6}R)，暂停开新仓至次日 UTC 00:00</span></div>` : ""}

      <section class="pm-hero">
        <div class="pm-hero-main">
          <div class="pm-hero-label">
            <span class="pill ${isLive ? "pos" : "blue"}">${isLive ? "BINANCE LIVE" : "SHADOW"} · ${esc(cfg.risk_tier || "1.0x")}</span>
            <span class="pill ${btcPillCls}">BTC ${esc(btc.label || "—")}</span>
          </div>
          <div class="pm-hero-val">${fmtUsd(d.equity)}</div>
          <div class="pm-hero-delta">
            <span class="pill ${signCls(d.pnl)}">${fmtSignedUsd(d.pnl)} (${fmtPct(d.pnl_pct, 2, true)})</span>
            <span class="muted">已实现 ${fmtSignedUsd(d.realized_pnl)}</span>
            ${isLive ? `<span class="muted">可用 ${fmtUsd(d.available_balance)}</span>` : ""}
          </div>
        </div>

        <div class="pm-hero-cell">
          <span class="pm-hero-label">胜率 / 盈亏比</span>
          <div class="pm-hero-cell-val">${d.trades?.length ? fmtPct(d.win_rate, 1) : "—"}</div>
          <div class="pm-hero-cell-sub">
            <span>PF ${d.trades?.length ? fmtNum(d.profit_factor, 2) : "—"}</span>
            <span>${(d.trades || []).length} 笔</span>
          </div>
        </div>

        <div class="pm-hero-cell">
          <span class="pm-hero-label">累计 R / 最大回撤</span>
          <div class="pm-hero-cell-val ${signCls(d.total_r)}">${d.total_r >= 0 ? "+" : ""}${fmtNum(d.total_r, 2)}R</div>
          <div class="pm-hero-cell-sub">
            <span>回撤 ${fmtPct(d.max_dd_pct, 2)}</span>
            <span>今日 ${d.daily_r_pnl >= 0 ? "+" : ""}${fmtNum(d.daily_r_pnl, 2)}R</span>
          </div>
        </div>

        <div class="pm-hero-cell">
          <span class="pm-hero-label">杠杆 / 持仓槽位</span>
          <div class="pm-hero-cell-val">${fmtNum(d.gross_leverage, 2)}x</div>
          <div class="pm-hero-cell-sub">
            <span>${posList.length}/${cfg.max_total_positions || 5} 仓</span>
            <span>${pendList.length} 挂单</span>
            <span>净 ${fmtSignedUsd(d.net_notional, 0)}</span>
          </div>
        </div>
      </section>

      <section class="pm-card">
        <div class="pm-card-head">
          <div>
            <h2 class="pm-card-title">${isLive ? "实盘策略盈亏" : "策略盈亏"}</h2>
            <div class="chart-headline ${signCls(d.pnl)}">${fmtSignedUsd(d.pnl)} <span class="muted" style="font-size:13px;font-weight:500">${fmtPct(d.pnl_pct, 2, true)}</span></div>
          </div>
          <div class="seg" id="lo-range">
            <button type="button" data-r="24h" class="${range === "24h" ? "active" : ""}">24H</button>
            <button type="button" data-r="7d" class="${range === "7d" ? "active" : ""}">7D</button>
            <button type="button" data-r="30d" class="${range === "30d" ? "active" : ""}">30D</button>
            <button type="button" data-r="all" class="${range === "all" ? "active" : ""}">ALL</button>
          </div>
        </div>
        <div class="chart-box" id="lo-chart"></div>
      </section>

      <section class="pm-grid-2">
        <div class="sleeve-box">
          <div class="oco-top">
            <div>
              <strong>策略 A · 7d 突破</strong>
              <div class="pm-card-sub">2.8 ATR SL · 1.2R TP · 168h</div>
            </div>
            <span class="pill warn">${slvA.open || 0}/${slvA.max || 3} 仓 · ${slvA.pending || 0} 挂</span>
          </div>
          <div class="sleeve-stats">
            <div><span>成交</span><strong>${slvA.trades || 0}</strong></div>
            <div><span>胜率</span><strong>${slvA.trades ? fmtPct(slvA.win_rate, 1) : "—"}</strong></div>
            <div><span>累计 R</span><strong class="${signCls(slvA.sum_r)}">${slvA.sum_r >= 0 ? "+" : ""}${fmtNum(slvA.sum_r || 0, 2)}R</strong></div>
            <div><span>盈亏</span><strong class="${signCls(slvA.net_pnl)}">${fmtSignedUsd(slvA.net_pnl || 0, 0)}</strong></div>
          </div>
        </div>

        <div class="sleeve-box">
          <div class="oco-top">
            <div>
              <strong>策略 B · 3d 急拉做空</strong>
              <div class="pm-card-sub">4.5 ATR SL · 0.40R TP · 正费率 · 跑飞 ${Math.round((cfg.b_pend_runaway_frac ?? 0.6) * 100)}% 撤单</div>
            </div>
            <span class="pill blue">${slvB.open || 0}/${slvB.max || 2} 仓 · ${slvB.pending || 0} 挂</span>
          </div>
          <div class="sleeve-stats">
            <div><span>成交</span><strong>${slvB.trades || 0}</strong></div>
            <div><span>胜率</span><strong>${slvB.trades ? fmtPct(slvB.win_rate, 1) : "—"}</strong></div>
            <div><span>累计 R</span><strong class="${signCls(slvB.sum_r)}">${slvB.sum_r >= 0 ? "+" : ""}${fmtNum(slvB.sum_r || 0, 2)}R</strong></div>
            <div><span>盈亏</span><strong class="${signCls(slvB.net_pnl)}">${fmtSignedUsd(slvB.net_pnl || 0, 0)}</strong></div>
          </div>
        </div>
      </section>

      <section class="pm-card">
        <div class="pm-card-head">
          <div>
            <h2 class="pm-card-title">当前持仓 (${posList.length})</h2>
          </div>
          <span class="mono muted" style="font-size:12px">实时浮盈 <b class="${signCls(d.unrealized_pnl)}">${fmtSignedUsd(d.unrealized_pnl)}</b> · 更新于 ${fmtBj(d.last_update || Date.now()).slice(6)}</span>
        </div>
        ${posList.length ? `
          <div class="oco-grid">
            ${posList.map((p) => {
              const prog = Math.max(-100, Math.min(100, Number(p.progress_pct) || 0));
              const marker = 50 + prog * 0.5;
              const fillLeft = prog >= 0 ? 50 : marker;
              const fillW = Math.abs(prog) * 0.5;
              const barGrad = prog >= 0 ? "linear-gradient(90deg,#16a34a,#4ade80)" : "linear-gradient(90deg,#f43f5e,#dc2626)";
              const dotCol = prog >= 0 ? "#4ade80" : "#fb7185";
              return `
                <div class="oco-card">
                  <div class="oco-top">
                    <div class="oco-sym">
                      <span class="pill ${p.sleeve === "A" ? "warn" : "blue"}">${esc(p.sleeve)}</span>
                      <span>${esc(p.symbol.replace("USDT", ""))}</span>
                      <span class="pill ${p.side === 1 ? "pos" : "neg"}">${p.side === 1 ? "做多" : "做空"}</span>
                    </div>
                    <div class="oco-pnl ${signCls(p.unreal_pnl)}">
                      ${fmtSignedUsd(p.unreal_pnl)}
                      <small>${p.unreal_r >= 0 ? "+" : ""}${fmtNum(p.unreal_r, 2)}R</small>
                    </div>
                  </div>

                  <div class="oco-rail">
                    <div class="oco-rail-center"></div>
                    <div class="oco-rail-fill" style="left:${fillLeft.toFixed(1)}%;width:${fillW.toFixed(1)}%;background:${barGrad}"></div>
                    <div class="oco-rail-dot" style="left:${marker.toFixed(1)}%;background:${dotCol};color:${dotCol}"></div>
                  </div>

                  <div class="oco-prices">
                    <span class="neg">SL ${fmtPx(p.sl_px)} (-${fmtNum(p.sl_pct, 1)}%)</span>
                    <span>${fmtPx(p.entry_px)} → <b>${fmtPx(p.mark_px)}</b></span>
                    <span class="pos">TP ${fmtPx(p.tp_px)} (+${fmtNum(p.tp_pct, 1)}%)</span>
                  </div>

                  <div class="oco-meta">
                    <span>名义 ${fmtUsd(p.notional, 0)} · 1R ${fmtUsd(p.risk_usd, 0)}</span>
                    <span>${p.hold_hours}h / ${p.max_hold_hours}h${p.is_live ? (p.sl_order_id ? " · OCO已挂" : " · 补挂中") : ""}</span>
                  </div>
                </div>
              `;
            }).join("")}
          </div>
        ` : `<div class="empty">当前空仓，等待整点收盘信号。</div>`}
      </section>

      <section class="pm-card">
        <div class="pm-card-head">
          <h2 class="pm-card-title">待成交 GTX 挂单 (${pendList.length})</h2>
          <span class="mono muted" style="font-size:12px">12h 有效 · Post-Only</span>
        </div>
        ${pendList.length ? `
          <div class="table-wrap">
            <table class="tbl">
              <thead><tr><th>策略 / 标的</th><th>方向</th><th class="num">挂单价</th><th class="num">现价</th><th class="num">距成交</th><th class="num">SL</th><th class="num">TP</th><th>时效</th><th>依据</th></tr></thead>
              <tbody>
                ${pendList.map((o) => `
                  <tr>
                    <td><span class="pill ${o.sleeve === "A" ? "warn" : "blue"}">${esc(o.sleeve)}</span> <b>${esc(o.symbol)}</b></td>
                    <td><span class="pill ${o.side === 1 ? "pos" : "neg"}">${o.side === 1 ? "做多" : "做空"}</span></td>
                    <td class="num info">${fmtPx(o.limit_px)}</td>
                    <td class="num">${fmtPx(o.mark_px)}</td>
                    <td class="num warn">${fmtPct(o.dist_to_fill_pct, 2)}</td>
                    <td class="num neg">${fmtPx(o.sl_px)}</td>
                    <td class="num pos">${fmtPx(o.tp_px)}</td>
                    <td class="mono muted">${o.age_hours}h/${o.expire_hours}h</td>
                    <td class="muted">${esc(o.reason)}</td>
                  </tr>
                `).join("")}
              </tbody>
            </table>
          </div>
        ` : `<div class="empty">暂无待成交挂单。</div>`}
      </section>
    `;

    root.querySelectorAll("#lo-range button").forEach((b) => {
      b.addEventListener("click", () => {
        range = b.dataset.r;
        renderBoard();
      });
    });
    document.getElementById("bn-retry")?.addEventListener("click", () => runAction("/api/limitoco/step", {}, "扫描完成"));

    const startCap = Number(d.capital) || 10000;
    const pts = (d.history || []).map(([ts, eq]) => ({ ts, val: Number(eq) - startCap }));
    renderLineChart(document.getElementById("lo-chart"), filterRange(pts, range), {
      zeroLine: 0,
      formatY: (v) => fmtSignedUsd(v, 0),
      formatTip: (v) => `盈亏 ${fmtSignedUsd(v)}`,
    });
  }

  function renderActivity() {
    const d = data;
    const fn = d.funnel || {};
    const uni = d.universe || {};
    const allTrades = (d.trades || []).slice().reverse();
    const filteredTrades = tradeFilter === "all" ? allTrades : allTrades.filter((t) => t.sleeve === tradeFilter);
    const tradesPage = paginate(filteredTrades, pgTrades, 8);
    pgTrades = tradesPage.page;

    const eventsAll = (d.events || []).slice().reverse();
    const eventsPage = paginate(eventsAll, pgEvents, 8);
    pgEvents = eventsPage.page;

    root.innerHTML = `
      <section class="pm-card">
        <div class="pm-card-head">
          <h2 class="pm-card-title">已平仓成交 (${filteredTrades.length})</h2>
          <div class="seg" id="lo-trade-filter">
            <button type="button" data-f="all" class="${tradeFilter === "all" ? "active" : ""}">全部</button>
            <button type="button" data-f="A" class="${tradeFilter === "A" ? "active" : ""}">策略 A</button>
            <button type="button" data-f="B" class="${tradeFilter === "B" ? "active" : ""}">策略 B</button>
          </div>
        </div>
        ${tradesPage.rows.length ? `
          <div class="table-wrap">
            <table class="tbl">
              <thead><tr><th>平仓时间</th><th>策略</th><th>标的</th><th>方向</th><th>原因</th><th class="num">开仓 → 平仓</th><th class="num">持仓</th><th class="num">R 倍数</th><th class="num">净盈亏</th></tr></thead>
              <tbody>
                ${tradesPage.rows.map((t) => `
                  <tr>
                    <td class="mono muted">${fmtBj(t.exit_ts)}</td>
                    <td><span class="pill ${t.sleeve === "A" ? "warn" : "blue"}">${esc(t.sleeve)}</span></td>
                    <td><b>${esc(t.symbol)}</b></td>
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
        ` : `<div class="empty">暂无已平仓记录。</div>`}
      </section>

      <section class="pm-grid-2">
        <div class="pm-card">
          <div class="pm-card-head">
            <h2 class="pm-card-title">运行日志</h2>
          </div>
          ${eventsPage.rows.length ? `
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
          ` : `<div class="empty">尚无日志。</div>`}
        </div>

        <div class="pm-card">
          <div class="pm-card-head">
            <h2 class="pm-card-title">Top-${uni.liquid_count || 80} 信号漏斗</h2>
            <span class="mono muted" style="font-size:11.5px">全市场 ${uni.total_perps || 0} · ${d.scan_duration_ms || 0}ms</span>
          </div>
          <div class="funnel-grid">
            <div class="funnel-box"><span>扫描币×时</span><strong>${fn.bars_scanned || 0}</strong></div>
            <div class="funnel-box"><span>A 信号/挂单</span><strong>${fn.a_raw_cross || 0}/${fn.a_placed || 0}</strong></div>
            <div class="funnel-box"><span>B 信号/挂单</span><strong>${fn.b_raw_rip || 0}/${fn.b_placed || 0}</strong></div>
            <div class="funnel-box"><span>成交/撤单</span><strong>${fn.filled || 0}/${(fn.expired || 0) + (fn.runaway || 0)}</strong></div>
            <div class="funnel-box"><span>BTC 拦截</span><strong>${fn.a_btc_blocked || 0}</strong></div>
            <div class="funnel-box"><span>费率过滤</span><strong>${(fn.a_fund_blocked || 0) + (fn.b_fund_blocked || 0)}</strong></div>
            <div class="funnel-box"><span>SL 超限</span><strong>${(fn.a_sl_rejected || 0) + (fn.b_sl_rejected || 0)}</strong></div>
            <div class="funnel-box"><span>冷却中</span><strong>${Object.keys(d.cooldowns || {}).length}</strong></div>
          </div>
          <div class="chip-strip">
            ${(uni.top80_preview || []).slice(0, 18).map((r) => `
              <span class="chip ${r.is_commodity ? "comm" : ""}">
                <b>${esc(r.symbol.replace("USDT", ""))}</b>
                <span class="${signCls(r.ret24h)}">${fmtPct(r.ret24h, 1, true)}</span>
              </span>
            `).join("")}
          </div>
        </div>
      </section>
    `;

    root.querySelectorAll("#lo-trade-filter button").forEach((b) => {
      b.addEventListener("click", () => {
        tradeFilter = b.dataset.f;
        pgTrades = 1;
        renderActivity();
      });
    });
    bindPager(root, "lo-pg-tr", (p) => { pgTrades = p; renderActivity(); });
    bindPager(root, "lo-pg-ev", (p) => { pgEvents = p; renderActivity(); });
  }

  function renderSettings() {
    const d = data;
    const isLive = d.mode === "live";
    const cfg = d.config || {};
    const presets = d.tier_presets || [];

    root.innerHTML = `
      <section class="pm-card">
        <div class="pm-card-head">
          <div>
            <h2 class="pm-card-title">运行模式与币安实盘接入</h2>
            <div class="pm-card-sub">全仓 (Cross) · 单向持仓 (One-Way) · 影子与实盘账本完全隔离</div>
          </div>
          <div class="mode-seg">
            <button type="button" id="btn-mode-shadow" class="${!isLive ? "active-shadow" : ""}">影子模拟</button>
            <button type="button" id="btn-mode-live" class="${isLive ? "active-live" : ""}">币安实盘 LIVE</button>
          </div>
        </div>

        <div class="pm-banner ${d.api_configured ? "pos" : "warn"}" style="margin-bottom:12px">
          <span>
            ${d.api_configured
              ? `已加载币安 API Key：<code>${esc(d.masked_key)}</code>`
              : `未配置币安 API 密钥（请在服务器环境变量设置 <code>BINANCE_API_KEY</code> 与 <code>BINANCE_API_SECRET</code> 后重启服务）`}
          </span>
          <button type="button" class="pm-btn sm" id="btn-preflight">测试币安连接</button>
        </div>

        ${preflightMsg ? `<div class="pm-banner ${preflightOk ? "pos" : "neg"}" style="margin-bottom:12px"><span>${esc(preflightMsg)}</span></div>` : ""}

        <div style="display:flex;gap:8px;flex-wrap:wrap">
          <button type="button" class="pm-btn primary sm" id="lo-btn-step">立即扫描</button>
          <button type="button" class="pm-btn danger sm" id="lo-btn-flatten">一键平仓并暂停</button>
          <button type="button" class="pm-btn ghost sm" id="lo-btn-reset">重置当前账本</button>
        </div>
      </section>

      <section class="pm-card">
        <div class="pm-card-head">
          <h2 class="pm-card-title">风险档位（默认 1.0x 起步）</h2>
          <input type="hidden" id="lo-f-tier" value="${esc(cfg.risk_tier || "1.0x")}" />
        </div>
        <div class="tier-grid" id="lo-tiers">
          ${presets.map((p) => `
            <button type="button" class="tier-card ${cfg.risk_tier === p.id ? "active" : ""}" data-tier="${esc(p.id)}">
              <div class="oco-top">
                <strong>${esc(p.label)}</strong>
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
        <div class="sim-strip" id="lo-sim"></div>
      </section>

      <section class="pm-card">
        <div class="pm-card-head">
          <h2 class="pm-card-title">策略参数配置</h2>
          <div style="display:flex;gap:8px">
            <button type="button" class="pm-btn ghost sm" id="lo-btn-def">恢复 1.0x 默认</button>
            <button type="button" class="pm-btn primary sm" id="lo-btn-save">保存配置</button>
          </div>
        </div>
        <div class="form-grid" style="margin-bottom:12px">
          <div class="field"><label>${isLive ? "记账起点本金 (USDT)" : "影子本金 (USDT)"}</label><input id="lo-f-cap" type="number" step="500" min="100" value="${cfg.capital ?? 10000}" /></div>
          <div class="field"><label>单笔风险 1R (%)</label><input id="lo-f-rpt" type="number" step="0.1" min="0.2" max="5" value="${((cfg.risk_per_trade ?? 0.008) * 100).toFixed(2)}" /></div>
          <div class="field"><label>单仓杠杆上限 (x)</label><input id="lo-f-poslev" type="number" step="0.1" min="0.5" max="10" value="${cfg.max_pos_lev ?? 1.5}" /></div>
          <div class="field"><label>总杠杆上限 (x)</label><input id="lo-f-grosslev" type="number" step="0.5" min="1" max="20" value="${cfg.max_total_gross_lev ?? 4.5}" /></div>
          <div class="field"><label>最大止损 (%)</label><input id="lo-f-maxsl" type="number" step="1" min="4" max="25" value="${((cfg.max_sl_pct ?? 0.14) * 100).toFixed(1)}" /></div>
          <div class="field"><label>单币冷却 (h)</label><input id="lo-f-cool" type="number" step="6" min="0" max="240" value="${cfg.cooldown_hours ?? 72}" /></div>
          <div class="field"><label>UTC 日内熔断 (R)</label><input id="lo-f-brk" type="number" step="0.5" min="0" max="20" value="${cfg.daily_loss_limit_r ?? 6.0}" /></div>
          <div class="field"><label>B 挂单跑飞撤单 (%)</label><input id="lo-f-brun" type="number" step="5" min="10" max="100" value="${Math.round((cfg.b_pend_runaway_frac ?? 0.6) * 100)}" /></div>
          <div class="field"><label>最大并发持仓</label><input id="lo-f-maxpos" type="number" min="1" max="12" value="${cfg.max_total_positions ?? 5}" /></div>
          <div class="field"><label>策略 B 槽位上限</label><input id="lo-f-bmax" type="number" min="1" max="6" value="${cfg.sleeve_b_max_pos ?? 2}" /></div>
          <div class="field"><label>Top-N 流动性池</label><input id="lo-f-topn" type="number" step="5" min="20" max="150" value="${cfg.top_n_liquid ?? 80}" /></div>
          <div class="field"><label>行情代理 URL</label><input id="lo-f-proxy" type="text" value="${esc(cfg.proxy_url || "")}" placeholder="直连留空" /></div>
        </div>
        <div class="pm-grid-3">
          <label class="check-row"><div><strong>复利滚存</strong><small>1R 随权益自动缩放</small></div><input id="lo-f-comp" type="checkbox" ${cfg.compounding !== false ? "checked" : ""} /></label>
          <label class="check-row"><div><strong>策略 A · 7d 突破</strong><small>2.8ATR / 1.2R · 最多 3 仓</small></div><input id="lo-f-ena" type="checkbox" ${cfg.enabled_a !== false ? "checked" : ""} /></label>
          <label class="check-row"><div><strong>策略 B · 3d 急拉做空</strong><small>4.5ATR / 0.40R · 正费率 · 跑飞撤单</small></div><input id="lo-f-enb" type="checkbox" ${cfg.enabled_b !== false ? "checked" : ""} /></label>
        </div>
      </section>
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
          <div class="sim-cell"><span>单笔止损 (1R)</span><strong class="warn">${fmtUsd(oneR)}</strong></div>
          <div class="sim-cell"><span>A 止盈 (1.2R)</span><strong class="pos">+${fmtUsd(oneR * 1.2)}</strong></div>
          <div class="sim-cell"><span>B 止盈 (0.40R)</span><strong class="info">+${fmtUsd(oneR * 0.4)}</strong></div>
          <div class="sim-cell"><span>单仓 / 总上限</span><strong>${fmtUsd(cap * posLev, 0)} / ${fmtUsd(cap * grossLev, 0)}</strong></div>
          <div class="sim-cell"><span>熔断 (-${fmtNum(brkR, 1)}R)</span><strong class="neg">-${fmtUsd(oneR * brkR)}</strong></div>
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

    document.getElementById("btn-mode-shadow")?.addEventListener("click", () => {
      if (data.mode === "shadow") return;
      if (confirm("切换回影子模拟模式？（实盘引擎将先暂停，已有实盘仓位请自行确认）")) {
        runAction("/api/limitoco/mode", { mode: "shadow" }, "已切换至影子模式");
      }
    });
    document.getElementById("btn-mode-live")?.addEventListener("click", () => {
      if (data.mode === "live") return;
      if (confirm("确认切换至「币安实盘 LIVE」模式？（系统将先校验 API 与单向全仓模式，切换后默认暂停，点击启动才会发真实订单）")) {
        runAction("/api/limitoco/mode", { mode: "live" }, "已切换至币安实盘模式");
      }
    });

    document.getElementById("lo-btn-step")?.addEventListener("click", () => runAction("/api/limitoco/step", {}, "扫描完成"));
    document.getElementById("lo-btn-flatten")?.addEventListener("click", () => {
      const msg = isLive
        ? "【实盘警告】确认立即撤销所有策略挂单、市价平掉所有策略持仓并暂停实盘？"
        : "确认撤销所有影子挂单、平掉所有影子持仓并暂停？";
      if (confirm(msg)) runAction("/api/limitoco/flatten", {}, "已平仓并暂停");
    });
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
      if (tab !== "settings") await load();
    },
    async toggleRun() {
      if (!data) return;
      if (data.running) {
        await runAction("/api/limitoco/stop", {}, "已暂停");
      } else {
        if (data.mode === "live" && !confirm("确认启动币安 USD-M 实盘自动下单？")) return;
        await runAction("/api/limitoco/start", {}, data.mode === "live" ? "币安实盘已启动" : "影子引擎已启动");
      }
    },
  };
}
