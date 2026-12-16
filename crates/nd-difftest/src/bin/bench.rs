use std::time::{Duration, Instant};

use nd_difftest::Rng;
use nd_engine::records::{Genesis, MarketConfig, Params};
use nd_engine::testkit::SecretKey as Keypair;
use nd_engine::testkit::{MARKET, sign_tx};
use nd_engine::{Engine, MemStore, PreVerified, SigPolicy, VerifyAll};
use nd_types::*;

const MAKERS: u32 = 3;
const TAKERS: u32 = 2;
const ACCOUNTS: u32 = MAKERS + TAKERS;

#[derive(Clone)]
enum Flow {
    Requote { acct: u32, mid: u64, half_spread: u64 },
    Take { acct: u32, bid: bool, price: u64, qty: u64 },
}

fn flow(rounds: usize) -> Vec<Flow> {
    let mut r = Rng(0x5eed);
    let mut mid = 100_000u64;
    let mut out = Vec::new();
    for _ in 0..rounds {
        match r.below(10) {
            0 | 1 => mid -= 1,
            2 | 3 => mid += 1,
            _ => {}
        }
        for m in 0..MAKERS {
            out.push(Flow::Requote {
                acct: 1 + m,
                mid,
                half_spread: 1 + m as u64,
            });
        }
        for t in 0..TAKERS {
            let bid = r.below(2) == 0;
            let price = if bid { mid + 3 } else { mid - 3 };
            out.push(Flow::Take {
                acct: 1 + MAKERS + t,
                bid,
                price,
                qty: 1 + r.below(60),
            });
        }
    }
    out
}

fn new_actions(f: &Flow) -> (u32, Vec<Action>) {
    let place = |side, price, qty, tif| {
        Action::Place(NewOrder {
            market: MARKET,
            side,
            price,
            qty,
            tif,
            kind: OrderKind::Limit,
            stp: StpMode::CancelMaker,
            client_id: 0,
            reduce_only: false,
        })
    };
    match *f {
        Flow::Requote { acct, mid, half_spread } => {
            let mut a = vec![Action::CancelAll { market: Some(MARKET) }];
            for l in 0..5 {
                a.push(place(Side::Bid, mid - half_spread - l, 10, TimeInForce::PostOnly));
                a.push(place(Side::Ask, mid + half_spread + l, 10, TimeInForce::PostOnly));
            }
            (acct, a)
        }
        Flow::Take { acct, bid, price, qty } => (
            acct,
            vec![place(
                if bid { Side::Bid } else { Side::Ask },
                price,
                qty,
                TimeInForce::Ioc,
            )],
        ),
    }
}

fn run_new<V: SigPolicy>(sigs: V, flows: &[Flow], keys: &[Keypair]) -> (Duration, usize, usize) {
    let genesis = Genesis {
        params: Params::default(),
        markets: vec![MarketConfig {
            standard_delay_ms: 0,
            retail_delay_ms: 0,
            ..MarketConfig::new(MARKET, "BENCH")
        }],
        frontend_keys: vec![],
        pool_owner: [0; 20],
        pool_key: keys[0].pubkey(),
        pool_seed: 0,
        oracle_key: [0; 32],
        rules: nd_engine::records::RULES_CURRENT,
    };
    let mut e: Engine<MemStore, V> = Engine::genesis(&genesis, sigs);
    let mut seq = 0;
    let mut out = Vec::new();
    for a in 1..=ACCOUNTS {
        for body in [
            EntryBody::Dev(DevAction::CreateAccount {
                owner: [0; 20],
                key: keys[a as usize].pubkey(),
            }),
            EntryBody::Dev(DevAction::Credit {
                account: a,
                amount: 1 << 50,
            }),
        ] {
            seq += 1;
            e.apply(&IngestEntry { seq, tick: 1, body }, &mut out).unwrap();
        }
    }
    let mut nonces = vec![0u64; keys.len()];
    let entries: Vec<IngestEntry> = flows
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let (acct, actions) = new_actions(f);
            nonces[acct as usize] += 1;
            let body = TxBody {
                account: acct,
                key_slot: 0,
                nonce: nonces[acct as usize],
                actions,
            };
            seq += 1;
            IngestEntry {
                seq,
                tick: 2 + i as u64 / 5,
                body: EntryBody::Tx(sign_tx(&keys[acct as usize], body, None)),
            }
        })
        .collect();
    out.clear();
    let t = Instant::now();
    for entry in &entries {
        e.apply(entry, &mut out).unwrap();
    }
    let last_tick = entries.last().map_or(0, |e| e.tick);
    e.apply(
        &IngestEntry {
            seq: seq + 1,
            tick: last_tick + 1,
            body: EntryBody::Tick,
        },
        &mut out,
    )
    .unwrap();
    let elapsed = t.elapsed();
    let fills = out.iter().filter(|r| matches!(r.event, Event::Fill { .. })).count();
    (elapsed, out.len(), fills)
}

fn run_v0(flows: &[Flow]) -> (Duration, usize, usize) {
    use v0_types as t;
    let op = v0_crypto::Keypair::from_seed(b"op");
    let keys: Vec<v0_crypto::Keypair> = (0..=ACCOUNTS)
        .map(|i| v0_crypto::Keypair::from_seed(format!("b{i}").as_bytes()))
        .collect();
    let mut state = v0_engine::State::new(op.pubkey());
    let mut n = 0;
    let mut sys = |action| {
        n += 1;
        t::Tx::System(v0_crypto::sign_system_tx(&op, t::SystemTxBody { nonce: n, action }))
    };
    let mut g = vec![sys(t::SystemAction::CreateMarket(t::MarketConfig {
        id: MARKET as u32,
        symbol: "BENCH".into(),
        maker_fee_bps: 0,
        taker_fee_bps: 0,
        rpi_min_improvement_ticks: 1,
    }))];
    for a in 1..=ACCOUNTS {
        g.push(sys(t::SystemAction::RegisterAccount {
            account: a as u64,
            pubkey: keys[a as usize].pubkey(),
        }));
    }
    v0_engine::apply_batch(&mut state, 1, &g).unwrap();

    let place = |side, price, qty, tif| {
        t::Action::Place(t::NewOrder {
            market: MARKET as u32,
            side,
            price,
            qty,
            tif,
            order_type: t::OrderType::Limit,
            stp: t::StpMode::CancelMaker,
            client_id: 0,
        })
    };
    let mut nonces = vec![0u64; keys.len()];
    let txs: Vec<t::Tx> = flows
        .iter()
        .map(|f| {
            let (acct, actions) = match *f {
                Flow::Requote { acct, mid, half_spread } => {
                    let mut a = vec![t::Action::CancelAll {
                        market: Some(MARKET as u32),
                    }];
                    for l in 0..5 {
                        a.push(place(t::Side::Bid, mid - half_spread - l, 10, t::TimeInForce::PostOnly));
                        a.push(place(t::Side::Ask, mid + half_spread + l, 10, t::TimeInForce::PostOnly));
                    }
                    (acct, a)
                }
                Flow::Take { acct, bid, price, qty } => {
                    let side = if bid { t::Side::Bid } else { t::Side::Ask };
                    (acct, vec![place(side, price, qty, t::TimeInForce::Ioc)])
                }
            };
            nonces[acct as usize] += 1;
            let body = t::UserTxBody {
                account: acct as u64,
                nonce: nonces[acct as usize],
                actions,
            };
            t::Tx::User(v0_crypto::sign_user_tx(&keys[acct as usize], body, None))
        })
        .collect();
    let mut events = 0;
    let mut fills = 0;
    let start = Instant::now();
    for (i, tx) in txs.iter().enumerate() {
        let ev = v0_engine::apply_batch(&mut state, 2 + i as u64, std::slice::from_ref(tx)).unwrap();
        events += ev.len();
        fills += ev.iter().filter(|r| matches!(r.event, t::Event::Fill { .. })).count();
    }
    (start.elapsed(), events, fills)
}

fn main() {
    let rounds: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(20_000);
    let flows = flow(rounds);
    let actions: usize = flows.iter().map(|f| new_actions(f).1.len()).sum();
    let keys: Vec<Keypair> = (0..=ACCOUNTS)
        .map(|i| Keypair::from_seed(format!("bench-{i}").as_bytes()))
        .collect();
    println!(
        "{} transactions, {} actions ({} rounds of {} maker requotes + {} taker IOCs)",
        flows.len(),
        actions,
        rounds,
        MAKERS,
        TAKERS
    );

    let report = |name: &str, (d, ev, fills): (Duration, usize, usize)| {
        println!(
            "{name:<34} {:>8.1} ms  {:>6.2} us/tx  {:>6.0} ns/action  {:>9.0} tx/s   events {ev}  fills {fills}",
            d.as_secs_f64() * 1e3,
            d.as_secs_f64() * 1e6 / flows.len() as f64,
            d.as_secs_f64() * 1e9 / actions as f64,
            flows.len() as f64 / d.as_secs_f64(),
        );
        fills
    };
    let k = &keys[1];
    let h = nd_zk::F::from(7u64);
    let sig = k.sign(h).to_bytes();
    let n = 2_000;
    let t = Instant::now();
    for _ in 0..n {
        assert!(nd_zk::eddsa::verify_bytes(&k.pubkey(), h, &sig));
    }
    println!(
        "{:<34} {:>8.2} us/verify",
        "Baby Jubjub EdDSA verify (new)",
        t.elapsed().as_secs_f64() * 1e6 / n as f64
    );
    let k0 = v0_crypto::Keypair::from_seed(b"v0");
    let sig0 = k0.sign(b"d", &[7u8; 600]);
    let t = Instant::now();
    for _ in 0..n {
        assert!(v0_crypto::verify(&k0.pubkey(), b"d", &[7u8; 600], &sig0));
    }
    println!(
        "{:<34} {:>8.2} us/verify",
        "Ed25519 verify_strict (v0)",
        t.elapsed().as_secs_f64() * 1e6 / n as f64
    );

    let mut fill_counts = Vec::new();
    for _ in 0..2 {
        fill_counts.push(report("v0 engine (verifies signatures)", run_v0(&flows)));
        fill_counts.push(report("new engine, VerifyAll", run_new(VerifyAll, &flows, &keys)));
        fill_counts.push(report(
            "new engine, PreVerified (core)",
            run_new(PreVerified, &flows, &keys),
        ));
    }
    assert!(
        fill_counts.windows(2).all(|w| w[0] == w[1]),
        "engines disagree on fill count"
    );
}
