import ctypes
import gzip
import http.client
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

NAMES = {
    "frontend": "nd-frontend",
    "flow": "nd-flow",
    "mm": "nd-mm",
    "oracle": "nd-oracle",
    "prover": "nd-prover",
    "fullnode": "nd-fullnode",
    "node": "neodymium-node",
    "anvil": "anvil",
}

def identity(pid):
    if not isinstance(pid, int) or pid <= 1:
        return None
    if os.name == "nt":
        from ctypes import wintypes as w

        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = w.HANDLE
        handle = w.HANDLE(kernel.OpenProcess(0x1000, False, pid))
        if not handle:
            return None
        try:
            times = [w.FILETIME() for _ in range(4)]
            if not kernel.GetProcessTimes(handle, *map(ctypes.byref, times)):
                return None
            if times[1].dwLowDateTime or times[1].dwHighDateTime:
                return None
            path = ctypes.create_unicode_buffer(32768)
            size = w.DWORD(len(path))
            if not kernel.QueryFullProcessImageNameW(handle, 0, path, ctypes.byref(size)):
                return None
            return [Path(path.value).stem, times[0].dwHighDateTime, times[0].dwLowDateTime]
        finally:
            kernel.CloseHandle(handle)
    proc = Path("/proc") / str(pid)
    if sys.platform.startswith("linux"):
        try:
            return [
                Path(os.readlink(proc / "exe")).name.removesuffix(" (deleted)"),
                (proc / "stat").read_text().rsplit(")", 1)[1].split()[19],
            ]
        except OSError:
            return None
    result = subprocess.run(
        ["ps", "-p", str(pid), "-o", "lstart=", "-o", "comm="],
        capture_output=True,
        check=False,
        text=True,
        env=dict(os.environ, LC_ALL="C"),
    )
    parts = result.stdout.split(None, 5)
    return [Path(parts[5].strip()).name, *parts[:5]] if len(parts) == 6 else None

def current(folder, name):
    file = folder / (name + ".json")
    if not file.exists():
        return None
    record = json.loads(file.read_text())
    pid = record["pid"]
    active = identity(pid)
    if active and active[0] == NAMES[name] and active == record["identity"]:
        return pid
    return None

def launch(data, folder, name, args):
    if current(folder, name):
        raise SystemExit(f"{name} is already running for {data}")
    folder.mkdir(exist_ok=True)
    args[0] = shutil.which(args[0]) or args[0]
    with (data / "logs" / (name + ".log")).open("wb") as log:
        child = subprocess.Popen(
            args,
            stdout=log,
            stderr=log,
            stdin=subprocess.DEVNULL,
            start_new_session=os.name != "nt",
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
        )
    try:
        info = identity(child.pid)
        if not info or info[0] != NAMES[name]:
            raise SystemExit(f"{name} failed to start. See {data / 'logs'}.")
        path = folder / (name + ".json")
        tmp = path.with_suffix(".tmp")
        tmp.write_text(json.dumps({"pid": child.pid, "identity": info, "snapshot_on_stop": name == "anvil"}))
        tmp.replace(path)
    except BaseException:
        if child.poll() is None:
            child.terminate()
        raise

def chain_rpc(method, port=8545):
    rpc = http.client.HTTPConnection("127.0.0.1", port, timeout=300 if method == "anvil_dumpState" else 10)
    try:
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": []})
        rpc.request("POST", "/", body, {"Content-Type": "application/json"})
        reply = json.load(rpc.getresponse())
        if "error" in reply:
            raise ValueError(f"{method} failed: {reply['error']}")
        return reply["result"]
    finally:
        rpc.close()

def snapshot_height(state):
    checker = (
        Path(os.environ.get("CARGO_TARGET_DIR", "target"))
        / "release"
        / ("nd-fullnode.exe" if os.name == "nt" else "nd-fullnode")
    )
    if not checker.is_file():
        height = json.load(state)["block"]["number"]
        return int(height, 0) if isinstance(height, str) else height
    result = subprocess.run(
        [checker, "--anvil-head"],
        stdin=state,
        check=False,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=300,
        creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
    )
    if result.returncode:
        raise ValueError("Incomplete Anvil state")
    return int(result.stdout)

def save_snapshot(data, folder, pid, port=8545):
    head = int(chain_rpc("eth_blockNumber", port), 16)
    payload = chain_rpc("anvil_dumpState", port)
    if not payload.startswith("0x"):
        raise ValueError("Unexpected Anvil dump")
    packed = bytes.fromhex(payload[2:])
    del payload
    with tempfile.TemporaryDirectory(dir=data, prefix="anvil-") as tmp:
        path = Path(tmp) / "state.json"
        with path.open("wb") as dest, gzip.GzipFile(fileobj=io.BytesIO(packed)) as src:
            shutil.copyfileobj(src, dest, length=1024 * 1024)
            dest.flush()
            os.fsync(dest.fileno())
        del packed
        with path.open("rb") as state:
            if snapshot_height(state) != head:
                raise ValueError("Snapshot height disagrees with Anvil")
        if current(folder, "anvil") != pid or int(chain_rpc("eth_blockNumber", port), 16) != head:
            raise ValueError("Anvil changed during shutdown")
        path.replace(data / "anvil-state.json")
    print(f"Saved local chain through block {head}")

def drain_prover(data, folder):
    if not current(folder, "node") or not current(folder, "anvil"):
        return
    report = data / "proven.jsonl"
    deadline = time.monotonic() + 15
    stable = time.monotonic()
    previous = None
    while time.monotonic() < deadline and current(folder, "prover"):
        state = (chain_rpc("eth_blockNumber"), report.stat().st_size if report.exists() else 0)
        if state != previous:
            previous = state
            stable = time.monotonic()
        elif time.monotonic() - stable > 1.5:
            return
        time.sleep(0.2)

def stop(data, folder, name):
    pid = current(folder, name)
    if pid is None:
        return
    if name == "prover":
        try:
            drain_prover(data, folder)
        except (OSError, ValueError, KeyError, http.client.HTTPException):
            pass
    if name == "anvil":
        try:
            save_snapshot(data, folder, pid)
        except (
            EOFError,
            OSError,
            ValueError,
            KeyError,
            http.client.HTTPException,
            subprocess.TimeoutExpired,
        ) as e:
            raise SystemExit(f"Anvil left running. Could not confirm a new state snapshot: {e}") from e
    if current(folder, name) == pid:
        try:
            os.kill(pid, signal.SIGINT if name == "anvil" and os.name != "nt" else signal.SIGTERM)
        except ProcessLookupError:
            pass
    for _ in range(100):
        if current(folder, name) != pid:
            (folder / (name + ".json")).unlink(missing_ok=True)
            return
        time.sleep(0.1)
    raise SystemExit(f"{name} did not stop. Check {data / 'logs'}.")

def main():
    action, directory, *args = sys.argv[1:]
    data = Path(directory)
    folder = data / "run"
    if action == "start":
        launch(data, folder, args[0], args[1:])
    elif action == "stop":
        for name in NAMES:
            stop(data, folder, name)
    elif action == "idle":
        active = [n for n in NAMES if current(folder, n)]
        if active:
            raise SystemExit(f"Stop this demo before restarting ({', '.join(active)}).")
        state = folder / "anvil.json"
        if state.exists() and json.loads(state.read_text()).get("snapshot_on_stop"):
            raise SystemExit(
                "Local Anvil exited before a verified shutdown. Preserve this directory and use a new DATA directory."
            )
    elif action == "ready":
        pending = {"fullnode": "verified "}
        if "prover" in args:
            pending["prover"] = "prover ready in "
        deadline = time.monotonic() + int(os.getenv("START_TIMEOUT", "300"))
        while True:
            for name in args:
                file = data / "logs" / (name + ".log")
                if not current(folder, name):
                    raise SystemExit(f"{name} stopped during startup. See {file}.")
                if name in pending and pending[name] in file.read_text(errors="replace"):
                    del pending[name]
            if not pending:
                return
            if time.monotonic() >= deadline:
                raise SystemExit(f"Timed out waiting for {', '.join(pending)}. See {data / 'logs'}.")
            time.sleep(0.5)
    else:
        raise SystemExit("expected start, ready, idle or stop")

if __name__ == "__main__":
    main()
