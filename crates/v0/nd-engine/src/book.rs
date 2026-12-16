use std::collections::BTreeMap;

use borsh::{BorshDeserialize, BorshSerialize};
use nd_types::{OrderId, Price, Side};

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct HalfBook {
    pub side: Side,
    pub levels: BTreeMap<Price, BTreeMap<u64, OrderId>>,
}

fn flatten<'a>((price, queue): (&'a Price, &'a BTreeMap<u64, OrderId>)) -> impl Iterator<Item = (Price, OrderId)> + 'a {
    let price = *price;
    queue.values().map(move |id| (price, *id))
}

impl HalfBook {
    pub fn new(side: Side) -> Self {
        Self {
            side,
            levels: BTreeMap::new(),
        }
    }

    pub fn best(&self) -> Option<Price> {
        match self.side {
            Side::Bid => self.levels.keys().next_back().copied(),
            Side::Ask => self.levels.keys().next().copied(),
        }
    }

    pub fn insert(&mut self, price: Price, seq: u64, id: OrderId) {
        self.levels.entry(price).or_default().insert(seq, id);
    }

    pub fn remove(&mut self, price: Price, seq: u64) {
        if let Some(level) = self.levels.get_mut(&price) {
            level.remove(&seq);
            if level.is_empty() {
                self.levels.remove(&price);
            }
        }
    }

    pub fn iter_priority(&self) -> Box<dyn Iterator<Item = (Price, OrderId)> + '_> {
        match self.side {
            Side::Bid => Box::new(self.levels.iter().rev().flat_map(flatten)),
            Side::Ask => Box::new(self.levels.iter().flat_map(flatten)),
        }
    }

    pub fn iter_levels(&self) -> Box<dyn Iterator<Item = (&Price, &BTreeMap<u64, OrderId>)> + '_> {
        match self.side {
            Side::Bid => Box::new(self.levels.iter().rev()),
            Side::Ask => Box::new(self.levels.iter()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Book {
    pub bids: HalfBook,
    pub asks: HalfBook,
    pub rpi_bids: HalfBook,
    pub rpi_asks: HalfBook,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            bids: HalfBook::new(Side::Bid),
            asks: HalfBook::new(Side::Ask),
            rpi_bids: HalfBook::new(Side::Bid),
            rpi_asks: HalfBook::new(Side::Ask),
        }
    }
}

impl Book {
    pub fn half(&self, side: Side, rpi: bool) -> &HalfBook {
        match (side, rpi) {
            (Side::Bid, false) => &self.bids,
            (Side::Ask, false) => &self.asks,
            (Side::Bid, true) => &self.rpi_bids,
            (Side::Ask, true) => &self.rpi_asks,
        }
    }

    pub fn half_mut(&mut self, side: Side, rpi: bool) -> &mut HalfBook {
        match (side, rpi) {
            (Side::Bid, false) => &mut self.bids,
            (Side::Ask, false) => &mut self.asks,
            (Side::Bid, true) => &mut self.rpi_bids,
            (Side::Ask, true) => &mut self.rpi_asks,
        }
    }
}
