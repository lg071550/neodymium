import argparse
import csv
from pathlib import Path
from statistics import mean

import numpy as np

from neodymium_env import NeodymiumEnv, ROOT

ACTIONS = np.array([
    [1, 4, 4, 15, 15],
    [1, 5, 5, 25, 25],
    [1, 2, 2, 15, 15],
    [1, 5, 2, 30, 5],
    [1, 2, 5, 5, 30],
    [0, 0, 0, 0, 0],
    [2, 0, 0, 0, 0],
    [3, 0, 0, 0, 0],
])

def state(x):
    inventory = int(np.searchsorted([-0.6, -0.15, 0.15, 0.6], x[23]))
    direction = int(np.searchsorted([-0.05, 0.05], x[21]))
    spread = int(x[10] - x[0] > 0.2)
    resting = int(x[27] + x[29] > 0)
    return ((inventory * 3 + direction) * 2 + spread) * 2 + resting

def episode(env, seed, q, rng=None, fixed=False):
    x, info = env.reset(seed=seed)
    start = info["book"]
    score = 0
    steps = two = 0
    spreads = []
    while True:
        s = state(x)
        action = 0 if fixed else int(np.argmax(q[s]))
        if rng is not None and rng.random() < 0.20:
            action = int(rng.integers(len(ACTIONS)))
        x, reward, _, done, info = env.step(ACTIONS[action])
        if rng is not None:
            target = reward + (0 if done else 0.97 * q[state(x)].max())
            q[s, action] += 0.08 * (target - q[s, action])
        score += reward
        steps += 1
        book = info["book"]
        if book["asks"] and book["bids"]:
            two += 1
            spreads.append(book["asks"][0][0] - book["bids"][0][0])
        if done:
            summary = info["summary"]
            return dict(seed=seed, reward=round(score, 3), net_exit=round(summary["net_exit"], 3),
                        drawdown=round(summary["drawdown"], 3), max_inventory=summary["max_inventory"],
                        maker_lots=info["account"]["maker_lots"], competitors=sum(summary["competitor_lots"]),
                        spread_ticks=round(mean(spreads), 4) if spreads else None,
                        uptime=round(two / steps, 4), trades=book["trades"] - start["trades"],
                        posted=book["posts"] - start["posts"], cancelled=book["cancels"] - start["cancels"])

def main():
    p = argparse.ArgumentParser(description="Train a small local quoting policy, then compare held-out episodes.")
    p.add_argument("--episodes", type=int, default=20)
    p.add_argument("--seconds", type=int, default=10)
    p.add_argument("--makers", type=int, default=6)
    p.add_argument("--retail", type=int, default=64)
    p.add_argument("--regime", choices=["normal", "volatile"], default="normal")
    p.add_argument("--fee-ppm", type=int, default=0)
    p.add_argument("--out", type=Path, default=ROOT / "target/training-results")
    args = p.parse_args()
    if not 1 <= args.episodes < 100000:
        p.error("episodes must be between 1 and 99999")
    rng = np.random.default_rng(42)
    q = np.zeros((60, len(ACTIONS)))
    rows = []
    with NeodymiumEnv(duration_ms=args.seconds * 1000, competing_makers=args.makers,
                      retail_agents=args.retail, regime=args.regime, fee_ppm=args.fee_ppm) as env:
        for seed in range(args.episodes):
            rows.append(dict(policy="train", **episode(env, seed, q, rng)))
        for label in ("join", "learned"):
            results = [episode(env, seed, q, fixed=label == "join") for seed in range(100000, 100008)]
            rows.extend(dict(policy=label, **r) for r in results)
            print(label, *(f"{k}={mean(r[k] for r in results):.1f}" for k in
                           ("net_exit", "drawdown", "maker_lots", "max_inventory", "trades")))
    args.out.mkdir(parents=True, exist_ok=True)
    np.save(args.out / "policy.npy", q)
    with (args.out / "episodes.csv").open("w", encoding="utf8", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)
    print("Saved policy and metrics in", args.out)

if __name__ == "__main__":
    main()
