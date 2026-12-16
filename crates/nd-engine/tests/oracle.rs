use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn marks(ev: &[EventRecord]) -> Vec<(Price, Price)> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::MarkUpdated { index, mark, .. } => Some((index, mark)),
            _ => None,
        })
        .collect()
}

fn rejected(ev: &[EventRecord]) -> Option<RejectReason> {
    ev.iter().find_map(|e| match e.event {
        Event::OracleRejected { reason } => Some(reason),
        _ => None,
    })
}

fn batch(ts: u64, prices: &[(MarketId, Price)]) -> PriceBatch {
    PriceBatch {
        timestamp_ms: ts,
        prices: prices
            .iter()
            .map(|&(market, price)| OraclePrice { market, price })
            .collect(),
    }
}

#[test]
fn an_update_sets_index_and_mark_and_freshness() {
    let mut h = H::new(1);
    assert!(h.engine.is_stale(MARKET), "never priced");
    assert_eq!(h.engine.mark(MARKET), None);
    let ev = h.oracle_update(10, &[(MARKET, 10_000)]);
    assert_eq!(marks(&ev), vec![(10_000, 10_000)], "no book: the mark is the index");
    assert!(!h.engine.is_stale(MARKET));
    h.tick_to(h.tick + 2_000);
    assert!(!h.engine.is_stale(MARKET), "exactly max_age old is still fresh");
    h.tick_to(h.tick + 1);
    assert!(h.engine.is_stale(MARKET), "older than max_age");
}

#[test]
fn bad_updates_are_refused_whole() {
    let mut h = H::new(1);
    h.tick_to(10_000);
    h.oracle_update(10, &[(MARKET, 10_000)]);
    let last = h.tick;
    type Case = (bool, i64, Vec<(MarketId, Price)>, RejectReason);
    let cases: Vec<Case> = vec![
        (false, 0, vec![(MARKET, 10_001)], RejectReason::BadOracleSignature),
        (true, -2_001, vec![(MARKET, 10_001)], RejectReason::OracleTimestamp),
        (true, 501, vec![(MARKET, 10_001)], RejectReason::OracleTimestamp),
        (true, 0, vec![(MARKET, 10_001), (99, 5)], RejectReason::BadOraclePrice),
        (true, 0, vec![(MARKET, 0)], RejectReason::BadOraclePrice),
        (
            true,
            0,
            vec![(MARKET, 10_001), (MARKET, 10_002)],
            RejectReason::BadOraclePrice,
        ),
    ];
    for (by_oracle, offset, prices, why) in cases {
        let now = h.tick + 5;
        let signer = if by_oracle { h.oracle.clone() } else { h.keys[1].clone() };
        let b = sign_prices(&signer, batch((now as i64 + offset) as u64, &prices));
        let ev = h.apply(5, EntryBody::Oracle(b));
        assert_eq!(rejected(&ev), Some(why), "{prices:?} at {offset}");
        assert!(marks(&ev).is_empty());
        assert_eq!(h.engine.mark(MARKET), Some(10_000));
    }
    let b = sign_prices(&h.oracle, batch(last, &[(MARKET, 10_001)]));
    assert_eq!(
        rejected(&h.apply(5, EntryBody::Oracle(b))),
        Some(RejectReason::OracleTimestamp)
    );
    assert_eq!(marks(&h.oracle_update(5, &[(MARKET, 10_010)])), vec![(10_010, 10_010)]);
}

#[test]
fn the_mark_follows_the_book_slowly_and_within_the_clamp() {
    let mut h = H::new(2);
    h.tx(1, vec![post(Side::Bid, 10_200, 5), post(Side::Ask, 10_202, 5)]);
    let first = marks(&h.oracle_update(100, &[(MARKET, 10_000)]));
    assert_eq!(
        first,
        vec![(10_000, 10_000)],
        "one sample barely moves the basis: median is the index"
    );
    let mut last = 0;
    for _ in 0..3_000 {
        last = marks(&h.oracle_update(100, &[(MARKET, 10_000)]))[0].1;
    }
    assert_eq!(
        last, 10_050,
        "the basis converges to +201 but the mark is clamped to index + 50 bp"
    );
    h.tx(
        1,
        vec![
            Action::CancelAll { market: Some(MARKET) },
            post(Side::Bid, 10_020, 5),
            post(Side::Ask, 10_022, 5),
        ],
    );
    for _ in 0..5_000 {
        last = marks(&h.oracle_update(100, &[(MARKET, 10_000)]))[0].1;
    }
    assert!((10_020..=10_021).contains(&last), "mark {last} tracks the mid 10,021");
}
