import argparse
import csv
import json
import os
from pathlib import Path
from statistics import mean
import subprocess

ROOT = Path(__file__).resolve().parents[1]
SCENARIOS = {"standard": (3, 60), "trend": (12, 60), "lag": (3, 250)}
SEEDS = range(25, 33)
STRATEGIES = ("reference", "default")

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "target/benchmark.csv")
    args = parser.parse_args()
    os.chdir(ROOT)
    subprocess.run(["cargo", "build", "--locked", "--release", "-p", "nd-sim"], check=True)
    target = Path(json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version=1"]))["target_directory"])
    sim = target / "release" / ("nd-sim.exe" if os.name == "nt" else "nd-sim")
    rows = []
    metrics = ("depth_2bp", "uptime_pct", "spread_bp", "drawdown", "avg_abs_position", "net_exit",
               "pool_rejects", "apply_p50_us", "apply_p99_us")
    print("case strategy", *metrics, "positive_seeds")
    for name, (trend, lag) in SCENARIOS.items():
        output = subprocess.check_output([
            sim, "--jsonl", "--minutes", "5", "--seeds", f"{SEEDS.start}-{SEEDS.stop - 1}",
            "--strategies", ",".join(STRATEGIES), "--trend", str(trend), "--oracle-lag", str(lag),
            "--delays", "100", "--mm-latency", "5", "--max-inventory", "5000",
        ], text=True)
        batch = [dict(scenario=name, **json.loads(line)) for line in output.splitlines()]
        if [(r["strategy"], r["seed"]) for r in batch] != [(s, i) for s in STRATEGIES for i in SEEDS]:
            raise SystemExit("Missing or duplicate observations")
        for s in STRATEGIES:
            group = [r for r in batch if r["strategy"] == s]
            print(name, s, *(round(mean(r[k] for r in group), 3) for k in metrics),
                  sum(r["net_exit"] > 0 for r in group))
        rows.extend(batch)
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with args.output.open("w", newline="", encoding="utf-8") as f:
        writer = csv.DictWriter(f, fieldnames=list(rows[0]), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)

if __name__ == "__main__":
    main()
