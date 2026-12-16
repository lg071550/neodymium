import argparse
import json
import math
import subprocess
import tempfile
import time
from bisect import bisect_left, bisect_right
from contextlib import ExitStack
from pathlib import Path

from check_hft import check, check_rollup, deploy, free_port, read, stop, wait_for
from local_bot import Bot

def percentile(values, q):
    return sorted(values)[max(0, math.ceil(len(values) * q) - 1)]

def summary(results):

    lines = [
        "Rates in signed requests/s. Only proofs landed inside the window count as settled.",
        " Target  Accepted  Settled  Queue change  p99 proof    Drain  Kept up",
    ]
    for r in results:
        lines.append(
            f"{r['target']:7g} {r['accepted_per_s']:9.3f} {r['settled_in_window_per_s']:8.3f} "
            f"{r['backlog_growth']:+13.2f} {r['p99_proof_ms'] / 1000:9.3f}s "
            f"{r['drain_ms'] / 1000:7.3f}s  {'yes' if r['kept_up'] else 'NO'}"
        )
    return "\n".join(lines)

def batches(url):
    return read(url + "/v1/proofs/batches?limit=10000")["batches"]

def covered(url, prover, seq, seconds=120):
    def landed():
        rows = batches(url)
        return rows if rows and rows[-1]["last_seq"] >= seq else None

    return wait_for(prover, landed, seconds)

def analyze(rows, orders, start, seconds, offered, count):
    ends = [r["last_seq"] for r in rows]
    check(
        rows and orders and rows[0]["first_seq"] <= orders[0][0] and max(k for k, _, _ in orders) <= ends[-1],
        "incomplete proof history",
    )
    selected = rows[bisect_left(ends, orders[0][0]) : bisect_left(ends, max(k for k, _, _ in orders)) + 1]
    landed = [rows[bisect_left(ends, k)]["at"] for k, _, _ in orders]
    delays = [at - sent for at, (_, sent, _) in zip(landed, orders)]

    check(min(delays) >= 0, "wall clock moved backwards during measurement")
    sent_times = sorted(sent for _, sent, _ in orders)
    settled_times = sorted(landed)
    pending = [
        bisect_right(sent_times, now) - bisect_right(settled_times, now)
        for now in range(start + 1000, start + seconds * 1000 + 1, 1000)
    ]
    window = max(1, seconds // 3)
    growth = (sum(pending[-window:]) - sum(pending[:window])) / window
    active = [b for b in selected if start <= b["at"] <= start + seconds * 1000]
    intervals = [selected[i]["at"] - selected[i - 1]["at"] for i in range(1, len(selected))]
    peak = max(delays)
    result = {
        "seconds": seconds,
        "target": offered,
        "requests": len(orders),
        "ioc": count,
        "accepted_per_s": round(len(orders) / seconds, 3),
        "settled_in_window_per_s": round(sum(at <= start + seconds * 1000 for at in landed) / seconds, 3),
        "slots_per_s": round(sum(r["op_count"] for r in active) / seconds, 3),
        "full": sum(not r["quote"] for r in selected),
        "quote": sum(r["quote"] for r in selected),
        "p50_ack_us": percentile([r[2] for r in orders], 0.5),
        "p99_ack_us": percentile([r[2] for r in orders], 0.99),
        "p50_proof_ms": percentile(delays, 0.5),
        "p99_proof_ms": percentile(delays, 0.99),
        "max_proof_ms": peak,
        "backlog_growth": round(growth, 2),
        "peak_pending": max(pending),
        "drain_ms": max(0, max(landed) - start - seconds * 1000),
        "median_interval_ms": percentile(intervals, 0.5) if intervals else None,
    }
    result["kept_up"] = (
        len(orders) >= offered * seconds * 0.99
        and growth <= max(4, 0.5 * offered)
        and result["p99_proof_ms"] <= 2500
        and result["drain_ms"] <= 2500
    )
    return result

def drive(maker, taker, mark, rate, args, url, prover):
    n = 0
    trades = 0
    trade_indexes = []
    fills = [[], []]

    def collect_fills():
        for bot, history in zip((maker, taker), fills):
            history.extend(bot.new_fills())

    for bot in (maker, taker):
        if time.monotonic() - bot.last_activity > 4:
            bot.send({"op": "heartbeat", "ms": 5000})
    total = round(rate * args.seconds)
    if args.ioc_only:

        maker.send({"op": "heartbeat", "ms": (args.seconds + 30) * 1000})
        for side, price in (("buy", mark - 5), ("sell", mark + 5)):
            posted = maker.limit(side, price, 3 * (total // 2 + 1))
            check(any(e["type"] == "OrderRested" for e in posted["events"]), "missing resting liquidity")
        covered(url, prover, posted["seq"])
    t0 = time.monotonic()
    start = time.time_ns() // 1_000_000
    orders = []

    target_iocs = total if args.ioc_only else 2 * int(args.ioc_hz * args.seconds / 2)
    while n < total:
        due = t0 + n / rate
        time.sleep(max(0, due - time.monotonic()))
        if time.monotonic() >= t0 + args.seconds:
            break
        if prover.poll() is not None:
            raise RuntimeError("prover exited while trading")
        sent = time.time_ns() // 1_000_000
        if args.ioc_only or (target_iocs and n >= (trades + 0.5) * total / target_iocs):
            trade_indexes.append(n)
            side = "buy" if trades % 2 == 0 else "sell"
            r = taker.limit(side, mark + (50 if side == "buy" else -50), 3, "ioc")
            trades += 1
            if trades % 200 == 0:
                collect_fills()
        else:
            width = 5 + (n % 3)
            r = maker.quote(mark - width, mark + width, 10, levels=2, step=5)
            check(any(e["type"] == "LadderSet" for e in r["events"]), "missing ladder replacement")
        orders.append((r["seq"], sent, r["ack_us"]))
        n += 1
    check(trades == target_iocs, "load generator missed an IOC")
    time.sleep(max(0, t0 + args.seconds - time.monotonic()))

    time.sleep(0.25)
    check(not maker.position() and not taker.position(), "inventory failed to return to zero")
    clear = maker.send({"op": "cancel_all" if args.ioc_only else "clear"})["seq"]
    check(not maker.state()["orders"] and not taker.state()["orders"], "orders left resting")
    rows = covered(url, prover, clear)

    collect_fills()
    check(all(f["seq"] >= orders[0][0] for history in fills for f in history), "unexpected earlier fill")
    ends = [b["last_seq"] for b in rows]
    check(all(len(fs) == trades for fs in fills), "missing or unexpected executions")
    for i, (idx, m, t) in enumerate(zip(trade_indexes, *fills)):
        seq, sent, ack = orders[idx]
        covering = rows[bisect_left(ends, t["seq"])]
        check(covering["first_seq"] <= t["seq"] and not covering["quote"], "fill lacks a full proof")
        check(
            m["seq"] == t["seq"] > seq
            and t["order_id"] == seq * 64
            and m["role"] == "maker"
            and t["role"] == "taker"
            and m["side"] != t["side"]
            and t["side"] == ("buy" if i % 2 == 0 else "sell")
            and m["price"] == t["price"]
            and m["qty"] == t["qty"] == 3,
            "fill mismatch",
        )
        orders[idx] = (t["seq"], sent, ack)
    result = analyze(rows, orders, start, args.seconds, rate, trades)
    print("RATE", json.dumps(result), flush=True)
    return result

def run(data, stack, args):
    exe, start, env, l1, rollup, rpc = deploy(data, stack)
    env["ND_PROVER_TIMINGS"] = "1"
    port = free_port()
    url = f"http://127.0.0.1:{port}"
    node = start(
        exe("neodymium-node"),
        "--data",
        data,
        "--port",
        port,
        "--profile",
        "dev",
        "--oracle",
        "sim",
        "--vol",
        "0",
    )
    mark = wait_for(node, lambda: read(url + "/v1/markets")["markets"][0]["mark"])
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
    maker = stack.enter_context(Bot(port, data))
    taker = stack.enter_context(Bot(port, data))

    covered(url, prover, maker.send({"op": "heartbeat", "ms": 5000})["seq"], 240)
    results = []
    for rate in args.rates:
        result = drive(maker, taker, mark, rate, args, url, prover)
        results.append(result)
    expected = sum(r["ioc"] for r in results)
    maker.close()
    last = taker.close()
    covered(url, prover, last)

    def ready():
        state = read(url + "/v1/proofs")
        current = batches(url)
        return (state, current) if state.get("batches") == len(current) else None

    state, rows = wait_for(prover, ready)
    check_rollup(rpc, rollup, state, rows)
    subprocess.run(
        [exe("nd-fullnode"), "--node", url, "--once", "--timeout", "90", "--l1", l1],
        check=True,
        timeout=100,
    )
    stop(prover)
    stop(node)
    subprocess.run([exe("examples/reconcile"), data, "--workload"], check=True, timeout=180)
    report = {
        "verified_batches": len(rows),
        "fills": expected,
        "rates": results,
        "ioc_only": args.ioc_only,
        "ioc_hz": None if args.ioc_only else args.ioc_hz,
    }
    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"PASS: {len(rows)} on-chain batches, {expected} matched IOC fills, both accounts flat.")
    print(summary(results), flush=True)
    if args.require_realtime:
        check(all(r["kept_up"] for r in results), "At least one load step exceeded the settlement budget")

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--rates", type=lambda v: [float(n) for n in v.split(",")], help="comma-separated request rates"
    )
    parser.add_argument("--seconds", type=int, default=30, help="time per rate")
    mix = parser.add_mutually_exclusive_group()
    mix.add_argument("--ioc-hz", type=float, default=1, help="IOC requests per second within each rate")
    mix.add_argument(
        "--ioc-only", action="store_true", help="trade against two preposted resting limit orders"
    )
    parser.add_argument("--json", type=Path)
    parser.add_argument("--require-realtime", action="store_true")
    args = parser.parse_args()
    if args.rates is None:
        args.rates = [3, 4, 5] if args.ioc_only else [8, 12, 16]
    if args.ioc_only and not all(r * args.seconds % 2 == 0 for r in args.rates):
        parser.error("IOC-only steps require an even order count so both accounts finish flat")
    if not (
        args.seconds >= 4
        and 0 <= args.ioc_hz <= 3
        and all(1 <= rate <= 200 and (args.ioc_only or rate >= 2 * args.ioc_hz) for rate in args.rates)
    ):
        parser.error("use at least 4 seconds, 0–3 IOC/s and a rate of 1–200 at least twice the IOC rate")
    with tempfile.TemporaryDirectory(prefix="nd-bench-") as tmp, ExitStack() as stack:
        run(Path(tmp), stack, args)

if __name__ == "__main__":
    main()
