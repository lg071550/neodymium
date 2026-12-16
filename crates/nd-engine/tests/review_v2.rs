use nd_engine::records::*;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn credit(h: &mut H, account: AccountId, amount: u64) {
    h.apply(0, EntryBody::Dev(DevAction::Credit { account, amount }));
}

fn admin(h: &mut H, param: u32, value: u64) -> bool {
    let index = h.engine.store.globals().inbox_count + 1;
    let ev = h.apply(
        1,
        EntryBody::Inbox(InboxMsg {
            index,
            kind: InboxKind::Admin,
            owner: [0; 20],
            sub: 0,
            key: [0; 32],
            amount: value,
            arg: param,
        }),
    );
    ev.iter().any(|e| matches!(e.event, Event::ParamChanged { .. }))
}

fn stop(side: Side, qty: Qty, trigger_price: Price, above: bool) -> Action {
    Action::PlaceTrigger {
        order: NewOrder {
            reduce_only: true,
            ..order(side, if side == Side::Bid { 200 } else { 1 }, qty, TimeInForce::Ioc)
        },
        trigger_price,
        above,
    }
}

fn placed(ev: &[EventRecord]) -> Option<OrderId> {
    ev.iter().find_map(|e| match e.event {
        Event::TriggerPlaced { order_id, .. } => Some(order_id),
        _ => None,
    })
}

fn triggers_of(h: &mut H, account: AccountId) -> usize {
    h.engine
        .store
        .market(MARKET)
        .unwrap()
        .triggers
        .iter()
        .filter(|t| t.account == account)
        .count()
}

fn positioned(rules: u32, per_market: u16) -> H {
    let params = Params {
        max_triggers_per_market: per_market,
        ..Params::default()
    };
    let mut h = H::build_rules(
        4,
        vec![MarketConfig::new(MARKET, "TEST-PERP")],
        params,
        1_000_000,
        rules,
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(4, vec![post(Side::Ask, 100, 30)]);
    for a in 1..=3 {
        h.tx(a, vec![ioc(Side::Bid, 100, 10)]);
    }
    assert_eq!(h.position(4), -30);
    h
}

#[test]
fn a_full_trigger_table_never_takes_a_users_only_stop() {
    for rules in [RULES_V1, RULES_V2] {
        let mut h = positioned(rules, 3);
        for (a, price) in [(1, 90), (2, 97), (3, 98)] {
            assert!(placed(&h.tx(a, vec![stop(Side::Ask, 10, price, false)])).is_some());
        }

        let ev = h.tx(4, vec![stop(Side::Bid, 30, 101, true)]);
        if rules == RULES_V1 {
            assert!(placed(&ev).is_some());
            assert_eq!(
                triggers_of(&mut h, 1),
                0,
                "V1 evicted the farthest stop, whoever held it"
            );
        } else {
            assert_eq!(rejections(&ev), vec![RejectReason::TooManyTriggers]);
            assert_eq!(
                triggers_of(&mut h, 1),
                1,
                "every holder has a single trigger: none is taken"
            );
        }
    }
}

#[test]
fn a_full_trigger_table_takes_slots_from_the_largest_holder_first() {
    let mut h = positioned(RULES_V2, 4);
    for price in [90, 91, 92] {
        assert!(placed(&h.tx(1, vec![stop(Side::Ask, 10, price, false)])).is_some());
    }
    assert!(placed(&h.tx(2, vec![stop(Side::Ask, 10, 99, false)])).is_some());

    assert!(placed(&h.tx(3, vec![stop(Side::Ask, 10, 80, false)])).is_some());
    let prices: Vec<Price> = h
        .engine
        .store
        .market(MARKET)
        .unwrap()
        .triggers
        .iter()
        .filter(|t| t.account == 1)
        .map(|t| t.trigger_price)
        .collect();
    assert_eq!(prices, vec![91, 92], "account 1 lost its stop at 90");

    assert!(placed(&h.tx(4, vec![stop(Side::Bid, 30, 120, true)])).is_some());
    assert_eq!(triggers_of(&mut h, 1), 1);

    let ev = h.tx(2, vec![stop(Side::Ask, 10, 95, false)]);
    assert_eq!(rejections(&ev), vec![RejectReason::TooManyTriggers]);
    for a in 1..=4 {
        assert_eq!(triggers_of(&mut h, a), 1);
    }
}

#[test]
fn a_cancel_only_key_cannot_remove_a_reduce_only_stop() {
    for rules in [RULES_V1, RULES_V2] {
        let mut h = positioned(rules, 1_024);
        let key = SecretKey::from_seed(b"cancel-only");
        h.apply(
            0,
            EntryBody::Dev(DevAction::AddKey {
                account: 1,
                key: key.pubkey(),
                scope: KeyScope::CancelOnly,
                expiry: None,
            }),
        );
        let stop_id = placed(&h.tx(1, vec![stop(Side::Ask, 10, 90, false)])).unwrap();
        let entry_id = placed(&h.tx(
            1,
            vec![Action::PlaceTrigger {
                order: order(Side::Bid, 120, 1, TimeInForce::Ioc),
                trigger_price: 110,
                above: true,
            }],
        ))
        .unwrap();
        let mut nonce = 0;
        let mut cancel = |h: &mut H, order_id: OrderId| {
            nonce += 1;
            let tx = sign_tx(
                &key,
                TxBody {
                    account: 1,
                    key_slot: 1,
                    nonce,
                    actions: vec![Action::CancelTrigger {
                        market: MARKET,
                        order_id,
                    }],
                },
                None,
            );
            rejections(&h.apply(1, EntryBody::Tx(tx)))
        };
        assert!(cancel(&mut h, entry_id).is_empty(), "a trigger that adds risk may go");
        let r = cancel(&mut h, stop_id);
        if rules == RULES_V1 {
            assert!(r.is_empty());
        } else {
            assert_eq!(r, vec![RejectReason::KeyScopeDenied]);
            assert_eq!(triggers_of(&mut h, 1), 1, "the stop stays");
        }
    }
}

#[test]
fn public_vaults_are_refused_where_settlement_cannot_prove_them() {
    let mut name = [0u8; 32];
    name[..4].copy_from_slice(b"TEST");
    let create = Action::VaultCreate {
        params: VaultParams {
            name,
            lockup_ms: 0,
            perf_fee_bps: 2_000,
            min_operator_share_bps: 500,
            max_tvl: 0,
            allowed_markets: MarketSet::All,
            max_leverage: 10,
            drawdown_brake_bps: 0,
        },
    };
    for (rules, dev, refused) in [
        (RULES_V1, false, false),
        (RULES_V2, true, false),
        (RULES_V2, false, true),
    ] {
        let mut h = H::build_rules(
            1,
            vec![MarketConfig::new(MARKET, "TEST-PERP")],
            Params::default(),
            10_000_000_000,
            rules,
        );
        if !dev {
            assert!(admin(&mut h, 7, 0), "dev mode switched off");
        }
        let ev = h.tx(1, vec![create.clone()]);
        let created = ev.iter().any(|e| matches!(e.event, Event::VaultCreated { .. }));
        assert_eq!(created, !refused, "rules {rules}, dev mode {dev}");
        if refused {
            assert_eq!(rejections(&ev), vec![RejectReason::PublicVaultsDisabled]);
        }
    }
}

#[test]
fn new_risk_is_not_backed_by_a_stale_positions_last_mark() {
    let markets = vec![MarketConfig::new(1, "A-PERP"), MarketConfig::new(2, "B-PERP")];
    for rules in [RULES_V1, RULES_V2] {
        let mut h = H::build_rules(2, markets.clone(), Params::default(), 2_000, rules);
        credit(&mut h, 2, 10_000_000);
        h.oracle_update(1, &[(1, 100), (2, 100)]);
        h.tx(
            2,
            vec![Action::Place(NewOrder {
                market: 2,
                ..order(Side::Ask, 100, 100, TimeInForce::PostOnly)
            })],
        );
        h.tx(
            1,
            vec![Action::Place(NewOrder {
                market: 2,
                ..order(Side::Bid, 100, 100, TimeInForce::Ioc)
            })],
        );
        assert_eq!(h.engine.store.ledger(1).unwrap().position(2), 100);
        h.oracle_update(2_500, &[(1, 100)]);
        assert!(h.engine.is_stale(2) && !h.engine.is_stale(1));

        let ev = h.tx(
            1,
            vec![Action::Place(NewOrder {
                market: 1,
                ..order(Side::Bid, 99, 250, TimeInForce::PostOnly)
            })],
        );
        if rules == RULES_V1 {
            assert!(rejections(&ev).is_empty(), "{ev:?}");
            continue;
        }
        assert_eq!(rejections(&ev), vec![RejectReason::InsufficientMargin]);

        let ev = h.tx(
            1,
            vec![Action::Place(NewOrder {
                market: 1,
                ..order(Side::Bid, 99, 150, TimeInForce::PostOnly)
            })],
        );
        assert!(rejections(&ev).is_empty(), "rules {rules}: {ev:?}");
    }
}

#[test]
fn raising_the_rules_runs_each_upgrade_once() {
    for (from, scaled) in [(RULES_V0, true), (RULES_V1, false)] {
        let mut h = H::build_rules(
            1,
            vec![MarketConfig::new(MARKET, "TEST-PERP")],
            Params::default(),
            1_000,
            from,
        );
        h.engine.store.market_mut(MARKET).unwrap().basis_milli = 7;
        assert!(admin(&mut h, 17, RULES_V2 as u64));
        assert_eq!(h.engine.rules(), RULES_V2);
        let basis = h.engine.store.market(MARKET).unwrap().basis_milli;
        assert_eq!(
            basis != 7,
            scaled,
            "from rules {from}: the V1 basis rescale runs only when crossing V1"
        );
        assert!(!admin(&mut h, 17, RULES_V1 as u64), "never down");
    }
}

#[test]
fn a_v2_genesis_bounds_market_sizes() {
    let h = H::new(0);
    let ok = h.genesis.clone();
    let with = |rules: u32, f: &dyn Fn(&mut MarketConfig)| {
        let mut g = ok.clone();
        g.rules = rules;
        f(&mut g.markets[0]);
        nd_engine::validate_genesis(&g)
    };
    assert!(with(RULES_V2, &|_| {}).is_ok());
    assert!(with(RULES_V2, &|m| m.max_price = 1 << 61).is_err());
    assert!(with(RULES_V2, &|m| m.max_qty = 1 << 61).is_err());
    assert!(
        with(RULES_V2, &|m| {
            m.max_price = 1 << 50;
            m.max_qty = 1 << 50;
        })
        .is_err()
    );
    assert!(
        with(RULES_V1, &|m| {
            m.max_price = 1 << 50;
            m.max_qty = 1 << 50;
        })
        .is_ok(),
        "a V1 genesis is taken as it always was"
    );
}
