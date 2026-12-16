use std::collections::{BTreeMap, BTreeSet, VecDeque};

use borsh::{BorshDeserialize, BorshSerialize};
use nd_types::*;

use crate::book::Book;

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Account {
    pub pubkey: PubKey,
    pub last_nonce: u64,
    pub collateral: i128,
    pub positions: BTreeMap<MarketId, i128>,
    pub open_orders: BTreeSet<OrderId>,
    pub dead_man_deadline: Option<Timestamp>,
}

impl Account {
    pub fn new(pubkey: PubKey) -> Self {
        Self {
            pubkey,
            last_nonce: 0,
            collateral: 0,
            positions: BTreeMap::new(),
            open_orders: BTreeSet::new(),
            dead_man_deadline: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct RestingOrder {
    pub id: OrderId,
    pub account: AccountId,
    pub market: MarketId,
    pub side: Side,
    pub price: Price,
    pub remaining: Qty,
    pub order_type: OrderType,
    pub client_id: u64,
    pub seq: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MmpState {
    pub config: Option<MmpConfig>,
    pub recent_fills: VecDeque<(Timestamp, Qty)>,
    pub frozen_until: Timestamp,
}

impl MmpState {
    pub fn is_frozen(&self, now: Timestamp) -> bool {
        now < self.frozen_until
    }

    pub fn window_totals(&self, now: Timestamp) -> (u128, u32) {
        let Some(cfg) = self.config else { return (0, 0) };
        let cutoff = now.saturating_sub(cfg.window_us);
        self.recent_fills
            .iter()
            .filter(|(t, _)| *t >= cutoff)
            .fold((0u128, 0u32), |(q, c), (_, qty)| (q + *qty as u128, c + 1))
    }

    pub fn would_trip(cfg: &MmpConfig, qty: u128, count: u32) -> bool {
        (cfg.qty_limit > 0 && qty >= cfg.qty_limit as u128) || (cfg.fill_limit > 0 && count >= cfg.fill_limit)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Market {
    pub config: MarketConfig,
    pub book: Book,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct State {
    pub operator: PubKey,
    pub operator_nonce: u64,
    pub retail_gateways: BTreeSet<PubKey>,
    pub accounts: BTreeMap<AccountId, Account>,
    pub markets: BTreeMap<MarketId, Market>,
    pub orders: BTreeMap<OrderId, RestingOrder>,
    pub client_ids: BTreeMap<(AccountId, u64), OrderId>,
    pub mmp: BTreeMap<(AccountId, MarketId), MmpState>,
    pub dead_man_queue: BTreeSet<(Timestamp, AccountId)>,
    pub fee_pool: i128,
    pub next_order_id: OrderId,
    pub next_seq: u64,
    pub last_timestamp: Timestamp,
}

impl State {
    pub fn new(operator: PubKey) -> Self {
        Self {
            operator,
            operator_nonce: 0,
            retail_gateways: BTreeSet::new(),
            accounts: BTreeMap::new(),
            markets: BTreeMap::new(),
            orders: BTreeMap::new(),
            client_ids: BTreeMap::new(),
            mmp: BTreeMap::new(),
            dead_man_queue: BTreeSet::new(),
            fee_pool: 0,
            next_order_id: 1,
            next_seq: 1,
            last_timestamp: 0,
        }
    }

    pub fn root(&self) -> Hash {
        nd_crypto::hash_borsh(domain::STATE, self)
    }

    pub fn position(&self, account: AccountId, market: MarketId) -> i128 {
        self.accounts
            .get(&account)
            .and_then(|a| a.positions.get(&market).copied())
            .unwrap_or(0)
    }

    pub fn best_lit(&self, market: MarketId, side: Side) -> Option<Price> {
        self.markets.get(&market)?.book.half(side, false).best()
    }

    pub fn depth(&self, market: MarketId, side: Side, rpi: bool, levels: usize) -> Vec<(Price, Qty)> {
        let Some(m) = self.markets.get(&market) else {
            return Vec::new();
        };
        m.book
            .half(side, rpi)
            .iter_levels()
            .take(levels)
            .map(|(p, q)| (*p, q.values().map(|id| self.orders[id].remaining).sum()))
            .collect()
    }
}
