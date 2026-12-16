use nd_engine::records::{MarketConfig, OffHours, Params, Session};
use nd_engine::session::{DAY_MS, HOUR_MS, days_from_civil, us_holidays_2026_2027};
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn utc(y: i64, m: u32, d: u32, h: i64) -> Tick {
    (days_from_civil(y, m, d) * DAY_MS + h * HOUR_MS) as Tick
}

fn session_events(ev: &[EventRecord]) -> Vec<(bool, Price)> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::SessionChanged { open, anchor, .. } => Some((open, anchor)),
            _ => None,
        })
        .collect()
}

fn index(ev: &[EventRecord]) -> Option<Price> {
    ev.iter().find_map(|e| match e.event {
        Event::MarkUpdated { index, .. } => Some(index),
        _ => None,
    })
}

#[test]
fn off_hours_hold_the_index_near_the_close_stop_funding_and_need_more_margin() {
    let market = MarketConfig {
        session: Session::UsEquity,
        offhours: OffHours {
            im_pct: 200,
            price_band_bps: 200,
            index_band_bps: 1_000,
        },
        ..MarketConfig::new(MARKET, "AAPL-PERP")
    };
    let params = Params {
        closed_days: us_holidays_2026_2027(),
        ..Params::default()
    };
    let mut h = H::with_config(1, market, params);

    h.tick_to(utc(2026, 11, 24, 15));
    let ev = h.oracle_update(1, &[(MARKET, 10_000)]);
    assert_eq!(session_events(&ev), vec![(true, 0)]);
    assert!(h.engine.market_open(MARKET));
    h.tx(1, vec![post(Side::Bid, 9_990, 10)]);
    assert_eq!(h.engine.margin(1).unwrap().initial, 5_000, "5% of 100,000");

    h.tick_to(utc(2026, 11, 24, 21) + HOUR_MS as Tick / 2);
    let ev = h.oracle_update(1, &[(MARKET, 12_000)]);
    assert_eq!(session_events(&ev), vec![(false, 10_000)]);
    assert_eq!(index(&ev), Some(11_000));
    assert_eq!(h.engine.margin(1).unwrap().initial, 11_000, "twice 5% of 110,000");
    assert_eq!(h.engine.funding_rate_ppm_hour(MARKET), 0);
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Bid, 11_300, 1)])),
        vec![RejectReason::OutsidePriceBand]
    );

    h.tick_to(utc(2026, 11, 25, 15));
    let ev = h.oracle_update(1, &[(MARKET, 12_000)]);
    assert_eq!(session_events(&ev), vec![(true, 10_000)]);
    assert_eq!(index(&ev), Some(12_000));
    h.tick_to(utc(2026, 11, 26, 16));
    let ev = h.oracle_update(1, &[(MARKET, 12_100)]);
    assert_eq!(session_events(&ev), vec![(false, 12_000)]);
}
