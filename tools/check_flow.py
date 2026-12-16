import argparse
import json
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path

from check_hft import check, check_rollup, deploy, free_port, read, stop, wait_for
from hft_lab import analyze, batches, covered
from live_mm import make
from local_bot import Bot

def run(data, stack, args):
    exe, start, env, _l1, rollup, rpc = deploy(data, stack)
    env["ND_PROVER_TIMINGS"] = "1"
    port = free_port()
    url = f"http://127.0.0.1:{port}"
    node = start(exe("neodymium-node"), "--profile", "dev", "--data", data, "--oracle", "sim", "--port", port)
    wait_for(node, lambda: read(url + "/v1/markets")["markets"][0]["mark"])
    env["ND_DEV_TOKEN"] = (data / "dev-token").read_text().strip()
    prover = start(
        exe("nd-prover"),
        "--dev",
        "--data",
        data,
        "--node",
        url,
        "--workers",
        "1",
        "--keys-dir",
        data / "settle-keys",
    )
    warmup = Bot(port, data)
    warmup_rows = covered(url, prover, warmup.close(), 300)

    def ready():
        status = read(url + "/v1/proofs")
        return status if status.get("batches") == len(warmup_rows) else None

    start_state = wait_for(prover, ready)
    check(start_state["root"] == warmup_rows[-1]["new_root"], "warmup commitment mismatch")
    lo = start_state["head_seq"]
    samples = []
    maker = None
    maker_seconds = args.seconds - 10

    def quote():
        settings = argparse.Namespace(hz=args.maker_hz, seconds=maker_seconds, width=5, size=3, inventory=30)
        with Bot(port, data) as bot:
            return make(bot, settings)

    begin = time.monotonic()
    pool, flow = [start(exe(name), "--node", url, "--data", data) for name in ("nd-mm", "nd-flow")]
    while (left := args.seconds - (time.monotonic() - begin)) > 0:
        time.sleep(min(left, 5))
        for service in (pool, flow, node, prover):
            check(service.poll() is None, f"{service.args[0]} exited during load")
        markets = read(url + "/v1/markets")["markets"]
        check(len(markets) == 27, "expected the full 27-market configuration")
        sample = read(url + "/v1/proofs")
        elapsed = time.monotonic() - begin
        samples.append(
            {
                "seconds": round(elapsed, 3),
                "two_sided": sum(bool(m["bids"] and m["asks"]) for m in markets),
                **{
                    k: sample[k]
                    for k in ("head_seq", "proven_seq", "batches", "lag_entries", "block", "root")
                },
            }
        )
        print("SAMPLE", json.dumps(samples[-1]), flush=True)
        if args.maker_hz and maker is None:
            workers = stack.enter_context(ThreadPoolExecutor(max_workers=1))
            maker = workers.submit(quote)
        if maker is not None and maker.done():
            maker.result()
    if maker is not None:
        check(maker.done(), "extra maker did not complete during the load window")
        maker_start, orders = maker.result()
        check(orders[-1][0] <= sample["head_seq"], "maker activity after cutoff")
    stop(pool)
    stop(flow)
    hi = sample["head_seq"]

    drain = None
    if args.drain_timeout:

        if sample["proven_seq"] < hi:
            marker = Bot(port, data).close()
            check(marker > hi, "drain marker inside load window")
        deadline = begin + elapsed + args.drain_timeout
        while True:
            check(node.poll() is None and prover.poll() is None, "service exited during drain")
            progress = read(url + "/v1/proofs")
            now = time.monotonic()
            check(now <= deadline, "timed out draining the measured workload")
            if progress["proven_seq"] >= hi:
                drain = {"observed_seconds_after_cutoff": round(now - (begin + elapsed), 3)}
                break
            time.sleep(0.25)

    def current():
        status, rows = read(url + "/v1/proofs"), batches(url)
        n = status.get("batches", 0)
        check(n <= 10_000, "proof history exceeds API limit, use a shorter window")
        if drain and status["proven_seq"] < hi:
            return None
        return (status, rows[:n]) if len(rows) >= n >= sample["batches"] else None

    state, rows = wait_for(prover, current)
    check_rollup(rpc, rollup, state, rows)
    for point in samples:
        check(0 < point["batches"] <= len(rows), "sample outside verified history")
        row = rows[point["batches"] - 1]
        check(point["root"] == row["new_root"], f"sample root mismatch at block {point['block']}")
        check(point["proven_seq"] <= row["last_seq"], "sample reports unverified entries")
    stop(prover)
    stop(node)
    warm = start_state["batches"]
    active = rows[warm : sample["batches"]]
    check(active and active[-1]["new_root"] == sample["root"], "cutoff root mismatch")
    cutoff_seq = active[-1]["last_seq"]
    check(sample["proven_seq"] <= cutoff_seq <= hi, "inconsistent proof cutoff")
    audit = []
    stream = json.loads(_l1.read_text()).get("settlement_version") == 16
    if stream:
        audit_path = data / "audit-stream.json"
        audit_path.write_text(json.dumps({"batches": rows, "samples": samples}))
        audit = ["--audit-stream", audit_path]
    replay = subprocess.check_output(
        [
            exe("examples/reconcile"),
            data,
            "--workload",
            "--after",
            str(lo),
            "--through",
            str(hi),
            "--settled-through",
            str(cutoff_seq),
            *audit,
        ],
        text=True,
        timeout=360,
    )
    print(replay.strip())
    workload = json.loads(replay.splitlines()[0])
    if stream:
        check(workload["audited_batches"] == len(rows), "independent replay missed proofs")
        check(len(samples) == len(workload["sample_waits_ms"]), "missing sample ages")
        for sample, age in zip(samples, workload["sample_waits_ms"]):
            sample["oldest_wait_ms"] = age
    check(active and workload["total_slots"] and workload["actions"].get("place"), "empty test")
    packed = workload["packed_quote"] + workload["packed_full"]
    check(workload["packed_slots"] + workload["partial"] == workload["total_slots"], "slot count")
    demand_batches = packed + bool(workload["partial"])
    proved = sum(r["op_count"] for r in active)
    check(sum(r["op_count"] for r in rows[:warm]) == workload["prefix_slots"], "unsettled warmup")
    check(0 < proved <= workload["total_slots"], "unexpected proof count in measured window")
    if drain:
        end = next((i for i, row in enumerate(rows, 1) if row["last_seq"] >= hi), None)
        check(end is not None, "proof history does not cover the workload")
        completed = rows[warm:end]

        cumulative = sum(row["op_count"] for row in completed)
        extra = cumulative - workload["total_slots"]
        check(0 <= extra <= completed[-1]["op_count"], "drained proof count does not match the replay")
        drain.update(
            batches_through_cutoff=len(completed),
            verified_through=completed[-1]["last_seq"],
            extra_slots_in_final_batch=extra,
            quote_batches=sum(row["quote"] for row in completed),
            full_batches=sum(not row["quote"] for row in completed),
        )
        print("DRAIN", json.dumps(drain), flush=True)
    result = {
        "elapsed": round(elapsed, 3),
        "after": lo,
        "through": hi,
        "signed_per_second": round(workload["signed_txs"] / elapsed, 2),
        "covered_signed_per_second": round(workload["settled_signed"] / elapsed, 2),
        "place_actions_per_second": round(workload["actions"]["place"] / elapsed, 2),
        "covered_place_actions_per_second": round(workload["settled_places"] / elapsed, 2),
        "actions_per_second": round(sum(workload["actions"].values()) / elapsed, 2),
        "required_slots_per_second": round(workload["total_slots"] / elapsed, 2),
        "verified_slots_per_second": round(proved / elapsed, 2),
        "required_batches_per_second": round(demand_batches / elapsed, 2),
        "verified_batches_per_second": round(len(active) / elapsed, 2),
        "budget_per_batch_ms": round(elapsed * 1000 / demand_batches, 2),
        "stream": workload["stream"],
        "capacity_multiplier_needed": round(workload["total_slots"] / proved, 2),
        "verified_batches_in_window": len(active),
        "quote_batches_in_window": sum(row["quote"] for row in active),
        "full_batches_in_window": sum(not row["quote"] for row in active),
        "verified_slots": proved,
        "outstanding_slots": workload["total_slots"] - proved,
        "verified_through": cutoff_seq,
        "lag_entries": hi - cutoff_seq,
        "oldest_wait_ms": workload["oldest_wait_ms"],
        "max_sample_wait_ms": max(workload["sample_waits_ms"], default=workload["oldest_wait_ms"]),
        "two_sided": samples[-1]["two_sided"],
    }
    result["within_budget"] = (
        all(s["two_sided"] == 27 for s in samples)
        and result["max_sample_wait_ms"] <= 2500
        and result["outstanding_slots"] <= 2.5 * result["required_slots_per_second"]
    )
    if maker is not None:
        stats = analyze(rows, orders, maker_start, maker_seconds, args.maker_hz, 0)
        result["additional_maker"] = stats
        result["within_budget"] &= stats["kept_up"]
    print("UNRESTRICTED", json.dumps(result), flush=True)
    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        report = {"result": result, "workload": workload, "samples": samples}
        if drain:
            report["drain"] = drain
        args.json.write_text(json.dumps(report, indent=2) + "\n")
    if args.require_realtime:
        check(result["within_budget"], "Unrestricted flow exceeded the proof budget")

if __name__ == "__main__":
    parser = argparse.ArgumentParser(
        description="Measure unrestricted 27-market demand and verified capacity."
    )
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--json", type=Path)
    parser.add_argument(
        "--maker-hz",
        type=int,
        default=0,
        help="add this many signed ladder updates/s from a separate API client during the middle of the window",
    )
    parser.add_argument("--require-realtime", action="store_true")
    parser.add_argument(
        "--drain-timeout",
        type=int,
        default=0,
        help="also verify the entire backlog after the cutoff, with this timeout in seconds",
    )
    args = parser.parse_args()
    if args.maker_hz < 0 or (args.maker_hz and args.seconds < 20):
        parser.error("use a nonnegative maker frequency and at least 20 seconds with a maker")
    if args.drain_timeout < 0:
        parser.error("drain timeout must be nonnegative")
    if args.seconds < 10:
        parser.error("use a load window of at least ten seconds")
    with tempfile.TemporaryDirectory(prefix="nd-load-") as tmp, ExitStack() as stack:
        run(Path(tmp), stack, args)
