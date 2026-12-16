use nd_types::*;

use crate::records::Session;
use crate::store::Store;
use crate::{Engine, SigPolicy};

pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 3_600_000;
pub const DAY_MS: i64 = 86_400_000;

pub const fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub const fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub const fn weekday(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

const fn nth_sunday(y: i64, m: u32, n: i64) -> i64 {
    let first = days_from_civil(y, m, 1);
    first + ((7 - weekday(first)) % 7) as i64 + 7 * (n - 1)
}

pub const fn new_york_offset_ms(t: i64) -> i64 {
    let (y, _, _) = civil_from_days(t.div_euclid(DAY_MS));
    let start = nth_sunday(y, 3, 2) * DAY_MS + 7 * HOUR_MS;
    let end = nth_sunday(y, 11, 1) * DAY_MS + 6 * HOUR_MS;
    if t >= start && t < end {
        -4 * HOUR_MS
    } else {
        -5 * HOUR_MS
    }
}

pub fn is_open(session: Session, closed_days: &[u32], t: u64) -> bool {
    let t = t.min(i64::MAX as u64) as i64;
    let local = t + new_york_offset_ms(t);
    let day = local.div_euclid(DAY_MS);
    let minute = local.rem_euclid(DAY_MS) / MINUTE_MS;
    let holiday = |d: i64| u32::try_from(d).is_ok_and(|d| closed_days.binary_search(&d).is_ok());
    let weekday_ok = |d: i64| (1..=5).contains(&weekday(d));
    match session {
        Session::Always => true,
        Session::UsEquity => weekday_ok(day) && (570..960).contains(&minute) && !holiday(day),
        Session::Futures => {
            let trading_day = if minute >= 1_080 { day + 1 } else { day };
            !(1_020..1_080).contains(&minute) && weekday_ok(trading_day) && !holiday(trading_day)
        }
    }
}

pub fn us_holidays_2026_2027() -> Vec<u32> {
    let days = [
        (2026, 1, 1),
        (2026, 1, 19),
        (2026, 2, 16),
        (2026, 4, 3),
        (2026, 5, 25),
        (2026, 6, 19),
        (2026, 7, 3),
        (2026, 9, 7),
        (2026, 11, 26),
        (2026, 12, 25),
        (2027, 1, 1),
        (2027, 1, 18),
        (2027, 2, 15),
        (2027, 3, 26),
        (2027, 5, 31),
        (2027, 6, 18),
        (2027, 7, 5),
        (2027, 9, 6),
        (2027, 11, 25),
        (2027, 12, 24),
    ];
    let mut v: Vec<u32> = days.iter().map(|&(y, m, d)| days_from_civil(y, m, d) as u32).collect();
    v.sort_unstable();
    v
}

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub fn market_open(&mut self, market: MarketId) -> bool {
        let Some(session) = self.store.market(market).map(|m| m.config.session) else {
            return true;
        };
        if session == Session::Always {
            return true;
        }
        let now = self.now;
        is_open(session, &self.store.globals().params.closed_days, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(y: i64, mo: u32, d: u32, h: i64, mi: i64) -> u64 {
        (days_from_civil(y, mo, d) * DAY_MS + h * HOUR_MS + mi * MINUTE_MS) as u64
    }

    #[test]
    fn calendar_round_trips() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(weekday(0), 4, "1970-01-01 was a Thursday");
        for z in [-1_000, 0, 1, 20_000, 20_781, 30_000] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
        }
        assert_eq!(weekday(days_from_civil(2026, 11, 24)), 2, "2026-11-24 is a Tuesday");
    }

    #[test]
    fn new_york_daylight_saving() {
        assert_eq!(new_york_offset_ms(utc(2026, 3, 8, 6, 59) as i64), -5 * HOUR_MS);
        assert_eq!(new_york_offset_ms(utc(2026, 3, 8, 7, 0) as i64), -4 * HOUR_MS);
        assert_eq!(new_york_offset_ms(utc(2026, 11, 1, 5, 59) as i64), -4 * HOUR_MS);
        assert_eq!(new_york_offset_ms(utc(2026, 11, 1, 6, 0) as i64), -5 * HOUR_MS);
    }

    #[test]
    fn equity_hours_and_holidays() {
        let h = us_holidays_2026_2027();
        assert!(!is_open(Session::UsEquity, &h, utc(2026, 11, 24, 14, 29)));
        assert!(is_open(Session::UsEquity, &h, utc(2026, 11, 24, 14, 30)));
        assert!(is_open(Session::UsEquity, &h, utc(2026, 11, 24, 20, 59)));
        assert!(!is_open(Session::UsEquity, &h, utc(2026, 11, 24, 21, 0)));
        assert!(!is_open(Session::UsEquity, &h, utc(2026, 11, 26, 16, 0)));
        assert!(!is_open(Session::UsEquity, &h, utc(2026, 11, 28, 16, 0)));
        assert!(is_open(Session::UsEquity, &h, utc(2026, 7, 14, 13, 30)));
        assert!(is_open(Session::Always, &h, utc(2026, 11, 28, 16, 0)));
    }

    #[test]
    fn futures_hours() {
        let h = us_holidays_2026_2027();
        assert!(!is_open(Session::Futures, &h, utc(2026, 11, 22, 22, 59)));
        assert!(is_open(Session::Futures, &h, utc(2026, 11, 22, 23, 0)));
        assert!(is_open(Session::Futures, &h, utc(2026, 11, 24, 21, 59)));
        assert!(!is_open(Session::Futures, &h, utc(2026, 11, 24, 22, 0)));
        assert!(is_open(Session::Futures, &h, utc(2026, 11, 24, 23, 0)));
        assert!(!is_open(Session::Futures, &h, utc(2026, 11, 25, 23, 30)));
        assert!(is_open(Session::Futures, &h, utc(2026, 11, 27, 21, 59)));
        assert!(!is_open(Session::Futures, &h, utc(2026, 11, 27, 23, 30)));
        assert!(!is_open(Session::Futures, &h, utc(2026, 11, 28, 12, 0)));
    }
}
