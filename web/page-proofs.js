import { $, optional, shell, setHtml, link, esc, fmt, ago, dur, NODE, poll } from "./common.js";

await shell();
$("doc-link").href = link("docs.html") + "#proofs";
const heads = [];
let p = null, cp = null, operator = null, sigState = null, list = null;
const cpSeen = [];

const rate = () => {
  const a = heads.find((h) => h.t >= Date.now() - 30_000), b = heads[heads.length - 1];
  return a && b && b.t - a.t > 1500 ? ((b.head - a.head) / (b.t - a.t)) * 1000 : null;
};
const bytes = (n) => (n == null ? "–" : n >= 1e6 ? `${fmt(n / 1e6, 2)} MB` : n >= 1e3 ? `${fmt(n / 1e3, 1)} kB` : `${fmt(n, 0)} B`);

function paintTop() {
  if (!p) return;
  const head = p.head_seq, proven = p.proven_seq;
  const lag = p.lag_entries ?? (head != null && proven != null ? head - proven : null);
  const r = rate();
  const behind = lag != null && r > 0 ? lag / r : null;
  const l1 = p.l1 && !p.error;
  const lastL1 = (list || []).filter((b) => b.l1).pop();
  const last = (list || [])[list?.length - 1];
  $("s-head").textContent = head != null ? "#" + fmt(head, 0) : "–";
  $("s-proven").textContent = proven != null ? "#" + fmt(proven, 0) : "–";
  $("s-lag").textContent = lag != null ? `${fmt(lag, 0)} entries${behind != null ? ` · ${dur(behind * 1000)}` : ""}` : "–";
  $("s-last-k").textContent = p.l1 ? "Latest L1 report" : "Last report";
  const lb = p.l1 ? lastL1 : last;
  $("s-last").textContent = lb ? `${fmt(lb.batch, 0)}${lb.at ? ` · ${ago(lb.at)}` : ""}` : "–";
  $("s-count").textContent = p.batches != null ? fmt(p.batches, 0) : "–";

  const seen = !!(list && list.length) || (proven != null && proven > 0);
  const ok = seen && lag != null && lag < 2000 && !p.error;
  $("health").querySelector("span:last-child").textContent = p.error ? "L1 unreachable" : ok ? "Low reported lag" : lag == null ? "No prover telemetry" : !seen ? "No report received" : "High reported lag";
  $("health").querySelector(".ab-dot").style.background = ok ? "" : "var(--warn)";

  const cell = (n, k, v, d, c) => `<div><span class="hd"><span class="m">${n}</span><b>${k}</b><i style="background:${c}"></i></span><span class="m v">${v}</span><span class="lbl">${d}</span></div>`;
  setHtml($("pipe"), [
    cell(1, "Sequencer", head != null ? "#" + fmt(head, 0) : "–", r != null ? `${fmt(r, 0)} log entries per second` : "Measuring entry rate…", "var(--buy)"),
    cell(2, "Proving queue", lag != null ? `${fmt(lag, 0)} entries` : "–", !seen ? "Waiting for a prover to connect" : behind != null ? `${dur(behind * 1000)} behind the sequencer` : lag === 0 ? "Caught up with the sequencer" : "–", ok ? "var(--buy)" : "var(--warn)"),
    cell(3, "Settlement proof", last?.prove_ms != null ? dur(last.prove_ms) : "–", last ? `Batch ${fmt(last.batch, 0)}, ${p.settlement_version === 16 ? "Groth16 + EVM" : last.quote ? "Groth16 quote circuit" : "Groth16 settlement circuit"}${last.op_count ? `, ${fmt(last.op_count, 0)} ops` : ""}` : "No batch reported yet", "var(--accent)"),
    cell(4, "Groth16", last?.proof_bytes != null ? bytes(last.proof_bytes) : "–", last?.witness_bytes != null ? `Plus ${bytes(last.witness_bytes)} of state openings` : last ? "BN254 proof" : "Reported with the first batch", "var(--mute)"),
    cell(5, p.l1 ? "L1 report" : "Local report", lb ? `Batch ${fmt(lb.batch, 0)}` : "–", lb?.at ? ago(lb.at) : p.l1 ? "L1 unreachable" : "No L1 rollup configured", l1 ? "var(--buy)" : "var(--mute)"),
  ].join(""));
}

function niceT(maxMs) {
  const steps = [5, 10, 20, 25, 50, 100, 200, 250, 500, 1e3, 2e3, 5e3, 10e3, 15e3, 30e3, 60e3, 120e3, 300e3, 600e3, 1800e3, 3600e3];
  return steps.find((s) => maxMs / s <= 3.2) || 3600e3;
}
const tl = (ms) => (ms === 0 ? "0" : ms < 1e3 ? `${fmt(ms, 0)}ms` : ms < 60e3 ? `${fmt(ms / 1000, ms % 1e3 ? 1 : 0)}s` : `${fmt(ms / 60e3, ms % 60e3 ? 1 : 0)}m`);

function paintChart() {
  const bars = (list || []).slice(-60);
  const timed = bars.filter((b) => b.prove_ms != null);
  if (!timed.length) {
    setHtml($("pt-stats"), "");
    setHtml($("pt-chart"), `<div class="pr-plotrow" style="position:relative"><div class="ch-empty">${list ? "The prover has not reported prove times yet." : "Batch telemetry unavailable on this node."}</div></div>`);
    return;
  }
  const sorted = timed.map((b) => b.prove_ms).sort((a, b) => a - b);
  const q = (f) => sorted[Math.min(sorted.length - 1, Math.floor(f * sorted.length))];
  setHtml($("pt-stats"), `median ${dur(q(0.5))} · p95 ${dur(q(0.95))}`);
  const lag = p?.lag_entries ?? 0;
  const lastAt = bars[bars.length - 1]?.at;
  const running = lag > 0 && lastAt ? Math.max(0, Date.now() - lastAt) : null;

  const max = Math.max(...sorted, 1) * 1.15;
  const step = niceT(max), top = Math.ceil(max / step) * step;
  const y = (v) => 6 + (1 - v / top) * 94;
  let ticks = "", labels = "";
  for (let v = 0; v <= top + 1; v += step) {
    ticks += `<i class="g${v === 0 ? " z" : ""}" style="top:${y(v).toFixed(2)}%"></i>`;
    labels += `<span style="top:${y(v).toFixed(2)}%">${tl(v)}</span>`;
  }
  const items = bars.map((b) => ({ h: b.prove_ms != null ? (b.prove_ms / top) * 94 : 0.6, cls: b.l1 ? "b-fin" : "b-pro", t: `Batch ${fmt(b.batch, 0)}, ${b.prove_ms != null ? dur(b.prove_ms) : "prove time not reported"} · ${b.l1 ? "L1 reported" : "proven"}`, batch: b.batch }));
  if (running != null) items.push({ h: Math.min(94, (running / top) * 94), cls: "b-run", t: `Proving next batch, ${dur(running)} since the last report`, batch: (bars[bars.length - 1]?.batch ?? 0) + 1 });
  const xs = [0, 0.25, 0.5, 0.75, 1].map((f) => items[Math.round(f * (items.length - 1))]?.batch).map((b) => `<span>${b != null ? fmt(b, 0) : ""}</span>`).join("");
  setHtml($("pt-chart"), `<div class="pr-plotrow"><div class="pr-ax m">${labels}</div><div class="pr-plot">${ticks}<div class="pr-bars">${items.map((b) => `<i class="${b.cls}" title="${esc(b.t)}" style="height:${Math.max(0.6, b.h).toFixed(2)}%"></i>`).join("")}</div></div></div><div class="pr-x m">${xs}</div>`);
}

function paintBatches() {
  if (!list) { setHtml($("batches"), `<div class="empty"><b>Batch telemetry unavailable</b><p>This node does not report proven batches.</p></div>`); return; }
  const rows = list.slice(-40).reverse();
  const lag = p?.lag_entries ?? 0;
  const tr = (cells) => `<div class="pr-btr rx-row" role="row">${cells}</div>`;

  const seen = list.length > 0 || (p?.proven_seq ?? 0) > 0;
  const run = lag > 0 && p?.proven_seq != null && p?.head_seq != null
    ? tr(`<div class="rx-td l m" style="font-weight:600">${fmt((list[list.length - 1]?.batch ?? 0) + 1, 0)}</div><div class="rx-td m g">${fmt(p.proven_seq + 1, 0)} – ${fmt(p.head_seq, 0)}</div><div class="rx-td m">–</div><div class="rx-td m">${list[list.length - 1]?.at ? dur(Date.now() - list[list.length - 1].at) + " so far" : "–"}</div><div class="rx-td m g">–</div><div class="rx-td l st"><span class="st-dot"><i class="${seen ? "run" : "pro"}"></i>${seen ? "Proving" : "Queued"}</span></div>`)
    : "";
  setHtml($("batches"), `<div class="pr-btbl" role="table">
    <div class="pr-btr rx-th" role="row"><span class="l">Batch</span><span>Log entries</span><span>Ops</span><span>Prove time</span><span>Groth16</span><span class="l st">Status</span></div>
    ${run}${rows.map((b) => tr(`<div class="rx-td l m" style="font-weight:600">${fmt(b.batch, 0)}</div><div class="rx-td m g">${b.first_seq > b.last_seq ? "Partial entry" : fmt(b.first_seq, 0) + " – " + fmt(b.last_seq, 0)}</div><div class="rx-td m">${b.op_count ? fmt(b.op_count, 0) : "–"}</div><div class="rx-td m">${b.prove_ms != null ? dur(b.prove_ms) : "–"}</div><div class="rx-td m g">${bytes(b.proof_bytes)}</div><div class="rx-td l st"><span class="st-dot"><i class="${b.l1 ? "fin" : "pro"}"></i>${b.l1 ? "L1 reported" : "Local proof"}</span></div>`)).join("")}
  </div>`);
}

const unhex = (h) => new Uint8Array(h.match(/../g).map((x) => parseInt(x, 16)));
const tohex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
async function readCheckpoint() {
  const b = new Uint8Array(await (await fetch(NODE + "/v1/replication/checkpoint")).arrayBuffer());
  if (b[0] !== 1 || b.length < 1 + 16 + 32 + 64) return null;
  const dv = new DataView(b.buffer);
  return { last_seq: Number(dv.getBigUint64(1, true)), tick: Number(dv.getBigUint64(9, true)), log_hash: tohex(b.subarray(17, 49)), sig: tohex(b.subarray(49, 113)), raw: b.slice(1, 49) };
}
async function verify(c) {
  try {
    const d = new TextEncoder().encode("nd/v1/checkpoint");
    const buf = new Uint8Array(4 + d.length + c.raw.length);
    new DataView(buf.buffer).setUint32(0, d.length, true); buf.set(d, 4); buf.set(c.raw, 4 + d.length);
    const msg = new Uint8Array(await crypto.subtle.digest("SHA-256", buf));
    const key = await crypto.subtle.importKey("raw", unhex(operator), { name: "Ed25519" }, false, ["verify"]);
    return (await crypto.subtle.verify({ name: "Ed25519" }, key, unhex(c.sig), msg)) ? "ok" : "bad";
  } catch (e) { return "skip"; }
}

function paintCheckpoint() {
  $("cp-seq").textContent = cp ? "#" + fmt(cp.last_seq, 0) : "–";
  $("cp-age").textContent = cp ? `signed ${ago(cp.tick)}` : "";
  $("cp-hash").textContent = cp ? "0x" + cp.log_hash : "Awaiting the next sealed checkpoint";
  $("cp-key").textContent = operator ? "ed25519:" + operator : "–";
  $("cp-sig").textContent = cp ? cp.sig : "–";
  const gaps = [];
  for (let i = 1; i < cpSeen.length; i++) gaps.push(cpSeen[i] - cpSeen[i - 1]);
  gaps.sort((a, b) => a - b);

  const g = gaps[gaps.length >> 1];
  $("cp-int").textContent = !gaps.length ? "–" : g < 4500 ? "every ≤ 3 s" : `every ${dur(g)}`;
  const btn = $("check");
  btn.disabled = !cp || !operator;
  btn.className = sigState ? "ab-ghost" : "ab-pri";
  btn.textContent = sigState === "ok" ? "Signature valid · check again" : sigState === "bad" ? "Signature does not match the operator key" : sigState === "skip" ? "This browser has no Ed25519 in WebCrypto" : sigState === "run" ? "Checking…" : "Check signature in browser";
}

async function refreshCheckpoint() {
  try {
    const c = await readCheckpoint();
    if (!operator) { const g = new Uint8Array(await (await fetch(NODE + "/v1/replication/genesis")).arrayBuffer()); operator = tohex(g.subarray(g.length - 32)); }
    if (c && (!cp || c.last_seq !== cp.last_seq || c.sig !== cp.sig)) {
      if (sigState !== "run") sigState = null;
      if (!cpSeen.length || cpSeen[cpSeen.length - 1] !== c.tick) { cpSeen.push(c.tick); while (cpSeen.length > 20) cpSeen.shift(); }
    }
    cp = c;
  } catch (e) { cp = null; }
  paintCheckpoint();
}
$("check").onclick = async () => {
  if (!cp) return;
  sigState = "run"; paintCheckpoint();
  sigState = await verify(cp);
  paintCheckpoint();
};

addEventListener("nd:proofs", async (e) => {
  if (!e.detail) return;
  p = e.detail;
  if (p.head_seq != null) { heads.push({ t: Date.now(), head: p.head_seq }); while (heads.length > 40) heads.shift(); }
  const b = await optional("/v1/proofs/batches?limit=60");
  list = b ? (Array.isArray(b) ? b : b.batches || []).slice().sort((x, y) => x.batch - y.batch) : null;
  paintTop(); paintChart(); paintBatches();
});
refreshCheckpoint();
poll(refreshCheckpoint, 3000);
