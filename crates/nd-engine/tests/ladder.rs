use nd_engine::MemStore;
use nd_engine::records::{BookSide, MarketConfig, Params};
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness<MemStore>;

fn set(h: &mut H, acct: AccountId, spec: LadderSpec) -> Vec<EventRecord> {
    h.tx(acct, vec![Action::SetLadder(spec)])
}

fn makers(ev: &[EventRecord]) -> Vec<(AccountId, Price, Qty)> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::Fill {
                maker_account,
                price,
                qty,
                ..
            } => Some((maker_account, price, qty)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_ladder_shows_every_level_in_the_book() {
    let mut h = H::new(2);
    assert!(rejections(&set(&mut h, 1, ladder(98, 102, 1, 3, 10))).is_empty());
    assert_eq!(h.depth(BookSide::LitBid, 5), vec![(98, 10), (97, 10), (96, 10)]);
    assert_eq!(h.depth(BookSide::LitAsk, 5), vec![(102, 10), (103, 10), (104, 10)]);
    assert_eq!(h.best(BookSide::LitAsk), Some(102));
}

#[test]
fn a_sweep_consumes_ladder_levels_best_first() {
    let mut h = H::new(2);
    set(&mut h, 1, ladder(98, 102, 2, 3, 10));
    let ev = h.tx(2, vec![ioc(Side::Bid, 106, 25)]);
    assert_eq!(makers(&ev), vec![(1, 102, 10), (1, 104, 10), (1, 106, 5)]);
    assert_eq!(h.depth(BookSide::LitAsk, 5), vec![(106, 5)]);
    assert_eq!(h.position(2), 25);
    assert_eq!(h.position(1), -25);
}

#[test]
fn fills_report_the_ladder_as_the_maker_order() {
    let mut h = H::new(2);
    let seq = h.seq + 1;
    set(&mut h, 1, ladder(98, 102, 1, 3, 10));
    let ev = h.tx(2, vec![ioc(Side::Bid, 102, 1)]);
    assert_eq!(fills(&ev)[0].0, order_id(seq, 0));
}

#[test]
fn orders_and_ladder_levels_share_price_time_priority() {
    let mut h = H::new(4);
    let early = accepted(&h.tx(2, vec![post(Side::Ask, 102, 5)]))[0];
    set(&mut h, 1, ladder(98, 102, 1, 2, 10));
    let late = accepted(&h.tx(3, vec![post(Side::Ask, 102, 5)]))[0];
    let ev = h.tx(4, vec![ioc(Side::Bid, 102, 20)]);
    let order: Vec<(OrderId, Qty)> = ev
        .iter()
        .filter_map(|e| match e.event {
            Event::Fill { maker_order, qty, .. } => Some((maker_order, qty)),
            _ => None,
        })
        .collect();
    assert_eq!(order[0], (early, 5), "the order rested before the ladder fills first");
    assert_eq!(order[1].1, 10, "then the ladder's level");
    assert_eq!(order[2], (late, 5), "then the order placed after the ladder");
}

#[test]
fn a_better_priced_order_beats_the_ladder() {
    let mut h = H::new(3);
    set(&mut h, 1, ladder(98, 102, 1, 3, 10));
    h.tx(2, vec![post(Side::Ask, 101, 4)]);
    let ev = h.tx(3, vec![ioc(Side::Bid, 102, 6)]);
    assert_eq!(makers(&ev), vec![(2, 101, 4), (1, 102, 2)]);
}

#[test]
fn moving_a_ladder_replaces_it_atomically_and_resets_fills() {
    let mut h = H::new(3);
    set(&mut h, 1, ladder(98, 102, 1, 2, 10));
    h.tx(2, vec![ioc(Side::Bid, 102, 7)]);
    assert_eq!(h.depth(BookSide::LitAsk, 5), vec![(102, 3), (103, 10)]);
    let ev = set(&mut h, 1, ladder(99, 103, 1, 2, 10));
    assert!(ev.iter().any(|e| matches!(e.event, Event::LadderSet { .. })));
    assert!(
        !ev.iter().any(|e| matches!(e.event, Event::LadderCleared { .. })),
        "a replace is not a cancel"
    );
    assert_eq!(h.depth(BookSide::LitAsk, 5), vec![(103, 10), (104, 10)]);
    assert_eq!(h.depth(BookSide::LitBid, 5), vec![(99, 10), (98, 10)]);
}

#[test]
fn rpi_levels_are_for_retail_takers_only() {
    let mut h = H::new(3);
    let spec = LadderSpec {
        rpi_bid: 99,
        rpi_ask: 101,
        rpi_size: 4,
        ..ladder(98, 102, 1, 2, 10)
    };
    set(&mut h, 1, spec);
    assert_eq!(
        h.best(BookSide::LitAsk),
        Some(102),
        "RPI levels are not in the public book"
    );
    assert_eq!(makers(&h.tx(2, vec![ioc(Side::Bid, 102, 3)])), vec![(1, 102, 3)]);
    let ev = h.retail(3, vec![ioc(Side::Bid, 102, 6)]);
    let f = fills(&ev);
    assert_eq!(
        (f[0].1, f[0].2, f[0].3),
        (101, 4, true),
        "retail gets the improved price first"
    );
    assert_eq!((f[1].1, f[1].2, f[1].3), (102, 2, false));
}

#[test]
fn ladders_are_post_only() {
    let mut h = H::new(3);
    h.tx(2, vec![post(Side::Ask, 100, 5)]);
    assert_eq!(
        rejections(&set(&mut h, 1, ladder(100, 104, 1, 2, 10))),
        vec![RejectReason::PostOnlyWouldCross]
    );
    set(&mut h, 1, ladder(97, 104, 1, 2, 10));
    let ev = h.tx(3, vec![post(Side::Bid, 104, 1)]);
    assert_eq!(
        cancels(&ev, CancelReason::PostOnlyWouldCross).len(),
        1,
        "orders cannot cross a ladder either"
    );
}

#[test]
fn malformed_ladders_are_rejected() {
    let mut h = H::new(1);
    for bad in [
        ladder(102, 102, 1, 2, 10),
        ladder(98, 102, 0, 2, 10),
        ladder(98, 102, 1, 0, 10),
        ladder(98, 102, 1, 99, 10),
        ladder(3, 102, 2, 3, 10),
        ladder(98, 102, 1, 2, 0),
        ladder(0, 0, 1, 2, 10),
    ] {
        assert_eq!(
            rejections(&set(&mut h, 1, bad)),
            vec![RejectReason::InvalidLadder],
            "{bad:?}"
        );
    }
}

#[test]
fn cancel_all_and_dead_man_remove_ladders() {
    let mut h = H::new(1);
    set(&mut h, 1, ladder(98, 102, 1, 2, 10));
    let ev = h.tx(1, vec![Action::CancelAll { market: None }]);
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::LadderCleared {
            reason: CancelReason::MassCancel,
            ..
        }
    )));
    assert_eq!(h.best(BookSide::LitAsk), None);

    h.tx(
        1,
        vec![
            Action::DeadMan { timeout_ms: Some(50) },
            Action::SetLadder(ladder(98, 102, 1, 2, 10)),
        ],
    );
    let t = h.tick + 100;
    let ev = h.tick_to(t);
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::LadderCleared {
            reason: CancelReason::DeadMan,
            ..
        }
    )));
    assert_eq!(h.best(BookSide::LitBid), None);
}

#[test]
fn mmp_pulls_the_ladder_mid_sweep() {
    let mut h = H::new(3);
    let mmp = MmpConfig {
        window_ms: 10_000,
        qty_limit: 15,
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
                config: Some(mmp),
            },
            Action::SetLadder(ladder(98, 102, 1, 3, 10)),
        ],
    );
    h.tx(2, vec![post(Side::Ask, 105, 50)]);
    let ev = h.tx(3, vec![ioc(Side::Bid, 105, 40)]);
    assert_eq!(
        makers(&ev),
        vec![(1, 102, 10), (1, 103, 10), (2, 105, 20)],
        "the ladder's third level was pulled after 20 lots"
    );
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::LadderCleared {
            reason: CancelReason::MmpTriggered,
            ..
        }
    )));
    assert_eq!(
        rejections(&set(&mut h, 1, ladder(98, 102, 1, 3, 10))),
        vec![RejectReason::MmpFrozen]
    );
}

#[test]
fn fok_counts_ladder_liquidity_exactly() {
    let mut h = H::new(2);
    set(&mut h, 1, ladder(98, 102, 1, 3, 10));
    assert_eq!(
        cancels(&h.tx(2, vec![fok(Side::Bid, 104, 31)]), CancelReason::FokUnfilled).len(),
        1
    );
    assert_eq!(makers(&h.tx(2, vec![fok(Side::Bid, 104, 30)])).len(), 3);
}

#[test]
fn self_trade_prevention_clears_your_own_ladder() {
    let mut h = H::new(2);
    set(&mut h, 1, ladder(98, 102, 1, 2, 10));
    h.tx(2, vec![post(Side::Ask, 103, 5)]);
    let ev = h.tx(1, vec![ioc(Side::Bid, 103, 5)]);
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::LadderCleared {
            reason: CancelReason::SelfTradePrevention,
            ..
        }
    )));
    assert_eq!(makers(&ev), vec![(2, 103, 5)]);
}

#[test]
fn at_most_four_ladders_per_market() {
    let mut h = H::new(5);
    for a in 1..=4 {
        assert!(rejections(&set(&mut h, a, ladder(90 - a as u64, 110 + a as u64, 1, 2, 1))).is_empty());
    }
    assert_eq!(
        rejections(&set(&mut h, 5, ladder(80, 120, 1, 2, 1))),
        vec![RejectReason::TooManyLadders]
    );
    assert!(
        rejections(&set(&mut h, 3, ladder(80, 120, 1, 2, 1))).is_empty(),
        "replacing your own is always allowed"
    );
}

#[test]
fn a_kill_switch_key_can_clear_but_not_set_a_ladder() {
    let mut h = H::new(1);
    set(&mut h, 1, ladder(98, 102, 1, 2, 10));
    let kill = SecretKey::from_seed(b"kill");
    h.apply(
        0,
        EntryBody::Dev(DevAction::AddKey {
            account: 1,
            key: kill.pubkey(),
            scope: KeyScope::CancelOnly,
            expiry: None,
        }),
    );
    let body = |nonce, actions| TxBody {
        account: 1,
        key_slot: 1,
        nonce,
        actions,
    };
    let ev = h.apply(
        1,
        EntryBody::Tx(sign_tx(
            &kill,
            body(1, vec![Action::SetLadder(ladder(97, 103, 1, 2, 10))]),
            None,
        )),
    );
    assert_eq!(rejections(&ev), vec![RejectReason::KeyScopeDenied]);
    let ev = h.apply(
        1,
        EntryBody::Tx(sign_tx(
            &kill,
            body(2, vec![Action::ClearLadder { market: MARKET }]),
            None,
        )),
    );
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::LadderCleared {
            reason: CancelReason::User,
            ..
        }
    )));
}

#[test]
fn a_ladder_moved_within_the_taker_delay_is_not_picked_off() {
    let mut h = H::with_config(2, MarketConfig::new(MARKET, "T"), Params::default());
    set(&mut h, 1, ladder(98, 102, 1, 3, 10));
    h.submit(2, vec![ioc(Side::Bid, 102, 10)], false);
    set(&mut h, 1, ladder(101, 105, 1, 3, 10));
    let t = h.tick + 200;
    let ev = h.tick_to(t);
    assert!(fills(&ev).is_empty());
    assert_eq!(cancels(&ev, CancelReason::IocRemainder).len(), 1);
}
