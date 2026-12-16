import { readFileSync } from "node:fs";
import { webcrypto } from "node:crypto";
import init, * as signer from "../pkg/nd_wasm.js";
import { postSigned, submitInOrder } from "../submission.js";

const NODE = process.argv[2] || "http://127.0.0.1:18100";
const FRONTEND = process.argv[3] || "http://127.0.0.1:18300";
await init({ module_or_path: readFileSync(new URL("../pkg/nd_wasm_bg.wasm", import.meta.url)) });

const hex = (b) => Buffer.from(b).toString("hex");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function api(path, opts) {
  const r = await fetch(NODE + path, opts);
  if (!r.ok) throw new Error(`${path}: ${r.status} ${await r.text()}`);
  return r.json();
}

if (!["127.0.0.1", "localhost", "[::1]"].includes(new URL(NODE).hostname) || !process.env.ND_DEV_TOKEN) {
  throw new Error("Use a local demo with ND_DEV_TOKEN from its dev-token file");
}
const post = (path, body) => api(path, {
  method: "POST", redirect: "error",
  headers: { "content-type": "application/json", "x-nd-dev-token": process.env.ND_DEV_TOKEN.trim() },
  body: JSON.stringify(body),
});

const seed = webcrypto.getRandomValues(new Uint8Array(32));
const created = await post("/v1/dev/account", { pubkey: hex(signer.pubkey(seed)) });
const account = created.events.find((e) => e.type === "AccountCreated").account;
await post("/v1/dev/credit", { account, amount: 100_000e6 });

function send(actions, retail) {
  return submitInOrder(NODE, account, async (nonce, signal) => {
    let tx = signer.sign_tx(seed, account, 0, nonce, JSON.stringify(actions));
    if (retail) {
      const r = await fetch(FRONTEND + "/cosign", { method: "POST", body: tx, signal });
      if (!r.ok) throw new Error("front end refused: " + (await r.text()));
      const c = await r.json();
      tx = signer.with_frontend(tx, c.key, c.sig);
    }
    signal.throwIfAborted();
    return postSigned(NODE, tx);
  });
}

const markets = (await api("/v1/markets")).markets;
const m = markets.find((x) => x.id === 1);
const book = async () => (await api("/v1/markets")).markets.find((x) => x.id === 1);
const sweepLimit = (side, bps, ref) => side === "buy" ? Math.ceil(ref * (1 + bps / 1e4)) : Math.max(1, Math.floor(ref * (1 - bps / 1e4)));
const acct = () => api(`/v1/account/${account}`);
const pos = async () => (await acct()).positions.find((p) => p.market === 1)?.size ?? 0;
const orders = async () => (await acct()).orders.filter((o) => o.market === 1);

let failed = 0;
async function check(name, fn) {
  try { await fn(); console.log("ok   " + name); }
  catch (e) { failed++; console.log("FAIL " + name + ": " + e.message); }
}
const assert = (c, msg) => { if (!c) throw new Error(msg); };

const triggerOrder = (type, side, t, qty, extra = {}) => ({
  type: "trigger", market: 1, side, qty, reduce_only: true, kind: "limit", tif: "ioc",
  trigger_price: t, above: (type === "stop") === (side === "buy"), price: sweepLimit(side, 50, t), ...extra,
});

await check("market buy (IOC 0.5% through, Retail co-signed)", async () => {
  const b = await book();
  await send([{ type: "place", market: 1, side: "buy", qty: 10, reduce_only: false, kind: "limit", tif: "ioc", price: sweepLimit("buy", 50, b.asks[0][0]) }], true);
  await sleep(500);
  assert(await pos() === 10, "position " + await pos());
});

await check("post-only rests (Standard, no cosign)", async () => {
  const b = await book();
  await send([{ type: "place", market: 1, side: "buy", qty: 5, reduce_only: false, kind: "limit", tif: "post", price: b.bids[0][0] - 50 }], false);
  await sleep(300);
  assert((await orders()).length === 1, "orders " + (await orders()).length);
});

await check("post-only that would cross is refused or cancelled, never fills", async () => {
  const b = await book();
  const before = await pos();
  const r = await send([{ type: "place", market: 1, side: "buy", qty: 5, reduce_only: false, kind: "limit", tif: "post", price: b.asks[0][0] + 5 }], false);
  assert(r.events.some((e) => e.type === "OrderCancelled"), "missing post-only cancellation");
  await sleep(300);
  assert(await pos() === before, "post-only filled");
});

await check("cancel all", async () => {
  await send([{ type: "cancel_all" }], false);
  await sleep(300);
  assert((await orders()).length === 0, "still " + (await orders()).length);
});

await check("IOC far from the book does not rest", async () => {
  const b = await book();
  await send([{ type: "place", market: 1, side: "buy", qty: 5, reduce_only: false, kind: "limit", tif: "ioc", price: b.bids[0][0] - 500 }], true);
  await sleep(500);
  assert((await orders()).length === 0, "IOC rested");
});

await check("FOK larger than the near book does not fill", async () => {
  const b = await book();
  const before = await pos();
  const [price, depth] = b.asks[0];
  const res = await send([{ type: "place", market: 1, side: "buy", qty: depth + 1, reduce_only: false, kind: "limit", tif: "fok", price }], false);
  assert(res.ack.startsWith("Parked {"), "FOK was not queued");
  await sleep(500);
  assert(await pos() === before, "FOK partially filled");
});

for (const [type, side, above] of [["stop", "buy", true], ["stop", "sell", false], ["tp", "buy", false], ["tp", "sell", true]]) {
  await check(`${type} ${side}: above=${above}, ${side === "buy" ? "opening trigger refused" : "close trigger placed"}`, async () => {
    const b = await book();
    const t = above ? Math.round(b.mark * 1.05) : Math.round(b.mark * 0.95);
    const o = triggerOrder(type, side, t, 1);
    assert(o.above === above, "direction rule gives " + o.above);
    if (side === "buy") {

    const tx = signer.sign_tx(seed, account, 0, BigInt((await acct()).nonces[0] + 1), JSON.stringify([{ ...o, reduce_only: false }]));
    const r = await fetch(NODE + "/v1/tx", { method: "POST", body: tx });
    assert(r.status === 400 && (await r.text()).includes("reduce-only IOC"), "unsupported trigger reached the core");
    return;
  }
  const res = await send([o], false);
    assert(res.events.some((e) => /Trigger/.test(e.type)), "no trigger event: " + res.events.map((e) => e.type).join(","));
  });
}

await check("a trigger on the firing side fires and fills", async () => {
  const b = await book();
  const before = await pos();
  await send([triggerOrder("stop", "sell", Math.round(b.mark * 1.001), 2)], false);
  for (let i = 0; i < 20 && await pos() === before; i++) await sleep(250);
  assert(await pos() === before - 2, `position ${before} -> ${await pos()}`);
});

await check("TP/SL bracket on a long: TP above, SL below, both reduce-only", async () => {
  const b = await book();
  const lots = 3;
  const res = await send([
    { type: "trigger", market: 1, side: "sell", qty: lots, kind: "limit", tif: "ioc", reduce_only: true, trigger_price: Math.round(b.mark * 1.02), above: true, price: sweepLimit("sell", 50, Math.round(b.mark * 1.02)) },
    { type: "trigger", market: 1, side: "sell", qty: lots, kind: "limit", tif: "ioc", reduce_only: true, trigger_price: Math.round(b.mark * 0.99), above: false, price: sweepLimit("sell", 50, Math.round(b.mark * 0.99)) },
  ], false);
  assert(res.events.filter((e) => /Trigger/.test(e.type)).length === 2, res.events.map((e) => e.type).join(","));
});

await check("close position (reduce-only IOC, Retail)", async () => {
  const p = await pos();
  const b = await book();
  const side = p > 0 ? "sell" : "buy";
  await send([{ type: "place", market: 1, side, qty: Math.abs(p), kind: "limit", tif: "ioc", price: sweepLimit(side, 100, side === "buy" ? b.asks[0][0] : b.bids[0][0]), reduce_only: true }], true);
  for (let i = 0; i < 10 && await pos() !== 0; i++) await sleep(250);
  assert(await pos() === 0, "position " + await pos());
});

await check("history lists the orders with statuses", async () => {
  const h = await api(`/v1/account/${account}/history?limit=50`);
  assert(h.orders.length >= 8, "orders " + h.orders.length);
  assert(h.fills.length >= 2, "fills " + h.fills.length);
});

await check("receipt for my first fill", async () => {
  const h = await api(`/v1/account/${account}/history?limit=50`);
  const f = h.fills[h.fills.length - 1];
  const r = await api(`/v1/receipt/${f.seq}`);
  assert(r.log_hash, "no log hash");
  console.log("     receipt keys: " + Object.keys(r).join(", "));
});

console.log(failed ? `${failed} failed` : "all passed");
process.exit(failed ? 1 : 0);
