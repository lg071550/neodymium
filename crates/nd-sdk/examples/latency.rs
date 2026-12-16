use std::time::Instant;

use nd_sdk::{Node, SecretKey, Trader, limit};
use nd_types::*;

fn main() {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let n: usize = std::env::args().nth(2).and_then(|x| x.parse().ok()).unwrap_or(32);
    if n == 0 {
        eprintln!("Use a positive transaction count.");
        std::process::exit(2);
    }
    let node = Node::new(&url);
    let mut me = Trader::register(
        &node,
        SecretKey::from_seed(format!("latency-{}", std::process::id()).as_bytes()),
    )
    .expect("register");
    node.credit(me.account, 100_000_000_000).expect("deposit");
    let mark = node.markets().expect("markets")["markets"][0]["mark"]
        .as_u64()
        .expect("BTC mark");
    if mark <= 5_100 {
        eprintln!("Wait for a BTC mark above 5,100 ticks before running the latency example.");
        std::process::exit(1);
    }
    let mut times = Vec::with_capacity(n);
    for i in 0..n {
        let action = if i % 2 == 0 {
            limit(1, Side::Bid, mark - 5_000 - (i as u64 % 100), 1, TimeInForce::PostOnly)
        } else {
            Action::CancelAll { market: Some(1) }
        };
        let tx = me.sign(vec![action]);
        let t = Instant::now();
        let r = node.submit(&tx).and_then(|reply| nd_sdk::accepted_seq(&reply));
        times.push(t.elapsed());
        if let Err(e) = r {
            eprintln!("Transaction {} failed: {e}", i + 1);
            std::process::exit(1);
        }
    }
    times.sort();
    let pct = |p: f64| times[((times.len() as f64 * p) as usize).min(times.len() - 1)];
    println!("{n} maker transactions, sent one at a time, sealed result back over HTTP:");
    println!(
        "  p50 {:.2?}  p90 {:.2?}  p99 {:.2?}  max {:.2?}",
        pct(0.5),
        pct(0.9),
        pct(0.99),
        times[times.len() - 1]
    );
}
