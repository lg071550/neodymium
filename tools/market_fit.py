import argparse
import csv
import json
from pathlib import Path
import numpy as np

from neodymium_env import NeodymiumEnv

def moments(rows):
    x = np.array(rows, dtype=float)
    if len(x) < 20 or not np.isfinite(x).all():
        raise ValueError("Need at least 20 finite snapshots")
    ms, bid, ask, bsize, asize, buy, sell = x.T
    if (bid <= 0).any() or (ask <= bid).any() or (x[:, 3:] < 0).any():
        raise ValueError("Expected uncrossed, positive prices and nonnegative lots")
    mid = (bid + ask) / 2
    spread = (ask - bid) / mid * 1e4
    flow = (buy - sell)[1:]
    def corr(v):
        if min(np.std(v[1:]), np.std(v[:-1])) < 1e-12:
            return 0.
        return float(np.corrcoef(v[1:], v[:-1])[0, 1])
    return dict(spread_bp=float(spread.mean()), spread_p90_bp=float(np.quantile(spread, 0.9)),
                touch_lots=float((bsize + asize).mean() / 2),
                lots_s=float((buy + sell)[1:].sum() * 1000 / (ms[-1] - ms[0])),
                flow_corr=corr(flow), abs_return_corr=corr(abs(np.diff(np.log(mid)))))

def sample(seed, makers, rate, interval, n, prices=None):
    rows = []
    with NeodymiumEnv(step_us=interval * 1000, duration_ms=interval * (n - 1),
                      feed_us=0, ack_us=0, competing_makers=makers, orders_per_s=rate,
                      **({"prices": prices} if prices else {})) as env:
        _, info = env.reset(seed=seed)
        last = info["book"]
        for i in range(n):
            if i:
                info = env.step([0, 0, 0, 0, 0])[-1]
            b = info["book"]
            if not b["bids"] or not b["asks"]:
                raise ValueError("Missing book side in sample")
            bid, bsize = b["bids"][0]
            ask, asize = b["asks"][0]
            v, d = b["volume"] - last["volume"], b["signed_volume"] - last["signed_volume"]
            rows.append([info["time_us"] // 1000, bid, ask, bsize, asize, (v + d) / 2, (v - d) / 2])
            last = b
    return rows

def main():
    p = argparse.ArgumentParser(description="Fit a small grid of background maker counts and retail rates.")
    p.add_argument("csv", nargs="?", type=Path)
    p.add_argument("--example", type=Path, help="write a synthetic input CSV for a smoke test")
    args = p.parse_args()
    cols = ["ms", "bid", "ask", "bid_lots", "ask_lots", "buy_lots", "sell_lots"]
    if args.example:
        with args.example.open("x", newline="") as f:
            writer = csv.writer(f)
            writer.writerow(cols)
            writer.writerows(sample(103, 6, 32, 100, 101))
        return
    if not args.csv:
        p.error("Supply an input CSV or --example FILE")
    with args.csv.open(encoding="utf-8-sig", newline="") as f:
        rows = [[float(r[k]) for k in cols] for r in csv.DictReader(f)]
    moments(rows)
    dt = np.diff([r[0] for r in rows])
    if not (dt == dt[0]).all() or not dt[0].is_integer() or not 1 <= dt[0] <= 1000:
        raise ValueError("Expected equally spaced integer milliseconds (1 to 1000)")
    cut = int(len(rows) * 0.7)
    target = moments(rows[:cut])
    def evaluate(part, makers, rate, seed):
        initial = part[0][1] + part[0][2]
        prices = [[i * int(dt[0]), round(100000 * (r[1] + r[2]) / initial)] for i, r in enumerate(part)]
        return moments(sample(seed, makers, rate, int(dt[0]), len(part), prices))
    def score(m):
        return sum(abs(m[k] - v) / max(1 if "corr" in k else 0.1, abs(v)) for k, v in target.items())
    if len(rows) - cut < 20:
        p.error("Use at least 67 snapshots for a chronological split")
    best = min((score(evaluate(rows[:cut], m, r, 31)), m, r)
               for m in (3, 6, 12) for r in (12, 32, 80))
    _, m, r = best
    print(json.dumps(dict(competing_makers=m, orders_per_s=r, recorded_test=moments(rows[cut:]),
                          simulated_test=evaluate(rows[cut:], m, r, 47)), indent=2))

if __name__ == "__main__":
    main()
