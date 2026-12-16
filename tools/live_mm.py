import argparse
import json
import os
import subprocess
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from check_hft import check, check_rollup, deploy, free_port, read, stop, wait_for
from hft_lab import analyze, batches, covered, percentile
from local_bot import Bot, Refused

def prices(book, position, size, limit, width):

    mid = book["index"] or book["mark"]
    tilt = round(width * min(1, max(-1, position / limit)))
    bid, ask = mid - width - tilt, mid + width - tilt
    if book["asks"][0][0]:
        bid = min(bid, book["asks"][0][0] - 1)
    if book["bids"][0][0]:
        ask = max(ask, book["bids"][0][0] + 1)
    if position + size > limit:
        bid = 0
    if position - size < -limit:
        ask = 0
    return bid, ask

def make(bot, args, quote_fn=prices):
    acks = []
    orders = []
    skipped = refused = peak = 0
    start = due = time.monotonic()
    start_ms = time.time_ns() // 1_000_000
    while due < start + args.seconds:
        time.sleep(max(0, due - time.monotonic()))
        if time.monotonic() >= start + args.seconds:
            break
        position = bot.position()
        peak = max(peak, abs(position))
        book = bot.book(max_age_ms=500)
        bid, ask = quote_fn(book, position, args.size, args.inventory, args.width)
        try:
            sent = time.time_ns() // 1_000_000
            receipt = bot.quote(bid, ask, args.size)
            check(any(e["type"] == "LadderSet" for e in receipt["events"]), "missing ladder")
            acks.append(receipt["ack_us"])
            orders.append((receipt["seq"], sent, receipt["ack_us"]))
        except Refused as e:

            if not any(
                "PostOnlyWouldCross" in (v.get("detail", "") + v.get("reason", ""))
                for v in e.receipt["events"]
            ):
                raise
            refused += 1
        due += 1 / args.hz
        while due < time.monotonic():
            skipped += 1
            due += 1 / args.hz
    clear = bot.send({"op": "cancel_all"})["seq"]
    fills = bot.fills()
    position = bot.position()
    check(acks, "no quotes accepted")
    check(not bot.state()["orders"], "unexpected resting orders after cleanup")
    if len(fills) < 500:
        change = sum(f["qty"] * (1 if f["side"] == "buy" else -1) for f in fills)
        check(change == position, "inventory disagrees with fill history")
    print(
        "MAKER",
        json.dumps(
            {
                "account": bot.account,
                "accepted": len(acks),
                "refused": refused,
                "skipped": skipped,
                "fills_visible": len(fills),
                "peak_abs_lots": max(abs(position), peak),
                "lots_after_quoting": position,
                "p99_ack_us": percentile(acks, 0.99),
                "cancel_seq": clear,
            }
        ),
        flush=True,
    )
    return start_ms, orders

def flatten(bot):

    inventory = bot.position()
    if not inventory:
        return
    buy = inventory < 0
    deadline = time.monotonic() + 8
    while True:
        book = bot.book(max_age_ms=500)
        mark = book["mark"]
        bound = mark + (1 if buy else -1) * max(1, mark // 200)
        levels = book["asks" if buy else "bids"]
        if sum(q for p, q in levels if p and (p <= bound if buy else p >= bound)) >= abs(inventory):
            break
        check(time.monotonic() < deadline, "insufficient depth within 50 bps for cleanup")
        time.sleep(0.05)
    order = bot.limit("buy" if buy else "sell", bound, abs(inventory), "ioc", reduce_only=True)
    deadline = time.monotonic() + 4
    while bot.position():
        check(time.monotonic() < deadline, "reduce-only fill unconfirmed, check inventory before retrying")
        time.sleep(0.02)
    confirmed = sum(
        f["qty"] for f in bot.fills() if f["order_id"] == 64 * order["seq"] and f["role"] == "taker"
    )
    check(confirmed == abs(inventory), "missing cleanup execution")
    print(f"Confirmed close of {confirmed} lots, maker flat")

def isolated(data, stack, args, quote_fn=prices):
    exe, start, env, l1, rollup, rpc = deploy(data, stack)
    port = free_port()
    url = f"http://127.0.0.1:{port}"
    node = start(
        exe("neodymium-node"), "--data", data, "--profile", "dev", "--port", port, "--oracle", "sim"
    )
    wait_for(
        node,
        lambda: any(m["mark"] and m["id"] == args.market for m in read(url + "/v1/markets")["markets"]),
    )
    env["ND_DEV_TOKEN"] = (data / "dev-token").read_text().strip()
    prover = start(
        exe("nd-prover"),
        "--data",
        data,
        "--dev",
        "--node",
        url,
        "--keys-dir",
        data / "settle-keys",
        "--workers",
        "1",
    )
    bot = stack.enter_context(Bot(port, data, args.market))
    covered(url, prover, bot.send({"op": "heartbeat", "ms": 5000})["seq"], 240)
    options = ["--node", url, "--data", data, "--paced", "--market", str(args.market)]
    pool = start(exe("nd-mm"), *options)
    flow = start(exe("nd-flow"), *options)
    wait_for(
        pool,
        lambda: any(
            m["bids"] and m["asks"] and m["id"] == args.market for m in read(url + "/v1/markets")["markets"]
        ),
        120,
    )
    start_ms, orders = make(bot, args, quote_fn)
    flatten(bot)
    for service in (pool, flow):
        check(service.poll() is None, "synthetic producer exited early")
        stop(service)
    time.sleep(0.4)
    end = bot.close()
    begin = time.monotonic()
    covered(url, prover, end, 240)
    elapsed = time.monotonic() - begin

    def current():
        state, rows = read(url + "/v1/proofs"), batches(url)
        return (state, rows) if len(rows) == state.get("batches") else None

    state, rows = wait_for(prover, current)
    check_rollup(rpc, rollup, state, rows)
    result = analyze(rows, orders, start_ms, args.seconds, args.hz, 0)
    print("QUOTE RATE", json.dumps(result), flush=True)
    subprocess.run(
        [exe("nd-fullnode"), "--node", url, "--once", "--timeout", "90", "--l1", l1],
        check=True,
        timeout=100,
    )
    stop(prover)
    stop(node)
    output = subprocess.check_output(
        [exe("examples/reconcile"), data, "--workload"], text=True, timeout=180
    )
    print(output.strip())
    stats = json.loads(output.splitlines()[0])
    check(stats["actions"].get("place", 0), "no synthetic arrivals during this run")
    print(
        f"PASS {len(rows)} verified batches through seq {state['proven_seq']}, "
        f"last cancellation confirmed in {elapsed:.2f}s"
    )

def main(quote_fn=prices):

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--isolated", action="store_true", help="start fresh local services and verify proofs"
    )
    parser.add_argument("--port", type=int, default=8080)
    parser.add_argument("--data", type=Path, default=Path(os.environ.get("DATA", "data/node")))
    parser.add_argument("--market", type=int, default=1)
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--hz", type=float, default=3)
    parser.add_argument("--width", type=int, default=4, help="half spread in ticks")
    parser.add_argument("--size", type=int, default=3, help="lots per side")
    parser.add_argument("--inventory", type=int, default=30, help="skew threshold in lots")
    args = parser.parse_args()
    if not (
        args.market > 0
        and args.seconds > 0
        and 0.5 <= args.hz <= 100
        and args.width > 0
        and 0 < args.size <= args.inventory
    ):
        parser.error("check market, seconds, quote rate, width, size or inventory")
    if args.isolated:
        with tempfile.TemporaryDirectory(prefix="nd-maker-") as tmp, ExitStack() as stack:
            isolated(Path(tmp), stack, args, quote_fn)
    else:
        with Bot(args.port, args.data, args.market) as bot:
            make(bot, args, quote_fn)
            flatten(bot)

if __name__ == "__main__":
    main()
