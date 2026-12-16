Write a market maker
====================

Python and Rust clients use the same matching engine as the terminal.
Use a fixed-price book for repeatable tests or connect to the
`full demo <terminal.rst>`_.

Local API
---------

From the repository root, build the node and the signing client. Python
uses the standard library and calls the Rust client for signed requests.

.. code-block:: bash

   cargo build --locked --release -p nd-server -p nd-sdk --bin neodymium-node --example bot_link
   python tools/check_bot.py

The `API test <../tools/check_bot.py>`_ starts a temporary node with a fixed
mark and exercises amendments, cancellation, a retail fill, a two-level
sweep, receipt lookup and automatic cancellation on timeout.

Try changing the size in the following example. Save it next to
`local_bot.py <../tools/local_bot.py>`_ in ``tools/``.

.. code-block:: python

   from local_bot import venue

   with venue() as (market, account):
       maker = account()
       mark = market["mark"]
       maker.quote(mark - 5, mark + 5, 3)
       print(maker.book()["bids"][0], maker.book()["asks"][0])

Prices are integer ticks and quantities are lots. Read ``tick_usd`` and
``lot_size`` for each instrument from ``GET /v1/markets``. On BTC-PERP, five
ticks are $0.50 and three lots are 0.003 BTC. Cash uses millionths of USDC.

Quote against synthetic traders
-------------------------------

With the demo running, open another shell at the repository root. Start
with the same ``DATA`` directory and Cargo target as the exchange.

.. code-block:: bash

   export DATA="$PWD/data/demo-v16"
   python tools/live_mm.py --market 1 --seconds 60 --hz 10 --width 5 --size 3

Each refresh reads inventory and the book, then replaces the bid and ask
together. The example cancels its quotes and tries to flatten its position
when the run ends. Inspect the final account state if the process stops early.

To supply a strategy, save this example in ``tools/`` and use the same
command-line flags. A price of zero disables that side.

.. code-block:: python

   from live_mm import main

   def quote(book, position, size, limit, width):
       mid = book["mark"]
       bid = mid - width if position + size <= limit else 0
       ask = mid + width if position - size >= -limit else 0
       return bid, ask

   if __name__ == "__main__":
       main(quote_fn=quote)

The threshold uses the last observed position. A fill can arrive between
the read and the next quote. Use ``new_fills()`` to consume executions once,
including multiple price levels at one sequence. Reconcile the position
if the client reports a gap in account history.

Connect a Rust client
---------------------

The `Rust maker <../crates/nd-sdk/examples/hft_mm.rs>`_ keeps eight requests
in flight while replacing two-sided quotes. It expects an empty, fixed-price
book. Run it through `the settlement test <settlement.rst>`_ for a fresh
environment with a second account to take both sides.

* ``/v1/fast/book/{market}`` streams the top five public levels over a binary
  WebSocket. Use the latest snapshot when the consumer falls behind.
* ``/v1/fast/orders`` accepts signed orders on a persistent WebSocket.
  Match each acknowledgement to its request before reusing the slot.
* ``GET /v1/receipt/{seq}`` looks up a log entry. Use the execution sequence
  to inspect the fill. A taker's acknowledgement can precede the trade.
* ``GET /v1/proofs/batches`` reports the sequence range and commitments of
  each verified batch. The `terminal API reference <http://127.0.0.1:3000/docs.html>`_
  includes the REST endpoints and WebSocket formats.

Reproduce a strategy comparison
-------------------------------

For a repeatable run without the server, replay two strategies against
the same seeded simulation. Compare spread, inventory and drawdown.

.. code-block:: bash

   cargo run --locked --release -p nd-sim -- --minutes 1 --seed 25 --strategies reference,default

Add ``--jsonl`` to record each result. The simulator runs the matching
engine in process. It excludes network latency and proving time.
