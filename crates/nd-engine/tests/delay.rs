use nd_engine::MemStore;
use nd_engine::records::BookSide;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness<MemStore>;

fn at(h: &mut H, tick: Tick, account: AccountId, actions: Vec<Action>, retail: bool) -> Vec<EventRecord> {
    let tx = h.signed(account, actions, retail);
    let dt = tick - h.tick;
    h.apply(dt, EntryBody::Tx(tx))
}

fn outcomes(ev: &[EventRecord]) -> Vec<String> {
    ev.iter()
        .filter_map(|e| match &e.event {
            Event::Fill {
                maker_account,
                taker_account,
                taker_side,
                price,
                qty,
                rpi,
                ..
            } => Some(format!(
                "fill {maker_account}<-{taker_account} {taker_side:?} {qty}@{price} rpi={rpi}"
            )),
            Event::OrderCancelled {
                account,
                remaining,
                reason,
                ..
            } => Some(format!("cancel {account} {remaining} {reason:?}")),
            Event::DeadManTriggered { account } => Some(format!("deadman {account}")),
            _ => None,
        })
        .collect()
}

#[test]
fn standard_taker_waits_100ms_and_retail_200ms() {
    let mut h = H::new(3);
    h.tx(1, vec![post(Side::Ask, 100, 50)]);
    let t = h.tick + 10;
    let ev = at(&mut h, t, 2, vec![ioc(Side::Bid, 100, 5)], false);
    assert_eq!(parked_until(&ev), Some(t + 100));
    assert!(fills(&ev).is_empty(), "nothing touches the book on arrival");
    let ev = at(&mut h, t, 3, vec![ioc(Side::Bid, 100, 5)], true);
    assert_eq!(parked_until(&ev), Some(t + 200));

    assert!(fills(&h.tick_to(t + 100)).is_empty(), "tick t+100 has not closed yet");
    let ev = h.tick_to(t + 101);
    assert_eq!(fills(&ev).len(), 1, "the Standard taker executes once its tick closes");
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::Fill { taker_account: 2, .. }))
    );
    assert!(fills(&h.tick_to(t + 200)).is_empty());
    let ev = h.tick_to(t + 201);
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::Fill { taker_account: 3, .. }))
    );
}

#[test]
fn a_parked_order_keeps_the_id_derived_from_its_entry() {
    let mut h = H::new(2);
    h.tx(1, vec![post(Side::Ask, 100, 5)]);
    let seq = h.seq + 1;
    let ev = h.tx(2, vec![ioc(Side::Bid, 100, 1), ioc(Side::Bid, 100, 1)]);
    assert_eq!(accepted(&ev), vec![order_id(seq, 0), order_id(seq, 1)]);
}

#[test]
fn a_cancel_up_to_the_due_tick_beats_the_taker() {
    let mut h = H::new(2);
    let id = accepted(&h.tx(1, vec![post(Side::Ask, 100, 10)]))[0];
    let t = h.tick + 1;
    at(&mut h, t, 2, vec![ioc(Side::Bid, 100, 10)], false);
    let ev = at(
        &mut h,
        t + 100,
        1,
        vec![Action::Cancel {
            market: MARKET,
            order_id: id,
        }],
        false,
    );
    assert_eq!(cancels(&ev, CancelReason::User), vec![id]);
    let ev = h.tick_to(t + 101);
    assert!(fills(&ev).is_empty());
    assert_eq!(cancels(&ev, CancelReason::IocRemainder).len(), 1);
}

#[test]
fn a_maker_requoting_within_the_delay_is_not_picked_off() {
    let mut h = H::new(2);
    h.tx(1, vec![post(Side::Ask, 100, 10)]);
    let t = h.tick + 1;
    at(&mut h, t, 2, vec![ioc(Side::Bid, 100, 10)], false);
    at(
        &mut h,
        t + 30,
        1,
        vec![Action::CancelAll { market: Some(MARKET) }, post(Side::Ask, 103, 10)],
        false,
    );
    let ev = h.tick_to(t + 101);
    assert!(
        fills(&ev).is_empty(),
        "speed alone cannot pick off a maker who reacts within 100 ms"
    );
    assert_eq!(h.best(BookSide::LitAsk), Some(103));
}

#[test]
fn timers_fire_before_takers_due_the_same_tick() {
    let mut h = H::new(2);
    let t0 = h.tick + 1;
    at(
        &mut h,
        t0,
        1,
        vec![Action::DeadMan { timeout_ms: Some(150) }, post(Side::Ask, 100, 10)],
        false,
    );
    at(&mut h, t0 + 50, 2, vec![ioc(Side::Bid, 100, 10)], false);
    let ev = h.tick_to(t0 + 151);
    assert!(fills(&ev).is_empty());
    let dm = ev
        .iter()
        .position(|e| matches!(e.event, Event::DeadManTriggered { .. }))
        .unwrap();
    let taker = ev
        .iter()
        .position(|e| matches!(e.event, Event::OrderAccepted { account: 2, .. }))
        .unwrap();
    assert!(dm < taker, "the dead-man's switch runs first");
}

#[test]
fn takers_due_at_the_same_tick_run_in_arrival_order_and_retail_waits_longer() {
    let mut h = H::new(4);
    h.tx(1, vec![post(Side::Ask, 100, 10)]);
    let t = h.tick + 100;
    at(&mut h, t - 50, 4, vec![ioc(Side::Bid, 100, 10)], true);
    at(&mut h, t, 2, vec![ioc(Side::Bid, 100, 10)], false);
    at(&mut h, t, 3, vec![ioc(Side::Bid, 100, 10)], false);
    let ev = h.tick_to(t + 300);
    let takers: Vec<AccountId> = ev
        .iter()
        .filter_map(|e| match e.event {
            Event::Fill { taker_account, .. } => Some(taker_account),
            _ => None,
        })
        .collect();
    assert_eq!(takers, vec![2], "account 2 arrived first among the takers due first");
}

#[test]
fn a_parked_taker_cannot_be_cancelled() {
    let mut h = H::new(2);
    let seq = h.seq + 1;
    h.submit(2, vec![gtc(Side::Bid, 90, 10)], false);
    let ev = h.submit(
        2,
        vec![Action::Cancel {
            market: MARKET,
            order_id: order_id(seq, 0),
        }],
        false,
    );
    assert_eq!(rejections(&ev), vec![RejectReason::UnknownOrder]);
    let t = h.tick + 200;
    h.tick_to(t);
    assert_eq!(
        h.best(BookSide::LitBid),
        Some(90),
        "it executed and rested as committed"
    );
}

#[test]
fn cancel_all_after_arrival_stops_the_remainder_from_resting() {
    let mut h = H::new(2);
    h.tx(1, vec![post(Side::Ask, 100, 5)]);
    h.submit(2, vec![gtc(Side::Bid, 100, 20)], false);
    h.submit(2, vec![Action::CancelAll { market: None }], false);
    let t = h.tick + 200;
    let ev = h.tick_to(t);
    assert_eq!(fills(&ev).len(), 1, "it still takes");
    assert_eq!(
        cancels(&ev, CancelReason::MassCancel).len(),
        1,
        "but the remainder does not rest"
    );
    assert_eq!(h.best(BookSide::LitBid), None);

    h.tx(1, vec![post(Side::Ask, 100, 5)]);
    h.tx(2, vec![gtc(Side::Bid, 100, 20)]);
    assert_eq!(h.depth(BookSide::LitBid, 1), vec![(100, 15)]);
}

#[test]
fn a_dead_man_firing_after_arrival_also_stops_resting() {
    let mut h = H::new(2);
    let t0 = h.tick + 1;
    at(&mut h, t0, 2, vec![Action::DeadMan { timeout_ms: Some(10) }], false);
    at(&mut h, t0 + 5, 2, vec![gtc(Side::Bid, 90, 20)], false);
    let ev = h.tick_to(t0 + 200);
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::DeadManTriggered { account: 2 }))
    );
    assert_eq!(cancels(&ev, CancelReason::MassCancel).len(), 1);
    assert_eq!(h.best(BookSide::LitBid), None);
}

#[test]
fn takers_due_during_an_outage_expire_but_timers_fire() {
    let mut h = H::new(2);
    let t0 = h.tick + 1;
    at(
        &mut h,
        t0,
        1,
        vec![Action::DeadMan { timeout_ms: Some(500) }, post(Side::Ask, 100, 10)],
        false,
    );
    at(&mut h, t0 + 1, 2, vec![ioc(Side::Bid, 100, 10)], false);
    let ev = h.tick_to(t0 + 5_000);
    assert!(fills(&ev).is_empty());
    assert_eq!(cancels(&ev, CancelReason::Expired).len(), 1);
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::DeadManTriggered { account: 1 }))
    );
}

#[test]
fn tick_entries_change_timing_only_never_outcomes() {
    type RunResult = (Vec<String>, Vec<(Price, Qty)>, Vec<(Price, Qty)>);
    fn run(with_ticks: bool) -> RunResult {
        let mut h = H::new(4);
        let mut r = Rng::new(77);
        let mut ev = Vec::new();
        let mut t = h.tick;
        for _ in 0..400 {
            t += r.below(40);
            let acct = 1 + r.below(4) as u32;
            let side = if r.below(2) == 0 { Side::Bid } else { Side::Ask };
            let price = 95 + r.below(11);
            let action = match r.below(5) {
                0 | 1 => post(side, price, 1 + r.below(10)),
                2 => ioc(side, price, 1 + r.below(10)),
                3 => Action::CancelAll { market: Some(MARKET) },
                _ => Action::DeadMan { timeout_ms: Some(50) },
            };
            let insert_tick = r.below(2) == 0;
            if with_ticks && insert_tick {
                let mid = h.tick + (t - h.tick) / 2;
                ev.extend(h.tick_to(mid));
            }
            ev.extend(at(&mut h, t, acct, vec![action], r.below(3) == 0));
        }
        ev.extend(h.tick_to(t + 1_000));
        (
            outcomes(&ev),
            h.depth(BookSide::LitBid, 100),
            h.depth(BookSide::LitAsk, 100),
        )
    }
    let a = run(false);
    let b = run(true);
    assert!(a.0.iter().filter(|e| e.starts_with("fill")).count() > 20);
    assert_eq!(a, b);
}
