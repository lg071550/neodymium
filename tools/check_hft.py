import json
import os
import shutil
import subprocess
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path
from urllib.error import URLError
from urllib.request import Request, urlopen

from check_demo import ROOT, free_port, stop

def check(ok, message):
    if not ok:
        raise RuntimeError(message)

def tool_path(name):

    path = shutil.which(name)
    if name in ("anvil", "cast", "forge") and not path:
        path = shutil.which(name, path=str(Path.home() / ".foundry" / "bin"))
    if os.name == "nt" and name == "bash" and (not path or Path(path).parent.name.lower() == "system32"):

        candidates = [
            Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Git" / "bin" / "bash.exe",
            Path.home() / "AppData" / "Local" / "Programs" / "Git" / "bin" / "bash.exe",
        ]
        path = next((str(p) for p in candidates if p.is_file()), None)
        check(path, "Install Git Bash or put its bin directory first on PATH")
    check(path, f"Missing {name}")
    return path

def read(url, body=None):
    request = Request(
        url, data=json.dumps(body).encode() if body else None, headers={"Content-Type": "application/json"}
    )
    with urlopen(request, timeout=8) as response:
        return json.load(response)

def wait_for(process, fn, seconds=30):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        check(process.poll() is None, f"{process.args[0]} exited with {process.returncode}")
        try:
            value = fn()
            if value:
                return value
        except (URLError, TimeoutError, ConnectionError):
            pass
        time.sleep(0.05)
    raise TimeoutError(f"Timed out after {seconds}s waiting for {process.args[0]}")

def deploy(data, stack):
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    release = target / "release"
    env = os.environ.copy()
    for name in (
        "PK",
        "DEPLOYER_PK",
        "OPERATOR",
        "GOVERNANCE",
        "PROVER_ADDRESS",
        "PROVER2_ADDRESS",
        "USDC",
        "VK_HASH",
        "QUOTE_VK_HASH",
        "NODE_INIT_ARGS",
        "ND_ADMIN_TOKEN",
        "ETH_RPC_URL",
        "ND_DEV_TOKEN",
        "FORCE_DELAY",
        "ADMIN_DELAY",
        "MIN_DEPOSIT",
    ):
        env.pop(name, None)

    def exe(name):
        path = release / (name + (".exe" if os.name == "nt" else ""))
        check(path.is_file(), f"Missing {path}. Build the release binaries and examples first.")
        return str(path)

    def start(*args):
        process = subprocess.Popen(
            args,
            cwd=ROOT,
            stdin=subprocess.DEVNULL,
            env=env,
            stdout=subprocess.DEVNULL if args[0] == tools["anvil"] else None,
        )
        stack.callback(stop, process)
        return process

    for name in ("neodymium-node", "nd-fullnode", "nd-prover", "settle-verifier", "examples/reconcile"):
        exe(name)
    tools = {name: tool_path(name) for name in ("anvil", "cast", "forge", "bash", "node")}
    env["ND_CAST"] = tools["cast"]

    rpc_port = free_port()
    rpc_url = f"http://127.0.0.1:{rpc_port}"
    chain = start(tools["anvil"], "--silent", "--host", "127.0.0.1", "--port", rpc_port)

    def rpc(method, params):
        response = read(rpc_url, {"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
        if "error" in response:
            raise RuntimeError(f"{method} failed: {response['error']}")
        return response["result"]

    check(wait_for(chain, lambda: rpc("eth_chainId", [])) == hex(31337), "expected local Anvil")
    env.update(RPC=rpc_url, LOCAL_DEMO="1", NODE_PROFILE="dev", CARGO_TARGET_DIR=target.as_posix())
    (ROOT / "target").mkdir(exist_ok=True)

    subprocess.run(
        [tools["bash"], "tools/l1/deploy.sh", data.as_posix()],
        env=env,
        cwd=ROOT,
        check=True,
        timeout=600,
    )
    l1 = data / "l1.json"
    rollup = json.loads(l1.read_text())["rollup"]
    return exe, start, env, l1, rollup, rpc

def run(data, stack):
    exe, start, env, l1, rollup, rpc = deploy(data, stack)
    port = free_port()
    node = f"http://127.0.0.1:{port}"
    serve = (exe("neodymium-node"), "--data", data, "--port", port, "--profile", "dev", "--oracle")
    live = start(*serve, "sim", "--vol", "0")
    wait_for(live, lambda: (read(node + "/v1/markets")["markets"][0]["mark"] or 0) > 0)
    result = subprocess.check_output(
        [exe("examples/hft_mm"), port],
        cwd=ROOT,
        text=True,
        timeout=30,
        env=dict(env, ND_DEV_TOKEN=(data / "dev-token").read_text().strip()),
    )
    trade = json.loads(result)
    print("Local maker", result.strip(), flush=True)

    stop(live)
    paused = start(*serve, "none")
    snapshot = wait_for(paused, lambda: read(node + "/v1/markets"))
    check(snapshot["seq"] >= trade["last"], "restart lost the final cancellation")
    btc = snapshot["markets"][0]
    check(not btc["bids"] and not btc["asks"], "maker left a resting order")
    histories = {}
    for role in ("maker", "taker"):
        account = trade[role]
        state = read(f"{node}/v1/account/{account}")
        check(not state["positions"] and not state["orders"], "account did not finish flat")
        fills = read(f"{node}/v1/account/{account}/history?limit=50")["fills"]
        check(
            len(fills) == 2 and all(f["role"] == role and f["market"] == 1 and f["qty"] == 3 for f in fills),
            f"unexpected {role} history",
        )
        histories[role] = sorted(fills, key=lambda f: f["seq"])
    executions = []
    for order, maker, taker in zip(trade["ioc_sequences"], histories["maker"], histories["taker"]):
        check(
            all(maker[k] == taker[k] for k in ("seq", "price", "quote", "tick"))
            and maker["side"] != taker["side"],
            "maker and taker disagree about a fill",
        )
        check(
            order < taker["seq"] < trade["last"] and taker["order_id"] == order * 64,
            "execution does not match the delayed order",
        )
        executions.append(taker["seq"])
    print(f"Matched both fills at sequences {executions}", flush=True)
    subprocess.run([exe("examples/reconcile"), data], check=True, timeout=120)
    subprocess.run(
        [exe("nd-fullnode"), "--node", node, "--once", "--timeout", "60", "--l1", l1],
        check=True,
        timeout=75,
    )
    subprocess.run(
        ["node", "--test", "web/test/receipt.mjs"],
        cwd=ROOT,
        check=True,
        timeout=45,
        env=dict(
            env,
            ND_RECEIPT_TEST_URL=node,
            ND_RECEIPT_TEST_SEQ=",".join(map(str, [*executions, trade["last"]])),
        ),
    )
    prover = start(
        exe("nd-prover"),
        "--data",
        data,
        "--dev",
        "--node",
        node,
        "--keys-dir",
        data / "settle-keys",
        "--workers",
        "1",
    )

    def settled():
        state = read(node + "/v1/proofs")
        check(not state.get("error"), f"chain status: {state}")
        if state["proven_seq"] < trade["last"]:
            return None
        reports = read(node + "/v1/proofs/batches?limit=10000")["batches"]
        if reports and reports[-1]["batch"] == state["batches"]:
            return state, reports
        return None

    state, batches = wait_for(prover, settled, 600)
    check_rollup(rpc, rollup, state, batches)
    if json.loads(l1.read_text()).get("settlement_version") == 16:
        check(state["settlement_version"] == 16 and state["state_witness"] == "keccak256", "wrong verifier")
        check(all(not b["quote"] for b in batches), "stream used a legacy proof")
        check(all(b["proof_bytes"] == 256 and b["witness_bytes"] >= 1155 for b in batches), "proof sizes")
    else:
        check({b["quote"] for b in batches} == {True, False}, "need both full and quote proofs")
    check_receipts(node, trade, executions, batches, state)
    if json.loads(l1.read_text()).get("settlement_version") == 16:
        check_stream_verifier(rpc, rollup)
        for account in (trade["maker"], trade["taker"]):
            check_exit_path(rpc, state, read(f"{node}/v1/desert/{account}"), account)
        check_restart(start, prover, port, node, data, rpc, rollup, batches)

def check_exit_path(rpc, state, proof, account):
    def call(contract, signature, *words):
        selector = rpc("web3_sha3", ["0x" + signature.encode().hex()])[:10]
        data = selector + "".join(f"{word:064x}" for word in words)
        return int(rpc("eth_call", [{"to": contract, "data": data}, hex(state["block"])]), 16)

    check(proof["tree"] == "keccak256" and proof["account"] == account, "unexpected account opening")
    root = int(state["root"], 16)
    check(int(proof["root"]) == root, "desert root mismatch")
    vault = state["vault"]
    check(call(vault, "streamTree()") == 1, "wrong Vault tree")
    hasher = f"0x{call(vault, 'poseidon()'):040x}"
    field = 21888242871839275222246405745257275088548364400416034343698204186575808495617
    leaf = call(
        hasher,
        "hash(uint256[])",
        32,
        3,
        int(proof["cash"]) % field,
        int(proof["owner"], 16),
        proof["open_positions"],
    )
    siblings = [int(x) for level in proof["account_path"] for x in level]
    check(len(siblings) == 33, "wrong account path length")
    signature = "streamRoot(uint256,uint256,uint256[3][11])"
    index = (1 << 19) | account
    check(call(hasher, signature, index, leaf, *siblings) == root, "Vault account path mismatch")
    siblings[0] ^= 1
    check(call(hasher, signature, index, leaf, *siblings) != root, "Vault accepted an altered account path")

def check_stream_verifier(rpc, rollup):
    topic = rpc("web3_sha3", ["0x" + b"BatchProven(uint256,uint256,uint256,uint256)".hex()])
    logs = rpc(
        "eth_getLogs", [{"address": rollup, "topics": [topic], "fromBlock": "0x0", "toBlock": "latest"}]
    )
    check(logs, "no stream batches to test")
    event = logs[0]
    tx = rpc("eth_getTransactionByHash", [event["transactionHash"]])
    original = bytes.fromhex(tx["input"][2:])
    before = hex(int(tx["blockNumber"], 16) - 1)

    def submit(data, block):
        return rpc(
            "eth_call",
            [{"from": tx["from"], "to": rollup, "data": "0x" + data.hex(), "gas": tx["gas"]}, block],
        )

    check(submit(original, before) == "0x", "could not replay accepted proof")
    offset = 4 + int.from_bytes(original[4 + 15 * 32 : 4 + 16 * 32], "big") + 32
    wire = offset + 101
    length = int.from_bytes(original[wire - 4 : wire], "little")
    registers = wire + 3 + int.from_bytes(original[wire + 1 : wire + 3], "big") * 32
    records = wire + length
    count = int.from_bytes(original[offset + 21 : offset + 25], "little")
    pos = records
    for _ in range(count):
        flags = original[pos + 5]
        if flags == 2:
            break
        pos += 6 if flags == 1 else 38
    else:
        raise RuntimeError("no state preimage in initial batch")
    mutations = {
        "legacy selector": 35,
        "Groth16 point": 67,
        "result registers": 4 + 11 * 32 - 1,
        "message commitment": 4 + 12 * 32 - 1,
        "tree scheme": offset + 4,
        "slot count": wire,
        "register opening": registers + 31,
        "history": registers + 36 * 32 - 1,
        "opcode": registers + 36 * 32,
        "path": wire + length - 1,
        "record count": offset + 21,
        "record namespace": records,
        "record index": records + 1,
        "record flags": pos + 5,
        "record value": pos + 37,
        "preimage length": pos + 38,
        "preimage word": pos + 70,
        "replay": None,
    }
    for reason, index in mutations.items():
        data = bytearray(original)
        if index is not None:
            data[index] ^= 1
        try:
            submit(data, before if index is not None else "latest")
        except RuntimeError as err:
            check("revert" in str(err).lower(), f"unexpected RPC error for {reason}: {err}")
        else:
            raise RuntimeError(f"invalid stream transition accepted: {reason}")
    print(
        f"PASS: replayed accepted calldata, rejected {len(mutations)} altered or repeated submissions.",
        flush=True,
    )

def check_restart(start, prover, port, node, data, rpc, rollup, previous):
    from local_bot import Bot

    stop(prover)
    marker = Bot(port, data).close()
    resumed = start(*prover.args)

    def caught_up():
        state = read(node + "/v1/proofs")
        if state["proven_seq"] < marker:
            return None
        rows = read(node + "/v1/proofs/batches?limit=10000")["batches"]
        if len(rows) > len(previous) and len(rows) == state["batches"]:
            return state, rows

    state, rows = wait_for(resumed, caught_up, 180)
    check(rows[: len(previous)] == previous, "restart rewrote prior proofs")
    check_rollup(rpc, rollup, state, rows)
    print(f"PASS: resumed from {len(previous)} batches through sequence {state['proven_seq']}.", flush=True)

def check_rollup(rpc, rollup, state, batches):
    block = hex(state["block"])
    selectors = {}

    def call(name, arg=None):
        if name not in selectors:
            selectors[name] = subprocess.check_output([tool_path("cast"), "sig", name], text=True).strip()
        payload = selectors[name] + (f"{arg:064x}" if arg is not None else "")
        return rpc("eth_call", [{"to": rollup, "data": payload}, block])

    def snapshot():
        count = int(call("batches()"), 16)
        root = call("root()")
        ops = int(call("operations()"), 16) if int(call("DA_VERSION()"), 16) == 3 else None
        return count, root, ops, call("regsHash()")

    head = rpc("eth_blockNumber", [])
    count, root, ops, regs = snapshot()
    if int(head, 16) == state["block"] and head != rpc("eth_blockNumber", []):
        count, root, ops, regs = snapshot()
    check(count == len(batches) == state["batches"], "batch count mismatch")
    check(root == state["root"], f"API disagrees with Rollup at block {block}")
    check(root == batches[-1]["new_root"], f"proof report disagrees with Rollup at block {block}")
    if ops is not None:
        check(ops == sum(b["op_count"] for b in batches), "operation count mismatch")
    check(regs == batches[-1]["new_regs"], "Rollup registers mismatch")
    for i, b in enumerate(batches, 1):
        check(
            b["l1"] and b["batch"] == i and b["da_hash"] == call("daHash(uint256)", i),
            f"batch {i} missing from Rollup or DA mismatch",
        )
        if i > 1:
            previous = batches[i - 2]
            check(
                previous["last_seq"] + 1 == b["first_seq"]
                and previous["new_root"] == b["prev_root"]
                and previous["new_regs"] == b["prev_regs"],
                f"broken proof chain at {i}",
            )

def check_receipts(node, trade, executions, batches, state):
    for seq in [trade["first"], *trade["ioc_sequences"], *executions, trade["last"]]:
        receipt = read(f"{node}/v1/receipt/{seq}")
        match = [b for b in batches if b["first_seq"] <= seq <= b["last_seq"]]
        check(
            len(match) == 1
            and receipt["settlement"]
            == {"batch": match[0]["batch"], "l1": True, "status": "proven", "quote": match[0]["quote"]},
            f"incorrect receipt settlement for sequence {seq}",
        )
        if seq in executions:
            fills = receipt["fills"]
            check(
                not match[0]["quote"]
                and len(fills) == 1
                and fills[0]["maker_account"] == trade["maker"]
                and fills[0]["taker_account"] == trade["taker"],
                f"expected a full proof covering the fill at {seq}",
            )
    quotes = sum(b["quote"] for b in batches)
    print(
        f"PASS: {quotes} quote and {len(batches) - quotes} full batches. "
        f"Verified through seq {state['proven_seq']} at Anvil block {state['block']}. "
        "State root, registers, sequence ranges and every DA hash match."
    )

if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="nd-hft-") as tmp, ExitStack() as stack:
        run(Path(tmp), stack)
