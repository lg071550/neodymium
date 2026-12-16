import time

from check_hft import check
from hft_lab import analyze, summary
from live_mm import prices
from local_bot import Refused, venue

def await_fills(bot, qty):
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        if bot.position() == qty:
            result = bot.new_fills()
            check(result and not bot.new_fills(), "missing or repeated fills")
            return result
        time.sleep(0.01)
    raise TimeoutError("fill unconfirmed")

def main():

    rows = [{"first_seq": 1, "last_seq": 8, "at": 5000, "quote": True, "op_count": 8}]
    delayed = analyze(rows, [(i + 1, i * 500, 300) for i in range(8)], 0, 4, 2, 0)
    check(
        not delayed["kept_up"]
        and not delayed["settled_in_window_per_s"]
        and delayed["drain_ms"] == 1000
        and delayed["peak_pending"] == 8,
        "drain counted as capacity",
    )
    check(summary([delayed]).endswith("NO"), "overload hidden by successful verification")
    timely = analyze([dict(rows[0], at=3900)], [(i + 1, 3500, 300) for i in range(8)], 0, 4, 2, 0)
    check(timely["kept_up"] and summary([timely]).endswith("yes"), "timely proof misclassified")
    with venue() as (spec, new_bot):
        maker, taker = new_bot(), new_bot()
        mark = maker.book()["mark"]
        check(mark == spec["mark"], "stale book")
        check(prices(maker.book(), 30, 3, 30, 4)[0] == 0, "inventory skew added to a long")
        check(prices(maker.book(), -30, 3, 30, 4)[1] == 0, "inventory skew added to a short")
        quote = maker.limit("buy", mark - 4, 9, client_id=1)
        oid = next(e["order_id"] for e in quote["events"] if e["type"] == "OrderRested")
        maker.send({"op": "amend", "order_id": oid, "price": mark - 6, "qty": 7})
        try:
            taker.limit("sell", mark - 7, 1)
        except Refused as e:
            check("PostOnlyWouldCross" in str(e), "unexpected refusal")
        else:
            raise AssertionError("crossing post-only accepted")
        maker.send({"op": "cancel_client", "client_id": 1})
        check(not maker.state()["orders"], "client cancellation failed")
        maker.limit("sell", mark + 6, 3, rpi=True, client_id=2)
        order = taker.limit("buy", mark + 10, 3, "ioc", retail=True)
        m = await_fills(maker, -3)
        t = await_fills(taker, 3)
        check(
            len(m) == len(t) == 1 and m[0]["rpi"] and t[0]["seq"] == m[0]["seq"] > order["seq"],
            "expected a delayed retail execution",
        )
        receipt = taker.request("receipt", seq=t[0]["seq"])
        check(receipt["fills"][0]["maker_account"] == maker.account, "wrong maker in receipt")
        maker.quote(mark - 3, mark + 3, 2, levels=2, step=1)
        taker.limit("sell", mark - 6, 3, "ioc", reduce_only=True)
        m = await_fills(maker, 0)
        t = await_fills(taker, 0)
        check(len(m) == len(t) == 2 and m[0]["seq"] == m[1]["seq"], "incomplete multi-level fill")
        maker.send({"op": "clear"})

        maker.send({"op": "heartbeat", "ms": 400})
        for _ in range(2):
            maker.limit("buy", mark - 5, 1)
            check(maker.state()["orders"], "protected order never rested")
            deadline = time.monotonic() + 2
            while maker.state()["orders"]:
                check(time.monotonic() < deadline, "expired timer failed to pull the order")
                time.sleep(0.05)
            maker.send({"op": "cancel_all"})
        print(
            "PASS book, amend, rejection, cancellation, retail RPI, receipt, multi-level IOC and timer rearm"
        )

if __name__ == "__main__":
    main()
