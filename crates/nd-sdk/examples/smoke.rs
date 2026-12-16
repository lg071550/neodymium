mod common;

use common::{Result, funded, wait_position};
use nd_sdk::{Node, accepted_seq, event_types, limit, market_order};
use nd_types::*;
use std::time::{Duration, Instant};

fn bid_price(node: &Node) -> Result<u64> {
    let start = Instant::now();
    loop {
        let snapshot = node.markets()?;
        let btc = snapshot["markets"]
            .as_array()
            .and_then(|ms| ms.iter().find(|m| m["id"] == 1))
            .ok_or("BTC market missing")?;
        if let (Some(bid), Some(ask)) = (btc["bids"][0][0].as_u64(), btc["asks"][0][0].as_u64())
            && bid > 0
            && ask > bid
            && btc["mark"].as_u64().unwrap_or_default() > 0
        {
            return ask
                .checked_sub(200)
                .filter(|p| *p > 0)
                .ok_or_else(|| "ask too low for a $20 offset".into());
        }
        if start.elapsed() > Duration::from_secs(5) {
            return Err("BTC needs a positive mark and a two-sided book. Check nd-oracle and nd-mm.".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn main() -> Result<()> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let node = Node::new(&url).with_timeout(Duration::from_secs(5));
    bid_price(&node)?;
    let mut me = funded(&node)?;
    println!("account {}", me.account);
    for (side, lots, retail, target) in [(Side::Bid, 100, false, 100), (Side::Ask, 40, true, 60)] {
        let started = Instant::now();
        let result = me.send(vec![market_order(1, side, lots, 50)], retail)?;
        let seq = accepted_seq(&result)?;
        println!(
            "{side:?} {lots} lots sealed at {seq} in {:.1?}: {:?}",
            started.elapsed(),
            event_types(&result)
        );
        wait_position(&me, 1, target)?;
        println!("confirmed {target} BTC lots");
    }
    let price = bid_price(&node)?;
    let r = me.send(vec![limit(1, Side::Bid, price, 10, TimeInForce::PostOnly)], false)?;
    let seq = accepted_seq(&r)?;
    if !event_types(&r).iter().any(|kind| kind == "OrderRested") {
        return Err(format!("bid did not rest: {r}").into());
    }
    println!("bid resting at {price} ticks, receipt {url}/v1/receipt/{seq}");
    Ok(())
}
