import { setToken, showToast } from "./core/api.js";
import { createLimitOcoView } from "./views/limitoco.js";

const viewEl = document.getElementById("app-view");
const app = createLimitOcoView();

function syncTabButtons(activeTab) {
  document.querySelectorAll("#pm-top-tabs [data-tab]").forEach((b) => {
    b.classList.toggle("active", b.dataset.tab === activeTab);
  });
  document.querySelectorAll("#pm-mobile-nav [data-tab]").forEach((b) => {
    b.classList.toggle("active", b.dataset.tab === activeTab);
  });
}

function setTab(tab) {
  app.setTab(tab);
  syncTabButtons(tab);
  if (location.hash !== `#${tab}`) {
    history.replaceState(null, "", `#${tab}`);
  }
}

document.querySelectorAll("#pm-top-tabs [data-tab], #pm-mobile-nav [data-tab]").forEach((btn) => {
  btn.addEventListener("click", () => setTab(btn.dataset.tab));
});

// Theme toggle: default Apple Pro OLED Black (#000000), optional Crisp Pure White (#FFFFFF)
const savedTheme = localStorage.getItem("stars_theme") || "dark";
if (savedTheme === "light") document.documentElement.dataset.theme = "light";

document.getElementById("btn-theme")?.addEventListener("click", () => {
  const isLight = document.documentElement.dataset.theme === "light";
  if (isLight) {
    delete document.documentElement.dataset.theme;
    localStorage.setItem("stars_theme", "dark");
  } else {
    document.documentElement.dataset.theme = "light";
    localStorage.setItem("stars_theme", "light");
  }
  app.refresh().catch(() => {});
});

document.getElementById("btn-refresh")?.addEventListener("click", async () => {
  try {
    await app.refresh();
    showToast("已刷新", "info", 1400);
  } catch (e) {
    showToast(`刷新失败：${e.message}`, "neg");
  }
});

document.getElementById("btn-toggle-run")?.addEventListener("click", () => {
  app.toggleRun();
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
    await app.refresh();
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

// Initialize
const initTab = ["board", "markets", "settings"].includes(location.hash.replace(/^#/, ""))
  ? location.hash.replace(/^#/, "")
  : "board";
syncTabButtons(initTab);
app.mount(viewEl, initTab);

// Auto-poll every 10s when tab visible, and immediately on returning to tab
setInterval(() => {
  if (!document.hidden) app.poll().catch(() => {});
}, 10_000);

document.addEventListener("visibilitychange", () => {
  if (!document.hidden) app.poll().catch(() => {});
});
