import json
import os
from pathlib import Path
import subprocess

import gymnasium as gym
import numpy as np

ROOT = Path(__file__).resolve().parents[1]

class NeodymiumEnv(gym.Env):
    metadata = {"render_modes": []}

    def __init__(self, *, market="BTC-PERP", binary=None, **settings):
        super().__init__()
        if market != "BTC-PERP":
            raise ValueError("Training currently supports BTC-PERP only")
        valid = {"competing_makers", "retail_agents", "latency_us", "feed_us",
                 "ack_us", "step_us", "duration_ms", "taker_delay_ms", "regime",
                 "orders_per_s", "fee_ppm", "inventory_penalty", "prices"}
        if settings.keys() - valid:
            raise ValueError(f"Unknown settings: {settings.keys() - valid}")
        self.settings = settings
        self.action_space = gym.spaces.MultiDiscrete([4, 9, 9, 251, 251])
        self.observation_space = gym.spaces.Box(-1e12, 1e12, (32,), np.float32)
        base = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        self.binary = Path(binary) if binary else base / "release" / ("nd-sim.exe" if os.name == "nt" else "nd-sim")
        self.worker = None
        self.last = None

    def _call(self, command):
        if self.worker is None:
            if not self.binary.is_file():
                raise FileNotFoundError("Run cargo build --release --locked -p nd-sim")
            self.worker = subprocess.Popen(
                [str(self.binary), "--train"], text=True, encoding="utf-8",
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=1)
        self.worker.stdin.write(json.dumps(command, allow_nan=False) + "\n")
        self.worker.stdin.flush()
        line = self.worker.stdout.readline()
        if not line:
            raise RuntimeError("nd-sim stopped. Close the environment and start a new one.")
        report = json.loads(line)
        if "error" in report:
            raise ValueError(report["error"])
        return report

    def _observation(self, info):
        b, a = info["book"], info["account"]
        prev = self.last or info
        features = []
        for side in ("bids", "asks"):
            for i in range(5):
                if i < len(b[side]):
                    px, qty = b[side][i]
                    features.extend([(px - b["mark"]) / 10, np.log1p(qty)])
                else:
                    features.extend([0, 0])
        features.extend([(b["mark"] - prev["book"]["mark"]) / 10,
                         (b["signed_volume"] - prev["book"]["signed_volume"]) / 100,
                         (b["volume"] - prev["book"]["volume"]) / 100,
                         a["inventory"] / 250,
                         (a["maker_lots"] - prev["account"]["maker_lots"]) / 100,
                         a["rejected"] - prev["account"]["rejected"]])
        for sign in (1, -1):
            order = next((o for o in a["open"] if o[0] == sign), None)
            features.extend([(order[1] - b["mark"]) / 10, order[2] / 250] if order else [0, 0])
        features.extend([(info["time_us"] - info["book_us"]) / 1000,
                         (info["time_us"] - info["account_us"]) / 1000])
        self.last = info
        return np.asarray(features, dtype=np.float32)

    def reset(self, *, seed=None, options=None):
        super().reset(seed=seed)
        if options:
            raise ValueError("Pass episode settings to the constructor")
        if seed is None:
            seed = self.np_random.integers(2**63).item()
        info = self._call(dict(self.settings, op="reset", seed=int(seed)))
        self.last = None
        return self._observation(info), info

    def step(self, action):
        if self.last is None or self.last["done"]:
            raise gym.error.ResetNeeded("Call reset before acting")
        if not self.action_space.contains(action):
            raise ValueError("Expected a valid MultiDiscrete action")
        mode, db, da, bq, aq = map(int, action)
        cmd = {"op": ("hold", "quote", "cancel", "flatten")[mode]}
        if mode == 1:
            book = self.last["book"]
            bid = book["bids"][0][0] if book["bids"] else book["mark"] - 10
            ask = book["asks"][0][0] if book["asks"] else book["mark"] + 10
            buy = min(ask - 1, bid + db - 4)
            sell = max(bid + 1, ask - da + 4)
            if buy >= sell:
                buy, sell = bid, ask
            cmd.update(bid=buy, ask=sell, bid_qty=bq, ask_qty=aq)
        info = self._call(cmd)
        return self._observation(info), info["reward"], False, info["done"], info

    def close(self):
        if self.worker is not None:
            self.worker.stdin.close()
            self.worker.wait(timeout=10)
            self.worker.stdout.close()
            self.worker = None
        self.last = None
