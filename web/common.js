import init, * as signer from "./pkg/nd_wasm.js";
import { submitInOrder, postSigned } from "./submission.js";

const params = new URLSearchParams(location.search);
export const NODE = (params.get("node") || window.ND?.node || "http://127.0.0.1:8080").replace(/\/$/, "");
export const Q = params.get("node") ? "?node=" + encodeURIComponent(params.get("node")) : "";
export const link = (href, extra = "") => href + (Q ? Q + (extra ? "&" + extra : "") : extra ? "?" + extra : "");

const root = document.documentElement;
export const $ = (id) => document.getElementById(id);
export const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
export const fmt = (v, d = 2) => Number(v).toLocaleString("en-US", { minimumFractionDigits: d, maximumFractionDigits: d });
export const usd = (v) => (v < 0 ? "-$" : "$") + fmt(Math.abs(v), 2);
export const susd = (v) => (v > 0 ? "+$" : v < 0 ? "-$" : "$") + fmt(Math.abs(v), 2);
export const cusd = (v) => {
  const a = Math.abs(v), s = v < 0 ? "-$" : "$";
  return a >= 1e9 ? s + fmt(a / 1e9, 2) + "B" : a >= 1e6 ? s + fmt(a / 1e6, 2) + "M" : a >= 1e4 ? s + fmt(a / 1e3, 1) + "K" : s + fmt(a, a >= 100 ? 0 : 2);
};
export const pct = (v, d = 2) => { const r = Math.round(v * 10 ** d) / 10 ** d || 0; return (r > 0 ? "+" : "") + fmt(r, d) + "%"; };
export const micro = (v) => Number(v ?? 0) / 1e6;
export const dec = (step) => (step >= 1 ? 0 : Math.min(8, Math.ceil(-Math.log10(step) - 1e-9)));
export const coin = (m) => m.symbol.split("-")[0];
export const pxs = (m, t) => (t == null ? "–" : fmt(t * m.tick_usd, dec(m.tick_usd)));
export const qtys = (m, lots) => fmt(lots * m.lot_size, dec(m.lot_size));
export const sqty = (m, lots) => (lots > 0 ? "+" : lots < 0 ? "-" : "") + qtys(m, Math.abs(lots)) + " " + coin(m);
export const notional = (m, lots, price) => Math.abs(lots) * (price ?? m.mark) * m.quote_per_tick_lot / 1e6;
export const tone = (v) => (v > 0 ? "var(--buy)" : v < 0 ? "var(--sell)" : "var(--ink)");
export const toneCls = (v) => (v > 0 ? "up" : v < 0 ? "down" : "");
const two = (n) => String(n).padStart(2, "0");
export const hms = (t) => { if (!t) return "–"; const d = new Date(t); return `${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`; };
export const hm = (t) => { if (!t) return "–"; const d = new Date(t); return `${two(d.getHours())}:${two(d.getMinutes())}`; };
export const day = (t) => new Date(t).toLocaleDateString("en-GB", { day: "numeric", month: "short" });
export const dayhms = (t) => (t ? `${day(t)} ${hms(t)}` : "–");
export const ago = (t) => {
  if (!t) return "never";
  const s = Math.max(0, (Date.now() - t) / 1000);
  return s < 90 ? `${s.toFixed(0)}s ago` : s < 5400 ? `${(s / 60).toFixed(0)}m ago` : s < 172800 ? `${(s / 3600).toFixed(1)}h ago` : `${(s / 86400).toFixed(0)}d ago`;
};
export const hex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
export const keyShort = (pk) => (pk ? `${pk.slice(0, 4)}…${pk.slice(-4)}` : "");
export const shortHash = (h, a = 10, b = 8) => (h && h.length > a + b + 2 ? h.slice(0, a) + "…" + h.slice(-b) : h || "–");
export const reducedMotion = () => matchMedia("(prefers-reduced-motion: reduce)").matches;

export function poll(fn, ms) {
  const id = setInterval(() => { if (!document.hidden) fn(); }, ms);
  const onVis = () => { if (!document.hidden) fn(); };
  document.addEventListener("visibilitychange", onVis);
  return () => { clearInterval(id); document.removeEventListener("visibilitychange", onVis); };
}

export async function api(path, opts) {
  const r = await fetch(NODE + path, opts);
  const v = await r.json().catch(() => ({}));
  if (!r.ok) { const e = new Error(v.error || `${path}: ${r.status}`); e.status = r.status; throw e; }
  return v;
}
export const post = (path, body) => api(path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });

const missing = new Map();
export async function optional(path) {
  const key = path.split("?")[0];
  if (Date.now() - (missing.get(key) || 0) < 30_000) return null;
  try { const v = await api(path); missing.delete(key); return v; }
  catch (e) { missing.set(key, Date.now()); return null; }
}

export async function snapshot() {
  const s = await api("/v1/markets");
  const markets = {};
  for (const m of s.markets || []) markets[m.id] = m;
  return { s, markets };
}

export async function sendActions(account, actions) {
  const s = localStorage.getItem("nd.seed");
  if (!s || account === null) throw new Error("no account in this browser");
  await init();
  const seed = new Uint8Array(s.match(/../g).map((h) => parseInt(h, 16)));
  return submitInOrder(NODE, account, (nonce, signal) => {
    const tx = signer.sign_tx(seed, account, 0, nonce, JSON.stringify(actions));
    signal.throwIfAborted();
    return postSigned(NODE, tx);
  });
}

export async function browserAccount() {
  const s = localStorage.getItem("nd.seed");
  if (!s) return { pk: null, account: null };
  await init();
  const pk = hex(signer.pubkey(new Uint8Array(s.match(/../g).map((h) => parseInt(h, 16)))));
  const a = localStorage.getItem("nd.account." + pk);
  return { pk, account: a === null ? null : Number(a) };
}

let sfxMod = null;
import("./sfx.js").then((m) => { sfxMod = m; }, () => {});
export function sfx(name) {
  try { (sfxMod?.sfx || window.ndSfx)?.(name); } catch (e) {}
}

export function setHtml(el, html) {
  if (!el || el._html === html) return false;
  el._html = html;
  el.innerHTML = html;
  return true;
}

export function tween(el, to, f = (v) => fmt(v, 2), from = null) {
  if (!el) return;
  const start = el._v ?? from;
  el._v = to;
  cancelAnimationFrame(el._raf);
  if (start == null || !isFinite(start) || !isFinite(to) || start === to || reducedMotion() || document.hidden) { el.textContent = f(to); return; }
  const t0 = performance.now();
  const step = (now) => {
    const k = Math.min(1, (now - t0) / 160), e = 1 - (1 - k) ** 3;
    el.textContent = f(k < 1 ? start + (to - start) * e : to);
    if (k < 1) el._raf = requestAnimationFrame(step);
  };
  el._raf = requestAnimationFrame(step);
}

const ICON = {
  copy: `<svg aria-hidden="true" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 3.2V3a1 1 0 0 0-1-1H3.5a1.5 1.5 0 0 0-1.5 1.5V9.5a1 1 0 0 0 1 1h.2"/></svg>`,
  ok: `<svg aria-hidden="true" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.4l3 3 6-6.6"/></svg>`,
  x: `<svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M2.5 2.5l7 7M9.5 2.5l-7 7"/></svg>`,
  check: `<svg aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6"/><path d="M5.6 8.2l1.7 1.7 3.2-3.5"/></svg>`,
  clock: `<svg aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M8 2a6 6 0 1 0 6 6"/><path d="M8 5v3l2 1.5"/></svg>`,
  chart: `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3 15.5l4.2-5 3.2 2.8L17 5.5"/><path d="M13.2 5.5H17v3.8"/></svg>`,
  list: `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M7.5 5.5h9M7.5 10h9M7.5 14.5h9"/><circle cx="4" cy="5.5" r=".9" fill="currentColor"/><circle cx="4" cy="10" r=".9" fill="currentColor"/><circle cx="4" cy="14.5" r=".9" fill="currentColor"/></svg>`,
  receipt: `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M5 2.8h10v14.4l-2.5-1.6-2.5 1.6-2.5-1.600L5 17.200z"/><path d="M7.8 9.200l1.7 1.7 3-3.3"/></svg>`,
  wallet: `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="2.8" y="5" width="14.4" height="11" rx="2"/><path d="M5.5 5V4a1.2 1.2 0 0 1 1.2-1.200h7.100M13.3 10.500h1.2"/></svg>`,
  swap: `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h11.500M12.5 4l3 3-3 3M16 13H4.500M7.5 10l-3 3 3 3"/></svg>`,
  shield: `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M10 2.300l6 2.300v4.800c0 3.7-2.5 6.4-6 7.9-3.5-1.5-6-4.2-6-7.900V4.600z"/><path d="M7.3 9.900l1.9 1.9 3.5-3.8"/></svg>`,
  drop: `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M10 2.800c2.6 3.1 5 5.6 5 8.600a5 5 0 0 1-10 0c0-3 2.4-5.5 5-8.600z"/></svg>`,
  plug: `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M7 2.800v3.700M13 2.800v3.700M5 6.500h10v2.700a5 5 0 0 1-10 0zM10 14.200v3"/></svg>`,
  user: `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="10" cy="7" r="3.2"/><path d="M3.8 16.800c.9-2.8 3.3-4.3 6.2-4.300s5.3 1.5 6.2 4.3"/></svg>`,
};
export const icon = (name) => ICON[name] || "";

export function empty(ico, title, text, action = "") {
  return `<div class="empty"><span class="ico">${icon(ico)}</span><b>${title}</b><p>${text}</p>${action}</div>`;
}

export const copyBtn = (value, label) => `<button type="button" class="rc-copy" data-copy="${esc(value)}" aria-label="Copy ${esc(label)}" title="Copy">${ICON.copy}</button>`;
document.addEventListener("click", async (e) => {
  const b = e.target.closest?.(".rc-copy[data-copy]");
  if (!b || b.closest(".rc")) return;
  try {
    await navigator.clipboard.writeText(b.dataset.copy);
    b.classList.add("done"); b.innerHTML = ICON.ok;
    setTimeout(() => { b.classList.remove("done"); b.innerHTML = ICON.copy; }, 1000);
  } catch (x) {}
});

export const chipHtml = (cls, text, ico = "") => `<span class="tag ${cls}">${ico}${text}</span>`;

export function tabs(head, defs, { param = "tab", onChange } = {}) {
  const fromHash = () => new URLSearchParams(location.hash.slice(1)).get(param);
  const t = { current: defs.some((d) => d.id === fromHash()) ? fromHash() : defs[0].id, onChange };
  head.setAttribute("role", "tablist");
  head.innerHTML = defs.map((d) => `<button type="button" class="tab" role="tab" data-tab="${d.id}" aria-selected="${d.id === t.current}">${d.label}<span class="tab-n m" hidden></span></button>`).join("");
  const paint = () => { for (const b of head.children) b.setAttribute("aria-selected", String(b.dataset.tab === t.current)); };
  t.set = (id, silent) => {
    if (id === t.current) return;
    t.current = id;
    paint();
    if (!silent) {
      const h = new URLSearchParams(location.hash.slice(1));
      h.set(param, id);
      history.replaceState(null, "", location.pathname + location.search + "#" + h.toString());
    }
    t.onChange?.(id);
  };
  t.count = (id, n) => {
    const c = head.querySelector(`[data-tab="${id}"] .tab-n`);
    if (c) { c.hidden = !n; c.textContent = n; }
  };
  head.addEventListener("click", (e) => { const b = e.target.closest(".tab"); if (b) t.set(b.dataset.tab); });
  head.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
    const i = defs.findIndex((d) => d.id === t.current), n = defs[(i + (e.key === "ArrowRight" ? 1 : defs.length - 1)) % defs.length];
    t.set(n.id);
    head.querySelector(`[data-tab="${n.id}"]`).focus();
  });
  return t;
}

export function swap(el, html) {
  el._html = html;
  el.innerHTML = html;
  el.classList.remove("fade");
  void el.offsetWidth;
  el.classList.add("fade");
}

export function table(cols, heads, rows, emptyHtml, minWidth = 860, attrs = null) {
  const cell = (x, i) => {
    const c = typeof x === "object" && x !== null ? x : { v: x };
    const l = c.l ?? heads[i]?.[1];
    return `<span class="${l ? "l" : ""} ${c.acts ? "acts" : ""}" role="cell" ${c.c ? `style="color:${c.c}"` : ""}><span class="${c.cls || ""}">${c.v ?? ""}</span>${c.sub ? `<small ${c.sc ? `style="color:${c.sc}"` : ""}>${c.sub}</small>` : ""}</span>`;
  };
  if (!rows.length) return emptyHtml.startsWith("<") ? emptyHtml : `<div class="tbl-empty">${emptyHtml}</div>`;
  return `<div class="tbl-wrap"><div role="table" style="min-width:${minWidth}px">
    <div class="tbl-h" role="row" style="grid-template-columns:${cols}">${heads.map(([t, l]) => `<span role="columnheader" class="${l ? "l" : ""}">${t}</span>`).join("")}</div>
    ${rows.map((r, i) => `<div class="tbl-r" role="row" ${attrs ? attrs(i) : ""} style="grid-template-columns:${cols}">${r.map(cell).join("")}</div>`).join("")}
  </div></div>`;
}

const niceStep = (span, n) => {
  const raw = span / Math.max(1, n), p = 10 ** Math.floor(Math.log10(raw)), f = raw / p;
  return (f < 1.5 ? 1 : f < 3.5 ? 2 : f < 7.5 ? 5 : 10) * p;
};

export function lineChart(host, pts, o = {}) {
  const first = !host._chart;
  const fresh = first || host._chart.key !== (o.key ?? "");
  host._chart = { pts, o, key: o.key ?? "" };
  if (first) {
    host.classList.add("chart");
    new ResizeObserver(() => { if (host._chart && host._w !== host.clientWidth) draw(host, false); }).observe(host);
    host.addEventListener("pointermove", (e) => hover(host, e));
    host.addEventListener("pointerleave", () => hover(host, null));
  }
  draw(host, fresh);
}

function draw(host, animate) {
  const { pts, o } = host._chart;
  const W = host.clientWidth, H = host.clientHeight;
  host._w = W;
  if (!W || !H || pts.length < 2) { host.innerHTML = ""; return; }
  const color = o.color || "var(--accent)";
  const axisW = o.axisW ?? 72, bottom = 22, top = 12;
  const pw = W - axisW, ph = H - bottom - top;
  let lo = Infinity, hi = -Infinity;
  for (const p of pts) { if (p.v < lo) lo = p.v; if (p.v > hi) hi = p.v; }
  const rawSpan = Math.abs(hi - lo);
  if (hi - lo < Math.max(1e-9, Math.abs(hi) * 1e-6)) { const pad = Math.max(1, Math.abs(hi) * 0.001); lo -= pad; hi += pad; }
  const pad = (hi - lo) * 0.16; lo -= pad; hi += pad;
  const t0 = pts[0].t, t1 = pts[pts.length - 1].t, ts = Math.max(1, t1 - t0);
  const X = (t) => ((t - t0) / ts) * (pw - 10), Y = (v) => top + (1 - (v - lo) / (hi - lo)) * ph;
  const step = niceStep(hi - lo, 4);
  const autoAxis = (v) => {
    const a = Math.abs(v), s = v < 0 ? "-$" : "$";
    if (a >= 1e9) return s + fmt(a / 1e9, rawSpan < 2e7 ? 4 : 2) + "B";
    if (a >= 1e6) return s + fmt(a / 1e6, rawSpan < 2e4 ? 4 : rawSpan < 2e5 ? 3 : 2) + "M";
    if (a >= 1e4) return s + fmt(a / 1e3, rawSpan < 200 ? 2 : 1) + "K";
    return s + fmt(a, rawSpan < 10 ? 2 : 0);
  };
  const axis = o.axis || (o.autoAxis ? autoAxis : (o.fmt || ((v) => fmt(v, 2))));
  const lx = X(t1), ly = Y(pts[pts.length - 1].v);
  const badgeY = Math.max(top + 9, Math.min(top + ph - 9, Math.round(ly)));
  let grid = "", labels = "";
  for (let v = Math.ceil(lo / step) * step; v <= hi; v += step) {
    const y = Math.round(Y(v)) + 0.5;
    grid += `<line x1="0" x2="${pw}" y1="${y}" y2="${y}" class="g"/>`;
    if (Math.abs(y - badgeY) >= 22) {
      labels += `<text x="${pw + 8}" y="${y + 3.5}">${esc(axis(v))}</text>`;
    }
  }
  if (o.zero && lo < 0 && hi > 0) grid += `<line x1="0" x2="${pw}" y1="${Math.round(Y(0)) + 0.5}" y2="${Math.round(Y(0)) + 0.5}" class="z"/>`;
  const nT = pw > 520 ? 5 : 3, span = ts;
  const tf = o.tfmt || ((t) => (span > 36 * 3600e3 ? day(t) : span < 10 * 60e3 ? hms(t) : hm(t)));
  let times = "";
  for (let i = 0; i < nT; i++) {
    const t = t0 + (ts * i) / (nT - 1), x = X(t);
    times += `<text x="${x.toFixed(1)}" y="${H - 5}" text-anchor="${i === 0 ? "start" : i === nT - 1 ? "end" : "middle"}">${esc(tf(t))}</text>`;
  }
  let d = "";
  for (let i = 0; i < pts.length; i++) d += (i ? "L" : "M") + X(pts[i].t).toFixed(1) + " " + Y(pts[i].v).toFixed(1);
  const area = `${d}L${lx.toFixed(1)} ${top + ph}L0 ${top + ph}Z`;
  const id = host.id || "c" + Math.random().toString(36).slice(2, 7);
  const tagTxt = axis(pts[pts.length - 1].v);
  host.innerHTML = `<svg width="${W}" height="${H}" viewBox="0 0 ${W} ${H}" role="img" aria-label="${esc(o.label || "Chart")}" style="color:${color}">
    <defs><linearGradient id="${id}-g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${color}" stop-opacity=".18"/><stop offset="1" stop-color="${color}" stop-opacity="0"/></linearGradient>
      <clipPath id="${id}-c"><rect x="0" y="0" width="${pw}" height="${H}" class="${animate ? "draw" : ""}"/></clipPath></defs>
    ${grid}<line x1="${pw + 0.5}" x2="${pw + 0.5}" y1="0" y2="${top + ph}" class="g"/>
    <g clip-path="url(#${id}-c)"><path d="${area}" fill="url(#${id}-g)"/><path class="ln" d="${d}" fill="none" stroke="${color}" stroke-width="1.6" stroke-linejoin="round" stroke-linecap="round"/>
      <line x1="0" x2="${pw}" y1="${Math.round(ly) + 0.5}" y2="${Math.round(ly) + 0.5}" stroke="${color}" stroke-dasharray="2 3" opacity=".4"/></g>
    <circle cx="${lx.toFixed(1)}" cy="${ly.toFixed(1)}" r="3" fill="${color}" class="end ${animate ? "pop" : ""}"/>
    ${labels}${times}
    <g class="tagv ${animate ? "pop" : ""}"><rect x="${pw + 4}" y="${badgeY - 9}" width="${axisW - 8}" height="18" rx="4" fill="${color}"/><text x="${pw + 9}" y="${badgeY + 3.5}" class="on">${esc(tagTxt)}</text></g>
    <g class="cross" hidden><line y1="0" y2="${top + ph}" class="x"/><circle r="3.5" fill="var(--panel)" stroke="${color}" stroke-width="1.8"/></g>
  </svg><div class="tip" hidden></div>`;
  host._geo = { X, Y, pw, pts, t0, ts };
}

function hover(host, e) {
  const g = host._geo, cross = host.querySelector(".cross"), tip = host.querySelector(".tip");
  if (!g || !cross) return;
  const o = host._chart.o;
  if (!e) { cross.setAttribute("hidden", ""); tip.hidden = true; o.onHover?.(null); return; }
  const r = host.getBoundingClientRect(), x = e.clientX - r.left;
  if (x < 0 || x > g.pw) { cross.setAttribute("hidden", ""); tip.hidden = true; o.onHover?.(null); return; }
  const t = g.t0 + (x / (g.pw - 10)) * g.ts;
  let a = 0, b = g.pts.length - 1;
  while (b - a > 1) { const m = (a + b) >> 1; if (g.pts[m].t < t) a = m; else b = m; }
  const p = Math.abs(g.pts[a].t - t) <= Math.abs(g.pts[b].t - t) ? g.pts[a] : g.pts[b];
  const px = g.X(p.t), py = g.Y(p.v);
  cross.removeAttribute("hidden");
  cross.querySelector("line").setAttribute("x1", px); cross.querySelector("line").setAttribute("x2", px);
  cross.querySelector("circle").setAttribute("cx", px); cross.querySelector("circle").setAttribute("cy", py);
  o.onHover?.(p);
  tip.hidden = false;
  tip.innerHTML = `<b>${esc((o.fmt || ((v) => fmt(v, 2)))(p.v))}</b><span>${esc(dayhms(p.t))}</span>`;
  const tw = tip.offsetWidth;
  tip.style.left = Math.max(4, Math.min(g.pw - tw - 4, px - tw / 2)) + "px";
  tip.style.top = Math.max(2, py - 48) + "px";
}

export function chartEmpty(host, title, text) {
  host._chart = null; host._geo = null;
  setHtml(host, `<div class="chart-empty"><i aria-hidden="true"></i><i aria-hidden="true"></i><i aria-hidden="true"></i><div class="empty"><span class="ico">${ICON.chart}</span><b>${title}</b><p>${text}</p></div></div>`);
}

export function sampler() {
  const pts = [];
  return {
    pts,
    add(v) {
      const t = Date.now();
      if (!isFinite(v)) return;
      if (pts.length && t - pts[pts.length - 1].t < 950) { pts[pts.length - 1].v = v; return; }
      pts.push({ t, v });
      if (pts.length > 1800) pts.shift();
    },
  };
}

export const dur = (ms) => {
  if (ms == null || !isFinite(ms)) return "–";
  const s = ms / 1000;
  if (s < 1) return fmt(ms, 0) + " ms";
  if (s < 60) return (s < 10 ? fmt(s, 1) : fmt(s, 0)) + " s";
  const m = Math.floor(s / 60), r = Math.min(59, Math.round(s - m * 60));
  if (m < 60) return `${m}m ${two(r)}s`;
  const h = Math.floor(m / 60);
  return `${h}h ${two(m - h * 60)}m`;
};
export const stepDp = (step) => Math.max(0, Math.min(8, Math.ceil(-Math.log10(step) - 1e-9)));

export const axisUsd = (signed = false) => (v, step) => {
  const a = Math.abs(v), s = v < 0 ? "-" : signed && v > 0 ? "+" : "";
  if (step >= 1000 || a >= 10000) return s + "$" + fmt(a / 1000, step >= 10000 ? 0 : step >= 1000 ? 1 : 2) + "k";
  return s + "$" + fmt(a, stepDp(step));
};
export const axisNum = (v, step) => fmt(v, Math.max(2, stepDp(step)));

export function abChart(host, o) {
  host._ab = o;
  if (!host._abBound) {
    host._abBound = true;
    host.addEventListener("pointermove", (e) => { host._hx = e.clientX; abHover(host); });
    host.addEventListener("pointerleave", () => { host._hx = null; abHover(host); });
  }
  const pts = o.pts || [];
  if (pts.length < 2) { host._abGeo = null; setHtml(host, o.emptyHtml || ""); return; }
  let lo = Infinity, hi = -Infinity;
  for (const p of pts) { if (p.v < lo) lo = p.v; if (p.v > hi) hi = p.v; }
  if (hi - lo < Math.max(1e-9, Math.abs(hi) * 1e-6)) { const pad = Math.max(Math.abs(hi) * 0.001, 0.01); lo -= pad; hi += pad; }
  const spn = hi - lo; hi += spn * 0.08; lo -= spn * 0.08;
  const bars = o.bars?.length ? o.bars : null;
  const span = bars ? 70 : 88, base = bars ? 77 : 95;
  const t0 = pts[0].t, t1 = pts[pts.length - 1].t, ts = Math.max(1, t1 - t0);
  const X = (t) => ((t - t0) / ts) * 97, Y = (v) => 3 + ((hi - v) / (hi - lo)) * span;
  const step = niceStep(hi - lo, 4);
  const axis = o.axis || axisNum;
  let grid = "", labels = "";
  for (let v = Math.ceil(lo / step) * step; v <= hi; v += step) {
    const y = Y(v);
    if (y <= 5 || y >= base - 5) continue;
    grid += `<i class="abc-g" style="top:${y.toFixed(2)}%"></i>`;
    labels += `<span style="top:${y.toFixed(2)}%">${esc(axis(v, step))}</span>`;
  }
  let d = "";
  for (let i = 0; i < pts.length; i++) d += (i ? "L" : "M") + (X(pts[i].t) * 10).toFixed(1) + " " + Y(pts[i].v).toFixed(2);
  const area = `${d}L${(X(t1) * 10).toFixed(1)} ${base}L0 ${base}Z`;
  let band = "";
  if (bars) {
    const max = Math.max(1e-12, ...bars.map((b) => Math.abs(b.v)));
    band = `<i class="abc-sep"></i><span class="abc-bl lbl">${esc(o.barLabel || "")}</span><i class="abc-zero"></i>` + bars.filter((b) => Math.abs(b.v) > max * 0.002).map((b) => {
      const l = Math.max(0, X(Math.max(t0, b.t0))), r = Math.min(97, X(Math.min(t1, b.t1))), w = Math.max(0.05, r - l);
      const h = (Math.abs(b.v) / max) * 9.5;
      return `<i class="abc-bar" style="left:${(l + w * 0.15).toFixed(3)}%;width:${(w * 0.7).toFixed(3)}%;top:${(b.v >= 0 ? 89 - h : 89).toFixed(2)}%;height:${Math.max(0.3, h).toFixed(2)}%;background:${b.v >= 0 ? o.barPos : o.barNeg}"></i>`;
    }).join("");
  }
  const id = (host.id || "abc") + "-af";
  const tf = o.tfmt || ((t) => day(t));
  const at = Array.from({ length: 7 }, (_, i) => t0 + (ts * i) / 6);
  let xl = at.map(tf);

  if (xl.some((s, i) => i && s === xl[i - 1])) {
    const clock = (t) => new Date(t).toLocaleTimeString("en-GB", ts < 600e3 ? { hour: "2-digit", minute: "2-digit", second: "2-digit" } : { hour: "2-digit", minute: "2-digit" });
    xl = at.map(clock);
  }
  xl = xl.map((s, i) => (i && s === xl[i - 1] ? "" : s));
  const xs = xl.map((s) => `<span>${esc(s)}</span>`).join("");
  const last = pts[pts.length - 1];
  setHtml(host, `<div class="abc" role="img" aria-label="${esc(o.label || "Chart")}">
    <div class="abc-row">
      <div class="abc-plot">${grid}${band}
        <svg aria-hidden="true" viewBox="0 0 1000 100" preserveAspectRatio="none"><defs><linearGradient id="${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--accent)" stop-opacity=".10"/><stop offset="1" stop-color="var(--accent)" stop-opacity="0"/></linearGradient></defs>
          <path d="${area}" fill="url(#${id})"/><path class="abc-ln" d="${d}" fill="none" vector-effect="non-scaling-stroke" stroke-linejoin="round"/></svg>
        <span class="abc-end" style="left:${X(last.t).toFixed(2)}%;top:${Y(last.v).toFixed(2)}%"></span>
        <i class="abc-cur" hidden></i><span class="abc-dot" hidden></span><div class="abc-tip" hidden></div>
      </div>
      <div class="abc-ax m">${labels}</div>
    </div>
    <div class="abc-x m">${xs}</div>
  </div>`);
  host._abGeo = { X, Y, pts, t0, ts };
  abHover(host);
}

function abHover(host) {
  const g = host._abGeo, o = host._ab;
  const plot = host.querySelector(".abc-plot");
  if (!g || !plot) return;
  const cur = plot.querySelector(".abc-cur"), dot = plot.querySelector(".abc-dot"), tip = plot.querySelector(".abc-tip");
  const r = plot.getBoundingClientRect();
  const fx = host._hx == null ? -1 : ((host._hx - r.left) / Math.max(1, r.width)) * 100;
  if (fx < 0 || fx > 100) { cur.hidden = dot.hidden = tip.hidden = true; o.onHover?.(null); return; }
  const t = g.t0 + (Math.min(97, fx) / 97) * g.ts;
  let a = 0, b = g.pts.length - 1;
  while (b - a > 1) { const m = (a + b) >> 1; if (g.pts[m].t < t) a = m; else b = m; }
  const p = Math.abs(g.pts[a].t - t) <= Math.abs(g.pts[b].t - t) ? g.pts[a] : g.pts[b];
  const x = g.X(p.t), y = g.Y(p.v);
  cur.hidden = dot.hidden = tip.hidden = false;
  cur.style.left = dot.style.left = x.toFixed(2) + "%";
  dot.style.top = y.toFixed(2) + "%";
  tip.innerHTML = `<b class="m">${esc(o.tip ? o.tip(p.v) : fmt(p.v, 2))}</b><span>${esc(dayhms(p.t))}</span>`;
  const px = (x / 100) * r.width, tw = tip.offsetWidth;
  tip.style.left = Math.max(4, Math.min(r.width - tw - 4, px - tw / 2)) + "px";
  tip.style.top = Math.max(2, (y / 100) * r.height - 48) + "px";
  o.onHover?.(p);
}

const PREF_KEY = "nd.ui";
const DEFAULTS = { theme: "neodymium", pair: "theme", radius: "crisp", density: "regular", ticket: "right", sound: "on" };
const PAGE = document.body?.dataset.page || "";
function readPrefs() {
  try {
    const saved = JSON.parse(localStorage.getItem(PREF_KEY) || "{}");
    if (saved.theme === "aubergine") saved.theme = "terminal";

    if (saved.pv !== 4) { saved.theme = "neodymium"; saved.pair = "theme"; saved.pv = 4; try { localStorage.setItem(PREF_KEY, JSON.stringify(saved)); } catch (e) {} }
    if (saved.radius === "round") saved.radius = "soft";
    return { ...DEFAULTS, ...saved };
  } catch (e) { return { ...DEFAULTS }; }
}

function applyPrefs() {
  const prefs = readPrefs();
  for (const k of Object.keys(DEFAULTS)) root.dataset[k] = prefs[k];
  dispatchEvent(new CustomEvent("nd:prefs", { detail: prefs }));
}
addEventListener("storage", (e) => { if (e.key === PREF_KEY) applyPrefs(); });

let shellCache = {};
try { shellCache = JSON.parse(localStorage.getItem("nd.shell") || "{}") || {}; } catch (e) {}
function remember(k, v) {
  if (shellCache[k] === v) return;
  shellCache[k] = v;
  try { localStorage.setItem("nd.shell", JSON.stringify(shellCache)); } catch (e) {}
}

const overlays = () => `
<div class="pop" id="acct-menu" role="menu" aria-label="Account" hidden>
  <div class="who"><span class="av" aria-hidden="true" id="menu-av">A</span><div><b id="menu-name">Account –</b><span class="mono" id="menu-key"></span></div></div>
  <div class="menu-list">
    <button type="button" role="menuitem" id="copy-key">${ICON.copy}<span>Copy session key</span></button>
    <a role="menuitem" href="${link("portfolio.html")}">${ICON.wallet}<span>Portfolio</span></a>
    <a role="menuitem" href="${link("index.html")}">${ICON.swap}<span>Trade terminal</span></a>
  </div>
  <p class="menu-note" id="menu-note">Session key signs every order from this browser. Closing the Trade tab cancels resting orders (5s dead-man's switch).</p>
  <div class="menu-sep"></div>
  <div class="menu-list"><button type="button" role="menuitem" class="bad" id="reset-key"><svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2.5 8a5.5 5.5 0 1 0 1.6-3.9"/><path d="M2.5 2.5v3h3"/></svg><span>Reset session key</span></button></div>
  <div class="confirm" id="reset-confirm" hidden>
    <span>Clears this browser's key and initializes a new account with $1,000 test USDC. <b id="reset-acct">Current account</b> remains on the node.</span>
    <div style="display:flex; gap:6px; justify-content:flex-end"><button type="button" class="ab-ghost sm" id="reset-no">Cancel</button><button type="button" class="danger" id="reset-yes">Reset key</button></div>
  </div>
</div>
<div class="pop" id="dep-pop" role="dialog" aria-labelledby="dep-title" hidden>
  <div class="row"><h2 id="dep-title">Deposit test USDC</h2><button type="button" class="icon" id="dep-close" aria-label="Close">${ICON.x}</button></div>
  <form class="inline" id="dep-form">
    <div class="field sm"><label for="dep-amt">Amount</label><input id="dep-amt" type="text" inputmode="decimal" value="10,000" autocomplete="off"><span class="unit">USDC</span></div>
    <button type="submit" class="ab-pri" id="dep-go">Deposit</button>
  </form>
  <p class="menu-note" id="dep-msg" role="status">Credited immediately by the local sequencer node.</p>
</div>
<div class="cmdk-bg" id="cmdk" hidden>
  <div class="pop cmdk-box" role="dialog" aria-label="Quick navigation">
    <div class="cmdk-in">
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><circle cx="7" cy="7" r="4.6"/><path d="M10.8 10.8L14 14"/></svg>
      <input id="cmdk-q" type="text" placeholder="Jump to market, page, or #receipt seq…" autocomplete="off">
      <kbd>ESC</kbd>
    </div>
    <div class="cmdk-list" id="cmdk-list"></div>
  </div>
</div>`;

const live = { ws: null, connected: false, ack: null, handlers: new Set(), snapshot: null };
export function onEvent(fn) { live.handlers.add(fn); return () => live.handlers.delete(fn); }

function bindCmdk() {
  const wrap = $("cmdk"), inp = $("cmdk-q"), list = $("cmdk-list");
  if (!wrap || !inp || !list) return;
  let mkts = [], items = [], sel = 0;

  const basePages = [
    { kind: "Page", label: "Trade Terminal", sub: "Orderbook, WebGPU chart & execution", href: link("index.html") },
    { kind: "Page", label: "Portfolio", sub: "Account equity, margin & blotter", href: link("portfolio.html") },
    { kind: "Page", label: "Liquidity Pool", sub: "NLPV vault, risk book & strategy vaults", href: link("pool.html") },
    { kind: "Page", label: "Execution Receipts", sub: "Fill receipts & cryptographic proofs", href: link("receipts.html") },
    { kind: "Page", label: "Settlement Proofs", sub: "Prove times, batches & L1 state", href: link("proofs.html") },
    { kind: "Page", label: "Protocol Docs", sub: "Mechanics, margin tiers & risk specs", href: link("docs.html") },
  ];

  const render = () => {
    const q = (inp.value || "").trim();
    const ql = q.toLowerCase();
    items = [];
    if (/^#?\d+$/.test(q)) {
      const seq = q.replace("#", "");
      items.push({ kind: "Receipt", label: `Open receipt #${seq}`, sub: "Jump directly to log entry", href: link("receipts.html", "seq=" + seq) });
    }
    for (const m of mkts) {
      if (!ql || m.symbol.toLowerCase().includes(ql)) {
        const px = m.mark != null ? "$" + pxs(m, m.mark) : "—";
        items.push({ kind: "Market", label: m.symbol, sub: px, href: link("index.html", "market=" + encodeURIComponent(m.symbol)) });
      }
    }
    for (const p of basePages) {
      if (!ql || p.label.toLowerCase().includes(ql) || p.sub.toLowerCase().includes(ql)) items.push(p);
    }
    items = items.slice(0, 12);
    if (sel >= items.length) sel = 0;
    setHtml(list, items.map((it, i) => `
      <a class="cmdk-row${i === sel ? " on" : ""}" href="${it.href}" data-i="${i}">
        <span class="cmdk-k">${esc(it.kind)}</span>
        <b>${esc(it.label)}</b>
        <span class="cmdk-s">${esc(it.sub)}</span>
      </a>`).join("") || `<div class="cmdk-empty">No matching markets or pages.</div>`);
  };

  const open = async () => {
    wrap.hidden = false;
    inp.value = "";
    sel = 0;
    render();
    inp.focus();
    if (!mkts.length) {
      try { const s = await api("/v1/markets"); mkts = s.markets || []; render(); } catch (e) {}
    }
  };
  const close = () => { wrap.hidden = true; };

  wrap.addEventListener("click", (e) => { if (e.target === wrap) close(); });
  inp.addEventListener("input", () => { sel = 0; render(); });
  inp.addEventListener("keydown", (e) => {
    if (e.key === "Escape") { close(); return; }
    if (e.key === "ArrowDown") { e.preventDefault(); sel = (sel + 1) % Math.max(1, items.length); render(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); sel = (sel - 1 + Math.max(1, items.length)) % Math.max(1, items.length); render(); }
    else if (e.key === "Enter" && items[sel]) { e.preventDefault(); location.href = items[sel].href; }
  });
  addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (wrap.hidden) open(); else close();
    }
  });
}

let shellCtl = null;

export function openTransfer(kind, from) { shellCtl?.openTransfer(kind, from); }

export async function shell() {
  document.body.insertAdjacentHTML("beforeend", overlays());
  const pop = { menu: $("acct-menu"), dep: $("dep-pop") };
  const btn = { menu: $("acct-btn"), dep: $("faucet") };
  const anchor = { menu: btn.menu, dep: btn.dep };
  let kind = "deposit";
  const setKind = (k) => {
    kind = k;
    $("dep-title").textContent = k === "deposit" ? "Deposit test USDC" : "Withdraw test USDC";
    $("dep-go").textContent = k === "deposit" ? "Deposit" : "Withdraw";
    $("dep-msg").textContent = k === "deposit" ? "Credited immediately by the local sequencer node." : "Paid from free collateral by the local sequencer node.";
  };
  const place = (el, a) => {
    if (!a || matchMedia("(max-width: 719px)").matches) { el.style.right = el.style.top = ""; return; }
    const r = a.getBoundingClientRect();
    el.style.top = r.bottom + 6 + "px";
    el.style.right = Math.max(8, innerWidth - r.right) + "px";
  };
  const toggle = (which, open) => {
    const show = open ?? pop[which].hidden;
    for (const k of Object.keys(pop)) { const on = k === which && show; pop[k].hidden = !on; anchor[k]?.setAttribute("aria-expanded", String(on)); }
    if (!show || which !== "menu") $("reset-confirm").hidden = true;
    if (show) place(pop[which], anchor[which]);
    if (show && which === "dep") { $("dep-amt").focus(); $("dep-amt").select(); }
  };
  for (const k of Object.keys(btn)) btn[k]?.addEventListener("click", (e) => {
    e.stopPropagation();
    if (k === "dep") { if (anchor.dep !== btn.dep) pop.dep.hidden = true; setKind("deposit"); }
    anchor[k] = btn[k];
    toggle(k);
  });
  document.addEventListener("click", (e) => {
    for (const k of Object.keys(pop)) if (!pop[k].hidden && !pop[k].contains(e.target) && !anchor[k]?.contains(e.target)) toggle(k, false);
  });
  addEventListener("keydown", (e) => { if (e.key === "Escape") for (const k of Object.keys(pop)) if (!pop[k].hidden) { toggle(k, false); anchor[k]?.focus(); } });
  addEventListener("resize", () => { for (const k of Object.keys(pop)) if (!pop[k].hidden) place(pop[k], anchor[k]); });

  applyPrefs();
  bindCmdk();
  $("dep-close").onclick = () => toggle("dep", false);

  import("./sfx.js").then((m) => m.wireButtons?.(document), () => {});
  document.addEventListener("pointerdown", (e) => { if (e.target.closest?.(".sh-nav a, .sh-tabbar a, a.ab-ghost, a.ab-pri, .pick")) sfx("tap"); }, { passive: true });

  const me = await browserAccount().catch(() => ({ pk: null, account: null }));
  const has = me.account !== null;
  const name = has ? `Account #${me.account}` : "No account";
  if ($("acct-name")) $("acct-name").textContent = name;
  if ($("acct-key")) $("acct-key").textContent = has ? keyShort(me.pk) : "";
  $("menu-name").textContent = name;
  $("menu-key").textContent = has ? "ed25519:" + me.pk : "Open Trade once to create one";
  if (btn.dep) btn.dep.disabled = !has;
  if (!has) {
    $("copy-key").hidden = true;
    $("reset-key").parentElement.hidden = true;
    pop.menu.querySelector(".menu-sep").hidden = true;
    $("menu-note").textContent = "No session key in this browser. Open Trade once to initialize a key and credit $1,000 test USDC.";
  }
  remember("who", has ? { seed: (localStorage.getItem("nd.seed") || "").slice(0, 16), account: me.account, key: keyShort(me.pk) } : null);
  $("copy-key").onclick = async () => {
    const t = $("copy-key").querySelector("span");
    try { await navigator.clipboard.writeText(me.pk || ""); t.textContent = "Copied"; } catch (e) { t.textContent = "Copy failed"; }
    setTimeout(() => { t.textContent = "Copy session key"; }, 1200);
  };
  $("reset-key").onclick = () => { $("reset-acct").textContent = has ? `Account #${me.account}` : "Current account"; $("reset-confirm").hidden = false; };
  $("reset-no").onclick = () => { $("reset-confirm").hidden = true; };
  $("reset-yes").onclick = () => { try { localStorage.removeItem("nd.seed"); } catch (e) {} location.reload(); };

  shellCtl = {
    openTransfer(k, from) {
      if (!has) return;
      setKind(k);
      anchor.dep = from || btn.dep;
      toggle("dep", true);
    },
  };
  $("dep-form").onsubmit = async (e) => {
    e.preventDefault();
    const amt = parseFloat($("dep-amt").value.replace(/,/g, ""));
    if (!(amt > 0)) { $("dep-msg").textContent = "Enter an amount."; return; }
    $("dep-go").disabled = true;
    try {
      const r = await transfer(me.account, kind, amt);
      $("dep-msg").textContent = r.message;
      if (r.ok) setTimeout(() => toggle("dep", false), 1200);
    } finally { $("dep-go").disabled = false; }
  };

  startStatus(me);
  return me;
}

export const header = () => shell();

export async function transfer(account, kind, amount) {
  try {
    const r = await post(kind === "deposit" ? "/v1/dev/credit" : "/v1/dev/withdraw", { account, amount: Math.round(amount * 1e6) });
    const rej = (r.events || []).find((x) => /Rejected/.test(x.type));
    if (rej) { sfx("error"); return { ok: false, message: `Refused: ${rej.reason || rej.type}.` }; }
    sfx(kind);
    dispatchEvent(new CustomEvent("nd:transfer", { detail: { kind, amount } }));
    return { ok: true, message: `${kind === "deposit" ? "Deposited" : "Withdrew"} ${usd(amount)} test USDC (entry #${fmt(r.seq, 0)}).` };
  } catch (e) { sfx("error"); return { ok: false, message: e.message }; }
}

function startStatus(me) {
  const st = { proofs: null, ok: false, operator: null };
  if (PAGE === "docs") {
    const html = `<span>Neodymium specification v1.0</span>`;
    if (setHtml($("status"), html)) remember("status:" + PAGE, html);
    return;
  }
  const paint = () => {
    const p = st.proofs;
    const conn = `<span class="st-conn${live.connected ? "" : " wait"}"><i aria-hidden="true"></i>${live.connected ? "Connected" + (live.ack != null ? ` ${fmt(live.ack, 0)} ms` : "") : st.ok ? "Reconnecting" : "Offline"}</span>`;
    const head = p?.head_seq != null ? `<span>Sequencer <b>#${fmt(p.head_seq, 0)}</b></span>` : "";
    const proven = p?.proven_seq != null ? `<span>Proven <b>#${fmt(p.proven_seq, 0)}</b></span>` : "";
    const l1 = p?.l1 && !p.error;
    const fin = p?.batches != null
      ? l1 ? `<span class="st-hide-md">L1 final <b>batch ${fmt(p.batches, 0)}</b>${p.last_batch_at ? " " + ago(p.last_batch_at) : ""}</span>`
        : `<span class="st-hide-md">${p.l1 ? "L1 unreachable," : "Verified locally,"} <b>batch ${fmt(p.batches, 0)}</b></span>`
      : "";
    const sp = `<span class="st-sp"></span>`;
    let items;
    if (PAGE === "pool") {
      items = [conn, `<span>NAV updated <b>every block</b></span>`, p?.batches != null ? `<span class="st-hide-md">L1 custody <b>batch ${fmt(p.batches, 0)}</b></span>` : "", sp];
    } else if (PAGE === "receipts") {
      items = [conn, head, proven, fin, sp, st.operator ? `<span class="st-right">Operator key <b>ed25519:${st.operator.slice(0, 4)}…${st.operator.slice(-4)}</b></span>` : ""];
    } else if (PAGE === "proofs") {
      items = [conn, `<span>Verifier <b>${l1 ? "Groth16 on L1" : "Groth16, local"}</b></span>`, `<span>Proof system <b>Groth16, BN254</b></span>`, sp];
    } else {
      items = [conn, head, proven, fin, sp, `<span class="st-right">Prices marked to oracle index</span>`];
    }
    const html = items.join("");
    if (setHtml($("status"), html)) remember("status:" + PAGE, html);
  };
  const pollProofs = async () => {
    const t0 = performance.now();
    try { st.proofs = await api("/v1/proofs"); live.ack = performance.now() - t0; st.ok = true; }
    catch (e) { st.ok = false; st.proofs = null; }
    paint();
    dispatchEvent(new CustomEvent("nd:proofs", { detail: st.proofs }));
  };
  if (PAGE === "receipts") {
    fetch(NODE + "/v1/replication/genesis").then((r) => r.arrayBuffer()).then((b) => {
      const g = new Uint8Array(b);
      if (g.length >= 32) { st.operator = hex(g.subarray(g.length - 32)); paint(); }
    }).catch(() => {});
  }
  const connect = () => {
    if (live.ws && (live.ws.readyState === WebSocket.OPEN || live.ws.readyState === WebSocket.CONNECTING)) return;
    let ws;
    try { ws = new WebSocket(NODE.replace(/^http/, "ws") + "/v1/stream" + (me.account !== null ? "?account=" + me.account : "")); }
    catch (e) { setTimeout(connect, 2000); return; }
    live.ws = ws;
    ws.onopen = () => { live.connected = true; paint(); };
    ws.onmessage = (msg) => {
      let v; try { v = JSON.parse(msg.data); } catch (e) { return; }
      if (v.type === "Snapshot") { live.snapshot = v.data; return; }
      for (const fn of live.handlers) { try { fn(v); } catch (e) { console.error(e); } }
    };
    ws.onerror = () => { try { ws.close(); } catch (e) {} };
    ws.onclose = () => { if (live.ws === ws) live.ws = null; live.connected = false; paint(); setTimeout(connect, 1000); };
  };
  pollProofs(); connect();
  setInterval(() => { if (!document.hidden) pollProofs(); }, 1500);
  document.addEventListener("visibilitychange", () => { if (!document.hidden) { connect(); pollProofs(); } });
}
