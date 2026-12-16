use nd_sdk::{Node, SecretKey, Trader, limit};
use nd_types::*;
use std::time::{Duration, Instant};

fn main() {
    let port: u16 = std::env::args().nth(1).expect("local dev port").parse().unwrap();
    let count: usize = std::env::args().nth(2).map_or(64, |s| s.parse().unwrap());
    assert!((1..=10000).contains(&count));
    let node = Node::new(&format!("http://127.0.0.1:{port}"));
    let mut book = node.fast_book(1, Duration::from_secs(5)).unwrap();
    let first = book.recv().unwrap();
    let mark = first.mark;
    assert!(mark > 0);
    println!("initial book seq={} mark={mark}", first.seq);
    for window in [0, 1, 16] {
        let key = SecretKey::from_seed(format!("demo-{:?}-{window}", std::time::SystemTime::now()).as_bytes());
        let mut me = Trader::register(&node, key).unwrap();
        node.credit(me.account, 100_000_000_000).unwrap();
        let mut socket = (window > 0).then(|| node.fast_orders(Duration::from_secs(5)).unwrap());
        let start = Instant::now();
        let orders: Vec<_> = (0..count)
            .map(|i| {
                me.sign(vec![if i % 2 == 0 {
                    limit(1, Side::Bid, mark - mark / 100, 1, TimeInForce::PostOnly)
                } else {
                    Action::CancelAll { market: Some(1) }
                }])
            })
            .collect();
        let signing = start.elapsed();
        let mut sent = 0;
        let mut stamps = Vec::with_capacity(count);
        let mut times = Vec::with_capacity(count);
        let mut last = 0;
        let started = Instant::now();
        for (i, tx) in orders.iter().enumerate() {
            let r = if let Some(s) = socket.as_mut() {
                while sent < count && s.pending() < window {
                    stamps.push(Instant::now());
                    s.send(sent as u64, &orders[sent]).unwrap();
                    sent += 1;
                }
                let receipt = s.recv().unwrap();
                assert_eq!(receipt.id, i as u64);
                assert_eq!(receipt.status, 200, "{}", receipt.body);
                receipt.body
            } else {
                stamps.push(Instant::now());
                node.submit(tx).unwrap()
            };
            times.push(stamps[i].elapsed());
            assert_eq!(r["ack"], "Accepted", "{r}");
            assert!(
                r["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|e| !e["type"].as_str().unwrap().contains("Rejected")),
                "{r}"
            );
            let seq = r["seq"].as_u64().unwrap();
            assert!(seq > last);
            last = seq;
        }
        let elapsed = started.elapsed().as_secs_f64();
        times.sort();
        let pct = |q| times[(count - 1) * q / 100usize];
        println!(
            "window {window} ({count} orders): {:.0} tx/s, p50 {:?}, p99 {:?}, signing avg {:?}",
            count as f64 / elapsed,
            pct(50usize),
            pct(99usize),
            signing / count as u32
        );
    }
    assert!(book.recv().unwrap().seq > first.seq);
}
