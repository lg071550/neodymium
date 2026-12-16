mod common;

use common::{Result, funded, wait_position};
use nd_sdk::{Node, accepted_seq, event_types, limit};
use nd_types::*;
use serde_json::json;
use std::time::{Duration, Instant};

const BURST: usize = 24;
const WINDOW: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(5);

fn main() -> Result<()> {
    let port: u16 = std::env::args().nth(1).ok_or("local dev port required")?.parse()?;
    let node = Node::new(&format!("http://127.0.0.1:{port}")).with_timeout(TIMEOUT);
    let mut maker = funded(&node)?;
    let mut taker = funded(&node)?;
    let mut book = node.fast_book(1, TIMEOUT)?;
    let mut orders = node.fast_orders(TIMEOUT)?;
    let mut ticks = Vec::new();
    let mut last = 0;
    let mut first = None;
    let mut elapsed = Duration::ZERO;
    let mut fill_seqs = vec![];
    for (round, (side, position)) in [(Side::Bid, 3), (Side::Ask, 0)].into_iter().enumerate() {
        let snap = book.recv()?;
        let mark = snap.mark;
        if mark < 100 || (round == 0 && (snap.asks[0].0 != 0 || snap.bids[0].0 != 0)) {
            return Err("expected a priced, isolated, initially empty BTC book".into());
        }
        let mut sent = 0;
        let mut starts = Vec::new();
        let start = Instant::now();
        for i in 0..BURST {
            while sent < BURST && orders.pending() < WINDOW {
                let spread = 5 + (sent % 3) as u64;
                let spec = LadderSpec {
                    market: 1,
                    bid_top: mark - spread,
                    ask_top: mark + spread,
                    step: 5,
                    levels: 2,
                    size: 10,
                    rpi_bid: 0,
                    rpi_ask: 0,
                    rpi_size: 0,
                    slot: 0,
                };
                let tx = maker.sign(vec![Action::SetLadder(spec)]);
                starts.push(Instant::now());
                orders.send((round * BURST + sent) as u64, &tx)?;
                sent += 1;
            }
            let r = orders.recv()?;
            ticks.push(starts[i].elapsed().as_micros());
            if r.id != (round * BURST + i) as u64 || r.status != 200 {
                return Err(format!("bad order response: {r:?}").into());
            }
            let seq = accepted_seq(&r.body)?;
            if seq <= last || !event_types(&r.body).iter().any(|k| k == "LadderSet") {
                return Err(format!("quote did not replace the ladder: {}", r.body).into());
            }
            first.get_or_insert(seq);
            last = seq;
        }
        elapsed += start.elapsed();
        let deadline = Instant::now() + TIMEOUT;
        let top = loop {
            let snapshot = book.recv()?;
            if snapshot.seq >= last {
                break snapshot;
            }
            if Instant::now() >= deadline {
                return Err("book did not catch up".into());
            }
        };
        let width = 5 + ((BURST - 1) % 3) as u64;
        if top.bids[0] != (mark - width, 10) || top.asks[0] != (mark + width, 10) {
            return Err(format!("unexpected quoted depth: {top:?}").into());
        }
        let price = if side == Side::Bid {
            top.asks[0].0
        } else {
            top.bids[0].0
        };
        let r = taker.send(vec![limit(1, side, price, 3, TimeInForce::Ioc)], false)?;
        let seq = accepted_seq(&r)?;
        wait_position(&maker, 1, -position)?;
        wait_position(&taker, 1, position)?;
        eprintln!(
            "{side:?} 3 lots at {price} ticks, maker {} lots, taker {position} lots",
            -position
        );
        fill_seqs.push(seq);
    }
    orders.send(2 * BURST as u64, &maker.sign(vec![Action::ClearLadder { market: 1 }]))?;
    let r = orders.recv()?;
    if r.status != 200 || !event_types(&r.body).iter().any(|k| k == "LadderCleared") {
        return Err(format!("ladder still active: {r:?}").into());
    }
    let end = accepted_seq(&r.body)?;
    let receipt = node.receipt(end)?;
    if receipt["seq"] != end || receipt["checkpoint"].is_null() {
        return Err("missing signed checkpoint for final cancel".into());
    }
    ticks.sort_unstable();
    println!(
        "{}",
        json!({
            "quotes": ticks.len(), "inflight": WINDOW, "maker": maker.account, "taker": taker.account,
            "first": first, "last": end, "ioc_sequences": fill_seqs,
            "quotes_per_second": (ticks.len() as f64 / elapsed.as_secs_f64()).round() as u64,
            "p50_us": ticks[ticks.len()/2], "p99_us": ticks[(ticks.len()*99).div_ceil(100)-1],
        })
    );
    Ok(())
}
