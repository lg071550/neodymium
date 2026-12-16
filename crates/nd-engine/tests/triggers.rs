use nd_engine::records::{MarketConfig, Params};
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn market(side: Side, slippage_bps: u64, qty: Qty) -> NewOrder {
    NewOrder {
        kind: OrderKind::Market,
        ..order(side, slippage_bps, qty, TimeInForce::Ioc)
    }
}

fn fired(ev: &[EventRecord]) -> Vec<OrderId> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::TriggerFired { order_id, .. } => Some(order_id),
            _ => None,
        })
        .collect()
}

fn traded(ev: &[EventRecord]) -> Vec<(Price, Qty)> {
    fills(ev).into_iter().map(|(_, p, q, _)| (p, q)).collect()
}

fn long_position(params: Params) -> H {
    let mut h = H::build(2, MarketConfig::new(MARKET, "TEST-PERP"), params, 1_000_000_000);
    h.oracle_update(1, &[(MARKET, 10_000)]);
    h.tx(2, vec![post(Side::Ask, 10_000, 10), post(Side::Bid, 9_900, 50)]);
    h.tx(1, vec![ioc(Side::Bid, 10_000, 10)]);
    assert_eq!(h.position(1), 10);
    h
}

#[test]
fn a_stop_loss_fires_when_the_mark_falls_through_it() {
    let mut h = long_position(Params::default());
    let stop = NewOrder {
        reduce_only: true,
        ..market(Side::Ask, 200, 10)
    };
    let ev = h.tx(
        1,
        vec![Action::PlaceTrigger {
            order: stop,
            trigger_price: 9_950,
            above: false,
        }],
    );
    assert!(rejections(&ev).is_empty());
    assert!(fired(&h.oracle_update(100, &[(MARKET, 9_960)])).is_empty(), "not yet");
    assert_eq!(fired(&h.oracle_update(100, &[(MARKET, 9_940)])).len(), 1);
    assert_eq!(traded(&h.tick_to(h.tick + 101)), vec![(9_900, 10)]);
    assert_eq!(h.position(1), 0);
    assert!(
        fired(&h.oracle_update(100, &[(MARKET, 9_000)])).is_empty(),
        "a fired trigger is gone"
    );
}

#[test]
fn take_profit_above_and_cancelling() {
    let mut h = long_position(Params::default());
    h.tx(2, vec![post(Side::Bid, 10_100, 10)]);
    let tp = NewOrder {
        reduce_only: true,
        ..order(Side::Ask, 10_100, 10, TimeInForce::Ioc)
    };
    let ev = h.tx(
        1,
        vec![Action::PlaceTrigger {
            order: tp.clone(),
            trigger_price: 10_100,
            above: true,
        }],
    );
    let first = match ev.iter().find_map(|e| match e.event {
        Event::TriggerPlaced { order_id, .. } => Some(order_id),
        _ => None,
    }) {
        Some(id) => id,
        None => panic!("placed: {ev:?}"),
    };
    assert!(
        rejections(&h.tx(
            1,
            vec![Action::CancelTrigger {
                market: MARKET,
                order_id: first
            }]
        ))
        .is_empty()
    );
    assert_eq!(
        rejections(&h.tx(
            1,
            vec![Action::CancelTrigger {
                market: MARKET,
                order_id: first
            }]
        )),
        vec![RejectReason::UnknownOrder]
    );
    h.tx(
        1,
        vec![Action::PlaceTrigger {
            order: tp,
            trigger_price: 10_100,
            above: true,
        }],
    );
    assert!(fired(&h.oracle_update(100, &[(MARKET, 10_049)])).is_empty());
    let ev = h.tx(2, vec![post(Side::Ask, 10_400, 1)]);
    assert!(rejections(&ev).is_empty());
    assert_eq!(fired(&h.oracle_update(100, &[(MARKET, 10_100)])).len(), 1);
    assert_eq!(traded(&h.tick_to(h.tick + 101)), vec![(10_100, 10)]);
    assert_eq!(h.position(1), 0);
}

#[test]
fn reduce_only_is_cut_to_the_position_and_never_opens_one() {
    let mut h = long_position(Params::default());
    let sell = |q| {
        Action::Place(NewOrder {
            reduce_only: true,
            ..order(Side::Ask, 9_900, q, TimeInForce::Ioc)
        })
    };
    assert_eq!(traded(&h.tx(1, vec![sell(25)])), vec![(9_900, 10)], "cut from 25 to 10");
    assert_eq!(h.position(1), 0);
    assert_eq!(
        rejections(&h.tx(1, vec![sell(5)])),
        vec![RejectReason::ReduceOnlyWouldIncrease]
    );
    let gtc = Action::Place(NewOrder {
        reduce_only: true,
        ..order(Side::Ask, 9_900, 5, TimeInForce::Gtc)
    });
    assert_eq!(rejections(&h.tx(1, vec![gtc])), vec![RejectReason::InvalidReduceOnly]);
}

#[test]
fn market_orders_take_their_limit_from_the_mark() {
    let mut h = H::new(2);
    assert_eq!(
        rejections(&h.tx(1, vec![Action::Place(market(Side::Bid, 50, 5))])),
        vec![RejectReason::MarketStale],
        "no mark yet"
    );
    h.tx(2, vec![post(Side::Ask, 10_040, 3), post(Side::Ask, 10_060, 3)]);
    h.oracle_update(1, &[(MARKET, 10_000)]);
    assert_eq!(
        traded(&h.tx(1, vec![Action::Place(market(Side::Bid, 50, 5))])),
        vec![(10_040, 3)]
    );
    assert_eq!(
        rejections(&h.tx(1, vec![Action::Place(market(Side::Bid, 10_001, 5))])),
        vec![RejectReason::InvalidMarketOrder]
    );
}

#[test]
fn at_most_the_cap_fires_per_update_and_the_rest_follow() {
    let params = Params {
        max_triggers_fired: 2,
        max_triggers_per_account: 3,
        ..Params::default()
    };
    let mut h = long_position(params);
    let stop = Action::PlaceTrigger {
        order: NewOrder {
            reduce_only: true,
            ..market(Side::Ask, 200, 1)
        },
        trigger_price: 9_950,
        above: false,
    };
    h.tx(1, vec![stop.clone(), stop.clone(), stop.clone()]);
    assert_eq!(rejections(&h.tx(1, vec![stop])), vec![RejectReason::TooManyTriggers]);
    assert_eq!(fired(&h.oracle_update(100, &[(MARKET, 9_900)])).len(), 2);
    assert_eq!(fired(&h.oracle_update(100, &[(MARKET, 9_900)])).len(), 1);
    h.tick_to(h.tick + 200);
    assert_eq!(h.position(1), 7);
}

#[test]
fn orders_through_the_price_band_are_refused() {
    let mut h = H::new(2);
    h.oracle_update(1, &[(MARKET, 10_000)]);
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Bid, 10_501, 1)])),
        vec![RejectReason::OutsidePriceBand]
    );
    assert_eq!(
        rejections(&h.tx(1, vec![ioc(Side::Ask, 9_499, 1)])),
        vec![RejectReason::OutsidePriceBand]
    );
    assert!(
        rejections(&h.tx(
            1,
            vec![
                post(Side::Bid, 9_000, 1),
                post(Side::Ask, 11_000, 1),
                post(Side::Bid, 10_500, 1)
            ]
        ))
        .is_empty()
    );
    assert_eq!(
        rejections(&h.tx(2, vec![Action::SetLadder(ladder(10_600, 10_700, 1, 2, 1))])),
        vec![RejectReason::OutsidePriceBand]
    );
    h.tx(1, vec![Action::CancelAll { market: Some(MARKET) }]);
    h.tx(2, vec![post(Side::Ask, 10_600, 5), post(Side::Ask, 10_500, 5)]);
    assert_eq!(
        traded(&h.tx(1, vec![Action::Place(market(Side::Bid, 2_000, 10))])),
        vec![(10_500, 5)]
    );
}
