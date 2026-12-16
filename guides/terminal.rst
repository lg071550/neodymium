Run the local exchange
======================

The full demo starts 27 perpetual markets, synthetic traders, a replay node
and a prover. Anvil runs the settlement contracts locally. The terminal
signs orders in your browser with a development key.

Build the terminal
------------------

Use Rust 1.89 or later, Python 3.10 or later, Node.js 22 or later, Git Bash
or Bash, and Foundry with Anvil, Cast, Forge and Solidity 0.8.28. Activate
Emscripten 7.0.1 in the same shell. Run these commands at the repository root.

.. code-block:: bash

   rustup target add wasm32-unknown-unknown
   cargo install --locked wasm-bindgen-cli --version 0.2.100
   python tools/build_web.py

The build produces a WebGPU interface in ``web/build`` and a Rust signer
in ``web/pkg``. Repeat the Python command after editing the renderer or signer.

For GPU proving, put ``nvcc`` on your path before the first build. The
default target is ``sm_86``. Set ``ND_CUDA_ARCH`` for a different GPU.
To require CUDA and use the settings from the
`five-minute test <settlement.rst>`_, run the following first.

.. code-block:: bash

   export RAYON_NUM_THREADS=4 CARGO_PROFILE_RELEASE_LTO=off
   export ND_REQUIRE_GPU=1 ND_CUDA_DEVICES=0

CPU proving works for functional checks. Under sustained synthetic traffic,
watch the proof queue on the **Proofs** page.

Start a session
---------------

Use a fresh directory for the current contracts. The first start builds the
services, generates local keys and deploys to Anvil. Allow several minutes.

.. code-block:: bash

   export DATA="$PWD/data/demo-v16"
   ORACLE=sim bash tools/up.sh

Open `the terminal <http://127.0.0.1:3000/>`_ in Chrome or Edge with WebGPU
enabled. The demo funds a new account with 1,000 test USDC. Choose **BTC-PERP**
and **Depth** to see resting liquidity as soon as the makers start. Candles
accumulate as the simulation runs.

* Send an order from **Trade** and open its fill in **Receipts**.
* Follow the fill's sequence number on **Proofs**. The sequencer can accept
  the next order while the previous batch is proving.
* To quote from Python, follow the `bot guide <trading.rst>`_ in another
  shell. Use the same data directory.

The node listens on ``127.0.0.1:8080``, the terminal on port 3000 and Anvil
on port 8545. Keep these services on loopback. Anyone with access to the
node can read account activity and replication data.

.. code-block:: bash

   curl http://127.0.0.1:8080/v1/markets
   curl http://127.0.0.1:8080/v1/proofs
   curl 'http://127.0.0.1:8080/v1/proofs/batches?limit=1'

Use ``ORACLE=sim`` for local prices. Omitting it starts the public price
feeds. The default synthetic workload runs across all markets without
waiting for settlement. Set ``FLOW_MARKET=1`` for BTC only or ``FLOW=0``
to stop synthetic traders while leaving the pool maker active.

Save and resume
---------------

From the startup shell, run the shutdown command and wait for the saved
block number. The final snapshot can take several minutes.

.. code-block:: bash

   bash tools/down.sh

Use the same ``DATA`` and ``CARGO_TARGET_DIR`` when restarting. The keys,
genesis, log and chain snapshot belong together. A restart restores the
contracts in the snapshot. To pick up new contract checks, start a new
directory. Keep v15 and v16 sessions separate.

If snapshot validation fails, the launcher leaves Anvil running. Keep the
directory intact and retry shutdown. After an unexpected Anvil exit, save
the directory and start a fresh one. The sequencer log alone cannot recover
the chain.
