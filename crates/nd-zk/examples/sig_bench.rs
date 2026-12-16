use std::time::Instant;

use nd_types::*;
use nd_zk::eddsa::{SecretKey, verify_bytes};
use nd_zk::txhash::tx_hash;

fn main() {
    let k = SecretKey::from_seed(b"bench");
    let pk = k.pubkey();
    let place = |p| {
        Action::Place(NewOrder {
            market: 1,
            side: Side::Bid,
            price: p,
            qty: 10,
            tif: TimeInForce::PostOnly,
            kind: OrderKind::Limit,
            stp: StpMode::CancelMaker,
            client_id: 0,
            reduce_only: false,
        })
    };
    for n in [1usize, 14, 64] {
        let body = TxBody {
            account: 1,
            key_slot: 0,
            nonce: 1,
            actions: (0..n as u64).map(|i| place(100 + i)).collect(),
        };
        let iters = 300;
        let t = Instant::now();
        let mut h = nd_zk::F::from(0u64);
        for _ in 0..iters {
            h = tx_hash(&body);
        }
        let hash_us = t.elapsed().as_secs_f64() * 1e6 / iters as f64;
        let sig = k.sign(h).to_bytes();
        let t = Instant::now();
        for _ in 0..iters {
            let _ = k.sign(h);
        }
        let sign_us = t.elapsed().as_secs_f64() * 1e6 / iters as f64;
        let t = Instant::now();
        for _ in 0..iters {
            assert!(verify_bytes(&pk, h, &sig));
        }
        let verify_us = t.elapsed().as_secs_f64() * 1e6 / iters as f64;
        println!("{n:>2} actions: tx hash {hash_us:>7.1} us   sign {sign_us:>7.1} us   verify {verify_us:>7.1} us");
    }
}
