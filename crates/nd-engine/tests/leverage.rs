use nd_engine::ledger::check_invariants;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn lev(leverage: u16, isolated: bool) -> Action {
    Action::SetLeverage {
        market: MARKET,
        leverage,
        isolated,
    }
}

fn setup() -> H {
    let mut h = H::funded(2, 1_000);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 2,
            amount: 10_000_000,
        }),
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 500)]);
    h
}

fn ended(ev: &[EventRecord]) -> Option<(i64, i64)> {
    ev.iter().find_map(|e| match e.event {
        Event::LiquidationEnded { penalty, bad_debt, .. } => Some((penalty, bad_debt)),
        _ => None,
    })
}

#[test]
fn leverage_is_bounded_by_the_tiers() {
    let mut h = setup();
    assert_eq!(
        rejections(&h.tx(1, vec![lev(0, false)])),
        vec![RejectReason::InvalidLeverage]
    );
    assert_eq!(
        rejections(&h.tx(1, vec![lev(21, false)])),
        vec![RejectReason::InvalidLeverage],
        "lowest tier is 5%: 20x"
    );
    assert!(rejections(&h.tx(1, vec![lev(20, false)])).is_empty());
    assert_eq!(
        rejections(&h.tx(
            1,
            vec![Action::SetLeverage {
                market: 9,
                leverage: 2,
                isolated: false
            }]
        )),
        vec![RejectReason::UnknownMarket]
    );
}

#[test]
fn leverage_caps_the_position() {
    let mut h = setup();
    h.tx(1, vec![lev(2, false)]);
    assert_eq!(
        rejections(&h.tx(1, vec![ioc(Side::Bid, 100, 21)])),
        vec![RejectReason::InsufficientMargin]
    );
    assert!(rejections(&h.tx(1, vec![ioc(Side::Bid, 100, 20)])).is_empty());
    assert_eq!(h.position(1), 20);
    assert_eq!(
        rejections(&h.tx(1, vec![lev(1, false)])),
        vec![RejectReason::InsufficientMargin]
    );
    assert!(rejections(&h.tx(1, vec![lev(10, false)])).is_empty());
    assert!(rejections(&h.tx(1, vec![ioc(Side::Bid, 100, 80)])).is_empty());
    assert_eq!(h.position(1), 100);
    let p = h.engine.position_margins(1);
    assert_eq!((p[0].leverage, p[0].isolated, p[0].initial), (10, false, 1_000));
}

#[test]
fn mode_switches_only_when_flat() {
    let mut h = setup();
    h.tx(1, vec![post(Side::Bid, 90, 1)]);
    assert_eq!(
        rejections(&h.tx(1, vec![lev(10, true)])),
        vec![RejectReason::MarginModeLocked],
        "an open order"
    );
    assert!(
        rejections(&h.tx(1, vec![lev(5, false)])).is_empty(),
        "leverage alone may change"
    );
    h.tx(1, vec![Action::CancelAll { market: Some(MARKET) }]);
    assert!(rejections(&h.tx(1, vec![lev(10, true)])).is_empty());
    h.tx(1, vec![ioc(Side::Bid, 100, 10)]);
    assert_eq!(
        rejections(&h.tx(1, vec![lev(10, false)])),
        vec![RejectReason::MarginModeLocked],
        "a position"
    );
    assert!(
        rejections(&h.tx(1, vec![lev(5, true)])).is_empty(),
        "leverage alone may change"
    );
    h.tx(2, vec![Action::CancelAll { market: None }, post(Side::Bid, 100, 10)]);
    h.tx(1, vec![ioc(Side::Ask, 100, 10)]);
    assert_eq!(h.position(1), 0);
    assert_eq!(h.engine.isolated_total(1), 0);
    assert!(rejections(&h.tx(1, vec![lev(10, false)])).is_empty());
}

#[test]
fn an_isolated_position_has_its_own_bucket() {
    let mut h = setup();
    h.tx(1, vec![lev(10, true)]);
    assert_eq!(
        rejections(&h.tx(1, vec![ioc(Side::Bid, 100, 101)])),
        vec![RejectReason::InsufficientMargin],
        "10x of 1,000"
    );
    h.tx(1, vec![ioc(Side::Bid, 100, 50)]);
    assert_eq!(h.position(1), 50);
    assert_eq!(h.engine.isolated_total(1), 500);
    let cross = h.engine.margin(1).unwrap();
    assert_eq!((cross.equity, cross.initial), (500, 0));
    let p = h.engine.position_margins(1);
    assert_eq!((p[0].isolated, p[0].leverage, p[0].isolated_margin), (true, 10, 500));
    assert_eq!(p[0].liquidation_price, Some(92));
    let ev = h.apply(
        1,
        EntryBody::Dev(DevAction::Withdraw {
            account: 1,
            amount: 600,
        }),
    );
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::Withdrawal { amount: 500, .. })),
        "{ev:?}"
    );
}

#[test]
fn set_leverage_tops_up_a_short_bucket_so_the_position_can_grow() {
    let mut h = setup();
    h.tx(1, vec![lev(10, true)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 30)]);
    assert_eq!(h.engine.isolated_total(1), 300);
    h.oracle_update(1, &[(MARKET, 99)]);
    assert_eq!(
        rejections(&h.tx(1, vec![ioc(Side::Bid, 100, 1)])),
        vec![RejectReason::InsufficientMargin]
    );
    assert!(rejections(&h.tx(1, vec![lev(9, true), lev(10, true)])).is_empty());
    assert_eq!(h.engine.isolated_total(1), 360);
    assert!(rejections(&h.tx(1, vec![ioc(Side::Bid, 100, 10)])).is_empty());
    assert_eq!(h.position(1), 40);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn isolated_liquidation_does_not_touch_cross() {
    let mut h = setup();
    h.tx(1, vec![lev(10, true)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 50)]);
    h.oracle_update(1, &[(MARKET, 93)]);
    assert_eq!(h.engine.liquidatable(1), None);
    h.oracle_update(1, &[(MARKET, 89)]);
    assert_eq!(h.engine.liquidatable(1), Some(Some(MARKET)));
    assert!(h.engine.margin(1).unwrap().equity == 500, "cross is healthy");
    let ev = h.liquidate(1, 1);

    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::AutoDeleveraged {
            account: 1,
            counterparty: 2,
            qty: 50,
            price: 90,
            ..
        }
    )));
    assert_eq!(ended(&ev), Some((0, 0)), "no bad debt is left for the pool");
    assert_eq!(h.position(1), 0);
    assert_eq!(h.engine.isolated_total(1), 0);
    assert_eq!(
        h.engine.store.ledger(1).unwrap().collateral,
        500,
        "the cross 500 is untouched"
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn isolated_penalty_comes_out_of_the_bucket() {
    let mut h = setup();
    h.tx(1, vec![lev(10, true)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 50)]);
    h.tx(2, vec![post(Side::Bid, 92, 100)]);
    h.oracle_update(1, &[(MARKET, 92)]);
    assert_eq!(h.engine.liquidatable(1), Some(Some(MARKET)));
    h.liquidate(1, 1);
    let ev = h.tick_to(h.tick + 101);
    assert_eq!(ended(&ev), Some((46, 0)));
    assert_eq!(h.engine.store.ledger(1).unwrap().collateral, 1_000 - 400 - 46);
    assert_eq!(
        h.engine.isolated_total(1),
        0,
        "the rest of the bucket went back to cross"
    );
    check_invariants(&mut h.engine.store).unwrap();
}
