use std::collections::{BTreeMap, BTreeSet};

use nd_types::*;

use crate::records::*;
use crate::store::Store;
use crate::window::BucketWindow;
use crate::{Engine, Res, SigPolicy};

#[derive(Default)]
struct Plan {
    steps: Vec<Step>,
    filled: Qty,
    stp_cancel_taker: bool,
    fill_limited: bool,
    oi_limited: bool,
    margin_limited: bool,
    band_stopped: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Taker {
    User,

    System,

    Liquidation,
}

#[derive(Clone, Copy)]
enum Maker {
    Book(BookKey),
    Ladder { id: OrderId, rpi: bool },
}

enum Step {
    Fill {
        maker: Maker,
        account: AccountId,
        price: Price,
        qty: Qty,
    },
    StpCancelMaker {
        key: BookKey,
    },
    StpClearLadder {
        account: AccountId,
    },

    MakerCancel {
        key: BookKey,
    },

    MakerClearLadder {
        account: AccountId,
    },
}

#[derive(Clone, Copy)]
struct Quote {
    rank: (u64, u64),
    price: Price,
    avail: Qty,
    account: AccountId,
    src: QuoteSrc,
}

#[derive(Clone, Copy)]
enum QuoteSrc {
    Book(BookKey),
    Ladder(usize),
}

fn price_key(side: Side, price: Price) -> u64 {
    match side {
        Side::Ask => price,
        Side::Bid => u64::MAX - price,
    }
}

fn better(a: Option<Quote>, b: Option<Quote>) -> Option<Quote> {
    match (a, b) {
        (Some(x), Some(y)) => Some(if y.rank < x.rank { y } else { x }),
        (x, None) => x,
        (None, y) => y,
    }
}

struct MarketRules {
    rpi_min_improvement: u64,
    max_fills: u16,
    qptl: u64,
    v1: bool,
    v3: bool,

    sys_band: Option<(Price, Price)>,
}

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub(crate) fn place(
        &mut self,
        account: AccountId,
        id: OrderId,
        o: &NewOrder,
        class: OrderClass,
        may_rest: bool,
        taker: Taker,
    ) -> Res {
        if !o.reduce_only {
            self.not_liquidating(account)?;
        }
        let mut resolved = self.resolve_order(account, o, taker == Taker::System)?;
        if taker != Taker::User
            && self.v3()
            && let Some((low, high)) = self.band(resolved.market)
        {
            resolved.price = match resolved.side {
                Side::Bid => resolved.price.min(high),
                Side::Ask => resolved.price.max(low),
            };
        }
        let o = &resolved;
        self.check_band(o.market, o.side, o.price)?;
        self.check_pool_quote(account, o.market, o.side, o.price, o.tif == TimeInForce::PostOnly)?;
        let (min_qty, max_qty, max_price, rpi_min_improvement, qptl) = {
            let m = self.store.market(o.market).ok_or(RejectReason::UnknownMarket)?;
            let c = &m.config;
            (
                c.min_qty,
                c.max_qty,
                c.max_price,
                c.rpi_min_improvement_ticks,
                c.quote_per_tick_lot,
            )
        };
        if o.qty == 0 {
            return Err(RejectReason::ZeroQty);
        }
        if o.price == 0 {
            return Err(RejectReason::ZeroPrice);
        }
        if o.qty < min_qty || o.qty > max_qty || o.price > max_price {
            return Err(RejectReason::OutOfRange);
        }
        let is_rpi = o.kind == OrderKind::Rpi;
        if is_rpi && o.tif != TimeInForce::PostOnly {
            return Err(RejectReason::RpiMustBePostOnly);
        }
        let (max_open, max_fills) = {
            let p = &self.store.globals().params;
            (p.max_open_orders, p.max_fills_per_taker)
        };
        let can_rest = matches!(o.tif, TimeInForce::Gtc | TimeInForce::PostOnly);
        {
            let now = self.now;
            let act = self.store.activity(account).ok_or(RejectReason::UnknownAccount)?;
            if o.client_id != 0 && act.open_orders.iter().any(|x| x.client_id == o.client_id) {
                return Err(RejectReason::DuplicateClientId);
            }
            if can_rest && act.open_orders.len() >= max_open as usize {
                return Err(RejectReason::TooManyOpenOrders);
            }
            if can_rest && act.mmp(o.market).is_some_and(|m| now < m.frozen_until) {
                return Err(RejectReason::MmpFrozen);
            }
        }
        self.check_margin(
            account,
            crate::margin::Change::Order {
                market: o.market,
                side: o.side,
                qty: o.qty,
            },
        )?;
        if can_rest {
            self.check_through_mark(account, o.market, &[(o.side, o.price, o.qty)])?;
        }

        let accepted = Event::OrderAccepted {
            order_id: id,
            account,
            market: o.market,
            side: o.side,
            price: o.price,
            qty: o.qty,
            tif: o.tif,
            kind: o.kind,
            client_id: o.client_id,
            class,
        };

        if o.tif == TimeInForce::PostOnly {
            self.emit(accepted);
            if self.post_only_crosses(o.market, o.side, o.price, is_rpi) {
                self.emit_cancel(id, account, o.market, o.qty, CancelReason::PostOnlyWouldCross);
            } else {
                self.rest(id, account, o, o.qty);
            }
            return Ok(());
        }

        let v1 = self.v1();
        let sys_band = match (v1, taker) {
            (false, _) | (true, Taker::User) => None,
            (true, _) => Some(self.sys_band(o.market)),
        };
        let rules = MarketRules {
            rpi_min_improvement,
            max_fills,
            qptl,
            v1,
            v3: self.v3(),
            sys_band,
        };
        let mut guard = if v1 && taker != Taker::Liquidation {
            let rests = o.tif == TimeInForce::Gtc && may_rest;
            self.fill_guard(account, o.market, o.side, o.qty, rests)
        } else {
            None
        };
        let plan = self.plan_taker(account, o, class == OrderClass::Retail, &rules, &mut guard);
        if plan.oi_limited && plan.filled == 0 && o.tif != TimeInForce::Fok {
            return Err(RejectReason::OpenInterestCap);
        }
        self.emit(accepted);
        if o.tif == TimeInForce::Fok && plan.filled < o.qty {
            self.emit_cancel(id, account, o.market, o.qty, CancelReason::FokUnfilled);
            return Ok(());
        }
        let mut touched = vec![account];
        for step in &plan.steps {
            match *step {
                Step::StpCancelMaker { key } => self.cancel_key(key, CancelReason::SelfTradePrevention),
                Step::StpClearLadder { account } => {
                    self.clear_ladder(account, o.market, CancelReason::SelfTradePrevention)
                }
                Step::MakerCancel { key } => self.cancel_key(key, CancelReason::MakerMargin),
                Step::MakerClearLadder { account } => self.clear_ladder(account, o.market, CancelReason::MakerMargin),
                Step::Fill {
                    maker: Maker::Book(key),
                    account: maker,
                    qty,
                    ..
                } => {
                    self.fill(id, account, o.side, key, qty);
                    touched.push(maker);
                }
                Step::Fill {
                    maker: Maker::Ladder { id: lid, rpi },
                    account: maker,
                    price,
                    qty,
                } => {
                    self.fill_ladder(id, account, o.side, o.market, lid, rpi, price, qty);
                    touched.push(maker);
                }
            }
        }

        let remaining = o.qty - plan.filled;
        if remaining > 0 {
            if plan.stp_cancel_taker {
                self.emit_cancel(id, account, o.market, remaining, CancelReason::SelfTradePrevention);
            } else if plan.fill_limited {
                self.emit_cancel(id, account, o.market, remaining, CancelReason::FillLimit);
            } else if plan.band_stopped {
                self.emit_cancel(id, account, o.market, remaining, CancelReason::IocRemainder);
            } else if plan.margin_limited || plan.oi_limited {
                self.emit_cancel(id, account, o.market, remaining, CancelReason::MarginLimit);
            } else if o.tif == TimeInForce::Gtc && !may_rest {
                self.emit_cancel(id, account, o.market, remaining, CancelReason::MassCancel);
            } else if o.tif == TimeInForce::Gtc {
                self.rest(id, account, o, remaining);
            } else {
                self.emit_cancel(id, account, o.market, remaining, CancelReason::IocRemainder);
            }
        }
        if v1 {
            touched.sort_unstable();
            touched.dedup();
            for a in touched {
                self.socialize_flat(a);
            }
        }
        Ok(())
    }

    fn sys_band(&mut self, market: MarketId) -> (Price, Price) {
        let mark = self.store.market(market).map_or(0, |m| m.mark);
        if mark == 0 {
            return (1, 0);
        }
        let w = (mark as u128 * crate::SYS_FILL_BAND_BPS as u128 / 10_000) as Price;
        (mark - w, mark.saturating_add(w))
    }

    fn stp_party(&mut self, a: AccountId) -> (bool, Address) {
        if let Some(v) = self.vault_of_account(a)
            && v != NLPV_VAULT_ID
            && let Some(op) = self.store.vault(v).map(|v| v.operator)
            && let Some(owner) = self.store.ledger(op).map(|l| l.owner)
        {
            return (true, owner);
        }
        (false, self.store.ledger(a).map_or([0; 20], |l| l.owner))
    }

    pub(crate) fn not_liquidating(&mut self, account: AccountId) -> Res {
        match self.store.activity(account) {
            Some(a) if a.liquidating => Err(RejectReason::Liquidating),
            _ => Ok(()),
        }
    }

    fn post_only_crosses(&mut self, market: MarketId, side: Side, price: Price, rpi: bool) -> bool {
        let opp = side.opposite();
        crate::ladder::crosses(side, price, self.best_quote(market, opp, false, None))
            || (rpi && crate::ladder::crosses(side, price, self.best_quote(market, opp, true, None)))
    }

    fn best_candidate(
        &mut self,
        cursor: &mut Option<(BookKey, RestingOrder)>,
        ladders: &[LadderState],
        maker_side: Side,
        rpi: bool,
        tripped: &BTreeSet<AccountId>,
    ) -> Option<Quote> {
        while let Some((k, ro)) = *cursor
            && tripped.contains(&ro.account)
        {
            *cursor = self.store.book_next(&k);
        }
        let book = cursor.map(|(k, ro)| Quote {
            rank: (k.price_key, k.priority),
            price: k.price(),
            avail: ro.remaining,
            account: ro.account,
            src: QuoteSrc::Book(k),
        });
        let ladder = ladders
            .iter()
            .enumerate()
            .filter(|(_, l)| !tripped.contains(&l.account))
            .filter_map(|(i, l)| {
                l.top(maker_side, rpi).map(|(price, avail)| Quote {
                    rank: (price_key(maker_side, price), l.priority),
                    price,
                    avail,
                    account: l.account,
                    src: QuoteSrc::Ladder(i),
                })
            })
            .min_by_key(|q| q.rank);
        better(book, ladder)
    }

    fn plan_taker(
        &mut self,
        account: AccountId,
        o: &NewOrder,
        retail: bool,
        rules: &MarketRules,
        guard: &mut Option<crate::margin::FillGuard>,
    ) -> Plan {
        let maker_side = o.side.opposite();
        let within_limit = |p: Price| match o.side {
            Side::Bid => p <= o.price,
            Side::Ask => p >= o.price,
        };
        let party = if rules.v1 { Some(self.stp_party(account)) } else { None };
        let mut lit = self.store.book_first(o.market, BookSide::of(maker_side, false));
        let mut rpi = if retail {
            self.store.book_first(o.market, BookSide::of(maker_side, true))
        } else {
            None
        };
        let mut ladders: Vec<LadderState> = self
            .store
            .market(o.market)
            .map(|m| m.ladders.clone())
            .unwrap_or_default();
        let mut tripped: BTreeSet<AccountId> = BTreeSet::new();
        let mut usage: BTreeMap<AccountId, crate::window::WindowTotals> = BTreeMap::new();
        let mark = self.store.market(o.market).map_or(0, |m| m.mark);

        let mut maker_room: BTreeMap<AccountId, Option<i128>> = BTreeMap::new();
        let v5 = self.v5();
        let mut isolated_guards = BTreeMap::new();
        let (cap, mut oi) = self
            .store
            .market(o.market)
            .map_or((0, 0), |m| (m.config.max_open_interest, m.open_interest));
        let mut made = BTreeMap::<AccountId, u64>::new();
        let closing = |size: i64, side: Side| match side {
            Side::Ask => size.max(0) as u64,
            Side::Bid => size.min(0).unsigned_abs(),
        };
        let taker_close = if v5 && cap > 0 {
            closing(self.store.ledger(account).map_or(0, |l| l.position(o.market)), o.side)
        } else {
            0
        };
        let mut pool_restricted = None;
        let mut plan = Plan::default();
        let mut remaining = o.qty;
        let mut fills: u16 = 0;

        while remaining > 0 {
            let best_lit = self.best_candidate(&mut lit, &ladders, maker_side, false, &tripped);
            let best_rpi = if retail {
                self.best_candidate(&mut rpi, &ladders, maker_side, true, &tripped)
            } else {
                None
            };
            let (q, is_rpi) = match (best_lit, best_rpi) {
                (None, None) => break,
                (Some(l), None) => (l, false),
                (None, Some(r)) => (r, true),
                (Some(l), Some(r)) => {
                    if rpi_wins(o.side, l.price, r.price, rules.rpi_min_improvement)
                        || (rules.v1 && !within_limit(l.price) && within_limit(r.price))
                    {
                        (r, true)
                    } else {
                        (l, false)
                    }
                }
            };
            if !within_limit(q.price) {
                break;
            }
            if let Some((low, high)) = rules.sys_band
                && (q.price < low || q.price > high)
            {
                plan.band_stopped = true;
                break;
            }

            let self_trade = match party {
                None => q.account == account,
                Some((vault, owner)) => {
                    q.account == account || {
                        let (mv, mo) = self.stp_party(q.account);
                        (vault || mv) && mo == owner
                    }
                }
            };
            if self_trade {
                let step = match q.src {
                    QuoteSrc::Book(key) => {
                        let cursor = if is_rpi { &mut rpi } else { &mut lit };
                        *cursor = self.store.book_next(&key);
                        Step::StpCancelMaker { key }
                    }
                    QuoteSrc::Ladder(i) => {
                        ladders.remove(i);
                        Step::StpClearLadder { account: q.account }
                    }
                };
                match o.stp {
                    StpMode::CancelMaker => {
                        plan.steps.push(step);
                        continue;
                    }
                    StpMode::CancelTaker => {
                        plan.stp_cancel_taker = true;
                        break;
                    }
                    StpMode::CancelBoth => {
                        plan.steps.push(step);
                        plan.stp_cancel_taker = true;
                        break;
                    }
                }
            }
            if fills >= rules.max_fills {
                plan.fill_limited = true;
                break;
            }

            let mut qty = remaining.min(q.avail);

            let maker_gain = match o.side {
                Side::Bid => q.price as i128 - mark as i128,
                Side::Ask => mark as i128 - q.price as i128,
            } * rules.qptl as i128;
            let prior = made.get(&q.account).copied().unwrap_or(0);
            let pool = is_nlpv_account(q.account);
            let maker_close = if v5 && (cap > 0 || pool) {
                closing(
                    self.store.ledger(q.account).map_or(0, |l| l.position(o.market)),
                    maker_side,
                )
                .saturating_sub(prior)
            } else {
                0
            };
            let isolated = if v5 && !pool && self.store.activity(q.account).is_some_and(|a| a.isolated(o.market)) {
                isolated_guards
                    .entry(q.account)
                    .or_insert_with(|| {
                        let mut projection = self.fill_guard(q.account, o.market, maker_side, 0, false)?;
                        projection.maker = true;
                        Some(projection)
                    })
                    .as_mut()
            } else {
                None
            };
            let room = if rules.v3 && mark > 0 && isolated.is_none() {
                match maker_room.get(&q.account) {
                    Some(r) => *r,
                    None => {
                        let r = self.maker_equity(q.account, o.market);
                        maker_room.insert(q.account, r);
                        r
                    }
                }
            } else {
                None
            };
            let mut maker_short = false;
            if let Some(room) = room
                && maker_gain < 0
            {
                let afford = (room.max(0) / -maker_gain).min(u64::MAX as i128) as u64;
                if afford < qty {
                    qty = afford;
                    maker_short = true;
                }
            }
            if v5 && pool {
                let restricted = *pool_restricted.get_or_insert_with(|| {
                    self.store.vault(NLPV_VAULT_ID).is_some_and(|v| v.unwind) || self.pool_caps().2
                });
                if (restricted || q.account == NLPV_LIQUIDATOR_ACCOUNT) && qty > maker_close {
                    qty = maker_close;
                    maker_short = true;
                }
            }
            if let Some(g) = isolated.as_ref()
                && !g.allows(qty, q.price)
            {
                let (mut lo, mut hi) = (0, qty);
                while hi - lo > 1 {
                    let mid = lo + (hi - lo) / 2;
                    if g.allows(mid, q.price) {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                qty = lo;
                maker_short = true;
            }
            if maker_short && qty == 0 {
                let step = match q.src {
                    QuoteSrc::Book(key) => {
                        let cursor = if is_rpi { &mut rpi } else { &mut lit };
                        *cursor = self.store.book_next(&key);
                        Step::MakerCancel { key }
                    }
                    QuoteSrc::Ladder(i) => {
                        ladders.remove(i);
                        if v5 {
                            ladders.retain(|l| l.account != q.account);
                        }
                        Step::MakerClearLadder { account: q.account }
                    }
                };
                plan.steps.push(step);
                continue;
            }

            let closes = taker_close.saturating_sub(plan.filled);
            if v5 && cap > 0 {
                let room = cap
                    .saturating_sub(oi)
                    .saturating_add(closes)
                    .saturating_add(maker_close);
                if qty > room {
                    plan.oi_limited = true;
                    qty = room;
                    if qty == 0 {
                        break;
                    }
                }
            }
            if let Some(g) = guard.as_mut() {
                if !g.allows(qty, q.price) {
                    let (mut lo, mut hi) = (0, qty);
                    while hi - lo > 1 {
                        let mid = lo + (hi - lo) / 2;
                        if g.allows(mid, q.price) {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                    plan.margin_limited = true;
                    qty = lo;
                    if qty == 0 {
                        break;
                    }
                }
                g.commit(qty, q.price);
            }
            if let Some(g) = isolated {
                g.commit(qty, q.price);
            }
            if v5 {
                if cap > 0 {
                    oi = oi
                        .saturating_add(qty)
                        .saturating_sub(qty.min(closes))
                        .saturating_sub(qty.min(maker_close));
                }
                if pool || cap > 0 {
                    *made.entry(q.account).or_default() += qty;
                }
            }
            let maker = match q.src {
                QuoteSrc::Book(key) => {
                    let cursor = if is_rpi { &mut rpi } else { &mut lit };
                    *cursor = self.store.book_next(&key);
                    Maker::Book(key)
                }
                QuoteSrc::Ladder(i) => {
                    ladders[i].consume(maker_side, is_rpi, qty);
                    Maker::Ladder {
                        id: ladders[i].id,
                        rpi: is_rpi,
                    }
                }
            };
            plan.steps.push(Step::Fill {
                maker,
                account: q.account,
                price: q.price,
                qty,
            });
            if let Some(Some(r)) = maker_room.get_mut(&q.account) {
                *r += qty as i128 * maker_gain;
            }
            if maker_short {
                match q.src {
                    QuoteSrc::Book(key) => plan.steps.push(Step::MakerCancel { key }),
                    QuoteSrc::Ladder(i) => {
                        ladders.remove(i);
                        if v5 {
                            ladders.retain(|l| l.account != q.account);
                        }
                        plan.steps.push(Step::MakerClearLadder { account: q.account });
                    }
                }
            }
            plan.filled += qty;
            remaining -= qty;
            fills += 1;

            let now = self.now;
            if let Some(act) = self.store.activity(q.account)
                && let Some(st) = act.mmp(o.market)
                && let Some(cfg) = st.config
            {
                let u = usage.entry(q.account).or_insert_with(|| st.window.totals_all(now));
                u.qty = u.qty.saturating_add(qty);
                u.count = u.count.saturating_add(1);
                u.notional = u
                    .notional
                    .saturating_add((qty as u128 * q.price as u128 * rules.qptl as u128).min(u64::MAX as u128) as u64);
                u.delta = u
                    .delta
                    .saturating_add(if o.side == Side::Bid { -(qty as i64) } else { qty as i64 });
                if mmp_trips(&cfg, u) {
                    tripped.insert(q.account);
                }
            }
            if plan.margin_limited || plan.oi_limited {
                break;
            }
        }
        plan
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_ladder(
        &mut self,
        taker_order: OrderId,
        taker_account: AccountId,
        taker_side: Side,
        market: MarketId,
        ladder_id: OrderId,
        rpi: bool,
        price: Price,
        qty: Qty,
    ) {
        let maker_side = taker_side.opposite();
        let (maker_account, qptl) = {
            let Some(m) = self.store.market_mut(market) else { return };
            let qptl = m.config.quote_per_tick_lot;
            let Some(l) = m.ladders.iter_mut().find(|l| l.id == ladder_id) else {
                return;
            };
            l.consume(maker_side, rpi, qty);
            (l.account, qptl)
        };
        let q = qty as i64;
        let (taker_delta, maker_delta) = match taker_side {
            Side::Bid => (q, -q),
            Side::Ask => (-q, q),
        };
        self.settle(taker_account, market, taker_delta, price, qptl);
        self.settle(maker_account, market, maker_delta, price, qptl);
        self.emit(Event::Fill {
            market,
            maker_order: ladder_id,
            taker_order,
            maker_account,
            taker_account,
            taker_side,
            price,
            qty,
            rpi,
        });
        self.record_mmp(maker_account, market, qty, price, maker_delta);
    }

    pub fn best_price(&mut self, market: MarketId, side: Side, rpi: bool) -> Option<Price> {
        self.best_quote(market, side, rpi, None)
    }

    pub fn depth(&mut self, market: MarketId, side: Side, rpi: bool, levels: usize) -> Vec<(Price, Qty)> {
        if levels == 0 {
            return Vec::new();
        }
        let mut by_price: BTreeMap<u64, (Price, Qty)> = BTreeMap::new();
        let mut cur = self.store.book_first(market, BookSide::of(side, rpi));
        while let Some((k, o)) = cur {
            let pk = k.price_key;
            if by_price.len() >= levels && by_price.last_key_value().is_some_and(|(&worst, _)| pk > worst) {
                break;
            }
            let e = by_price.entry(pk).or_insert((k.price(), 0));
            e.1 += o.remaining;
            if by_price.len() > levels {
                by_price.pop_last();
            }
            cur = self.store.book_next(&k);
        }
        if let Some(m) = self.store.market(market) {
            for l in &m.ladders {
                l.for_each_level(side, rpi, |p, q| {
                    let pk = price_key(side, p);
                    if by_price.len() >= levels && by_price.last_key_value().is_some_and(|(&worst, _)| pk > worst) {
                        return false;
                    }
                    let e = by_price.entry(pk).or_insert((p, 0));
                    e.1 += q;
                    if by_price.len() > levels {
                        by_price.pop_last();
                    }
                    true
                });
            }
        }
        by_price.into_values().take(levels).collect()
    }

    fn fill(&mut self, taker_order: OrderId, taker_account: AccountId, taker_side: Side, key: BookKey, qty: Qty) {
        let Some(mut maker) = self.store.book_get(&key) else {
            return;
        };
        maker.remaining -= qty;
        if maker.remaining == 0 {
            self.store.book_remove(&key);
            self.forget_open(maker.account, maker.id);
        } else {
            self.store.book_put(key, maker);
        }
        let market = key.market;
        let price = key.price();
        let qptl = self.store.market(market).map_or(1, |m| m.config.quote_per_tick_lot);
        let q = qty as i64;
        let (taker_delta, maker_delta) = match taker_side {
            Side::Bid => (q, -q),
            Side::Ask => (-q, q),
        };
        self.settle(taker_account, market, taker_delta, price, qptl);
        self.settle(maker.account, market, maker_delta, price, qptl);
        self.emit(Event::Fill {
            market,
            maker_order: maker.id,
            taker_order,
            maker_account: maker.account,
            taker_account,
            taker_side,
            price,
            qty,
            rpi: key.book.is_rpi(),
        });
        self.record_mmp(maker.account, market, qty, price, maker_delta);
    }

    pub(crate) fn settle(&mut self, account: AccountId, market: MarketId, delta: i64, price: Price, qptl: u64) {
        let isolated = self.store.activity(account).is_some_and(|a| a.isolated(market));
        let (collateral_before, size_before, entry_before) = self.store.ledger(account).map_or((0, 0, 0), |l| {
            let (s, e) = l
                .positions
                .iter()
                .find(|p| p.market == market)
                .map_or((0, 0), |p| (p.size, p.entry_notional));
            (l.collateral, s, e)
        });
        self.settle_funding(account, market);
        let index = self.store.market(market).map_or(0, |m| m.funding_index);
        let Some(l) = self.store.ledger_mut(account) else {
            return;
        };
        let before = l.position(market).max(0);
        let realized = crate::ledger::apply_fill(l, market, delta, price, qptl, index);
        let (size_after, entry_after) = l
            .positions
            .iter()
            .find(|p| p.market == market)
            .map_or((0, 0), |p| (p.size, p.entry_notional));
        let after = size_after.max(0);
        crate::ledger::credit(l, realized);
        if let Some(m) = self.store.market_mut(market) {
            m.open_interest = (m.open_interest as i128 + after as i128 - before as i128).max(0) as u64;
        }
        self.adl_sync(account, market, size_before, entry_before, size_after, entry_after);
        if isolated {
            self.after_isolated_fill(account, market, collateral_before, size_before, price, qptl);
        }
        if size_after.signum() != size_before.signum() && self.v1() {
            self.drop_stale_reduce_only(account, market, size_after);
        }
    }

    fn rest(&mut self, id: OrderId, account: AccountId, o: &NewOrder, remaining: Qty) {
        let priority = {
            let g = self.store.globals_mut();
            g.priority += 1;
            g.priority
        };
        let key = BookKey::new(
            o.market,
            BookSide::of(o.side, o.kind == OrderKind::Rpi),
            o.price,
            priority,
        );
        self.store.book_put(
            key,
            RestingOrder {
                id,
                account,
                remaining,
                client_id: o.client_id,
            },
        );
        if let Some(act) = self.store.activity_mut(account) {
            act.open_orders.push(OpenOrder {
                id,
                client_id: o.client_id,
                key,
            });
        }
        self.emit(Event::OrderRested {
            order_id: id,
            remaining,
        });
    }

    fn forget_open(&mut self, account: AccountId, id: OrderId) {
        if let Some(act) = self.store.activity_mut(account) {
            act.open_orders.retain(|x| x.id != id);
        }
    }

    fn emit_cancel(
        &mut self,
        order_id: OrderId,
        account: AccountId,
        market: MarketId,
        remaining: Qty,
        reason: CancelReason,
    ) {
        self.emit(Event::OrderCancelled {
            order_id,
            account,
            market,
            remaining,
            reason,
        });
    }

    fn cancel_key(&mut self, key: BookKey, reason: CancelReason) {
        let Some(o) = self.store.book_remove(&key) else { return };
        self.forget_open(o.account, o.id);
        self.emit_cancel(o.id, o.account, key.market, o.remaining, reason);
    }

    fn owned_order(&mut self, account: AccountId, market: MarketId, id: OrderId) -> Result<OpenOrder, RejectReason> {
        let act = self.store.activity(account).ok_or(RejectReason::UnknownAccount)?;
        let oo = *act.find_order(id).ok_or(RejectReason::UnknownOrder)?;
        if oo.key.market != market {
            return Err(RejectReason::UnknownOrder);
        }
        Ok(oo)
    }

    pub(crate) fn cancel_by_id(&mut self, account: AccountId, market: MarketId, id: OrderId) -> Res {
        let oo = self.owned_order(account, market, id)?;
        self.cancel_key(oo.key, CancelReason::User);
        Ok(())
    }

    pub(crate) fn cancel_by_client_id(&mut self, account: AccountId, market: MarketId, client_id: u64) -> Res {
        if client_id == 0 {
            return Err(RejectReason::UnknownOrder);
        }
        let oo = {
            let act = self.store.activity(account).ok_or(RejectReason::UnknownAccount)?;
            *act.open_orders
                .iter()
                .find(|x| x.client_id == client_id && x.key.market == market)
                .ok_or(RejectReason::UnknownOrder)?
        };
        self.cancel_key(oo.key, CancelReason::User);
        Ok(())
    }

    pub(crate) fn cancel_all(&mut self, account: AccountId, market: Option<MarketId>, reason: CancelReason) {
        let keys: Vec<BookKey> = match self.store.activity(account) {
            Some(act) => act
                .open_orders
                .iter()
                .filter(|x| market.is_none_or(|m| x.key.market == m))
                .map(|x| x.key)
                .collect(),
            None => return,
        };
        for k in keys {
            self.cancel_key(k, reason);
        }
        self.clear_ladders(account, market, reason);
    }

    pub(crate) fn amend(&mut self, account: AccountId, market: MarketId, id: OrderId, price: Price, qty: Qty) -> Res {
        let oo = self.owned_order(account, market, id)?;
        if qty == 0 {
            return Err(RejectReason::ZeroQty);
        }
        if price == 0 {
            return Err(RejectReason::ZeroPrice);
        }
        let (min_qty, max_qty, max_price) = {
            let c = &self.store.market(market).ok_or(RejectReason::UnknownMarket)?.config;
            (c.min_qty, c.max_qty, c.max_price)
        };
        if qty > max_qty || price > max_price || (qty < min_qty && self.v1()) {
            return Err(RejectReason::OutOfRange);
        }
        let Some(mut ro) = self.store.book_get(&oo.key) else {
            return Err(RejectReason::UnknownOrder);
        };
        let old_price = oo.key.price();
        if price == old_price && qty <= ro.remaining {
            ro.remaining = qty;
            self.store.book_put(oo.key, ro);
            self.emit(Event::OrderAmended {
                order_id: id,
                price,
                qty,
                kept_priority: true,
            });
            return Ok(());
        }
        let now = self.now;
        if self
            .store
            .activity(account)
            .and_then(|a| a.mmp(market))
            .is_some_and(|m| now < m.frozen_until)
        {
            return Err(RejectReason::MmpFrozen);
        }
        let side = oo.key.book.side();
        self.not_liquidating(account)?;
        self.check_band(market, side, price)?;
        self.check_pool_quote(account, market, side, price, true)?;
        self.check_margin(
            account,
            crate::margin::Change::Amend {
                market,
                side,
                from: ro.remaining,
                to: qty,
            },
        )?;
        self.check_through_mark(account, market, &[(side, price, qty)])?;
        if price != old_price && self.post_only_crosses(market, side, price, oo.key.book.is_rpi()) {
            return Err(RejectReason::PostOnlyWouldCross);
        }
        let priority = {
            let g = self.store.globals_mut();
            g.priority += 1;
            g.priority
        };
        let new_key = BookKey::new(market, oo.key.book, price, priority);
        self.store.book_remove(&oo.key);
        ro.remaining = qty;
        self.store.book_put(new_key, ro);
        if let Some(act) = self.store.activity_mut(account)
            && let Some(x) = act.open_orders.iter_mut().find(|x| x.id == id)
        {
            x.key = new_key;
        }
        self.emit(Event::OrderAmended {
            order_id: id,
            price,
            qty,
            kept_priority: false,
        });
        Ok(())
    }

    pub(crate) fn set_mmp(&mut self, account: AccountId, market: MarketId, config: Option<MmpConfig>) -> Res {
        self.check_market(market)?;
        if let Some(c) = config
            && (c.window_ms == 0
                || c.freeze_ms == 0
                || (c.qty_limit == 0 && c.fill_limit == 0 && c.notional_limit == 0 && c.delta_limit == 0))
        {
            return Err(RejectReason::InvalidMmpConfig);
        }
        let preserve = self.v5();
        let act = self.store.activity_mut(account).ok_or(RejectReason::UnknownAccount)?;
        let window = BucketWindow::new(config.map_or(1, |c| c.window_ms as u64));
        match act.mmp_mut(market) {
            Some(st) => {
                if !preserve || config.is_none() || st.config.map(|c| c.window_ms) != config.map(|c| c.window_ms) {
                    st.window = window;
                }
                st.config = config;
            }
            None => act.mmp.push(MmpState {
                market,
                config,
                window,
                frozen_until: 0,
            }),
        }
        self.emit(Event::MmpConfigured {
            account,
            market,
            enabled: config.is_some(),
        });
        Ok(())
    }

    pub(crate) fn reset_mmp(&mut self, account: AccountId, market: MarketId) -> Res {
        self.check_market(market)?;
        if let Some(st) = self.store.activity_mut(account).and_then(|a| a.mmp_mut(market)) {
            st.frozen_until = 0;
            st.window.clear();
        }
        self.emit(Event::MmpReset { account, market });
        Ok(())
    }

    fn record_mmp(&mut self, account: AccountId, market: MarketId, qty: Qty, price: Price, delta: i64) {
        let now = self.now;
        let qptl = self.store.market(market).map_or(1, |m| m.config.quote_per_tick_lot);
        let notional = (qty as u128 * price as u128 * qptl as u128).min(u64::MAX as u128) as u64;
        let Some(st) = self.store.activity_mut(account).and_then(|a| a.mmp_mut(market)) else {
            return;
        };
        let Some(cfg) = st.config else { return };
        st.window.add_fill(now, qty, notional, delta);
        let t = st.window.totals_all(now);
        if !mmp_trips(&cfg, &t) {
            return;
        }
        let frozen_until = now.saturating_add(cfg.freeze_ms as u64);
        st.frozen_until = frozen_until;
        st.window.clear();
        self.emit(Event::MmpTriggered {
            account,
            market,
            frozen_until,
        });
        self.cancel_all(account, Some(market), CancelReason::MmpTriggered);
    }

    pub(crate) fn arm_dead_man(&mut self, account: AccountId, timeout_ms: Option<u32>) {
        if !self.set_dead_man(account, timeout_ms) {
            return;
        }
        let deadline = timeout_ms.map(|t| self.now.saturating_add(t as u64));
        self.emit(Event::DeadManArmed { account, deadline });
    }

    pub(crate) fn refresh_dead_man(&mut self, account: AccountId) {
        if let Some(t) = self.store.activity(account).and_then(|a| a.dead_man_timeout) {
            self.set_dead_man(account, Some(t));
        }
    }

    fn set_dead_man(&mut self, account: AccountId, timeout_ms: Option<u32>) -> bool {
        let deadline = timeout_ms.map(|t| self.now.saturating_add(t as u64));
        let old = match self.store.activity_mut(account) {
            Some(act) => {
                act.dead_man_timeout = timeout_ms;
                std::mem::replace(&mut act.dead_man_deadline, deadline)
            }
            None => return false,
        };
        if let Some(d) = old {
            self.store.sched_remove(&SchedKey {
                due: d,
                phase: PHASE_TIMER,
                id: account as u64,
            });
        }
        if let Some(d) = deadline {
            self.store.sched_put(
                SchedKey {
                    due: d,
                    phase: PHASE_TIMER,
                    id: account as u64,
                },
                Scheduled::DeadMan { account },
            );
        }
        true
    }

    pub(crate) fn fire_dead_man(&mut self, account: AccountId) {
        if let Some(act) = self.store.activity_mut(account) {
            act.dead_man_deadline = None;
            act.dead_man_timeout = None;
        }
        self.emit(Event::DeadManTriggered { account });
        self.cancel_all(account, None, CancelReason::DeadMan);
        if self.v1() {
            self.cancel_triggers(account, None);
            let seq = self.seq.saturating_sub(1);
            if let Some(act) = self.store.activity_mut(account) {
                act.mass_cancel_seq = act.mass_cancel_seq.max(seq);
            }
            return;
        }
        self.mark_mass_cancel(account);
    }

    pub(crate) fn mark_mass_cancel(&mut self, account: AccountId) {
        let seq = self.seq;
        if let Some(act) = self.store.activity_mut(account) {
            act.mass_cancel_seq = seq;
        }
    }
}

fn mmp_trips(cfg: &MmpConfig, t: &crate::window::WindowTotals) -> bool {
    (cfg.qty_limit > 0 && t.qty >= cfg.qty_limit)
        || (cfg.fill_limit > 0 && t.count >= cfg.fill_limit)
        || (cfg.notional_limit > 0 && t.notional >= cfg.notional_limit)
        || (cfg.delta_limit > 0 && t.delta.unsigned_abs() >= cfg.delta_limit)
}

fn rpi_wins(taker_side: Side, lit_price: Price, rpi_price: Price, min_improvement: u64) -> bool {
    let improvement = match taker_side {
        Side::Bid => lit_price as i128 - rpi_price as i128,
        Side::Ask => rpi_price as i128 - lit_price as i128,
    };
    improvement >= min_improvement as i128
}
