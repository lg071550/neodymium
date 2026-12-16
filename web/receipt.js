const MON = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const two = (n) => String(n).padStart(2, "0");
const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const fmt = (v, d) => Number(v).toLocaleString("en-US", { minimumFractionDigits: d, maximumFractionDigits: d });
const usd = (v) => (v < 0 ? "-$" : "$") + fmt(Math.abs(v), 2);
const dec = (step) => (step >= 1 ? 0 : step >= 0.1 ? 1 : step >= 0.01 ? 2 : 3);
const coin = (m) => m.symbol.split("-")[0];
const pxs = (m, t) => fmt(t * m.tick_usd, dec(m.tick_usd));
const qtys = (m, lots) => fmt(lots * m.lot_size, dec(m.lot_size));
const ms = (x) => (Math.abs(x) >= 100 ? x.toFixed(0) : x.toFixed(1)) + " ms";
const plus = (x) => (x >= 0 ? "+" : "-") + ms(Math.abs(x));
const clock = (t) => { const d = new Date(t); return `${two(d.getUTCHours())}:${two(d.getUTCMinutes())}:${two(d.getUTCSeconds())}.${String(d.getUTCMilliseconds()).padStart(3, "0")}`; };
const when = (t) => { const d = new Date(t); return `${d.getUTCDate()} ${MON[d.getUTCMonth()]} ${d.getUTCFullYear()}, ${two(d.getUTCHours())}:${two(d.getUTCMinutes())}:${two(d.getUTCSeconds())} UTC`; };
const shortHash = (h) => (h && h.length > 20 ? h.slice(0, 8) + "…" + h.slice(-8) : h || "–");

const LOGO = `<svg aria-hidden="true" width="28" height="28" viewBox="0 0 24 24" fill="none"><path d="M5.5 15V11.5a6.5 6.5 0 0 1 13 0V15" stroke="var(--accent)" stroke-width="5"/><path d="M5.5 21.5V17M18.5 21.5V17" stroke="var(--ink)" stroke-width="5"/></svg>`;
const CLOCK = `<svg aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M8 2a6 6 0 1 0 6 6"/><path d="M8 5v3l2 1.5"/></svg>`;
const CHECK = `<svg aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6"/><path d="M5.6 8.2l1.7 1.7 3.2-3.5"/></svg>`;
const COPY = `<svg aria-hidden="true" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8" height="8" rx="1.8"/><path d="M10.5 3.2V3a1 1 0 0 0-1-1H3.5a1.5 1.5 0 0 0-1.5 1.5V9.5a1 1 0 0 0 1 1h.2"/></svg>`;

export function sentRecord(seq) {
  try { return JSON.parse(localStorage.getItem("nd.sent") || "{}")[seq] || null; } catch (e) { return null; }
}

export function recordSent(seq, signed, rtt, label) {
  try {
    const all = JSON.parse(localStorage.getItem("nd.sent") || "{}");
    all[seq] = [signed, rtt, label || ""];
    const keys = Object.keys(all).map(Number).sort((a, b) => a - b);
    for (const k of keys.slice(0, Math.max(0, keys.length - 300))) delete all[k];
    localStorage.setItem("nd.sent", JSON.stringify(all));
  } catch (e) {  }
}

async function getJson(node, path) {
  const r = await fetch(node + path);
  const v = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(v.error || `${path}: ${r.status}`);
  return v;
}

export async function loadReceipt({ node, seq, account, markets }) {
  const r = await getJson(node, `/v1/receipt/${seq}`);
  const fills = r.fills || [];
  const mineOf = (f) => (f.taker_account === account ? f.taker_order : f.maker_account === account ? f.maker_order : null);
  let first = fills.find((f) => account != null && mineOf(f) != null);
  const viewer = !first;
  first ||= fills[0];
  let fill = null;
  if (first) {
    const myOrder = viewer ? first.taker_order : mineOf(first);
    const taker = viewer || first.taker_order === myOrder;
    const parts = fills.filter((f) => (taker ? f.taker_order : f.maker_order) === myOrder);
    const qty = parts.reduce((s, f) => s + f.qty, 0);
    const quote = parts.reduce((s, f) => s + Number(f.quote || 0), 0);
    const avg = parts.reduce((s, f) => s + f.price * f.qty, 0) / Math.max(1, qty);
    const side = taker ? first.side : first.side === "buy" ? "sell" : "buy";
    fill = { ...first, order: myOrder, taker, viewer, parts: parts.length, qty, quote, avg, mySide: side };
  }
  let order = null;
  if (fill) { try { order = await getJson(node, `/v1/order/${fill.order}`); } catch (e) {  } }
  const m = fill ? markets[fill.market] : null;
  const sent = order?.placed_seq != null ? sentRecord(order.placed_seq) : null;
  return { r, fill, order, m, sent, seq: r.seq ?? seq };
}

function priceCheck(f, m) {
  const buy = f.mySide === "buy";
  const bid = f.best_bid, ask = f.best_ask, p = f.avg;
  if (bid == null || ask == null) {
    return `<section class="rc-sec" aria-label="Price check"><div class="rc-hl"><h2>Price check</h2><span class="dim">No public quote on ${bid == null && ask == null ? "either side" : bid == null ? "the bid" : "the ask"}</span></div>
      <p>The public book had no ${bid == null ? "bid" : "ask"} just before this entry, so there is nothing to compare the fill with.</p></section>`;
  }
  const better = buy ? ask - p : p - bid;
  const perCoin = Math.abs(better) * m.tick_usd;
  const head = better > 0.0001 ? `<span class="up" style="font-weight:500">${usd(perCoin)} per ${esc(coin(m))} better than the public book</span>`
    : better < -0.0001 ? `<span class="dim" style="font-weight:500">${usd(perCoin)} per ${esc(coin(m))} through the best public price</span>`
    : `<span class="dim" style="font-weight:500">At the best public price</span>`;
  const lo = Math.min(bid, p), hi = Math.max(ask, p), span = Math.max(1e-9, hi - lo);
  const at = (x) => 10 + ((x - lo) / span) * 76;
  const pf = at(p), pb = at(bid), pa = at(ask);
  const band = better > 0.0001 ? (buy ? [pf, pa] : [pb, pf]) : null;
  const fillTxt = pxs(m, p);
  const where = better > 0 ? (buy ? "inside the ask" : "inside the bid") : "at or through the public price";
  const note = f.rpi ? "Filled by a retail-only quote. Those are used only when they beat the public book by at least one tick."
    : f.taker ? "Filled against the public order book." : "Your resting order was filled by an incoming taker.";
  const moved = f.book_moved ? " The public book changed earlier in the same entry; the quotes shown are from just before the entry." : "";
  return `<section class="rc-sec" aria-label="Price check">
    <div class="rc-hl"><h2>Price check</h2>${head}</div>
    <div class="rc-line" role="img" aria-label="Your fill at ${esc(fillTxt)} against the best public bid ${esc(pxs(m, bid))} and ask ${esc(pxs(m, ask))}, ${where}">
      <span class="rc-rail"></span>
      ${band ? `<span class="rc-band" style="left:${band[0].toFixed(2)}%;width:${Math.max(0.5, band[1] - band[0]).toFixed(2)}%;background:var(--${buy ? "buy" : "sell"})"></span>` : ""}
      <span class="rc-tick" style="left:${pb.toFixed(2)}%"></span>
      <span class="rc-tick" style="left:${pa.toFixed(2)}%"></span>
      <span class="rc-pt" style="left:${pf.toFixed(2)}%"></span>
      <span class="rc-lab top" style="left:${pf.toFixed(2)}%"><span>${f.viewer ? "Fill" : "Your fill"}</span><span>${esc(fillTxt)}</span></span>
      <span class="rc-lab bot" style="left:${pb.toFixed(2)}%">Best public bid<span>${esc(pxs(m, bid))}</span></span>
      <span class="rc-lab bot" style="left:${pa.toFixed(2)}%">Best public ask<span>${esc(pxs(m, ask))}</span></span>
    </div>
    <p>${esc(note + moved)}</p></section>`;
}

function timing(d) {
  const { fill: f, order, sent } = d;
  if (!f.taker) {
    const since = order?.accepted_tick;
    return `<section class="rc-sec timing" aria-label="Timing">
      <div class="rc-hl"><h2>Timing</h2><span class="dim">${since ? ms(d.r.tick - since).replace(" ms", "") + " ms resting before the fill" : "Resting order"}</span></div>
      <p>Your order was resting on the book, so no taker delay applied to it. The delay protects resting orders like this one from fast takers.</p></section>`;
  }
  const t = f.timing;
  if (!t || !t.sequenced) return "";
  const signed = sent ? sent[0] : null;
  const base = signed ?? t.sequenced;
  const filled = t.filled ?? d.r.tick;
  const delay = Math.max(0, (t.released ?? t.sequenced) - t.sequenced);
  const cls = order?.class || f.taker_class || "";
  const band = delay > 0 ? `${Math.round(delay)} ms ${esc(cls)} taker delay` : "No taker delay";
  return `<section class="rc-sec timing" aria-label="Timing">
    <div class="rc-hl"><h2>Timing</h2><span class="dim">${ms(filled - base)} from ${signed ? "signature" : "sequencing"} to fill</span></div>
    <div class="rc-delay" aria-hidden="true"><i></i><span>${band}</span><i style="background:var(--${f.mySide === "buy" ? "buy" : "sell"})"></i></div>
    <div class="rc-grid">
      <div><small>${signed ? "Signed" : "Sequenced"}</small><span>${clock(base)}</span></div>
      <div><small>Acknowledged</small><span>${sent ? plus(sent[1]) : signed ? "–" : "+0 ms"}</span></div>
      <div><small>Released</small><span>${t.released ? plus(t.released - base) : "–"}</span></div>
      <div><small>Filled</small><span>${plus(filled - base)}</span></div>
    </div></section>`;
}

function typeLabel(d) {
  const o = d.order, f = d.fill;
  if (d.sent?.[2]) return d.sent[2];
  if (!o) return f.taker ? "Taker order" : "Resting order";
  if (o.trigger_price != null) return "Triggered order";
  if (!f.taker) return o.tif === "PostOnly" ? "Post-only limit order" : "Limit order";
  return { Ioc: "IOC limit order", Fok: "Fill-or-kill order", Gtc: "Limit order" }[o.tif] || "Order";
}

export function receiptHtml(d, opts = {}) {
  const { r, fill: f, m } = d;
  const seqTxt = fmt(d.seq, 0);
  const st = r.settlement || {};
  const proven = st.status === "proven";
  const status = proven
    ? `<span class="rc-status up">${CHECK}Proven · batch ${fmt(st.batch, 0)}</span>`
    : `<span class="rc-status warn">${CLOCK}Proof in progress</span>`;
  let headline = `<p class="rc-big">Log entry ${seqTxt}</p><p class="dim">${r.ack ? esc(r.ack) + " · " : ""}No fill in this entry</p>`;
  let check = "", time = "";
  if (f && m) {
    const verb = f.viewer ? (f.mySide === "buy" ? "Taker bought" : "Taker sold") : f.mySide === "buy" ? "Bought" : "Sold";
    const avg = f.parts > 1 ? f.avg : f.price;
    const value = f.quote / 1e6;
    const cls = d.order?.class || (f.taker ? f.taker_class : null);
    headline = `<p class="rc-big"><span class="${f.mySide === "buy" ? "up" : "down"}">${verb}</span> ${qtys(m, f.qty)} ${esc(m.symbol)}<br>at ${f.parts > 1 ? "avg. " : ""}${pxs(m, avg)}</p>
      <p class="dim">${esc(typeLabel(d))}${cls ? " · " + esc(cls) : ""}${f.rpi ? " · retail-only quote" : ""} · ${usd(value)} · no fee${f.parts > 1 ? ` · ${f.parts} fills` : ""}</p>`;
    check = priceCheck(f, m);
    time = timing(d);
  }
  const cp = r.checkpoint;
  const sig = cp ? "ed25519:" + cp.sig.slice(0, 8) + "…" + cp.sig.slice(-4) : null;
  const rows = [
    ["Sequence number", seqTxt],
    ["Ingest-log hash", shortHash(r.log_hash), r.log_hash],
    ["Checkpoint signature", sig || "Not yet checkpointed", cp?.sig],
    ...(f && m && f.mark != null ? [["Mark at fill", pxs(m, f.mark)]] : []),
    ["Settlement batch", proven ? fmt(st.batch, 0) : "Not yet proven"],
    ["Validity proof", proven ? `Groth16 · proven${st.l1 ? " on L1" : " locally"}` : "Groth16 · proving", null, proven ? "var(--accent)" : "var(--warn)"],
  ];
  const back = opts.back === "link"
    ? `<a href="index.html${location.search}">Back to trading</a>`
    : `<button type="button" class="back" data-act="back">Back to trading</button>`;
  return `<article class="rc" aria-label="Fill receipt ${seqTxt}">
  <header class="rc-head">${LOGO}<div><h1>Fill receipt</h1><span>No. ${seqTxt} · ${esc(when(r.tick))}</span></div>${status}</header>
  <section class="rc-fill" aria-label="Fill">${headline}</section>
  ${check}${time}
  <section class="rc-proof" aria-label="Proof"><h2>Proof</h2>
    ${rows.map(([k, v, full, c]) => `<div class="rc-kv"><span>${k}</span><span class="${full ? "mono" : ""}" ${c ? `style="color:${c}"` : ""} ${full ? `title="${esc(full)}"` : ""}>${esc(v)}</span>${full ? `<button type="button" class="rc-copy" data-copy="${esc(full)}" aria-label="Copy ${k.toLowerCase()}" title="Copy">${COPY}</button>` : ""}</div>`).join("")}
  </section>
  <footer class="rc-foot">
    <button type="button" class="primary" data-act="download">Download JSON</button>
    <button type="button" class="ghost" data-act="verify">Verify on a full node</button>
    ${back}
  </footer>
  <div class="rc-out" data-out hidden></div>
</article>`;
}

export function bindReceipt(el, d, { node, onBack } = {}) {
  for (const b of el.querySelectorAll(".rc-copy")) {
    b.onclick = async () => {
      try { await navigator.clipboard.writeText(b.dataset.copy); b.classList.add("done"); setTimeout(() => b.classList.remove("done"), 900); } catch (e) {  }
    };
  }
  const act = (name) => el.querySelector(`[data-act="${name}"]`);
  act("download").onclick = () => {
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([JSON.stringify({ receipt: d.r, order: d.order }, null, 2)], { type: "application/json" }));
    a.download = `neodymium-receipt-${d.seq}.json`;
    a.click();
  };
  if (act("back")) act("back").onclick = () => onBack?.();
  act("verify").onclick = async () => {
    const out = el.querySelector("[data-out]");
    out.hidden = false;
    out.innerHTML = `<span class="dim">Checking…</span>`;
    const lines = await verifyCurrentReceipt(node, d.r);
    const status = receiptStatus(lines);
    out.innerHTML = `<strong>${receiptLabel[status]}</strong>` +
      lines.map(([k, t]) => `<span class="${k}">${esc(t)}</span>`).join("");
  };
}

const enc = new TextEncoder();
const unhex = (h) => new Uint8Array((h.match(/../g) || []).map((x) => parseInt(x, 16)));
const tohex = (b) => Array.from(new Uint8Array(b), (x) => x.toString(16).padStart(2, "0")).join("");
const u64 = (n) => { const b = new Uint8Array(8); new DataView(b.buffer).setBigUint64(0, BigInt(n), true); return b; };
async function H(domain, ...parts) {
  const d = enc.encode(domain);
  const len = new Uint8Array(4); new DataView(len.buffer).setUint32(0, d.length, true);
  const all = [len, d, ...parts];
  const buf = new Uint8Array(all.reduce((s, p) => s + p.length, 0));
  let o = 0; for (const p of all) { buf.set(p, o); o += p.length; }
  return new Uint8Array(await crypto.subtle.digest("SHA-256", buf));
}

export function receiptStatus(lines) {
  const checks = lines.filter(([k]) => k !== "info");
  if (checks.some(([k]) => k === "bad")) return "failed";
  return checks.length === 5 && checks.every(([k]) => k === "ok") ? "verified" : "incomplete";
}

export const receiptLabel = { failed: "Verification failed", incomplete: "Verification incomplete", verified: "Inclusion verified" };

export async function verifyCurrentReceipt(node, r) {
  if (!r.checkpoint) {
    try {
      const fresh = await getJson(node, `/v1/receipt/${r.seq}`);
      if (["seq", "tick", "entry_hash", "prev_log_hash", "log_hash"].some(k => r[k] !== fresh[k])) {
        return [["bad", "The refreshed receipt differs from the original log entry."]];
      }
      if (fresh.checkpoint) {
        r.later = fresh.later;
        r.checkpoint = fresh.checkpoint;
      }
    } catch {

    }
  }
  return verifyReceipt(node, r);
}

export async function verifyReceipt(node, r) {
  try {
    return await checkInclusion(node, r);
  } catch (e) {
    return [["skip", `Verification incomplete. ${e.message}`]];
  }
}

async function checkInclusion(node, r) {
  const out = [];
  out.push(["info", "This browser checks log inclusion using the operator key in the node’s genesis."]);
  const hash = (v) => typeof v === "string" && /^[0-9a-f]{64}$/.test(v);
  if (!hash(r.entry_hash) || !hash(r.prev_log_hash) || !hash(r.log_hash) || !(r.later ?? []).every(hash)) {
    return [...out, ["bad", "Malformed receipt hash."]];
  }
  let entryHash = r.entry_hash;
  try {
    const res = await fetch(`${node}/v1/replication/entries?from=${r.seq}&max=1`);
    if (!res.ok) throw new Error(`replication returned HTTP ${res.status}`);
    const b = new Uint8Array(await res.arrayBuffer());
    const dv = new DataView(b.buffer);
    if (b.length < 21 || dv.getUint32(0, true) !== 1) throw new Error("the replication log does not have this entry");
    const seq = dv.getBigUint64(4, true), tick = dv.getBigUint64(12, true);
    const body = b.subarray(20);
    if (Number(seq) !== r.seq || Number(tick) !== r.tick) return [...out, ["bad", "The replicated sequence or tick differs from this receipt."]];
    const bodyHash = await H("nd/v1/entry", body);
    const eh = tohex(await H("nd/v1/entry", u64(seq), u64(tick), body.subarray(0, 1), bodyHash));
    if (eh === r.entry_hash) out.push(["ok", `Entry ${r.seq} downloaded from the replication log (${body.length === 1 ? "a release entry: no new transactions, the delayed order was executed in it" : body.length + " bytes"}) hashes to the receipt's entry hash ${r.entry_hash.slice(0, 12)}….`]);
    else { out.push(["bad", `Entry ${r.seq} from the replication log hashes to ${eh.slice(0, 12)}…, the receipt says ${r.entry_hash.slice(0, 12)}….`]); entryHash = eh; }
  } catch (e) {
    out.push(["skip", `Entry bytes not checked: ${e.message}. Using the receipt's entry hash.`]);
  }
  let h = await H("nd/v1/log", unhex(r.prev_log_hash), unhex(entryHash));
  if (tohex(h) === r.log_hash) out.push(["ok", `prev_log_hash + entry hash fold to the receipt's log hash ${r.log_hash.slice(0, 12)}….`]);
  else out.push(["bad", `prev_log_hash + entry hash fold to ${tohex(h).slice(0, 12)}…, not the receipt's log hash.`]);
  const cp = r.checkpoint;
  if (!cp) return [...out, ["skip", "Awaiting a signed checkpoint. Try again in a moment."]];
  if (!hash(cp.log_hash) || !hash(cp.operator) || !/^[0-9a-f]{128}$/.test(cp.sig)) {
    return [...out, ["bad", "Malformed signed checkpoint."]];
  }
  const later = r.later || [];
  for (const x of later) h = await H("nd/v1/log", h, unhex(x));
  const countOk = r.seq + later.length === cp.last_seq;
  if (tohex(h) === cp.log_hash && countOk && !later.length) out.push(["ok", `The signed checkpoint is at this entry itself (seq ${cp.last_seq}) and its log hash is exactly the one computed above.`]);
  else if (tohex(h) === cp.log_hash && countOk) out.push(["ok", `Folding the ${later.length} later entry hash${later.length === 1 ? "" : "es"} (seq ${r.seq + 1}–${cp.last_seq}) gives exactly the checkpoint's log hash ${cp.log_hash.slice(0, 12)}….`]);
  else out.push(["bad", countOk ? `The chain ends at ${tohex(h).slice(0, 12)}…, not the checkpoint's ${cp.log_hash.slice(0, 12)}….` : `The receipt lists ${later.length} later entries but the checkpoint is at seq ${cp.last_seq}.`]);
  try {
    const msg = await H("nd/v1/checkpoint", u64(cp.last_seq), u64(cp.tick), unhex(cp.log_hash));
    const key = await crypto.subtle.importKey("raw", unhex(cp.operator), { name: "Ed25519" }, false, ["verify"]);
    const ok = await crypto.subtle.verify({ name: "Ed25519" }, key, unhex(cp.sig), msg);
    out.push([ok ? "ok" : "bad", `Operator signature on checkpoint ${cp.last_seq} ${ok ? "is valid" : "does NOT verify"} (Ed25519, key ${cp.operator.slice(0, 8)}…).`]);
  } catch (e) {
    out.push(["skip", `Could not check the checkpoint signature (${e.name || e.message}).`]);
  }
  try {
    const res = await fetch(`${node}/v1/replication/genesis`);
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const g = new Uint8Array(await res.arrayBuffer());
    if (g.length < 32) throw new Error("truncated genesis");
    out.push(tohex(g.slice(-32)) === cp.operator
      ? ["ok", "The checkpoint signer matches the genesis operator."]
      : ["bad", "The checkpoint signer differs from the genesis operator."]);
  } catch (e) {
    out.push(["skip", `Could not check the genesis operator (${e.message}).`]);
  }
  out.push(["info", "Use nd-fullnode to replay execution. Check settlement separately."]);
  return out;
}
