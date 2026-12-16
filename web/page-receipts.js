import { coveringBatch, reportStatus } from "./settlement.js";
import { $, api, optional, shell, snapshot, setHtml, swap, empty, link, esc, fmt, usd, micro, pxs, qtys, coin, hms, dur, NODE, Q, sfx, poll } from "./common.js";
import { loadReceipt, receiptLabel, receiptStatus, verifyCurrentReceipt } from "./receipt.js";

const me = await shell();
const DAY = 86_400_000, PAGE = 50;
let markets = {}, fills = [], provenSeq = null, proofs = null, batches = [], current = null, data = null, loaded = false;
let filter = "all", query = "", page = 0, verified = null;
current = Number(new URLSearchParams(location.search).get("seq")) || null;

const TINT = { BTC: "#8A5A1E", ETH: "#3E4A86", SOL: "#1F6B52", NVDA: "#3F5E12", XAU: "#7A6224", TSLA: "#7A2E35", SPY: "#2C5378" };
const tint = (sym) => TINT[sym] || `hsl(${[...sym].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7)} 40% 30%)`;
const md = (t) => new Date(t).toLocaleDateString("en-US", { month: "short", day: "numeric" });
const ms3 = (t) => `${hms(t)}.${String(new Date(t).getMilliseconds()).padStart(3, "0")}`;
const LABEL = { seq: "No report", proven: "Proof reported", final: "L1 reported" };
const DOT = { seq: "d-empty", proven: "d-ring", final: "d-fill" };

const batchOf = (seq) => coveringBatch(batches, seq);
const stateOf = (seq) => reportStatus(batchOf(seq));

function paintStrip() {
  const cut = Date.now() - 30 * DAY;
  const recent = fills.filter((f) => f.tick >= cut);
  const trunc = fills.length >= 500 && fills[fills.length - 1]?.tick > cut ? "≥" : "";
  const n = { seq: 0, proven: 0, final: 0 };
  const toL1 = [];
  for (const f of recent) {
    const s = stateOf(f.seq);
    n[s]++;
    if (s === "final") { const b = batchOf(f.seq); if (b?.at) toL1.push(b.at - f.tick); }
  }
  toL1.sort((x, y) => x - y);
  $("s-n").textContent = me.account === null ? "–" : trunc + fmt(recent.length, 0);
  $("s-wait").textContent = me.account === null ? "–" : fmt(n.seq, 0);
  $("s-pro").textContent = me.account === null ? "–" : fmt(n.proven, 0);
  $("s-fin").textContent = me.account === null ? "–" : fmt(n.final, 0);
  $("s-med").textContent = toL1.length ? dur(toL1[toL1.length >> 1]) : "–";
  $("s-fee").textContent = me.account === null ? "–" : usd(0);
}

const FILTERS = [["all", "All"], ["seq", "No report"], ["proven", "Proof reported"], ["final", "L1 reported"]];
function paintFilters() {
  const n = { all: fills.length, seq: 0, proven: 0, final: 0 };
  for (const f of fills) n[stateOf(f.seq)]++;
  setHtml($("filters"), FILTERS.map(([k, t]) => `<button type="button" class="tab${filter === k ? " on" : ""}" role="tab" aria-selected="${filter === k}" data-f="${k}">${t} <span class="tab-n m">${fmt(n[k], 0)}</span></button>`).join(""));
}
$("filters").onclick = (e) => { const b = e.target.closest("[data-f]"); if (!b) return; filter = b.dataset.f; page = 0; paintFilters(); paintList(true); };
$("q").addEventListener("input", () => { query = $("q").value.trim().toLowerCase(); page = 0; paintList(true); });
$("q").addEventListener("keydown", (e) => {
  if (e.key !== "Enter") return;
  const s = parseInt($("q").value.replace(/[#,\s]/g, ""), 10);
  if (s > 0 && /^#?[\d,]+$/.test($("q").value.trim())) show(s, true);
});
$("prev").onclick = () => { page = Math.max(0, page - 1); paintList(true); };
$("next").onclick = () => { page++; paintList(true); };

function visible() {
  return fills.filter((f) => {
    if (filter !== "all" && stateOf(f.seq) !== filter) return false;
    if (!query) return true;
    const q = query.replace(/^#/, "").replace(/,/g, "");
    const b = batchOf(f.seq);
    return String(f.seq).includes(q) || markets[f.market].symbol.toLowerCase().includes(query) || (b && String(b.batch).includes(q));
  });
}

function rowHtml(f) {
  const m = markets[f.market], sym = coin(m), s = stateOf(f.seq), b = batchOf(f.seq);
  const buy = f.side === "buy";
  return `<div class="rx-tr rx-row" role="row" tabindex="0" data-seq="${f.seq}" aria-current="${f.seq === current}">
    <div class="rx-td l" role="cell"><span class="m">#${fmt(f.seq, 0)}</span><small class="m">${md(f.tick)} ${hms(f.tick)}</small></div>
    <div class="rx-td l" role="cell"><span class="rx-sym"><span class="rx-mk m" aria-hidden="true" style="--tint:${tint(sym)}">${esc(sym.slice(0, 3))}</span><span><b>${esc(m.symbol)}</b><small style="color:var(--${buy ? "buy" : "sell"})">${buy ? "Buy" : "Sell"} · <span class="dim">${f.role === "maker" ? "Maker" : "Taker"}${f.rpi ? ", RPI" : ""}</span></small></span></span></div>
    <div class="rx-td m" role="cell">${pxs(m, f.price)}</div>
    <div class="rx-td m" role="cell">${qtys(m, f.qty)}</div>
    <div class="rx-td m g" role="cell">${usd(0)}</div>
    <div class="rx-td m g" role="cell">${b ? fmt(b.batch, 0) : "—"}</div>
    <div class="rx-td l" role="cell"><span class="rx-trk"><i class="d-fill"></i><u class="${s === "seq" ? "c-off" : "c-on"}"></u><i class="${DOT[s]}"></i><u class="${s === "final" ? "c-on" : "c-off"}"></u><i class="${s === "final" ? "d-fill" : "d-empty"}"></i><em style="color:${s === "seq" ? "var(--dim)" : "var(--ab-ink2)"}">${LABEL[s]}</em></span></div>
  </div>`;
}

function paintList(changed) {
  if (me.account === null) {
    setHtml($("rows"), empty("user", "No session account", "Open Trade to initialize an account, or type a log entry number in the search box and press Enter.", `<a class="ab-ghost sm" href="${link("index.html")}">Open Trade</a>`));
    $("count").textContent = "";
    $("prev").disabled = $("next").disabled = true;
    return;
  }
  const list = visible();
  const pages = Math.max(1, Math.ceil(list.length / PAGE));
  page = Math.min(page, pages - 1);
  const shown = list.slice(page * PAGE, page * PAGE + PAGE);
  $("count").textContent = list.length ? `Showing ${fmt(page * PAGE + 1, 0)}–${fmt(page * PAGE + shown.length, 0)} of ${fmt(list.length, 0)} fills` : "";
  $("prev").disabled = page === 0;
  $("next").disabled = page >= pages - 1;

  $("count").parentElement.hidden = pages <= 1;
  const html = !fills.length
    ? empty("receipt", "No fills recorded", "Executed trades appear here with verifiable receipts.", `<a class="ab-ghost sm" href="${link("index.html")}">Open Trade</a>`)
    : !list.length ? empty("list", "No matching fills", "Change the settlement filter or the search text. Press Enter on a number to open that log entry.")
      : `<div class="rx-tbl" role="table"><div class="rx-tr rx-th" role="row"><span class="l" role="columnheader">Fill</span><span class="l" role="columnheader">Market</span><span role="columnheader">Price</span><span role="columnheader">Size</span><span role="columnheader">Fee</span><span role="columnheader">Batch</span><span class="l st" role="columnheader">Settlement</span></div>${shown.map(rowHtml).join("")}</div>`;
  if (changed) swap($("rows"), html); else setHtml($("rows"), html);
}
$("rows").addEventListener("click", (e) => { const r = e.target.closest(".rx-row"); if (r) show(Number(r.dataset.seq), true); });
$("rows").addEventListener("keydown", (e) => {
  const r = e.target.closest(".rx-row"); if (!r) return;
  if (e.key === "Enter") { show(Number(r.dataset.seq), true); return; }
  if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
  const n = e.key === "ArrowDown" ? r.nextElementSibling : r.previousElementSibling;
  if (n?.classList.contains("rx-row")) { e.preventDefault(); n.focus(); show(Number(n.dataset.seq), true); }
});

$("csv").onclick = () => {
  const list = visible();
  if (!list.length) return;
  const rows = [["seq", "time", "market", "side", "role", "price", "size", "fee", "batch", "settlement"], ...list.map((f) => {
    const m = markets[f.market], b = batchOf(f.seq);
    return [f.seq, new Date(f.tick).toISOString(), m.symbol, f.side, f.role + (f.rpi ? " rpi" : ""), pxs(m, f.price).replace(/,/g, ""), qtys(m, f.qty).replace(/,/g, ""), "0", b ? b.batch : "", LABEL[stateOf(f.seq)]];
  })];
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([rows.map((r) => r.join(",")).join("\n")], { type: "text/csv" }));
  a.download = `neodymium-receipts-${me.account}.csv`;
  a.click();
};

function priceCtx(d, candles) {
  const { fill: f, m, r } = d;
  const lo0 = r.tick - 120_000, hi0 = r.tick + 120_000;
  const cs = (candles || []).filter((c) => c.t + 60_000 > lo0 && c.t < hi0);
  const note = f.rpi ? "filled inside the spread (RPI)" : f.taker ? "crossed the spread" : "rested on the book";
  const head = `<div class="line"><span class="sh">Mark price around the fill, ±2 min</span><span class="m lbl">${note}</span></div>`;
  if (cs.length < 2) return `<div class="sec rx-px">${head}<div class="rx-pxbox"><div class="ch-empty">No minute marks kept around this fill.</div></div></div>`;
  const px = f.parts > 1 ? f.avg : f.price;
  let lo = px, hi = px;
  for (const c of cs) { lo = Math.min(lo, c.l); hi = Math.max(hi, c.h); }
  const pad = Math.max((hi - lo) * 0.15, 1); lo -= pad; hi += pad;
  const X = (t) => (Math.max(0, Math.min(1, (t - lo0) / 240_000)) * 300).toFixed(1);
  const Y = (v) => (8 + ((hi - v) / (hi - lo)) * 84).toFixed(2);
  const pts = cs.map((c) => ({ t: Math.min(hi0, c.t + 60_000), c }));
  const mid = pts.map((p, i) => (i ? "L" : "M") + X(p.t) + " " + Y(p.c.c)).join("");
  const band = pts.map((p, i) => (i ? "L" : "M") + X(p.t) + " " + Y(p.c.h)).join("") + pts.slice().reverse().map((p) => "L" + X(p.t) + " " + Y(p.c.l)).join("") + "Z";
  const col = `var(--${f.mySide === "buy" ? "buy" : "sell"})`;
  return `<div class="sec rx-px">${head}
    <div class="rx-pxbox"><i class="g" style="top:33%"></i><i class="g" style="top:66%"></i>
      <svg aria-hidden="true" viewBox="0 0 300 100" preserveAspectRatio="none"><path class="band" d="${band}"/><path class="mid" d="${mid}" vector-effect="non-scaling-stroke"/></svg>
      <i class="vl"></i><span class="pt" style="top:${Y(px)}%;background:${col}"></span><span class="tag m" style="top:${Y(px)}%">${pxs(m, px)}</span>
    </div>
    <div class="m lbl rx-ax"><span>−2 min</span><span>fill</span><span>+2 min</span></div></div>`;
}

const ICONS = {
  ok: `<svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="var(--buy)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 6.2 5 8.5l4.5-5"/></svg>`,
  bad: `<svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="var(--sell)" stroke-width="1.8" stroke-linecap="round"><path d="M3 3l6 6M9 3l-6 6"/></svg>`,
  skip: `<svg aria-hidden="true" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="var(--warn)" stroke-width="1.8" stroke-linecap="round"><path d="M3 6h6"/></svg>`,
};

function asideHtml(d, candles) {
  const { r, fill: f, m } = d;
  const b = batchOf(d.seq) ?? r.settlement;
  const s = reportStatus(b), batchNo = b?.batch;
  const head = `<div class="ph rx-head"><span style="font-weight:600">Fill <span class="m">#${fmt(d.seq, 0)}</span></span><span class="rx-st"><i class="${DOT[s]}"></i>${LABEL[s]}</span></div>`;
  const facts = f && m
    ? `<div class="rx-facts">
        <div><span class="sh">Market</span><span>${esc(m.symbol)} <span style="color:var(--${f.mySide === "buy" ? "buy" : "sell"})">${f.mySide === "buy" ? "Buy" : "Sell"}</span></span></div>
        <div><span class="sh">Executed</span><span class="m">${md(r.tick)}, ${ms3(r.tick)}</span></div>
        <div><span class="sh">Price × size</span><span class="m">${pxs(m, f.parts > 1 ? f.avg : f.price)} × ${qtys(m, f.qty)}</span></div>
        <div><span class="sh">Fee · role</span><span class="m">${usd(0)} · ${f.taker ? "Taker" : "Maker"}${f.rpi ? ", RPI" : ""}</span></div>
      </div>`
    : `<div class="rx-facts"><div><span class="sh">Log entry</span><span>No fill in this entry</span></div><div><span class="sh">Recorded</span><span class="m">${md(r.tick)}, ${ms3(r.tick)}</span></div></div>`;
  const t = f?.timing;
  const delay = t?.sequenced && t.released ? Math.max(0, t.released - t.sequenced) : null;
  const local = proofs && !proofs.l1;
  const steps = [
    { k: "Sequenced", d: `Log entry #${fmt(d.seq, 0)}${delay != null ? ` · taker delay ${fmt(delay, 0)} ms` : ""}`, dot: "d-fill", line: s === "seq" ? "c-off" : "c-on", on: true },
    s === "seq"
      ? { k: "No report", d: provenSeq != null && d.seq > provenSeq ? `Queued, ${fmt(Math.max(0, d.seq - provenSeq), 0)} entries until the prover reaches it` : "No matching custody report available", dot: "d-empty", line: "c-off", on: false }
      : { k: "Proof reported", d: `Batch ${batchNo != null ? fmt(batchNo, 0) : "–"} · Groth16 settlement${b?.prove_ms != null ? ` · ${dur(b.prove_ms)}` : ""}`, dot: DOT[s], line: s === "final" ? "c-on" : "c-off", on: true },
    { k: "L1 reported", d: s === "final" ? `Batch ${fmt(b.batch, 0)} reported on L1` : local ? "This node runs without an L1 rollup" : "After the batch is reported on L1", dot: s === "final" ? "d-fill" : "d-empty", line: "", on: s === "final" },
  ];
  const timeline = `<div class="sec"><span class="sh">Settlement</span><div class="rx-steps">${steps.map((x) => `<div class="rx-step"><div><i class="${x.dot}"></i><u class="${x.line}" style="${x.line ? "" : "background:transparent"}"></u></div><div><span style="color:${x.on ? "var(--ink)" : "var(--dim)"}">${x.k}</span><span class="hash">${esc(x.d)}</span></div></div>`).join("")}</div></div>`;
  const later = r.later || [], cp = r.checkpoint;
  const chainRows = [["entry", r.entry_hash], ["prev log", r.prev_log_hash], ["log", r.log_hash]];
  if (later.length) chainRows.push(["…", `${fmt(later.length, 0)} later ${later.length === 1 ? "entry" : "entries"}`]);
  const chain = `<div class="sec"><div class="line"><span class="sh">Hash chain</span><span class="m lbl">${cp ? `${fmt(later.length, 0)} entries to checkpoint #${fmt(cp.last_seq, 0)}` : "awaiting checkpoint"}</span></div>
    <div class="rx-path m">${chainRows.map(([k, h]) => `<div><span>${k}</span><span></span><span title="${esc(h)}">${esc(h || "–")}</span></div>`).join("")}<div class="root"><span>checkpoint</span><span></span><span title="${esc(cp?.log_hash || "")}">${esc(cp?.log_hash || "Not yet signed")}</span></div></div></div>`;
  const ctx = f && m ? priceCtx(d, candles) : "";
  let checks = "";
  if (verified?.receipt === d.r) {
    checks = `<div class="rx-checks">${verified.lines.map(([k, txt]) => `<span>${ICONS[k] || ICONS.skip}${esc(txt)}</span>`).join("")}<span class="m lbl">Checked in your browser in ${fmt(verified.ms, 0)} ms</span></div>`;
  }
  const btn = verified?.receipt === d.r
    ? `<button type="button" class="ab-ghost rx-verify" data-verify>${receiptLabel[verified.status]} · run again</button>`
    : `<button type="button" class="ab-pri rx-verify" data-verify>Verify this receipt</button>`;
  return `${head}${facts}${timeline}${chain}${ctx}<div class="sec">${checks}${btn}</div>`;
}

let candleCache = null;
async function show(seq, push) {
  current = seq;
  if (push) history.replaceState(null, "", `receipts.html${Q ? Q + "&" : "?"}seq=${seq}${location.hash}`);
  for (const r of $("rows").querySelectorAll(".rx-row")) r.setAttribute("aria-current", String(Number(r.dataset.seq) === seq));
  data = null;
  setHtml($("aside"), `<div class="ph rx-head"><span style="font-weight:600">Fill <span class="m">#${fmt(seq, 0)}</span></span></div>${empty("receipt", "Loading receipt", "Fetching the log entry, hash chain and checkpoint.")}`);
  if (push && matchMedia("(max-width: 1180px)").matches) $("aside").scrollIntoView({ block: "start", behavior: "smooth" });
  try {
    if (!Object.keys(markets).length) ({ markets } = await snapshot());
    const d = await loadReceipt({ node: NODE, seq, account: me.account, markets });
    if (current !== seq) return;
    data = d;
    candleCache = null;
    if (d.fill && d.m) {
      const mins = Math.min(1500, Math.ceil((Date.now() - d.r.tick) / 60_000) + 4);
      const c = await optional(`/v1/candles/${d.fill.market}?interval=1m&source=mark&limit=${mins}`);
      if (current !== seq) return;
      candleCache = c?.candles || [];
    }
    swap($("aside"), asideHtml(d, candleCache));
  } catch (e) {
    setHtml($("aside"), `<div class="ph rx-head"><span style="font-weight:600">Fill <span class="m">#${fmt(seq, 0)}</span></span></div>${empty("receipt", `Receipt #${fmt(seq, 0)} unavailable`, esc(e.message) + ". The sequencer keeps receipts for recent log entries only.")}`);
  }
}
const repaintAside = () => { if (data && data.seq === current) setHtml($("aside"), asideHtml(data, candleCache)); };
$("aside").addEventListener("click", async (e) => {
  if (!e.target.closest("[data-verify]") || !data) return;
  const d = data, t0 = performance.now();
  const btn = e.target.closest("[data-verify]");
  btn.disabled = true; btn.textContent = "Checking…";
  const lines = await verifyCurrentReceipt(NODE, d.r);
  if (data !== d || current !== d.seq) return;
  const status = receiptStatus(lines);
  verified = { receipt: d.r, lines, status, ms: performance.now() - t0 };
  sfx(status === "verified" ? "toggle" : "error");
  repaintAside();
  $("aside").querySelector("[data-verify]")?.scrollIntoView({ block: "nearest" });
});

addEventListener("nd:proofs", (e) => {
  const p = e.detail; if (!p) return;
  proofs = p;
  if (p.proven_seq != null && p.proven_seq !== provenSeq) { provenSeq = p.proven_seq; if (loaded) { paintStrip(); paintFilters(); paintList(false); repaintAside(); } }
});

let lastBatches = 0;
async function refresh() {
  try {
    const [{ markets: mk }, h] = await Promise.all([snapshot(), me.account !== null ? api(`/v1/account/${me.account}/history?limit=500`) : null]);
    markets = mk;
    fills = (h?.fills || []).filter((f) => markets[f.market]);
  } catch (e) {
    if (!loaded) setHtml($("rows"), empty("plug", "Sequencer unreachable", esc(e.message) + ". Reconnecting automatically."));
    return;
  }
  if (Date.now() - lastBatches > 8000) {
    const b = await optional("/v1/proofs/batches?limit=2000");
    if (b) { batches = (Array.isArray(b) ? b : b.batches || []).slice().sort((x, y) => x.batch - y.batch); lastBatches = Date.now(); }
  }
  const first = !loaded;
  loaded = true;
  paintStrip();
  paintFilters();
  paintList(false);
  if (first) {
    if (current) show(current, false);
    else if (fills.length) show(fills[0].seq, false);
    else setHtml($("aside"), `<div class="ph rx-head"><span style="font-weight:600">Fill</span></div>${empty("receipt", "Select a fill", "Its settlement, hash chain and browser verification appear here.")}`);
  } else repaintAside();
}

refresh();
poll(refresh, 4000);
