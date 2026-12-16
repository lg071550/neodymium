import { test } from "node:test";
import assert from "node:assert/strict";
import { postSigned, submitInOrder, UnknownSubmission } from "../submission.js";

test("the terminal distinguishes parked, rejected and missing acknowledgements", async (t) => {
  let response = { seq: 4, ack: "Parked { class: Retail }", events: [{ type: "TxParked" }] };
  const requests = t.mock.method(globalThis, "fetch", async () => {
    if (!response) throw new TypeError("Failed to fetch");
    return Response.json(response);
  });
  assert.equal((await postSigned("", "tx")).seq, 4);
  response = { seq: 5, ack: "Accepted", events: [{ type: "OrderRejected", reason: "PostOnly" }] };
  await assert.rejects(postSigned("", "tx"), /PostOnly/);
  response = null;
  await assert.rejects(postSigned("", "tx"), UnknownSubmission);
  assert.equal(requests.mock.callCount(), 3);
});

test("a heartbeat waits for a Retail signature and the order acknowledgement", async (t) => {
  let sealed = 2n;
  let reads = 0;
  t.mock.method(globalThis, "fetch", async () => {
    reads++;
    return Response.json({ nonces: [Number(sealed)] });
  });
  const cosign = Promise.withResolvers();
  const started = Promise.withResolvers();
  const order = submitInOrder("", 1, async (nonce) => {
    started.resolve();
    await cosign.promise;
    assert.equal(nonce, 3n);
    sealed = nonce;
  });
  await started.promise;
  const heartbeat = submitInOrder("", 1, async (nonce) => {
    assert.equal(nonce, 4n);
    sealed = nonce;
  });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(reads, 1);
  cosign.resolve();
  await Promise.all([order, heartbeat]);
  assert.equal(sealed, 4n);
});

test("a refused order releases the slot without consuming a nonce or retrying", async (t) => {
  t.mock.method(globalThis, "fetch", async () => Response.json({ nonces: [7] }));
  let attempts = 0;
  const refused = submitInOrder("", 2, () => { attempts++; throw new Error("refused"); });
  const cancel = submitInOrder("", 2, nonce => nonce);
  await assert.rejects(refused, /refused/);
  assert.equal(await cancel, 8n);
  assert.equal(attempts, 1);
});
