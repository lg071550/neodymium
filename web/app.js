import init, * as signer from "./pkg/nd_wasm.js";
import { loadReceipt, receiptHtml, bindReceipt, recordSent } from "./receipt.js";
import { sfx, wireButtons } from "./sfx.js";
import { initTvChart } from "./tvchart.js";
import { submitInOrder, postSigned, UnknownSubmission } from "./submission.js";

const NODE = (() => {
  const q = new URLSearchParams(location.search).get("node");
  return q && /^https?:\/\/(127\.0\.0\.1|localhost)(:\d+)?$/.test(q) ? q : window.ND.node;
})();
const FRONTEND = window.ND.frontend;
const hex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
const $ = (id) => document.getElementById(id);
const root = document.documentElement;

const START_USD = 1_000;
const state = {
  seed: null, account: null, nonce: 0, markets: {}, selected: 1,
  side: "buy", type: "limit", tif: "gtc", ro: false, po: false, tpsl: false, retail: true, pct: 0, unit: "base", autoSize: false, edit: null, pk: null,
  acct: null, seenFills: new Set(), ticketReady: false,
};

let M = null;
const clock = () => new Date().toTimeString().slice(0, 8);
const ui = {
  log(s) { if (M) M.ccall("ui_log", null, ["string"], [`${clock()}  ${s}`]); else console.log(s); },
  status(s) { if (M) M.ccall("ui_status", null, ["string"], [s]); },
};

const TOAST_ICONS = {
  success: '<path d="M2.6 6.3l2.2 2.2 4.6-5"/>',
  error: '<path d="M3.5 3.5l5 5M8.5 3.5l-5 5"/>',
  warn: '<path d="M6 2.8v4"/><path d="M6 9.1v.1"/>',
  info: '<path d="M6 5.4v3.8"/><path d="M6 2.9v.1"/>',
  pending: '<path d="M6 1.8a4.2 4.2 0 1 1-4.2 4.2"/>',
};
const toasts = new Map();
let toastSeq = 0;
const reducedMotion = () => matchMedia("(prefers-reduced-motion: reduce)").matches;

function toast({ key, type = "info", title, body = "", ms, sound } = {}) {
  ms ??= type === "error" ? 8000 : type === "pending" ? 8000 : 5000;
  key ??= "t" + (++toastSeq);
  let t = toasts.get(key);
  const box = $("toasts");
  if (!t || t.out) {
    if (t?.out) t.el.remove();
    const el = document.createElement("div");
    el.className = "toast";
    el.innerHTML = `<div class="ic" aria-hidden="true"><svg viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"></svg></div>
      <div class="tx"><b></b><span></span></div>
      <button type="button" class="x" data-sfx="none" aria-label="Dismiss notification"><svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"><path d="M2.5 2.5l7 7M9.5 2.5l-7 7"/></svg></button>
      <i class="life" aria-hidden="true"></i>`;
    t = { el, key, born: ++toastSeq };
    toasts.set(key, t);
    el.querySelector(".x").onclick = () => dismissToast(key);
    el.addEventListener("mouseenter", () => holdStack(true));
    el.addEventListener("mouseleave", () => holdStack(false));
    el.addEventListener("focusin", () => holdStack(true));
    el.addEventListener("focusout", () => holdStack(false));
    el.classList.add("enter");
    box.prepend(el);
    const live = [...toasts.values()].filter((x) => !x.out);
    if (live.length > 4) dismissToast(live[0].key);
    requestAnimationFrame(() => requestAnimationFrame(() => { el.classList.remove("enter"); }));
  } else if (t.title !== title || t.type !== type) {
    t.el.classList.remove("bump"); void t.el.offsetWidth; t.el.classList.add("bump");
    t.born = ++toastSeq;
    box.prepend(t.el);
  }
  const el = t.el;
  if (t.type !== type) {
    el.dataset.type = type;
    el.querySelector(".ic svg").innerHTML = TOAST_ICONS[type] || TOAST_ICONS.info;
    el.setAttribute("role", type === "error" ? "alert" : "status");
    el.setAttribute("aria-live", type === "error" ? "assertive" : "polite");
  }
  if (sound && (t.title !== title || t.type !== type || t.body !== body)) sfx(sound);
  t.type = type; t.title = title; t.body = body;
  el.querySelector(".tx b").textContent = title;
  el.querySelector(".tx span").innerHTML = body;
  el.querySelector(".tx span").hidden = !body;
  clearTimeout(t.timer);
  t.ms = ms; t.left = ms;
  const life = el.querySelector(".life");
  life.style.animation = "none";
  life.hidden = !ms;
  t.paused = false;
  if (ms) {
    void life.offsetWidth;
    life.style.animation = `life ${ms}ms linear forwards`;
    t.since = performance.now();
    t.timer = setTimeout(() => dismissToast(key), ms);
    if (stackHeld) pauseToast(t, true);
  }
  layoutToasts();
  return key;
}

let stackHeld = false, stackLeaveT = 0;
function layoutToasts() {
  const live = [...toasts.values()].filter((x) => !x.out).sort((a, b) => b.born - a.born);
  live[0]?.el.classList.remove("tuck");
  const frontH = live[0] ? live[0].el.scrollHeight : 0;
  let y = 0;
  live.forEach((t, i) => {
    const el = t.el, s = el.style;
    el.style.zIndex = String(100 - i);
    if (stackHeld) {
      el.classList.remove("tuck");
      s.setProperty("--y", y + "px"); s.setProperty("--s", "1"); s.setProperty("--o", "1");
      y += el.offsetHeight + 8;
    } else {
      el.classList.toggle("tuck", i > 0);
      s.setProperty("--h", frontH + "px");
      s.setProperty("--y", i * 8 + "px"); s.setProperty("--s", String(1 - i * 0.05)); s.setProperty("--o", i > 2 ? "0" : "1");
    }
  });
  $("toasts").style.height = (stackHeld ? Math.max(0, y - 8) : frontH + Math.min(2, live.length - 1) * 8) + "px";
}
function holdStack(on) {
  clearTimeout(stackLeaveT);
  if (!on) { stackLeaveT = setTimeout(() => holdStack("release"), 160); return; }
  const held = on !== "release";
  if (held === stackHeld) return;
  stackHeld = held;
  for (const t of toasts.values()) pauseToast(t, held);
  layoutToasts();
}

function pauseToast(t, on) {
  if (!t.ms || t.out) return;
  const life = t.el.querySelector(".life");
  if (on && !t.paused) {
    t.paused = true;
    clearTimeout(t.timer);
    t.left = Math.max(0, t.left - (performance.now() - (t.since ?? performance.now())));
    life.style.animationPlayState = "paused";
  } else if (!on && t.paused) {
    t.paused = false;
    t.since = performance.now();
    life.style.animationPlayState = "running";
    t.timer = setTimeout(() => dismissToast(t.key), Math.max(600, t.left));
  }
}

function dismissToast(key) {
  const t = toasts.get(key);
  if (!t || t.out) return;
  t.out = true;
  clearTimeout(t.timer);
  const el = t.el;
  toasts.delete(key);
  el.classList.add("out");
  if (!toasts.size) { clearTimeout(stackLeaveT); stackHeld = false; }
  layoutToasts();
  setTimeout(() => el.remove(), reducedMotion() ? 0 : 260);
}
window.ndToast = toast;

const REASONS = {
  InsufficientMargin: "Not enough free margin for this order.",
  PostOnlyWouldCross: "A post-only order would have crossed the book.",
  ReduceOnlyWouldIncrease: "Reduce-only would increase the position.",
  InvalidReduceOnly: "Reduce-only needs a position on the other side.",
  OutsidePriceBand: "Price is too far from the mark.",
  StaleNonce: "Out of step with the node. Try again.",
  MarketStale: "No fresh mark price for this market right now.",
  OpenInterestCap: "Open interest cap reached: only reducing is allowed.",
  PositionLimit: "Above the per-account position limit.",
  TooManyOpenOrders: "Too many open orders.",
  TooManyTriggers: "Too many stop / take-profit orders.",
  ZeroQty: "Size is too small.",
  ZeroPrice: "Price must be above zero.",
  Liquidating: "The account is being liquidated: it may only reduce.",
  InvalidTrigger: "Trigger price is on the wrong side of the mark.",
  InvalidMarketOrder: "This market order is not valid.",
  NothingWithdrawable: "Nothing withdrawable: all margin is in use.",
  DevDisabled: "Test transfers are disabled on this node.",
  UnknownOrder: "That order no longer exists.",
  FokUnfilled: "Fill-or-kill could not fill in full.",
  IocRemainder: "No liquidity within the price cap.",
  MarginLimit: "Stopped where further fills would break your margin.",
  Evicted: "Your ladder was replaced by one quoting more depth near the mark.",
  MakerMargin: "Removed instead of filled: the mark had moved through it and the fill would have left the account below zero.",
  TooManyVaults: "This owner already runs the most vaults allowed.",
  PublicVaultsDisabled: "Strategy vaults are off on this exchange until settlement proofs cover them.",
  SelfTradePrevention: "Would have traded with your own order.",
  DeadMan: "Cancel-on-disconnect fired.",
  Liquidation: "Cancelled by the liquidation.",
  Expired: "Expired during a sequencer outage.",
};
const human = (r) => String(r || "").split(/,\s*/).filter(Boolean).map((x) => REASONS[x] || x.replace(/([a-z])([A-Z])/g, "$1 $2")).join(" ");

function btnState(btn, st) {
  clearTimeout(btn._st);
  btn.classList.remove("busy", "done", "shake");
  if (st === "busy" || st === "done") btn.classList.add(st);
  if (st === "done") btn._st = setTimeout(() => btn.classList.remove("done"), 950);
  if (st === "err") { void btn.offsetWidth; btn.classList.add("shake"); btn._st = setTimeout(() => btn.classList.remove("shake"), 360); }
}

function loadRenderer() {
  return new Promise((resolve) => {
    window.Module = {
      canvas: $("canvas"),
      onRuntimeInitialized() {
        M = window.Module;

        for (const k of Object.keys(M)) {
          if (!k.startsWith("_ui_") || k === "_ui_wake" || typeof M[k] !== "function") continue;
          const f = M[k];
          M[k] = (...a) => { M._ui_wake(); return f(...a); };
        }
        loadIcons();
        resolve();
      },
      print: (t) => console.log(t), printErr: (t) => console.warn(t),
    };
    const s = document.createElement("script");
    s.src = "build/ui.js";
    document.body.appendChild(s);
  });
}

async function loadIcons() {
  if (!M || !M._ui_icon_begin) return;
  try {
    const m = await (await fetch("icons/manifest.json")).json();
    const img = new Image();
    img.src = "icons/atlas.png";
    await img.decode();
    const c = document.createElement("canvas");
    c.width = img.naturalWidth; c.height = img.naturalHeight;
    const g = c.getContext("2d", { willReadFrequently: true });
    g.drawImage(img, 0, 0);
    const px = g.getImageData(0, 0, c.width, c.height).data, row = c.width * 4;
    M.ccall("ui_icon_begin", null, ["number", "number", "number", "number", "number", "string"], [c.width, c.height, m.cell, m.image, m.columns, m.icons.join(",")]);
    const step = Math.max(1, Math.floor(16384 / row));
    for (let y = 0; y < c.height; y += step) {
      const part = px.subarray(y * row, Math.min(c.height, y + step) * row);
      M.ccall("ui_icon_rows", null, ["number", "array", "number"], [y, part, part.length]);
    }
    M._ui_icon_end();
  } catch (e) { console.warn("market icons unavailable:", e); }
}

const PREF_KEY = "nd.ui";
const DEFAULTS = { theme: "neodymium", pair: "theme", radius: "crisp", density: "regular", ticket: "right", sound: "on", glow: "on", backdrop: "live", chart: "tradingview", volume: "60" };

const THEMES = [["neodymium", "Neodymium", "Nd", 60], ["cobalt", "Cobalt", "Co", 27], ["terbium", "Terbium", "Tb", 65],
                ["cerium", "Cerium", "Ce", 58], ["nickel", "Nickel", "Ni", 28], ["daylight", "Lanthanum", "La", 57]];
const RADIUS = { sharp: 0.25, crisp: 0.5, soft: 0.8, round: 0.8 };
const DENSITY = { compact: [19, 34], regular: [22, 38], roomy: [25, 44] };
const SLOTS = ["--bg", "--panel", "--raised", "--hover", "--line", "--ink", "--dim", "--accent", "--on-accent", "--buy", "--on-buy", "--sell", "--on-sell", "--warn", "--fx1", "--fx2"];

let prefs = { ...DEFAULTS };
try {
  const saved = JSON.parse(localStorage.getItem(PREF_KEY) || "{}");
  if (saved.theme === "aubergine") saved.theme = "terminal";

  if (saved.pv !== 4) { saved.theme = "neodymium"; saved.pair = "theme"; saved.pv = 4; }
  if (!THEMES.some((t) => t[0] === saved.theme)) saved.theme = "neodymium";
  if (saved.backdrop === "on") saved.backdrop = "live";
  if (saved.radius === "round") saved.radius = "soft";
  prefs = { ...DEFAULTS, ...saved };
} catch (e) {}

function pushTheme() {
  if (!M || !M._ui_color) return;
  const cs = getComputedStyle(root);
  SLOTS.forEach((name, i) => {
    const v = cs.getPropertyValue(name).trim();
    if (/^#[0-9a-f]{6}$/i.test(v)) M._ui_color(i, parseInt(v.slice(1), 16));
  });
  const [row, trow] = DENSITY[prefs.density] || DENSITY.regular;
  M._ui_style(RADIUS[prefs.radius] ?? 1, row, trow, prefs.theme === "daylight" ? 1 : 0);
  M._ui_glow?.(prefs.glow === "off" ? 0 : 1);
  M._ui_backdrop?.(prefs.backdrop === "off" ? 0 : prefs.backdrop === "still" ? 2 : 1);
  M._ui_chart_engine?.(prefs.chart === "builtin" ? 0 : 1);
  window.ndTv?.theme();

  root.style.setProperty("--glass", prefs.backdrop === "off" ? "100%" : prefs.theme === "daylight" ? "84%" : "78%");
  if (M._ui_motion) {
    const mq = window.matchMedia && matchMedia("(prefers-reduced-motion: reduce)");
    M._ui_motion(mq && mq.matches ? 0 : 1);
    if (mq && !pushTheme.motionWatch) { pushTheme.motionWatch = true; mq.addEventListener("change", () => M._ui_motion(mq.matches ? 0 : 1)); }
  }
}

function pushLayout() {
  if (!M || !M._ui_layout) return;
  const side = $("side"), tr = $("topright");
  M._ui_layout(side ? Math.round(side.getBoundingClientRect().left) : 0, side ? side.offsetWidth : 0, tr ? tr.offsetWidth : 0);

  if (M._ui_slab) {
    let n = 0;
    for (const el of [$("ticket"), $("account")]) {
      if (!el || !el.offsetWidth) continue;
      const b = el.getBoundingClientRect();
      M._ui_slab(n++, b.left, b.top, b.width, b.height, parseFloat(getComputedStyle(el).borderTopLeftRadius) || 0);
    }
    M._ui_slabs(n);
  }
}

window.ndSplashReady = () => {
  root.classList.add("ui-ready");
  const el = $("loading");
  if (el) el.classList.add("done");
  pushLayout();
};

window.ndGpuError = (msg) => {
  const lost = /device lost/i.test(String(msg || ""));
  if (lost && root.classList.contains("ui-ready")) {
    if (!sessionStorage.getItem("nd.gpu.recovered")) {
      sessionStorage.setItem("nd.gpu.recovered", "1");
      location.reload();
      return;
    }
  }
  const el = $("loading"), m = $("ld-msg"), b = $("ld-bar"), r = $("ld-retry");
  if (el) { el.classList.remove("done"); el.style.display = "flex"; }
  if (b) b.hidden = true;
  if (m) { m.textContent = lost ? "Graphics context was reset while inactive." : "Renderer failed to start: " + msg; m.style.color = "var(--sell)"; }
  if (r) r.hidden = false;
};

setTimeout(() => {
  if (root.classList.contains("ui-ready")) sessionStorage.removeItem("nd.gpu.recovered");
}, 4000);

function applyPrefs() {
  for (const k of Object.keys(DEFAULTS)) root.dataset[k] = prefs[k];
  for (const b of document.querySelectorAll(".th-card")) { b.classList.toggle("on", b.dataset.v === prefs.theme); b.setAttribute("aria-pressed", String(b.dataset.v === prefs.theme)); }
  { const t = THEMES.find((t) => t[0] === prefs.theme) || THEMES[0]; $("theme-name").textContent = t[1]; $("theme-sym").textContent = t[2]; }
  for (const seg of document.querySelectorAll("#customize [data-pref], #theme-pop [data-pref]")) {
    for (const b of seg.children) b.classList.toggle("on", b.dataset.v === prefs[seg.dataset.pref]);
  }
  if (document.activeElement !== $("vol")) { $("vol").value = prefs.volume; }
  rangeFill($("vol"));
  try { localStorage.setItem(PREF_KEY, JSON.stringify(prefs)); } catch (e) {  }
  pushTheme();
  syncThumbs();
  requestAnimationFrame(pushLayout);
}

function setPref(k, v) { prefs[k] = v; applyPrefs(); }

function toggleCustomize(open) {
  const el = $("customize");
  const show = open ?? el.hidden;
  if (show === el.hidden) sfx(show ? "open" : "close");
  el.hidden = !show;
  if (show) syncThumbs(true);
  $("customize-btn").setAttribute("aria-expanded", String(show));
}

function loadSeed() {
  let s = localStorage.getItem("nd.seed");
  if (!s) {
    const b = new Uint8Array(32);
    crypto.getRandomValues(b);
    s = hex(b);
    localStorage.setItem("nd.seed", s);
  }
  return new Uint8Array(s.match(/../g).map((h) => parseInt(h, 16)));
}

async function api(path, opts) {
  const r = await fetch(NODE + path, opts);
  if (!r.ok) throw new Error(`${path}: ${r.status} ${await r.text()}`);
  return r.json();
}

async function ensureAccount() {
  state.seed = loadSeed();
  const pk = hex(signer.pubkey(state.seed));
  let acct = localStorage.getItem("nd.account." + pk);
  if (acct !== null) {

    const res = await fetch(`${NODE}/v1/account/${acct}`);
    if (res.status === 404) acct = null;
    else {
      if (!res.ok) throw new Error(`Account lookup failed (${res.status})`);
      const a = await res.json();
      if (a.error || !(a.keys || []).includes(pk)) acct = null;
    }
  }
  if (acct === null) {
    const r = await api("/v1/dev/account", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ pubkey: pk }) });
    const ev = r.events.find((e) => e.type === "AccountCreated");
    acct = String(ev.account);
    localStorage.setItem("nd.account." + pk, acct);
    state.account = Number(acct);
    await deposit(START_USD);
    ui.log(`account ${acct} created, $${fmt(START_USD, 0)} test USDC deposited`);
  }
  state.account = Number(acct);
  const a = await api(`/v1/account/${acct}`);
  state.nonce = a.nonces[0];
  state.pk = pk;
  $("faucet").disabled = false;
  $("acct-name").textContent = $("menu-name").textContent = `Account #${acct}`;
  $("acct-key").textContent = `${pk.slice(0, 4)}…${pk.slice(-4)}`;
  $("menu-key").textContent = "ed25519:" + pk;
}

async function deposit(usd) {
  if (state.account === null) return;
  await api("/v1/dev/credit", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ account: state.account, amount: Math.round(usd * 1e6) }) });
}

function send(actions, retail, label, standardOk = false) {
  return submitInOrder(NODE, state.account, (nonce, signal) =>
    submitSigned(actions, retail, label, standardOk, nonce, signal));
}

async function submitSigned(actions, retail, label, standardOk, nonce, signal) {
  const signedAt = Date.now();
  let tx = signer.sign_tx(state.seed, state.account, 0, nonce, JSON.stringify(actions));
  let standard = null;
  if (retail) {
    const r = await fetch(FRONTEND + "/cosign", { method: "POST", body: tx, signal });
    if (r.ok) {
      const c = await r.json();
      tx = signer.with_frontend(tx, c.key, c.sig);
    } else {
      const why = await r.text();
      if (!standardOk || r.status >= 500) throw new Error("front end refused: " + why);
      standard = why;
    }
  }
  const t0 = performance.now();
  signal.throwIfAborted();
  const res = await postSigned(NODE, tx);
  state.lastSent = Date.now();
  const elapsed = performance.now() - t0;
  if (M && M._ui_ack) M._ui_ack(elapsed);
  if (label && res.seq) recordSent(res.seq, signedAt, elapsed, label);
  const ms = elapsed.toFixed(1);
  state.nonce = Number(nonce);
  return { res, ms, standard };
}

let retailLimits = null;
fetch(FRONTEND + "/cosign").then((r) => (r.ok ? r.json() : null)).then((v) => { retailLimits = v; }, () => {});
function overRetailCap(m, lots, ticks) {
  if (!retailLimits || !m || !(lots > 0)) return false;
  return lots > retailLimits.max_lots || lots * perLotUsd(m, Math.max(ticks || 0, m.mark || 0)) > retailLimits.max_notional_usd;
}

const mk = () => state.markets[state.selected];
const coin = (m) => m.symbol.split("-")[0];
const decimals = (step) => (step >= 1 ? 0 : Math.min(8, Math.ceil(-Math.log10(step) - 1e-9)));
const num = (el) => parseFloat(String(el.value).replace(/,/g, ""));
const fmt = (v, d) => v.toLocaleString("en-US", { minimumFractionDigits: d, maximumFractionDigits: d });
const usd = (v) => (v < 0 ? "-$" : "$") + fmt(Math.abs(v), 2);
const px = (m, ticks) => fmt(ticks * m.tick_usd, decimals(m.tick_usd));
const bestBid = (m) => m.bids[0]?.[0] ?? m.mark;
const bestAsk = (m) => m.asks[0]?.[0] ?? m.mark;
const isTrigger = () => state.type === "stop" || state.type === "tp";
const reduceOnly = () => isTrigger() || state.ro;
const SLIP_BPS = 50;
const perLotUsd = (m, ticks) => ticks * m.quote_per_tick_lot / 1e6;

function sweepLimit(m, side, bps, ref) {
  ref ??= side === "buy" ? bestAsk(m) : bestBid(m);
  return side === "buy" ? Math.ceil(ref * (1 + bps / 10_000)) : Math.max(1, Math.floor(ref * (1 - bps / 10_000)));
}

function refTicks(m) {
  if (state.type === "limit") { const p = num($("price")) / m.tick_usd; if (p > 0) return p; }
  if (isTrigger()) { const p = num($("trig")) / m.tick_usd; if (p > 0) return p; }
  return state.side === "buy" ? bestAsk(m) : bestBid(m);
}

function availableUsd() {
  const a = state.acct;
  if (!a) return 0;
  const v = a.available_margin !== undefined ? Number(a.available_margin) : Number(a.equity) - Number(a.initial_margin);
  return Math.max(0, v / 1e6);
}

function tierFor(m, notional) {
  const tiers = m.margin_tiers || [];
  return tiers.find((t) => notional <= t.max_notional_usd) || tiers[tiers.length - 1] || null;
}
const imRate = (m, notional) => { const t = tierFor(m, notional); return t ? t.im_bps / 10_000 : 1 / (m.max_leverage || 1); };

function imUsd(m, notional, lev) {
  const tiers = m.margin_tiers || [];
  const t = tiers.find((x) => notional <= x.max_notional_usd) || tiers[tiers.length - 1];
  const rate = t ? t.im_bps / 10_000 : 1 / (m.max_leverage || 1);
  return notional * Math.max(rate, lev ? 1 / lev : 0);
}

const SIZE_MARK_DRIFT = 0.003;
const SIZE_BUDGET = 0.995;

function exposureIn(m) {
  const a = state.acct;
  const pos = (a?.positions || []).find((p) => p.market === m.id)?.size || 0;
  let bids = 0, asks = 0, eb = 0, ea = 0;
  for (const o of a?.orders || []) {
    if (o.market !== m.id) continue;
    const edited = state.edit && o.order_id === state.edit.order_id;
    if (o.side === "buy") { bids += o.remaining; if (edited) eb += o.remaining; }
    else { asks += o.remaining; if (edited) ea += o.remaining; }
  }
  const worst = (b, s) => Math.max(Math.abs(pos + b), Math.abs(pos - s));
  const before = worst(bids, asks);
  const after = (side, q) => side === "buy" ? worst(bids - eb + q, asks - ea) : worst(bids - eb, asks - ea + q);
  return { pos, bids, asks, before, after };
}

const ISO_BUFFER = 0.003;

function isoTopUp(m) {
  const lv = levFor(m);
  if (lv.mode !== "isolated" || !lv.fromNode) return null;
  const p = (state.acct?.positions || []).find((x) => x.market === m.id && x.size !== 0);
  if (!p || !(m.mark > 0)) return null;
  const L = Number(p.leverage) || lv.lev;
  const notional = Math.abs(p.size) * m.mark * m.quote_per_tick_lot / 1e6;
  const eq = (Number(p.margin || 0) + Number(p.unrealized_pnl || 0) + Number(p.pending_funding || 0)) / 1e6;
  const im = imUsd(m, notional, L);
  if (eq - notional * ISO_BUFFER / 3 >= im) return null;
  const L2 = Math.max(1, Math.min(L, Math.floor(1 / (1 / L + ISO_BUFFER))));
  const need = Math.max(0, imUsd(m, notional, L2) - eq);
  const act = (lev) => ({ type: "set_leverage", market: m.id, leverage: lev, isolated: true });
  return { eq, im, need, actions: L2 < L ? [act(L2), act(L)] : [act(L)] };
}

function maxOrderLots(m) {
  const a = state.acct;
  if (!a) return 0;
  const unit = (m.mark || 0) * (1 + SIZE_MARK_DRIFT) * m.quote_per_tick_lot / 1e6;
  if (!(unit > 0)) return 0;
  const lev = levFor(m).lev;
  const { pos, bids, asks, before, after } = exposureIn(m);
  const buy = state.side === "buy";
  if (reduceOnly()) return (buy ? pos < 0 : pos > 0) ? Math.abs(pos) : 0;
  const imBefore = imUsd(m, before * unit, lev);
  const budget = availableUsd() * SIZE_BUDGET - (isoTopUp(m)?.need || 0);
  const ok = (q) => {
    const w = after(state.side, q);
    return w <= before || imUsd(m, w * unit, lev) - imBefore <= budget;
  };
  const minRate = Math.min(...(m.margin_tiers || []).map((t) => Math.max(t.im_bps / 10_000, 1 / lev)), 1 / lev);
  let lo = 0, hi = Math.ceil(Math.max(0, budget) / (unit * minRate)) + Math.abs(pos) + bids + asks + 1;
  if (!ok(1)) return 0;
  while (lo < hi) { const mid = Math.ceil((lo + hi) / 2); if (ok(mid)) lo = mid; else hi = mid - 1; }
  return lo;
}

function sizeLots(m) {
  const v = num($("size"));
  if (!(v > 0)) return 0;
  if (state.unit === "usd") { const pl = perLotUsd(m, refTicks(m)); return pl > 0 ? Math.floor(v / pl) : 0; }
  return Math.round(v / m.lot_size);
}
function setSizeLots(m, lots) {
  $("size").value = state.unit === "usd" ? fmt(lots * perLotUsd(m, refTicks(m)), 2) : fmt(lots * m.lot_size, decimals(m.lot_size));
}

function ticketActions() {
  const m = mk();
  const lots = sizeLots(m);
  if (!(lots > 0)) throw new Error("Enter a size.");
  const ex = exposureIn(m);
  if (isTrigger() && lots > maxOrderLots(m)) {
    throw new Error("Stops and take-profit orders must reduce an existing position. Check the side and size.");
  }
  const top = !reduceOnly() && ex.after(state.side, lots) > ex.before ? isoTopUp(m) : null;
  if (top && top.need > availableUsd()) {
    throw new Error(`Adding to this isolated position first needs ${usd(top.need)} moved into its margin, and only ${usd(availableUsd())} is free.`);
  }
  const o = { market: m.id, side: state.side, qty: lots, reduce_only: reduceOnly(), kind: "limit" };
  if (state.type === "market") {
    Object.assign(o, { type: "place", tif: "ioc", price: sweepLimit(m, state.side, SLIP_BPS, m.mark) });
  } else if (state.type === "limit") {
    const p = Math.round(num($("price")) / m.tick_usd);
    if (!(p > 0)) throw new Error("Enter a price.");
    Object.assign(o, { type: "place", tif: state.po ? "post" : state.tif, price: p });
  } else {
    const t = Math.round(num($("trig")) / m.tick_usd);
    if (!(t > 0)) throw new Error("Enter a trigger price.");
    const above = (state.type === "stop") === (state.side === "buy");
    Object.assign(o, { type: "trigger", tif: "ioc", trigger_price: t, above, price: sweepLimit(m, state.side, SLIP_BPS, t) });
  }
  return { m, lots, order: o, prep: top ? top.actions : null };
}

function bracketActions(m, lots) {
  if (!state.tpsl) return [];
  const exit = state.side === "buy" ? "sell" : "buy";
  const out = [];
  for (const [id, takeProfit] of [["tp", true], ["sl", false]]) {
    const t = Math.round(num($(id)) / m.tick_usd);
    if (!(t > 0)) continue;
    const above = takeProfit === (state.side === "buy");
    out.push({ type: "trigger", market: m.id, side: exit, qty: lots, kind: "limit", tif: "ioc", reduce_only: true, trigger_price: t, above, price: sweepLimit(m, exit, SLIP_BPS, t) });
  }
  return out;
}

function ticketLabel() {
  if (state.type === "market") return "Market order";
  if (state.type === "stop") return "Stop order";
  if (state.type === "tp") return "Take-profit order";
  return state.po ? "Post-only limit order" : state.tif === "gtc" ? "Limit order" : state.tif.toUpperCase() + " limit order";
}

function clearEdit() { state.edit = null; $("edit-bar").classList.remove("open"); }

function ticketMsg(s) { $("msg").textContent = s || ""; $("msg").classList.toggle("bad", !!s); }

async function submit() {
  const btn = $("submit");
  if (btn.classList.contains("busy")) return;
  ticketMsg("");
  let built;
  try { built = ticketActions(); }
  catch (e) { ticketMsg(e.message); btnState(btn, "err"); sfx("error"); return; }
  const { m, lots, order, prep } = built;
  btn.disabled = true;
  btnState(btn, "busy");
  if (prep) {
    try { await send(prep, false); }
    catch (e) {
      btn.disabled = false;
      ticketMsg("Could not top up the isolated margin: " + human(e.message));
      btnState(btn, "err"); sfx("error");
      return;
    }
  }
  let retail = state.retail && order.type === "place" && order.tif !== "post" && !overRetailCap(m, lots, order.price);
  const qty = fmt(lots * m.lot_size, decimals(m.lot_size));
  const what = `${state.side} ${qty} ${coin(m)} ${state.type === "market" ? "at market" : state.type === "limit" ? "@ " + $("price").value : (state.type === "stop" ? "stop @ " : "take profit @ ") + $("trig").value}`;
  const meta = { mine: true, market: m.id, side: state.side, qty: lots, price: order.price, type: state.type, trigger: order.trigger_price,
    restable: order.type === "place" && (order.tif === "gtc" || order.tif === "post") };
  try {
    let sent, index = 0;
    if (state.edit) {
      const cancel = { type: "cancel", market: state.edit.market, order_id: state.edit.order_id };
      const old = state.edit.order_id;
      ord(old).quiet = true;
      if (retail) { await send([cancel], false); sent = await send([order], true, ticketLabel(), true); }
      else { sent = await send([cancel, order], false, ticketLabel()); index = 1; }
      clearEdit();
      meta.replaced = true;
      ui.log(`order ${old} replaced`);
    } else {
      sent = await send([order], retail, ticketLabel(), true);
    }
    const { res, ms } = sent;
    if (sent.standard) {
      retail = false;
      toast({ key: "std" + res.seq, type: "info", title: "Sent as a Standard order", body: `${esc(human(sent.standard))}. 100 ms taker delay, no retail-only quotes.`, sound: "notify" });
    }
    const parked = res.events.find((e) => e.type === "TxParked");
    const o = ord(res.seq * 64 + index);
    Object.assign(o, meta, { parked: !!parked, ms, delay: retail ? 200 : 100 });
    for (const e of res.events) trackEvent(e, true);
    if (o.accepted && o.status === "sent" && o.restable) o.status = "rested";
    renderOrder(o);
    ui.log(`${what}${retail ? " (retail)" : ""}: accepted in ${ms} ms`);
    btnState(btn, "done");
    const bracket = bracketActions(m, lots);
    if (bracket.length) {
      try {
        await send(bracket, false);
        ui.log(`take profit / stop loss set for ${coin(m)}`);
        toast({ key: "tpsl" + res.seq, type: "success", title: "TP / SL set", body: bracket.map((b) => `${b.above === (state.side === "buy") ? "TP" : "SL"} <em>${esc(px(m, b.trigger_price))}</em>`).join(" · ") + ` · ${esc(qty)} ${esc(coin(m))}`, sound: "place" });
      } catch (e) {
        toast({ type: "error", title: "TP / SL not set", body: esc(human(e.message)), sound: "reject" });
      }
    }
  } catch (e) {
    const local = /front end refused|Failed to fetch|NetworkError|Account lookup failed/.test(e.message) || e.name === "TimeoutError";
    const title = e instanceof UnknownSubmission ? "Order status unknown" : local ? "Order not sent" : "Order rejected";
    ui.log(title + " · " + e.message);
    btnState(btn, "err");
    toast({ type: "error", title, body: esc(local ? (/fetch|Network/.test(e.message) ? "Cannot reach the node." : e.message) : human(e.message)), sound: "reject" });
  } finally {
    btn.disabled = false;
    if (btn.classList.contains("busy")) btnState(btn, "");
  }
}

const orders = new Map();
function ord(id) {
  let o = orders.get(id);
  if (!o) {
    o = { id, filled: 0, quote: 0, status: "sent", mine: false };
    orders.set(id, o);
    if (orders.size > 400) orders.delete(orders.keys().next().value);
  }
  return o;
}
let massCancel = { n: 0, at: 0 };

function trackEvent(e, fromReply = false) {
  const me = state.account;
  switch (e.type) {
    case "OrderAccepted": {
      if (e.account !== me) return null;
      const o = ord(e.order_id);
      Object.assign(o, { market: e.market, side: e.side, qty: e.qty, price: e.price, accepted: true });
      if (o.status === "sent" && o.restable) o.status = "rested";
      return o;
    }
    case "OrderRested": {
      const o = orders.get(e.order_id);
      if (!o) return null;
      o.status = "rested"; o.remaining = e.remaining;
      return o;
    }
    case "OrderCancelled": {
      if (e.account !== me) return null;
      const o = ord(e.order_id);
      o.market ??= e.market;
      o.status = "cancelled"; o.reason = e.reason; o.remaining = e.remaining;
      return o;
    }
    case "OrderRejected": {
      if (e.account !== me) return null;
      const o = ord(e.order_id);
      o.status = "rejected"; o.reason = e.reason;
      return o;
    }
    case "TriggerPlaced": {
      if (e.account !== me) return null;
      const o = ord(e.order_id);
      Object.assign(o, { market: e.market, trigger: e.trigger_price, status: "trigger" });
      return o;
    }
    case "TriggerFired": {
      if (e.account !== me) return null;
      const o = ord(e.order_id);
      Object.assign(o, { market: e.market, status: "fired", firedAt: e.mark });
      return o;
    }
    case "TriggerCancelled": {
      if (e.account !== me) return null;
      const o = ord(e.order_id);
      Object.assign(o, { market: e.market, status: "cancelled", reason: "User" });
      return o;
    }
    case "Fill": {
      if (fromReply) return null;
      const mine = e.taker_account === me ? e.taker_order : e.maker_account === me ? e.maker_order : null;
      if (mine === null) return null;
      const o = ord(mine);
      o.market ??= e.market;
      o.side ??= e.taker_account === me ? e.taker_side : (e.taker_side === "buy" ? "sell" : "buy");
      o.filled += e.qty; o.quote += e.qty * e.price;
      o.lastFill = e;
      if (!o.qty) {
        const h = state.histOrders?.get(mine);
        const live = (state.acct?.orders || []).find((x) => x.order_id === mine);
        o.qty = h?.qty || 0;
        if (o.qty && h?.filled) o.qty = Math.max(o.filled, o.qty - h.filled);
        else if (!o.qty && live) o.qty = live.remaining;
      }
      o.fillSeen = true;
      return o;
    }
  }
  return null;
}

function renderSoon(o) {
  if (!o) return;
  clearTimeout(o.rt);
  o.rt = setTimeout(() => renderOrder(o), 70);
}

function renderOrder(o) {
  if (!o || o.quiet) return;
  const h = !o.mine && state.histOrders?.get(o.id);
  if (h) { o.side ??= h.side; o.qty ||= h.qty; o.price ??= h.price; o.trigger ??= h.trigger_price || undefined; o.market ??= h.market; }
  const m = state.markets[o.market];
  if (!m) return;
  const key = "o" + o.id;
  const q = (lots) => `${fmt(lots * m.lot_size, decimals(m.lot_size))} ${coin(m)}`;
  const sideW = o.side === "sell" ? "Sell" : "Buy";
  const verb = o.side === "sell" ? "Sold" : "Bought";
  const avg = o.filled ? px(m, o.quote / o.filled) : "";
  const at = o.price ? ` at ${px(m, o.price)}` : "";
  const trigName = o.type === "tp" ? "Take profit" : "Stop";
  if (o.status === "rejected") {
    toast({ key, type: "error", title: "Order rejected", body: `${esc(sideW)} ${esc(q(o.qty || 0))} · ${esc(human(o.reason))}`, sound: "reject" });
  } else if (o.filled > 0 && o.qty && o.filled >= o.qty) {
    toast({ key, type: "success", title: o.closing ? "Position closed" : "Order filled", body: `${verb} <em>${esc(q(o.filled))}</em> at <em>${esc(avg)}</em> avg`, sound: o.side === "sell" ? "fill-sell" : "fill-buy" });
  } else if (o.filled > 0 && !o.qty) {
    toast({ key, type: "success", title: "Filled", body: `${verb} <em>${esc(q(o.filled))}</em> at <em>${esc(avg)}</em> avg`, sound: o.side === "sell" ? "fill-sell" : "fill-buy" });
  } else if (o.filled > 0) {
    const rest = o.status === "cancelled" ? `. Rest cancelled${o.reason === "IocRemainder" ? " (price cap)" : ""}` : o.status === "rested" ? ". Rest is on the book" : "";
    toast({ key, type: o.status === "cancelled" ? "warn" : "success", title: "Partially filled",
      body: `${verb} <em>${esc(q(o.filled))}</em> of ${esc(q(o.qty))} at <em>${esc(avg)}</em> avg${esc(rest)}`, sound: "partial" });
  } else if (o.status === "cancelled") {
    if (o.reason === "MassCancel") {
      const now = Date.now();
      massCancel = now - massCancel.at < 1500 ? { n: massCancel.n + 1, at: now } : { n: 1, at: now };
      toast({ key: "mass", type: "info", title: "Orders cancelled", body: `${massCancel.n} open order${massCancel.n === 1 ? "" : "s"} cancelled`, sound: "cancel" });
      return;
    }
    const unfilled = o.reason === "IocRemainder" || o.reason === "MarginLimit" || o.reason === "FokUnfilled";
    const size = o.qty || o.remaining;
    const what = o.trigger ? ` · trigger ${px(m, o.trigger)}` : at;
    toast({ key, type: unfilled ? "warn" : "info", title: unfilled ? "Not filled" : o.trigger ? `${o.type ? trigName : "Trigger"} cancelled` : "Order cancelled",
      body: `${esc(sideW)} ${esc(size ? q(size) : m.symbol)}${esc(what)}${o.reason && o.reason !== "User" ? " · " + esc(human(o.reason)) : ""}`, sound: "cancel" });
  } else if (o.status === "fired") {
    toast({ key, type: "pending", title: `${trigName} triggered`, body: `Mark reached ${esc(px(m, o.firedAt || o.trigger || 0))}. ${esc(sideW)} ${esc(q(o.qty || 0))} executing`, sound: "notify" });
  } else if (o.mine && o.status === "trigger") {
    toast({ key, type: "success", title: `${trigName} placed`, body: `${esc(sideW)} <em>${esc(q(o.qty))}</em> when the mark reaches <em>${esc(px(m, o.trigger))}</em>`, sound: "place" });
  } else if (o.mine && o.status === "rested") {
    toast({ key, type: "success", title: o.replaced ? "Order replaced" : "Order placed", body: `${esc(sideW)} <em>${esc(q(o.qty))}</em>${esc(at)} · on the book`, sound: "rest" });
  } else if (o.mine && o.status === "sent") {
    toast({ key, type: "pending", title: "Order sent", body: `${esc(sideW)} <em>${esc(q(o.qty))}</em>${o.type === "market" ? " at market" : esc(at)} · ${esc(o.ms)} ms${o.parked ? ` · executes after the ${o.delay} ms taker delay` : ""}`, sound: "place" });
  }
}

function setSeg(id, v) { for (const b of $(id).children) b.classList.toggle("on", b.dataset.v === v); }
function setFlag(id, on) { $(id).classList.toggle("on", on); $(id).setAttribute("aria-checked", String(on)); }

function lockSwitch(id, why, title) {
  const el = $(id);
  el.classList.toggle("lock", !!why);
  el.setAttribute("aria-disabled", String(!!why));
  el.dataset.why = why;
  el.title = title;
  if (!why) endNope(el);
}

function endNope(el) {
  if (!el.classList.contains("nope")) return;
  clearTimeout(el.nopeTimer);
  el.classList.remove("nope");
  const note = el.querySelector(".d");
  if (note && el.dataset.note != null) note.textContent = el.dataset.note;
}

function sizeFromPct() {
  const m = mk();
  if (!m || !state.pct) return;
  if (!(perLotUsd(m, refTicks(m)) > 0)) return;
  state.autoSize = true;
  setSizeLots(m, Math.floor(maxOrderLots(m) * state.pct / 100));
}

function syncThumbs(snap = false) {
  for (const seg of document.querySelectorAll(".seg.th, .units.th")) {
    const on = [...seg.children].find((b) => b.classList.contains("on"));
    if (!on || !seg.offsetWidth) continue;
    const first = !seg.classList.contains("ready");
    const x = on.offsetLeft + "px", w = on.offsetWidth + "px";
    if (seg.style.getPropertyValue("--tx") === x && seg.style.getPropertyValue("--tw") === w && !first) continue;
    if (snap || first) seg.classList.add("nt");
    seg.style.setProperty("--tx", x);
    seg.style.setProperty("--tw", w);
    seg.classList.add("ready");
    if (snap || first) { void seg.offsetWidth; requestAnimationFrame(() => seg.classList.remove("nt")); }
  }
}
addEventListener("resize", () => syncThumbs(true));

function animateRange(el, to, onStep) {
  const from = Number(el.value), t0 = performance.now(), span = 200;
  cancelAnimationFrame(el._raf);
  if (from === to || reducedMotion()) { el.value = to; onStep?.(to); rangeFill(el); return; }
  el.classList.add("drag");
  el._w?.classList.add("tw");
  const step = (now) => {
    const k = Math.min(1, (now - t0) / span), e = 1 - Math.pow(1 - k, 3);
    el.value = from + (to - from) * e;
    onStep?.(Number(el.value));
    rangeFill(el);
    if (k < 1) el._raf = requestAnimationFrame(step);
    else { el.value = to; el.classList.remove("drag"); el._w?.classList.remove("tw"); onStep?.(to); rangeFill(el); }
  };
  el._raf = requestAnimationFrame(step);
}
function rangeFill(el) {
  const f = Math.max(0, Math.min(1, (el.value - el.min) / ((el.max - el.min) || 1)));
  el.style.setProperty("--p", f * 100 + "%");
  const w = el._w;
  if (!w) return;
  w.style.setProperty("--pn", f);
  w.classList.toggle("edge-l", f < 0.08);
  w.classList.toggle("edge-r", f > 0.92);
  for (const t of w.querySelector(".rng-ticks").children) t.classList.toggle("in", Number(t.dataset.f) <= f + 1e-6);
  const txt = el._fmt ? el._fmt(Number(el.value)) : String(el.value);
  const tip = w.querySelector(".rng-tip");
  if (tip.textContent !== txt) tip.textContent = txt;
  el.setAttribute("aria-valuetext", txt);
}
function enhanceRange(el, fmt) {
  const w = document.createElement("div");
  w.className = "rng-w";
  el.parentNode.insertBefore(w, el);
  w.innerHTML = '<div class="rng-track" aria-hidden="true"><i class="rng-fill"></i><div class="rng-ticks"></div></div>';
  w.appendChild(el);
  const tip = document.createElement("span");
  tip.className = "rng-tip";
  tip.setAttribute("aria-hidden", "true");
  w.appendChild(tip);
  el._w = w; el._fmt = fmt;
  const up = () => { el.classList.remove("drag"); w.classList.remove("drag"); removeEventListener("pointerup", up); removeEventListener("pointercancel", up); el.dispatchEvent(new Event("release")); };
  el.addEventListener("pointerdown", () => {
    cancelAnimationFrame(el._raf); w.classList.remove("tw");
    el.classList.add("drag"); w.classList.add("drag");
    addEventListener("pointerup", up); addEventListener("pointercancel", up);
  });
  el.addEventListener("keydown", () => { w.classList.add("tw"); clearTimeout(el._kt); el._kt = setTimeout(() => w.classList.remove("tw"), 250); });
  rangeFill(el);
}
function setTicks(el, values) {
  const box = el._w?.querySelector(".rng-ticks");
  if (!box) return;
  const span = (el.max - el.min) || 1;
  box.innerHTML = values.map((v) => { const f = (v - el.min) / span; return `<i data-f="${f}" class="${f <= 0.001 || f >= 0.999 ? "end" : ""}" style="left:${f * 100}%"></i>`; }).join("");
  rangeFill(el);
}

function fitSide() {
  const side = $("side");
  if (matchMedia("(max-width: 719px)").matches) { side.classList.remove("tight1", "tight2", "tight3"); return; }
  const extra = [...side.querySelectorAll(".fold.open")].reduce((h, f) => h + Math.max(0, f.firstElementChild.scrollHeight - f.offsetHeight - parseFloat(getComputedStyle(f).marginTop)), 0);
  let level = 0;
  for (; level < 3; level++) {
    side.classList.remove("tight1", "tight2", "tight3");
    for (let i = 1; i <= level; i++) side.classList.add("tight" + i);
    const need = ticketTargetHeight() + 8 + acctMin($("account")) + extra;
    if (need <= side.clientHeight) break;
  }
  for (let i = 1; i <= 3; i++) side.classList.toggle("tight" + i, i <= level);
}
function acctMin(el) {
  const kids = [...el.children].filter((c) => c.offsetParent && c.id !== "flow" && getComputedStyle(c).position !== "absolute");
  const cs = getComputedStyle(el);

  return kids.reduce((h, c) => h + (c.id === "eq-spark" ? parseFloat(getComputedStyle(c).minHeight) || 0 : c.offsetHeight), 0) + parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom) + 2 + parseFloat(cs.rowGap || 0) * Math.max(0, kids.length - 1);
}
addEventListener("resize", () => fitSide());

function showSlot(id, which) {
  const el = $(id);
  let shown = null;
  for (const c of el.children) { const on = c.id === which; c.classList.toggle("show", on); if (on) shown = c; }
  const h = shown ? shown.offsetHeight : 0;
  const gap = parseFloat(getComputedStyle(el.parentElement).rowGap) || 0;
  el._h = h; el._mt = h ? 0 : -gap;
  const hs = h + "px", mt = el._mt + "px";
  if (el.style.height === hs && el.style.marginTop === mt) return;
  const first = !el.style.height;
  if (first) el.classList.add("nt");
  el.style.height = hs;
  el.style.marginTop = mt;
  if (first) { void el.offsetHeight; requestAnimationFrame(() => el.classList.remove("nt")); }
}
function ticketTargetHeight() {
  let h = acctMin($("ticket"));
  for (const id of ["slot-a", "slot-b"]) {
    const el = $(id);
    if (el._h === undefined) continue;
    h += el._h + el._mt - el.offsetHeight - parseFloat(getComputedStyle(el).marginTop);
  }
  return h;
}
const fold = (id, open) => $(id).classList.toggle("open", !!open);

const SUMMARY = [["value", "Order value"], ["margin", "Margin required"], ["liq", "Est. liquidation"], ["slip", "Est. slippage"], ["fee", "Taker fee 0 bps"], ["exec", "Executes"]];
function summaryRow(k) {
  if (!$("summary").children.length) $("summary").innerHTML = SUMMARY.map(([id, label]) => `<div class="line" id="sum-${id}"><span class="k">${label}</span><span class="m"></span></div>`).join("");
  return $("sum-" + k);
}
function setSummary(k, v, color = "", title = "", label = null) {
  const r = summaryRow(k);
  if (r.lastChild.textContent !== v) r.lastChild.textContent = v;
  r.lastChild.style.color = color;
  if (label !== null && r.firstChild.textContent !== label) r.firstChild.textContent = label;
  r.title = title;
}

function estLiq(m, L, iso) {
  const lots = sizeLots(m), ref = refTicks(m) * m.tick_usd;
  const notional = lots * perLotUsd(m, refTicks(m));
  const t = tierFor(m, notional), mm = t ? t.mm_bps / 10_000 : 0.5 / L;
  if (!(notional > 0 && ref > 0)) return { liq: null, notional };
  const units = notional / ref, long = state.side === "buy";
  const buffer = (iso ? notional / L : availableUsd() + notional / L - Number(state.acct?.maintenance_margin || 0) / 1e6) - mm * notional;
  const liq = long ? ref - buffer / units : ref + buffer / units;
  return { liq: liq > 0 ? liq : null, notional };
}

function estSlip(m, lots) {
  const book = state.side === "buy" ? m.asks : m.bids;
  if (!book?.length || !(lots > 0)) return null;
  let left = lots, cost = 0;
  for (const [p, q] of book) { const take = Math.min(left, q); cost += take * p; left -= take; if (left <= 0) break; }
  if (left > 0) return null;
  const best = book[0][0];
  return Math.abs(cost / lots - best) / best * 100;
}

function refreshTicket() {
  const m = mk();
  if (state.edit && (!m || state.edit.market !== m.id || state.type !== "limit")) clearEdit();
  setSeg("type-seg", state.type);
  setSeg("side-seg", state.side);
  $("side-seg").dataset.side = state.side;
  setSeg("tif-seg", state.tif);
  setFlag("f-ro", reduceOnly());
  setFlag("f-po", state.po);
  setFlag("f-tpsl", state.tpsl);
  for (const b of $("type-seg").children) b.setAttribute("aria-selected", String(b.dataset.v === state.type));
  const limit = state.type === "limit", trig = isTrigger();
  showSlot("slot-a", limit ? "price-field" : trig ? "trig-field" : "");
  showSlot("slot-b", limit ? "tif-row" : trig ? "trig-row" : "mkt-row");
  lockSwitch("f-ro", trig ? "Triggers only reduce" : "", trig ? "Stops and take-profit orders can only reduce an open position" : "");
  lockSwitch("f-po", limit ? "" : "Limit orders only", limit ? "" : "Post only applies to limit orders");
  fold("tpsl-fields", state.tpsl);
  const capped = !!m && overRetailCap(m, sizeLots(m), limit ? Math.round(num($("price")) / m.tick_usd) : sweepLimit(m, state.side, SLIP_BPS, m.mark));

  const forced = capped ? "Over the Retail cap" : trig ? "Triggers are Standard" : limit && state.po ? "Post only is Standard" : "";
  const standard = !!forced || !state.retail;
  $("class-pill").setAttribute("aria-checked", String(!standard));
  lockSwitch("class-pill", forced, capped
    ? `Above this front end's Retail cap ($${fmt(retailLimits.max_notional_usd, 0)} a transaction): sent as a Standard order (100 ms taker delay, no retail-only quotes)`
    : forced
    ? "Not co-signed by the front end: a Standard order (100 ms taker delay once it can take liquidity, no retail-only quotes)"
    : standard
    ? "Standard order: 100 ms taker delay, no retail-only quotes. Switch on to have this front end co-sign it as Retail"
    : "Co-signed by this front end: 200 ms taker delay, access to retail-only quotes. Switch off to send a Standard order");
  if (!$("class-pill").classList.contains("nope")) $("class-txt").textContent = standard ? "100 ms" : "200 ms";
  if (document.activeElement !== $("pct") && !$("pct").classList.contains("drag")) { $("pct").value = state.pct; rangeFill($("pct")); }
  fold("edit-bar", state.edit);
  $("summary").classList.toggle("sell", state.side === "sell");
  const btn = $("submit");
  btn.classList.toggle("sell", state.side === "sell");
  btn.classList.toggle("buy", state.side === "buy");
  syncThumbs();
  fitSide();
  if (!m) return;
  if (!state.ticketReady) {
    state.ticketReady = true;
    $("price").value = px(m, state.side === "buy" ? bestBid(m) : bestAsk(m));

    $("pct").value = state.pct;
    rangeFill($("pct"));
  }
  if (M) M._ui_select(m.id);
  $("unit-base").textContent = coin(m);
  if (trig && !$("trig").value) {
    const up = (state.type === "stop") === (state.side === "buy");
    $("trig").value = px(m, Math.round(m.mark * (up ? 1.01 : 0.99)));
  }
  if (state.autoSize && state.pct && document.activeElement !== $("size")) sizeFromPct();
  const ref = refTicks(m);
  $("tp").placeholder = px(m, Math.round(ref * (state.side === "buy" ? 1.02 : 0.98)));
  $("sl").placeholder = px(m, Math.round(ref * (state.side === "buy" ? 0.99 : 1.01)));

  const lv = levFor(m);
  $("lev-mode").textContent = lv.mode === "isolated" ? "Isolated" : "Cross";
  $("lev-val").textContent = lv.lev + "×";
  const lots = sizeLots(m);
  const ok = lots > 0;
  const value = ok ? lots * perLotUsd(m, ref) : 0;
  $("submit-lbl").textContent = `${state.edit ? "Replace: " : ""}${state.side === "buy" ? "Buy / Long" : "Sell / Short"}${ok ? " " + fmt(lots * m.lot_size, decimals(m.lot_size)) + " " + coin(m) : ""}`;
  const maker = limit && state.po;
  const eligible = !maker && !trig && !capped;
  const rate = ok ? marginRate(m, value) : 0;
  setSummary("value", ok ? usd(value) : "–");
  setSummary("margin", ok ? usd(value * rate) : "–", "", ok ? `${fmt(rate * 100, 2)}% of the order value at ${lv.lev}× (tier up to ${fmt(tierFor(m, value)?.max_notional_usd ?? 0, 0)})` : "");
  const { liq } = estLiq(m, lv.lev, lv.mode === "isolated");
  setSummary("liq", liq ? fmt(liq, decimals(m.tick_usd)) : ok ? "None" : "–", "var(--warn)");
  const slip = state.type === "market" && ok ? estSlip(m, lots) : null;
  setSummary("slip", state.type !== "market" || !ok ? "—" : slip === null ? "Beyond visible book" : fmt(slip, 3) + "%");
  setSummary("fee", "$0.00", "", "This node charges no maker or taker fees", maker ? "Maker fee 0 bps" : "Taker fee 0 bps");
  setSummary("exec", maker ? "None, maker only" : trig ? "100 ms once triggered" : eligible ? "200 ms, RPI eligible" : capped ? "100 ms, above the Retail cap" : "100 ms", "var(--ink3)");
  {
    const a = state.acct, eq = a ? Number(a.equity) / 1e6 : 0, mmNow = a ? Number(a.maintenance_margin || 0) / 1e6 : 0;
    const t = tierFor(m, value), mmr = t ? t.mm_bps / 10_000 : 0.5 / lv.lev;
    const now = eq > 0 ? mmNow / eq * 100 : 0, after = eq > 0 ? (mmNow + (ok && !reduceOnly() ? value * mmr : 0)) / eq * 100 : 0;
    $("mr-after").textContent = a ? `${fmt(now, 1)}% → ${fmt(after, 1)}%` : "–";
    $("mr-after-bar").style.width = Math.min(100, after) + "%";
    $("mr-after-bar").style.background = after < 40 ? "var(--ink2)" : after < 70 ? "var(--warn)" : "var(--sell)";
  }

  const avail = availableUsd();
  $("avail").textContent = state.acct ? fmt(avail, 2) + " USDC" : "–";
  const top = isoTopUp(m);
  $("avail").title = !state.acct ? ""
    : `Free margin. ${state.side === "buy" ? "Buys" : "Sells"} up to ${usd(maxOrderLots(m) * perLotUsd(m, refTicks(m)))} of ${m.symbol} at ${lv.lev}× (market max ${m.max_leverage || 1}×).`
      + (top ? ` Adding to the isolated position first moves ${usd(top.need)} into its margin.` : "");
  if ($("lev-panel").classList.contains("open")) renderLevPanel();
}

let levLocal = {};
try { levLocal = JSON.parse(localStorage.getItem("nd.lev") || "{}"); } catch (e) {  }
const maxLev = (m) => Math.max(1, ...(m.margin_tiers || []).map((t) => t.max_leverage || 1), m.max_leverage || 1);

function levFor(m) {
  const a = state.acct;
  const node = a && ((a.market_settings || a.markets || []).find((x) => x.market === m.id && x.leverage) || (a.positions || []).find((x) => x.market === m.id && x.leverage));
  const src = node || levLocal[m.id];
  const lev = Math.max(1, Math.min(maxLev(m), Math.round(Number(src?.leverage) || maxLev(m))));
  return { lev, mode: src?.margin_mode === "isolated" || src?.mode === "isolated" ? "isolated" : "cross", fromNode: !!node };
}

function capFor(m, lev) {
  const ok = (m.margin_tiers || []).filter((t) => (t.max_leverage || 1) >= lev);
  return ok.length ? Math.max(...ok.map((t) => t.max_notional_usd)) : Infinity;
}
const marginRate = (m, notional) => Math.max(1 / levFor(m).lev, imRate(m, notional));

const LEV_POS = 1000;
const levPos = (m, L) => (maxLev(m) > 1 ? Math.log(Math.max(1, L)) / Math.log(maxLev(m)) * LEV_POS : 0);
const levAt = (m, p) => Math.max(1, Math.min(maxLev(m), Math.round(Math.exp(p / LEV_POS * Math.log(maxLev(m))))));

const levStops = (m) => [...new Set([1, ...(m.margin_tiers || []).map((t) => t.max_leverage), maxLev(m)])].filter((v) => v >= 1 && v <= maxLev(m)).sort((a, b) => a - b);
const LEV_NICE = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 15, 20, 25, 30, 40, 50, 60, 75, 100, 125, 150, 200, 250, 300, 400, 500, 600, 750, 1000, 1500, 2000];
const levKeys = (m) => [...new Set([...LEV_NICE, ...levStops(m)])].filter((v) => v <= maxLev(m)).sort((a, b) => a - b);

const levDraft = { lev: 1, mode: "cross" };
function openLev(show) {
  const p = $("lev-panel"), open = p.classList.contains("open");
  show ??= !open;
  if (show === open) return;
  const m = mk();
  if (show && !m) return;
  sfx(show ? "open" : "close");
  if (show) {
    Object.assign(levDraft, levFor(m));
    const r = $("lev-range");
    r.min = 0; r.max = LEV_POS; r.step = 1;
    r.value = levPos(m, levDraft.lev);
    $("lev-msg").textContent = "";
    const stops = levStops(m);
    $("lev-steps").innerHTML = stops.map((v) => `<button type="button" data-v="${v}" data-sfx="none" tabindex="-1" style="left:${levPos(m, v) / LEV_POS * 100}%">${v}×</button>`).join("");
    setTicks(r, stops.map((v) => levPos(m, v)));
    for (const b of $("lev-steps").children) b.onclick = () => {
      sfx("detent");
      const to = levPos(m, Number(b.dataset.v));
      animateRange($("lev-range"), to, (p) => { levDraft.lev = p === to ? Number(b.dataset.v) : levAt(m, p); renderLevPanel(); });
    };
  }
  p.classList.toggle("open", show);
  $("lev-btn").setAttribute("aria-expanded", String(show));
  if (show) { renderLevPanel(); syncThumbs(true); declutterSteps(); }
}
function declutterSteps() {
  const bs = [...$("lev-steps").children];
  for (const b of bs) b.style.visibility = "";
  let prevRight = -Infinity;
  const lastLeft = bs.length ? bs[bs.length - 1].offsetLeft - bs[bs.length - 1].offsetWidth / 2 : Infinity;
  bs.forEach((b, i) => {
    const l = b.offsetLeft - b.offsetWidth / 2, r = l + b.offsetWidth;
    const last = i === bs.length - 1;
    if (!last && (l < prevRight + 4 || r > lastLeft - 4)) { b.style.visibility = "hidden"; return; }
    prevRight = r;
  });
}

function renderLevPanel() {
  const m = mk();
  if (!m) return;
  const L = levDraft.lev, iso = levDraft.mode === "isolated";
  setSeg("mode-seg", levDraft.mode);
  syncThumbs();
  $("lev-title").textContent = `Margin and leverage · ${m.symbol}`;
  $("mode-hint").textContent = iso
    ? "Isolated: this position has its own margin. Liquidation only loses that margin."
    : "Cross: every position shares the account's equity, so gains elsewhere hold this one up.";
  $("lev-big").textContent = L + "×";
  rangeFill($("lev-range"));
  for (const b of $("lev-steps").children) b.classList.toggle("on", Number(b.dataset.v) === L);
  const cap = capFor(m, L), avail = availableUsd();
  const maxPos = Math.min(avail * L, cap);
  $("lev-max").textContent = state.acct ? usd(maxPos) : "–";
  $("lev-max").title = `Available ${usd(avail)} × ${L}${cap < Infinity ? `, capped at the tier limit ${usd(cap)}` : ""}`;
  $("lev-tier").textContent = cap < Infinity ? `up to ${usd(cap)} · max ${L}×` : "–";
  const { liq, notional } = estLiq(m, L, iso);
  $("lev-liq").textContent = liq ? "$" + fmt(liq, decimals(m.tick_usd)) : notional > 0 ? "None" : "Enter a size";
  $("lev-liq").style.color = liq ? (state.side === "buy" ? "var(--sell)" : "var(--buy)") : "";
}

async function confirmLev() {
  const m = mk();
  if (!m) return;
  const choice = { leverage: levDraft.lev, mode: levDraft.mode };
  const btn = $("lev-ok");
  btn.disabled = true;
  const act = [{ type: "set_leverage", market: m.id, leverage: choice.leverage, isolated: choice.mode === "isolated" }];
  try {
    try { signer.sign_tx(state.seed, state.account, 0, BigInt(state.nonce + 1), JSON.stringify(act)); }
    catch (e) { const err = new Error(String(e?.message || e)); err.unsupported = true; throw err; }
    await send(act, false);
    delete levLocal[m.id];
    await pollAccount();
    sfx("leverage");
    ui.log(`${m.symbol}: ${choice.mode} margin, ${choice.leverage}×`);
    openLev(false);
  } catch (e) {
    const unsupported = !!e.unsupported || /unknown variant|set_leverage/i.test(String(e.message || e));
    if (unsupported) levLocal[m.id] = choice;
    const why = String(e.message || e);
    const REFUSED = {
      MarginModeLocked: "Cross and isolated can't be switched while this market has a position, open orders or triggers. Close the position and cancel its orders first (leverage alone can still change).",
      InsufficientMargin: "Not enough free margin for that leverage on the current position.",
      InvalidLeverage: "That leverage is above what this market allows.",
    };
    const known = Object.keys(REFUSED).find((k) => why.includes(k));
    $("lev-msg").textContent = unsupported ? "Not supported by this node yet. The ticket sizes orders at this leverage; the node still uses its margin tiers." : known ? REFUSED[known] : "Refused: " + why;
    sfx(unsupported ? "leverage" : "error");
  } finally {
    try { localStorage.setItem("nd.lev", JSON.stringify(levLocal)); } catch (e) {  }
    btn.disabled = false;
    sizeFromPct();
    refreshTicket();
  }
}

function setType(t) {
  state.type = t;
  const m = mk();
  if (t === "limit" && m && !(num($("price")) > 0)) $("price").value = px(m, state.side === "buy" ? bestBid(m) : bestAsk(m));
  if (isTrigger()) $("trig").value = "";
  sizeFromPct();
  refreshTicket();
}

window.ndCloseLimit = (market) => {
  const m = state.markets[market];
  const p = (state.acct?.positions || []).find((x) => x.market === market && x.size !== 0);
  if (!m || !p) return;
  if (state.selected !== market) window.ndSelectMarket(market);
  clearEdit();
  Object.assign(state, { ticketReady: true, type: "limit", side: p.size > 0 ? "sell" : "buy", ro: true, po: false, tpsl: false, tif: "gtc", pct: 0, autoSize: false, unit: "base" });
  $("price").value = px(m, m.mark);
  setSizeLots(m, Math.abs(p.size));
  $("msg").textContent = "";
  refreshTicket();
  if (window.ndSheet && matchMedia("(max-width: 719px)").matches) window.ndSheet(1, state.side === "buy" ? 1 : 0);
  $("price").focus();
  $("price").select();
};

window.ndEdit = (market, orderId) => {
  const m = state.markets[market];
  const o = (state.acct?.orders || []).find((x) => x.order_id === orderId);
  if (!m || !o) return;
  if (state.selected !== market) window.ndSelectMarket(market);
  Object.assign(state, { ticketReady: true, type: "limit", side: o.side, ro: false, po: false, tpsl: false, tif: "gtc", pct: 0, autoSize: false, unit: "base" });
  state.edit = { market, order_id: orderId };
  const h = state.histOrders?.get(orderId);
  if (h?.tif === "PostOnly") state.po = true;
  $("edit-txt").textContent = `Editing ${o.side} order ${orderId}`;
  $("price").value = px(m, o.price);
  setSizeLots(m, o.remaining);
  $("msg").textContent = "";
  refreshTicket();
  $("price").focus();
  $("price").select();
  api(`/v1/order/${orderId}`).then((x) => {
    if (state.edit?.order_id !== orderId) return;
    if (x.tif === "PostOnly") state.po = true;
    else if (x.tif === "Ioc" || x.tif === "Fok") state.tif = x.tif.toLowerCase();
    refreshTicket();
  }).catch(() => {});
};

window.ndPickPrice = (market, ticks) => {
  const m = state.markets[market];
  if (state.type !== "limit") state.type = "limit";
  $("price").value = px(m, ticks);
  sizeFromPct();
  refreshTicket();
};
window.ndSelectMarket = (market) => {
  state.selected = market;
  const cached = state.markets[market];
  if (M && cached) pushSelectedBook(cached);
  if (M) showCached(market);
  setTimeout(pollCandles, 0);
  state.ticketReady = false;
  state.pct = 0;
  $("trig").value = $("tp").value = $("sl").value = "";
  refreshTicket();
};
window.ndCancel = async (market, id) => {
  try {
    const trig = orders.get(id)?.status === "trigger" || state.histOrders?.get(id)?.status === "trigger";
    const { res } = await send([trig ? { type: "cancel_trigger", market, order_id: id } : { type: "cancel", market, order_id: id }], false);
    const o = ord(id); o.market ??= market;
    for (const e of res.events) renderOrder(trackEvent(e, true));
    ui.log(`cancelled order ${id}`);
  } catch (e) { ui.log("cancel refused: " + e.message); toast({ type: "error", title: "Cancel failed", body: esc(human(e.message)), sound: "reject" }); }
};
window.ndCancelAll = async () => {
  try {
    const { res } = await send([{ type: "cancel_all" }], false);
    const n = res.events.filter((e) => e.type === "OrderCancelled" || e.type === "TriggerCancelled").length;
    for (const e of res.events) { const o = trackEvent(e, true); if (o) o.quiet = true; }
    massCancel = { n: 0, at: 0 };
    toast({ key: "mass", type: "info", title: n ? "Orders cancelled" : "No open orders", body: n ? `${n} open order${n === 1 ? "" : "s"} cancelled` : "", sound: n ? "cancel" : "notify" });
    ui.log("cancelled all open orders");
  } catch (e) { ui.log("cancel all refused: " + e.message); toast({ type: "error", title: "Cancel all failed", body: esc(human(e.message)), sound: "reject" }); }
};
window.ndClose = async (market) => {
  const p = (state.acct?.positions || []).find((x) => x.market === market);
  if (!p) return;
  try {
    const side = p.size > 0 ? "sell" : "buy";
    const qty = Math.abs(p.size), price = sweepLimit(state.markets[market], side, 100);
    const { res, ms } = await send([{ type: "place", market, side, qty, kind: "limit", tif: "ioc", price, reduce_only: true }], true);
    const o = ord(res.seq * 64);
    Object.assign(o, { mine: true, closing: true, market, side, qty, type: "market", ms, parked: res.events.some((e) => e.type === "TxParked"), delay: 200 });
    for (const e of res.events) trackEvent(e, true);
    renderOrder(o);
    ui.log(`closing ${state.markets[market].symbol} position`);
  } catch (e) { ui.log("close refused: " + e.message); toast({ type: "error", title: "Close refused", body: esc(human(e.message)), sound: "reject" }); }
};
window.ndExport = (name, csv) => {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([csv], { type: "text/csv" }));
  a.download = `neodymium-${name.toLowerCase().replace(/[^a-z]+/g, "-")}-${new Date().toISOString().slice(0, 10)}.csv`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
};

function pushSelectedBook(m) {
  if (!M || !m) return;
  M._ui_book_clear(m.id);
  for (const [p, q] of m.asks || []) M._ui_level(m.id, 1, p, q);
  for (const [p, q] of m.bids || []) M._ui_level(m.id, 0, p, q);
  M._ui_trades_clear(m.id);
  for (const t of m.trades || []) M._ui_trade(m.id, t.price, t.qty, t.taker_side === "buy" ? 1 : 0, t.tick || 0);
}

function onSnapshot(s) {
  const tierSent = (state.tierSent ||= {});
  for (const m of s.markets) {
    state.markets[m.id] = m;
    if (!M) continue;
    M.ccall("ui_market", null, ["number", "string", "number", "number", "number", "number"], [m.id, m.symbol, m.tick_usd, m.lot_size, m.mark, m.index]);
    if (m.id === state.selected) pushSelectedBook(m);
    const s24 = m.stats_24h;
    if (s24) M._ui_stats(m.id, s24.change || 0, s24.change_pct || 0, s24.high || 0, s24.low || 0, s24.volume_usd || 0,
      m.open_interest_usd || 0, m.funding_rate_ppm_hour || 0, m.max_leverage || 0);
    if (M._ui_market_info) {
      M._ui_market_info(m.id, m.quote_per_tick_lot || 0, m.open_interest || 0, s24?.volume_lots || 0, s24?.trades || 0);
      if (!tierSent[m.id] && m.margin_tiers?.length) {
        tierSent[m.id] = true;
        M._ui_tiers_clear(m.id);
        for (const t of m.margin_tiers) M._ui_tier(m.id, t.max_notional_usd || 0, t.im_bps || 0, t.mm_bps || 0, t.max_leverage || 0);
      }
    }
  }
  if (mk() && !state.ticketReady) refreshTicket();
}

function onEvent(e) {
  if (e.type === "Fill") {
    if (M && M._ui_live_trade) M._ui_live_trade(e.market, e.price, e.qty, e.taker_side === "buy" ? 1 : 0, e.tick || Date.now());
  }
  if (e.type === "Fill" && state.account !== null && (e.taker_account === state.account || e.maker_account === state.account)) {
    const key = `${e.seq}:${e.index}:${e.maker_order}:${e.taker_order}:${e.price}:${e.qty}`;
    if (state.seenFills.has(key)) return;
    state.seenFills.add(key);
    const m = state.markets[e.market];
    const mine = e.taker_account === state.account ? e.taker_side : (e.taker_side === "buy" ? "sell" : "buy");
    if (M) M._ui_my_fill(e.market, e.price, e.qty, mine === "buy" ? 1 : 0, e.rpi ? 1 : 0);
    if (m) ui.log(`filled: ${mine} ${(e.qty * m.lot_size).toFixed(decimals(m.lot_size))} ${coin(m)} @ ${px(m, e.price)}${e.rpi ? " (retail-only quote)" : ""}`);
    renderSoon(trackEvent(e));
    return;
  }
  if (e.type === "OrderRejected" && e.account === state.account) ui.log("order rejected at execution: " + e.reason);
  renderSoon(trackEvent(e));
  if (e.type === "LiquidationStarted") {
    const acct = e.account ?? Number((/account: (\d+)/.exec(e.detail || "") || [])[1]);
    if (acct === state.account) {
      toast({ key: "liq", type: "error", title: "Liquidation started", body: "Equity fell below maintenance margin. Positions are being closed.", ms: 12000, sound: "liquidation" });
      ui.log("liquidation started on this account");
    }
  } else if (e.type === "LiquidationEnded") {
    ui.log(`liquidation of account ${e.account} finished`);
    if (e.account === state.account) {
      toast({ key: "liq", type: "warn", title: "Liquidation finished", body: `Closed ${esc(usd(Math.abs(e.closed_notional || 0) / 1e6))} of positions · penalty ${esc(usd((e.penalty || 0) / 1e6))}`, ms: 12000, sound: "warn" });
    }
  } else if (e.type === "LossSocialized" && e.account === state.account) {
    toast({ key: "loss", type: "warn", title: "Socialized loss", body: `${esc(usd((e.amount || 0) / 1e6))} was taken from this account's equity to cover bad debt the insurance fund and the pool could not.`, ms: 15000, sound: "warn" });
    ui.log(`socialized loss: ${usd((e.amount || 0) / 1e6)}`);
  }
}

let wsConn = null, wsRetry = null;
function connect() {
  clearTimeout(wsRetry);
  if (wsConn && (wsConn.readyState === WebSocket.OPEN || wsConn.readyState === WebSocket.CONNECTING)) return;
  const ws = new WebSocket(NODE.replace(/^http/, "ws") + `/v1/stream${state.account !== null ? "?account=" + state.account : ""}`);
  wsConn = ws;
  ws.onopen = () => ui.status("connected");
  ws.onmessage = (msg) => {
    const v = JSON.parse(msg.data);
    if (v.type === "Snapshot") onSnapshot(v.data);
    else onEvent(v);
  };
  ws.onerror = () => { try { ws.close(); } catch (e) {} };
  ws.onclose = () => {
    if (wsConn === ws) wsConn = null;
    ui.status("reconnecting...");
    wsRetry = setTimeout(connect, 1000);
  };
}

async function pollAccount() {
  if (state.account === null) return;
  try {
    const a = await api(`/v1/account/${state.account}`);
    state.acct = a;
    renderAccount(a);
    if (M) {
      M._ui_positions_clear();
      for (const p of a.positions) {
        const m = state.markets[p.market];
        const pLev = Number(p.leverage || 0) || (m ? levFor(m).lev : 0);
        M._ui_position(p.market, p.size, p.entry_notional / (m?.quote_per_tick_lot || 1),
          p.liquidation_price ?? 0, Number(p.initial_margin || 0) / 1e6, Number(p.pending_funding || 0) / 1e6,
          pLev, p.margin_mode === "isolated" ? 1 : 0);
      }
      M._ui_orders_clear();
      for (const o of a.orders) {
        const h = state.histOrders?.get(o.order_id);
        M._ui_order(o.order_id, o.market, o.side === "buy" ? 1 : 0, o.price, o.remaining, o.rpi ? 1 : 0,
          h?.tick || 0, h?.qty || 0, h?.filled || 0, /^Post/.test(h?.tif || "") ? 1 : 0);
      }
    }
    refreshTicket();
    if ($("flow").classList.contains("open")) validateFlow();
  } catch (e) {  }
}

async function pollOracle() {
  try {
    const o = await api("/v1/oracle");
    if (!M || !o.markets) return;
    for (const m of o.markets) {
      M._ui_sources_clear(m.market);
      for (const s of m.sources) M.ccall("ui_source", null, ["number", "string", "number", "number", "number", "number"],
        [m.market, s.source, s.usd, s.used ? 1 : 0, s.weight || 0, s.age_ms || 0]);
    }
  } catch (e) {  }
}

const INTERVALS = ["1m", "5m", "15m", "1h", "4h", "1D", "1W"];
state.interval = 1;
state.priceSource = "last";
async function pollCandles() {
  const iv = INTERVALS[state.interval];
  if (!M || !iv) return;
  const market = state.selected;
  const src = state.priceSource;
  try {
    const qIv = iv.toLowerCase();
    const limit = iv === "1m" ? 1440 : 1000;
    const c = await api(`/v1/candles/${market}?interval=${qIv}&limit=${limit}&source=${src}`);
    if (market !== state.selected || iv !== INTERVALS[state.interval] || src !== state.priceSource) return;
    const fresh = Array.isArray(c.candles) ? c.candles : [];
    const ivMs = c.interval_ms;
    const key = `${market}:${iv}:${src}`;
    const hit = candleCache.get(key);
    if (!fresh.length && hit) return;

    let candles = fresh, more = c.more === true, checked = 0;
    if (hit && hit.candles.length && fresh.length) {
      let n = hit.candles.length;
      while (n > 0 && hit.candles[n - 1].t >= fresh[0].t) n--;
      if (n > 0 && fresh[0].t - hit.candles[n - 1].t <= ivMs) { candles = hit.candles.slice(0, n).concat(fresh); more = hit.more; checked = hit.checked; }
    }
    const entry = { ivMs, candles, asOf: c.as_of || 0, src, more, checked, busy: !!(hit && hit.busy) };
    candleCache.set(key, entry);
    pushCandles(market, entry, key, fresh.length);
  } catch (e) {  }
}

const candleCache = new Map();

const shownHist = new Map();
const candleKey = (market) => `${market}:${INTERVALS[state.interval]}:${state.priceSource}`;

function pushCandles(market, entry, key, tail = 0) {
  const { ivMs, candles, asOf, src } = entry;
  const shown = shownHist.get(market), n = candles.length;
  const put = (k) => M._ui_hist_candle_ex(market, k.t, k.o, k.h, k.l, k.c, k.volume || 0, k.index_volume || 0);
  if (tail > 0 && n && shown && shown.key === key && shown.first === candles[0].t && M._ui_hist_tail) {
    if (M._ui_hist_asof) M._ui_hist_asof(market, asOf || 0);
    for (let i = Math.max(0, n - tail); i < n; i++) {
      const k = candles[i];
      if (k.t >= shown.last) M._ui_hist_tail(market, k.t, k.o, k.h, k.l, k.c, k.volume || 0, k.index_volume || 0);
    }
    shown.last = candles[n - 1].t;
    return;
  }
  M._ui_hist_clear(market, ivMs);
  if (M._ui_hist_source) M._ui_hist_source(market, src === "mark" ? 1 : 0);
  if (M._ui_hist_asof) M._ui_hist_asof(market, asOf || 0);
  if (M._ui_hist_candle_ex) for (const k of candles) put(k);
  else for (const k of candles) M._ui_hist_candle(market, k.t, k.o, k.h, k.l, k.c, k.volume || 0);
  shownHist.set(market, { key, first: n ? candles[0].t : 0, last: n ? candles[n - 1].t : 0 });
}
function showCached(market) {
  const key = candleKey(market), hit = candleCache.get(key);
  if (hit) pushCandles(market, hit, key);
}

window.ndMoreCandles = async () => {
  if (!M) return;
  const market = state.selected, iv = INTERVALS[state.interval], src = state.priceSource, key = candleKey(market);
  const hit = candleCache.get(key);
  if (!hit || hit.busy || !hit.candles.length || (!hit.more && Date.now() - (hit.checked || 0) < 60_000)) return;
  hit.busy = true;
  try {
    const c = await api(`/v1/candles/${market}?interval=${iv.toLowerCase()}&limit=1500&source=${src}&before=${hit.candles[0].t}`);
    const now = candleCache.get(key);
    if (!now || !now.candles.length) return;
    const first = now.candles[0].t;
    const older = (Array.isArray(c.candles) ? c.candles : []).filter((k) => k.t < first);
    now.more = older.length > 0 && c.more === true;
    now.checked = Date.now();
    if (!older.length) return;
    now.candles = older.concat(now.candles);
    if (key === candleKey(state.selected)) pushCandles(market, now, key);
  } catch (e) {  } finally {
    hit.busy = false;
    const now = candleCache.get(key);
    if (now) now.busy = false;
  }
};
window.ndInterval = (i) => {
  state.interval = i;
  if (M) showCached(state.selected);
  pollCandles();
};
window.ndPriceSource = (srcIdx) => {
  state.priceSource = srcIdx === 1 ? "mark" : "last";
  if (M) showCached(state.selected);
  pollCandles();
};

const orderClass = new Map();
const receiptInfo = new Map();
let lazyBusy = false;
async function fetchLazy(h) {
  if (lazyBusy) return;
  lazyBusy = true;
  try {
    const now = Date.now();
    const jobs = [];
    for (const o of (h.orders || []).slice(0, 30)) if (!orderClass.has(o.order_id)) jobs.push(["o", o]);
    for (const f of (h.fills || []).slice(0, 30)) {
      const r = receiptInfo.get(f.seq);
      if (!r || (r.status !== 2 && now - r.at > 10_000)) jobs.push(["f", f]);
    }
    for (const [kind, x] of jobs.slice(0, 8)) {
      if (kind === "o") {
        const o = await api(`/v1/order/${x.order_id}`).catch(() => null);
        orderClass.set(x.order_id, o?.class || "");
      } else {
        const r = await fetch(NODE + `/v1/receipt/${x.seq}`).then((res) => res.ok ? res.json() : null).catch(() => null);
        const mine = (r?.fills || []).find((f) => f.taker_order === x.order_id || f.maker_order === x.order_id) || (r?.fills || [])[0];
        const st = r?.settlement?.status === "proven" ? 2 : r?.settlement?.status === "proving" ? 1 : 0;
        receiptInfo.set(x.seq, { bestBid: mine?.best_bid || 0, bestAsk: mine?.best_ask || 0, status: st, batch: r?.settlement?.batch ?? 0, at: Date.now() });
      }
    }
  } finally { lazyBusy = false; }
}

async function pollHistory() {
  if (state.account === null || !M) return;
  try {
    const h = await api(`/v1/account/${state.account}/history?limit=200`);
    state.histOrders = new Map((h.orders || []).map((o) => [o.order_id, o]));
    const avg = new Map();
    for (const f of h.fills || []) {
      const a = avg.get(f.order_id) || [0, 0];
      avg.set(f.order_id, [a[0] + f.price * f.qty, a[1] + f.qty]);
    }
    M._ui_history_clear();
    for (const o of h.orders || []) {
      const a = avg.get(o.order_id);
      M.ccall("ui_hist_order", null, ["number", "number", "number", "number", "number", "number", "number", "string", "string", "string", "string", "string", "number", "number"],
        [o.order_id, o.market, o.side === "buy" ? 1 : 0, o.price || 0, o.qty || 0, o.filled || 0, o.tick || o.updated || 0,
         o.status || "", o.reason || "", o.kind || "", o.tif || "", orderClass.get(o.order_id) || "", o.trigger_price || 0, a && a[1] ? a[0] / a[1] : 0]);
    }
    for (const f of h.fills || []) {
      M._ui_hist_fill(f.seq, f.order_id, f.tick || 0, f.market, f.side === "buy" ? 1 : 0, f.rpi ? 1 : 0, f.role === "maker" ? 1 : 0, f.price, f.qty);
      const r = receiptInfo.get(f.seq);
      if (r) M._ui_fill_info(f.seq, r.bestBid, r.bestAsk, r.status, r.batch);
    }
    for (const f of h.funding || []) M._ui_hist_funding(f.tick || 0, f.market, Number(f.amount));
    fetchLazy(h);
  } catch (e) {  }
}

async function pollProofs() {
  try {
    const p = await api("/v1/proofs");
    state.proofs = p;
    const lag = p.lag_entries ?? (p.head_seq != null && p.proven_seq != null ? p.head_seq - p.proven_seq : -1);
    if (M) M._ui_proofs(p.l1 ? 1 : 0, p.error ? -1 : p.batches ?? -1, p.proven_seq ?? 0, p.head_seq ?? 0, p.block ?? 0, lag);
  } catch (e) {  }
}

const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const microUsd = (v) => Number(v ?? 0) / 1e6;

const EQ_KEY = "nd.eqhist", EQ_STEP = 60e3, EQ_SPAN = 24 * 3600e3;
let eqHist = { acct: null, pts: [] };
function eqSample(eq) {
  if (state.account === null || !Number.isFinite(eq)) return;
  if (eqHist.acct !== state.account) {
    eqHist = { acct: state.account, pts: [] };
    try { const s = JSON.parse(localStorage.getItem(EQ_KEY) || "null"); if (s && s.acct === state.account && Array.isArray(s.pts)) eqHist.pts = s.pts; } catch (e) {}
  }
  const now = Date.now(), pts = eqHist.pts, last = pts[pts.length - 1];
  if (last && now - last[0] < EQ_STEP) last[1] = eq;
  else {
    pts.push([now, eq]);
    while (pts.length && now - pts[0][0] > EQ_SPAN) pts.shift();
    try { localStorage.setItem(EQ_KEY, JSON.stringify(eqHist)); } catch (e) {}
  }
  drawEqSpark();
}
function drawEqSpark() {
  const svg = $("eq-spark");
  if (!svg) return;
  const pts = eqHist.pts;
  svg.dataset.n = pts.length < 2 ? "0" : String(pts.length);
  if (pts.length < 2) return;
  let lo = Infinity, hi = -Infinity;
  for (const [, v] of pts) { if (v < lo) lo = v; if (v > hi) hi = v; }
  const pad = (hi - lo) * 0.12 || Math.max(1, hi * 0.001);
  lo -= pad; hi += pad;
  const t0 = pts[0][0], t1 = pts[pts.length - 1][0], span = Math.max(1, t1 - t0);
  const d = pts.map(([t, v], i) => (i ? "L" : "M") + ((t - t0) / span * 300).toFixed(1) + " " + (4 + (hi - v) / (hi - lo) * 32).toFixed(1)).join("");
  svg.querySelector(".l").setAttribute("d", d);
  svg.querySelector(".a").setAttribute("d", d + "L300 40L0 40Z");
  const ch = pts[pts.length - 1][1] - pts[0][1];
  svg.style.color = ch > 0 ? "var(--buy)" : ch < 0 ? "var(--sell)" : "var(--dim)";
  const hrs = Math.max(1, Math.round(span / 3600e3));
  svg.setAttribute("aria-label", `Equity ${ch >= 0 ? "up" : "down"} ${usd(Math.abs(ch))} over the last ${span < 3600e3 ? Math.max(1, Math.round(span / 60e3)) + " min" : hrs + " h"}`);
}

function renderAccount(a) {
  const eq = microUsd(a.equity), im = microUsd(a.initial_margin), mm = microUsd(a.maintenance_margin);
  const pnl = (a.positions || []).reduce((s, p) => s + microUsd(p.unrealized_pnl), 0);
  const notional = (a.positions || []).reduce((s, p) => {
    const m = state.markets[p.market];
    return s + (m ? Math.abs(p.size) * m.mark * m.quote_per_tick_lot / 1e6 : 0);
  }, 0);
  $("equity").textContent = usd(eq);
  eqSample(eq);
  $("bal").textContent = usd(microUsd(a.collateral));
  $("a-avail").textContent = usd(availableUsd());
  $("a-wd").textContent = usd(withdrawable());
  {
    const mid = new Date(); mid.setHours(0, 0, 0, 0);
    const base = eqHist.pts.find(([t]) => t >= mid.getTime());
    const ch = base ? eq - base[1] : null;
    $("eq-chg").textContent = ch === null ? "" : (ch >= 0 ? "+" : "-") + usd(Math.abs(ch)) + " today";
    $("eq-chg").style.color = ch > 0 ? "var(--buy)" : ch < 0 ? "var(--sell)" : "var(--dim)";
  }
  $("upnl").textContent = (pnl > 0 ? "+" : "") + usd(pnl);
  $("upnl").style.color = pnl > 0 ? "var(--buy)" : pnl < 0 ? "var(--sell)" : "var(--ink)";
  $("im").textContent = usd(im) + (eq > 0 ? ` (${fmt(im / eq * 100, 1)}%)` : "");
  $("lev").textContent = eq > 0 ? (notional / eq).toFixed(2) + "×" : "–";
  const ratio = eq > 0 ? Math.min(100, mm / eq * 100) : (mm > 0 ? 100 : 0);
  const [label, tone] = ratio < 50 ? ["healthy", "var(--buy)"] : ratio < 80 ? ["caution", "var(--warn)"] : ["at risk", "var(--sell)"];
  $("mr").textContent = `${ratio.toFixed(1)}% · ${a.liquidating ? "liquidating" : label}`;
  $("mr").style.color = tone;
  $("mr").parentElement.title = "Maintenance margin over equity. Liquidation starts at 100%.";
  $("mr-bar").style.width = ratio + "%";
  $("mr-bar").style.background = tone;
  if (ratio >= 80 && !state.mrWarned && !a.liquidating) {
    state.mrWarned = true;
    toast({ key: "mr", type: "warn", title: `Margin ratio ${ratio.toFixed(0)}%`, body: "Close to liquidation (100%). Add funds or reduce a position.", ms: 10000, sound: "warn" });
  } else if (ratio < 70) state.mrWarned = false;
}

let flowKind = "deposit", flowBusy = false, flowCloseT = 0;
const DEP_MAX = 1_000_000;
const flowOpen = () => $("flow").classList.contains("open");
function withdrawable() {
  const a = state.acct;
  if (!a) return 0;
  const v = a.available_margin !== undefined ? Number(a.available_margin) : Number(a.equity) - Number(a.initial_margin);
  return Math.max(0, Math.floor(v / 1e4) / 100);
}
const flowAmount = () => { const s = $("flow-amt").value.replace(/[,$\s]/g, ""); return s === "" ? NaN : Number(s); };
const shortUsd = (v) => v >= 1000 ? "$" + (v / 1000) + "k" : "$" + v;

function openFlow(kind) {
  if (matchMedia("(max-width: 719px)").matches) window.ndSheet(2, 0);
  const wasOpen = flowOpen();
  if (wasOpen && flowKind === kind && !$("flow-form").hidden) { closeFlow(); return; }
  clearTimeout(flowCloseT);
  $("flow").style.minHeight = "";
  $("flow-form").hidden = false;
  $("flow-done").hidden = true;
  setFlowKind(kind, true);
  if (!wasOpen) { $("flow").classList.add("open"); sfx("open"); }
  syncThumbs(true);
  setTimeout(() => { const a = $("flow-amt"); a.focus(); try { a.setSelectionRange(a.value.length, a.value.length); } catch (e) {} }, 40);
}
function closeFlow() {
  if (!flowOpen()) return;
  clearTimeout(flowCloseT);
  $("flow").classList.remove("open");
  for (const id of ["dep-btn", "wd-btn"]) $(id).setAttribute("aria-expanded", "false");
  sfx("close");
  if ($("flow").contains(document.activeElement)) $(flowKind === "deposit" ? "dep-btn" : "wd-btn").focus({ preventScroll: true });
}
function setFlowKind(kind, reset) {
  const changed = kind !== flowKind;
  flowKind = kind;
  const dep = kind === "deposit";
  setSeg("flow-seg", kind);
  for (const b of $("flow-seg").children) b.setAttribute("aria-selected", String(b.dataset.v === kind));
  $("dep-btn").setAttribute("aria-expanded", String(dep));
  $("wd-btn").setAttribute("aria-expanded", String(!dep));
  if (reset || changed) $("flow-amt").value = dep ? fmt(START_USD, 0) : "";
  $("flow-lbl").textContent = dep ? "Amount to deposit" : "Amount to withdraw";
  $("flow-max").hidden = dep;
  $("flow-chips").innerHTML = (dep ? [1000, 5000, 10000, 50000].map((v) => `<button type="button" data-amt="${v}">${shortUsd(v)}</button>`)
    : [25, 50, 75].map((v) => `<button type="button" data-pct="${v}">${v}%</button>`).concat(['<button type="button" data-pct="100">Max</button>'])).join("");
  for (const b of $("flow-chips").children) b.onclick = () => {
    const v = b.dataset.amt ? Number(b.dataset.amt) : Math.floor(withdrawable() * Number(b.dataset.pct)) / 100;
    $("flow-amt").value = fmt(v, b.dataset.amt ? 0 : 2);
    validateFlow();
  };
  syncThumbs();
  validateFlow();
}
function validateFlow() {
  const a = state.acct, dep = flowKind === "deposit";
  const raw = $("flow-amt").value.trim(), amt = flowAmount();
  const eq = microUsd(a?.equity), mm = microUsd(a?.maintenance_margin), wd = withdrawable();
  $("flow-k1").textContent = dep ? "Equity now" : "Withdrawable";
  $("flow-v1").textContent = a ? usd(dep ? eq : wd) : "–";
  $("flow-v1").title = dep ? "" : "Free cross margin: equity not backing positions or open orders.";
  let err = "", warn = "";
  if (raw && !Number.isFinite(amt)) err = "Enter a number, e.g. 2,500.";
  else if (raw && !(amt > 0)) err = "Enter an amount above zero.";
  else if (/\.\d{3,}$/.test(raw)) err = "Use at most two decimals (cents).";
  else if (dep && amt > DEP_MAX) err = `Test deposits are capped at ${usd(DEP_MAX)} each.`;
  else if (!dep && amt > wd + 1e-9) err = wd > 0 ? `You can withdraw up to ${usd(wd)}.` : "Nothing to withdraw: all margin is in use.";
  const ok = amt > 0 && !err;
  const after = ok ? eq + (dep ? amt : -amt) : eq;
  $("flow-v2").textContent = a ? usd(after) : "–";
  const r = after > 0 ? Math.min(100, mm / after * 100) : (mm > 0 ? 100 : 0);
  $("flow-v3").textContent = a ? r.toFixed(1) + "%" : "–";
  $("flow-v3").style.color = r >= 80 ? "var(--sell)" : r >= 50 ? "var(--warn)" : "";
  if (ok && !dep && mm > 0 && r >= 50) warn = "Leaves a thin buffer: a small move could start a liquidation.";
  const msg = $("flow-msg");
  msg.textContent = err || warn || (dep ? "Test USDC from the dev faucet (stands in for the L1 bridge)." : "Sent to your L1 address (dev stand-in for the bridge).");
  msg.className = err ? "bad" : warn ? "warn" : "";
  $("flow-field").classList.toggle("bad", !!err);
  $("flow-amt").setAttribute("aria-invalid", String(!!err));
  for (const b of $("flow-chips").children) {
    const v = b.dataset.amt ? Number(b.dataset.amt) : Math.floor(wd * Number(b.dataset.pct)) / 100;
    b.classList.toggle("on", ok && Math.abs(v - amt) < 0.005);
  }
  if (!flowBusy) {
    $("flow-go").disabled = !ok || !a;
    $("flow-go-lbl").textContent = `${dep ? "Deposit" : "Withdraw"}${ok ? " " + usd(amt) : ""}`;
  }
  return ok;
}
async function runFlow(e) {
  e.preventDefault();
  const go = $("flow-go");
  if (flowBusy) return;
  if (!validateFlow() || state.account === null) { btnState(go, "err"); sfx("error"); $("flow-amt").focus(); return; }
  const amt = flowAmount(), kind = flowKind, dep = kind === "deposit";
  flowBusy = true;
  go.disabled = true;
  $("flow-amt").readOnly = true;
  btnState(go, "busy");
  try {
    let r;
    try {
      r = await api(dep ? "/v1/dev/credit" : "/v1/dev/withdraw", {
        method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ account: state.account, amount: Math.round(amt * 1e6) }),
      });
    } catch (err) {
      throw new Error(/fetch|Network/i.test(err.message) ? "Cannot reach the node." : human((/(DevDisabled|NothingWithdrawable)/.exec(err.message) || [])[1]) || err.message.replace(/^\/v1\/dev\/\w+: /, "Node refused: "));
    }
    const rej = (r.events || []).find((x) => /Rejected/.test(x.type));
    if (rej) throw new Error(human(rej.reason || rej.type));
    let moved = amt;
    if (!dep) {
      const w = (r.events || []).find((x) => x.type === "Withdrawal");
      moved = w ? w.amount / 1e6 : 0;
      if (!(moved > 0)) throw new Error(human("NothingWithdrawable"));
    }

    const shift = dep ? moved : -moved;
    for (const p of eqHist.pts) p[1] += shift;
    try { localStorage.setItem(EQ_KEY, JSON.stringify(eqHist)); } catch (e) {}
    await pollAccount();
    ui.log(`${dep ? "deposited" : "withdrew"} ${usd(moved)} test USDC`);
    btnState(go, "done");
    const eqNow = usd(microUsd(state.acct?.equity));
    const capped = !dep && moved < amt - 0.005;
    toast({ type: "success", title: dep ? "Deposit complete" : "Withdrawal complete",
      body: `${dep ? "Added" : "Withdrew"} <em>${esc(usd(moved))}</em>${capped ? " (capped at what was free)" : ""} · equity ${esc(eqNow)}`, sound: dep ? "deposit" : "withdraw" });
    await new Promise((ok) => setTimeout(ok, reducedMotion() ? 0 : 420));
    if (flowKind === kind && flowOpen()) {
      $("flow-done-t").textContent = `${dep ? "Deposited" : "Withdrew"} ${usd(moved)}`;
      $("flow-done-s").textContent = `Equity is now ${eqNow}`;
      $("flow").style.minHeight = $("flow").offsetHeight + "px";
      $("flow-form").hidden = true;
      $("flow-done").hidden = false;
      flowCloseT = setTimeout(closeFlow, 1700);
    }
  } catch (err) {
    btnState(go, "err");
    const m = $("flow-msg");
    m.textContent = err.message; m.className = "bad";
    toast({ type: "error", title: dep ? "Deposit failed" : "Withdrawal failed", body: esc(err.message), sound: "reject" });
  } finally {
    flowBusy = false;
    $("flow-amt").readOnly = false;
    if (go.classList.contains("busy")) btnState(go, "");
    if (!$("flow-msg").classList.contains("bad")) validateFlow();
    else go.disabled = false;
  }
}

function toggleMenu(open) {
  const el = $("acct-menu");
  const show = open ?? el.hidden;
  if (show === el.hidden) sfx(show ? "open" : "close");
  el.hidden = !show;
  $("acct-btn").setAttribute("aria-expanded", String(show));
  if (!show) $("reset-confirm").hidden = true;
}

const NODE_Q = new URLSearchParams(location.search).get("node") ? "?node=" + encodeURIComponent(new URLSearchParams(location.search).get("node")) : "";
const PAGES = { trade: "index.html", portfolio: "portfolio.html", "liquidity pool": "pool.html", pool: "pool.html", receipts: "receipts.html", proofs: "proofs.html", docs: "docs.html" };
window.ndNav = (name) => {
  const page = PAGES[String(name).toLowerCase()];
  if (!page || page === "index.html") return;
  location.href = page + NODE_Q;
};

const closeReceipt = () => { $("receipt").hidden = true; };
window.ndReceipt = async (seq) => {
  const box = $("receipt"), el = $("rc-box");
  box.hidden = false;
  el.innerHTML = `<div class="card loading dim">Loading receipt ${esc(seq)}…</div>`;
  try {
    const d = await loadReceipt({ node: NODE, seq, account: state.account, markets: state.markets });
    if (box.hidden) return;
    el.innerHTML = receiptHtml(d, { back: "button" });
    bindReceipt(el, d, { node: NODE, onBack: closeReceipt });
  } catch (e) {
    el.innerHTML = `<div class="card loading">Could not load receipt ${esc(seq)}: ${esc(e.message)}</div>`;
  }
};
$("receipt").onclick = (e) => { if (e.target === $("receipt")) closeReceipt(); };
addEventListener("keydown", (e) => { if (e.key === "Escape") { closeReceipt(); toggleMenu(false); } });

window.ndSheet = (which, buy) => {
  root.classList.toggle("sheet-trade", which === 1);
  root.classList.toggle("sheet-account", which === 2);
  if (which === 1) {
    state.side = buy ? "buy" : "sell";
    const m = mk();
    if (m && state.type === "limit") $("price").value = px(m, state.side === "buy" ? bestBid(m) : bestAsk(m));
    sizeFromPct();
    refreshTicket();
  }
};
$("sheet-bg").onclick = $("sheet-close").onclick = () => window.ndSheet(0, 0);

for (const b of $("side-seg").children) b.onclick = () => {
  state.side = b.dataset.v;
  const m = mk();
  if (m && state.type === "limit" && !state.edit) $("price").value = px(m, state.side === "buy" ? bestBid(m) : bestAsk(m));
  if (isTrigger()) $("trig").value = "";
  sizeFromPct();
  refreshTicket();
};
for (const b of $("type-seg").children) b.onclick = () => { if (state.type !== b.dataset.v) setType(b.dataset.v); };
for (const b of $("tif-seg").children) b.onclick = () => { state.tif = b.dataset.v; refreshTicket(); };
for (const [id, key] of [["f-ro", "ro"], ["f-po", "po"], ["f-tpsl", "tpsl"], ["class-pill", "retail"]]) $(id).onclick = () => {
  const el = $(id);
  if (el.dataset.why) {

    const note = el.querySelector(".d");
    if (note && !el.classList.contains("nope")) el.dataset.note = note.textContent;
    el.classList.remove("nope"); void el.offsetWidth; el.classList.add("nope");
    if (note) note.textContent = el.dataset.why;
    clearTimeout(el.nopeTimer);
    el.nopeTimer = setTimeout(() => { endNope(el); refreshTicket(); }, 1800);
    return;
  }
  state[key] = !state[key];
  sfx(state[key] ? "on" : "off");
  refreshTicket();
};
const PCT_STOPS = [0, 25, 50, 75, 100];
enhanceRange($("pct"), (v) => Math.round(v) + "%");
setTicks($("pct"), PCT_STOPS);
enhanceRange($("vol"), (v) => Math.round(v) + "%");
$("pct").oninput = () => {
  let v = Number($("pct").value);
  if ($("pct").classList.contains("drag")) {
    const near = PCT_STOPS.find((s) => s !== v && Math.abs(s - v) <= 1);
    if (near !== undefined) { v = near; $("pct").value = v; }
  }
  if (v !== state.pct) sfx(PCT_STOPS.includes(v) ? "detent" : v % 5 === 0 ? "tick" : "");
  state.pct = v; if (!state.pct) state.autoSize = false;
  rangeFill($("pct"));
  sizeFromPct(); refreshTicket();
};
$("lev-btn").onclick = (e) => { e.stopPropagation(); openLev(); };
$("lev-btn2").onclick = (e) => { e.stopPropagation(); openLev(); };
$("lev-x").onclick = $("lev-cancel").onclick = () => openLev(false);
$("lev-ok").onclick = confirmLev;
for (const b of $("mode-seg").children) b.onclick = () => { levDraft.mode = b.dataset.v; renderLevPanel(); };
enhanceRange($("lev-range"), (p) => { const m = mk(); return m ? levAt(m, p) + "×" : ""; });
$("lev-range").oninput = () => {
  const m = mk();
  if (!m) return;
  const r = $("lev-range");
  let p = Number(r.value), v = levAt(m, p);
  const stop = levStops(m).find((s) => Math.abs(levPos(m, s) - p) <= LEV_POS * 0.015);
  if (stop !== undefined && r.classList.contains("drag")) { v = stop; p = levPos(m, stop); r.value = p; }
  if (v !== levDraft.lev) sfx(levStops(m).includes(v) ? "detent" : "tick");
  levDraft.lev = v;
  renderLevPanel();
};
$("lev-range").addEventListener("release", () => {
  const m = mk();
  if (m) animateRange($("lev-range"), levPos(m, levDraft.lev));
});
$("lev-range").addEventListener("keydown", (e) => {
  const m = mk();
  if (!m) return;
  const L = levDraft.lev, keys = levKeys(m), stops = levStops(m);
  let to = null;
  if (e.key === "ArrowRight" || e.key === "ArrowUp") to = keys.find((v) => v > L);
  else if (e.key === "ArrowLeft" || e.key === "ArrowDown") to = [...keys].reverse().find((v) => v < L);
  else if (e.key === "PageUp") to = stops.find((v) => v > L);
  else if (e.key === "PageDown") to = [...stops].reverse().find((v) => v < L);
  else if (e.key === "Home") to = 1;
  else if (e.key === "End") to = maxLev(m);
  else if (e.key === "Enter") { e.preventDefault(); confirmLev(); return; }
  else return;
  e.preventDefault();
  if (to === undefined || to === null || to === L) return;
  levDraft.lev = to;
  sfx(stops.includes(to) ? "detent" : "tick");
  animateRange($("lev-range"), levPos(m, to), () => renderLevPanel());
  renderLevPanel();
});
document.addEventListener("click", (e) => { if ($("lev-panel").classList.contains("open") && !$("lev-panel").contains(e.target) && !$("lev-btn").contains(e.target) && !$("lev-btn2").contains(e.target)) openLev(false); });
addEventListener("keydown", (e) => { if (e.key === "Escape") openLev(false); });
new MutationObserver(() => fold("msg-fold", $("msg").textContent.trim())).observe($("msg"), { childList: true, characterData: true, subtree: true });
$("vol").oninput = () => { prefs.volume = $("vol").value; applyPrefs(); sfx("slider"); };
$("vol").onchange = () => sfx("tap");
for (const id of ["acct-btn", "customize-btn", "customize-close"]) $(id).dataset.sfx = "none";
$("size").oninput = () => { state.pct = 0; state.autoSize = false; refreshTicket(); };
$("price").oninput = () => { sizeFromPct(); refreshTicket(); };
$("trig").oninput = () => { sizeFromPct(); refreshTicket(); };
$("use-mid").onclick = () => { const m = mk(); if (m) { $("price").value = px(m, Math.round((bestBid(m) + bestAsk(m)) / 2)); sizeFromPct(); refreshTicket(); } };
$("submit").onclick = submit;
$("edit-cancel").onclick = () => { clearEdit(); refreshTicket(); };

$("faucet").dataset.sfx = "none";
$("faucet").onclick = (e) => { e.stopPropagation(); if (!flowOpen() || flowKind !== "deposit") openFlow("deposit"); else $("flow-amt").focus(); };
$("dep-btn").onclick = (e) => { e.stopPropagation(); openFlow("deposit"); };
$("wd-btn").onclick = (e) => { e.stopPropagation(); openFlow("withdraw"); };
$("flow-x").onclick = closeFlow;
for (const b of $("flow-seg").children) b.onclick = () => { if (flowKind !== b.dataset.v) { setFlowKind(b.dataset.v, true); $("flow-amt").focus(); } };
$("flow-amt").oninput = validateFlow;
$("flow-amt").onblur = () => { const v = flowAmount(); if (v > 0 && Number.isFinite(v) && !/\.\d{3,}$/.test($("flow-amt").value)) $("flow-amt").value = fmt(v, v % 1 ? 2 : 0); };
$("flow-max").onclick = () => { $("flow-amt").value = fmt(withdrawable(), 2); validateFlow(); sfx("tap"); };
$("flow-form").onsubmit = runFlow;
$("flow").addEventListener("pointerdown", () => clearTimeout(flowCloseT));
document.addEventListener("pointerdown", (e) => {
  if (flowOpen() && !flowBusy && !$("flow").contains(e.target) && !e.target.closest?.("#dep-btn, #wd-btn, #faucet, .toast")) closeFlow();
});
addEventListener("keydown", (e) => { if (e.key === "Escape" && flowOpen()) closeFlow(); });

$("acct-btn").onclick = (e) => { e.stopPropagation(); toggleMenu(); };
document.addEventListener("click", (e) => {
  if (!$("acct-menu").hidden && !$("acct-menu").contains(e.target) && !$("acct-btn").contains(e.target)) toggleMenu(false);
});
$("menu-portfolio").href = "portfolio.html" + NODE_Q;
$("copy-key").onclick = async () => {
  const t = $("copy-key").querySelector("span");
  try { await navigator.clipboard.writeText(state.pk || ""); t.textContent = "Copied"; } catch (e) { t.textContent = "Copy failed"; }
  setTimeout(() => { t.textContent = "Copy session key"; }, 1200);
};
$("reset-key").onclick = () => { $("reset-acct").textContent = state.account !== null ? `Account ${state.account}` : "The current account"; $("reset-confirm").hidden = false; };
$("reset-no").onclick = () => { $("reset-confirm").hidden = true; };
$("reset-yes").onclick = () => { try { localStorage.removeItem("nd.seed"); } catch (e) {  } location.reload(); };

$("customize-btn").onclick = (e) => { e.stopPropagation(); toggleMenu(false); toggleCustomize(); };

const openMarkets = () => { if (M && M._ui_open_markets) M._ui_open_markets(); };
$("search-btn").onclick = (e) => { e.stopPropagation(); openMarkets(); };
addEventListener("keydown", (e) => { if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "k") { e.preventDefault(); openMarkets(); } });
$("customize-close").onclick = () => toggleCustomize(false);
$("customize-reset").onclick = () => { prefs = { ...DEFAULTS }; applyPrefs(); };

const TILE_LINES = ["M68 -6C84 18 104 27 128 23", "M84 -6C96 9 110 14 128 11", "M100 -6C108 2 116 5 128 3", "M52 -6C70 26 96 40 128 36", "M36 -6C58 34 92 52 128 49"];

const TILE_CANDLES = [[.04, .1, .38, .46], [.24, .34, .54, .6], [.28, .52, .34, .6], [.26, .36, .68, .76], [.5, .62, .86, .92], [.54, .82, .6, .9], [.48, .6, .78, .84], [.66, .74, .95, 1], [.68, .93, .76, .98]];
function themeTile(id, name, sym, z) {
  const x0 = 10, step = 11.6, top = 66, h = 34;
  const candles = TILE_CANDLES.map(([lo, o, c, hi], i) => {
    const x = x0 + i * step, y = (v) => (top + h * (1 - v)).toFixed(1), cls = c >= o ? "u" : "d";
    return `<path class="${cls}" d="M${(x + 3.5).toFixed(1)} ${y(hi)}V${y(lo)}"/><rect class="${cls}" x="${x.toFixed(1)}" y="${y(Math.max(o, c))}" width="7" height="${Math.max(1.5, h * Math.abs(c - o)).toFixed(1)}" rx="1"/>`;
  }).join("");
  const b = document.createElement("button");
  b.type = "button"; b.className = "th-card"; b.dataset.v = id; b.dataset.theme = id;
  b.innerHTML = `<svg viewBox="0 0 120 108" preserveAspectRatio="xMidYMid slice" aria-hidden="true">` +
    TILE_LINES.map((d, i) => `<path class="fl f${i < 3 ? 1 : 2}" d="${d}"/>`).join("") + candles + `</svg>` +
    `<span class="z">${z}</span><span class="sy">${sym}</span><span class="nm">${name}</span>`;
  b.onclick = () => setPref("theme", id);
  return b;
}
for (const host of [$("theme-grid"), $("themes")]) for (const t of THEMES) host.appendChild(themeTile(...t));
function toggleThemes(open) {
  const el = $("theme-pop"), show = open ?? el.hidden;
  if (show === el.hidden) sfx(show ? "open" : "close");
  el.hidden = !show;
  if (show) { toggleMenu(false); toggleCustomize(false); syncThumbs(true); }
  $("theme-btn").setAttribute("aria-expanded", String(show));
}
$("theme-btn").dataset.sfx = "none";
$("theme-btn").onclick = (e) => { e.stopPropagation(); toggleThemes(); };
$("theme-pop").addEventListener("pointerdown", (e) => e.stopPropagation());
document.addEventListener("pointerdown", (e) => { if (!$("theme-pop").hidden && !e.target.closest("#theme-btn")) toggleThemes(false); });
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !$("theme-pop").hidden) toggleThemes(false); });
for (const seg of document.querySelectorAll("#customize [data-pref], #theme-pop [data-pref]")) {
  for (const b of seg.children) b.onclick = () => { if (prefs[seg.dataset.pref] === b.dataset.v) return; setPref(seg.dataset.pref, b.dataset.v); if (seg.dataset.pref === "sound" && b.dataset.v === "on") sfx("on"); };
}
addEventListener("keydown", (e) => { if (e.key === "Escape") toggleCustomize(false); });

applyPrefs();
wireButtons();
refreshTicket();
$("faucet").disabled = true;
await Promise.all([init(), loadRenderer()]);
initTvChart(M);
pushTheme();
pushLayout();
if (window.ResizeObserver) {
  const ro = new ResizeObserver(pushLayout);
  for (const id of ["side", "topright", "ticket", "account"]) if ($(id)) ro.observe($(id));
}
addEventListener("resize", pushLayout);

addEventListener("pointermove", (e) => { if (M && M._ui_pointer) M._ui_pointer(e.clientX, e.clientY); }, { passive: true });
document.documentElement.addEventListener("pointerleave", () => { if (M && M._ui_pointer) M._ui_pointer(-1, -1); });
document.addEventListener("visibilitychange", () => {
  if (M && M._ui_visibility) M._ui_visibility(document.hidden ? 0 : 1);
  if (!document.hidden) {
    pushLayout();
    connect();
    pollAccount();
    pollProofs();
    pollCandles();
    pollOracle();
  }
});
addEventListener("pageshow", (e) => {
  if (M && M._ui_visibility) M._ui_visibility(document.hidden ? 0 : 1);
  pushLayout();
  if (e.persisted) {
    connect();
    pollAccount();
    pollProofs();
    pollCandles();
  }
});
if (new URLSearchParams(location.search).has("demo")) {
  await new Promise((done) => { const s = document.createElement("script"); s.src = "test/mock-feed.js"; s.onload = s.onerror = done; document.body.appendChild(s); });
}
const DEAD_MAN_MS = 5_000;

function armDeadMan() {
  let pending = false, armed = false;
  async function refresh() {
    if (pending || (armed && Date.now() - state.lastSent < 1_500)) return;
    pending = true;
    try {
      await send([{ type: "dead_man", timeout_ms: DEAD_MAN_MS }], false);
      if (!armed) ui.log("cancel-on-disconnect armed (5 s)");
      armed = true;
    } catch {
      if (armed && Date.now() - state.lastSent >= DEAD_MAN_MS) {
        ui.log("cancel-on-disconnect heartbeat expired");
        armed = false;
      }
    } finally { pending = false; }
  }
  refresh();
  setInterval(refresh, 500);
}

async function bootAccount() {
  for (let wait = 1_000; ; wait = Math.min(wait * 2, 8_000)) {
    try {
      await ensureAccount();
      if (/Cannot reach the node/.test($("msg").textContent)) $("msg").textContent = "";
      ui.status("connected");
      armDeadMan();
      refreshTicket();
      pollAccount();
      return;
    } catch (e) {
      ui.status("node unreachable");
      $("msg").textContent = "Cannot reach the node at " + NODE + ". Retrying…";
      await new Promise((r) => setTimeout(r, wait));
    }
  }
}
try {
  await ensureAccount();
  armDeadMan();
} catch (e) {
  bootAccount();
}
connect();
setInterval(() => { if (!document.hidden) pollAccount(); }, 500);
setInterval(() => { if (!document.hidden) pollOracle(); }, 1000);
pollOracle();
setInterval(() => { if (!document.hidden) pollCandles(); }, 3_000);
setInterval(() => { if (!document.hidden) pollHistory(); }, 2_000);
setInterval(() => { if (!document.hidden) pollProofs(); }, 1_500);
pollAccount(); pollCandles(); pollHistory(); pollProofs();
refreshTicket();

if (new URLSearchParams(location.search).has("demo")) {
  setTimeout(() => {
    const b = document.createElement("div");
    b.textContent = "Demo data: the design mock's numbers, not this exchange";
    b.style.cssText = "position:fixed;left:50%;bottom:52px;transform:translateX(-50%);z-index:40;padding:6px 12px;border-radius:999px;background:var(--warn);color:#141413;font-size:11px;font-weight:600;pointer-events:none";
    document.body.appendChild(b);
  }, 1500);
}
