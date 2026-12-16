Follow a fill to settlement
===========================

An order and its execution can occupy different entries in the log.
Start with the sequence number on the **fill**. The receipt for the order
only shows what the sequencer accepted at submission time.

Read the evidence
-----------------

1. Open **Receipts** in the `local terminal <terminal.rst>`_ or request
   ``GET /v1/receipt/{seq}`` on port 8080. The browser checks inclusion under
   a signed checkpoint. Look for the execution price, size and counterparties.
2. The replica replays the ordered log under the recorded engine rules.
   It checks signed headers, state roots and event commitments independently
   of the sequencer.
3. Find the row with ``first_seq <= seq <= last_seq`` in
   ``GET /v1/proofs/batches``. Compare its batch number with the receipt's
   settlement field. A confirmed row carries the previous and next roots,
   register commitments and a hash of the published batch data.
4. To watch a running exchange, use ``GET /v1/proofs``. Compare ``head_seq``
   with ``proven_seq`` over time. The difference counts log entries, which
   include clock and oracle updates as well as orders.

What v16 checks
---------------

The `batcher <../crates/nd-settle/src/prove.rs>`_ cuts batches at 70
operations, eight authorizations, 48 action hashes or ten balance updates.
Expensive contract operations have a separate budget. A large signed
transaction can cross a batch boundary. The registers carry unfinished work
forward, including the running action hash and the remaining action count.

* The `Groth16 circuit <../crates/nd-settle/src/stream.rs>`_ checks session
  and oracle signatures, nonce changes, action hashes, trade balance changes
  and the ordered history of operations and intermediate roots.
* The `state machine <../contracts/src/StreamMachine.sol>`_ opens the previous
  registers, authenticates tree updates, checks public transition rules and
  reconstructs the 796 public inputs to the proof.
* The `record checker <../contracts/src/StreamRecords.sol>`_ combines all
  writes to each leaf. It compares the resulting net changes with the
  sorted records in calldata, including account, position and market
  preimages. A leaf restored to its starting value has no record.
* The `Rollup <../contracts/src/StreamRollup.sol>`_ verifies the proof against
  those inputs, checks the inbox and withdrawals, advances the commitments
  and records the SHA-256 digest of the published payload.

The Groth16 proof occupies 256 bytes. The variable-size state witness and
records are public. The API reports ``proof_bytes`` and ``witness_bytes``
separately. Neither figure measures the entire transaction.

**Scope.** The local setup uses development keys, trusted price inputs and
an allowlisted prover on chain 31337. Margin decisions, liquidation eligibility,
funding amounts and pool share pricing depend on the engine and replay.
Use test assets only.

Run the proof checks
--------------------

Use Rust 1.89 or later, Python 3.10 or later, Node.js 22 or later and Foundry
with Anvil, Cast, Forge and Solidity 0.8.28. Use Bash or Git Bash at the
repository root. Each integration test starts a disposable local exchange.

For CPU checks, use ``export ND_NO_GPU=1``. For a CUDA run, install ``nvcc``
and set these variables before building. Set ``ND_CUDA_ARCH`` if your GPU
requires a different target from ``sm_86``.

.. code-block:: bash

   export RAYON_NUM_THREADS=4 CARGO_PROFILE_RELEASE_LTO=off
   export ND_REQUIRE_GPU=1 ND_CUDA_DEVICES=0

.. code-block:: bash

   cargo build --locked --release -p nd-server -p nd-sdk -p nd-mm -p nd-settle \
     --bins --example bot_link --example hft_mm --example reconcile
   python tools/check_hft.py

The `end-to-end test <../tools/check_hft.py>`_ quotes both sides, crosses
them with a second account, verifies receipts and compares the state with
Anvil. It resubmits changed copies of an accepted batch using read-only
calls and checks that proving resumes after a restart.

To check circuit inputs against Solidity using freshly generated keys, run
the following in the same shell.

.. code-block:: bash

   cargo test --release --locked -p nd-settle --test stream
   cargo test --release --locked -p nd-settle --test circuit \
     stream_money_flows_match_solidity -- --ignored --nocapture
   (cd contracts && forge test)

Measure sustained throughput
----------------------------

Run the tests one at a time. The first sends unrestricted synthetic traffic
across 27 markets with an additional maker targeting ten updates per second.
The second isolates immediate-or-cancel orders against resting liquidity.

.. code-block:: bash

   python tools/check_flow.py --seconds 300 --maker-hz 10 --drain-timeout 180 \
     --require-realtime --json target/flow.json
   python tools/hft_lab.py --ioc-only --rates 26,32,38,44,50 --seconds 30 \
     --json target/ioc.json
   python tools/hft_lab.py --ioc-only --rates 50 --seconds 90 --json target/ioc50.json

Add ``--require-realtime`` to either fill test to return a failing exit code
when the verification queue grows beyond the test budget. Both write the
measurements before checking that limit.

**Five-minute sample** on a Ryzen 7 5700 and one RTX 3050, with four Rayon
threads, release LTO disabled, simulated prices and local Anvil.

======================  ============  =============
Unit                    Arrived / s   Verified / s
======================  ============  =============
Signed transactions            57.18          57.12
Order placements              112.03         111.92
Settlement operations         505.09         504.70
======================  ============  =============

A transaction can contain multiple placements. A placement can rest,
expire or fill. A trade can require several settlement operations. The
verified column counts only work covered by the end of the timed window.

All 60 samples showed two-sided books on all 27 markets. The oldest pending
entry across those samples was 426 ms old. At cutoff, 118 operations remained.
The test observed settlement through the cutoff 1.08 seconds later.
`Independent replay <../crates/nd-server/examples/reconcile.rs>`_ checked
2,519 reported batches including warm-up and catch-up.

The extra maker submitted 2,900 updates over 290 seconds. The exchange
accepted 2,897 and rejected three that would have crossed the book.
The 99th percentile was 5.44 ms to acknowledgement and 468 ms to the proof
report. These figures describe this workload and hardware. Use the JSON
output to compare a different order mix or machine.

**Immediate executions.** In the separate BTC-PERP test, all 5,700 orders
filled and settled. The 30-second steps at 26, 32, 38 and 44 orders per
second stayed within the queue budget. The 50 per second step exceeded it.

At 50 orders per second for 90 seconds the exchange matched 4,500 fills.
It verified 44.98 fills per second during the window and finished the rest
9.31 seconds later. Both accounts ended flat. Each fill in this workload
needs a balance update for each participant. Ten balance updates fit in
one proof, so the GPU needs to produce a proof every 100 ms to sustain
50 fills per second. Proof computation averaged 109.5 ms on this run.
