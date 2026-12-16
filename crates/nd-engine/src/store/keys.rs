use nd_types::{AccountId, MarketId, VaultId};

use crate::records::{AdlKey, BookKey, BookSide, SchedKey};

pub const NS_LEDGER: u8 = 0x01;
pub const NS_GLOBALS: u8 = 0x80;
pub const NS_MARKET: u8 = 0x81;
pub const NS_ACTIVITY: u8 = 0x83;
pub const NS_VAULT: u8 = 0x84;
pub const NS_HOLDER: u8 = 0x85;
pub const NS_BOOK: u8 = 0x90;
pub const NS_ADL: u8 = 0x91;
pub const NS_SCHED: u8 = 0xA0;

pub const NS_EXT: u8 = 0xB0;

pub fn ledger(a: AccountId) -> [u8; 5] {
    let mut k = [NS_LEDGER, 0, 0, 0, 0];
    k[1..].copy_from_slice(&a.to_be_bytes());
    k
}

pub fn activity(a: AccountId) -> [u8; 5] {
    let mut k = [NS_ACTIVITY, 0, 0, 0, 0];
    k[1..].copy_from_slice(&a.to_be_bytes());
    k
}

pub fn globals() -> [u8; 1] {
    [NS_GLOBALS]
}

pub fn ext(k: u16) -> [u8; 3] {
    let b = k.to_be_bytes();
    [NS_EXT, b[0], b[1]]
}

pub fn market(m: MarketId) -> [u8; 3] {
    let b = m.to_be_bytes();
    [NS_MARKET, b[0], b[1]]
}

pub fn vault(v: VaultId) -> [u8; 5] {
    let mut k = [NS_VAULT, 0, 0, 0, 0];
    k[1..].copy_from_slice(&v.to_be_bytes());
    k
}

pub fn holder(v: VaultId, a: AccountId) -> [u8; 9] {
    let mut k = [NS_HOLDER, 0, 0, 0, 0, 0, 0, 0, 0];
    k[1..5].copy_from_slice(&v.to_be_bytes());
    k[5..9].copy_from_slice(&a.to_be_bytes());
    k
}

pub fn adl_prefix(market: MarketId, is_long: bool) -> [u8; 4] {
    let m = market.to_be_bytes();
    [NS_ADL, m[0], m[1], is_long as u8]
}

pub fn adl(k: &AdlKey) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&adl_prefix(k.market, k.is_long));
    out[4..12].copy_from_slice(&k.rank_price.to_be_bytes());
    out[12..16].copy_from_slice(&k.account.to_be_bytes());
    out
}

pub fn adl_decode(b: &[u8]) -> AdlKey {
    AdlKey {
        market: u16::from_be_bytes([b[1], b[2]]),
        is_long: b[3] != 0,
        rank_price: u64::from_be_bytes(b[4..12].try_into().expect("8 bytes")),
        account: u32::from_be_bytes(b[12..16].try_into().expect("4 bytes")),
    }
}

fn book_side_byte(s: BookSide) -> u8 {
    match s {
        BookSide::LitBid => 0,
        BookSide::LitAsk => 1,
        BookSide::RpiBid => 2,
        BookSide::RpiAsk => 3,
    }
}

fn book_side_from(b: u8) -> BookSide {
    match b {
        0 => BookSide::LitBid,
        1 => BookSide::LitAsk,
        2 => BookSide::RpiBid,
        _ => BookSide::RpiAsk,
    }
}

pub fn book_prefix(market: MarketId, side: BookSide) -> [u8; 4] {
    let m = market.to_be_bytes();
    [NS_BOOK, m[0], m[1], book_side_byte(side)]
}

pub fn book(k: &BookKey) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[..4].copy_from_slice(&book_prefix(k.market, k.book));
    out[4..12].copy_from_slice(&k.price_key.to_be_bytes());
    out[12..20].copy_from_slice(&k.priority.to_be_bytes());
    out
}

pub fn book_decode(b: &[u8]) -> BookKey {
    BookKey {
        market: u16::from_be_bytes([b[1], b[2]]),
        book: book_side_from(b[3]),
        price_key: u64::from_be_bytes(b[4..12].try_into().expect("8 bytes")),
        priority: u64::from_be_bytes(b[12..20].try_into().expect("8 bytes")),
    }
}

pub fn sched_prefix() -> [u8; 1] {
    [NS_SCHED]
}

pub fn sched(k: &SchedKey) -> [u8; 18] {
    let mut out = [0u8; 18];
    out[0] = NS_SCHED;
    out[1..9].copy_from_slice(&k.due.to_be_bytes());
    out[9] = k.phase;
    out[10..18].copy_from_slice(&k.id.to_be_bytes());
    out
}

pub fn sched_decode(b: &[u8]) -> SchedKey {
    SchedKey {
        due: u64::from_be_bytes(b[1..9].try_into().expect("8 bytes")),
        phase: b[9],
        id: u64::from_be_bytes(b[10..18].try_into().expect("8 bytes")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_order_matches_key_order() {
        let mk = |book, price, priority| BookKey::new(7, book, price, priority);
        let keys = [
            mk(BookSide::LitBid, 101, 5),
            mk(BookSide::LitBid, 100, 1),
            mk(BookSide::LitBid, 100, 2),
            mk(BookSide::LitAsk, 99, 9),
            mk(BookSide::RpiAsk, 50, 1),
        ];
        for w in keys.windows(2) {
            assert!(w[0] < w[1]);
            assert!(book(&w[0]) < book(&w[1]));
            assert_eq!(book_decode(&book(&w[0])), w[0]);
        }
        let s = [
            SchedKey {
                due: 5,
                phase: 0,
                id: 9,
            },
            SchedKey {
                due: 5,
                phase: 1,
                id: 1,
            },
            SchedKey {
                due: 6,
                phase: 0,
                id: 0,
            },
        ];
        for w in s.windows(2) {
            assert!(sched(&w[0]) < sched(&w[1]));
            assert_eq!(sched_decode(&sched(&w[0])), w[0]);
        }
    }
}
