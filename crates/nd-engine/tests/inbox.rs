use nd_engine::ledger::check_invariants;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn msg(index: u64, kind: InboxKind, owner: u8, sub: u8, key: PubKey, amount: u64, arg: u32) -> InboxMsg {
    InboxMsg {
        index,
        kind,
        owner: [owner; 20],
        sub,
        key,
        amount,
        arg,
    }
}

#[test]
fn deposits_create_sub_accounts_in_order_and_fold_the_vault_hash() {
    let mut h: H = Harness::new(0);
    let key = h.keys[0].pubkey();
    let m1 = msg(1, InboxKind::Deposit, 0xaa, 0, key, 100_000_000, 0);
    let ev = h.apply(1, EntryBody::Inbox(m1.clone()));
    let main = ev
        .iter()
        .find_map(|e| match e.event {
            Event::AccountCreated { account, .. } => Some(account),
            _ => None,
        })
        .unwrap();
    let bad = h.apply(1, EntryBody::Inbox(msg(3, InboxKind::Deposit, 0xaa, 0, key, 5, 0)));
    assert!(matches!(
        bad.last().unwrap().event,
        Event::InboxRejected { index: 3, expected: 2 }
    ));
    let m2 = msg(2, InboxKind::Deposit, 0xaa, 1, key, 50_000_000, 0);
    let ev = h.apply(1, EntryBody::Inbox(m2.clone()));
    let sub = ev
        .iter()
        .find_map(|e| match e.event {
            Event::AccountCreated { account, .. } => Some(account),
            _ => None,
        })
        .unwrap();
    assert_ne!(main, sub);
    assert_eq!(h.engine.account_of(&[0xaa; 20], 1), Some(sub));
    let expect = nd_engine::inbox_fold(&nd_engine::inbox_fold(&[0; 32], &m1), &m2);
    let g = h.engine.store.globals();
    assert_eq!((g.inbox_count, g.inbox_hash), (2, expect));
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn forced_requests_and_admin_changes_take_effect() {
    let mut h: H = Harness::new(1);
    let key = h.keys[0].pubkey();
    h.apply(
        1,
        EntryBody::Inbox(msg(1, InboxKind::Deposit, 0xbb, 0, key, 1_000_000, 0)),
    );
    let a = h.engine.account_of(&[0xbb; 20], 0).unwrap();
    let body = TxBody {
        account: a,
        key_slot: 0,
        nonce: 1,
        actions: vec![post(Side::Bid, 90, 5)],
    };
    h.apply(1, EntryBody::Tx(sign_tx(&h.keys[0].clone(), body, None)));
    assert_eq!(h.engine.store.activity(a).unwrap().open_orders.len(), 1);
    let ev = h.apply(
        1,
        EntryBody::Inbox(msg(2, InboxKind::ForcedCancelAll, 0xbb, 0, [0; 32], 0, 0)),
    );
    assert!(ev.iter().any(|e| matches!(e.event, Event::OrderCancelled { .. })));
    assert!(h.engine.store.activity(a).unwrap().open_orders.is_empty());
    let ev = h.apply(
        1,
        EntryBody::Inbox(msg(3, InboxKind::ForcedWithdraw, 0xbb, 0, [0; 32], 400_000, 0)),
    );
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::Withdrawal { amount: 400_000, .. }))
    );
    let ev = h.apply(1, EntryBody::Inbox(msg(4, InboxKind::Admin, 0, 0, [0; 32], 250, 1)));
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::ParamChanged { param: 1, value: 250 }))
    );
    assert_eq!(h.engine.store.globals().params.liquidation_penalty_bps, 250);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn the_admin_caps_leverage_on_every_market() {
    let mut h: H = Harness::new(1);
    let max = |h: &mut H| nd_engine::margin::max_leverage(&h.engine.store.market(MARKET).unwrap().config.margin_tiers);
    assert_eq!(max(&mut h), 20);
    let ev = h.apply(1, EntryBody::Inbox(msg(1, InboxKind::Admin, 0, 0, [0; 32], 0, 15)));
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::ParamRejected { param: 15, .. }))
    );
    let ev = h.apply(1, EntryBody::Inbox(msg(2, InboxKind::Admin, 0, 0, [0; 32], 10, 15)));
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::ParamChanged { param: 15, value: 10 }))
    );
    assert_eq!(max(&mut h), 10);
    h.apply(1, EntryBody::Inbox(msg(3, InboxKind::Admin, 0, 0, [0; 32], 50, 15)));
    assert_eq!(max(&mut h), 10, "a looser cap does not loosen");
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn a_forced_close_parks_a_reduce_only_order() {
    let mut h: H = Harness::new(1);
    let key = h.keys[0].pubkey();
    h.apply(
        1,
        EntryBody::Inbox(msg(1, InboxKind::Deposit, 0xcc, 0, key, 10_000_000, 0)),
    );
    let a = h.engine.account_of(&[0xcc; 20], 0).unwrap();
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(1, vec![post(Side::Ask, 100, 10)]);
    let body = TxBody {
        account: a,
        key_slot: 0,
        nonce: 1,
        actions: vec![ioc(Side::Bid, 100, 10)],
    };
    h.apply(1, EntryBody::Tx(sign_tx(&h.keys[0].clone(), body, None)));
    h.tick_to(h.tick + 150);
    assert_eq!(h.engine.store.ledger(a).unwrap().position(MARKET), 10);
    h.tx(1, vec![post(Side::Bid, 99, 10)]);
    let ev = h.apply(
        1,
        EntryBody::Inbox(msg(2, InboxKind::ForcedClose, 0xcc, 0, [0; 32], 0, MARKET as u32)),
    );
    assert!(ev.iter().any(|e| matches!(e.event, Event::TxParked { .. })));
    h.tick_to(h.tick + 150);
    assert_eq!(
        h.engine.store.ledger(a).unwrap().position(MARKET),
        0,
        "closed after the Standard delay"
    );
}

#[test]
fn deposit_at_account_cap_does_not_advance_inbox_count() {
    let mut h: H = Harness::build_rules(
        0,
        vec![nd_engine::records::MarketConfig::new(MARKET, "TEST-PERP")],
        nd_engine::records::Params::default(),
        0,
        nd_engine::records::RULES_V0,
    );
    h.engine.store.globals_mut().next_account = RESERVED_ACCOUNT_START;
    let key = h.keys[0].pubkey();
    let ev = h.apply(
        1,
        EntryBody::Inbox(msg(1, InboxKind::Deposit, 0xdd, 0, key, 1_000_000, 0)),
    );
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::ActionRejected {
            reason: RejectReason::ReservedAccount
        }
    )));
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::InboxRejected { index: 1, expected: 1 }))
    );
    let g = h.engine.store.globals();
    assert_eq!(g.inbox_count, 0);
    assert_eq!(g.inbox_hash, [0; 32]);
}
