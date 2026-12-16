import gzip
import json
import os
import subprocess
import tempfile
from pathlib import Path
from unittest.mock import patch

import demo_process as demo
from check_hft import check, free_port, read, stop, tool_path, wait_for

def run(data):
    state = data / "anvil-state.json"
    folder = data / "run"
    folder.mkdir()
    payload = "0x" + "ab" * 2048
    receipt = None
    tx = None
    for restart in (False, True):
        port = free_port()
        cmd = [tool_path("anvil"), "--silent", "--host", "127.0.0.1", "--port", str(port)]
        if restart:
            cmd.extend(["--load-state", state])
        chain = subprocess.Popen(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
        )

        def rpc(method, *args, port=port):
            request = {"jsonrpc": "2.0", "id": 1, "method": method, "params": args}
            return read(f"http://127.0.0.1:{port}", request)["result"]

        try:
            wait_for(chain, lambda: rpc("eth_chainId") == "0x7a69")
            if restart:
                check(
                    rpc("eth_getBlockByNumber", "latest", False)["hash"] == receipt["blockHash"],
                    "different head",
                )
                check(rpc("eth_getTransactionReceipt", tx) == receipt, "missing receipt")
                check(rpc("eth_getTransactionByHash", tx)["input"] == payload, "missing data")
                break
            owner, recipient = rpc("eth_accounts")[:2]
            tx = rpc("eth_sendTransaction", {"from": owner, "to": recipient, "data": payload})
            receipt = wait_for(chain, lambda tx=tx: rpc("eth_getTransactionReceipt", tx))
            record = {"pid": chain.pid, "identity": demo.identity(chain.pid)}
            (folder / "anvil.json").write_text(json.dumps(record))
            demo.save_snapshot(data, folder, chain.pid, port)
            saved = state.read_bytes()
            corrupt = "0x" + gzip.compress(b'{"block":{"number":"0x1"},"accounts":{').hex()
            valid = demo.chain_rpc("anvil_dumpState", port)
            for replies in [("0x1", corrupt), ("0x1", valid, "0x2"), ("0x2", valid)]:
                with patch.object(demo, "chain_rpc", side_effect=replies):
                    try:
                        demo.save_snapshot(data, folder, chain.pid, port)
                    except ValueError:
                        pass
                    else:
                        raise RuntimeError("accepted an incomplete or inconsistent state")
                check(state.read_bytes() == saved, "overwrote the last good snapshot")
        finally:
            stop(chain)
    print(
        "PASS restored local chain, receipt and transaction data. Invalid snapshots preserved the prior file."
    )

if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="nd-snapshot-") as tmp:
        run(Path(tmp))
