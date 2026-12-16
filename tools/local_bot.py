import json
import os
import subprocess
import tempfile
import time
from contextlib import ExitStack, contextmanager
from pathlib import Path

from check_demo import ROOT, free_port, stop
from check_hft import read, wait_for

def binary(name):
    release = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve() / "release"
    path = release / (name + (".exe" if os.name == "nt" else ""))
    if not path.is_file():
        raise FileNotFoundError(f"Build {name} in release mode first with cargo build --release -p nd-sdk --example bot_link.")
    return path

class Refused(RuntimeError):

    def __init__(self, receipt):
        self.receipt = receipt
        super().__init__(f"Order or action refused. Check account state: {receipt}")

class Bot:

    def __init__(self, port, data, market=1):
        self.market = market
        self.port = int(port)
        env = dict(os.environ, ND_DEV_TOKEN=(Path(data) / "dev-token").read_text().strip())
        self.child = subprocess.Popen(
            [binary("examples/bot_link"), str(self.port), str(market)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            env=env,
            cwd=ROOT,
        )
        try:
            self.account = self._read()["account"]
            self.fill_cursor = 0
            self.last_activity = float("-inf")
            self.heartbeat_ms = 5000
            self.send({"op": "heartbeat", "ms": self.heartbeat_ms})
        except BaseException:
            stop(self.child)
            raise

    def _read(self):
        line = self.child.stdout.readline()
        if not line:
            raise RuntimeError("Session closed. Reconcile account state before submitting again.")
        response = json.loads(line)
        if "error" in response:
            raise RuntimeError(response["error"])
        return response

    def request(self, cmd, **fields):
        self.child.stdin.write(json.dumps(dict(cmd=cmd, **fields), allow_nan=False) + "\n")
        self.child.stdin.flush()
        return self._read()

    def send(self, *actions, retail=False):

        heartbeat = next((a["ms"] for a in reversed(actions) if a["op"] == "heartbeat"), None)
        if heartbeat is not None and (type(heartbeat) is not int or heartbeat <= 0):
            raise ValueError("heartbeat requires a positive integer in milliseconds")
        armed = time.monotonic() - self.last_activity < 0.8 * (self.heartbeat_ms / 1000)
        if heartbeat is None and not armed and any(a["op"] in ("limit", "quote", "amend") for a in actions):
            self.send({"op": "heartbeat", "ms": self.heartbeat_ms})
            armed = True
        sent = time.monotonic()
        if heartbeat is not None:
            self.last_activity = float("-inf")
        r = self.request("send", actions=actions, retail=retail)
        if not r["accepted"]:
            raise Refused(r)
        if heartbeat is not None:
            self.heartbeat_ms = heartbeat
        if heartbeat is not None or armed:
            self.last_activity = sent
        return r

    def book(self, max_age_ms=1000):
        deadline = time.monotonic() + 1
        while True:
            try:
                b = self.request("book")
                break
            except RuntimeError as e:
                if str(e) != "book unavailable" or time.monotonic() >= deadline:
                    raise
                time.sleep(0.01)
        if not b["mark"] or b["age_ms"] > max_age_ms or abs(time.time() * 1000 - b["tick"]) > max_age_ms:
            raise RuntimeError("Stale or unpriced book")
        return b

    def state(self):
        return self.request("account")

    def position(self):
        return next((p["size"] for p in self.state()["positions"] if p["market"] == self.market), 0)

    def fills(self):
        return [f for f in reversed(self.request("history")["fills"]) if f["market"] == self.market]

    def new_fills(self):

        fills = self.fills()
        if len(fills) == 500 and fills[0]["seq"] > self.fill_cursor:
            raise RuntimeError("Account fill history truncated. Reconcile positions before resuming.")
        unseen = [f for f in fills if f["seq"] > self.fill_cursor]
        if unseen:
            self.fill_cursor = unseen[-1]["seq"]
        return unseen

    def quote(self, bid, ask, size, **options):
        return self.send(dict(op="quote", bid=bid, ask=ask, size=size, **options))

    def limit(self, side, price, qty, tif="post", retail=False, **options):
        return self.send(
            dict(op="limit", side=side, price=price, qty=qty, tif=tif, **options), retail=retail
        )

    def close(self):
        if self.child.poll() is None:
            try:
                return self.send({"op": "cancel_all"})["seq"]
            finally:
                stop(self.child)
                self.child.stdin.close()
                self.child.stdout.close()

    def __enter__(self):
        return self

    def __exit__(self, kind, value, tb):
        self.close()

@contextmanager
def venue(market=1, volatility=0):

    with tempfile.TemporaryDirectory(prefix="nd-venue-") as tmp, ExitStack() as stack:
        port = free_port()
        child = subprocess.Popen(
            [
                binary("neodymium-node"),
                "--port",
                port,
                "--data",
                tmp,
                "--profile",
                "dev",
                "--oracle",
                "sim",
                "--vol",
                str(volatility),
            ],
            cwd=ROOT,
            stdout=subprocess.DEVNULL,
        )
        stack.callback(stop, child)
        url = f"http://127.0.0.1:{port}/v1/markets"
        spec = wait_for(
            child, lambda: next((v for v in read(url)["markets"] if v["id"] == market and v["mark"]), None)
        )

        def new_bot():
            return stack.enter_context(Bot(port, tmp, market))

        yield spec, new_bot
