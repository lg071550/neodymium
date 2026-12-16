use nd_engine::ledger::check_invariants;
use nd_engine::records::{MarketConfig, Params};
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn small_pool() -> Params {
    Params {
        pool_market_cap_x: 5,
        pool_inventory_cap_x: 10,
        pool_brake_loss: 300,
        ..Params::default()
    }
}

#[test]
fn the_pool_only_posts_on_its_own_side_of_the_mark() {
    let mut h = H::new(1);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: POOL_ACCOUNT,
            amount: 1_000_000,
        }),
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    assert_eq!(
        rejections(&h.tx(0, vec![post(Side::Bid, 101, 1)])),
        vec![RejectReason::PoolQuoteBand]
    );
    assert_eq!(
        rejections(&h.tx(0, vec![post(Side::Ask, 99, 1)])),
        vec![RejectReason::PoolQuoteBand]
    );
    assert_eq!(
        rejections(&h.tx(0, vec![ioc(Side::Bid, 90, 1)])),
        vec![RejectReason::PoolQuoteBand],
        "never takes"
    );
    assert!(rejections(&h.tx(0, vec![post(Side::Bid, 100, 1), post(Side::Ask, 100, 1)])).is_empty());
    assert_eq!(
        rejections(&h.tx(0, vec![Action::SetLadder(ladder(101, 103, 1, 2, 1))])),
        vec![RejectReason::PoolQuoteBand]
    );
}

#[test]
fn the_pool_is_capped_by_real_equity_with_zero_phantom_credit() {
    let mut h = H::build(1, MarketConfig::new(MARKET, "TEST-PERP"), small_pool(), 1_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    assert_eq!(
        rejections(&h.tx(0, vec![post(Side::Bid, 99, 1)])),
        vec![RejectReason::PoolBrake]
    );
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: POOL_ACCOUNT,
            amount: 1_000,
        }),
    );
    assert!(rejections(&h.tx(0, vec![post(Side::Bid, 99, 50)])).is_empty());
    assert_eq!(
        rejections(&h.tx(0, vec![post(Side::Bid, 98, 1)])),
        vec![RejectReason::PoolCap]
    );
    assert!(
        rejections(&h.tx(0, vec![post(Side::Ask, 101, 50)])).is_empty(),
        "the other side does not add to the worst case"
    );
    let mut g = h.genesis.clone();
    g.params.dev_mode = false;
    g.pool_seed = 1;
    assert!(nd_engine::validate_genesis(&g).is_err());
}

fn admin(h: &mut H, index: u64, param: u32, value: u64) -> Vec<EventRecord> {
    h.apply(
        0,
        EntryBody::Inbox(InboxMsg {
            index,
            kind: InboxKind::Admin,
            owner: [0; 20],
            sub: 0,
            key: [0; 32],
            amount: value,
            arg: param,
        }),
    )
}

#[test]
fn past_its_drawdown_the_pool_only_reduces_and_lp_flows_are_not_losses() {
    let params = Params {
        pool_lockup_ms: 0,
        liquidity_reserve_bps: 0,
        instant_exit_fee_bps: 0,
        v_shares: 1,
        v_assets: 1,
        ..small_pool()
    };
    let mut h = H::build(2, MarketConfig::new(MARKET, "TEST-PERP"), params, 1_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    let ev = h.tx(1, vec![Action::PoolDeposit { amount: 1_000 }]);
    let minted = ev
        .iter()
        .find_map(|e| match e.event {
            Event::PoolDeposited { shares, .. } => Some(shares),
            _ => None,
        })
        .unwrap();
    assert!(
        admin(&mut h, 1, 16, 2_000)
            .iter()
            .any(|e| matches!(e.event, Event::ParamChanged { param: 16, .. }))
    );

    let ev = h.tx(1, vec![Action::PoolRedeem { shares: minted * 2 / 5 }]);
    assert!(rejections(&ev).is_empty(), "{ev:#?}");
    let after_exit = h.engine.pool_equity();
    assert!(
        after_exit < 800,
        "40% left, so the old peak would have braked: {after_exit}"
    );
    assert!(
        rejections(&h.tx(0, vec![post(Side::Bid, 100, 20)])).is_empty(),
        "an LP leaving is not a trading loss"
    );
    h.tx(2, vec![ioc(Side::Ask, 100, 20)]);
    assert_eq!(h.position(POOL_ACCOUNT), 20);

    h.oracle_update(1, &[(MARKET, 97)]);
    let e = h.engine.pool_equity();
    assert!(e > after_exit * 8 / 10 && e < after_exit, "{e}");
    assert!(
        rejections(&h.tx(0, vec![post(Side::Bid, 90, 1)])).is_empty(),
        "inside the brake"
    );

    h.oracle_update(1, &[(MARKET, 92)]);
    let e = h.engine.pool_equity();
    assert!(e > 0 && e < after_exit * 8 / 10, "{e}");
    assert_eq!(
        rejections(&h.tx(0, vec![post(Side::Bid, 89, 1)])),
        vec![RejectReason::PoolBrake],
        "past 20% down from the peak it stops adding, though it is far from insolvent"
    );
    assert!(
        rejections(&h.tx(0, vec![post(Side::Ask, 100, 5)])).is_empty(),
        "and can still reduce"
    );

    admin(&mut h, 2, 16, 2_000);
    assert_eq!(
        rejections(&h.tx(0, vec![post(Side::Bid, 89, 1)])),
        vec![RejectReason::PoolBrake]
    );
    admin(&mut h, 3, 16, 0);
    admin(&mut h, 4, 16, 2_000);
    assert!(
        rejections(&h.tx(0, vec![post(Side::Bid, 89, 1)])).is_empty(),
        "the admin re-arms it at the current equity"
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn what_the_pool_cannot_take_is_deleveraged_and_the_brake_stops_it_adding() {
    let mut h = H::build(2, MarketConfig::new(MARKET, "TEST-PERP"), small_pool(), 1_000);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 2,
            amount: 10_000_000,
        }),
    );
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: POOL_ACCOUNT,
            amount: 1_000,
        }),
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 200)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 200)]);
    h.oracle_update(1, &[(MARKET, 94)]);
    let ev = h.liquidate(1, 1);
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::PoolTakeover { size: 53, .. })),
        "{ev:#?}"
    );
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::AutoDeleveraged {
            counterparty: 2,
            qty: 147,
            price: 94,
            ..
        }
    )));
    assert_eq!(
        (h.position(1), h.position(NLPV_LIQUIDATOR_ACCOUNT), h.position(2)),
        (0, 53, -53)
    );
    check_invariants(&mut h.engine.store).unwrap();
    h.oracle_update(1, &[(MARKET, 70)]);
    assert!(h.engine.pool_equity() < -300);
    assert_eq!(
        rejections(&h.tx(0, vec![post(Side::Bid, 69, 1)])),
        vec![RejectReason::PoolBrake]
    );
    let tx_red = sign_tx(
        &h.keys[0],
        TxBody {
            account: NLPV_LIQUIDATOR_ACCOUNT,
            key_slot: 0,
            nonce: 1,
            actions: vec![post(Side::Ask, 71, 10)],
        },
        None,
    );
    assert!(
        rejections(&h.apply(1, EntryBody::Tx(tx_red))).is_empty(),
        "reducing is still allowed"
    );
}

#[test]
fn indexed_adl_matches_entry_price_ranking_order() {
    let mut h = H::build(4, MarketConfig::new(MARKET, "TEST-PERP"), small_pool(), 1_000);
    for a in 2..=4 {
        h.apply(
            0,
            EntryBody::Dev(DevAction::Credit {
                account: a,
                amount: 10_000_000,
            }),
        );
    }
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 98, 50)]);
    h.tx(1, vec![ioc(Side::Bid, 98, 50)]);
    h.tx(4, vec![post(Side::Ask, 100, 50)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 50)]);
    h.tx(3, vec![post(Side::Ask, 102, 50)]);
    h.tx(1, vec![ioc(Side::Bid, 102, 50)]);
    assert_eq!(h.position(1), 150);
    h.oracle_update(1, &[(MARKET, 90)]);
    let ev = h.liquidate(1, 1);
    let order: Vec<AccountId> = ev
        .iter()
        .filter_map(|e| match e.event {
            Event::AutoDeleveraged { counterparty, .. } => Some(counterparty),
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        vec![3, 4, 2],
        "most profitable short (highest entry price) ADLed first"
    );
    assert_eq!(h.position(1), 0);
    check_invariants(&mut h.engine.store).unwrap();
}
