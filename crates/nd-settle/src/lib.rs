pub mod circuit;
pub mod cuda;
pub mod da;
pub mod l1;
pub mod model;
pub mod prove;
pub mod quote;
pub mod solidity;
pub mod stream;

use nd_zk::{F, poseidon};

pub const DEPTH: usize = 22;
pub const LEVELS: usize = DEPTH / 2;
pub const NS_SHIFT: u32 = 19;
pub const NS_KEY: u64 = 0;
pub const NS_ACCOUNT: u64 = 1;
pub const NS_ORDER: u64 = 2;
pub const NS_HEAD: u64 = 3;
pub const NS_MARKET: u64 = 4;
pub const NS_PARKED: u64 = 5;
pub const LOCAL_MASK: u64 = (1 << NS_SHIFT) - 1;

pub const LADDERS: usize = 4;
pub const MARKET_BITS: usize = 5;
pub const MAX_MARKETS: u64 = 1 << MARKET_BITS;
pub const BOOK_BITS: usize = MARKET_BITS + 2;
pub const ACCOUNT_BITS: usize = 15;
pub const UPDATES: usize = 5;
pub const PRICE_BITS: usize = 40;

pub fn index(ns: u64, local: u64) -> u64 {
    debug_assert!(local <= LOCAL_MASK);
    ns << NS_SHIFT | (local & LOCAL_MASK)
}

pub fn key_index(account: u64, slot: u64) -> u64 {
    index(NS_KEY, account * 4 + slot)
}

pub fn account_index(account: u64) -> u64 {
    index(NS_ACCOUNT, account)
}

pub fn order_index(slot: u64) -> u64 {
    index(NS_ORDER, slot)
}

pub fn head_index(book: u64) -> u64 {
    index(NS_HEAD, book)
}

pub fn market_index(market: u64) -> u64 {
    debug_assert!(market < MAX_MARKETS);
    index(NS_MARKET, market)
}

pub fn position_index(account: u64, market: u64) -> u64 {
    debug_assert!(account < 1 << ACCOUNT_BITS && market < MAX_MARKETS);
    (3 << (DEPTH - 2)) | account << MARKET_BITS | market
}

pub fn parked_index(order_id: u64) -> u64 {
    index(NS_PARKED, order_id & LOCAL_MASK)
}

pub fn f(x: u64) -> F {
    F::from(x)
}

pub fn fi(x: i128) -> F {
    if x < 0 {
        -F::from((-x) as u128)
    } else {
        F::from(x as u128)
    }
}

pub fn rank(maker_is_ask: bool, price: u64, priority: u64) -> F {
    let key = if maker_is_ask {
        price
    } else {
        (1u64 << PRICE_BITS) - price
    };
    F::from(key) * F::from(1u128 << 64) + F::from(priority)
}

pub fn key_leaf(pk_x: F, pk_y: F, nonce: u64) -> F {
    poseidon::hash(&[pk_x, pk_y, f(nonce)])
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccountLeaf {
    pub collateral: i128,
    pub owner: F,
    pub open: u64,
}

pub const ACC_FIELDS: usize = 3;

pub fn position_hash(size: i128) -> F {
    if size == 0 {
        F::from(0u64)
    } else {
        poseidon::hash(&[fi(size)])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarketLeaf {
    pub qptl: u64,
    pub clamp_bps: u64,
    pub index: u64,
    pub mark: u64,
    pub mark_time: u64,
}

impl MarketLeaf {
    pub fn fields(&self, table: F) -> [F; 6] {
        [
            f(self.qptl),
            f(self.clamp_bps),
            f(self.index),
            f(self.mark),
            f(self.mark_time),
            table,
        ]
    }
    pub fn hash(&self, table: F) -> F {
        poseidon::hash(&self.fields(table))
    }
}

pub const POT_ACCOUNT: u64 = (1 << 15) - 1;

pub const SYS_FILL_BAND_BPS: u64 = 2_000;

pub fn key_limbs(key: &[u8; 32]) -> (F, F) {
    let limb = |bs: &[u8]| {
        bs.iter()
            .fold(F::from(0u64), |x, b| x * F::from(256u64) + F::from(*b as u64))
    };
    (limb(&key[..16]), limb(&key[16..]))
}

pub fn address_field(a: &[u8; 20]) -> F {
    let mut x = F::from(0u64);
    for b in a {
        x = x * F::from(256u64) + F::from(*b as u64);
    }
    x
}

impl AccountLeaf {
    pub fn fields(&self) -> [F; ACC_FIELDS] {
        [fi(self.collateral), self.owner, f(self.open)]
    }
    pub fn hash(&self) -> F {
        poseidon::hash(&self.fields())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrderLeaf {
    pub id: u64,
    pub account: u64,
    pub book: u64,
    pub price: u64,
    pub priority: u64,
    pub remaining: u64,
    pub next: u64,
}

impl OrderLeaf {
    pub fn fields(&self) -> [F; 7] {
        [
            self.id,
            self.account,
            self.book,
            self.price,
            self.priority,
            self.remaining,
            self.next,
        ]
        .map(f)
    }
    pub fn hash(&self) -> F {
        poseidon::hash(&self.fields())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LadderLeaf {
    pub id: u64,
    pub account: u64,
    pub bid_top: u64,
    pub ask_top: u64,
    pub step: u64,
    pub levels: u64,
    pub size: u64,
    pub rpi_bid: u64,
    pub rpi_ask: u64,
    pub priority: u64,
    pub bid_level: u64,
    pub bid_used: u64,
    pub ask_level: u64,
    pub ask_used: u64,
    pub rpi_bid_left: u64,
    pub rpi_ask_left: u64,

    pub slot: u64,
}

pub const LADDER_FIELDS: usize = 17;

impl LadderLeaf {
    pub fn fields(&self) -> [F; LADDER_FIELDS] {
        [
            self.id,
            self.account,
            self.bid_top,
            self.ask_top,
            self.step,
            self.levels,
            self.size,
            self.rpi_bid,
            self.rpi_ask,
            self.priority,
            self.bid_level,
            self.bid_used,
            self.ask_level,
            self.ask_used,
            self.rpi_bid_left,
            self.rpi_ask_left,
            self.slot,
        ]
        .map(f)
    }

    pub fn hash(&self) -> F {
        poseidon::hash(&self.fields())
    }

    pub fn top(&self, ask: bool, rpi: bool) -> Option<(u64, u64)> {
        if rpi {
            let (p, left) = if ask {
                (self.rpi_ask, self.rpi_ask_left)
            } else {
                (self.rpi_bid, self.rpi_bid_left)
            };
            return (p > 0 && left > 0).then_some((p, left));
        }
        let (top, level, used) = if ask {
            (self.ask_top, self.ask_level, self.ask_used)
        } else {
            (self.bid_top, self.bid_level, self.bid_used)
        };
        if top == 0 || level >= self.levels {
            return None;
        }
        let price = if ask {
            top + level * self.step
        } else {
            top - level * self.step
        };
        Some((price, self.size - used))
    }

    pub fn consume(&mut self, ask: bool, rpi: bool, qty: u64) {
        if rpi {
            if ask {
                self.rpi_ask_left -= qty
            } else {
                self.rpi_bid_left -= qty
            }
            return;
        }
        let (level, used) = if ask {
            (&mut self.ask_level, &mut self.ask_used)
        } else {
            (&mut self.bid_level, &mut self.bid_used)
        };
        *used += qty;
        if *used == self.size {
            *level += 1;
            *used = 0;
        }
    }
}

pub fn ladder_entry_hash(l: &Option<LadderLeaf>) -> F {
    l.map_or(F::from(0u64), |l| l.hash())
}

pub fn ladder_table_hash(t: &[Option<LadderLeaf>; LADDERS]) -> F {
    if t.iter().all(|l| l.is_none()) {
        return F::from(0u64);
    }
    poseidon::hash(&t.map(|l| ladder_entry_hash(&l)))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParkedLeaf {
    pub id: u64,
    pub account: u64,
    pub market: u64,
    pub side: u64,
    pub price: u64,
    pub qty: u64,
    pub tif: u64,
    pub retail: u64,
}

impl ParkedLeaf {
    pub fn fields(&self) -> [F; 8] {
        [
            self.id,
            self.account,
            self.market,
            self.side,
            self.price,
            self.qty,
            self.tif,
            self.retail,
        ]
        .map(f)
    }
    pub fn hash(&self) -> F {
        poseidon::hash(&self.fields())
    }
}
