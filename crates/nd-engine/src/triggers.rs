use nd_types::*;

use crate::records::{PHASE_TRIGGERED, ParkedTaker, SchedKey, Scheduled, TriggerState};
use crate::store::Store;
use crate::{Engine, SigPolicy};

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub(crate) fn resolve_order(
        &mut self,
        account: AccountId,
        o: &NewOrder,
        system: bool,
    ) -> Result<NewOrder, RejectReason> {
        let mut o = o.clone();
        let taker_only = matches!(o.tif, TimeInForce::Ioc | TimeInForce::Fok);
        if o.kind == OrderKind::Market {
            if !taker_only || o.price == 0 || o.price > 10_000 {
                return Err(RejectReason::InvalidMarketOrder);
            }
            let max_price = self
                .store
                .market(o.market)
                .ok_or(RejectReason::UnknownMarket)?
                .config
                .max_price;
            if self.is_stale(o.market) && !(system && self.v3()) {
                return Err(RejectReason::MarketStale);
            }
            let mark = self.mark(o.market).ok_or(RejectReason::MarketStale)?;
            let slip = (mark as u128 * o.price as u128 / 10_000) as Price;
            let (low, high) = self.band(o.market).unwrap_or((1, max_price));
            o.price = match o.side {
                Side::Bid => mark.saturating_add(slip).min(max_price).min(high),
                Side::Ask => mark.saturating_sub(slip).max(1).max(low),
            };
            o.kind = OrderKind::Limit;
        }
        if o.reduce_only {
            if !taker_only || o.kind == OrderKind::Rpi {
                return Err(RejectReason::InvalidReduceOnly);
            }
            let pos = self.store.ledger(account).map_or(0, |l| l.position(o.market));
            let room = match o.side {
                Side::Bid => (-(pos as i128)).max(0),
                Side::Ask => (pos as i128).max(0),
            } as u64;
            if room == 0 {
                return Err(RejectReason::ReduceOnlyWouldIncrease);
            }
            o.qty = o.qty.min(room);
        }
        Ok(o)
    }

    pub(crate) fn band(&mut self, market: MarketId) -> Option<(Price, Price)> {
        let open = self.market_open(market);
        let m = self.store.market(market)?;
        if m.mark == 0 {
            return None;
        }
        let bps = if open {
            m.config.price_band_bps
        } else {
            m.config.offhours.price_band_bps
        };
        let w = (m.mark as u128 * bps as u128 / 10_000) as Price;
        Some((m.mark.saturating_sub(w).max(1), m.mark.saturating_add(w)))
    }

    pub(crate) fn check_band(&mut self, market: MarketId, side: Side, price: Price) -> Result<(), RejectReason> {
        match (self.band(market), side) {
            (Some((_, high)), Side::Bid) if price > high => Err(RejectReason::OutsidePriceBand),
            (Some((low, _)), Side::Ask) if price < low => Err(RejectReason::OutsidePriceBand),
            _ => Ok(()),
        }
    }

    pub(crate) fn place_trigger(
        &mut self,
        account: AccountId,
        id: OrderId,
        o: &NewOrder,
        trigger_price: Price,
        above: bool,
        class: OrderClass,
    ) -> Result<(), RejectReason> {
        let (max_price, max_qty, min_qty) = {
            let c = &self.store.market(o.market).ok_or(RejectReason::UnknownMarket)?.config;
            (c.max_price, c.max_qty, c.min_qty)
        };
        let (per_account, per_market) = {
            let p = &self.store.globals().params;
            (p.max_triggers_per_account as usize, p.max_triggers_per_market as usize)
        };
        if trigger_price == 0 || trigger_price > max_price || o.qty < min_qty || o.qty > max_qty {
            return Err(RejectReason::OutOfRange);
        }
        if o.tif == TimeInForce::PostOnly || o.kind == OrderKind::Rpi {
            return Err(RejectReason::InvalidTrigger);
        }
        self.not_liquidating(account)?;
        let v1 = self.v1();
        let v2 = self.v2();
        let m = self.store.market(o.market).ok_or(RejectReason::UnknownMarket)?;
        let mine = m.triggers.iter().filter(|t| t.account == account).count();
        if mine >= per_account {
            return Err(RejectReason::TooManyTriggers);
        }
        let mut evict = None;
        if m.triggers.len() >= per_market {
            let mark = m.mark;
            let far = if v2 {
                let mut held: std::collections::BTreeMap<AccountId, usize> = Default::default();
                for t in &m.triggers {
                    *held.entry(t.account).or_default() += 1;
                }
                m.triggers
                    .iter()
                    .filter(|t| held[&t.account] > mine + 1)
                    .max_by_key(|t| (t.trigger_price.abs_diff(mark), t.id))
                    .map(|t| (t.account, t.id))
            } else {
                m.triggers
                    .iter()
                    .filter(|t| t.account != account)
                    .max_by_key(|t| (t.trigger_price.abs_diff(mark), t.id))
                    .filter(|t| v1 && mark > 0 && trigger_price.abs_diff(mark) < t.trigger_price.abs_diff(mark))
                    .map(|t| (t.account, t.id))
            };
            match far {
                Some(victim) => evict = Some(victim),
                None => return Err(RejectReason::TooManyTriggers),
            }
        }
        if v1 {
            if o.reduce_only {
                let pos = self.store.ledger(account).map_or(0, |l| l.position(o.market));
                let room = match o.side {
                    Side::Bid => (-(pos as i128)).max(0),
                    Side::Ask => (pos as i128).max(0),
                } as u64;
                if room < o.qty {
                    return Err(RejectReason::ReduceOnlyWouldIncrease);
                }
            } else {
                self.check_margin(
                    account,
                    crate::margin::Change::Order {
                        market: o.market,
                        side: o.side,
                        qty: o.qty,
                    },
                )?;
            }
        }
        if let Some((a, id)) = evict {
            self.cancel_trigger(a, o.market, id)?;
        }
        let m = self.store.market_mut(o.market).ok_or(RejectReason::UnknownMarket)?;
        m.triggers.push(TriggerState {
            id,
            account,
            order: o.clone(),
            trigger_price,
            above,
            class,
        });
        if v1 {
            self.sync_trigger_market(account, o.market);
        }
        self.emit(Event::TriggerPlaced {
            order_id: id,
            account,
            market: o.market,
            trigger_price,
            above,
        });
        Ok(())
    }

    pub(crate) fn cancel_trigger(
        &mut self,
        account: AccountId,
        market: MarketId,
        id: OrderId,
    ) -> Result<(), RejectReason> {
        let m = self.store.market_mut(market).ok_or(RejectReason::UnknownMarket)?;
        let i = m
            .triggers
            .iter()
            .position(|t| t.id == id && t.account == account)
            .ok_or(RejectReason::UnknownOrder)?;
        m.triggers.remove(i);
        self.emit(Event::TriggerCancelled {
            order_id: id,
            account,
            market,
        });
        if self.v1() {
            self.sync_trigger_market(account, market);
        }
        Ok(())
    }

    pub(crate) fn trigger_markets(&mut self, account: AccountId) -> Vec<MarketId> {
        self.ext_get(crate::EXT_TRIGGER_MARKETS | account as u16)
            .unwrap_or_default()
    }

    pub(crate) fn sync_trigger_market(&mut self, account: AccountId, market: MarketId) {
        let has = self
            .store
            .market(market)
            .is_some_and(|m| m.triggers.iter().any(|t| t.account == account));
        let mut list = self.trigger_markets(account);
        if has == list.contains(&market) {
            return;
        }
        if has {
            let i = list.binary_search(&market).unwrap_or_else(|i| i);
            list.insert(i, market);
        } else {
            list.retain(|m| *m != market);
        }
        self.ext_put(crate::EXT_TRIGGER_MARKETS | account as u16, &list);
    }

    pub(crate) fn rebuild_trigger_markets(&mut self) {
        let markets = self.store.globals().markets.clone();
        let mut pairs: Vec<(AccountId, MarketId)> = Vec::new();
        for m in markets {
            if let Some(mk) = self.store.market(m) {
                pairs.extend(mk.triggers.iter().map(|t| (t.account, m)));
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        for (a, m) in pairs {
            self.sync_trigger_market(a, m);
        }
    }

    pub(crate) fn cancel_triggers(&mut self, account: AccountId, market: Option<MarketId>) {
        for m in self.trigger_markets(account) {
            if market.is_some_and(|x| x != m) {
                continue;
            }
            self.drop_triggers(account, m, |t| !t.order.reduce_only);
        }
    }

    fn drop_triggers(&mut self, account: AccountId, market: MarketId, pick: impl Fn(&TriggerState) -> bool) {
        let ids: Vec<OrderId> = self
            .store
            .market(market)
            .map(|mk| {
                mk.triggers
                    .iter()
                    .filter(|t| t.account == account && pick(t))
                    .map(|t| t.id)
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            let _ = self.cancel_trigger(account, market, id);
        }
    }

    pub(crate) fn drop_stale_reduce_only(&mut self, account: AccountId, market: MarketId, size: i64) {
        if !self.trigger_markets(account).contains(&market) {
            return;
        }
        self.drop_triggers(account, market, |t| {
            t.order.reduce_only
                && match t.order.side {
                    Side::Bid => size >= 0,
                    Side::Ask => size <= 0,
                }
        });
    }

    pub(crate) fn fire_triggers(&mut self, market: MarketId, mark: Price) {
        let v1 = self.v1();
        let cap = self.store.globals().params.max_triggers_fired as usize;
        let Some(m) = self.store.market_mut(market) else { return };
        let mut fired = Vec::new();
        let mut i = 0;
        while i < m.triggers.len() && fired.len() < cap {
            let t = &m.triggers[i];
            if (t.above && mark >= t.trigger_price) || (!t.above && mark <= t.trigger_price) {
                fired.push(m.triggers.remove(i));
            } else {
                i += 1;
            }
        }
        let (std_delay, retail_delay) = (m.config.standard_delay_ms as Tick, m.config.retail_delay_ms as Tick);
        for t in fired {
            let due = self.now
                + match t.class {
                    OrderClass::Standard => std_delay,
                    OrderClass::Retail => retail_delay,
                };
            let (seq, ai) = crate::split_order_id(t.id);

            let id = if v1 {
                self.fired += 1;
                crate::FIRED_V1_FLAG | (self.seq << crate::FIRED_SEQ_SHIFT) | self.fired
            } else {
                t.id
            };
            if v1 {
                self.sync_trigger_market(t.account, market);
            }
            self.store.sched_put(
                SchedKey {
                    due,
                    phase: PHASE_TRIGGERED,
                    id,
                },
                Scheduled::Parked(ParkedTaker {
                    seq,
                    account: t.account,
                    class: t.class,
                    orders: vec![(ai, t.order)],
                }),
            );
            self.emit(Event::TriggerFired {
                order_id: t.id,
                account: t.account,
                market,
                mark,
                effective_tick: due,
            });
        }
    }
}
