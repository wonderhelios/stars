import { setToken, showToast } from "./core/api.js";
import { createLimitOcoView } from "./views/limitoco.js";

const viewEl = document.getElementById("app-view");
const view = createLimitOcoView();
let activeTab = "board";

function syncNavUI() {
  document.querySelectorAll("#pm-top-tabs [data-tab]").forEach((b) => {
    b.classList.toggle("active", b.dataset.tab === activeTab);
  });
  document.querySelectorAll("#pm-mobile-nav [data-tab]").forEach((b) => {
    b.classList.toggle("active", b.dataset.tab === activeTab);
  });
  const hash = `#${activeTab}`;
  if (location.hash !== hash) {
    history.replaceState(null, "", hash);
  }
}

function setTab(tab) {
  activeTab = tab;
  view.setTab(tab);
  syncNavUI();
}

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
  if (isIOS) {
    location.reload();
    return;
  }
  view.refresh().catch(() => {});
});

document.getElementById("btn-refresh")?.addEventListener("click", async () => {
  try {
    await view.refresh();
    showToast("已刷新", "info", 1400);
  } catch (e) {
    showToast(`刷新失败：${e.message}`, "neg");
  }
});

document.getElementById("btn-toggle-run")?.addEventListener("click", () => {
  view.toggleRun();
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
    await view.refresh();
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
  setTab("board");
});

// Parse initial hash: `#board`, `#markets`, `#settings` (gracefully handle legacy `#squeeze/...`)
const rawHash = location.hash.replace(/^#/, "");
const hashPart = rawHash.includes("/") ? rawHash.split("/")[1] : rawHash;
activeTab = ["board", "markets", "settings"].includes(hashPart) ? hashPart : "board";
syncNavUI();
view.mount(viewEl, activeTab);

// Auto-poll every 10s when tab visible, and immediately on returning to tab
setInterval(() => {
  if (!document.hidden) view.poll().catch(() => {});
}, 10_000);

document.addEventListener("visibilitychange", () => {
  if (!document.hidden) view.poll().catch(() => {});
});
