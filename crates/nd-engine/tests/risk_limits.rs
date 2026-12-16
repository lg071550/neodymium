use nd_engine::records::{MarketConfig, Params};
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

#[test]
fn open_interest_cap_and_position_limit() {
    let market = MarketConfig {
        max_open_interest: 10,
        max_position_notional: 1_500,
        ..MarketConfig::new(MARKET, "TEST-PERP")
    };
    let mut h = H::build(3, market, Params::default(), 1_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Bid, 99, 16)])),
        vec![RejectReason::PositionLimit]
    );
    assert!(rejections(&h.tx(1, vec![post(Side::Bid, 99, 15)])).is_empty());
    h.tx(1, vec![Action::CancelAll { market: Some(MARKET) }]);
    h.tx(2, vec![post(Side::Ask, 100, 15)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 10)]);
    assert_eq!(h.engine.store.market(MARKET).unwrap().open_interest, 10);
    assert_eq!(
        rejections(&h.tx(3, vec![ioc(Side::Bid, 100, 1)])),
        vec![RejectReason::OpenInterestCap],
        "no new exposure at the cap"
    );
    h.tx(
        2,
        vec![Action::CancelAll { market: Some(MARKET) }, post(Side::Bid, 100, 5)],
    );
    assert!(rejections(&h.tx(1, vec![ioc(Side::Ask, 100, 5)])).is_empty());
    assert_eq!(h.engine.store.market(MARKET).unwrap().open_interest, 5);
}

#[test]
fn mmp_trips_on_notional_and_on_net_delta() {
    let mut h = H::new(2);
    let notional = MmpConfig {
        window_ms: 10_000,
        qty_limit: 0,
        fill_limit: 0,
        freeze_ms: 5_000,
        notional_limit: 1_000,
        delta_limit: 0,
    };
    h.tx(
        1,
        vec![
            Action::SetMmp {
                market: MARKET,
                config: Some(notional),
            },
            post(Side::Ask, 100, 5),
            post(Side::Ask, 101, 5),
        ],
    );
    let ev = h.tx(2, vec![ioc(Side::Bid, 101, 10)]);
    assert!(
        ev.iter().any(|e| matches!(e.event, Event::MmpTriggered { .. })),
        "1,000 of notional filled trips it"
    );
    assert_eq!(
        fills(&ev).len(),
        2,
        "the sweep stops once it trips, after the fill that crossed the limit"
    );

    let mut h = H::new(3);
    let delta = MmpConfig {
        window_ms: 10_000,
        qty_limit: 0,
        fill_limit: 0,
        freeze_ms: 5_000,
        notional_limit: 0,
        delta_limit: 8,
    };
    h.tx(
        1,
        vec![
            Action::SetMmp {
                market: MARKET,
                config: Some(delta),
            },
            post(Side::Ask, 100, 5),
            post(Side::Bid, 99, 5),
            post(Side::Ask, 101, 5),
        ],
    );
    h.tx(2, vec![ioc(Side::Bid, 100, 5)]);
    let ev = h.tx(3, vec![ioc(Side::Ask, 99, 5)]);
    assert!(
        !ev.iter().any(|e| matches!(e.event, Event::MmpTriggered { .. })),
        "offsetting fills do not add up"
    );
    let ev = h.tx(2, vec![ioc(Side::Bid, 101, 5)]);
    assert!(
        !ev.iter().any(|e| matches!(e.event, Event::MmpTriggered { .. })),
        "net short 5 < 8"
    );
    h.tx(1, vec![post(Side::Ask, 102, 5)]);
    let ev = h.tx(2, vec![ioc(Side::Bid, 102, 5)]);
    assert!(
        ev.iter().any(|e| matches!(e.event, Event::MmpTriggered { .. })),
        "net short 10 >= 8 trips it"
    );
}

#[test]
fn any_transaction_refreshes_the_dead_man_switch_and_silence_cancels() {
    let mut h = H::new(2);
    h.tx(
        1,
        vec![
            Action::DeadMan {
                timeout_ms: Some(1_000),
            },
            post(Side::Bid, 90, 1),
        ],
    );
    for _ in 0..5 {
        h.tick_to(h.tick + 600);
        h.tx(1, vec![post(Side::Bid, 89, 1)]);
    }
    assert_eq!(h.engine.store.activity(1).unwrap().open_orders.len(), 6);
    let ev = h.tick_to(h.tick + 1_500);
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::DeadManTriggered { account: 1 }))
    );
    assert!(h.engine.store.activity(1).unwrap().open_orders.is_empty());
}
