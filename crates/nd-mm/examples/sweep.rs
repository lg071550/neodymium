use std::time::{Duration, Instant};

use nd_sdk::{Node, SecretKey, Trader, market_order};
use nd_types::*;
use serde_json::Value;

fn market(node: &Node, id: MarketId) -> Option<Value> {
    node.markets()
        .ok()?
        .get("markets")?
        .as_array()?
        .iter()
        .find(|m| m["id"].as_u64() == Some(id as u64))
        .cloned()
}

fn depth(m: &Value, side: Side) -> (f64, u64) {
    let mark = m["mark"].as_f64().unwrap_or(0.0);
    let (key, sign) = if side == Side::Bid {
        ("asks", 1.0)
    } else {
        ("bids", -1.0)
    };
    let levels: Vec<(f64, u64)> = m[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| Some((l[0].as_f64()?, l[1].as_u64()?)))
        .collect();
    let best = levels.first().map_or(f64::NAN, |l| sign * (l.0 - mark) / mark * 1e4);
    (best, levels.iter().map(|x| x.1).sum())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let url = args
        .first()
        .filter(|a| a.starts_with("http"))
        .cloned()
        .unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let mut targets: Vec<(MarketId, f64)> = args
        .iter()
        .filter_map(|a| {
            let (m, usd) = a.split_once(':')?;
            Some((m.parse().ok()?, usd.parse().ok()?))
        })
        .collect();
    if targets.is_empty() {
        targets = vec![
            (1, 400_000.0),
            (2, 300_000.0),
            (3, 150_000.0),
            (6, 100_000.0),
            (12, 80_000.0),
        ];
    }
    let node = Node::new(&url);
    println!(
        "{:<11} {:>8} {:>7} {:>8}   {:<16} {:<16} {:<16}",
        "market", "order", "filled", "impact", "book before", "+150ms", "+1s"
    );
    for (i, (id, usd)) in targets.into_iter().enumerate() {
        let Some(before) = market(&node, id) else {
            println!("{id}: no such market");
            continue;
        };
        let mark = before["mark"].as_f64().unwrap_or(0.0);
        let usd_per_lot = mark * before["quote_per_tick_lot"].as_f64().unwrap_or(100.0) / 1e6;
        if usd_per_lot <= 0.0 {
            println!("{id}: no mark yet");
            continue;
        }
        let seed = format!("sweep-{}-{i}", std::process::id());
        let mut me = Trader::register(&node, SecretKey::from_seed(seed.as_bytes())).expect("register");
        node.credit(me.account, 20_000_000_000_000)
            .expect("credit (is the node in dev mode?)");
        let side = if usd < 0.0 { Side::Ask } else { Side::Bid };
        let lots = (usd.abs() / usd_per_lot).round() as u64;
        let show = |(best, lots): (f64, u64)| format!("{:>6.0}k @{:>+5.1}bp", lots as f64 * usd_per_lot / 1e3, best);
        let depth0 = show(depth(&before, side));
        me.send(vec![market_order(id, side, lots, 300)], false)
            .expect("market order");
        let sent = Instant::now();
        let mut filled = 0i64;
        let mut entry = 0.0;
        while sent.elapsed() < Duration::from_millis(1_500) {
            std::thread::sleep(Duration::from_millis(25));
            let a = node.account(me.account).expect("account");
            if let Some(p) = a["positions"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| p["market"].as_u64() == Some(id as u64))
            {
                filled = p["size"].as_i64().unwrap_or(0).abs();
                entry = p["entry_price"].as_f64().unwrap_or(0.0);
                break;
            }
        }
        let at_fill = Instant::now();
        let wait_until = |ms: u64| {
            let t = at_fill + Duration::from_millis(ms);
            std::thread::sleep(t.saturating_duration_since(Instant::now()));
            market(&node, id).map_or_else(|| "-".into(), |m| show(depth(&m, side)))
        };
        let soon = wait_until(150);
        let later = wait_until(1_000);
        println!(
            "{:<11} {:>7.0}k {:>6.0}% {:>6.1}bp   {:<16} {:<16} {:<16}",
            before["symbol"].as_str().unwrap_or("?"),
            usd / 1e3,
            filled as f64 / lots.max(1) as f64 * 100.0,
            if filled > 0 {
                usd.signum() * (entry - mark) / mark * 1e4
            } else {
                0.0
            },
            depth0,
            soon,
            later
        );
    }
}
