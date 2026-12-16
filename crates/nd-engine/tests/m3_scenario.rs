use nd_engine::ledger::check_invariants;
use nd_engine::records::{MarketConfig, Params};
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn run(seed: u64) -> (H, [usize; 6]) {
    let params = Params {
        pool_market_cap_x: 5,
        pool_inventory_cap_x: 10,
        pool_brake_loss: 5_000,
        pool_lockup_ms: 20_000,
        redeem_epoch_ms: 10_000,
        redeem_min_shares: 1,
        ..Params::default()
    };
    let market = MarketConfig {
        price_band_bps: 2_000,
        ..MarketConfig::new(MARKET, "TEST-PERP")
    };
    let mut h = H::build(6, market, params, 300);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: INSURANCE_ACCOUNT,
            amount: 2_000,
        }),
    );
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 1,
            amount: 5_000,
        }),
    );
    assert!(rejections(&h.tx(1, vec![Action::PoolDeposit { amount: 4_500 }])).is_empty());
    let mut r = Rng::new(seed);
    let mut index = 100u64;
    let mut seen = [0usize; 6];
    for step in 0..4_000 {
        let mut ev = random_flow(&mut h, &mut r, 1, 6);
        if r.below(2) == 0 {
            index = match r.below(10) {
                0 => index.saturating_sub(3).max(60),
                1 => (index + 3).min(140),
                2..=4 => index.saturating_sub(1).max(60),
                5..=7 => (index + 1).min(140),
                _ => index,
            };
            ev.extend(h.oracle_update(50 + r.below(300), &[(MARKET, index)]));
        }
        for a in 1..=6 {
            if h.engine.margin(a).is_some_and(|m| m.equity < m.maintenance as i128) {
                ev.extend(h.liquidate(0, a));
            }
        }
        match r.below(60) {
            0 => ev.extend(h.apply(
                0,
                EntryBody::Dev(DevAction::Credit {
                    account: 1 + r.below(6) as u32,
                    amount: 1 + r.below(300),
                }),
            )),
            1 | 2 => ev.extend(h.apply(
                0,
                EntryBody::Dev(DevAction::Withdraw {
                    account: 1 + r.below(6) as u32,
                    amount: 1 + r.below(500),
                }),
            )),
            3 | 4 => ev.extend(h.tx(
                1 + r.below(6) as u32,
                vec![Action::PoolDeposit {
                    amount: 1 + r.below(150),
                }],
            )),
            5 | 6 => {
                let a = 1 + r.below(6) as u32;
                let held = h
                    .engine
                    .store
                    .holder(NLPV_VAULT_ID, a)
                    .map_or(0, |x| x.unlocked_shares(h.tick));
                if held > 0 {
                    ev.extend(h.tx(
                        a,
                        vec![Action::PoolRedeem {
                            shares: 1 + r.below(held),
                        }],
                    ));
                }
            }
            _ => {}
        }
        for e in &ev {
            match e.event {
                Event::LiquidationStarted { .. } => seen[0] += 1,
                Event::PoolTakeover { .. } => seen[1] += 1,
                Event::AutoDeleveraged { .. } => seen[2] += 1,
                Event::Withdrawal { .. } => seen[3] += 1,
                Event::PoolDeposited { .. } => seen[4] += 1,
                Event::PoolRedeemed { .. } => seen[5] += 1,
                _ => {}
            }
        }
        if let Err(e) = check_invariants(&mut h.engine.store) {
            panic!("seed {seed} step {step}: {e}");
        }
    }
    (h, seen)
}

#[test]
fn conservation_and_determinism_hold_through_liquidations_vaults_and_withdrawals() {
    for seed in [11u64, 12, 13] {
        let (mut h, seen) = run(seed);
        println!(
            "seed {seed}: liquidations {}, takeovers {}, ADL {}, withdrawals {}, pool deposits {}, redemptions {}",
            seen[0], seen[1], seen[2], seen[3], seen[4], seen[5]
        );
        assert!(
            seen[0] > 5 && seen[1] > 0 && seen[3] > 5,
            "seed {seed}: exercises liquidations and withdrawals: {seen:?}"
        );
        assert!(
            seen[4] > 5 && seen[5] > 0,
            "seed {seed}: exercises pool deposits and redemptions: {seen:?}"
        );
        check_invariants(&mut h.engine.store).unwrap();
        let (h2, _) = run(seed);
        assert_eq!(
            h.engine.store.digest(),
            h2.engine.store.digest(),
            "replay is deterministic"
        );
    }
}
