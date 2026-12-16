use nd_engine::records::*;
use nd_engine::store::Store;
use nd_engine::testkit::SecretKey as Keypair;
use nd_engine::testkit::*;
use nd_engine::{Fatal, MemStore};
use nd_types::*;

type H = Harness<MemStore>;

#[test]
fn price_time_priority() {
    let mut h = H::new(4);
    let a = accepted(&h.tx(1, vec![post(Side::Ask, 101, 10)]))[0];
    let b = accepted(&h.tx(2, vec![post(Side::Ask, 100, 10)]))[0];
    let c = accepted(&h.tx(3, vec![post(Side::Ask, 100, 10)]))[0];
    let f = fills(&h.tx(4, vec![ioc(Side::Bid, 101, 25)]));
    assert_eq!(f, vec![(b, 100, 10, false), (c, 100, 10, false), (a, 101, 5, false)]);
    assert_eq!(h.position(4), 25);
    assert_eq!(h.position(2), -10);
}

#[test]
fn gtc_rests_its_remainder_and_ioc_does_not() {
    let mut h = H::new(3);
    h.tx(1, vec![post(Side::Ask, 100, 5)]);
    let ev = h.tx(2, vec![gtc(Side::Bid, 100, 8)]);
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::OrderRested { remaining: 3, .. }))
    );
    assert_eq!(h.best(BookSide::LitBid), Some(100));
    h.tx(1, vec![post(Side::Ask, 101, 5)]);
    let ev = h.tx(3, vec![ioc(Side::Bid, 101, 9)]);
    assert_eq!(cancels(&ev, CancelReason::IocRemainder).len(), 1);
}

#[test]
fn rpi_is_invisible_to_standard_takers_and_improves_retail() {
    let mut h = H::new(4);
    let lit = accepted(&h.tx(1, vec![post(Side::Ask, 102, 10)]))[0];
    let hidden = accepted(&h.tx(2, vec![rpi(Side::Ask, 101, 10)]))[0];
    assert_eq!(h.best(BookSide::LitAsk), Some(102), "RPI is not in the lit book");
    assert_eq!(
        fills(&h.tx(3, vec![ioc(Side::Bid, 102, 5)])),
        vec![(lit, 102, 5, false)]
    );
    assert_eq!(
        fills(&h.retail(4, vec![ioc(Side::Bid, 102, 5)])),
        vec![(hidden, 101, 5, true)]
    );
}

#[test]
fn lit_keeps_priority_unless_rpi_improves_enough() {
    let mut m = MarketConfig::new(MARKET, "T");
    m.rpi_min_improvement_ticks = 2;
    let mut h = H::with_market(4, m);
    let lit = accepted(&h.tx(1, vec![post(Side::Ask, 102, 10)]))[0];
    let hidden = accepted(&h.tx(2, vec![rpi(Side::Ask, 101, 10)]))[0];
    let f = fills(&h.retail(4, vec![ioc(Side::Bid, 105, 15)]));
    assert_eq!(f, vec![(lit, 102, 10, false), (hidden, 101, 5, true)]);
}

#[test]
fn rpi_must_be_post_only_and_cannot_cross() {
    let mut h = H::new(2);
    h.tx(1, vec![post(Side::Bid, 100, 10)]);
    let bad = Action::Place(NewOrder {
        kind: OrderKind::Rpi,
        ..order(Side::Ask, 105, 1, TimeInForce::Gtc)
    });
    assert_eq!(rejections(&h.tx(2, vec![bad])), vec![RejectReason::RpiMustBePostOnly]);
    let ev = h.tx(2, vec![rpi(Side::Ask, 100, 5)]);
    assert_eq!(cancels(&ev, CancelReason::PostOnlyWouldCross).len(), 1);
}

#[test]
fn mmp_trips_mid_sweep_and_freezes_maker() {
    let mut h = H::new(3);
    let cfg = MmpConfig {
        window_ms: 10_000,
        qty_limit: 15,
        fill_limit: 0,
        freeze_ms: 5_000,
        notional_limit: 0,
        delta_limit: 0,
    };
    let ev = h.tx(
        1,
        vec![
            Action::SetMmp {
                market: MARKET,
                config: Some(cfg),
            },
            post(Side::Ask, 100, 10),
            post(Side::Ask, 101, 10),
            post(Side::Ask, 102, 10),
        ],
    );
    let m1 = accepted(&ev);
    let m2 = accepted(&h.tx(2, vec![post(Side::Ask, 103, 10)]))[0];
    let ev = h.tx(3, vec![ioc(Side::Bid, 110, 40)]);
    assert_eq!(
        fills(&ev),
        vec![(m1[0], 100, 10, false), (m1[1], 101, 10, false), (m2, 103, 10, false)]
    );
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::MmpTriggered { account: 1, .. }))
    );
    assert_eq!(cancels(&ev, CancelReason::MmpTriggered), vec![m1[2]]);

    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Ask, 100, 1)])),
        vec![RejectReason::MmpFrozen]
    );
    let ev = h.tx(1, vec![Action::ResetMmp { market: MARKET }, post(Side::Ask, 100, 1)]);
    assert!(
        rejections(&ev).is_empty(),
        "reset unfreezes within the same transaction"
    );
}

#[test]
fn mmp_freeze_expires_on_its_own() {
    let mut h = H::new(2);
    let cfg = MmpConfig {
        window_ms: 1_000,
        qty_limit: 0,
        fill_limit: 1,
        freeze_ms: 500,
        notional_limit: 0,
        delta_limit: 0,
    };
    h.tx(
        1,
        vec![
            Action::SetMmp {
                market: MARKET,
                config: Some(cfg),
            },
            post(Side::Ask, 100, 10),
        ],
    );
    h.tx(2, vec![ioc(Side::Bid, 100, 1)]);
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Ask, 100, 1)])),
        vec![RejectReason::MmpFrozen]
    );
    let t = h.tick;
    h.tick_to(t + 600);
    assert!(rejections(&h.tx(1, vec![post(Side::Ask, 100, 1)])).is_empty());
}

#[test]
fn fok_is_all_or_nothing_even_when_mmp_pulls_liquidity() {
    let mut h = H::new(2);
    let cfg = MmpConfig {
        window_ms: 10_000,
        qty_limit: 10,
        fill_limit: 0,
        freeze_ms: 5_000,
        notional_limit: 0,
        delta_limit: 0,
    };
    h.tx(
        1,
        vec![
            Action::SetMmp {
                market: MARKET,
                config: Some(cfg),
            },
            post(Side::Ask, 100, 10),
            post(Side::Ask, 101, 10),
        ],
    );
    let ev = h.tx(2, vec![fok(Side::Bid, 101, 20)]);
    assert!(fills(&ev).is_empty());
    assert_eq!(cancels(&ev, CancelReason::FokUnfilled).len(), 1);
    assert_eq!(h.depth(BookSide::LitAsk, 5), vec![(100, 10), (101, 10)]);
}

#[test]
fn self_trade_prevention_modes() {
    let mut h = H::new(2);
    let own = accepted(&h.tx(1, vec![post(Side::Ask, 100, 10)]))[0];
    let other = accepted(&h.tx(2, vec![post(Side::Ask, 101, 10)]))[0];
    let ev = h.tx(1, vec![ioc(Side::Bid, 101, 5)]);
    assert_eq!(cancels(&ev, CancelReason::SelfTradePrevention), vec![own]);
    assert_eq!(fills(&ev), vec![(other, 101, 5, false)]);
    let ct = Action::Place(NewOrder {
        stp: StpMode::CancelTaker,
        ..order(Side::Bid, 101, 5, TimeInForce::Ioc)
    });
    let ev = h.tx(2, vec![ct]);
    assert!(fills(&ev).is_empty());
    assert_eq!(h.depth(BookSide::LitAsk, 1), vec![(101, 5)]);
}

#[test]
fn amend_keeps_priority_only_when_reducing() {
    let mut h = H::new(3);
    let a = accepted(&h.tx(1, vec![post(Side::Ask, 100, 10)]))[0];
    let b = accepted(&h.tx(2, vec![post(Side::Ask, 100, 10)]))[0];
    h.tx(
        1,
        vec![Action::Amend {
            market: MARKET,
            order_id: a,
            price: 100,
            qty: 5,
        }],
    );
    assert_eq!(
        fills(&h.tx(3, vec![ioc(Side::Bid, 100, 1)]))[0].0,
        a,
        "reduced order keeps its place"
    );
    h.tx(
        1,
        vec![Action::Amend {
            market: MARKET,
            order_id: a,
            price: 100,
            qty: 20,
        }],
    );
    assert_eq!(
        fills(&h.tx(3, vec![ioc(Side::Bid, 100, 1)]))[0].0,
        b,
        "size-up goes to the back"
    );
}

#[test]
fn amend_that_would_cross_is_rejected() {
    let mut h = H::new(2);
    let a = accepted(&h.tx(1, vec![post(Side::Ask, 105, 10)]))[0];
    h.tx(2, vec![post(Side::Bid, 100, 10)]);
    let ev = h.tx(
        1,
        vec![Action::Amend {
            market: MARKET,
            order_id: a,
            price: 100,
            qty: 10,
        }],
    );
    assert_eq!(rejections(&ev), vec![RejectReason::PostOnlyWouldCross]);
}

#[test]
fn dead_man_switch_fires_at_its_deadline() {
    let mut h = H::new(1);
    h.tx(
        1,
        vec![
            Action::DeadMan {
                timeout_ms: Some(5_000),
            },
            post(Side::Bid, 99, 10),
        ],
    );
    let start = h.tick;
    h.tick_to(start + 4_000);
    let ev = h.tx(
        1,
        vec![Action::DeadMan {
            timeout_ms: Some(5_000),
        }],
    );
    assert!(cancels(&ev, CancelReason::DeadMan).is_empty());
    assert!(cancels(&h.tick_to(start + 9_001), CancelReason::DeadMan).is_empty());
    let ev = h.tick_to(start + 9_002);
    assert_eq!(cancels(&ev, CancelReason::DeadMan).len(), 1);
    assert!(
        ev.iter()
            .any(|e| e.index == SYSTEM_INDEX && matches!(e.event, Event::DeadManTriggered { account: 1 }))
    );
    assert_eq!(h.best(BookSide::LitBid), None);
    assert_eq!(h.engine.store.sched_first(), None);
}

#[test]
fn dead_man_can_be_disarmed() {
    let mut h = H::new(1);
    h.tx(
        1,
        vec![Action::DeadMan { timeout_ms: Some(100) }, post(Side::Bid, 99, 10)],
    );
    h.tx(1, vec![Action::DeadMan { timeout_ms: None }]);
    let t = h.tick;
    assert!(cancels(&h.tick_to(t + 1_000), CancelReason::DeadMan).is_empty());
    assert_eq!(h.best(BookSide::LitBid), Some(99));
}

#[test]
fn order_id_is_known_from_the_entry_and_cancellable_at_once() {
    let mut h = H::new(1);
    let seq = h.seq + 1;
    let ev = h.tx(1, vec![post(Side::Bid, 90, 1), post(Side::Bid, 91, 1)]);
    assert_eq!(accepted(&ev), vec![order_id(seq, 0), order_id(seq, 1)]);
    let ev = h.tx(
        1,
        vec![Action::Cancel {
            market: MARKET,
            order_id: order_id(seq, 1),
        }],
    );
    assert_eq!(cancels(&ev, CancelReason::User), vec![order_id(seq, 1)]);
    assert_eq!(h.best(BookSide::LitBid), Some(90));
}

#[test]
fn client_ids_are_unique_and_cancellable() {
    let mut h = H::new(2);
    let with_cid = |cid| {
        Action::Place(NewOrder {
            client_id: cid,
            ..order(Side::Bid, 90, 1, TimeInForce::PostOnly)
        })
    };
    h.tx(1, vec![with_cid(7)]);
    assert_eq!(
        rejections(&h.tx(1, vec![with_cid(7)])),
        vec![RejectReason::DuplicateClientId]
    );
    assert_eq!(
        rejections(&h.tx(
            2,
            vec![Action::CancelByClientId {
                market: MARKET,
                client_id: 7
            }]
        )),
        vec![RejectReason::UnknownOrder],
        "client ids are per account"
    );
    let ev = h.tx(
        1,
        vec![Action::CancelByClientId {
            market: MARKET,
            client_id: 7,
        }],
    );
    assert_eq!(cancels(&ev, CancelReason::User).len(), 1);
    assert!(
        rejections(&h.tx(1, vec![with_cid(7)])).is_empty(),
        "id is free again after cancel"
    );
}

#[test]
fn cannot_cancel_someone_elses_order() {
    let mut h = H::new(2);
    let id = accepted(&h.tx(1, vec![post(Side::Bid, 90, 1)]))[0];
    let ev = h.tx(
        2,
        vec![Action::Cancel {
            market: MARKET,
            order_id: id,
        }],
    );
    assert_eq!(rejections(&ev), vec![RejectReason::UnknownOrder]);
}

#[test]
fn open_order_limit() {
    let mut h = H::new(1);
    for chunk in 0..4 {
        let actions = (0..64).map(|i| post(Side::Bid, 1 + chunk * 64 + i, 1)).collect();
        assert!(rejections(&h.tx(1, actions)).is_empty());
    }
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Bid, 1_000, 1)])),
        vec![RejectReason::TooManyOpenOrders]
    );
    let ev = h.tx(1, vec![Action::CancelAll { market: None }]);
    assert_eq!(cancels(&ev, CancelReason::MassCancel).len(), 256);
}

#[test]
fn a_sweep_stops_at_the_fill_limit() {
    let mut h = H::new(3);
    for chunk in 0..5u64 {
        let actions = (0..64).map(|i| post(Side::Ask, 100 + chunk * 64 + i, 1)).collect();
        h.tx(if chunk % 2 == 0 { 1 } else { 3 }, actions);
    }
    let ev = h.tx(2, vec![ioc(Side::Bid, 10_000, 300)]);
    assert_eq!(fills(&ev).len(), 256);
    assert_eq!(cancels(&ev, CancelReason::FillLimit).len(), 1);
    assert_eq!(h.depth(BookSide::LitAsk, 1), vec![(100 + 256, 1)]);
}

#[test]
fn replay_protection_and_bad_signatures() {
    let mut h = H::new(2);
    let tx = h.signed(1, vec![post(Side::Bid, 90, 1)], false);
    assert!(rejections(&h.apply(1, EntryBody::Tx(tx.clone()))).is_empty());
    assert_eq!(
        rejections(&h.apply(1, EntryBody::Tx(tx))),
        vec![RejectReason::StaleNonce]
    );
    let mut forged = h.signed(1, vec![post(Side::Bid, 90, 1)], false);
    forged.body.account = 2;
    assert_eq!(
        rejections(&h.apply(1, EntryBody::Tx(forged))),
        vec![RejectReason::BadSignature]
    );
    let mut slot = h.signed(1, vec![post(Side::Bid, 90, 1)], false);
    slot.body.key_slot = 3;
    assert_eq!(
        rejections(&h.apply(1, EntryBody::Tx(slot))),
        vec![RejectReason::UnknownKey]
    );
}

#[test]
fn forged_frontend_signature_is_rejected_on_takers_only() {
    let mut h = H::new(1);
    let fake = Keypair::from_seed(b"not-our-frontend");
    let body = TxBody {
        account: 1,
        key_slot: 0,
        nonce: 100,
        actions: vec![ioc(Side::Bid, 102, 5)],
    };
    let tx = sign_tx(&h.keys[1], body, Some(&fake));
    assert_eq!(
        rejections(&h.apply(1, EntryBody::Tx(tx))),
        vec![RejectReason::BadFrontendSignature]
    );
    let body = TxBody {
        account: 1,
        key_slot: 0,
        nonce: 101,
        actions: vec![post(Side::Bid, 90, 5)],
    };
    let tx = sign_tx(&h.keys[1], body, Some(&fake));
    assert!(
        rejections(&h.apply(1, EntryBody::Tx(tx))).is_empty(),
        "ignored on maker transactions"
    );
}

#[test]
fn mixed_transactions_are_rejected_whole() {
    let mut h = H::new(1);
    let ev = h.tx(1, vec![post(Side::Bid, 90, 1), ioc(Side::Ask, 80, 1)]);
    assert_eq!(rejections(&ev), vec![RejectReason::MixedTransaction]);
    assert_eq!(h.best(BookSide::LitBid), None);
}

#[test]
fn additional_session_keys_work_independently() {
    let mut h = H::new(1);
    let k2 = Keypair::from_seed(b"second key");
    let ev = h.apply(
        0,
        EntryBody::Dev(DevAction::AddKey {
            account: 1,
            key: k2.pubkey(),
            scope: KeyScope::Trade,
            expiry: None,
        }),
    );
    assert!(matches!(ev[0].event, Event::KeyAdded { slot: 1, .. }));
    let body = TxBody {
        account: 1,
        key_slot: 1,
        nonce: 1,
        actions: vec![post(Side::Bid, 90, 1)],
    };
    assert!(rejections(&h.apply(1, EntryBody::Tx(sign_tx(&k2, body, None)))).is_empty());
}

#[test]
fn malformed_log_is_fatal() {
    let mut h = H::new(0);
    h.tick_to(5_000);
    let mut out = Vec::new();
    let gap = IngestEntry {
        seq: h.seq + 2,
        tick: h.tick,
        body: EntryBody::Tick,
    };
    assert!(matches!(h.engine.apply(&gap, &mut out), Err(Fatal::SeqGap { .. })));
    let back = IngestEntry {
        seq: h.seq + 1,
        tick: h.tick - 1,
        body: EntryBody::Tick,
    };
    assert!(matches!(
        h.engine.apply(&back, &mut out),
        Err(Fatal::TickBackwards { .. })
    ));
}

#[test]
fn cash_is_conserved_and_positions_net_to_zero() {
    let mut h = H::new(3);
    let total = |h: &mut H| (0..=3).map(|a| h.engine.store.ledger(a).unwrap().cash()).sum::<i128>();
    let before = total(&mut h);
    h.tx(1, vec![post(Side::Ask, 1000, 7), post(Side::Bid, 990, 9)]);
    h.tx(2, vec![ioc(Side::Bid, 1000, 7)]);
    h.retail(3, vec![ioc(Side::Ask, 990, 9)]);
    assert_eq!(total(&mut h), before);
    assert_eq!(h.position(1) + h.position(2) + h.position(3), 0);
}

#[test]
fn replay_is_deterministic() {
    fn run(seed: u64) -> (Vec<EventRecord>, Hash) {
        let mut h = H::new(4);
        let ev = random_flow(&mut h, &mut Rng::new(seed), 2_000, 4);
        (ev, h.engine.store.digest())
    }
    let (e1, d1) = run(0x9e3779b97f4a7c15);
    let (e2, d2) = run(0x9e3779b97f4a7c15);
    assert_eq!(e1, e2);
    assert_eq!(d1, d2);
    assert!(fills(&e1).len() > 100, "the random log actually trades");
    assert!(e1.iter().any(|e| matches!(e.event, Event::DeadManTriggered { .. })));
    assert!(e1.iter().any(|e| matches!(e.event, Event::MmpTriggered { .. })));
    let ladder_ids: std::collections::BTreeSet<OrderId> = e1
        .iter()
        .filter_map(|e| match e.event {
            Event::LadderSet { ladder_id, .. } => Some(ladder_id),
            _ => None,
        })
        .collect();
    assert!(ladder_ids.len() > 20, "ladders are set");
    let ladder_fills = e1
        .iter()
        .filter(|e| matches!(e.event, Event::Fill { maker_order, .. } if ladder_ids.contains(&maker_order)))
        .count();
    assert!(ladder_fills > 20, "and filled ({ladder_fills} ladder fills)");
    let (_, d3) = run(42);
    assert_ne!(d1, d3);
}
