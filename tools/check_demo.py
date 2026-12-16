from contextlib import ExitStack
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.error import URLError
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[1]

def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return str(s.getsockname()[1])

def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=10)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()

def run(data):
    release = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release"

    def exe(name):
        path = release / (name + (".exe" if os.name == "nt" else ""))
        if not path.is_file():
            raise FileNotFoundError(f"Missing {path}. Build the client examples first.")
        return path

    if not (ROOT / "web/pkg/nd_wasm.js").is_file():
        raise FileNotFoundError("Build the web signer with python tools/build_web.py first")
    port = free_port()
    node = f"http://127.0.0.1:{port}"
    with ExitStack() as stack:
        children = []

        def start(name, *args):
            proc = subprocess.Popen([exe(name), "--data", data, *args], cwd=ROOT)
            stack.callback(stop, proc)
            children.append(proc)

        def wait(url, ready):
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                for child in children:
                    if child.poll() is not None:
                        raise RuntimeError(f"{child.args[0]} exited early")
                try:
                    with urlopen(url, timeout=2) as response:
                        if ready(response):
                            return
                except (URLError, TimeoutError):
                    pass
                time.sleep(0.1)
            raise TimeoutError(f"Waiting for {url}")

        start("neodymium-node", "--profile", "dev", "--oracle", "sim", "--vol", "0", "--port", port)
        wait(node + "/v1/markets", lambda r: any(
            m["id"] == 1 and (m["mark"] or 0) > 0 for m in json.load(r)["markets"]))
        env = dict(os.environ, ND_DEV_TOKEN=(data / "dev-token").read_text().strip())
        empty = subprocess.run([exe("examples/smoke"), node], env=env, capture_output=True,
                               text=True, timeout=15)
        if empty.returncode != 1 or "two-sided book" not in empty.stderr:
            raise RuntimeError(f"unexpected empty-book result: {empty.stdout} {empty.stderr}")
        subprocess.run([exe("examples/fast_latency"), port, "32"], env=env, check=True, timeout=60)
        front_port = free_port()
        frontend = f"http://127.0.0.1:{front_port}"
        start("nd-frontend", "--node", node, "--port", front_port, "--web", "web")
        start("nd-mm", "--node", node)
        wait(frontend + "/cosign", lambda r: r.status == 200)
        wait(node + "/v1/markets", lambda r: any(
            m["id"] == 1 and m["bids"] and m["asks"] for m in json.load(r)["markets"]))
        subprocess.run([exe("examples/smoke"), node], env=env, check=True, timeout=30)
        subprocess.run(["node", "web/test/orders.mjs", node, frontend],
                       cwd=ROOT, env=env, check=True, timeout=90)
    subprocess.run([exe("examples/reconcile"), data], check=True, timeout=180)

if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="nd-demo-") as tmp:
        run(Path(tmp))
