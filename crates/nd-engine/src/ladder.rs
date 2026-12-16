use borsh::{BorshDeserialize, BorshSerialize};
use nd_types::*;

use crate::records::Activity;
use crate::store::Store;
use crate::{Engine, Res, SigPolicy};

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct LadderState {
    pub id: OrderId,
    pub account: AccountId,
    pub spec: LadderSpec,
    pub priority: u64,
    pub bid_filled: Qty,
    pub ask_filled: Qty,
    pub rpi_bid_left: Qty,
    pub rpi_ask_left: Qty,
}

impl LadderState {
    pub fn top(&self, side: Side, rpi: bool) -> Option<(Price, Qty)> {
        let s = &self.spec;
        if rpi {
            let (price, left) = match side {
                Side::Bid => (s.rpi_bid, self.rpi_bid_left),
                Side::Ask => (s.rpi_ask, self.rpi_ask_left),
            };
            return (price > 0 && left > 0).then_some((price, left));
        }
        let (top, filled) = match side {
            Side::Bid => (s.bid_top, self.bid_filled),
            Side::Ask => (s.ask_top, self.ask_filled),
        };
        if top == 0 || s.size == 0 {
            return None;
        }
        let level = filled / s.size;
        if level >= s.levels as u64 {
            return None;
        }
        let price = match side {
            Side::Bid => top.checked_sub(level * s.step)?,
            Side::Ask => top.checked_add(level * s.step)?,
        };
        Some((price, s.size - filled % s.size))
    }

    pub fn consume(&mut self, side: Side, rpi: bool, qty: Qty) {
        match (side, rpi) {
            (Side::Bid, false) => self.bid_filled += qty,
            (Side::Ask, false) => self.ask_filled += qty,
            (Side::Bid, true) => self.rpi_bid_left -= qty,
            (Side::Ask, true) => self.rpi_ask_left -= qty,
        }
    }

    pub fn totals(&self) -> (u64, u64) {
        let s = &self.spec;
        let lit = |top: Price, filled: Qty, is_bid: bool| -> u64 {
            if top == 0 || s.size == 0 || s.levels == 0 {
                return 0;
            }
            let max_levels = if s.step == 0 {
                s.levels as u64
            } else if is_bid {
                (s.levels as u64).min(top / s.step + 1)
            } else {
                (s.levels as u64).min((u64::MAX - top) / s.step + 1)
            };
            max_levels.saturating_mul(s.size).saturating_sub(filled)
        };
        let bids = lit(s.bid_top, self.bid_filled, true) + if s.rpi_bid > 0 { self.rpi_bid_left } else { 0 };
        let asks = lit(s.ask_top, self.ask_filled, false) + if s.rpi_ask > 0 { self.rpi_ask_left } else { 0 };
        (bids, asks)
    }

    pub fn for_each_level(&self, side: Side, rpi: bool, mut f: impl FnMut(Price, Qty) -> bool) {
        let s = &self.spec;
        if rpi {
            let (price, left) = match side {
                Side::Bid => (s.rpi_bid, self.rpi_bid_left),
                Side::Ask => (s.rpi_ask, self.rpi_ask_left),
            };
            if price > 0 && left > 0 {
                let _ = f(price, left);
            }
            return;
        }
        let (top, filled) = match side {
            Side::Bid => (s.bid_top, self.bid_filled),
            Side::Ask => (s.ask_top, self.ask_filled),
        };
        if top == 0 || s.size == 0 {
            return;
        }
        let mut level = filled / s.size;
        let mut first_rem = s.size - filled % s.size;
        while level < s.levels as u64 {
            let price = match side {
                Side::Bid => match top.checked_sub(level * s.step) {
                    Some(p) => p,
                    None => break,
                },
                Side::Ask => match top.checked_add(level * s.step) {
                    Some(p) => p,
                    None => break,
                },
            };
            if !f(price, first_rem) {
                break;
            }
            level += 1;
            first_rem = s.size;
        }
    }

    pub fn distance(&self, mark: Price) -> u64 {
        [
            (Side::Bid, false),
            (Side::Ask, false),
            (Side::Bid, true),
            (Side::Ask, true),
        ]
        .into_iter()
        .filter_map(|(side, rpi)| self.top(side, rpi))
        .map(|(p, _)| p.abs_diff(mark))
        .min()
        .unwrap_or(u64::MAX)
    }

    pub fn depth_within(&self, low: Price, high: Price) -> u64 {
        let mut depth = 0u64;
        for (side, rpi) in [
            (Side::Bid, false),
            (Side::Ask, false),
            (Side::Bid, true),
            (Side::Ask, true),
        ] {
            self.for_each_level(side, rpi, |p, q| {
                if (low..=high).contains(&p) {
                    depth = depth.saturating_add(q);
                }

                match side {
                    Side::Bid => p >= low,
                    Side::Ask => p <= high,
                }
            });
        }
        depth
    }

    pub fn levels(&self, side: Side, rpi: bool) -> Vec<(Price, Qty)> {
        let mut out = Vec::new();
        self.for_each_level(side, rpi, |p, q| {
            out.push((p, q));
            true
        });
        out
    }
}

fn spec_distance(s: &LadderSpec, mark: Price) -> u64 {
    [s.bid_top, s.ask_top, s.rpi_bid, s.rpi_ask]
        .into_iter()
        .filter(|&p| p > 0)
        .map(|p| p.abs_diff(mark))
        .min()
        .unwrap_or(u64::MAX)
}

pub(crate) fn crosses(side: Side, price: Price, best: Option<Price>) -> bool {
    best.is_some_and(|b| match side {
        Side::Bid => price >= b,
        Side::Ask => price <= b,
    })
}

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub(crate) fn best_quote(
        &mut self,
        market: MarketId,
        side: Side,
        rpi: bool,
        exclude: Option<AccountId>,
    ) -> Option<Price> {
        let mut best = self
            .store
            .book_first(market, crate::records::BookSide::of(side, rpi))
            .map(|(k, _)| k.price());
        if let Some(m) = self.store.market(market) {
            for l in &m.ladders {
                if Some(l.account) == exclude {
                    continue;
                }
                if let Some((p, _)) = l.top(side, rpi) {
                    best = Some(match (best, side) {
                        (Some(b), Side::Bid) => b.max(p),
                        (Some(b), Side::Ask) => b.min(p),
                        (None, _) => p,
                    });
                }
            }
        }
        best
    }

    pub(crate) fn set_ladder(&mut self, account: AccountId, id: OrderId, spec: &LadderSpec) -> Res {
        let (min_qty, max_qty, max_price) = {
            let c = &self
                .store
                .market(spec.market)
                .ok_or(RejectReason::UnknownMarket)?
                .config;
            (c.min_qty, c.max_qty, c.max_price)
        };
        let s = spec;
        let span = (s.levels as u64)
            .saturating_sub(1)
            .checked_mul(s.step)
            .ok_or(RejectReason::InvalidLadder)?;
        let invalid = s.slot >= MAX_LADDER_SLOTS
            || s.levels == 0
            || s.levels > MAX_LADDER_LEVELS
            || s.step == 0
            || (s.bid_top == 0 && s.ask_top == 0)
            || s.size < min_qty
            || s.size > max_qty
            || (s.bid_top > 0 && (s.bid_top > max_price || s.bid_top <= span))
            || (s.ask_top > 0 && s.ask_top.saturating_add(span) > max_price)
            || (s.bid_top > 0 && s.ask_top > 0 && s.bid_top >= s.ask_top)
            || (s.rpi_size > 0 && s.rpi_bid == 0 && s.rpi_ask == 0)
            || ((s.rpi_bid > 0 || s.rpi_ask > 0) && (s.rpi_size < min_qty || s.rpi_size > max_qty))
            || s.rpi_bid > max_price
            || s.rpi_ask > max_price
            || (s.rpi_bid > 0 && s.ask_top > 0 && s.rpi_bid >= s.ask_top)
            || (s.rpi_ask > 0 && s.bid_top > 0 && s.rpi_ask <= s.bid_top)
            || (s.rpi_bid > 0 && s.rpi_ask > 0 && s.rpi_bid >= s.rpi_ask);
        if invalid {
            return Err(RejectReason::InvalidLadder);
        }
        let now = self.now;
        if self
            .store
            .activity(account)
            .and_then(|a| a.mmp(s.market))
            .is_some_and(|m| now < m.frozen_until)
        {
            return Err(RejectReason::MmpFrozen);
        }
        self.not_liquidating(account)?;
        let v1 = self.v1();
        if s.bid_top > 0 {
            self.check_band(s.market, Side::Bid, s.bid_top.max(s.rpi_bid))?;
        }
        if s.ask_top > 0 {
            let low = if s.rpi_ask > 0 {
                s.ask_top.min(s.rpi_ask)
            } else {
                s.ask_top
            };
            self.check_band(s.market, Side::Ask, low)?;
        }
        if v1 {
            if s.rpi_bid > 0 {
                self.check_band(s.market, Side::Bid, s.rpi_bid)?;
            }
            if s.rpi_ask > 0 {
                self.check_band(s.market, Side::Ask, s.rpi_ask)?;
            }
        }
        for (side, price) in [
            (Side::Bid, s.bid_top),
            (Side::Bid, s.rpi_bid),
            (Side::Ask, s.ask_top),
            (Side::Ask, s.rpi_ask),
        ] {
            if price > 0 {
                self.check_pool_quote(account, s.market, side, price, true)?;
            }
        }
        self.check_margin(account, crate::margin::Change::Ladder(spec))?;
        self.check_through_mark(account, s.market, &ladder_quotes(s))?;
        let me = Some(account);
        let ask_lit = self.best_quote(s.market, Side::Ask, false, me);
        let bid_lit = self.best_quote(s.market, Side::Bid, false, me);
        let ask_rpi = self.best_quote(s.market, Side::Ask, true, me);
        let bid_rpi = self.best_quote(s.market, Side::Bid, true, me);
        let crossing = (s.bid_top > 0 && crosses(Side::Bid, s.bid_top, ask_lit))
            || (s.ask_top > 0 && crosses(Side::Ask, s.ask_top, bid_lit))
            || (s.rpi_bid > 0 && (crosses(Side::Bid, s.rpi_bid, ask_lit) || crosses(Side::Bid, s.rpi_bid, ask_rpi)))
            || (s.rpi_ask > 0 && (crosses(Side::Ask, s.rpi_ask, bid_lit) || crosses(Side::Ask, s.rpi_ask, bid_rpi)));
        if crossing {
            return Err(RejectReason::PostOnlyWouldCross);
        }
        let max_ladders = self.store.globals().params.max_ladders_per_market as usize;
        let mut evict = None;
        let v3 = self.v3();

        let (low, high) = self.band(s.market).unwrap_or((1, Price::MAX));
        {
            let m = self.store.market(s.market).expect("checked");
            let replaces = m.ladders.iter().any(|l| l.account == account && l.spec.slot == s.slot);
            if v1 && !replaces {
                let protocol = is_nlpv_account(account);
                if !protocol && m.ladders.iter().any(|l| l.account == account) {
                    return Err(RejectReason::TooManyLadders);
                }
                if m.ladders.len() >= max_ladders && v3 {
                    let fresh = LadderState {
                        id,
                        account,
                        spec: *s,
                        priority: 0,
                        bid_filled: 0,
                        ask_filled: 0,
                        rpi_bid_left: if s.rpi_bid > 0 { s.rpi_size } else { 0 },
                        rpi_ask_left: if s.rpi_ask > 0 { s.rpi_size } else { 0 },
                    };
                    let mine = fresh.depth_within(low, high);
                    let thinnest = m
                        .ladders
                        .iter()
                        .filter(|l| !is_nlpv_account(l.account))
                        .map(|l| {
                            (
                                l.depth_within(low, high),
                                std::cmp::Reverse(l.priority),
                                l.id,
                                l.account,
                            )
                        })
                        .min();
                    match thinnest {
                        Some((d, _, id, owner)) if protocol || mine > d => evict = Some((owner, id)),
                        _ => return Err(RejectReason::TooManyLadders),
                    }
                } else if m.ladders.len() >= max_ladders {
                    let mark = m.mark;
                    let farthest = m
                        .ladders
                        .iter()
                        .filter(|l| !is_nlpv_account(l.account))
                        .map(|l| (l.distance(mark), l.priority, l.id, l.account))
                        .max();
                    match farthest {
                        Some((d, _, id, owner)) if protocol || (mark > 0 && spec_distance(s, mark) < d) => {
                            evict = Some((owner, id))
                        }
                        _ => return Err(RejectReason::TooManyLadders),
                    }
                }
            } else if !replaces && m.ladders.len() >= max_ladders {
                return Err(RejectReason::TooManyLadders);
            }
        }
        if let Some((owner, ladder_id)) = evict {
            self.evict_ladder(owner, s.market, ladder_id);
        }
        let priority = {
            let g = self.store.globals_mut();
            g.priority += 1;
            g.priority
        };
        let state = LadderState {
            id,
            account,
            spec: *s,
            priority,
            bid_filled: 0,
            ask_filled: 0,
            rpi_bid_left: if s.rpi_bid > 0 { s.rpi_size } else { 0 },
            rpi_ask_left: if s.rpi_ask > 0 { s.rpi_size } else { 0 },
        };
        let m = self.store.market_mut(s.market).expect("checked");
        let replaced = match m
            .ladders
            .iter_mut()
            .find(|l| l.account == account && l.spec.slot == s.slot)
        {
            Some(l) => std::mem::replace(l, state).id,
            None => {
                m.ladders.push(state);
                0
            }
        };
        if let Some(act) = self.store.activity_mut(account)
            && !act.ladder_markets.contains(&s.market)
        {
            act.ladder_markets.push(s.market);
        }
        self.emit(Event::LadderSet {
            account,
            market: s.market,
            ladder_id: id,
            priority,
            replaced,
        });
        Ok(())
    }

    pub(crate) fn clear_ladder(&mut self, account: AccountId, market: MarketId, reason: CancelReason) {
        let mut removed = Vec::new();
        if let Some(m) = self.store.market_mut(market) {
            while let Some(i) = m.ladders.iter().position(|l| l.account == account) {
                removed.push(m.ladders.remove(i));
            }
        }
        if let Some(act) = self.store.activity_mut(account) {
            act.ladder_markets.retain(|x| *x != market);
        }
        for l in removed {
            self.emit(Event::LadderCleared {
                account,
                market,
                ladder_id: l.id,
                reason,
            });
        }
    }

    fn evict_ladder(&mut self, account: AccountId, market: MarketId, ladder_id: OrderId) {
        let mut others = false;
        if let Some(m) = self.store.market_mut(market) {
            m.ladders.retain(|l| l.id != ladder_id);
            others = m.ladders.iter().any(|l| l.account == account);
        }
        if !others && let Some(act) = self.store.activity_mut(account) {
            act.ladder_markets.retain(|x| *x != market);
        }
        self.emit(Event::LadderCleared {
            account,
            market,
            ladder_id,
            reason: CancelReason::Evicted,
        });
    }

    pub(crate) fn clear_ladders(&mut self, account: AccountId, market: Option<MarketId>, reason: CancelReason) {
        let markets: Vec<MarketId> = self
            .store
            .activity(account)
            .map(|a: &Activity| {
                a.ladder_markets
                    .iter()
                    .copied()
                    .filter(|m| market.is_none_or(|x| x == *m))
                    .collect()
            })
            .unwrap_or_default();
        for m in markets {
            self.clear_ladder(account, m, reason);
        }
    }
}

fn ladder_quotes(s: &LadderSpec) -> Vec<(Side, Price, Qty)> {
    let mut out = Vec::with_capacity(2 * s.levels as usize + 2);
    for i in 0..s.levels as u64 {
        if s.bid_top > 0 && s.bid_top > i * s.step {
            out.push((Side::Bid, s.bid_top - i * s.step, s.size));
        }
        if s.ask_top > 0 {
            out.push((Side::Ask, s.ask_top.saturating_add(i * s.step), s.size));
        }
    }
    if s.rpi_bid > 0 {
        out.push((Side::Bid, s.rpi_bid, s.rpi_size));
    }
    if s.rpi_ask > 0 {
        out.push((Side::Ask, s.rpi_ask, s.rpi_size));
    }
    out
}
