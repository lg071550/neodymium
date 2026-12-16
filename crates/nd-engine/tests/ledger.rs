use nd_engine::ledger::check_invariants;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

#[test]
fn conservation_invariants_hold_after_every_entry() {
    for seed in [1u64, 2, 3] {
        let mut h = H::funded(4, 3);
        let mut r = Rng::new(seed);
        let mut negative = false;
        for step in 0..3_000 {
            random_flow(&mut h, &mut r, 1, 4);
            if r.below(40) == 0 {
                let account = 1 + r.below(4) as u32;
                h.apply(
                    0,
                    EntryBody::Dev(DevAction::Credit {
                        account,
                        amount: 1 + r.below(10),
                    }),
                );
            }
            if let Err(e) = check_invariants(&mut h.engine.store) {
                panic!("seed {seed} step {step}: {e}");
            }
            negative |= (1..=4).any(|a| h.engine.store.ledger(a).unwrap().collateral < 0);
        }
        assert!(negative, "seed {seed}: flow exercises realized losses");
    }
}
