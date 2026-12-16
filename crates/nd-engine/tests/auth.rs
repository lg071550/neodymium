use nd_engine::MemStore;
use nd_engine::testkit::SecretKey as Keypair;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness<MemStore>;

fn parked_class(ev: &[EventRecord]) -> Option<OrderClass> {
    ev.iter().find_map(|e| match e.event {
        Event::TxParked { order_class, .. } => Some(order_class),
        _ => None,
    })
}

fn retail_taker_at(h: &mut H, tick: Tick, account: AccountId) -> OrderClass {
    let tx = h.signed(account, vec![ioc(Side::Bid, 1, 1)], true);
    let ev = h.apply(tick - h.tick, EntryBody::Tx(tx));
    parked_class(&ev).expect("taker was parked")
}

#[test]
fn retail_falls_back_to_standard_above_five_per_second_and_recovers() {
    let mut h = H::new(1);
    let t = h.tick + 1;
    let classes: Vec<OrderClass> = (0..6).map(|i| retail_taker_at(&mut h, t + i * 10, 1)).collect();
    assert_eq!(classes[..5], [OrderClass::Retail; 5]);
    assert_eq!(
        classes[5],
        OrderClass::Standard,
        "the sixth order within a second is Standard"
    );
    assert_eq!(retail_taker_at(&mut h, t + 1_200, 1), OrderClass::Retail);
}

#[test]
fn the_minute_limit_applies_even_when_each_second_is_fine() {
    let mut h = H::new(1);
    let t0 = h.tick + 1;
    let mut retail = 0;
    let mut first_standard = None;
    for s in 0..14u64 {
        for i in 0..5u64 {
            let tick = t0 + s * 1_300 + i * 20;
            match retail_taker_at(&mut h, tick, 1) {
                OrderClass::Retail => retail += 1,
                OrderClass::Standard => {
                    first_standard.get_or_insert(tick);
                }
            }
        }
    }
    assert!(first_standard.is_some(), "the 60-per-minute limit tripped");
    assert!(retail <= 60);
}

#[test]
fn a_mass_quote_counts_every_order_against_the_retail_limit() {
    let mut h = H::new(1);
    let six = (0..6).map(|_| ioc(Side::Bid, 1, 1)).collect();
    let tx = h.signed(1, six, true);
    let ev = h.apply(1, EntryBody::Tx(tx));
    assert_eq!(
        parked_class(&ev),
        Some(OrderClass::Standard),
        "6 orders exceed 5 per second at once"
    );
}

#[test]
fn front_end_signature_on_maker_transactions_is_not_counted() {
    let mut h = H::new(1);
    for i in 0..10 {
        h.retail(1, vec![post(Side::Bid, 10 + i, 1)]);
    }
    let t = h.tick + 1;
    assert_eq!(retail_taker_at(&mut h, t, 1), OrderClass::Retail);
}

#[test]
fn expired_keys_are_rejected() {
    let mut h = H::new(1);
    let k = Keypair::from_seed(b"short-lived");
    let expiry = h.tick + 100;
    h.apply(
        0,
        EntryBody::Dev(DevAction::AddKey {
            account: 1,
            key: k.pubkey(),
            scope: KeyScope::Trade,
            expiry: Some(expiry),
        }),
    );
    let ok = sign_tx(
        &k,
        TxBody {
            account: 1,
            key_slot: 1,
            nonce: 1,
            actions: vec![post(Side::Bid, 90, 1)],
        },
        None,
    );
    assert!(rejections(&h.apply(50, EntryBody::Tx(ok))).is_empty());
    let late = sign_tx(
        &k,
        TxBody {
            account: 1,
            key_slot: 1,
            nonce: 2,
            actions: vec![post(Side::Bid, 90, 1)],
        },
        None,
    );
    assert_eq!(
        rejections(&h.apply(100, EntryBody::Tx(late))),
        vec![RejectReason::KeyExpired]
    );
}

#[test]
fn a_cancel_only_key_can_pull_quotes_but_not_place_them() {
    let mut h = H::new(1);
    h.tx(1, vec![post(Side::Bid, 90, 5), post(Side::Ask, 110, 5)]);
    let kill = Keypair::from_seed(b"kill-switch");
    h.apply(
        0,
        EntryBody::Dev(DevAction::AddKey {
            account: 1,
            key: kill.pubkey(),
            scope: KeyScope::CancelOnly,
            expiry: None,
        }),
    );
    let place = sign_tx(
        &kill,
        TxBody {
            account: 1,
            key_slot: 1,
            nonce: 1,
            actions: vec![post(Side::Bid, 91, 1)],
        },
        None,
    );
    assert_eq!(
        rejections(&h.apply(1, EntryBody::Tx(place))),
        vec![RejectReason::KeyScopeDenied]
    );
    let pull = sign_tx(
        &kill,
        TxBody {
            account: 1,
            key_slot: 1,
            nonce: 2,
            actions: vec![Action::CancelAll { market: None }, Action::DeadMan { timeout_ms: None }],
        },
        None,
    );
    let ev = h.apply(1, EntryBody::Tx(pull));
    assert_eq!(cancels(&ev, CancelReason::MassCancel).len(), 2);
}
