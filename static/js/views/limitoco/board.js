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
} from "../../core/fmt.js";
import { renderLineChart } from "../../core/chart.js";
import { bindPager } from "../../core/pager.js";
import { TIER_SHORT } from "./display.js";
import { renderSubPanel } from "./panels.js";

export function renderBoardView(ctx) {
  const { root, data: d } = ctx;
  const isLive = d.mode === "live";
  const cfg = d.config || {};
  const btc = d.btc_regime || {};
  const slvA = d.sleeve_stats?.A || {};
  const slvB = d.sleeve_stats?.B || {};
  const slvC = d.sleeve_stats?.C || {};
  const slvD = d.sleeve_stats?.D || {};
  const slvE = d.sleeve_stats?.E || {};
  const uni = d.universe || {};
  const posList = Object.values(d.positions || {});
  const abcOpen = posList.filter((p) => p.sleeve !== "D" && p.sleeve !== "E").length;
  const dOpen = posList.filter((p) => p.sleeve === "D").length;
  const eOpen = posList.filter((p) => p.sleeve === "E").length;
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
  const tierShort = TIER_SHORT;
  const dOneR = eqBase * (Number(cfg.d_risk_per_trade) || 0.005);
  const eOneR = eqBase * (Number(cfg.e_risk_per_trade) || 0.005);
  const startCap = Number(d.capital) || 10000;
  const curve = buildPnlCurve(d.history, startCap, d.pnl, d.pnl_pct, ctx.range);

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
              <div class="ap-eyebrow">${isLive ? "纯策略收益" : "收益曲线"} · ${esc(curve.rangeLabel)}</div>
              <div class="ap-chart-val ${signCls(curve.pnl)}">${fmtSignedUsd(curve.pnl)}<span class="ap-chart-pct">(${fmtPct(curve.pct, 2, true)})</span></div>
            </div>
            <div class="ap-seg" id="lo-range">
              <button type="button" data-r="24h" class="${ctx.range === "24h" ? "active" : ""}">24H</button>
              <button type="button" data-r="7d" class="${ctx.range === "7d" ? "active" : ""}">7D</button>
              <button type="button" data-r="30d" class="${ctx.range === "30d" ? "active" : ""}">30D</button>
              <button type="button" data-r="all" class="${ctx.range === "all" ? "active" : ""}">ALL</button>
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
              <span class="k">A/B/C 风险档位</span>
              <span class="v">${abcPct}</span>
            </div>
            <div class="ap-kv">
              <span class="k">A/B/C 单笔 1R</span>
              <span class="v">${abcUsd}</span>
            </div>
            <div class="ap-kv">
              <span class="k">D 轧空 / E 新币 1R</span>
              <span class="v"><b style="color:var(--purple)">${((cfg.d_risk_per_trade ?? 0.005) * 100).toFixed(1)}% (${fmtUsd(dOneR, 0)})</b> · <b style="color:var(--cyan)">${((cfg.e_risk_per_trade ?? 0.005) * 100).toFixed(1)}% (${fmtUsd(eOneR, 0)})</b></span>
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
              <span class="k">并发槽位 (A-C / D / E)</span>
              <span class="v">${abcOpen}/${cfg.max_total_positions || 5} · <b style="color:var(--purple)">${dOpen}/${cfg.sleeve_d_max_pos || 2}</b> · <b style="color:var(--cyan)">${eOpen}/${cfg.sleeve_e_max_pos || 3}</b></span>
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

        <div class="ap-bento-card" style="gap:10px">
          <div class="ap-hero-top">
            <span class="ap-eyebrow">五策略引擎 V3.7</span>
            <button type="button" id="lo-jump-radar" class="pill ${radarActionable > 0 ? "pos" : radarList.length > 0 ? "warn" : ""}" style="border:none;cursor:pointer">
              ${radarActionable > 0 ? `候选逼近 ${radarActionable}` : radarList.length > 0 ? `0 逼近 · ${radarList.length} 被拦` : "暂无候选"}
            </button>
          </div>
          <div class="ap-sleeve-list">
            <div class="ap-sleeve-row">
              <div class="ap-sleeve-top">
                <span class="ap-sleeve-name">策略 A · 7d 突破</span>
                <span class="pill warn">${slvA.open || 0}/${slvA.max || 3} 仓</span>
              </div>
              <div class="ap-sleeve-meta">
                <span>量比 多${Number(cfg.a_long_vol_mult ?? 2.5).toFixed(1)}/空${Number(cfg.a_vol_mult ?? 1.2).toFixed(1)}x · 阶梯 ${Math.round((cfg.a_tp1_frac ?? 0.75) * 100)}%@${cfg.a_tp1_rr ?? 1.2}/${cfg.a_tp2_rr ?? 1.8}R${cfg.a_sniper_enabled !== false ? (cfg.a_sniper_shadow_only ? " · SNIPER4F[影子]" : " · 空SNIPER4F") : ""} · ${slvA.trades || 0} 笔</span>
                <b class="${signCls(slvA.sum_r)}">${slvA.sum_r >= 0 ? "+" : ""}${fmtNum(slvA.sum_r || 0, 2)}R</b>
              </div>
            </div>
            <div class="ap-sleeve-row">
              <div class="ap-sleeve-top">
                <span class="ap-sleeve-name">策略 B · 高胜率急拉空</span>
                <span class="pill blue">${slvB.open || 0}/${slvB.max || 2} 仓</span>
              </div>
              <div class="ap-sleeve-meta">
                <span>4.5ATR/0.4R · 6h守卫${((cfg.b_btc_surge_guard_pct ?? 0.02) * 100).toFixed(0)}%${(cfg.b_btc_3h_evac_pct ?? 0.025) > 0 ? ` · 3h撤离${((cfg.b_btc_3h_evac_pct ?? 0.025) * 100).toFixed(1)}%` : ""}${cfg.b_cb_mutex_pause !== false ? " · CB互斥" : ""}${(cfg.b_oi_surge_chg6_pct ?? 0.01) > 0 ? ` · OI>${((cfg.b_oi_surge_chg6_pct ?? 0.01) * 100).toFixed(1)}%→${Number(cfg.b_oi_surge_risk_mult ?? 0.5).toFixed(1)}x` : ""} · ${slvB.trades || 0} 笔</span>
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
                <span>≤${Number(cfg.d_max_funding_bp ?? -0.75).toFixed(2)}bp${(cfg.d_min_oi_to_vol24 ?? 0.12) > 0 ? ` · OI/V≥${Number(cfg.d_min_oi_to_vol24 ?? 0.12).toFixed(2)}` : ""} · SL≤${Math.round((cfg.d_max_sl_pct ?? 0.08) * 100)}%${(cfg.d_btc_down_scale ?? 0.5) < 0.999 ? ` · 空头${Number(cfg.d_btc_down_scale ?? 0.5).toFixed(2).replace(/\.?0+$/, "")}x` : ""}${(cfg.d_tp1_rr ?? 1.4) >= 0.3 ? ` · ${Math.round((cfg.d_tp1_frac ?? 0.3) * 100)}%@${Number(cfg.d_tp1_rr ?? 1.4).toFixed(1)}R${(cfg.d_tp2_rr ?? 3.0) > (cfg.d_tp1_rr ?? 1.4) + 0.05 && (cfg.d_tp2_frac ?? 0.3) >= 0.05 ? `+${Math.round((cfg.d_tp2_frac ?? 0.3) * 100)}%@${Number(cfg.d_tp2_rr ?? 3.0).toFixed(1)}R` : ""}` : ""} · EMA${cfg.d_ema_exit_period ?? 18}(≥${cfg.d_ema_min_hold ?? 3}h) · ${slvD.trades || 0} 笔</span>
                <b class="${signCls(slvD.sum_r)}">${slvD.sum_r >= 0 ? "+" : ""}${fmtNum(slvD.sum_r || 0, 2)}R</b>
              </div>
            </div>
            <div class="ap-sleeve-row">
              <div class="ap-sleeve-top">
                <span class="ap-sleeve-name">策略 E · 新币双体制</span>
                <span class="pill cyan">${slvE.open || 0}/${slvE.max ?? cfg.sleeve_e_max_pos ?? 3} 仓</span>
              </div>
              <div class="ap-sleeve-meta">
                <span>${cfg.enabled_e === false ? "已关闭" : `${cfg.e_shadow_only ? "[影子] " : ""}0.5~14d${cfg.e_fc1_enabled !== false ? ` · FC1现货空(${Number(cfg.e_fc1_tp_rr ?? 1.3).toFixed(1)}R)` : ""}${cfg.e_fc2_enabled !== false ? ` · FC2≤${Number(cfg.e_fc2_max_funding_bp ?? -10).toFixed(0)}bp多(${Number(cfg.e_fc2_tp_rr ?? 1.4).toFixed(1)}R)` : ""} · ${cfg.e_max_hold_hours ?? 24}h`} · ${slvE.trades || 0} 笔</span>
                <b class="${signCls(slvE.sum_r)}">${slvE.sum_r >= 0 ? "+" : ""}${fmtNum(slvE.sum_r || 0, 2)}R</b>
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- Row 3: Full-Width Porcelain Activity Card -->
      <section class="ap-card flush" id="lo-activity-card">
        <div class="ap-bar-head">
          <div class="ap-seg" id="pm-subtabs">
            <button type="button" class="${ctx.subTab === "positions" ? "active" : ""}" data-sub="positions">持仓 (${posList.length})</button>
            <button type="button" class="${ctx.subTab === "orders" ? "active" : ""}" data-sub="orders">挂单 (${pendList.length})</button>
            <button type="button" class="${ctx.subTab === "radar" ? "active" : ""}" data-sub="radar">候选 (${radarActionable})</button>
            <button type="button" class="${ctx.subTab === "history" ? "active" : ""}" data-sub="history">历史成交 (${allTrades.length})</button>
            <button type="button" class="${ctx.subTab === "activity" ? "active" : ""}" data-sub="activity">运行日志</button>
          </div>
          <span class="ap-bar-meta">
            净敞口 ${fmtSignedUsd(d.net_notional, 0)} · 更新 ${fmtBj(d.last_update || Date.now()).slice(6)}
          </span>
        </div>
        <div id="pm-subpanel">${renderSubPanel(ctx, posList, pendList, radarList, allTrades, eventsAll)}</div>
      </section>
    </div>
  `;

  // Bind board events
  root.querySelectorAll("#lo-range button").forEach((b) => {
    b.addEventListener("click", () => {
      ctx.setRange(b.dataset.r);
      ctx.renderBoard();
    });
  });
  root.querySelectorAll("#pm-subtabs button").forEach((b) => {
    b.addEventListener("click", () => {
      ctx.setSubTab(b.dataset.sub);
      ctx.renderBoard();
    });
  });
  const jumpToRadar = () => {
    ctx.setSubTab("radar");
    ctx.renderBoard();
    document.getElementById("lo-activity-card")?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  };
  document.getElementById("lo-jump-radar")?.addEventListener("click", jumpToRadar);
  document.getElementById("lo-empty-radar")?.addEventListener("click", jumpToRadar);
  root.querySelectorAll("#lo-trade-filter button").forEach((b) => {
    b.addEventListener("click", () => {
      ctx.setTradeFilter(b.dataset.f);
      ctx.setPgTrades(1);
      ctx.renderBoard();
    });
  });
  bindPager(root, "lo-pg-tr", (p) => { ctx.setPgTrades(p); ctx.renderBoard(); });
  bindPager(root, "lo-pg-ev", (p) => { ctx.setPgEvents(p); ctx.renderBoard(); });

  document.getElementById("bn-retry")?.addEventListener("click", () => ctx.runAction("/api/limitoco/step", {}, "扫描完成"));
  document.getElementById("side-mode-live")?.addEventListener("click", () => ctx.switchMode("live"));
  document.getElementById("side-mode-shadow")?.addEventListener("click", () => ctx.switchMode("shadow"));
  document.getElementById("side-btn-step")?.addEventListener("click", () => ctx.runAction("/api/limitoco/step", {}, "扫描完成"));
  document.getElementById("side-btn-toggle")?.addEventListener("click", () => {
    const next = !d.running;
    ctx.runAction(next ? "/api/limitoco/start" : "/api/limitoco/stop", {}, next ? "引擎已启动" : "引擎已暂停");
  });
  document.getElementById("side-btn-flatten")?.addEventListener("click", ctx.triggerFlatten);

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
        ctx.runAction("/api/limitoco/config", { risk_tier: p.id }, `已切换至 ${p.label}`);
      }
    });
  });

  renderLineChart(document.getElementById("lo-chart"), curve.points, {
    zeroLine: 0,
    formatY: (v) => fmtSignedUsd(v, 0),
    formatTip: (v) => `${curve.rangeLabel}盈亏 ${fmtSignedUsd(v)}`,
  });
}

export function renderMarketsView(ctx) {
  const { root, data: d, collector: col } = ctx;
  const fn = d.funnel || {};
  const uni = d.universe || {};
  const rows = uni.top80_preview || [];
  const wsAgeSec = col?.last_ws_msg_ms ? Math.max(0, Math.floor((Date.now() - col.last_ws_msg_ms) / 1000)) : null;
  const basisAgeSec = col?.last_basis_poll_ms ? Math.max(0, Math.floor((Date.now() - col.last_basis_poll_ms) / 1000)) : null;
  const recentLiqs = (col?.recent_liquidations || []).slice(0, 8);
  const topBasis = (col?.top_basis_extremes || []).slice(0, 6);

  root.innerHTML = `
    ${col ? `
      <div class="ap-card" style="margin-bottom:14px;padding:14px 16px">
        <div class="ap-hero-top" style="margin-bottom:10px;flex-wrap:wrap;gap:8px">
          <div>
            <span class="ap-eyebrow">高频研究数据采集器 · 实时爆仓流 + 期现基差 (${col.poll_interval_secs || 15}s)</span>
            <div class="mono muted" style="font-size:12px;margin-top:2px">
              目录 ${esc(col.data_dir || "—")} · 磁盘 ${fmtNum(col.total_disk_mb || 0, 2)} MB (${(col.files || []).length} 文件 · 自动 gzip 保留 ${col.keep_days || 90} 天)
            </div>
          </div>
          <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">
            <span class="pill ${col.ws_connected ? "pos" : "warn"}">
              WS ${col.ws_connected ? `在线${wsAgeSec != null ? ` · ${wsAgeSec}s前` : ""}` : "重连中"} · 标记 ${col.ws_tracked_marks || 0}
            </span>
            <span class="pill ${basisAgeSec != null && basisAgeSec <= 45 ? "blue" : "warn"}">
              期现配对 ${col.spot_pairs_matched || 0}/${col.perp_books_tracked || 0}${basisAgeSec != null ? ` · ${basisAgeSec}s前` : ""}
            </span>
          </div>
        </div>

        <section class="ap-funnel-strip" style="margin-bottom:${recentLiqs.length || topBasis.length ? "12px" : "0"}">
          <div class="ap-funnel-tile"><span>今日强平笔数</span><strong>${col.liq_events_today || 0} <span class="muted" style="font-size:11px">/ 总${col.liq_events_total || 0}</span></strong></div>
          <div class="ap-funnel-tile"><span>今日多单爆仓</span><strong class="neg">${fmtUsd(col.liq_long_usd_today || 0, 0)}</strong></div>
          <div class="ap-funnel-tile"><span>今日空单爆仓</span><strong class="pos">${fmtUsd(col.liq_short_usd_today || 0, 0)}</strong></div>
          <div class="ap-funnel-tile"><span>今日基差快照行</span><strong>${col.basis_rows_today || 0}</strong></div>
          <div class="ap-funnel-tile"><span>WS 重连次数</span><strong>${col.ws_reconnects || 0}</strong></div>
        </section>

        ${topBasis.length ? `
          <div style="font-size:12px;margin-bottom:${recentLiqs.length ? "10px" : "0"}">
            <span class="muted">实时最大期现基差偏离：</span>
            ${topBasis.map((b) => {
              const bp = b.basis_spot_bps ?? b.basis_index_bps ?? 0;
              return `<span class="mono" style="margin-right:10px"><b>${esc(b.sym.replace("USDT", ""))}</b> <span class="${signCls(bp)}">${bp >= 0 ? "+" : ""}${fmtNum(bp, 1)}bp</span> <span class="muted">(费${b.funding_bp >= 0 ? "+" : ""}${fmtNum(b.funding_bp, 1)}bp)</span></span>`;
            }).join("")}
          </div>
        ` : ""}

        ${recentLiqs.length ? `
          <div class="table-wrap">
            <table class="tbl">
              <thead>
                <tr>
                  <th>时间</th>
                  <th>标的</th>
                  <th>强平类型</th>
                  <th>成交价</th>
                  <th>强平额</th>
                  <th>较现货偏离</th>
                  <th>60s 累计爆仓</th>
                </tr>
              </thead>
              <tbody>
                ${recentLiqs.map((r) => {
                  const isLongLiq = r.pos_side === "LONG_LIQ";
                  const disBp = r.liq_vs_spot_bps ?? r.liq_vs_index_bps;
                  const cas60 = isLongLiq ? r.liq_long_60s_usd : r.liq_short_60s_usd;
                  return `
                    <tr>
                      <td class="mono muted">${esc(fmtBj(r.trade_ts || r.ts))}</td>
                      <td class="mono"><b>${esc(r.sym.replace("USDT", ""))}</b>${r.pit_rank ? ` <span class="muted">#${r.pit_rank}</span>` : ""}</td>
                      <td><span class="pill ${isLongLiq ? "neg" : "pos"}">${isLongLiq ? "多单爆仓" : "空单爆仓"}</span></td>
                      <td class="mono">${fmtPx(r.avg_px || r.px)}</td>
                      <td class="mono"><b>${fmtUsd(r.usd, 0)}</b></td>
                      <td class="mono ${disBp != null ? signCls(disBp) : "muted"}">${disBp != null ? `${disBp >= 0 ? "+" : ""}${fmtNum(disBp, 1)}bp` : "—"}</td>
                      <td class="mono muted">${fmtUsd(cas60 || 0, 0)}</td>
                    </tr>
                  `;
                }).join("")}
              </tbody>
            </table>
          </div>
        ` : `<div class="mono muted" style="font-size:12px">正在实时监听全市场强平流（有强平发生时毫秒级落盘）…</div>`}
      </div>
    ` : ""}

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

  document.getElementById("mk-btn-step")?.addEventListener("click", () => ctx.runAction("/api/limitoco/step", {}, "扫描完成"));
}
