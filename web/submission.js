const pending = new Map();

export class UnknownSubmission extends Error {}

export async function postSigned(node, tx) {
  let response, body;
  try {
    response = await fetch(node + "/v1/tx", {
      method: "POST", headers: { "content-type": "application/octet-stream" },
      body: tx, signal: AbortSignal.timeout(5000)
    });
    body = await response.json();
  } catch {

  }
  if (response && response.status >= 400 && response.status < 500) {
    throw new Error(body?.error || `Order refused (HTTP ${response.status})`);
  }
  if (!response?.ok || !body?.seq || !Array.isArray(body.events) || !body.events.length) {
    throw new UnknownSubmission("Acknowledgement unavailable. Check orders and fills before retrying.");
  }
  const rejected = body.events.filter(e => e.type?.endsWith("Rejected"));
  if (rejected.length) throw new Error(rejected.map(e => e.reason || e.type).join(", "));
  if (body.ack !== "Accepted" && !(body.ack?.startsWith("Parked {") && body.events.some(e => e.type === "TxParked"))) {
    throw new UnknownSubmission("Unrecognized acknowledgement. Check orders and fills before retrying.");
  }
  return body;
}

export async function submitInOrder(node, account, send) {
  const key = `nd:slot0:${node}:${account}`;
  const signal = AbortSignal.timeout(4000);
  const run = async () => {
    signal.throwIfAborted();
    const response = await fetch(`${node}/v1/account/${account}`, { cache: "no-store", signal });
    if (!response.ok) throw new Error(`Account lookup failed (${response.status})`);
    const nonce = (await response.json()).nonces?.[0];
    if (!Number.isSafeInteger(nonce) || nonce < 0) throw new Error("Invalid session nonce");
    return send(BigInt(nonce) + 1n, signal);
  };
  if (globalThis.navigator?.locks?.request) return navigator.locks.request(key, { signal }, run);

  const task = (pending.get(key) ?? Promise.resolve()).then(run, run);
  pending.set(key, task);
  try { return await task; }
  finally { if (pending.get(key) === task) pending.delete(key); }
}
