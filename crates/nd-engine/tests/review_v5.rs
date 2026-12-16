use nd_engine::ledger::check_invariants;
use nd_engine::records::*;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;
type H = Harness;
#[test]
fn sessions() {
    for maker in [false, true] {
        let mut h = H::with_market(
            2,
            MarketConfig {
                session: Session::UsEquity,
                offhours: OffHours {
                    im_pct: 200,
                    price_band_bps: 200,
                    index_band_bps: 1000,
                },
                ..MarketConfig::new(1, "TEST")
            },
        );
        h.oracle_update(1, &[(1, 10_000)]);
        assert!(!h.engine.market_open(1));
        assert!(
            rejections(&h.tx(
                1,
                vec![Action::SetLeverage {
                    market: 1,
                    leverage: 20,
                    isolated: true
                }]
            ))
            .is_empty()
        );
        h.tx(if maker { 1 } else { 2 }, vec![post(Side::Ask, 10_000, 10)]);
        let ev = h.tx(if maker { 2 } else { 1 }, vec![ioc(Side::Bid, 10_000, 10)]);
        assert_eq!(fills(&ev)[0].2, 10);
        let scope = h.engine.isolated_margin(1, 1).unwrap();
        assert_eq!((scope.equity, scope.initial), (10_000, 10_000));
        check_invariants(&mut h.engine.store).unwrap();
    }
}
#[test]
fn virtual_shares() {
    let mut h = H::build(
        1,
        MarketConfig::new(1, "TEST"),
        Params {
            pool_lockup_ms: 0,
            instant_exit_fee_bps: 0,
            ..Params::default()
        },
        10_000_000,
    );
    h.tx(1, vec![Action::PoolDeposit { amount: 1_000_000 }]);
    h.tx(1, vec![Action::PoolRedeem { shares: 1_000_000 }]);
    assert_eq!(h.engine.pool_nav(), 500_000);
    assert_eq!(h.engine.store.vault(0).unwrap().total_shares, 0);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn isolated_fills() {
    for isolated in [false, true] {
        let mut h = H::funded(2, 1_000_000);
        h.oracle_update(1, &[(1, 10_000)]);
        assert!(
            rejections(&h.tx(
                1,
                vec![Action::SetLeverage {
                    market: 1,
                    leverage: 10,
                    isolated
                }]
            ))
            .is_empty()
        );
        assert!(rejections(&h.tx(1, vec![post(Side::Ask, 10_000, 10)])).is_empty());
        let reserve = h.engine.margin(1).unwrap().initial;
        h.oracle_update(1, &[(1, 10_001)]);
        let ev = h.tx(2, vec![ioc(Side::Bid, 10_001, 10)]);
        assert_eq!(reserve, 10_000);
        assert_eq!(fills(&ev)[0].2, 10);
        assert!(cancels(&ev, CancelReason::MakerMargin).is_empty());
        check_invariants(&mut h.engine.store).unwrap();
    }
}
#[test]
fn unwind() {
    let mut h = H::build(
        3,
        MarketConfig::new(1, "TEST"),
        Params {
            pool_lockup_ms: 0,
            liquidity_reserve_bps: 0,
            instant_exit_fee_bps: 0,
            redeem_min_shares: 1,
            ..Params::default()
        },
        10_000_000,
    );
    h.oracle_update(1, &[(1, 100)]);
    for a in [1, 2] {
        assert!(
            rejections(&h.tx(
                a,
                vec![Action::VaultDeposit {
                    vault: 0,
                    amount: 1_000_000
                }]
            ))
            .is_empty()
        );
    }
    assert!(rejections(&h.tx(0, vec![Action::SetLadder(ladder(100, 101, 1, 1, 95_000))])).is_empty());
    h.tx(3, vec![ioc(Side::Ask, 100, 90_000)]);
    assert_eq!(h.position(0), 90_000);
    h.tx(
        1,
        vec![Action::VaultRequestRedeem {
            vault: 0,
            shares: 1_000_000,
        }],
    );
    assert!(h.engine.store.vault(0).unwrap().unwind);
    let free = h.engine.vault_free_cash(0);
    let ev = h.tx(3, vec![ioc(Side::Ask, 100, 5_000)]);
    assert_eq!(h.position(0), 90_000);
    assert_eq!(free, h.engine.vault_free_cash(0));
    assert!(fills(&ev).is_empty());
    assert_eq!(
        rejections(&h.tx(0, vec![post(Side::Ask, 100, 90_001)])),
        vec![RejectReason::VaultUnwinding]
    );
    assert!(rejections(&h.tx(0, vec![post(Side::Ask, 100, 90_000)])).is_empty());
    check_invariants(&mut h.engine.store).unwrap();
}
#[test]
fn oi() {
    let mut h = H::with_market(
        2,
        MarketConfig {
            max_open_interest: 10,
            ..MarketConfig::new(1, "TEST")
        },
    );
    h.oracle_update(1, &[(1, 100)]);
    h.tx(1, vec![post(Side::Ask, 100, 15)]);
    let ev = h.tx(2, vec![fok(Side::Bid, 100, 15)]);
    assert!(fills(&ev).is_empty());
    assert_eq!(h.position(1), 0);
    h.tx(2, vec![ioc(Side::Bid, 100, 15)]);
    assert_eq!(h.engine.store.market(1).unwrap().open_interest, 10);
    check_invariants(&mut h.engine.store).unwrap();
}
#[test]
fn backstop() {
    let mut h = H::funded(2, 1_000);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 0,
            amount: 100_000,
        }),
    );
    h.oracle_update(1, &[(1, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 200)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 200)]);
    h.oracle_update(1, &[(1, 96)]);
    h.liquidate(1, 1);
    h.oracle_update(1, &[(1, 95)]);
    assert_eq!(h.position(0), 0);
    assert_eq!(h.position(NLPV_LIQUIDATOR_ACCOUNT), 200);
    assert_eq!(h.engine.pool_equity(), 99900);
    let tx = sign_tx(
        &h.keys[0],
        TxBody {
            account: NLPV_LIQUIDATOR_ACCOUNT,
            key_slot: 0,
            nonce: 1,
            actions: vec![Action::SetLadder(ladder(0, 96, 1, 1, 200))],
        },
        None,
    );
    assert!(rejections(&h.apply(1, EntryBody::Tx(tx))).is_empty());
    assert_eq!(h.position(NLPV_LIQUIDATOR_ACCOUNT), 200);
    h.tx(2, vec![ioc(Side::Bid, 96, 200)]);
    assert_eq!(h.position(NLPV_LIQUIDATOR_ACCOUNT), 0);
    check_invariants(&mut h.engine.store).unwrap();
}
#[test]
fn rounding() {
    let mut h = H::build(
        11,
        MarketConfig::new(1, "TEST"),
        Params {
            adl_max_ops: 0,
            ..Params::default()
        },
        1_000,
    );
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 0,
            amount: 799,
        }),
    );
    h.oracle_update(1, &[(1, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 200)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 200)]);
    h.oracle_update(1, &[(1, 91)]);
    let ev = h.liquidate(1, 1);
    let paid: i64 = ev
        .iter()
        .filter_map(|e| match e.event {
            Event::LossSocialized { amount, .. } => Some(amount),
            _ => None,
        })
        .sum();
    assert_eq!(paid, 1);
    assert_eq!(h.engine.pool_mark_equity(), 0);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn upgrade_with_outstanding_redemption_clears_growth() {
    for prior in [RULES_V3, RULES_V4] {
        let mut h = H::build_rules(
            3,
            vec![MarketConfig::new(1, "TEST")],
            Params {
                pool_lockup_ms: 0,
                liquidity_reserve_bps: 0,
                instant_exit_fee_bps: 0,
                redeem_min_shares: 1,
                ..Params::default()
            },
            10_000_000,
            prior,
        );
        h.oracle_update(1, &[(1, 100)]);
        for a in [1, 2] {
            h.tx(a, vec![Action::PoolDeposit { amount: 1_000_000 }]);
        }
        h.tx(0, vec![Action::SetLadder(ladder(100, 101, 1, 1, 95_000))]);
        h.tx(3, vec![ioc(Side::Ask, 100, 90_000)]);
        h.tx(1, vec![Action::PoolRedeem { shares: 1_000_000 }]);
        assert!(h.engine.store.vault(0).unwrap().unwind);
        assert!(!h.engine.store.market(1).unwrap().ladders.is_empty());
        h.apply(
            1,
            EntryBody::Inbox(InboxMsg {
                index: 1,
                kind: InboxKind::Admin,
                owner: [0; 20],
                sub: 0,
                key: [0; 32],
                amount: RULES_V5 as u64,
                arg: 17,
            }),
        );
        assert_eq!(h.engine.rules(), RULES_V5);
        assert!(h.engine.store.market(1).unwrap().ladders.is_empty());
        h.tx(3, vec![ioc(Side::Ask, 100, 5000)]);
        assert_eq!(h.position(0), 90_000);
        check_invariants(&mut h.engine.store).unwrap();
    }
}

#[test]
fn oi_tracks_both_closing_legs_across_makers() {
    let mut h = H::with_market(
        4,
        MarketConfig {
            max_open_interest: 10,
            ..MarketConfig::new(1, "TEST")
        },
    );
    h.oracle_update(1, &[(1, 100)]);
    for a in [1, 2] {
        h.tx(a, vec![post(Side::Ask, 100, 6)]);
    }
    let e = h.tx(3, vec![ioc(Side::Bid, 100, 15)]);
    assert_eq!(fills(&e).iter().map(|x| x.2).collect::<Vec<_>>(), vec![6, 4]);
    h.tx(2, vec![Action::CancelAll { market: None }]);
    h.engine.store.market_mut(1).unwrap().config.max_open_interest = 5;
    h.tx(3, vec![post(Side::Ask, 100, 4)]);
    h.tx(4, vec![ioc(Side::Bid, 100, 4)]);
    assert_eq!(h.position(4), 4);
    assert_eq!(h.engine.store.market(1).unwrap().open_interest, 10);
    h.tx(3, vec![post(Side::Ask, 100, 6)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 6)]);
    assert_eq!(h.engine.store.market(1).unwrap().open_interest, 4);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn changing_the_limit_preserves_recent_maker_usage() {
    for rules in [RULES_V3, RULES_V5] {
        let mut h = H::build_rules(
            2,
            vec![MarketConfig::new(1, "TEST")],
            Params::default(),
            1_000_000,
            rules,
        );
        h.oracle_update(1, &[(1, 100)]);
        let configure = |qty_limit| Action::SetMmp {
            market: 1,
            config: Some(MmpConfig {
                qty_limit,
                window_ms: 10000,
                freeze_ms: 300,
                fill_limit: 0,
                notional_limit: 0,
                delta_limit: 0,
            }),
        };
        h.tx(1, vec![configure(20), post(Side::Ask, 100, 20)]);
        h.tx(2, vec![ioc(Side::Bid, 100, 8)]);
        h.tx(1, vec![configure(10)]);
        let ev = h.tx(2, vec![ioc(Side::Bid, 100, 2)]);
        assert_eq!(
            ev.iter()
                .any(|e| matches!(e.event, Event::MmpTriggered { account: 1, .. })),
            rules == RULES_V5
        );
    }
}
