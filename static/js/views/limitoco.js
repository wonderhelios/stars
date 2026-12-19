import { apiGet, apiPost, showToast } from "../core/api.js";
import { fmtBj } from "../core/fmt.js";
import { renderBoardView, renderMarketsView } from "./limitoco/board.js";
import { renderSettingsView } from "./limitoco/settings.js";

export function createLimitOcoView() {
  let root = null;
  let data = null;
  let collector = null;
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
    const [limData, colData] = await Promise.all([
      apiGet("/api/limitoco"),
      tab === "markets" ? apiGet("/api/collector").catch(() => collector) : Promise.resolve(collector),
    ]);
    data = limData;
    collector = colData;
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

  function makeCtx() {
    return {
      get root() { return root; },
      get data() { return data; },
      get collector() { return collector; },
      get subTab() { return subTab; },
      get range() { return range; },
      get tradeFilter() { return tradeFilter; },
      get pgTrades() { return pgTrades; },
      get pgEvents() { return pgEvents; },
      get preflightMsg() { return preflightMsg; },
      get preflightOk() { return preflightOk; },
      isBusy: () => busy,
      isTab: (t) => tab === t,
      setBusy: (v) => { busy = v; },
      setSubTab: (v) => { subTab = v; },
      setRange: (v) => { range = v; },
      setTradeFilter: (v) => { tradeFilter = v; },
      setPgTrades: (v) => { pgTrades = v; },
      setPgEvents: (v) => { pgEvents = v; },
      setPreflight: (ok, msg) => { preflightOk = ok; preflightMsg = msg; },
      runAction,
      switchMode,
      triggerFlatten,
      renderBoard: () => renderBoardView(makeCtx()),
      renderSettings: () => renderSettingsView(makeCtx()),
    };
  }

  function render() {
    if (!root || !data) return;
    const ctx = makeCtx();
    if (tab === "board") renderBoardView(ctx);
    else if (tab === "markets") renderMarketsView(ctx);
    else renderSettingsView(ctx);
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
      if (tab === "markets") {
        apiGet("/api/collector")
          .then((c) => {
            collector = c;
            if (tab === "markets") render();
          })
          .catch(() => {});
      }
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
