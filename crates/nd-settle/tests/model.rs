use nd_engine::MemStore;
use nd_engine::records::{Genesis, MarketConfig, Params};
use nd_engine::testkit::*;
use nd_settle::model::{Kind, Settlement};

pub fn genesis_of(h: &Harness<MemStore>) -> Genesis {
    Genesis {
        params: Params::default(),
        markets: vec![MarketConfig::new(MARKET, "TEST-PERP")],
        frontend_keys: vec![h.frontend.pubkey()],
        pool_owner: [0; 20],
        pool_key: h.keys[0].pubkey(),
        pool_seed: 0,
        oracle_key: [0; 32],
        rules: h.genesis.rules,
    }
}

#[test]
fn model_tracks_the_engine_exactly() {
    for seed in [1u64, 2, 3] {
        let mut h = Harness::<MemStore>::new(5);
        let mut s = Settlement::genesis(&genesis_of(&h));
        let mut kinds = std::collections::BTreeMap::<Kind, usize>::new();
        let mut done = 0;
        let mut feed =
            |h: &mut Harness<MemStore>, s: &mut Settlement, done: &mut usize, evs: &[Vec<nd_types::EventRecord>]| {
                for (entry, ev) in h.log[*done..].iter().zip(evs) {
                    for w in s.ingest(entry, ev) {
                        *kinds.entry(w.kind).or_default() += 1;
                    }
                }
                *done = h.log.len();
            };
        let mut replay =
            nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&genesis_of(&h), nd_engine::VerifyAll);
        let mut evs = Vec::new();
        for e in &h.log {
            let mut out = Vec::new();
            replay.apply(e, &mut out).unwrap();
            evs.push(out);
        }
        feed(&mut h, &mut s, &mut done, &evs);
        let mut r = Rng::new(seed);
        for round in 0..30 {
            let start = h.log.len();
            for _ in 0..50 {
                random_flow(&mut h, &mut r, 1, 5);
            }
            let mut evs = Vec::new();
            for e in &h.log[start..] {
                let mut out = Vec::new();
                replay.apply(e, &mut out).unwrap();
                evs.push(out);
            }
            feed(&mut h, &mut s, &mut done, &evs);
            s.check_against(&mut h.engine, &[MARKET], &[0, 1, 2, 3, 4, 5])
                .unwrap_or_else(|e| panic!("seed {seed} round {round}: {e}"));
        }
        println!("seed {seed}: ops by kind {kinds:?}");
        for k in [
            Kind::Action,
            Kind::Remove,
            Kind::FillBook,
            Kind::FillLadder,
            Kind::TakerEnd,
            Kind::InsertRem,
            Kind::LadderClear,
        ] {
            assert!(
                kinds.get(&k).copied().unwrap_or(0) > 0,
                "seed {seed}: no {k:?} ops generated"
            );
        }
    }
}

#[test]
fn model_tracks_the_risk_engine_exactly() {
    use nd_engine::records::{MarketConfig, Params};
    let mut seen = std::collections::BTreeMap::<Kind, usize>::new();
    for seed in [21u64, 22] {
        let params = Params {
            pool_market_cap_x: 5,
            pool_inventory_cap_x: 10,
            pool_brake_loss: 5_000,
            pool_lockup_ms: 20_000,
            redeem_min_shares: 1,
            ..Params::default()
        };
        let market = MarketConfig {
            price_band_bps: 2_000,
            mark_clamp_bps: 2_000,
            basis_window: 4,
            ..MarketConfig::new(MARKET, "TEST-PERP")
        };
        let mut h = Harness::<MemStore>::build(6, market, params, 300);
        h.apply(
            0,
            nd_types::EntryBody::Dev(nd_types::DevAction::Credit {
                account: nd_types::INSURANCE_ACCOUNT,
                amount: 2_000,
            }),
        );
        h.apply(
            0,
            nd_types::EntryBody::Dev(nd_types::DevAction::Credit {
                account: nd_types::POOL_ACCOUNT,
                amount: 2_000,
            }),
        );
        let mut s = Settlement::genesis(&h.genesis);
        let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
        let mut done = 0usize;
        let mut kinds = std::collections::BTreeMap::<Kind, usize>::new();
        let mut r = Rng::new(seed);
        let mut index = 100u64;
        for step in 0..1_500 {
            random_flow(&mut h, &mut r, 1, 6);
            if r.below(2) == 0 {
                index = match r.below(10) {
                    0 => index.saturating_sub(3).max(60),
                    1 => (index + 3).min(140),
                    2..=4 => index.saturating_sub(1).max(60),
                    5..=7 => (index + 1).min(140),
                    _ => index,
                };
                h.oracle_update(50 + r.below(300), &[(MARKET, index)]);
            }
            for a in 1..=6 {
                if h.engine.margin(a).is_some_and(|m| m.equity < m.maintenance as i128) {
                    h.liquidate(0, a);
                }
            }
            match r.below(60) {
                0 => {
                    h.apply(
                        0,
                        nd_types::EntryBody::Dev(nd_types::DevAction::Credit {
                            account: 1 + r.below(6) as u32,
                            amount: 1 + r.below(300),
                        }),
                    );
                }
                1 | 2 => {
                    h.apply(
                        0,
                        nd_types::EntryBody::Dev(nd_types::DevAction::Withdraw {
                            account: 1 + r.below(6) as u32,
                            amount: 1 + r.below(500),
                        }),
                    );
                }
                _ => {}
            }
            for e in &h.log[done..] {
                let mut ev = Vec::new();
                replay.apply(e, &mut ev).unwrap();
                for w in s.ingest(e, &ev) {
                    *kinds.entry(w.kind).or_default() += 1;
                }
            }
            done = h.log.len();
            if step % 25 == 0 {
                s.check_against(&mut h.engine, &[MARKET], &[0, 1, 2, 3, 4, 5, 6])
                    .unwrap_or_else(|e| panic!("seed {seed} step {step}: {e}"));
            }
        }
        println!("seed {seed}: {kinds:?}");
        for (k, n) in kinds {
            *seen.entry(k).or_default() += n;
        }
    }
    for k in [Kind::Debit, Kind::Transfer, Kind::PosMove, Kind::SysBegin] {
        assert!(seen.get(&k).copied().unwrap_or(0) > 0, "the flows exercise {k:?}");
    }
}

#[test]
fn an_account_proof_verifies_the_way_the_vault_walks_it() {
    let mut h = Harness::<MemStore>::new(3);
    h.submit(2, vec![nd_engine::testkit::post(nd_types::Side::Ask, 1_000, 5)], false);
    h.submit(3, vec![nd_engine::testkit::ioc(nd_types::Side::Bid, 1_000, 5)], false);
    let t = h.tick + 500;
    h.tick_to(t);
    let g = genesis_of(&h);
    let mut s = Settlement::genesis(&g);
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&g, nd_engine::VerifyAll);
    for e in &h.log {
        let mut ev = Vec::new();
        replay.apply(e, &mut ev).unwrap();
        s.ingest(e, &ev);
    }
    for account in [1u64, 2, 3] {
        let (leaf, path) = s.account_proof(account).expect("account");
        assert_eq!(
            leaf.open,
            (account != 1) as u64,
            "account {account}: the leaf counts its open positions"
        );
        let mut node = nd_zk::poseidon::hash(&[nd_settle::fi(leaf.collateral), leaf.owner, nd_settle::f(leaf.open)]);
        let index = (1u64 << nd_settle::NS_SHIFT) | account;
        assert_eq!(path.len(), nd_settle::LEVELS);
        for (h, sibs) in path.iter().enumerate() {
            let pos = ((index >> (2 * h)) & 3) as usize;
            let mut ch = Vec::new();
            let mut k = 0;
            for c in 0..4 {
                if c == pos {
                    ch.push(node);
                } else {
                    ch.push(sibs[k]);
                    k += 1;
                }
            }
            node = nd_zk::poseidon::hash(&ch);
        }
        assert_eq!(node, s.root(), "account {account}");
    }
}
