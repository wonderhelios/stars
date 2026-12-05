import { setToken, showToast } from "./core/api.js";
import { createLimitOcoView } from "./views/limitoco.js";
import { createSqueezeView } from "./views/squeeze.js";

const viewEl = document.getElementById("app-view");
const views = {
  limitoco: createLimitOcoView(),
  squeeze: createSqueezeView(),
};

let activeStrat = "limitoco";
let activeTab = "board";

function currentView() {
  return views[activeStrat];
}

function syncNavUI() {
  document.querySelectorAll("#pm-strat-switch [data-strat]").forEach((b) => {
    b.classList.toggle("active", b.dataset.strat === activeStrat);
  });
  document.querySelectorAll("#pm-top-tabs [data-tab]").forEach((b) => {
    b.classList.toggle("active", b.dataset.tab === activeTab);
  });
  document.querySelectorAll("#pm-mobile-nav [data-tab]").forEach((b) => {
    b.classList.toggle("active", b.dataset.tab === activeTab);
  });
  const hash = activeStrat === "limitoco" ? `#${activeTab}` : `#${activeStrat}/${activeTab}`;
  if (location.hash !== hash) {
    history.replaceState(null, "", hash);
  }
}

function setTab(tab) {
  activeTab = tab;
  currentView().setTab(tab);
  syncNavUI();
}

async function setStrategy(strat, tab = "board") {
  if (!views[strat]) return;
  if (strat === activeStrat) {
    setTab(tab);
    return;
  }
  currentView().destroy();
  activeStrat = strat;
  activeTab = tab;
  syncNavUI();
  await currentView().mount(viewEl, activeTab);
}

document.querySelectorAll("#pm-strat-switch [data-strat]").forEach((btn) => {
  btn.addEventListener("click", () => {
    setStrategy(btn.dataset.strat, activeTab).catch((e) => {
      showToast(`切换失败：${e.message}`, "neg");
    });
  });
});

document.querySelectorAll("#pm-top-tabs [data-tab], #pm-mobile-nav [data-tab]").forEach((btn) => {
  btn.addEventListener("click", () => setTab(btn.dataset.tab));
});

// Theme toggle: default Apple Pro OLED Black (#000000), optional Crisp Pure White (#FFFFFF)
const isIOS = /iP(hone|od|ad)/.test(navigator.userAgent)
  || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);

function applyTheme(theme) {
  const isLight = theme === "light";
  const bg = isLight ? "#ffffff" : "#000000";
  if (isLight) {
    document.documentElement.dataset.theme = "light";
  } else {
    delete document.documentElement.dataset.theme;
  }
  document.documentElement.style.backgroundColor = bg;
  if (document.body) document.body.style.backgroundColor = bg;
  const mt = document.getElementById("meta-theme-color");
  if (mt) mt.setAttribute("content", bg);
  const mc = document.getElementById("meta-color-scheme");
  if (mc) mc.setAttribute("content", isLight ? "light" : "dark");
}

applyTheme(localStorage.getItem("stars_theme") || "dark");

document.getElementById("btn-theme")?.addEventListener("click", () => {
  const next = document.documentElement.dataset.theme === "light" ? "dark" : "light";
  localStorage.setItem("stars_theme", next);
  applyTheme(next);
  // iOS Safari (esp. iOS 26 Liquid Glass) locks top status bar & bottom bar tint to initial load;
  // reloading preserves strategy/tab via URL hash and guarantees native chrome matches immediately.
  if (isIOS) {
    location.reload();
    return;
  }
  currentView().refresh().catch(() => {});
});

document.getElementById("btn-refresh")?.addEventListener("click", async () => {
  try {
    await currentView().refresh();
    showToast("已刷新", "info", 1400);
  } catch (e) {
    showToast(`刷新失败：${e.message}`, "neg");
  }
});

document.getElementById("btn-toggle-run")?.addEventListener("click", () => {
  currentView().toggleRun();
});

// Bearer token modal
const authModal = document.getElementById("auth-modal");
const authInput = document.getElementById("auth-token-input");
const authSubmit = document.getElementById("auth-token-submit");

function openAuth() {
  if (!authModal) return;
  authModal.hidden = false;
  setTimeout(() => authInput?.focus(), 40);
}

window.addEventListener("stars:unauthorized", openAuth);

async function submitAuth() {
  const val = (authInput?.value || "").trim();
  if (!val) return;
  setToken(val);
  if (authModal) authModal.hidden = true;
  if (authInput) authInput.value = "";
  try {
    await currentView().refresh();
    showToast("鉴权通过", "pos");
  } catch {
    openAuth();
  }
}

authSubmit?.addEventListener("click", submitAuth);
authInput?.addEventListener("keydown", (e) => {
  if (e.key === "Enter") submitAuth();
});

document.getElementById("pm-brand-home")?.addEventListener("click", (e) => {
  e.preventDefault();
  setStrategy("limitoco", "board").catch(() => {});
});

// Parse initial hash: `#board`, `#markets`, `#settings`, or `#squeeze/board`
const rawHash = location.hash.replace(/^#/, "");
if (rawHash.startsWith("squeeze")) {
  activeStrat = "squeeze";
  const part = rawHash.split("/")[1] || "board";
  activeTab = ["board", "markets", "settings"].includes(part) ? part : "board";
} else {
  activeStrat = "limitoco";
  activeTab = ["board", "markets", "settings"].includes(rawHash) ? rawHash : "board";
}
syncNavUI();
currentView().mount(viewEl, activeTab);

// Auto-poll every 10s when tab visible, and immediately on returning to tab
setInterval(() => {
  if (!document.hidden) currentView().poll().catch(() => {});
}, 10_000);

document.addEventListener("visibilitychange", () => {
  if (!document.hidden) currentView().poll().catch(() => {});
});
