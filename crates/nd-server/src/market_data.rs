use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use nd_engine::records::Genesis;
use nd_engine::store::Store;
use nd_engine::{Engine, MemStore, SigPolicy, VerifyAll, log};
use nd_types::*;
use serde_json::{Value, json};

use crate::backfill::{Bar, Series};

pub const RECEIPTS: usize = 100_000;
pub const HISTORY: usize = 500;
pub const ORDERS: usize = 200_000;
const ORDER_FILLS: usize = 200;
const TRADES: usize = 100;
pub const MINUTE: Tick = 60_000;
pub const HOUR: Tick = 60 * MINUTE;
pub const DAY: Tick = 24 * HOUR;

pub const KEEP_MINUTES: u64 = 14 * 24 * 60;
pub const KEEP_HOURS: u64 = 365 * 24;
pub const KEEP_FUNDING: usize = 7 * 24 * 60;
pub const KEEP_EQUITY: usize = 7 * 24 * 60;
const TRANSFERS: usize = 500;
const PARKED_KEEP: Tick = 10 * MINUTE;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quotes {
    pub market: MarketId,
    pub bid: Option<Price>,
    pub ask: Option<Price>,
    pub mark: Option<Price>,
    pub funding: i64,
}

pub fn quotes<S: Store, V: SigPolicy>(engine: &mut Engine<S, V>) -> Vec<Quotes> {
    let markets = engine.store.globals().markets.clone();
    quotes_for(engine, &markets)
}

pub fn quotes_for<S: Store, V: SigPolicy>(engine: &mut Engine<S, V>, markets: &[MarketId]) -> Vec<Quotes> {
    let mut out = Vec::with_capacity(markets.len());
    for &m in markets {
        out.push(Quotes {
            market: m,
            bid: engine.best_price(m, Side::Bid, false),
            ask: engine.best_price(m, Side::Ask, false),
            mark: engine.mark(m),
            funding: engine.funding_rate_ppm_hour(m),
        });
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccountSample {
    pub account: AccountId,
    pub equity: i128,
    pub collateral: i64,
    pub unrealized: i128,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    pub minute: Tick,
    pub accounts: Vec<AccountSample>,
    pub pool_nav: i128,
    pub pool_shares: u64,
}

pub fn sample<S: Store, V: SigPolicy>(engine: &mut Engine<S, V>, minute: Tick) -> Sample {
    let n = engine.store.globals().next_account;
    let mut accounts = Vec::new();
    for a in 0..n {
        let Some((collateral, open)) = engine.store.ledger(a).map(|l| (l.collateral, !l.positions.is_empty())) else {
            continue;
        };
        if collateral == 0 && !open {
            continue;
        }
        let equity = engine.total_equity(a).unwrap_or(collateral as i128);
        let unrealized = engine
            .position_margins(a)
            .iter()
            .map(|p| p.unrealized + p.pending_funding as i128)
            .sum();
        accounts.push(AccountSample {
            account: a,
            equity,
            collateral,
            unrealized,
        });
    }
    let offset = engine.store.globals().params.v_shares;
    let pool_shares = engine.store.vault(NLPV_VAULT_ID).map_or(0, |v| {
        if v.total_shares == 0 {
            0
        } else {
            v.total_shares.saturating_add(offset)
        }
    });
    Sample {
        minute,
        accounts,
        pool_nav: engine.pool_nav(),
        pool_shares,
    }
}

pub fn next_sample<S: Store, V: SigPolicy>(
    engine: &mut Engine<S, V>,
    sampled: &mut Tick,
    tick: Tick,
) -> Option<Arc<Sample>> {
    let minute = tick / MINUTE * MINUTE;
    (minute > *sampled).then(|| {
        *sampled = minute;
        Arc::new(sample(engine, minute))
    })
}

#[derive(Clone, Debug)]
pub struct TriggerOrder {
    pub order_id: OrderId,
    pub order: NewOrder,
    pub class: OrderClass,
}

pub fn trigger_orders<S: Store, V: SigPolicy>(engine: &mut Engine<S, V>, events: &[EventRecord]) -> Vec<TriggerOrder> {
    let mut out = Vec::new();
    for rec in events {
        if let Event::TriggerPlaced { order_id, market, .. } = rec.event
            && let Some(t) = engine
                .store
                .market(market)
                .and_then(|m| m.triggers.iter().find(|t| t.id == order_id))
        {
            out.push(TriggerOrder {
                order_id,
                order: t.order.clone(),
                class: t.class,
            });
        }
    }
    out
}

pub fn ack_status(events: &[EventRecord]) -> AckStatus {
    for e in events {
        match e.event {
            Event::TxRejected { reason } if e.index == TX_INDEX => return AckStatus::Rejected { reason },
            Event::TxParked {
                order_class,
                effective_tick,
                ..
            } => {
                return AckStatus::Parked {
                    class: order_class,
                    effective_tick,
                };
            }
            _ => {}
        }
    }
    AckStatus::Accepted
}

#[derive(Clone, Debug)]
pub struct EntryIn {
    pub seq: Seq,
    pub tick: Tick,
    pub entry_hash: Hash,
    pub prev_log_hash: Hash,
    pub events: Vec<EventRecord>,
    pub quotes: Vec<Quotes>,
    pub triggers: Vec<TriggerOrder>,
    pub checkpoint: Option<Arc<SignedCheckpoint>>,
    pub sample: Option<Arc<Sample>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CandleSource {
    #[default]
    Mark,
    Last,
}

#[derive(Clone, Copy, Debug, Default)]
struct Minute {
    t: Tick,
    o: Price,
    h: Price,
    l: Price,
    c: Price,
    mark_h: Price,
    mark_l: Price,
    last_open: Price,
    to: Price,
    th: Price,
    tl: Price,
    tc: Price,
    lots: u64,
    quote: u128,
    trades: u32,
}

impl Minute {
    fn mark(&mut self, p: Price) {
        if self.o == 0 {
            (self.o, self.h, self.l) = (p, p, p);
        }
        self.h = self.h.max(p);
        self.l = self.l.min(p);
        self.c = p;
        if self.mark_h == 0 {
            self.mark_h = p;
            self.mark_l = p;
        } else {
            self.mark_h = self.mark_h.max(p);
            self.mark_l = self.mark_l.min(p);
        }
    }

    fn trade(&mut self, price: Price, qty: Qty, quote: u128) {
        if price > 0 {
            if self.to == 0 {
                let open = if self.last_open > 0 { self.last_open } else { price };
                self.to = open;
                self.th = open.max(price);
                self.tl = open.min(price);
            } else {
                self.th = self.th.max(price);
                self.tl = self.tl.min(price);
            }
            self.tc = price;
        }
        self.lots += qty;
        self.quote += quote;
        self.trades += 1;
    }

    fn last_close(&self) -> Price {
        if self.tc > 0 { self.tc } else { self.c }
    }

    fn for_source(&self, source: CandleSource) -> Self {
        match source {
            CandleSource::Mark => *self,
            CandleSource::Last if self.to > 0 => Self {
                o: self.to,
                h: self.th,
                l: self.tl,
                c: self.tc,
                ..*self
            },
            CandleSource::Last if self.last_open > 0 && self.c > 0 => Self {
                o: self.last_open,
                h: self.last_open.max(self.mark_h),
                l: if self.mark_l > 0 {
                    self.last_open.min(self.mark_l)
                } else {
                    self.last_open
                },
                c: self.c,
                ..*self
            },
            CandleSource::Last => *self,
        }
    }
}

fn bucket(q: &mut VecDeque<Minute>, tick: Tick, span: Tick, keep: u64) -> &mut Minute {
    let t = tick / span * span;
    if q.back().is_none_or(|b| b.t < t) {
        let prev = q.back().filter(|b| b.t + span == t);
        let c = prev.map_or(0, |b| b.c);
        let last_open = prev.map_or(0, |b| b.last_close());
        q.push_back(Minute {
            t,
            o: c,
            h: c,
            l: c,
            c,
            last_open,
            ..Minute::default()
        });
        while q.front().is_some_and(|b| b.t + keep * span < t) {
            q.pop_front();
        }
    }
    q.back_mut().expect("a bucket")
}

#[derive(Clone, Copy, Debug)]
struct Candle {
    m: Minute,
    index_lots: u64,
    backfill: bool,
}

impl Candle {
    fn of(b: &Bar) -> Self {
        Self {
            m: Minute {
                t: b.t,
                o: b.o,
                h: b.h,
                l: b.l,
                c: b.c,
                ..Minute::default()
            },
            index_lots: b.v,
            backfill: true,
        }
    }

    fn extend(&mut self, x: &Candle) {
        self.m.h = self.m.h.max(x.m.h);
        self.m.l = self.m.l.min(x.m.l);
        self.m.c = x.m.c;
        self.m.lots += x.m.lots;
        self.m.quote += x.m.quote;
        self.m.trades += x.m.trades;
        self.index_lots = self.index_lots.saturating_add(x.index_lots);
        self.backfill &= x.backfill;
    }
}

fn merged(own: Option<&VecDeque<Minute>>, back: &[Bar], source: CandleSource) -> Vec<Candle> {
    let mut own = own
        .into_iter()
        .flatten()
        .map(move |b| b.for_source(source))
        .filter(|b| b.o > 0)
        .peekable();
    let mut back = back.iter().peekable();
    let mut out = Vec::new();
    loop {
        match (own.peek(), back.peek()) {
            (Some(o), Some(b)) if b.t < o.t => {
                out.push(Candle::of(b));
                back.next();
            }
            (Some(o), b) => {
                let mut index_lots = 0;
                if let Some(bb) = b.filter(|b| b.t == o.t) {
                    index_lots = bb.v;
                    back.next();
                }
                out.push(Candle {
                    m: *o,
                    index_lots,
                    backfill: false,
                });
                own.next();
            }
            (None, Some(b)) => {
                out.push(Candle::of(b));
                back.next();
            }
            (None, None) => return out,
        }
    }
}

#[derive(Clone, Debug)]
struct OrderRec {
    order_id: OrderId,
    market: MarketId,
    side: Side,
    price: Price,
    qty: Qty,
    filled: Qty,
    kind: String,
    tif: String,
    client_id: u64,
    status: &'static str,
    reason: Option<String>,
    trigger_price: Option<Price>,
    seq: Seq,
    tick: Tick,
    updated: Tick,
}

#[derive(Default)]
struct History {
    orders: VecDeque<OrderRec>,
    fills: VecDeque<Value>,
    funding: VecDeque<Value>,
}

impl History {
    fn order(&mut self, id: OrderId) -> Option<&mut OrderRec> {
        self.orders.iter_mut().rev().find(|o| o.order_id == id)
    }

    fn push_order(&mut self, o: OrderRec) {
        self.orders.push_back(o);
        if self.orders.len() > HISTORY {
            self.orders.pop_front();
        }
    }
}

fn push_capped(q: &mut VecDeque<Value>, v: Value) {
    q.push_back(v);
    if q.len() > HISTORY {
        q.pop_front();
    }
}

#[derive(Clone, Copy, Debug)]
struct Timing {
    sequenced: Tick,
    released: Tick,
    filled: Option<Tick>,
    parked: bool,
}

impl Timing {
    fn json(&self, filled: Option<Tick>) -> Value {
        json!({ "sequenced": self.sequenced, "released": self.released, "filled": filled.or(self.filled), "parked": self.parked })
    }
}

#[derive(Clone, Debug)]
struct OrderLife {
    account: AccountId,
    market: MarketId,
    side: Side,
    price: Price,
    qty: Qty,
    filled: Qty,
    kind: String,
    tif: String,
    class: String,
    client_id: u64,
    status: &'static str,
    reason: Option<String>,
    trigger_price: Option<Price>,
    accepted_seq: Option<Seq>,
    accepted_tick: Option<Tick>,
    updated: Tick,
    timing: Option<Timing>,
    quotes: Option<(Quotes, bool)>,
    fills: Vec<Value>,
}

struct ReceiptRec {
    seq: Seq,
    tick: Tick,
    entry_hash: Hash,
    prev_log_hash: Hash,
    ack: String,
    checkpoint: Option<Arc<SignedCheckpoint>>,
    fills: Vec<Value>,
}

pub struct MarketData {
    qptl: HashMap<MarketId, u64>,
    minutes: BTreeMap<MarketId, VecDeque<Minute>>,
    hours: BTreeMap<MarketId, VecDeque<Minute>>,
    first_mark: BTreeMap<MarketId, Tick>,
    funding_rates: BTreeMap<MarketId, VecDeque<(Tick, i64)>>,
    trades: BTreeMap<MarketId, VecDeque<Value>>,
    history: HashMap<AccountId, History>,
    receipts: VecDeque<ReceiptRec>,
    anchor: Option<Arc<SignedCheckpoint>>,
    orders: HashMap<OrderId, OrderLife>,
    order_ids: VecDeque<OrderId>,
    parked_tx: BTreeMap<Seq, (Tick, Tick)>,
    parked_orders: HashMap<OrderId, (Tick, Tick)>,

    equity: HashMap<AccountId, VecDeque<(Tick, i128, i64, i128)>>,

    equity_minute: Tick,
    pool_nav: VecDeque<(Tick, i128, u64)>,
    transfers: HashMap<AccountId, VecDeque<Value>>,
    pool_flows: VecDeque<Value>,
    last_tick: Tick,

    stats_cache: std::cell::RefCell<HashMap<MarketId, StatsCache>>,
}

#[derive(Clone, Copy, Debug, Default)]
struct WindowSums {
    since: Option<Tick>,

    first_marked: Option<(Tick, Price)>,
    high: Option<Price>,
    low: Option<Price>,
    lots: u64,
    quote: u128,
    trades: u32,
}

impl WindowSums {
    fn add(&mut self, b: &Minute) {
        self.since.get_or_insert(b.t);
        self.lots += b.lots;
        self.quote += b.quote;
        self.trades += b.trades;
        if b.o > 0 {
            self.first_marked.get_or_insert((b.t, b.o));
            self.high = Some(self.high.map_or(b.h, |h| h.max(b.h)));
            self.low = Some(self.low.map_or(b.l, |l| l.min(b.l)));
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct StatsCache {
    own_key: Option<(Tick, Tick)>,
    own: WindowSums,

    fill_key: Option<(usize, usize, usize, usize)>,

    fill: (Option<Price>, Option<Price>, Option<Price>),
}

impl MarketData {
    pub fn new(genesis: &Genesis) -> Self {
        Self {
            qptl: genesis.markets.iter().map(|m| (m.id, m.quote_per_tick_lot)).collect(),
            minutes: BTreeMap::new(),
            hours: BTreeMap::new(),
            first_mark: BTreeMap::new(),
            funding_rates: BTreeMap::new(),
            trades: BTreeMap::new(),
            history: HashMap::new(),
            receipts: VecDeque::new(),
            anchor: None,
            orders: HashMap::new(),
            order_ids: VecDeque::new(),
            parked_tx: BTreeMap::new(),
            parked_orders: HashMap::new(),
            equity: HashMap::new(),
            equity_minute: 0,
            pool_nav: VecDeque::new(),
            transfers: HashMap::new(),
            pool_flows: VecDeque::new(),
            last_tick: 0,
            stats_cache: Default::default(),
        }
    }

    pub fn last_seq(&self) -> Option<Seq> {
        self.receipts.back().map(|r| r.seq)
    }

    fn buckets(&mut self, market: MarketId, tick: Tick) -> [&mut Minute; 2] {
        [
            bucket(self.minutes.entry(market).or_default(), tick, MINUTE, KEEP_MINUTES),
            bucket(self.hours.entry(market).or_default(), tick, HOUR, KEEP_HOURS),
        ]
    }

    fn sample_funding(&mut self, market: MarketId, tick: Tick, rate: i64) {
        let t = tick / MINUTE * MINUTE;
        let q = self.funding_rates.entry(market).or_default();
        match q.back_mut() {
            Some(p) if p.0 == t => p.1 = rate,
            Some(p) if p.0 > t => {}
            _ => {
                q.push_back((t, rate));
                if q.len() > KEEP_FUNDING {
                    q.pop_front();
                }
            }
        }
    }

    fn record_sample(&mut self, s: &Sample) {
        if s.minute > self.equity_minute {
            self.equity_minute = s.minute;
            let horizon = s.minute.saturating_sub(KEEP_EQUITY as Tick * MINUTE);
            let mut seen: std::collections::HashSet<AccountId> = Default::default();
            for a in &s.accounts {
                seen.insert(a.account);
                let q = self.equity.entry(a.account).or_default();
                let point = (s.minute, a.equity, a.collateral, a.unrealized);
                if q.back().is_none_or(|b| (b.1, b.2, b.3) != (point.1, point.2, point.3)) {
                    q.push_back(point);
                }

                while q.len() > 1 && q[1].0 <= horizon {
                    q.pop_front();
                }
            }

            for (a, q) in self.equity.iter_mut() {
                if !seen.contains(a) && q.back().is_some_and(|b| (b.1, b.2, b.3) != (0, 0, 0)) {
                    q.push_back((s.minute, 0, 0, 0));
                }
            }
        }
        if self.pool_nav.back().is_none_or(|b| b.0 < s.minute) {
            self.pool_nav.push_back((s.minute, s.pool_nav, s.pool_shares));
            if self.pool_nav.len() > KEEP_EQUITY {
                self.pool_nav.pop_front();
            }
        }
    }

    fn timing_of(&self, order_id: OrderId, tick: Tick) -> Timing {
        if let Some(&(s, r)) = self.parked_orders.get(&order_id) {
            return Timing {
                sequenced: s,
                released: r,
                filled: None,
                parked: true,
            };
        }
        if let Some(&(s, r)) = self.parked_tx.get(&split_order_id(order_id).0) {
            return Timing {
                sequenced: s,
                released: r,
                filled: None,
                parked: true,
            };
        }
        Timing {
            sequenced: tick,
            released: tick,
            filled: None,
            parked: false,
        }
    }

    fn life(&mut self, id: OrderId, make: impl FnOnce() -> OrderLife) -> &mut OrderLife {
        if !self.orders.contains_key(&id) {
            self.order_ids.push_back(id);
            while self.order_ids.len() > ORDERS {
                if let Some(old) = self.order_ids.pop_front() {
                    self.orders.remove(&old);
                }
            }
        }
        self.orders.entry(id).or_insert_with(make)
    }

    pub fn record_entry(&mut self, e: &EntryIn) {
        let tick = e.tick;
        self.last_tick = self.last_tick.max(tick);
        if self.anchor.is_none() {
            self.anchor.clone_from(&e.checkpoint);
        }
        for q in &e.quotes {
            self.sample_funding(q.market, tick, q.funding);
        }
        if let Some(s) = &e.sample {
            self.record_sample(s);
        }
        let quotes_of = |m: MarketId| {
            e.quotes.iter().find(|q| q.market == m).copied().unwrap_or(Quotes {
                market: m,
                ..Quotes::default()
            })
        };
        let mut moved: Vec<MarketId> = Vec::new();
        let mut entry_orders: Vec<(OrderId, MarketId)> = Vec::new();
        let mut fills = Vec::new();
        for rec in &e.events {
            match rec.event {
                Event::TxParked { effective_tick, .. } => {
                    self.parked_tx.insert(rec.seq, (tick, effective_tick));
                }
                Event::TriggerFired {
                    order_id,
                    effective_tick,
                    ..
                }
                | Event::LiquidationOrderParked {
                    order_id,
                    effective_tick,
                    ..
                } => {
                    self.parked_orders.insert(order_id, (tick, effective_tick));
                }
                Event::OrderAccepted { order_id, market, .. } => {
                    entry_orders.push((order_id, market));
                    let timing = self.timing_of(order_id, tick);
                    let q = (quotes_of(market), moved.contains(&market));
                    let l = self.life(order_id, || new_life(market));
                    l.timing = Some(timing);
                    l.quotes = Some(q);
                }
                Event::Fill {
                    market,
                    maker_order,
                    taker_order,
                    maker_account,
                    taker_account,
                    taker_side,
                    price,
                    qty,
                    rpi,
                } => {
                    let fallback = (quotes_of(market), moved.contains(&market));
                    let timing = self
                        .orders
                        .get(&taker_order)
                        .and_then(|o| o.timing)
                        .unwrap_or_else(|| self.timing_of(taker_order, tick));
                    let (q, book_moved) = self.orders.get(&taker_order).and_then(|o| o.quotes).unwrap_or(fallback);
                    let class = self.orders.get(&taker_order).map(|o| o.class.clone());
                    let quote = price as u128 * qty as u128 * self.qptl.get(&market).copied().unwrap_or(0) as u128;
                    fills.push(json!({
                        "market": market, "taker_order": taker_order, "maker_order": maker_order,
                        "taker_account": taker_account, "maker_account": maker_account, "taker_class": class,
                        "side": side_str(taker_side), "price": price, "qty": qty, "rpi": rpi, "quote": quote.to_string(),
                        "best_bid": q.bid, "best_ask": q.ask, "mark": q.mark, "book_moved": book_moved,
                        "timing": timing.json(Some(tick)),
                    }));
                    for (order, role, other) in
                        [(taker_order, "taker", maker_order), (maker_order, "maker", taker_order)]
                    {
                        if let Some(l) = self.orders.get_mut(&order) {
                            l.filled += qty;
                            l.updated = tick;
                            if role == "taker"
                                && let Some(t) = &mut l.timing
                            {
                                t.filled.get_or_insert(tick);
                            }
                            if l.filled >= l.qty && matches!(l.status, "open" | "triggered") {
                                l.status = "filled";
                            }
                            if l.fills.len() < ORDER_FILLS {
                                l.fills.push(json!({
                                    "seq": rec.seq, "tick": tick, "role": role, "counterparty_order": other,
                                    "price": price, "qty": qty, "rpi": rpi, "quote": quote.to_string(),
                                }));
                            }
                        }
                    }
                    if !rpi && !moved.contains(&market) {
                        moved.push(market);
                    }
                }
                Event::OrderRested { order_id, .. } => {
                    if let Some(&(_, m)) = entry_orders.iter().find(|&&(id, _)| id == order_id)
                        && !moved.contains(&m)
                    {
                        moved.push(m);
                    }
                }
                Event::OrderCancelled {
                    order_id,
                    market,
                    reason,
                    ..
                } => {
                    if (!matches!(
                        reason,
                        CancelReason::IocRemainder
                            | CancelReason::MarginLimit
                            | CancelReason::FokUnfilled
                            | CancelReason::FillLimit
                            | CancelReason::PostOnlyWouldCross
                            | CancelReason::Expired
                    ) || !entry_orders.iter().any(|&(id, _)| id == order_id))
                        && !moved.contains(&market)
                    {
                        moved.push(market);
                    }
                }
                Event::OrderAmended { order_id, .. } => {
                    if let Some(m) = self.orders.get(&order_id).map(|o| o.market)
                        && !moved.contains(&m)
                    {
                        moved.push(m);
                    }
                }
                Event::LadderSet { market, .. } | Event::LadderCleared { market, .. } if !moved.contains(&market) => {
                    moved.push(market);
                }
                _ => {}
            }
            self.record(rec, tick, &e.triggers);
        }
        let horizon = tick.saturating_sub(PARKED_KEEP);
        while self.parked_tx.first_key_value().is_some_and(|(_, &(s, _))| s < horizon) {
            self.parked_tx.pop_first();
        }
        if self.parked_orders.len() > 10_000 {
            self.parked_orders.retain(|_, &mut (s, _)| s >= horizon);
        }
        self.receipts.push_back(ReceiptRec {
            seq: e.seq,
            tick,
            entry_hash: e.entry_hash,
            prev_log_hash: e.prev_log_hash,
            ack: format!("{:?}", ack_status(&e.events)),
            checkpoint: e.checkpoint.clone(),
            fills,
        });
        while self.receipts.len() > RECEIPTS {
            self.receipts.pop_front();
        }
    }

    fn record(&mut self, rec: &EventRecord, tick: Tick, triggers: &[TriggerOrder]) {
        match rec.event {
            Event::MarkUpdated { market, mark, .. } => {
                self.first_mark.entry(market).or_insert(tick);
                self.buckets(market, tick).into_iter().for_each(|b| b.mark(mark));
            }
            Event::Fill {
                market,
                maker_order,
                taker_order,
                maker_account,
                taker_account,
                taker_side,
                price,
                qty,
                rpi,
            } => {
                let qptl = self.qptl.get(&market).copied().unwrap_or(0);
                let quote = price as u128 * qty as u128 * qptl as u128;
                self.buckets(market, tick).into_iter().for_each(|b| {
                    if b.o == 0 && price > 0 {
                        b.mark(price);
                    }
                    b.trade(price, qty, quote);
                });
                let mut v = crate::json::event(rec);
                v["tick"] = json!(tick);
                let t = self.trades.entry(market).or_default();
                t.push_front(v);
                t.truncate(TRADES);
                let sides = [
                    (taker_account, taker_order, "taker", taker_side),
                    (maker_account, maker_order, "maker", taker_side.opposite()),
                ];
                for (account, order, role, side) in sides {
                    let h = self.history.entry(account).or_default();
                    if let Some(o) = h.order(order) {
                        o.filled += qty;
                        o.updated = tick;
                        if o.filled >= o.qty && matches!(o.status, "open" | "triggered") {
                            o.status = "filled";
                        }
                    }
                    push_capped(
                        &mut h.fills,
                        json!({
                            "seq": rec.seq, "tick": tick, "market": market, "order_id": order, "side": side_str(side), "role": role,
                            "price": price, "qty": qty, "rpi": rpi, "quote": quote.to_string(),
                        }),
                    );
                }
            }
            Event::OrderAccepted {
                order_id,
                account,
                market,
                side,
                price,
                qty,
                tif,
                kind,
                client_id,
                class,
            } => {
                let l = self.life(order_id, || new_life(market));
                l.account = account;
                (l.side, l.price, l.qty, l.client_id) = (side, price, qty, client_id);
                (l.kind, l.tif, l.class) = (format!("{kind:?}"), format!("{tif:?}"), format!("{class:?}"));
                (l.status, l.accepted_seq, l.accepted_tick, l.updated) = ("open", Some(rec.seq), Some(tick), tick);
                let h = self.history.entry(account).or_default();
                if let Some(o) = h.order(order_id) {
                    (o.status, o.price, o.qty, o.updated) = ("open", price, qty, tick);
                } else {
                    h.push_order(OrderRec {
                        order_id,
                        market,
                        side,
                        price,
                        qty,
                        filled: 0,
                        kind: format!("{kind:?}"),
                        tif: format!("{tif:?}"),
                        client_id,
                        status: "open",
                        reason: None,
                        trigger_price: None,
                        seq: rec.seq,
                        tick,
                        updated: tick,
                    });
                }
            }
            Event::OrderAmended {
                order_id, price, qty, ..
            } => {
                if let Some(l) = self.orders.get_mut(&order_id) {
                    (l.price, l.qty, l.updated) = (price, qty, tick);
                }
            }
            Event::OrderCancelled {
                order_id,
                account,
                reason,
                ..
            } => {
                if let Some(l) = self.orders.get_mut(&order_id) {
                    (l.status, l.reason, l.updated) = ("cancelled", Some(format!("{reason:?}")), tick);
                }
                if let Some(o) = self.history.entry(account).or_default().order(order_id) {
                    (o.status, o.reason, o.updated) = ("cancelled", Some(format!("{reason:?}")), tick);
                }
            }
            Event::OrderRejected {
                order_id,
                account,
                reason,
            } => {
                let l = self.life(order_id, || new_life(0));
                l.account = account;
                (l.status, l.reason, l.updated) = ("rejected", Some(format!("{reason:?}")), tick);
                let h = self.history.entry(account).or_default();
                if let Some(o) = h.order(order_id) {
                    (o.status, o.reason, o.updated) = ("rejected", Some(format!("{reason:?}")), tick);
                } else {
                    h.push_order(OrderRec {
                        order_id,
                        market: 0,
                        side: Side::Bid,
                        price: 0,
                        qty: 0,
                        filled: 0,
                        kind: String::new(),
                        tif: String::new(),
                        client_id: 0,
                        status: "rejected",
                        reason: Some(format!("{reason:?}")),
                        trigger_price: None,
                        seq: rec.seq,
                        tick,
                        updated: tick,
                    });
                }
            }
            Event::TriggerPlaced {
                order_id,
                account,
                market,
                trigger_price,
                ..
            } => {
                let Some(t) = triggers.iter().find(|t| t.order_id == order_id) else {
                    return;
                };
                let o = t.order.clone();
                let class = format!("{:?}", t.class);
                let l = self.life(order_id, || new_life(market));
                l.account = account;
                (l.side, l.price, l.qty, l.client_id) = (o.side, o.price, o.qty, o.client_id);
                (l.kind, l.tif, l.class) = (format!("{:?}", o.kind), format!("{:?}", o.tif), class);
                (l.status, l.trigger_price, l.updated) = ("trigger", Some(trigger_price), tick);
                self.history.entry(account).or_default().push_order(OrderRec {
                    order_id,
                    market,
                    side: o.side,
                    price: o.price,
                    qty: o.qty,
                    filled: 0,
                    kind: format!("{:?}", o.kind),
                    tif: format!("{:?}", o.tif),
                    client_id: o.client_id,
                    status: "trigger",
                    reason: None,
                    trigger_price: Some(trigger_price),
                    seq: rec.seq,
                    tick,
                    updated: tick,
                });
            }
            Event::TriggerFired { order_id, account, .. } => {
                if let Some(l) = self.orders.get_mut(&order_id) {
                    (l.status, l.updated) = ("triggered", tick);
                }
                if let Some(o) = self.history.entry(account).or_default().order(order_id) {
                    (o.status, o.updated) = ("triggered", tick);
                }
            }
            Event::TriggerCancelled { order_id, account, .. } => {
                if let Some(l) = self.orders.get_mut(&order_id) {
                    (l.status, l.reason, l.updated) = ("cancelled", Some("TriggerCancelled".into()), tick);
                }
                if let Some(o) = self.history.entry(account).or_default().order(order_id) {
                    (o.status, o.reason, o.updated) = ("cancelled", Some("TriggerCancelled".into()), tick);
                }
            }
            Event::Credited { account, amount } => {
                let q = self.transfers.entry(account).or_default();
                q.push_back(json!({ "seq": rec.seq, "tick": tick, "kind": "deposit", "amount": amount }));
                if q.len() > TRANSFERS {
                    q.pop_front();
                }
            }
            Event::Withdrawal { account, amount, .. } => {
                let q = self.transfers.entry(account).or_default();
                q.push_back(json!({ "seq": rec.seq, "tick": tick, "kind": "withdraw", "amount": amount }));
                if q.len() > TRANSFERS {
                    q.pop_front();
                }
            }
            Event::PoolDeposited {
                account,
                amount,
                shares,
                nav,
                total_shares,
                unlock,
            } => {
                self.pool_flows.push_back(json!({
                    "seq": rec.seq, "tick": tick, "kind": "deposit", "account": account, "amount": amount, "shares": shares,
                    "nav": nav.to_string(), "total_shares": total_shares, "unlock": unlock,
                }));
                if self.pool_flows.len() > TRANSFERS * 4 {
                    self.pool_flows.pop_front();
                }
            }
            Event::PoolRedeemed {
                account,
                shares,
                amount,
                nav,
                total_shares,
            } => {
                self.pool_flows.push_back(json!({
                    "seq": rec.seq, "tick": tick, "kind": "redeem", "account": account, "amount": amount, "shares": shares,
                    "nav": nav.to_string(), "total_shares": total_shares,
                }));
                if self.pool_flows.len() > TRANSFERS * 4 {
                    self.pool_flows.pop_front();
                }
            }
            Event::FundingSettled {
                account,
                market,
                amount,
            } => {
                let h = self.history.entry(account).or_default();
                push_capped(
                    &mut h.funding,
                    json!({ "seq": rec.seq, "tick": tick, "market": market, "amount": amount }),
                );
            }
            _ => {}
        }
    }

    pub fn last_price(&self, market: MarketId) -> Option<u64> {
        self.trades
            .get(&market)
            .and_then(|t| t.front())
            .and_then(|v| v["price"].as_u64())
    }

    pub fn order_market(&self, id: OrderId) -> Option<MarketId> {
        self.orders.get(&id).map(|o| o.market)
    }

    pub fn recent_trades(&self, market: MarketId, n: usize) -> Vec<Value> {
        self.trades
            .get(&market)
            .map(|t| t.iter().take(n).cloned().collect())
            .unwrap_or_default()
    }

    pub fn stats_24h(&self, market: MarketId, tick: Tick, mark: Price, tick_usd: f64, fill: Option<&Series>) -> Value {
        let in_window = |t: Tick| t + DAY > tick;
        let mut cache = self.stats_cache.borrow_mut();
        let c = cache.entry(market).or_default();
        let mut sums = WindowSums::default();
        if let Some(q) = self.minutes.get(&market) {
            let from = q.partition_point(|b| !in_window(b.t));
            let n = q.len();
            if from < n {
                if from + 1 < n {
                    let key = (q[from].t, q[n - 2].t);
                    if c.own_key != Some(key) {
                        let mut s = WindowSums::default();
                        q.range(from..n - 1).for_each(|b| s.add(b));
                        (c.own_key, c.own) = (Some(key), s);
                    }
                    sums = c.own;
                }
                sums.add(&q[n - 1]);
            }
        }
        let own_from = sums.first_marked.map(|(t, _)| t);
        let (fill_open, fill_high, fill_low, partial) = match fill {
            Some(s) => {
                let start = s.minutes.partition_point(|b| !in_window(b.t));
                let end = start + s.minutes[start..].partition_point(|b| own_from.is_none_or(|t| b.t < t));
                let key = (start, end, s.minutes.len(), s.minutes.as_ptr() as usize);
                if c.fill_key != Some(key) {
                    let bars = &s.minutes[start..end];
                    c.fill = (
                        bars.first().map(|b| b.o),
                        bars.iter().map(|b| b.h).max(),
                        bars.iter().map(|b| b.l).min(),
                    );
                    c.fill_key = Some(key);
                }
                (c.fill.0, c.fill.1, c.fill.2, end > start)
            }
            None => (None, None, None, false),
        };
        let open = fill_open.or(sums.first_marked.map(|(_, o)| o));
        let high = fill_high.max(sums.high);
        let low = match (fill_low, sums.low) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let change = open.filter(|_| mark > 0).map(|o| mark as i64 - o as i64);
        json!({
            "since": sums.since,
            "open": open, "high": high, "low": low,
            "change": change,
            "change_pct": change.zip(open).map(|(c, o)| c as f64 * 100.0 / o as f64),
            "high_usd": high.map(|h| h as f64 * tick_usd), "low_usd": low.map(|l| l as f64 * tick_usd),
            "volume_lots": sums.lots, "volume_quote": sums.quote.to_string(), "volume_usd": sums.quote as f64 / 1e6, "trades": sums.trades,
            "partial_backfill": partial,
        })
    }

    #[cfg(test)]
    fn stats_24h_plain(
        &self,
        market: MarketId,
        tick: Tick,
        mark: Price,
        tick_usd: f64,
        fill: Option<&Series>,
    ) -> Value {
        let in_window = |t: Tick| t + DAY > tick;
        let own = self.minutes.get(&market);
        let from = own.map_or(0, |q| q.partition_point(|b| !in_window(b.t)));
        let window = || own.into_iter().flat_map(move |q| q.range(from..));
        let marked = || window().filter(|b| b.o > 0);
        let own_from = marked().next().map(|b| b.t);
        let before: &[Bar] = fill.map_or(&[], |s| {
            let bars = &s.minutes[s.minutes.partition_point(|b| !in_window(b.t))..];
            &bars[..bars.partition_point(|b| own_from.is_none_or(|t| b.t < t))]
        });
        let open = before.first().map(|b| b.o).or(marked().next().map(|b| b.o));
        let high = before.iter().map(|b| b.h).chain(marked().map(|b| b.h)).max();
        let low = before.iter().map(|b| b.l).chain(marked().map(|b| b.l)).min();
        let lots: u64 = window().map(|b| b.lots).sum();
        let quote: u128 = window().map(|b| b.quote).sum();
        let trades: u32 = window().map(|b| b.trades).sum();
        let change = open.filter(|_| mark > 0).map(|o| mark as i64 - o as i64);
        json!({
            "since": window().next().map(|b| b.t),
            "open": open, "high": high, "low": low,
            "change": change,
            "change_pct": change.zip(open).map(|(c, o)| c as f64 * 100.0 / o as f64),
            "high_usd": high.map(|h| h as f64 * tick_usd), "low_usd": low.map(|l| l as f64 * tick_usd),
            "volume_lots": lots, "volume_quote": quote.to_string(), "volume_usd": quote as f64 / 1e6, "trades": trades,
            "partial_backfill": !before.is_empty(),
        })
    }

    pub fn history_json(&self, account: AccountId, limit: usize) -> Value {
        let Some(h) = self.history.get(&account) else {
            return json!({ "account": account, "orders": [], "fills": [], "funding": [] });
        };
        let orders: Vec<Value> = h
            .orders
            .iter()
            .rev()
            .take(limit)
            .map(|o| {
                json!({
                    "order_id": o.order_id, "client_id": o.client_id, "market": o.market, "side": side_str(o.side),
                    "price": o.price, "qty": o.qty, "filled": o.filled, "kind": o.kind, "tif": o.tif,
                    "status": o.status, "reason": o.reason, "trigger_price": o.trigger_price,
                    "seq": o.seq, "tick": o.tick, "updated": o.updated,
                })
            })
            .collect();
        json!({
            "account": account,
            "orders": orders,
            "fills": h.fills.iter().rev().take(limit).cloned().collect::<Vec<_>>(),
            "funding": h.funding.iter().rev().take(limit).cloned().collect::<Vec<_>>(),
        })
    }

    pub fn candles_json(
        &self,
        market: MarketId,
        minutes: u64,
        limit: usize,
        fill: Option<&Series>,
        source: CandleSource,
    ) -> Value {
        self.candles_page(market, minutes, limit, None, fill, source)
    }

    pub fn candles_page(
        &self,
        market: MarketId,
        minutes: u64,
        limit: usize,
        before: Option<Tick>,
        fill: Option<&Series>,
        source: CandleSource,
    ) -> Value {
        let span = minutes.max(1) * MINUTE;
        let first_mark = self.first_mark.get(&market).copied();
        let base = if span < HOUR {
            merged(self.minutes.get(&market), fill.map_or(&[], |s| &s.minutes), source)
        } else {
            let mut hours = merged(self.hours.get(&market), fill.map_or(&[], |s| &s.hours), source);
            if let (Some(first), Some(s)) = (first_mark, fill)
                && let Some(c) = hours.iter_mut().find(|c| c.m.t == first / HOUR * HOUR && !c.backfill)
            {
                let mut whole: Option<Candle> = None;
                let lead = s
                    .minutes
                    .iter()
                    .filter(|b| b.t >= c.m.t && b.t < first / MINUTE * MINUTE);
                for x in lead.map(Candle::of).chain([*c]) {
                    match &mut whole {
                        Some(w) => w.extend(&x),
                        None => {
                            whole = Some(Candle {
                                m: Minute { t: c.m.t, ..x.m },
                                index_lots: x.index_lots,
                                backfill: x.backfill,
                            })
                        }
                    }
                }
                *c = whole.unwrap_or(*c);
            }
            hours
        };
        let mut out: Vec<Candle> = Vec::new();
        for b in &base {
            let t = b.m.t / span * span;
            match out.last_mut() {
                Some(c) if c.m.t == t => c.extend(b),
                _ => out.push(Candle {
                    m: Minute { t, ..b.m },
                    index_lots: b.index_lots,
                    backfill: b.backfill,
                }),
            }
        }
        let end = before.map_or(out.len(), |b| out.partition_point(|c| c.m.t < b));
        let skip = end.saturating_sub(limit);
        let candles: Vec<Value> = out[skip..end]
            .iter()
            .map(|c| {
                let m = &c.m;
                json!({
                    "t": m.t, "o": m.o, "h": m.h, "l": m.l, "c": m.c,
                    "volume": m.lots, "index_volume": c.index_lots, "quote_volume": m.quote.to_string(), "trades": m.trades, "backfill": c.backfill,
                })
            })
            .collect();
        let src_name = match source {
            CandleSource::Mark => "mark",
            CandleSource::Last => "last",
        };
        json!({ "market": market, "interval_ms": span, "source": src_name, "own_since": first_mark, "as_of": self.last_tick, "more": skip > 0, "candles": candles })
    }

    pub fn funding_json(&self, market: MarketId, limit: usize) -> Value {
        let q = self.funding_rates.get(&market);
        let skip = q.map_or(0, |q| q.len().saturating_sub(limit));
        let points: Vec<Value> = q
            .into_iter()
            .flat_map(|q| q.iter().skip(skip))
            .map(|&(t, r)| json!({ "t": t, "rate_ppm_hour": r }))
            .collect();
        json!({ "market": market, "interval_ms": MINUTE, "points": points })
    }

    pub fn equity_json(&self, account: AccountId, limit: usize) -> Value {
        let mut points = Vec::new();
        if let Some(q) = self.equity.get(&account)
            && let (Some(first), Some(last)) = (q.front(), q.back())
            && limit > 0
        {
            let end = self.equity_minute.max(last.0);
            let span = (limit.min(KEEP_EQUITY) as Tick - 1) * MINUTE;
            let start = end.saturating_sub(span).max(first.0);
            let mut i = 0;
            let mut t = start;
            while t <= end {
                while i + 1 < q.len() && q[i + 1].0 <= t {
                    i += 1;
                }
                let (_, e, c, u) = q[i];
                points.push(json!({ "t": t, "equity": e.to_string(), "collateral": c.to_string(), "unrealized_pnl": u.to_string() }));
                t += MINUTE;
            }
        }
        json!({ "account": account, "interval_ms": MINUTE, "points": points })
    }

    pub fn transfers_json(&self, account: AccountId, limit: usize) -> Value {
        let t: Vec<Value> = self
            .transfers
            .get(&account)
            .into_iter()
            .flat_map(|q| q.iter().rev().take(limit))
            .cloned()
            .collect();
        json!({ "account": account, "transfers": t })
    }

    pub fn pool_history_json(&self, limit: usize, account: Option<AccountId>) -> Value {
        let skip = self.pool_nav.len().saturating_sub(limit);
        let nav: Vec<Value> = self
            .pool_nav
            .iter()
            .skip(skip)
            .map(|&(t, n, s)| json!({ "t": t, "nav": n.to_string(), "share_price": (s > 0).then(|| n as f64 / s as f64) }))
            .collect();
        let mine = account.map(|a| {
            json!({
                "account": a,
                "flows": self.pool_flows.iter().rev().filter(|v| v["account"] == a).take(limit).cloned().collect::<Vec<_>>(),
            })
        });
        json!({
            "account": mine,
            "nav_history": nav,
            "flows": self.pool_flows.iter().rev().take(limit).cloned().collect::<Vec<_>>(),
        })
    }

    pub fn order_json(&self, id: OrderId) -> Value {
        let Some(l) = self.orders.get(&id) else {
            return json!({ "error": "unknown order (not seen since genesis, or too old)" });
        };
        let (q, moved) = l.quotes.map_or((None, None), |(q, m)| (Some(q), Some(m)));
        json!({
            "order_id": id, "account": l.account, "market": l.market, "side": side_str(l.side),
            "price": l.price, "qty": l.qty, "filled": l.filled, "kind": l.kind, "tif": l.tif, "class": l.class,
            "client_id": l.client_id, "status": l.status, "reason": l.reason, "trigger_price": l.trigger_price,
            "placed_seq": split_order_id(id).0,
            "accepted_seq": l.accepted_seq, "accepted_tick": l.accepted_tick, "updated": l.updated,
            "timing": l.timing.map(|t| t.json(None)),
            "best_bid": q.and_then(|q| q.bid), "best_ask": q.and_then(|q| q.ask), "mark": q.and_then(|q| q.mark), "book_moved": moved,
            "fills": l.fills,
        })
    }

    pub fn receipt_json(&self, seq: Seq, operator: &PubKey) -> Value {
        let Some(front) = self.receipts.front() else {
            return json!({ "error": "no receipt kept for that seq (not sealed yet)" });
        };
        let Some(pos) = seq
            .checked_sub(front.seq)
            .map(|p| p as usize)
            .filter(|&p| p < self.receipts.len())
        else {
            return json!({ "error": "no receipt kept for that seq (not sealed yet, or too old)" });
        };
        let r = &self.receipts[pos];
        debug_assert_eq!(r.seq, seq);
        let cp = r
            .checkpoint
            .as_ref()
            .or(self.anchor.as_ref().filter(|c| c.checkpoint.last_seq >= seq));
        let first_fill = r.fills.first();
        let mut v = json!({
            "seq": r.seq, "tick": r.tick, "height": nd_replica::height_of(r.tick), "ack": r.ack,
            "entry_hash": hex::encode(r.entry_hash),
            "prev_log_hash": hex::encode(r.prev_log_hash),
            "log_hash": hex::encode(log::fold(&r.prev_log_hash, &r.entry_hash)),
            "fills": r.fills,
            "timing": first_fill.map(|f| f["timing"].clone()),
        });
        match cp {
            Some(c) => {
                let later: Vec<String> = self
                    .receipts
                    .range(pos + 1..)
                    .take_while(|e| e.seq <= c.checkpoint.last_seq)
                    .map(|e| hex::encode(e.entry_hash))
                    .collect();
                v["later"] = json!(later);
                v["checkpoint"] = json!({
                    "last_seq": c.checkpoint.last_seq, "tick": c.checkpoint.tick, "log_hash": hex::encode(c.checkpoint.log_hash),
                    "sig": hex::encode(c.sig), "operator": hex::encode(operator),
                });
                if r.checkpoint.is_none() {
                    v["checkpoint_note"] = json!(
                        "replayed after a node restart: the checkpoint is the first one the node signed after restarting, which covers this entry"
                    );
                }
            }
            None => {
                v["later"] = json!([]);
                v["checkpoint"] = Value::Null;
                v["checkpoint_note"] =
                    json!("replayed after a node restart; no checkpoint has been signed since, retry in a moment");
            }
        }
        v
    }
}

fn new_life(market: MarketId) -> OrderLife {
    OrderLife {
        account: 0,
        market,
        side: Side::Bid,
        price: 0,
        qty: 0,
        filled: 0,
        kind: String::new(),
        tif: String::new(),
        class: String::new(),
        client_id: 0,
        status: "open",
        reason: None,
        trigger_price: None,
        accepted_seq: None,
        accepted_tick: None,
        updated: 0,
        timing: None,
        quotes: None,
        fills: Vec::new(),
    }
}

pub fn side_str(s: Side) -> &'static str {
    match s {
        Side::Bid => "buy",
        Side::Ask => "sell",
    }
}

pub fn rebuild(dir: &Path, upto: Seq, expect_hash: Hash) -> Result<MarketData, String> {
    let genesis: Genesis =
        borsh::from_slice(&std::fs::read(dir.join("genesis.bin")).map_err(|e| format!("genesis: {e}"))?)
            .map_err(|e| format!("genesis: {e}"))?;
    let mut engine = Engine::<MemStore, VerifyAll>::genesis(&genesis, VerifyAll);
    let mut md = MarketData::new(&genesis);
    let mut log_hash = log::genesis_log_hash(&genesis);
    let mut last = 0;
    let mut sampled = 0;
    let mut failed: Option<String> = None;
    nd_node::logfile::scan(&dir.join("ingest.log"), |_, bytes, e| {
        if e.seq > upto || failed.is_some() {
            return Ok(());
        }
        let quotes = quotes(&mut engine);
        let sample = next_sample(&mut engine, &mut sampled, e.tick);
        let mut events = Vec::new();
        if let Err(f) = engine.apply(&e, &mut events) {
            failed = Some(format!("replaying entry {}: {f}", e.seq));
            return Ok(());
        }
        let entry_hash = nd_node::node::entry_hash_from_bytes(&e, bytes);
        let prev_log_hash = log_hash;
        log_hash = log::fold(&prev_log_hash, &entry_hash);
        let triggers = trigger_orders(&mut engine, &events);
        md.record_entry(&EntryIn {
            seq: e.seq,
            tick: e.tick,
            entry_hash,
            prev_log_hash,
            events,
            quotes,
            triggers,
            checkpoint: None,
            sample,
        });
        last = e.seq;
        Ok(())
    })
    .map_err(|e| format!("ingest log: {e}"))?;
    if let Some(f) = failed {
        return Err(f);
    }
    if last != upto {
        return Err(format!("the log ends at seq {last}, the node started at {upto}"));
    }
    if log_hash != expect_hash {
        return Err(format!("log hash at seq {upto} differs from the node's"));
    }
    Ok(md)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        seq: Seq,
        tick: Tick,
        events: Vec<Event>,
        quotes: Vec<Quotes>,
        cp: Option<Arc<SignedCheckpoint>>,
    ) -> EntryIn {
        let events = events
            .into_iter()
            .enumerate()
            .map(|(i, event)| EventRecord {
                seq,
                index: i as u16,
                event,
            })
            .collect();
        EntryIn {
            seq,
            tick,
            entry_hash: [seq as u8; 32],
            prev_log_hash: [0; 32],
            events,
            quotes,
            triggers: vec![],
            checkpoint: cp,
            sample: None,
        }
    }

    fn md() -> MarketData {
        let mut m = MarketData::new(&Genesis {
            params: Default::default(),
            markets: vec![],
            frontend_keys: vec![],
            pool_owner: [0; 20],
            pool_key: [0; 32],
            pool_seed: 0,
            oracle_key: [0; 32],
            rules: nd_engine::records::RULES_CURRENT,
        });
        m.qptl.insert(1, 100);
        m
    }

    fn accepted(order_id: OrderId, account: AccountId) -> Event {
        Event::OrderAccepted {
            order_id,
            account,
            market: 1,
            side: Side::Bid,
            price: 1_000,
            qty: 5,
            tif: TimeInForce::Ioc,
            kind: OrderKind::Limit,
            client_id: 0,
            class: OrderClass::Retail,
        }
    }

    fn fill(taker: OrderId, maker: OrderId, rpi: bool) -> Event {
        Event::Fill {
            market: 1,
            maker_order: maker,
            taker_order: taker,
            maker_account: 2,
            taker_account: 3,
            taker_side: Side::Bid,
            price: 999,
            qty: 5,
            rpi,
        }
    }

    #[test]
    fn parked_taker_fill_gets_quotes_and_timing() {
        let mut m = md();
        let q = Quotes {
            market: 1,
            bid: Some(990),
            ask: Some(1_000),
            mark: Some(995),
            funding: 0,
        };
        m.record_entry(&entry(
            5,
            1_000,
            vec![Event::TxParked {
                account: 3,
                order_class: OrderClass::Retail,
                effective_tick: 1_200,
            }],
            vec![q],
            None,
        ));
        let id = order_id(5, 0);
        m.record_entry(&entry(6, 1_100, vec![], vec![q], None));
        let cp = Arc::new(SignedCheckpoint {
            checkpoint: Checkpoint {
                last_seq: 8,
                tick: 1_300,
                log_hash: [9; 32],
            },
            sig: [0; 64],
        });
        m.record_entry(&entry(
            7,
            1_201,
            vec![accepted(id, 3), fill(id, 77, true), fill(order_id(5, 1), 78, false)],
            vec![q],
            Some(cp.clone()),
        ));
        m.record_entry(&entry(8, 1_250, vec![], vec![q], Some(cp)));
        let r = m.receipt_json(7, &[1; 32]);
        let f = &r["fills"][0];
        assert_eq!(
            (f["best_bid"].as_u64(), f["best_ask"].as_u64(), f["mark"].as_u64()),
            (Some(990), Some(1_000), Some(995))
        );
        assert_eq!(f["rpi"], json!(true));
        assert_eq!(
            r["timing"],
            json!({ "sequenced": 1_000, "released": 1_200, "filled": 1_201, "parked": true })
        );
        assert_eq!(r["later"].as_array().map(Vec::len), Some(1));
        assert_eq!(r["fills"][1]["book_moved"], json!(false));
        let o = m.order_json(id);
        assert_eq!(o["placed_seq"], json!(5));
        assert_eq!(o["accepted_seq"], json!(7));
        assert_eq!(o["fills"][0]["seq"], json!(7));
        let r5 = m.receipt_json(5, &[1; 32]);
        assert_eq!(r5["checkpoint"]["last_seq"], json!(8));
        assert_eq!(r5["later"].as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn same_result_split_or_whole() {
        let q = Quotes {
            market: 1,
            bid: Some(990),
            ask: Some(1_000),
            mark: Some(995),
            funding: 7,
        };
        let es: Vec<EntryIn> = (1..=6)
            .map(|s| {
                entry(
                    s,
                    s * 70_000,
                    vec![
                        Event::MarkUpdated {
                            market: 1,
                            index: 990 + s,
                            mark: 990 + s,
                        },
                        accepted(order_id(s, 0), 3),
                        fill(order_id(s, 0), 1, false),
                    ],
                    vec![q],
                    None,
                )
            })
            .collect();
        let mut whole = md();
        es.iter().for_each(|e| whole.record_entry(e));
        let mut split = md();
        es[..3].iter().for_each(|e| split.record_entry(e));
        es[3..].iter().for_each(|e| split.record_entry(e));
        assert_eq!(
            whole.candles_json(1, 1, 100, None, CandleSource::Mark),
            split.candles_json(1, 1, 100, None, CandleSource::Mark)
        );
        assert_eq!(
            whole.candles_json(1, 60, 100, None, CandleSource::Mark),
            split.candles_json(1, 60, 100, None, CandleSource::Mark)
        );
        assert_eq!(
            whole.candles_json(1, 1, 100, None, CandleSource::Last),
            split.candles_json(1, 1, 100, None, CandleSource::Last)
        );
        assert_eq!(whole.funding_json(1, 100), split.funding_json(1, 100));
        assert_eq!(whole.funding_json(1, 100)["points"].as_array().map(Vec::len), Some(6));
        assert_eq!(whole.history_json(3, 100), split.history_json(3, 100));
        assert_eq!(whole.receipt_json(2, &[0; 32]), split.receipt_json(2, &[0; 32]));
    }

    fn marked(seq: Seq, tick: Tick, mark: Price) -> EntryIn {
        let q = Quotes {
            market: 1,
            bid: None,
            ask: None,
            mark: Some(mark),
            funding: seq as i64,
        };
        entry(
            seq,
            tick,
            vec![
                Event::MarkUpdated {
                    market: 1,
                    index: mark,
                    mark,
                },
                accepted(order_id(seq, 0), 3),
                fill(order_id(seq, 0), 1, false),
            ],
            vec![q],
            None,
        )
    }

    #[test]
    fn cached_24h_stats_match_a_full_pass() {
        let day0 = 300 * DAY;
        let series = Series {
            minutes: (0..3_000u64)
                .map(|i| Bar {
                    t: day0 - DAY + i * MINUTE,
                    o: 1_000 + i % 37,
                    h: 1_050 + i % 41,
                    l: 950 - i % 29,
                    c: 1_001,
                    v: 0,
                })
                .collect(),
            hours: Vec::new(),
        };
        let mut m = md();
        let mut seed = 7u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed >> 33
        };
        let mut tick = day0;
        for seq in 1..3_000u64 {
            tick += 1 + next() % 90_000;
            let mut events = Vec::new();
            if next() % 3 != 0 {
                let p = 900 + next() % 300;
                events.push(Event::MarkUpdated {
                    market: 1,
                    index: p,
                    mark: p,
                });
            }
            if next() % 2 == 0 {
                events.push(accepted(order_id(seq, 0), 3));
                events.push(fill(order_id(seq, 0), 1, false));
            }
            m.record_entry(&entry(seq, tick, events, vec![], None));
            if seq % 7 == 0 {
                for (at, f) in [(tick, Some(&series)), (tick, None), (tick + 3 * MINUTE, Some(&series))] {
                    assert_eq!(
                        m.stats_24h(1, at, 1_000, 0.1, f),
                        m.stats_24h_plain(1, at, 1_000, 0.1, f),
                        "seq {seq}"
                    );
                }
            }
        }
    }

    #[test]
    fn candles_page_back_from_a_time() {
        let bar = |t: Tick, c: Price| Bar {
            t,
            o: c,
            h: c + 10,
            l: c - 10,
            c: c + 1,
            v: 0,
        };
        let start = 500 * HOUR;
        let mut m = md();
        m.record_entry(&marked(1, start + 100 * MINUTE + 5_000, 2_000));
        let fill = Series {
            minutes: (0..100).map(|i| bar(start + i * MINUTE, 1_000 + i)).collect(),
            hours: vec![],
        };
        let times = |v: &Value| -> Vec<Tick> {
            let c = v["candles"].as_array().unwrap();
            c.iter().map(|x| x["t"].as_u64().unwrap()).collect()
        };

        let newest = m.candles_page(1, 1, 40, None, Some(&fill), CandleSource::Mark);
        assert_eq!(newest, m.candles_json(1, 1, 40, Some(&fill), CandleSource::Mark));
        let t = times(&newest);
        assert_eq!(
            (t.len(), t[39], newest["more"].as_bool()),
            (40, start + 100 * MINUTE, Some(true))
        );

        let older = m.candles_page(1, 1, 40, Some(t[0]), Some(&fill), CandleSource::Mark);
        let o = times(&older);
        assert_eq!(
            (o.len(), o[39] + MINUTE, older["more"].as_bool()),
            (40, t[0], Some(true))
        );

        let last = m.candles_page(1, 1, 40, Some(o[0]), Some(&fill), CandleSource::Mark);
        let l = times(&last);
        assert_eq!((l.len(), l[0], last["more"].as_bool()), (21, start, Some(false)));
        let none = m.candles_page(1, 1, 40, Some(start), Some(&fill), CandleSource::Mark);
        assert_eq!((times(&none).len(), none["more"].as_bool()), (0, Some(false)));

        let five = m.candles_page(1, 5, 10, Some(start + 50 * MINUTE), Some(&fill), CandleSource::Mark);
        let f = times(&five);
        assert_eq!((f.len(), f[0], f[9]), (10, start, start + 45 * MINUTE));
    }

    #[test]
    fn backfill_shows_only_where_the_exchange_has_no_candle() {
        let bar = |t: Tick, c: Price| Bar {
            t,
            o: c,
            h: c + 10,
            l: c - 10,
            c: c + 1,
            v: 0,
        };
        let h0 = 500 * HOUR;
        let start = h0 + 2 * HOUR + 30 * MINUTE;
        let mut m = md();
        m.record_entry(&marked(1, start + 5_000, 2_000));
        m.record_entry(&marked(2, start + MINUTE + 5_000, 2_010));
        m.record_entry(&marked(3, start + 4 * MINUTE + 5_000, 2_020));
        let fill = Series {
            minutes: (-60i64..5)
                .map(|i| bar((start as i64 + i * MINUTE as i64) as Tick, 1_000 + (i + 60) as Price))
                .collect(),
            hours: (0..3).map(|i| bar(h0 + i * HOUR, 900 + i * 10)).collect(),
        };

        let v = m.candles_json(1, 1, 1_500, Some(&fill), CandleSource::Mark);
        assert_eq!(v["own_since"], json!(start + 5_000));
        let c = v["candles"].as_array().unwrap();
        assert_eq!(c.len(), 65);
        let flags: Vec<bool> = c[58..].iter().map(|x| x["backfill"].as_bool().unwrap()).collect();
        assert_eq!(flags, [true, true, false, false, true, true, false]);
        assert_eq!(
            (c[59]["c"].as_u64(), c[59]["volume"].as_u64(), c[59]["trades"].as_u64()),
            (Some(1_060), Some(0), Some(0))
        );
        assert_eq!(
            (c[60]["o"].as_u64(), c[60]["volume"].as_u64(), c[60]["trades"].as_u64()),
            (Some(2_000), Some(5), Some(1))
        );
        assert_eq!((c[64]["o"].as_u64(), c[64]["l"].as_u64()), (Some(2_020), Some(2_020)));
        assert_eq!(
            m.candles_json(1, 1, 1_500, None, CandleSource::Mark)["candles"]
                .as_array()
                .map(Vec::len),
            Some(3)
        );

        let v = m.candles_json(1, 15, 2, Some(&fill), CandleSource::Mark);
        let c = v["candles"].as_array().unwrap();
        assert_eq!(
            (c[0]["backfill"].as_bool(), c[1]["backfill"].as_bool()),
            (Some(true), Some(false))
        );
        assert_eq!(
            (
                c[1]["t"].as_u64(),
                c[1]["o"].as_u64(),
                c[1]["c"].as_u64(),
                c[1]["volume"].as_u64()
            ),
            (Some(start), Some(2_000), Some(2_020), Some(15))
        );

        let v = m.candles_json(1, 60, 1_500, Some(&fill), CandleSource::Mark);
        let c = v["candles"].as_array().unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!(
            (c[0]["backfill"].as_bool(), c[0]["o"].as_u64()),
            (Some(true), Some(900))
        );
        assert_eq!(c[2]["backfill"], json!(false));
        assert_eq!(
            (
                c[2]["t"].as_u64(),
                c[2]["o"].as_u64(),
                c[2]["l"].as_u64(),
                c[2]["h"].as_u64(),
                c[2]["c"].as_u64()
            ),
            (Some(h0 + 2 * HOUR), Some(1_030), Some(1_020), Some(2_020), Some(2_020))
        );
        assert_eq!(c[2]["volume"], json!(15));
        assert_eq!(
            m.candles_json(1, 240, 10, Some(&fill), CandleSource::Mark)["candles"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(
            m.candles_json(1, 1_440, 10, Some(&fill), CandleSource::Mark)["candles"][0]["o"],
            json!(900)
        );

        let now = start + 5 * MINUTE;
        let s = m.stats_24h(1, now, 2_020, 0.1, Some(&fill));
        assert_eq!(
            (
                s["partial_backfill"].as_bool(),
                s["open"].as_u64(),
                s["low"].as_u64(),
                s["high"].as_u64()
            ),
            (Some(true), Some(1_000), Some(990), Some(2_020))
        );
        assert_eq!(
            (
                s["volume_lots"].as_u64(),
                s["trades"].as_u64(),
                s["since"].as_u64(),
                s["change"].as_i64()
            ),
            (Some(15), Some(3), Some(start), Some(1_020))
        );
        let s = m.stats_24h(1, now, 2_020, 0.1, None);
        assert_eq!(
            (s["partial_backfill"].as_bool(), s["open"].as_u64(), s["low"].as_u64()),
            (Some(false), Some(2_000), Some(2_000))
        );
        let s = m.stats_24h(1, now + DAY, 2_020, 0.1, Some(&fill));
        assert_eq!(
            (
                s["partial_backfill"].as_bool(),
                s["open"].as_u64(),
                s["volume_lots"].as_u64()
            ),
            (Some(false), None, Some(0))
        );
    }

    #[test]
    fn idle_equity_is_stored_once_and_read_back_a_minute_apart() {
        let mut m = md();
        let sample = |minute: Tick, e: i128| Sample {
            minute,
            accounts: if e > 0 {
                vec![AccountSample {
                    account: 3,
                    equity: e,
                    collateral: e as i64,
                    unrealized: 0,
                }]
            } else {
                vec![]
            },
            pool_nav: 0,
            pool_shares: 0,
        };
        for k in 1..=5 {
            m.record_sample(&sample(k * MINUTE, 50));
        }
        m.record_sample(&sample(6 * MINUTE, 70));
        m.record_sample(&sample(7 * MINUTE, 0));
        assert_eq!(m.equity[&3].len(), 3, "a point per change: 50, 70, then empty");
        let eq = m.equity_json(3, 100);
        let got: Vec<(u64, &str)> = eq["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["t"].as_u64().unwrap() / MINUTE, p["equity"].as_str().unwrap()))
            .collect();
        assert_eq!(
            got,
            vec![
                (1, "50"),
                (2, "50"),
                (3, "50"),
                (4, "50"),
                (5, "50"),
                (6, "70"),
                (7, "0")
            ]
        );
        let last2: Vec<u64> = m.equity_json(3, 2)["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["t"].as_u64().unwrap() / MINUTE)
            .collect();
        assert_eq!(last2, vec![6, 7]);
    }

    #[test]
    fn equity_transfers_and_pool_history() {
        let mut m = md();
        let s = |minute: Tick, e: i128| {
            Some(Arc::new(Sample {
                minute,
                accounts: vec![AccountSample {
                    account: 3,
                    equity: e,
                    collateral: 50,
                    unrealized: e - 50,
                }],
                pool_nav: e,
                pool_shares: 40,
            }))
        };
        let mut a = entry(
            1,
            60_000,
            vec![Event::Credited { account: 3, amount: 50 }],
            vec![],
            None,
        );
        a.sample = s(60_000, 50);
        m.record_entry(&a);
        let deposit = Event::PoolDeposited {
            account: 3,
            amount: 9,
            shares: 9,
            nav: 31,
            total_shares: 31,
            unlock: 99,
        };
        let mut b = entry(
            2,
            61_000,
            vec![
                Event::Withdrawal {
                    account: 3,
                    owner: [0; 20],
                    amount: 7,
                },
                deposit,
            ],
            vec![],
            None,
        );
        b.sample = s(60_000, 99);
        m.record_entry(&b);
        let mut c = entry(
            3,
            120_000,
            vec![Event::PoolRedeemed {
                account: 4,
                shares: 4,
                amount: 5,
                nav: 40,
                total_shares: 40,
            }],
            vec![],
            None,
        );
        c.sample = s(120_000, 60);
        m.record_entry(&c);
        let eq = m.equity_json(3, 100);
        assert_eq!(
            eq["points"],
            json!([
                { "t": 60_000, "equity": "50", "collateral": "50", "unrealized_pnl": "0" },
                { "t": 120_000, "equity": "60", "collateral": "50", "unrealized_pnl": "10" },
            ])
        );
        assert_eq!(m.equity_json(3, 1)["points"].as_array().map(Vec::len), Some(1));
        let t = m.transfers_json(3, 100);
        assert_eq!(
            (t["transfers"][0]["kind"].as_str(), t["transfers"][1]["kind"].as_str()),
            (Some("withdraw"), Some("deposit"))
        );
        let p = m.pool_history_json(100, Some(3));
        assert_eq!(p["account"]["flows"].as_array().map(Vec::len), Some(1));
        assert_eq!(p["account"]["flows"][0]["kind"], json!("deposit"));
        assert_eq!(
            p["nav_history"][1],
            json!({ "t": 120_000, "nav": "60", "share_price": 1.5 })
        );
        assert_eq!(p["flows"][0]["kind"], json!("redeem"));
        assert_eq!(p["flows"][0]["amount"], json!(5));
    }

    #[test]
    fn funding_is_sampled_once_a_minute() {
        let mut m = md();
        for (seq, tick) in [(1, 60_000), (2, 90_000), (3, 119_000), (4, 125_000)] {
            m.record_entry(&marked(seq, tick, 1_000));
        }
        assert_eq!(
            m.funding_json(1, 100),
            json!({ "market": 1, "interval_ms": 60_000, "points": [{ "t": 60_000, "rate_ppm_hour": 3 }, { "t": 120_000, "rate_ppm_hour": 4 }] })
        );
        assert_eq!(m.funding_json(1, 1)["points"].as_array().map(Vec::len), Some(1));
        assert_eq!(m.funding_json(9, 100)["points"], json!([]));
    }

    #[test]
    fn last_candles_track_trade_prices_and_fall_back_to_mark() {
        let mut m = md();
        let fill_at = |price: Price| Event::Fill {
            market: 1,
            maker_order: 1,
            taker_order: 2,
            maker_account: 2,
            taker_account: 3,
            taker_side: Side::Bid,
            price,
            qty: 10,
            rpi: false,
        };
        m.record_entry(&entry(
            1,
            60_000,
            vec![
                Event::MarkUpdated {
                    market: 1,
                    index: 1_000,
                    mark: 1_000,
                },
                fill_at(1_050),
                fill_at(1_020),
            ],
            vec![],
            None,
        ));
        m.record_entry(&entry(
            2,
            120_000,
            vec![Event::MarkUpdated {
                market: 1,
                index: 1_010,
                mark: 1_010,
            }],
            vec![],
            None,
        ));
        m.record_entry(&entry(
            3,
            180_000,
            vec![
                Event::MarkUpdated {
                    market: 1,
                    index: 1_005,
                    mark: 1_005,
                },
                fill_at(980),
            ],
            vec![],
            None,
        ));

        let mark_v = m.candles_json(1, 1, 10, None, CandleSource::Mark);
        let mc = mark_v["candles"].as_array().unwrap();
        assert_eq!(
            (
                mc[0]["o"].as_u64(),
                mc[0]["h"].as_u64(),
                mc[0]["l"].as_u64(),
                mc[0]["c"].as_u64()
            ),
            (Some(1_000), Some(1_000), Some(1_000), Some(1_000))
        );
        assert_eq!((mc[2]["c"].as_u64(), mc[2]["l"].as_u64()), (Some(1_005), Some(1_005)));

        let last_v = m.candles_json(1, 1, 10, None, CandleSource::Last);
        let lc = last_v["candles"].as_array().unwrap();
        assert_eq!(
            (
                lc[0]["o"].as_u64(),
                lc[0]["h"].as_u64(),
                lc[0]["l"].as_u64(),
                lc[0]["c"].as_u64()
            ),
            (Some(1_050), Some(1_050), Some(1_020), Some(1_020))
        );
        assert_eq!(
            (
                lc[1]["o"].as_u64(),
                lc[1]["h"].as_u64(),
                lc[1]["l"].as_u64(),
                lc[1]["c"].as_u64()
            ),
            (Some(1_020), Some(1_020), Some(1_010), Some(1_010))
        );
        assert_eq!(
            (
                lc[2]["o"].as_u64(),
                lc[2]["h"].as_u64(),
                lc[2]["l"].as_u64(),
                lc[2]["c"].as_u64()
            ),
            (Some(1_010), Some(1_010), Some(980), Some(980))
        );
    }
}
