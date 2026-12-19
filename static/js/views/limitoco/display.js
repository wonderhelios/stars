export const TIER_SHORT = { "smooth": "慢涨", "smooth+": "成长", "rp24": "平价" };

export function sleevePillCls(s) {
  if (s === "A") return "warn";
  if (s === "C") return "pos";
  if (s === "D") return "purple";
  if (s === "E") return "cyan";
  return "blue";
}

export function sleeveAvatarCls(s) {
  if (s === "A") return "a";
  if (s === "C") return "c";
  if (s === "D") return "d";
  if (s === "E") return "e";
  return "b";
}

export function calcTradeSlippage(t) {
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

