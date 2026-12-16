use nd_engine::records::{MarketConfig, Params};
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn priced() -> H {
    let mut h = H::funded(2, 1_000);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 2,
            amount: 1_000_000,
        }),
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    h
}

#[test]
fn open_orders_count_at_their_worst_case() {
    let mut h = priced();
    assert!(
        rejections(&h.tx(1, vec![post(Side::Bid, 99, 200)])).is_empty(),
        "exactly at initial margin"
    );
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Bid, 98, 1)])),
        vec![RejectReason::InsufficientMargin]
    );
    assert!(rejections(&h.tx(1, vec![post(Side::Ask, 101, 200)])).is_empty());
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Ask, 102, 1)])),
        vec![RejectReason::InsufficientMargin]
    );
    h.tx(1, vec![Action::CancelAll { market: Some(MARKET) }]);
    let ev = h.tx(1, vec![post(Side::Bid, 99, 100)]);
    let id = accepted(&ev)[0];
    assert!(
        rejections(&h.tx(
            1,
            vec![Action::Amend {
                market: MARKET,
                order_id: id,
                price: 99,
                qty: 200
            }]
        ))
        .is_empty()
    );
    assert_eq!(
        rejections(&h.tx(
            1,
            vec![Action::Amend {
                market: MARKET,
                order_id: id,
                price: 98,
                qty: 201
            }]
        )),
        vec![RejectReason::InsufficientMargin]
    );
    let m = h.engine.margin(1).unwrap();
    assert_eq!((m.equity, m.initial, m.maintenance), (1_000, 1_000, 0));
}

#[test]
fn takers_are_checked_when_they_execute_and_reducing_is_always_allowed() {
    let mut h = priced();
    h.tx(2, vec![post(Side::Ask, 100, 500)]);
    assert_eq!(
        rejections(&h.tx(1, vec![ioc(Side::Bid, 100, 201)])),
        vec![RejectReason::InsufficientMargin]
    );
    assert_eq!(fills(&h.tx(1, vec![ioc(Side::Bid, 100, 200)])).len(), 1);
    assert_eq!(h.position(1), 200);
    h.oracle_update(1, &[(MARKET, 97)]);
    let m = h.engine.margin(1).unwrap();
    assert_eq!((m.equity, m.initial, m.maintenance), (400, 970, 485));
    h.tx(2, vec![post(Side::Bid, 97, 500), post(Side::Ask, 98, 500)]);
    assert_eq!(
        rejections(&h.tx(1, vec![ioc(Side::Bid, 98, 1)])),
        vec![RejectReason::InsufficientMargin],
        "no adding"
    );
    assert!(
        rejections(&h.tx(1, vec![ioc(Side::Ask, 97, 50)])).is_empty(),
        "reducing is allowed"
    );
    assert_eq!(h.position(1), 150);
}

#[test]
fn ladders_are_margined_on_all_their_levels() {
    let mut h = priced();
    assert!(rejections(&h.tx(1, vec![Action::SetLadder(ladder(99, 101, 1, 4, 50))])).is_empty());
    assert_eq!(
        rejections(&h.tx(1, vec![Action::SetLadder(ladder(99, 101, 1, 5, 50))])),
        vec![RejectReason::InsufficientMargin]
    );
    assert!(rejections(&h.tx(1, vec![Action::SetLadder(ladder(98, 102, 1, 4, 40))])).is_empty());
}

#[test]
fn a_real_deployment_refuses_exposure_without_a_fresh_mark() {
    let params = Params {
        require_mark: true,
        ..Params::default()
    };
    let mut h = H::build(1, MarketConfig::new(MARKET, "TEST-PERP"), params, 1_000_000);
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Bid, 99, 1)])),
        vec![RejectReason::MarketStale],
        "never priced"
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    let ev = h.tx(1, vec![post(Side::Bid, 99, 1)]);
    assert!(rejections(&ev).is_empty());
    h.tick_to(h.tick + 2_500);
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Bid, 98, 1)])),
        vec![RejectReason::MarketStale],
        "stale"
    );
    assert!(
        rejections(&h.tx(
            1,
            vec![Action::Cancel {
                market: MARKET,
                order_id: accepted(&ev)[0]
            }]
        ))
        .is_empty(),
        "cancels always work"
    );
}
