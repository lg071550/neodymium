import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { receiptStatus, verifyCurrentReceipt, verifyReceipt } from "../receipt.js";

const word = (x) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(x)); return b; };
function hash(domain, ...parts) {
  const size = Buffer.alloc(4);
  size.writeUInt32LE(domain.length);
  return createHash("sha256").update(Buffer.concat([size, Buffer.from(domain), ...parts])).digest();
}

test("log inclusion requires a signed checkpoint, entry bytes and the genesis operator", async (t) => {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  const operator = publicKey.export({type:"spki", format:"der"}).subarray(-32);
  const seq = 7, tick = 42, body = Buffer.of(0), prev = Buffer.alloc(32);
  const entry = hash("nd/v1/entry", word(seq), word(tick), body, hash("nd/v1/entry", body));
  const fold = hash("nd/v1/log", prev, entry);
  const sig = sign(null, hash("nd/v1/checkpoint", word(seq), word(tick), fold), privateKey);
  const cp = {last_seq:seq, tick, log_hash:fold.toString("hex"), operator:operator.toString("hex"), sig:sig.toString("hex")};
  const receipt = {seq, tick, entry_hash:entry.toString("hex"), prev_log_hash:prev.toString("hex"),
                   log_hash:cp.log_hash, checkpoint:cp};
  let genesis = operator;
  let available = true;
  let refreshed = null;
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url.includes("/receipt/")) return refreshed ? Response.json(refreshed) : new Response(null, {status:503});
    if (url.endsWith("/genesis")) return genesis ? new Response(genesis) : new Response(null, {status:503});
    return available ? new Response(Buffer.concat([Buffer.of(1,0,0,0),word(seq),word(tick),body]))
                     : new Response(null, {status:503});
  });
  const status = async (changes = {}) => receiptStatus(await verifyReceipt("", {...receipt,...changes}));
  assert.equal(await status(), "verified");
  assert.equal(await status({checkpoint:null}), "incomplete");
  const pending = {...receipt,checkpoint:null};
  assert.equal(receiptStatus(await verifyCurrentReceipt("", pending)), "incomplete");
  refreshed = {...receipt,entry_hash:"00".repeat(32)};
  assert.equal(receiptStatus(await verifyCurrentReceipt("", pending)), "failed");
  assert.equal(pending.checkpoint, null);
  refreshed = receipt;
  assert.equal(receiptStatus(await verifyCurrentReceipt("", pending)), "verified");
  assert.deepEqual(pending.checkpoint, cp);
  assert.equal(await status({tick:tick+1}), "failed");
  assert.equal(await status({checkpoint:{...cp, sig:"00".repeat(64)}}), "failed");
  assert.equal(await status({entry_hash:"00".repeat(32)}), "failed");
  available = false;
  assert.equal(await status(), "incomplete");
  available = true;
  genesis = null;
  assert.equal(await status(), "incomplete");
  genesis = Buffer.alloc(32);
  assert.equal(await status(), "failed");
  assert.equal(receiptStatus([["info","note"]]), "incomplete");
});

if (process.env.ND_RECEIPT_TEST_URL) {
  for (const seq of process.env.ND_RECEIPT_TEST_SEQ.split(",")) test(`market-maker receipt ${seq} verifies after replay`, async () => {
    const node = process.env.ND_RECEIPT_TEST_URL;
    const receipt = await (await fetch(node + "/v1/receipt/" + seq)).json();
    assert.equal(receipt.seq, Number(seq));
    const results = await verifyReceipt(node, receipt);
    assert.equal(receiptStatus(results), "verified", JSON.stringify(results));
    assert.equal(receiptStatus(await verifyReceipt(node, {...receipt, checkpoint:null})), "incomplete");
  });
}
