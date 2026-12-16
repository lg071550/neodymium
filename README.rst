Neodymium
=========

Neodymium is a perpetual futures exchange that's light enough to run on your own computer. It's a fun sandbox for playing around with CLOBs and market making.

It comes with a full exchange stack. There's a trading terminal drawn by my WebGPU renderer, `lanthanum <vendor/lanthanum>`__, and a market maker run by the exchange itself. Bots send realistic taker flow and compete with each other as makers. A ZK prover settles trades to contracts that check the proofs. Everything runs locally on a mid-range PC (tested on a Ryzen 7 5700 and an RTX 3050), and the prover keeps up with live trading across every market.

There are 27 perpetual futures: 10 crypto, 10 US stocks and ETFs, and 7 commodities.

.. image:: .github/terminal.png
   :alt: The trading terminal
   :width: 100%

The exchange
------------

Orders match by price, then time. You can send limit and market orders, IOC, FOK and post-only orders, stops, take-profits and reduce-only orders. Margin can be cross or isolated, with up to 100x on BTC, ETH and SOL, 50x on other crypto, 25x on commodities and 20x on stocks. Max leverage drops as a position gets bigger.

Crypto trades all the time. Stocks follow US market hours and commodities follow futures hours. Outside those hours they still trade, but they need more margin and stay inside a price band. The oracle uses a blend of price feeds from Hyperliquid, Lighter and Binance.

Funding is based on the gap between the mark and index price. It's shown as an hourly rate and charged every second. When an account gets liquidated, its position goes to the order book first. The liquidity pool takes whatever the book can't, the insurance fund covers losses, and auto-deleveraging is the last resort.

Market making
-------------

Taker orders wait 100 ms before they match, or 200 ms if they're marked as retail, which the terminal does by default. Maker quotes and cancels go through right away, so a maker can pull a stale quote before a taker hits it. Makers can also post RPI orders, which only fill against retail orders and have to price better than the public book.

A single transaction can replace a whole ladder of quotes on both sides. Market maker protection freezes your quoting if you get filled too much in a short window.

The books are never empty. Synthetic competitors quote against each other, send bursts of retail tape hits, split big orders into smaller ones and pick off stale quotes. They use the same exchange API you host. The exchange's liquidity pool also quotes every market, and anyone can deposit into it.

Proving
-------

Every order, clock tick and price update goes into one signed log. You get a signed receipt back within a few milliseconds, and matching never waits for the prover. The engine only uses integer math and reads time from the log, so a separate full node can replay the log and check that it ends up in the same state.

The prover cuts the log into batches and makes a Groth16 proof for each one. Each proof checks the signatures, nonces and balance changes in the batch, along with every state root in between. It runs on your GPU with custom CUDA kernels, or on the CPU if you don't have CUDA. The proving keys are generated on your machine the first time you start the exchange.

The contracts run on a local Anvil chain. They check each proof and the published state changes before they accept a batch, and withdrawals only pay out from proven state. If the exchange ignores a forced withdrawal for too long, anyone can freeze the vault and everyone withdraws from the last proven state.

On a Ryzen 7 5700 and RTX 3050, the prover kept up with all 27 markets under the default bot flow plus a maker updating its quotes ten times a second. The 99th percentile was 5.44 ms from sending an order to getting it acknowledged, and 468 ms from sending it to having it proven.

In the terminal, the Receipts page checks a fill in your browser and the Proofs page shows the prover's progress live. `guides/settlement.rst <guides/settlement.rst>`__ goes into what each part checks and how to run the benchmarks yourself.

Running it
----------

The simulator only needs Rust 1.89 or newer. It runs two quoting strategies against the same random price path, using the real matching engine:

.. code:: sh

   cargo run --locked --release -p nd-sim -- --minutes 1 --seed 25 --strategies reference,default

The full exchange also needs Python 3.10+, Node.js 22+, Foundry and Emscripten 7.0.1. For GPU proving, put CUDA's ``nvcc`` on your path before the first build.

.. code:: sh

   rustup target add wasm32-unknown-unknown
   cargo install --locked wasm-bindgen-cli --version 0.2.100
   python tools/build_web.py

   export DATA="$PWD/data/demo"
   ORACLE=sim bash tools/up.sh

The first start takes a few minutes while it builds everything, makes keys and deploys the contracts. Then open http://127.0.0.1:3000 in Chrome or Edge, which need WebGPU. New accounts start with 1,000 test USDC. Run ``bash tools/down.sh`` to stop it. Starting again with the same ``DATA`` picks up where you left off.

``FLOW=0`` turns off the synthetic flow and ``FLOW_MARKET=1`` keeps it on BTC only. ``PROVER=0`` turns off proving. Leave out ``ORACLE=sim`` to use the blended oracle. `guides/terminal.rst <guides/terminal.rst>`__ covers the rest.

To quote against the synthetic flow on the running exchange, use ``tools/live_mm.py`` and give it your own ``quote()`` function. For something faster, `hft_mm.rs <crates/nd-sdk/examples/hft_mm.rs>`__ is a Rust maker that streams the book and sends orders over binary WebSockets. There's also a Gymnasium environment in `tools/neodymium_env.py <tools/neodymium_env.py>`__ if you want to train a market maker with reinforcement learning. `guides/trading.rst <guides/trading.rst>`__ covers the API in more detail.

Layout
------

.. list-table::
   :header-rows: 1
   :widths: 30 70

   * - Crate
     - Contents
   * - `nd-engine <crates/nd-engine>`__
     - Matching, margin, funding, liquidations and the pool
   * - `nd-node <crates/nd-node>`__, `nd-replica <crates/nd-replica>`__
     - The sequencer and the full node that replays the log
   * - `nd-server <crates/nd-server>`__, `nd-sdk <crates/nd-sdk>`__
     - The HTTP and WebSocket API, price feeds and a client SDK
   * - `web <web>`__, `nd-wasm <crates/nd-wasm>`__
     - The terminal and its in-browser signer
   * - `nd-mm <crates/nd-mm>`__, `nd-sim <crates/nd-sim>`__
     - The bots, the pool's market maker and the simulator
   * - `nd-settle <crates/nd-settle>`__, `nd-zk <crates/nd-zk>`__
     - The circuit and the CPU and CUDA prover
   * - `contracts <contracts/src>`__
     - The vault and rollup contracts

Caveats
-------

Margin, liquidations and funding aren't currently proven, and are replay only.

License
-------

MIT. The market logos belong to their owners. Vendored libraries keep their own licenses, which are in their folders.
