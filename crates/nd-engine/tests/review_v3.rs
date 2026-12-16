use nd_engine::ledger::check_invariants;
use nd_engine::records::*;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn credit(h: &mut H, account: AccountId, amount: u64) {
    h.apply(0, EntryBody::Dev(DevAction::Credit { account, amount }));
}

fn has(ev: &[EventRecord], f: impl Fn(&Event) -> bool) -> bool {
    ev.iter().any(|e| f(&e.event))
}

fn register_owner(h: &mut H, a: AccountId) {
    let g = h.engine.store.globals_mut();
    g.owners.push((([a as u8; 20], 0), a));
    g.owners.sort_unstable();
}

fn inbox(h: &mut H, kind: InboxKind, owner: u8, amount: u64, arg: u32) -> Vec<EventRecord> {
    let index = h.engine.store.globals().inbox_count + 1;
    h.apply(
        1,
        EntryBody::Inbox(InboxMsg {
            index,
            kind,
            owner: [owner; 20],
            sub: 0,
            key: [0; 32],
            amount,
            arg,
        }),
    )
}

fn long_with_a_bid_below(rules: u32) -> H {
    let mut h = H::build_rules(
        3,
        vec![MarketConfig::new(MARKET, "TEST-PERP")],
        Params::default(),
        1_000_000,
        rules,
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 10)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 10)]);
    h.tx(3, vec![post(Side::Bid, 96, 10)]);
    assert_eq!(h.position(1), 10);
    register_owner(&mut h, 1);
    h
}

#[test]
fn a_forced_close_runs_while_the_market_is_stale() {
    for rules in [RULES_V2, RULES_V3] {
        let mut h = long_with_a_bid_below(rules);
        h.tick_to(h.tick + 3_000);
        assert!(h.engine.is_stale(MARKET));
        let ev = inbox(&mut h, InboxKind::ForcedClose, 1, 0, MARKET as u32);
        let t = parked_until(&ev).expect("the close is parked");
        let ev = h.tick_to(t + 1);
        if rules == RULES_V2 {
            assert_eq!(rejections(&ev), vec![RejectReason::MarketStale]);
            assert_eq!(h.position(1), 10, "V2: withholding prices voided the forced exit");
        } else {
            assert!(rejections(&ev).is_empty(), "{ev:?}");
            assert_eq!(fills(&ev).len(), 1);
            assert_eq!(
                fills(&ev)[0].1,
                96,
                "at the maker's price, inside the band of the last mark"
            );
            assert_eq!(h.position(1), 0);
        }
        check_invariants(&mut h.engine.store).unwrap();
    }
}

#[test]
fn a_users_own_market_order_still_needs_a_fresh_mark() {
    let mut h = long_with_a_bid_below(RULES_V3);
    h.tick_to(h.tick + 3_000);
    let ev = h.tx(
        1,
        vec![Action::Place(NewOrder {
            kind: OrderKind::Market,
            price: 1_000,
            reduce_only: true,
            ..order(Side::Ask, 0, 10, TimeInForce::Ioc)
        })],
    );
    assert_eq!(rejections(&ev), vec![RejectReason::MarketStale]);
}

#[test]
fn bad_debt_beyond_the_pool_is_socialized_instead_of_driving_the_pool_negative() {
    for rules in [RULES_V2, RULES_V3] {
        let params = Params {
            adl_max_ops: 0,
            ..Params::default()
        };
        let mut h = H::build_rules(3, vec![MarketConfig::new(MARKET, "TEST-PERP")], params, 1_000, rules);
        credit(&mut h, 2, 10_000_000);
        credit(&mut h, POOL_ACCOUNT, 100);
        credit(&mut h, INSURANCE_ACCOUNT, 100);
        h.oracle_update(1, &[(MARKET, 100)]);
        h.tx(2, vec![post(Side::Ask, 100, 200)]);
        h.tx(1, vec![ioc(Side::Bid, 100, 200)]);
        h.oracle_update(1, &[(MARKET, 91)]);
        assert_eq!(h.engine.margin(1).unwrap().equity, -800);
        let before_2 = h.engine.total_equity(2).unwrap();
        let before_3 = h.engine.total_equity(3).unwrap();
        let ev = h.liquidate(1, 1);
        assert!(has(&ev, |e| matches!(e, Event::LiquidationEnded { bad_debt: 800, .. })));
        let taken: Vec<(AccountId, i64)> = ev
            .iter()
            .filter_map(|e| match e.event {
                Event::LossSocialized { account, amount } => Some((account, amount)),
                _ => None,
            })
            .collect();
        let pool = h.engine.pool_mark_equity();
        if rules == RULES_V2 {
            assert!(taken.is_empty());
            assert_eq!(pool, -600, "V2: the pool paid 700 of bad debt out of 100");
            continue;
        }

        let total: i64 = taken.iter().map(|x| x.1).sum();
        assert!((600..=602).contains(&total), "{taken:?}");
        assert_eq!(taken.iter().map(|x| x.0).collect::<Vec<_>>(), vec![2, 3]);
        assert!(
            taken[0].1 >= 599 && taken[1].1 <= 2,
            "in proportion to equity: {taken:?}"
        );
        assert!((0..=2).contains(&pool), "the pool ends at zero, not below: {pool}");
        assert_eq!(h.engine.total_equity(2).unwrap(), before_2 - taken[0].1 as i128);
        assert_eq!(h.engine.total_equity(3).unwrap(), before_3 - taken[1].1 as i128);
        check_invariants(&mut h.engine.store).unwrap();
    }
}

#[test]
fn a_resting_order_never_fills_its_owner_into_bad_debt() {
    for rules in [RULES_V2, RULES_V3] {
        let mut h = H::build_rules(
            2,
            vec![MarketConfig::new(MARKET, "TEST-PERP")],
            Params::default(),
            1_000,
            rules,
        );
        credit(&mut h, 2, 10_000_000);
        h.oracle_update(1, &[(MARKET, 100)]);

        let ev = h.tx(1, vec![post(Side::Ask, 100, 100)]);
        assert!(rejections(&ev).is_empty());

        h.oracle_update(1, &[(MARKET, 120)]);
        let ev = h.tx(2, vec![ioc(Side::Bid, 126, 100)]);
        let filled: Qty = fills(&ev).iter().map(|f| f.2).sum();
        if rules == RULES_V2 {
            assert_eq!(filled, 100);
            assert!(h.engine.total_equity(1).unwrap() < 0, "V2: filled into bad debt");
            continue;
        }

        assert_eq!(filled, 50, "{ev:?}");
        assert_eq!(cancels(&ev, CancelReason::MakerMargin).len(), 1);
        assert_eq!(h.engine.total_equity(1).unwrap(), 0);
        assert_eq!(h.best(BookSide::LitAsk), None, "the rest of the ask is gone");
        check_invariants(&mut h.engine.store).unwrap();
    }
}

#[test]
fn a_ladder_the_mark_moved_through_fills_only_what_its_owner_bears() {
    let mut h = H::build_rules(
        2,
        vec![MarketConfig::new(MARKET, "TEST-PERP")],
        Params::default(),
        2_000,
        RULES_V3,
    );
    credit(&mut h, 2, 10_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    let ev = h.tx(1, vec![Action::SetLadder(ladder(0, 101, 1, 4, 10))]);
    assert!(rejections(&ev).is_empty(), "{ev:?}");
    h.oracle_update(1, &[(MARKET, 120)]);

    let ev = h.tx(2, vec![ioc(Side::Bid, 126, 40)]);
    let filled: Qty = fills(&ev).iter().map(|f| f.2).sum();
    assert_eq!(filled, 40, "2,000 bears all 40 lots (700 at the mark)");

    h.oracle_update(1, &[(MARKET, 100)]);
    let ev = h.tx(1, vec![Action::SetLadder(ladder(0, 101, 1, 4, 10))]);
    assert!(rejections(&ev).is_empty(), "{ev:?}");
    h.oracle_update(1, &[(MARKET, 150)]);
    let before = h.engine.total_equity(1).unwrap();
    let ev = h.tx(2, vec![ioc(Side::Bid, 157, 40)]);
    let filled: Qty = fills(&ev).iter().map(|f| f.2).sum();
    assert!(filled < 40);
    assert!(
        ev.iter().any(|e| matches!(
            e.event,
            Event::LadderCleared {
                reason: CancelReason::MakerMargin,
                ..
            }
        )),
        "{ev:?}"
    );
    let after = h.engine.total_equity(1).unwrap();
    assert!(after >= 0 && after < before, "{before} -> {after}");
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn a_stop_limit_priced_past_the_band_is_pulled_into_it() {
    for rules in [RULES_V2, RULES_V3] {
        let mut h = long_with_a_bid_below(rules);

        let ev = h.tx(
            1,
            vec![Action::PlaceTrigger {
                order: NewOrder {
                    reduce_only: true,
                    ..order(Side::Ask, 1, 10, TimeInForce::Ioc)
                },
                trigger_price: 96,
                above: false,
            }],
        );
        assert!(rejections(&ev).is_empty(), "{ev:?}");
        let mut ev = h.oracle_update(1, &[(MARKET, 95)]);
        ev.extend(h.tick_to(h.tick + 500));
        if rules == RULES_V2 {
            assert_eq!(rejections(&ev), vec![RejectReason::OutsidePriceBand]);
            assert_eq!(h.position(1), 10, "V2: the stop fired and was refused");
        } else {
            assert!(rejections(&ev).is_empty(), "{ev:?}");
            assert_eq!(fills(&ev)[0].1, 96);
            assert_eq!(h.position(1), 0);
        }
    }
}

#[test]
fn a_full_ladder_table_makes_room_for_depth_not_for_proximity() {
    for rules in [RULES_V2, RULES_V3] {
        let mut h = H::build_rules(
            6,
            vec![MarketConfig::new(MARKET, "TEST-PERP")],
            Params::default(),
            1_000_000_000,
            rules,
        );
        h.oracle_update(1, &[(MARKET, 100)]);

        for a in 1..=4 {
            let ev = h.tx(a, vec![Action::SetLadder(ladder(99, 101, 1, 1, 1))]);
            assert!(rejections(&ev).is_empty(), "{ev:?}");
        }

        let ev = h.tx(5, vec![Action::SetLadder(ladder(98, 102, 1, 3, 50))]);
        let ladders_of = |h: &mut H, a: AccountId| {
            h.engine
                .store
                .market(MARKET)
                .unwrap()
                .ladders
                .iter()
                .filter(|l| l.account == a)
                .count()
        };
        if rules == RULES_V2 {
            assert_eq!(rejections(&ev), vec![RejectReason::TooManyLadders]);
            continue;
        }
        assert!(rejections(&ev).is_empty(), "{ev:?}");
        assert_eq!(ladders_of(&mut h, 5), 1);
        assert_eq!(ladders_of(&mut h, 4), 0, "the newest of the thinnest went");
        assert!(has(&ev, |e| matches!(
            e,
            Event::LadderCleared {
                account: 4,
                reason: CancelReason::Evicted,
                ..
            }
        )));

        let ev = h.tx(6, vec![Action::SetLadder(ladder(99, 101, 1, 1, 1))]);
        assert_eq!(rejections(&ev), vec![RejectReason::TooManyLadders]);
    }
}

#[test]
fn a_price_is_as_fresh_as_its_timestamp() {
    for rules in [RULES_V2, RULES_V3] {
        let mut h = long_with_a_bid_below(rules);
        h.tick_to(h.tick + 1_800);

        let batch = PriceBatch {
            timestamp_ms: h.tick + 1 - 1_500,
            prices: vec![OraclePrice {
                market: MARKET,
                price: 101,
            }],
        };
        let signed = sign_prices(&h.oracle, batch);
        let ev = h.apply(1, EntryBody::Oracle(signed));
        assert!(has(&ev, |e| matches!(e, Event::MarkUpdated { .. })), "{ev:?}");
        h.tick_to(h.tick + 1_000);

        assert_eq!(h.engine.is_stale(MARKET), rules == RULES_V3);
    }
}

#[test]
fn a_ladder_level_count_past_the_limit_is_refused_before_the_signature() {
    for rules in [RULES_V2, RULES_V3] {
        let mut h = H::build_rules(
            1,
            vec![MarketConfig::new(MARKET, "TEST-PERP")],
            Params::default(),
            1_000_000,
            rules,
        );
        h.oracle_update(1, &[(MARKET, 100)]);
        let ev = h.tx(1, vec![Action::SetLadder(ladder(99, 101, 1, 256 + 4, 1))]);
        let accepted = has(&ev, |e| matches!(e, Event::TxAccepted { .. }));
        assert_eq!(accepted, rules == RULES_V2, "{ev:?}");
        assert_eq!(rejections(&ev), vec![RejectReason::InvalidLadder]);
    }
}

#[test]
fn a_v2_exchange_moves_to_v3_with_param_17() {
    let mut h = long_with_a_bid_below(RULES_V2);
    let ev = inbox(&mut h, InboxKind::Admin, 0, RULES_V3 as u64, 17);
    assert!(has(&ev, |e| matches!(e, Event::ParamChanged { .. })), "{ev:?}");
    assert_eq!(h.engine.rules(), RULES_V3);
    h.tick_to(h.tick + 3_000);
    let ev = inbox(&mut h, InboxKind::ForcedClose, 1, 0, MARKET as u32);
    let t = parked_until(&ev).unwrap();
    h.tick_to(t + 1);
    assert_eq!(h.position(1), 0, "V3 behaviour from the entry after the change");
}
