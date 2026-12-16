use std::sync::mpsc::Sender;
use std::time::Duration;

use nd_types::*;

use crate::core::{Request, unix_ms};
use crate::setup::{MARKETS, Signer};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn uniform(&mut self) -> f64 {
        ((self.next() >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    fn normal(&mut self) -> f64 {
        let (u, v) = (self.uniform(), self.uniform());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }
}

pub fn to_core(tx: Sender<Request>) -> impl FnMut(SignedPriceBatch) -> bool {
    move |b| {
        tx.send(Request::Entry {
            body: EntryBody::Oracle(b),
            reply: None,
        })
        .is_ok()
    }
}

pub fn run(key: &dyn Signer, start: Vec<(MarketId, u64)>, vol: f64, mut publish: impl FnMut(SignedPriceBatch) -> bool) {
    let mut rng = Rng(unix_ms());
    let mut prices: Vec<(MarketId, f64)> = start.iter().map(|&(m, p)| (m, p as f64)).collect();
    let mut last_ts = 0;
    loop {
        for (_, p) in prices.iter_mut() {
            *p *= (vol * rng.normal()).exp();
        }
        let ts = unix_ms().max(last_ts + 1);
        last_ts = ts;
        let batch = PriceBatch {
            timestamp_ms: ts,
            prices: prices
                .iter()
                .map(|&(market, p)| OraclePrice {
                    market,
                    price: p.round().max(1.0) as Price,
                })
                .collect(),
        };
        let sig = key.sign(nd_zk::txhash::price_batch_hash(&batch));
        if !publish(SignedPriceBatch { batch, sig }) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn starting_prices(mut marks: impl FnMut(MarketId) -> Option<Price>) -> Vec<(MarketId, u64)> {
    MARKETS.iter().map(|l| (l.id, marks(l.id).unwrap_or(l.start))).collect()
}
