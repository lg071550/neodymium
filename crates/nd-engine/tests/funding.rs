use nd_engine::ledger::check_invariants;
use nd_engine::records::{MarketConfig, Params};
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn settled(ev: &[EventRecord]) -> Vec<(AccountId, i64)> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::FundingSettled { account, amount, .. } => Some((account, amount)),
            _ => None,
        })
        .collect()
}

#[test]
fn longs_pay_shorts_while_the_mark_is_above_the_index() {
    let params = Params {
        oracle_max_age_ms: 10_000_000,
        ..Params::default()
    };
    let market = MarketConfig {
        basis_window: 1,
        ..MarketConfig::new(MARKET, "TEST-PERP")
    };
    let mut h = H::build(2, market, params, 1_000_000);
    h.tx(2, vec![post(Side::Ask, 10_000, 10)]);
    h.tx(1, vec![ioc(Side::Bid, 10_000, 10)]);
    h.tx(2, vec![post(Side::Bid, 10_100, 1), post(Side::Ask, 10_102, 1)]);

    h.oracle_update(1, &[(MARKET, 10_000)]);
    let ev = h.oracle_update(1_000, &[(MARKET, 10_000)]);
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::MarkUpdated { mark: 10_050, .. }))
    );

    let ev = h.tick_to(h.tick + 3_600_000);
    let rate = ev.iter().find_map(|e| match e.event {
        Event::FundingAccrued { rate_ppm_hour, .. } => Some(rate_ppm_hour),
        _ => None,
    });
    assert_eq!(rate, Some(625));
    let equity_before = h.engine.margin(1).unwrap().equity;
    assert_eq!(equity_before, 1_000_000 + 10 * 50 - 63);

    let ev = h.tx(1, vec![ioc(Side::Ask, 10_100, 1)]);
    let mut s = settled(&ev);
    s.sort();
    assert_eq!(s, vec![(1, -63), (2, 62)], "payments round up, receipts round down");
    assert_eq!(
        h.engine.store.market(MARKET).unwrap().funding_pot,
        1,
        "the dust stays in the pot"
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn no_funding_accrues_in_a_stale_market() {
    let market = MarketConfig {
        basis_window: 1,
        ..MarketConfig::new(MARKET, "TEST-PERP")
    };
    let mut h = H::build(2, market, Params::default(), 1_000_000);
    h.tx(2, vec![post(Side::Bid, 10_100, 1), post(Side::Ask, 10_102, 1)]);
    h.oracle_update(1, &[(MARKET, 10_000)]);
    let ev = h.tick_to(h.tick + 3_600_000);
    assert!(
        !ev.iter().any(|e| matches!(e.event, Event::FundingAccrued { .. })),
        "2 s after the last price it is stale"
    );
    assert_eq!(h.engine.store.market(MARKET).unwrap().funding_index, 0);
}

#[test]
fn invariants_hold_with_funding_in_random_flow() {
    let market = MarketConfig {
        basis_window: 4,
        mark_clamp_bps: 2_000,
        ..MarketConfig::new(MARKET, "TEST-PERP")
    };
    for seed in [5u64, 6] {
        let mut h = H::build(4, market.clone(), Params::default(), 1_000_000);
        let mut r = Rng::new(seed);
        let mut settlements = 0;
        for step in 0..3_000 {
            let ev = random_flow(&mut h, &mut r, 1, 4);
            settlements += settled(&ev).len();
            if r.below(3) == 0 {
                let px = 90 + r.below(6);
                let dt = 100 + r.below(400);
                settlements += settled(&h.oracle_update(dt, &[(MARKET, px)])).len();
            }
            if let Err(e) = check_invariants(&mut h.engine.store) {
                panic!("seed {seed} step {step}: {e}");
            }
        }
        assert!(
            h.engine.store.market(MARKET).unwrap().funding_index != 0,
            "funding accrued"
        );
        assert!(settlements > 50, "and was realized ({settlements} settlements)");
    }
}
