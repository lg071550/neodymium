use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::ws::Utf8Bytes;
use nd_engine::store::Store;
use nd_node::logfile::SparseIndex;
use nd_node::node::{BlockTail, LogTail, Node, Sealed};
use nd_types::*;
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};

use crate::backfill::Backfill;
use crate::json;
use crate::market_data::{self, EntryIn, MarketData, Quotes, Sample};
use crate::setup::MARKETS;

#[derive(Clone, Debug)]
pub struct Gate {
    inflight: Arc<AtomicUsize>,
    cap: usize,
}

#[derive(Debug)]
pub struct Permit(Arc<AtomicUsize>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Gate {
    pub const DEFAULT_CAP: usize = 10_000;

    pub const READ_CAP: usize = 256;

    pub fn new(cap: usize) -> Self {
        Self {
            inflight: Arc::default(),
            cap,
        }
    }

    pub fn try_acquire(&self) -> Option<Permit> {
        if self.inflight.fetch_add(1, Ordering::AcqRel) >= self.cap {
            self.inflight.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(Permit(self.inflight.clone()))
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAP)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Auth {
    pub key: Option<PubKey>,

    pub frontend_registered: bool,

    pub owner: Option<Address>,
    pub owner_domain: Hash,
}

pub enum Request {
    Gated(Permit, Box<Request>),
    Auth {
        account: AccountId,
        key_slot: u8,
        frontend: Option<PubKey>,
        reply: oneshot::Sender<Auth>,
    },
    Entry {
        body: EntryBody,
        reply: Option<oneshot::Sender<Value>>,
    },
    Account {
        account: AccountId,
        reply: oneshot::Sender<Value>,
    },
    Owner {
        owner: Address,
        sub: u8,
        reply: oneshot::Sender<Value>,
    },
    History {
        account: AccountId,
        limit: usize,
        reply: oneshot::Sender<Value>,
    },
    Candles {
        market: MarketId,
        minutes: u64,
        limit: usize,
        before: Option<Tick>,
        source: market_data::CandleSource,
        reply: oneshot::Sender<Value>,
    },
    Receipt {
        seq: Seq,
        reply: oneshot::Sender<Value>,
    },
    Order {
        order_id: OrderId,
        reply: oneshot::Sender<Value>,
    },
    Funding {
        market: MarketId,
        limit: usize,
        reply: oneshot::Sender<Value>,
    },
    Equity {
        account: AccountId,
        limit: usize,
        reply: oneshot::Sender<Value>,
    },
    Transfers {
        account: AccountId,
        limit: usize,
        reply: oneshot::Sender<Value>,
    },
    Pool {
        limit: usize,
        account: Option<AccountId>,
        reply: oneshot::Sender<Value>,
    },
    Vaults {
        settled: bool,
        reply: oneshot::Sender<Value>,
    },
    Vault {
        id: VaultId,
        reply: oneshot::Sender<Value>,
    },
    VaultHolder {
        id: VaultId,
        account: AccountId,
        reply: oneshot::Sender<Value>,
    },
    VaultQueue {
        id: VaultId,
        reply: oneshot::Sender<Value>,
    },
    Insurance {
        reply: oneshot::Sender<Value>,
    },
    Rebuilt(Result<Box<MarketData>, String>),
    Backfill(Box<Backfill>),
}

pub use crate::market_data::{HISTORY, RECEIPTS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OracleParams {
    pub key: PubKey,
    pub max_age_ms: u64,
    pub max_ahead_ms: u64,
    pub markets: usize,
}

pub struct SnapshotData {
    pub seq: Seq,
    pub inbox_count: Option<u64>,

    pub value: Value,

    pub markets: Vec<Arc<Value>>,
    pub marks: Vec<(MarketId, Price)>,
    pub oracle: Option<OracleParams>,
    markets_bytes: OnceLock<Bytes>,
    ws_frame: OnceLock<Utf8Bytes>,
}

struct Wire<'a>(&'a SnapshotData);

impl serde::Serialize for Wire<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        struct Markets<'a>(&'a [Arc<Value>]);
        impl serde::Serialize for Markets<'_> {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                let mut seq = s.serialize_seq(Some(self.0.len()))?;
                for m in self.0 {
                    seq.serialize_element(&**m)?;
                }
                seq.end()
            }
        }
        let Some(obj) = self.0.value.as_object() else {
            return self.0.value.serialize(s);
        };
        let mut map = s.serialize_map(Some(obj.len() + 1))?;
        let mut markets_done = false;
        for (k, v) in obj {
            if !markets_done && k.as_str() > "markets" {
                map.serialize_entry("markets", &Markets(&self.0.markets))?;
                markets_done = true;
            }
            map.serialize_entry(k, v)?;
        }
        if !markets_done {
            map.serialize_entry("markets", &Markets(&self.0.markets))?;
        }
        map.end()
    }
}

impl SnapshotData {
    pub fn empty() -> Arc<Self> {
        Self::new_parts(0, None, Value::Null, Vec::new(), Vec::new(), None)
    }

    pub fn new(seq: Seq, inbox_count: u64, value: Value) -> Arc<Self> {
        Self::new_parts(seq, Some(inbox_count), value, Vec::new(), Vec::new(), None)
    }

    pub fn new_parts(
        seq: Seq,
        inbox_count: Option<u64>,
        value: Value,
        markets: Vec<Arc<Value>>,
        marks: Vec<(MarketId, Price)>,
        oracle: Option<OracleParams>,
    ) -> Arc<Self> {
        Arc::new(Self {
            seq,
            inbox_count,
            value,
            markets,
            marks,
            oracle,
            markets_bytes: OnceLock::new(),
            ws_frame: OnceLock::new(),
        })
    }

    pub fn market(&self, id: MarketId) -> Option<&Value> {
        self.markets
            .iter()
            .map(|m| &**m)
            .find(|m| m["id"].as_u64() == Some(id as u64))
    }

    pub fn mark(&self, id: MarketId) -> Option<Price> {
        self.marks.iter().find(|m| m.0 == id).map(|m| m.1).filter(|&p| p > 0)
    }

    pub fn markets_bytes(&self) -> Bytes {
        self.markets_bytes
            .get_or_init(|| Bytes::from(serde_json::to_vec(&Wire(self)).unwrap_or_else(|_| b"null".to_vec())))
            .clone()
    }

    pub fn ws_frame(&self) -> Utf8Bytes {
        self.ws_frame
            .get_or_init(|| {
                let body = self.markets_bytes();
                let mut s = String::with_capacity(28 + body.len());
                s.push_str("{\"type\":\"Snapshot\",\"data\":");
                s.push_str(std::str::from_utf8(&body).unwrap_or("null"));
                s.push('}');
                Utf8Bytes::from(s)
            })
            .clone()
    }
}

pub type Snapshot = tokio::sync::watch::Sender<Arc<SnapshotData>>;

pub struct ReplicationLog {
    pub genesis: Vec<u8>,
    pub operator: PubKey,
    pub checkpoint: Option<SignedCheckpoint>,
    dir: PathBuf,

    tail: VecDeque<Bytes>,
    first_seq: Seq,
    last_seq: Seq,
    index: SparseIndex,

    headers: VecDeque<SignedBlockHeader>,
    first_header: u64,
    header_count: u64,
    block_index: SparseIndex,
}

pub const TAIL_ENTRIES: usize = nd_node::node::TAIL_ENTRIES;

pub const TAIL_HEADERS: usize = 50_000;

pub enum Span<T> {
    Memory(Vec<T>),

    Disk {
        path: PathBuf,
        start: (u64, u64),
        from: u64,
        to: u64,
        max: usize,
    },
}

impl ReplicationLog {
    pub fn new(genesis: Vec<u8>, operator: PubKey, dir: PathBuf, log: LogTail, blocks: BlockTail) -> Self {
        let first_seq = log.last_seq + 1 - log.entries.len() as Seq;
        let first_header = blocks.count - blocks.headers.len() as u64;
        Self {
            genesis,
            operator,
            checkpoint: None,
            dir,
            tail: log.entries.into_iter().map(Bytes::from).collect(),
            first_seq,
            last_seq: log.last_seq,
            index: log.index,
            headers: blocks.headers,
            first_header,
            header_count: blocks.count,
            block_index: blocks.index,
        }
    }

    pub fn last_seq(&self) -> Seq {
        self.last_seq
    }

    pub fn header_count(&self) -> u64 {
        self.header_count
    }

    pub fn release(&mut self, sealed: &mut Sealed) {
        for o in &mut sealed.outputs {
            debug_assert_eq!(o.entry.seq, self.last_seq + 1);
            self.index.note(o.entry.seq - 1, o.log_offset);
            self.tail.push_back(Bytes::from(std::mem::take(&mut o.bytes)));
            self.last_seq = o.entry.seq;
        }
        while self.tail.len() > TAIL_ENTRIES {
            self.tail.pop_front();
            self.first_seq += 1;
        }
        for ((h, _), &at) in sealed.blocks.iter().zip(&sealed.block_offsets) {
            self.block_index.note(self.header_count, at);
            self.headers.push_back(h.clone());
            self.header_count += 1;
        }
        while self.headers.len() > TAIL_HEADERS {
            self.headers.pop_front();
            self.first_header += 1;
        }
        self.checkpoint = Some(sealed.checkpoint.clone());
    }

    pub fn entries(&self, from: Seq, max: usize) -> Span<Bytes> {
        let from = from.max(1);
        if from > self.last_seq || max == 0 {
            return Span::Memory(Vec::new());
        }
        if from >= self.first_seq {
            let at = (from - self.first_seq) as usize;
            return Span::Memory(self.tail.range(at..).take(max).cloned().collect());
        }
        Span::Disk {
            path: self.dir.join("ingest.log"),
            start: self.index.seek(from - 1),
            from,
            to: self.last_seq,
            max,
        }
    }

    pub fn headers(&self, from: u64, max: usize) -> Span<SignedBlockHeader> {
        if from >= self.header_count || max == 0 {
            return Span::Memory(Vec::new());
        }
        if from >= self.first_header {
            let at = (from - self.first_header) as usize;
            return Span::Memory(self.headers.range(at..).take(max).cloned().collect());
        }
        Span::Disk {
            path: self.dir.clone(),
            start: self.block_index.seek(from),
            from,
            to: self.header_count - 1,
            max,
        }
    }
}

impl Span<Bytes> {
    pub fn load(self) -> std::io::Result<Vec<Bytes>> {
        match self {
            Span::Memory(v) => Ok(v),
            Span::Disk {
                path,
                start,
                from,
                to,
                max,
            } => Ok(nd_node::logfile::read_range_at(&path, start, from, to, max)?
                .into_iter()
                .map(Bytes::from)
                .collect()),
        }
    }
}

impl Span<SignedBlockHeader> {
    pub fn load(self) -> std::io::Result<Vec<SignedBlockHeader>> {
        match self {
            Span::Memory(v) => Ok(v),
            Span::Disk {
                path,
                start,
                from,
                to,
                max,
            } => nd_node::node::read_headers_at(&path, start, from, max.min((to + 1 - from) as usize)),
        }
    }
}

pub type Replication = Arc<RwLock<ReplicationLog>>;

#[derive(Clone, Debug)]
pub struct Published {
    pub owner: Option<AccountId>,
    pub public: bool,
    pub text: Utf8Bytes,
}

pub fn unix_ms() -> Tick {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as Tick)
}

pub struct Core {
    node: Node,
    rx: Receiver<Request>,
    snapshot: Snapshot,
    events: broadcast::Sender<Published>,
    waiting: BTreeMap<Seq, oneshot::Sender<Value>>,
    replication: Replication,
    md: MarketData,
    pre: HashMap<Seq, (Vec<Quotes>, Option<Arc<Sample>>)>,
    sampled: Tick,
    rebuilding: Option<Vec<EntryIn>>,
    backfill: Backfill,
    market_index: HashMap<MarketId, usize>,
    market_cache: Vec<Arc<Value>>,
    all_markets_dirty: bool,
    last_stats_minute: Tick,
    last_funding_sample: Tick,

    positioned: BTreeSet<AccountId>,
    last_rescan: Option<Instant>,

    publish_due: bool,
}

const RESCAN: Duration = Duration::from_secs(2);

const DRAIN_BUDGET: Duration = Duration::from_millis(20);

const POOL_MEMBERS: [AccountId; 4] = [
    POOL_ACCOUNT,
    NLPV_CRYPTO_ACCOUNT,
    NLPV_TRADFI_ACCOUNT,
    NLPV_LIQUIDATOR_ACCOUNT,
];

fn pool_state<S: Store, V: nd_engine::SigPolicy>(engine: &mut nd_engine::Engine<S, V>, seq: Seq, tick: Tick) -> Value {
    let equity = engine.pool_equity();
    let Some(v) = engine.store.vault(NLPV_VAULT_ID) else {
        return json!({"type":"PoolUnavailable"});
    };
    let peak = (v.peak_equity as i128).max(equity);
    let brake = v.params.drawdown_brake_bps as i128;
    let unwind = v.unwind;
    let braked = equity <= 0 || (brake > 0 && equity < peak * (10_000 - brake) / 10_000);
    let mut orders = BTreeMap::<MarketId, [[u64; 2]; 4]>::new();
    let mut pending = 0i128;
    let mut margin = 0u128;
    let mut pnl = 0i128;
    for (i, a) in POOL_MEMBERS.into_iter().enumerate() {
        if engine.store.ledger(a).is_none() {
            return json!({"type":"PoolUnavailable"});
        }
        for p in engine.position_margins(a) {
            pending += p.pending_funding as i128;
            pnl += p.unrealized;
            margin += p.initial;
        }
        let Some(act) = engine.store.activity(a) else {
            return json!({"type":"PoolUnavailable"});
        };
        for k in act.open_orders.iter().map(|o| o.key).collect::<Vec<_>>() {
            let Some(o) = engine.store.book_get(&k) else {
                return json!({"type":"PoolUnavailable"});
            };
            let side = usize::from(k.book.side() == Side::Ask);
            orders.entry(k.market).or_default()[i][side] += o.remaining;
        }
    }
    let mut markets = Vec::new();
    for m in engine.store.globals().markets.clone() {
        let positions = POOL_MEMBERS.map(|a| engine.store.ledger(a).expect("pool member").position(m));
        let stale = engine.is_stale(m);
        let protection = engine
            .store
            .activity(POOL_ACCOUNT)
            .and_then(|a| a.mmp(m))
            .and_then(|state| {
                let c = state.config?;
                let w = state.window.totals_all(tick);
                Some(json!({
                    "config": [c.window_ms, c.qty_limit, c.fill_limit, c.freeze_ms, c.notional_limit, c.delta_limit],
                    "qty": w.qty, "delta": w.delta, "frozen_until": state.frozen_until
                }))
            });
        let Some(mk) = engine.store.market(m) else {
            return json!({"type":"PoolUnavailable"});
        };
        let mut ids = [[0u64; 3]; 4];
        let mut remaining = [[[0u64; 2]; 3]; 4];
        for l in &mk.ladders {
            if let Some(i) = POOL_MEMBERS.iter().position(|a| *a == l.account) {
                let slot = l.spec.slot as usize;
                ids[i][slot] = l.id;
                let (b, a) = l.totals();
                remaining[i][slot] = [b, a];
            }
        }
        markets.push(json!({"market":m,"class":crate::setup::listing(m).map_or("unknown",|l|l.class.name()),
            "mark":mk.mark,"index":mk.index,"priced_at":mk.oracle_tick,"stale":stale,
            "session_open":mk.session_open,"max_qty":mk.config.max_qty,"qptl":mk.config.quote_per_tick_lot,
            "positions":positions,"net":positions.iter().sum::<i64>(),"gross":positions.iter().map(|p|p.unsigned_abs()).sum::<u64>(),
            "orders":orders.remove(&m).unwrap_or_default(),"ids":ids,"remaining":remaining,"mmp":protection}));
    }
    json!({"type":"PoolState","seq":seq,"tick":tick,"rules":engine.rules(),"equity":equity.to_string(),
        "pending_funding":pending.to_string(),"margin_in_use":margin.to_string(),"unrealized_pnl":(pnl+pending).to_string(),
        "braked":braked,"unwind":unwind,"markets":markets})
}

impl Core {
    pub fn new(
        node: Node,
        rx: Receiver<Request>,
        snapshot: Snapshot,
        events: broadcast::Sender<Published>,
        replication: Replication,
        genesis: &nd_engine::records::Genesis,
        rebuilding: bool,
    ) -> Self {
        let market_index = MARKETS.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
        Self {
            node,
            rx,
            snapshot,
            events,
            waiting: BTreeMap::new(),
            replication,
            md: MarketData::new(genesis),
            pre: HashMap::new(),
            sampled: 0,
            rebuilding: rebuilding.then(Vec::new),
            backfill: Backfill::default(),
            market_index,
            market_cache: Vec::new(),
            all_markets_dirty: true,
            last_stats_minute: 0,
            last_funding_sample: 0,
            positioned: BTreeSet::new(),
            last_rescan: None,
            publish_due: false,
        }
    }

    fn submit(&mut self, body: EntryBody, tick: Tick) -> Seq {
        let at = tick.max(self.node.last_tick());
        let has_due = self.node.next_due().is_some_and(|d| d < at);
        let funding_due = self.last_funding_sample == 0 || at / 1_000 != self.last_funding_sample / 1_000;
        let quotes = if has_due || funding_due {
            self.last_funding_sample = at;
            market_data::quotes(self.node.engine())
        } else {
            let mut needed: Vec<MarketId> = Vec::new();
            match &body {
                EntryBody::Tx(tx) => {
                    for a in &tx.body.actions {
                        if let Action::Place(o) = a
                            && !needed.contains(&o.market)
                        {
                            needed.push(o.market);
                        }
                    }
                }
                EntryBody::Oracle(b) => {
                    let engine = self.node.engine();
                    for p in &b.batch.prices {
                        if engine.store.market(p.market).is_some_and(|m| !m.triggers.is_empty())
                            && !needed.contains(&p.market)
                        {
                            needed.push(p.market);
                        }
                    }
                }
                EntryBody::Liquidate { account } => {
                    if let Some(l) = self.node.engine().store.ledger(*account) {
                        for p in &l.positions {
                            if !needed.contains(&p.market) {
                                needed.push(p.market);
                            }
                        }
                    }
                }
                _ => {}
            }
            if needed.is_empty() {
                Vec::new()
            } else {
                market_data::quotes_for(self.node.engine(), &needed)
            }
        };
        let sample = market_data::next_sample(self.node.engine(), &mut self.sampled, at);
        let seq = self.node.submit(body, tick);
        self.pre.insert(seq, (quotes, sample));
        seq
    }

    fn now(&self) -> Tick {
        unix_ms().max(self.node.last_tick())
    }

    fn idle_wait(&mut self) -> Duration {
        if self.node.has_pending() || self.publish_due {
            return Duration::ZERO;
        }
        let now = self.now();
        let last = self.node.last_tick();
        let mut until = if now / 100 != last / 100 {
            now
        } else {
            (now / 100 + 1) * 100
        };
        if let Some(d) = self.node.next_due() {
            until = until.min(d.saturating_add(1));
        }
        Duration::from_millis(until.saturating_sub(now).min(100))
    }

    pub fn run(mut self) {
        self.publish_snapshot();
        loop {
            let mut work = false;
            let wait = self.idle_wait();
            match self.rx.recv_timeout(wait) {
                Ok(r) => {
                    self.handle(r);
                    work = true;

                    let started = Instant::now();
                    for _ in 0..4_096 {
                        if started.elapsed() > DRAIN_BUDGET {
                            break;
                        }
                        match self.rx.try_recv() {
                            Ok(r) => self.handle(r),
                            Err(_) => break,
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = self.now();
            let last = self.node.last_tick();
            if self.node.next_due().is_some_and(|d| d < now) || now / 100 != last / 100 {
                self.submit(EntryBody::Tick, now);
                work = true;
            }
            if work || self.publish_due || self.node.has_pending() {
                match self.node.seal() {
                    Ok(Some(sealed)) => self.release(sealed),
                    Ok(None) => {}
                    Err(e) => panic!("sealing the log failed: {e}"),
                }
                if std::mem::take(&mut self.publish_due) {
                    self.publish_snapshot();
                }
            }
        }
    }

    fn auth(&mut self, account: AccountId, key_slot: u8, frontend: Option<PubKey>) -> Auth {
        let engine = self.node.engine();
        let key = engine
            .store
            .activity(account)
            .and_then(|a| a.keys.get(key_slot as usize).map(|k| k.pubkey));
        let owner = engine.store.ledger(account).map(|l| l.owner);
        let g = engine.store.globals();
        Auth {
            key,
            frontend_registered: frontend.is_some_and(|k| g.frontend_keys.contains(&k)),
            owner,
            owner_domain: g.params.owner_domain,
        }
    }

    fn handle(&mut self, r: Request) {
        match r {
            Request::Gated(_permit, r) => self.handle(*r),
            Request::Auth {
                account,
                key_slot,
                frontend,
                reply,
            } => {
                let _ = reply.send(self.auth(account, key_slot, frontend));
            }
            Request::Entry { body, reply } => {
                let now = self.now();
                let seq = self.submit(body, now);
                if let Some(reply) = reply {
                    self.waiting.insert(seq, reply);
                }
            }
            Request::Account { account, reply } => {
                let _ = reply.send(self.account(account));
            }
            Request::Owner { owner, sub, reply } => {
                let a = self.node.engine().account_of(&owner, sub);
                let _ = reply.send(json!({ "account": a }));
            }
            Request::History { account, limit, reply } => {
                let _ = reply.send(self.md.history_json(account, limit));
            }
            Request::Candles {
                market,
                minutes,
                limit,
                before,
                source,
                reply,
            } => {
                let _ = reply.send(self.md.candles_page(
                    market,
                    minutes,
                    limit,
                    before,
                    self.backfill.markets.get(&market),
                    source,
                ));
            }
            Request::Funding { market, limit, reply } => {
                let _ = reply.send(self.md.funding_json(market, limit));
            }
            Request::Receipt { seq, reply } => {
                let _ = reply.send(self.md.receipt_json(seq, &self.node.operator_pubkey()));
            }
            Request::Order { order_id, reply } => {
                let _ = reply.send(self.md.order_json(order_id));
            }
            Request::Equity { account, limit, reply } => {
                let _ = reply.send(self.md.equity_json(account, limit));
            }
            Request::Transfers { account, limit, reply } => {
                let _ = reply.send(self.md.transfers_json(account, limit));
            }
            Request::Pool { limit, account, reply } => {
                let _ = reply.send(self.pool(limit, account));
            }
            Request::Vaults { settled, reply } => {
                let _ = reply.send(self.vaults_json(settled));
            }
            Request::Vault { id, reply } => {
                let _ = reply.send(self.vault_json(id));
            }
            Request::VaultHolder { id, account, reply } => {
                let _ = reply.send(self.vault_holder_json(id, account));
            }
            Request::VaultQueue { id, reply } => {
                let _ = reply.send(self.vault_queue_json(id));
            }
            Request::Insurance { reply } => {
                let _ = reply.send(self.insurance_json());
            }
            Request::Rebuilt(result) => self.rebuilt(result),
            Request::Backfill(b) => {
                self.backfill = *b;
                self.all_markets_dirty = true;
                self.publish_due = true;
            }
        }
    }

    #[inline]
    fn market_bit(&self, m: MarketId) -> u64 {
        self.market_index
            .get(&m)
            .map_or(0, |&i| if i < 64 { 1u64 << i } else { 0 })
    }

    fn release(&mut self, mut sealed: Sealed) {
        if let Ok(mut r) = self.replication.write() {
            r.release(&mut sealed);
        }
        let checkpoint = Arc::new(sealed.checkpoint.clone());
        let mut marks_moved = false;
        let mut book_dirty = 0u64;
        let mut trades_dirty = 0u64;
        let mut meta_dirty = 0u64;
        let has_listeners = self.events.receiver_count() > 0;
        for out in &sealed.outputs {
            let tick = out.entry.tick;
            let (quotes, sample) = self.pre.remove(&out.entry.seq).unwrap_or_default();
            let input = EntryIn {
                seq: out.entry.seq,
                tick,
                entry_hash: out.ack.entry_hash,
                prev_log_hash: out.prev_log_hash,
                events: out.events.clone(),
                quotes,
                triggers: market_data::trigger_orders(self.node.engine(), &out.events),
                checkpoint: Some(checkpoint.clone()),
                sample,
            };
            self.md.record_entry(&input);
            if let Some(buffer) = &mut self.rebuilding {
                buffer.push(input);
            }
            for rec in &out.events {
                match rec.event {
                    Event::MarkUpdated { market, .. }
                    | Event::SessionChanged { market, .. }
                    | Event::FundingAccrued { market, .. }
                    | Event::PoolTakeover { market, .. }
                    | Event::AutoDeleveraged { market, .. } => {
                        if matches!(rec.event, Event::MarkUpdated { .. }) {
                            marks_moved = true;
                        }
                        meta_dirty |= self.market_bit(market);
                    }
                    Event::Fill {
                        market,
                        rpi,
                        maker_account,
                        taker_account,
                        ..
                    } => {
                        self.positioned.insert(maker_account);
                        self.positioned.insert(taker_account);
                        let b = self.market_bit(market);
                        trades_dirty |= b;
                        meta_dirty |= b;
                        if !rpi {
                            book_dirty |= b;
                        }
                    }
                    Event::LadderSet { market, .. }
                    | Event::LadderCleared { market, .. }
                    | Event::OrderCancelled { market, .. }
                    | Event::OrderAccepted { market, .. } => {
                        book_dirty |= self.market_bit(market);
                    }
                    Event::OrderAmended { order_id, .. } => {
                        book_dirty |= self.md.order_market(order_id).map_or(u64::MAX, |m| self.market_bit(m));
                    }
                    Event::ParamChanged { .. } => self.all_markets_dirty = true,
                    _ => {}
                }
            }
            let waiter = self.waiting.remove(&out.entry.seq);
            if waiter.is_some() || has_listeners {
                let events: Vec<Value> = out
                    .events
                    .iter()
                    .map(|e| {
                        let mut v = json::event(e);
                        v["tick"] = json!(tick);
                        v
                    })
                    .collect();
                if has_listeners {
                    for (rec, v) in out.events.iter().zip(&events) {
                        let text = Utf8Bytes::from(v.to_string());
                        let _ = self.events.send(Published {
                            owner: json::owner(&rec.event),
                            public: json::is_public(&rec.event),
                            text,
                        });
                    }
                }
                if let Some(reply) = waiter {
                    let _ = reply.send(json!({ "seq": out.entry.seq, "tick": out.entry.tick, "ack": format!("{:?}", out.ack.status), "events": events }));
                }
            }
        }
        if has_listeners && !sealed.outputs.is_empty() {
            let seq = self.node.last_seq();
            let tick = self.node.last_tick();
            let state = pool_state(self.node.engine(), seq, tick);
            let _ = self.events.send(Published {
                owner: Some(POOL_ACCOUNT),
                public: false,
                text: Utf8Bytes::from(state.to_string()),
            });
        }

        self.publish_snapshot_dirty(book_dirty, trades_dirty, meta_dirty);
        if marks_moved {
            self.keeper();
        }
    }

    fn rebuilt(&mut self, result: Result<Box<MarketData>, String>) {
        let Some(buffer) = self.rebuilding.take() else { return };
        match result {
            Ok(mut md) => {
                for e in &buffer {
                    md.record_entry(e);
                }
                println!(
                    "Read models rebuilt from the log up to seq {}, {} live entries merged",
                    md.last_seq().unwrap_or(0) - buffer.len() as Seq,
                    buffer.len()
                );
                self.md = *md;
            }
            Err(e) => eprintln!(
                "Rebuilding candles / history / receipts from the log failed: {e}; keeping what was seen since the start"
            ),
        }
        self.all_markets_dirty = true;
        self.publish_due = true;
    }

    fn keeper(&mut self) {
        let rescan = self.last_rescan.is_none_or(|t| t.elapsed() >= RESCAN);
        let engine = self.node.engine();
        let v1 = engine.v1();
        let mut due = Vec::new();
        let mut closed = Vec::new();
        if rescan {
            self.last_rescan = Some(Instant::now());
            closed.extend(self.positioned.iter().copied());
            self.positioned.clear();
            let n = engine.store.globals().next_account;
            for a in 1..n {
                if engine.store.ledger(a).is_some_and(|l| !l.positions.is_empty()) {
                    self.positioned.insert(a);
                } else if v1 {
                    closed.push(a);
                }
            }
        } else {
            self.positioned.retain(|&a| {
                let held = engine.store.ledger(a).is_some_and(|l| !l.positions.is_empty());
                if !held {
                    closed.push(a);
                }
                held
            });
        }
        if v1 {
            closed.sort_unstable();
            closed.dedup();
            due.extend(closed.into_iter().filter(|&a| {
                !is_reserved_account(a)
                    && engine
                        .store
                        .ledger(a)
                        .is_some_and(|l| l.positions.is_empty() && l.collateral < 0)
                    && engine.store.activity(a).is_some_and(|x| !x.liquidating)
            }));
        }
        for &a in &self.positioned {
            let liquidating = engine.store.activity(a).is_some_and(|x| x.liquidating);
            if !liquidating && engine.liquidatable(a).is_some() {
                due.push(a);
            }
        }
        for a in due {
            let now = self.now();
            self.submit(EntryBody::Liquidate { account: a }, now);
        }
    }

    fn publish_snapshot(&mut self) {
        self.all_markets_dirty = true;
        self.publish_snapshot_dirty(u64::MAX, u64::MAX, u64::MAX);
    }

    fn publish_snapshot_dirty(&mut self, book_dirty: u64, trades_dirty: u64, meta_dirty: u64) {
        let (seq, tick, log_hash) = (
            self.node.last_seq(),
            self.node.last_tick(),
            hex::encode(self.node.log_hash()),
        );
        let minute = tick / market_data::MINUTE;
        let minute_rolled = minute != self.last_stats_minute;
        if minute_rolled {
            self.last_stats_minute = minute;
        }
        let full = self.all_markets_dirty || self.market_cache.len() != MARKETS.len();
        let engine = self.node.engine();
        if full {
            self.market_cache.clear();
            for listing in MARKETS {
                let (id, symbol, tick_usd) = (listing.id, listing.symbol, listing.tick_usd);
                let Some(m) = engine.store.market(id).cloned() else {
                    continue;
                };
                let open = engine.market_open(id);
                let bids = engine.depth(id, Side::Bid, false, 20);
                let asks = engine.depth(id, Side::Ask, false, 20);
                let funding_rate = engine.funding_rate_ppm_hour(id);
                let qptl = m.config.quote_per_tick_lot;
                let tiers: Vec<Value> = m
                    .config
                    .margin_tiers
                    .iter()
                    .map(|t| {
                        json!({
                            "max_notional": t.max_notional.to_string(), "max_notional_usd": t.max_notional as f64 / 1e6,
                            "im_bps": t.im_bps, "mm_bps": t.mm_bps, "max_leverage": 10_000.0 / t.im_bps.max(1) as f64,
                        })
                    })
                    .collect();
                self.market_cache.push(Arc::new(json!({
                    "id": id, "symbol": symbol, "tick_usd": tick_usd, "lot_size": listing.lot, "quote_per_tick_lot": qptl,
                    "name": listing.name, "base": listing.base(), "class": listing.class.name(),
                    "session": format!("{:?}", m.config.session), "session_open": open,
                    "offhours": { "im_pct": m.config.offhours.im_pct, "price_band_bps": m.config.offhours.price_band_bps, "index_band_bps": m.config.offhours.index_band_bps, "anchor": m.anchor },
                    "price_band_bps": if open { m.config.price_band_bps } else { m.config.offhours.price_band_bps },
                    "index": m.index, "mark": m.mark, "funding_index": m.funding_index.to_string(),
                    "index_usd": m.index as f64 * tick_usd, "mark_usd": m.mark as f64 * tick_usd,
                    "last_price": self.md.last_price(id),
                    "funding_rate_ppm_hour": funding_rate,
                    "open_interest": m.open_interest,
                    "open_interest_usd": m.open_interest as f64 * m.mark as f64 * qptl as f64 / 1e6,
                    "stats_24h": self.md.stats_24h(id, tick, m.mark, tick_usd, self.backfill.markets.get(&id)),
                    "margin_tiers": tiers,
                    "max_leverage": m.config.margin_tiers.first().map(|t| 10_000.0 / t.im_bps.max(1) as f64),
                    "bids": bids, "asks": asks,
                    "trades": self.md.recent_trades(id, 50),
                })));
            }
            self.all_markets_dirty = false;
        } else {
            for (i, listing) in MARKETS.iter().enumerate() {
                let bit = if i < 64 { 1u64 << i } else { 0 };
                let b_dirty = (book_dirty & bit) != 0;
                let t_dirty = (trades_dirty & bit) != 0;
                let m_dirty = (meta_dirty & bit) != 0 || minute_rolled;
                if !b_dirty && !t_dirty && !m_dirty {
                    continue;
                }
                let (id, tick_usd) = (listing.id, listing.tick_usd);
                let Some(entry) = self.market_cache.get_mut(i).map(Arc::make_mut) else {
                    continue;
                };
                if b_dirty {
                    entry["bids"] = json!(engine.depth(id, Side::Bid, false, 20));
                    entry["asks"] = json!(engine.depth(id, Side::Ask, false, 20));
                }
                if t_dirty {
                    entry["last_price"] = json!(self.md.last_price(id));
                    entry["trades"] = json!(self.md.recent_trades(id, 50));
                }
                if m_dirty {
                    let open = engine.market_open(id);
                    let funding_rate = engine.funding_rate_ppm_hour(id);
                    if let Some(m) = engine.store.market(id) {
                        let qptl = m.config.quote_per_tick_lot;
                        entry["session_open"] = json!(open);
                        entry["offhours"]["anchor"] = json!(m.anchor);
                        entry["price_band_bps"] = json!(if open {
                            m.config.price_band_bps
                        } else {
                            m.config.offhours.price_band_bps
                        });
                        entry["index"] = json!(m.index);
                        entry["mark"] = json!(m.mark);
                        entry["funding_index"] = json!(m.funding_index.to_string());
                        entry["index_usd"] = json!(m.index as f64 * tick_usd);
                        entry["mark_usd"] = json!(m.mark as f64 * tick_usd);
                        entry["funding_rate_ppm_hour"] = json!(funding_rate);
                        entry["open_interest"] = json!(m.open_interest);
                        entry["open_interest_usd"] = json!(m.open_interest as f64 * m.mark as f64 * qptl as f64 / 1e6);
                        entry["stats_24h"] =
                            self.md
                                .stats_24h(id, tick, m.mark, tick_usd, self.backfill.markets.get(&id));
                    }
                }
            }
        }
        let (vault_total, next_vault, inbox_count, inbox_hash, oracle) = {
            let g = engine.store.globals();
            let oracle = OracleParams {
                key: g.oracle_key,
                max_age_ms: g.params.oracle_max_age_ms,
                max_ahead_ms: g.params.oracle_max_ahead_ms,
                markets: g.markets.len(),
            };
            (
                g.vault_total,
                g.next_vault,
                g.inbox_count,
                hex::encode(g.inbox_hash),
                oracle,
            )
        };
        let marks: Vec<(MarketId, Price)> = MARKETS
            .iter()
            .filter_map(|l| engine.store.market(l.id).map(|m| (l.id, m.mark)))
            .collect();
        let pool_equity = engine.pool_equity();
        let pool_nav = engine.pool_nav();
        let (total_shares, protocol_shares, pending_redeem, unwind) =
            engine.store.vault(NLPV_VAULT_ID).map_or((0, 0, 0, false), |v| {
                (v.total_shares, v.protocol_shares, v.queue.len(), v.unwind)
            });
        let insurance_balance = engine.insurance_balance();
        let v = json!({
            "seq": seq, "tick": tick, "log_hash": log_hash, "rebuilding": self.rebuilding.is_some(),
            "pool": {
                "equity": pool_equity.to_string(), "nav": pool_nav.to_string(), "vault_total": vault_total,
                "total_shares": total_shares, "protocol_shares": protocol_shares,
                "pending_redemptions": pending_redeem, "unwind": unwind,
                "insurance_balance": insurance_balance, "vault_count": next_vault,
                "inbox_count": inbox_count, "inbox_hash": inbox_hash,
            },
        });
        let snap = SnapshotData::new_parts(
            seq,
            Some(inbox_count),
            v,
            self.market_cache.clone(),
            marks,
            Some(oracle),
        );
        self.snapshot.send_replace(snap);
    }

    fn vault_summary<S: Store, V: nd_engine::SigPolicy>(
        engine: &mut nd_engine::Engine<S, V>,
        id: VaultId,
    ) -> Option<Value> {
        let vr = engine.store.vault(id).cloned()?;
        let nav_mark = engine.vault_mark_nav(id);
        let nav_index = engine.vault_index_nav(id);
        let equity = engine.vault_conservative_equity(id);
        let free_cash = engine.vault_free_cash(id);
        let v_shares = engine.store.globals().params.v_shares as u128;
        let share_price = (vr.total_shares > 0).then(|| nav_mark as f64 / (vr.total_shares as u128 + v_shares) as f64);
        let name = String::from_utf8_lossy(&vr.params.name)
            .trim_end_matches('\0')
            .to_string();
        Some(json!({
            "id": vr.id,
            "name": name,
            "is_protocol": vr.is_protocol,
            "operator": vr.operator,
            "strategy_accounts": vr.strategy_accounts,
            "nav": nav_mark.to_string(),
            "index_nav": nav_index.to_string(),
            "equity": equity.to_string(),
            "free_cash": free_cash.to_string(),
            "marks_fresh":engine.vault_marks_fresh(id),"total_exact":vr.total_shares.to_string(),"virtual_shares":v_shares.to_string(),
            "virtual_assets":engine.store.globals().params.v_assets.to_string(),"tick":engine.now(),
            "deposit_nav":engine.vault_nav_deposit(id).to_string(),"redeem_nav":engine.vault_nav_redeem(id).to_string(),
            "total_shares": vr.total_shares,
            "protocol_shares": vr.protocol_shares,
            "pending_redeem_shares": vr.pending_redeem_shares,
            "share_price": share_price,
            "unwind": vr.unwind,
            "unwind_u_bps": vr.unwind_u_bps,
            "queue_len": vr.queue.len(),
            "params": {
                "lockup_ms": vr.params.lockup_ms,
                "perf_fee_bps": vr.params.perf_fee_bps,
                "min_operator_share_bps": vr.params.min_operator_share_bps,
                "max_tvl": vr.params.max_tvl,
                "max_leverage": vr.params.max_leverage,
                "drawdown_brake_bps": vr.params.drawdown_brake_bps,
            },
        }))
    }

    fn vaults_json(&mut self, settled: bool) -> Value {
        let engine = self.node.engine();
        let count = engine.store.globals().next_vault;
        let vaults: Vec<Value> = (0..count).filter_map(|id| Self::vault_summary(engine, id)).collect();

        let can_create = !settled && (!engine.v2() || engine.store.globals().params.dev_mode);
        json!({ "vaults": vaults, "can_create": can_create })
    }

    fn vault_json(&mut self, id: VaultId) -> Value {
        let engine = self.node.engine();
        Self::vault_summary(engine, id).unwrap_or_else(|| json!({ "error": "unknown vault" }))
    }

    fn vault_holder_json(&mut self, id: VaultId, account: AccountId) -> Value {
        let tick = self.node.last_tick();
        let engine = self.node.engine();
        let Some(vr) = engine.store.vault(id).cloned() else {
            return json!({ "error": "unknown vault" });
        };
        let h = engine
            .store
            .holder(id, account)
            .cloned()
            .unwrap_or_else(|| nd_engine::records::HolderRecord::new(id, account));
        let nav = engine.vault_nav_redeem(id);
        let v_shares = engine.store.globals().params.v_shares as u128;
        let total_shares = h.total_shares();
        let unlocked = h.unlocked_shares(tick);
        let value = if vr.total_shares > 0 {
            total_shares as i128 * nav / (vr.total_shares as u128 + v_shares) as i128
        } else {
            0
        };
        let tranches: Vec<Value> = h
            .tranches
            .iter()
            .map(|t| json!({ "shares": t.shares, "unlock_at": t.unlock_at, "unlocked": tick >= t.unlock_at }))
            .collect();
        json!({
            "vault": id, "account": account, "shares": total_shares, "unlocked_shares": unlocked,
            "queued_shares": h.queued_shares, "value": value.to_string(),
            "hwm_nav_per_share": h.hwm_nav_per_share.to_string(), "tranches": tranches,
        })
    }

    fn vault_queue_json(&mut self, id: VaultId) -> Value {
        let engine = self.node.engine();
        let Some(vr) = engine.store.vault(id).cloned() else {
            return json!({ "error": "unknown vault" });
        };
        let items: Vec<Value> = vr
            .queue
            .iter()
            .map(|r| json!({ "id": r.id, "account": r.account, "shares": r.shares, "requested_at": r.requested_at, "eligible_at": r.eligible_at }))
            .collect();
        json!({
            "vault": id, "unwind": vr.unwind, "unwind_u_bps": vr.unwind_u_bps,
            "pending_redeem_shares": vr.pending_redeem_shares, "queue": items,
        })
    }

    fn insurance_json(&mut self) -> Value {
        let engine = self.node.engine();
        let balance = engine.insurance_balance();
        let target = engine.insurance_target();
        let p = &engine.store.globals().params;
        json!({
            "account": INSURANCE_ACCOUNT,
            "balance": balance,
            "target": target.to_string(),
            "penalty_share_bps": p.insurance_penalty_share_bps,
            "target_bps_of_oi": p.insurance_target_bps_of_oi,
        })
    }

    fn pool(&mut self, limit: usize, account: Option<AccountId>) -> Value {
        let tick = self.node.last_tick();
        let seq = self.node.last_seq();
        let engine = self.node.engine();
        let state = pool_state(engine, seq, tick);
        let g = engine.store.globals().clone();
        let p = &g.params;
        let equity = engine.pool_equity();
        let nlpv = engine.store.vault(NLPV_VAULT_ID).cloned();
        let (total, protocol_shares, unwind, unwind_u_bps, queue_items) =
            nlpv.as_ref().map_or((0, 0, false, 0, Vec::new()), |v| {
                let q = v
                .queue
                .iter()
                .map(|r| json!({ "id": r.id, "account": r.account, "shares": r.shares, "eligible_at": r.eligible_at }))
                .collect();
                (v.total_shares, v.protocol_shares, v.unwind, v.unwind_u_bps, q)
            });
        let mut inventory = 0i128;
        let capacity = equity.max(0);
        let market_cap = capacity * p.pool_market_cap_x as i128;
        let mut per_market = Vec::new();
        for m in state["markets"].as_array().into_iter().flatten() {
            let unit = m["mark"].as_u64().unwrap_or_default() as i128 * m["qptl"].as_u64().unwrap_or_default() as i128;
            inventory += m["gross"].as_u64().unwrap_or_default() as i128 * unit;
            let lots = (unit > 0).then(|| (market_cap / unit).min(u64::MAX as i128) as u64);
            per_market.push(json!({"market":m["market"],"max_position_lots":lots,"max_notional":market_cap.to_string(),"position":m["net"],"gross":m["gross"],"positions":m["positions"]}));
        }
        let (brake_bps, peak) = nlpv.as_ref().map_or((0, equity), |v| {
            (v.params.drawdown_brake_bps, (v.peak_equity as i128).max(equity))
        });
        let nav = engine.pool_nav();
        let required = engine.pool_required_equity();
        let free_cash = engine.vault_free_cash(NLPV_VAULT_ID);
        let ins_balance = engine.insurance_balance();
        let ins_target = engine.insurance_target();
        let price = (total > 0).then(|| nav as f64 / (total as u128 + p.v_shares as u128) as f64);
        let mut v = json!({
            "nav": nav.to_string(),
            "equity": equity.to_string(),
            "unrealized_pnl": state["unrealized_pnl"],"pending_funding":state["pending_funding"],
            "inventory_value": inventory.to_string(),
            "margin_in_use": state["margin_in_use"],
            "seq":seq,"tick":tick,"virtual_shares":p.v_shares.to_string(),"virtual_assets":p.v_assets.to_string(),
            "deposit_nav":engine.vault_nav_deposit(NLPV_VAULT_ID).to_string(),"redeem_nav":engine.vault_nav_redeem(NLPV_VAULT_ID).to_string(),
            "marks_fresh": engine.vault_marks_fresh(NLPV_VAULT_ID),
            "total_exact": total.to_string(),
            "instant_exit_fee_bps": p.instant_exit_fee_bps,
            "redeem_epoch_ms": p.redeem_epoch_ms,
            "redeem_min_shares": p.redeem_min_shares,
            "shares_outstanding": total,
            "protocol_shares": protocol_shares,
            "share_price": price,
            "lockup_ms": nlpv.as_ref().map_or(p.pool_lockup_ms,|v|v.params.lockup_ms),
            "required_equity": required.to_string(),
            "redeemable": free_cash.to_string(),
            "credit_line": "0",
            "drawdown_brake_bps": brake_bps,
            "peak_equity": peak.to_string(),
            "brake_at": (brake_bps > 0).then(|| (-(peak * brake_bps as i128 / 10_000)).to_string()),
            "brake_active": equity <= 0 || (brake_bps > 0 && equity < peak * (10_000 - brake_bps as i128) / 10_000),
            "unwind": unwind,
            "unwind_u_bps": unwind_u_bps,
            "redemption_queue": queue_items,
            "insurance_balance": ins_balance,
            "insurance_target": ins_target.to_string(),
            "vault_total": g.vault_total,
            "caps": { "total_notional": (capacity * p.pool_inventory_cap_x as i128).to_string(), "per_market": per_market },
        });
        let h = self.md.pool_history_json(limit, account);
        if let Some(a) = account {
            let holder = engine
                .store
                .holder(NLPV_VAULT_ID, a)
                .cloned()
                .unwrap_or_else(|| nd_engine::records::HolderRecord::new(NLPV_VAULT_ID, a));
            let shares = holder.total_shares();
            let unlocked = holder.unlocked_shares(tick);
            let unlock = holder.max_unlock(tick);
            let value = if total > 0 {
                shares as i128 * nav / (total as u128 + p.v_shares as u128) as i128
            } else {
                0
            };
            let free = engine.withdrawable(a);
            v["account"] = h["account"].clone();
            v["account"]["shares"] = json!(shares);
            v["account"]["unlocked_shares"] = json!(unlocked);
            v["account"]["queued_shares"] = json!(holder.queued_shares);
            v["account"]["value"] = json!(value.to_string());
            v["account"]["unlock"] = json!(unlock);
            v["account"]["locked"] = json!(unlocked == 0 && shares > 0);
            v["account"]["available_margin"] = json!(free.to_string());
        }
        for k in ["nav_history", "flows"] {
            v[k] = h[k].clone();
        }
        v
    }

    fn account(&mut self, a: AccountId) -> Value {
        let tick = self.node.last_tick();
        let engine = self.node.engine();
        let Some(l) = engine.store.ledger(a).cloned() else {
            return json!({ "error": "unknown account" });
        };
        let act = engine.store.activity(a).cloned();
        let margin = engine.margin(a);
        let mut orders = Vec::new();
        if let Some(act) = &act {
            for o in &act.open_orders {
                if let Some(r) = engine.store.book_get(&o.key) {
                    orders.push(json!({
                        "order_id": o.id, "client_id": o.client_id, "market": o.key.market,
                        "side": if o.key.book.side() == Side::Bid { "buy" } else { "sell" },
                        "rpi": o.key.book.is_rpi(), "price": o.key.price(), "remaining": r.remaining,
                    }));
                }
            }
        }
        let risk = engine.position_margins(a);
        let positions: Vec<Value> = l
            .positions
            .iter()
            .map(|p| {
                let mut v = json!({ "market": p.market, "size": p.size, "entry_notional": p.entry_notional });
                let qptl = engine
                    .store
                    .market(p.market)
                    .map_or(1, |m| m.config.quote_per_tick_lot.max(1));
                let tick_usd = crate::setup::tick_usd(p.market);
                let entry = (p.size != 0).then(|| p.entry_notional as f64 / (p.size as f64 * qptl as f64));
                v["entry_price"] = json!(entry);
                v["entry_price_usd"] = json!(entry.map(|e| e * tick_usd));
                if let Some(r) = risk.iter().find(|r| r.market == p.market) {
                    v["mark"] = json!(r.mark);
                    v["unrealized_pnl"] = json!(r.unrealized.to_string());
                    v["pending_funding"] = json!(r.pending_funding);
                    v["initial_margin"] = json!(r.initial.to_string());
                    v["maintenance_margin"] = json!(r.maintenance.to_string());
                    v["mm_bps"] = json!(r.mm_bps);
                    let liq = r.liquidation_price.filter(|_| a != POOL_ACCOUNT);
                    v["liquidation_price"] = json!(liq);
                    v["liquidation_price_usd"] = json!(liq.map(|x| x as f64 * tick_usd));
                    v["margin_mode"] = json!(if r.isolated { "isolated" } else { "cross" });
                    let eff_lev = if r.leverage > 0 {
                        r.leverage
                    } else {
                        engine
                            .store
                            .market(p.market)
                            .map(|mk| {
                                let notional = p.size.unsigned_abs() as u128 * r.mark as u128 * qptl as u128;
                                let tiers = &mk.config.margin_tiers;
                                tiers
                                    .iter()
                                    .find(|t| notional <= t.max_notional as u128)
                                    .or(tiers.last())
                                    .and_then(|t| (t.im_bps > 0).then(|| (10_000 / t.im_bps) as u16))
                                    .unwrap_or_else(|| nd_engine::margin::max_leverage(tiers))
                            })
                            .unwrap_or(0)
                    };
                    v["leverage"] = json!(eff_lev);
                    v["margin"] = json!(r.isolated.then_some(r.isolated_margin));
                }
                v
            })
            .collect();
        let total_equity = engine.total_equity(a);
        let isolated_total = engine.isolated_total(a);
        let market_settings: Vec<Value> = act
            .as_ref()
            .map(|x| {
                x.margin_settings
                    .iter()
                    .map(|s| json!({ "market": s.market, "leverage": s.leverage, "margin_mode": if s.isolated { "isolated" } else { "cross" }, "margin": s.isolated.then_some(s.margin) }))
                    .collect()
            })
            .unwrap_or_default();
        let max_leverage: Vec<Value> = MARKETS
            .iter()
            .filter_map(|m| engine.store.market(m.id).map(|mk| json!({ "market": m.id, "max_leverage": nd_engine::margin::max_leverage(&mk.config.margin_tiers) })))
            .collect();
        let holder = engine.store.holder(NLPV_VAULT_ID, a).cloned();
        let (shares, unlocked_shares, pool_unlock) = holder.map_or((0, 0, 0), |h| {
            (h.total_shares(), h.unlocked_shares(tick), h.max_unlock(tick))
        });
        let withdrawable = engine.withdrawable(a);
        json!({
            "account": a, "collateral": l.collateral, "shares": shares, "unlocked_shares": unlocked_shares, "pool_unlock": pool_unlock,
            "withdrawable": withdrawable,
            "positions": positions, "orders": orders,
            "market_settings": market_settings,
            "max_leverage": max_leverage,
            "isolated_margin": isolated_total,
            "equity": total_equity.map(|e| e.to_string()),
            "cross_equity": margin.map(|m| m.equity.to_string()),
            "initial_margin": margin.map(|m| m.initial.to_string()),
            "maintenance_margin": margin.map(|m| m.maintenance.to_string()),
            "available_margin": margin.map(|m| (m.equity - m.initial as i128).to_string()),
            "liquidating": act.as_ref().is_some_and(|x| x.liquidating),
            "nonces": act.as_ref().map(|x| x.keys.iter().map(|k| k.nonce).collect::<Vec<_>>()).unwrap_or_default(),
            "keys": act.as_ref().map(|x| x.keys.iter().map(|k| hex::encode(k.pubkey)).collect::<Vec<_>>()).unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn genesis() -> nd_engine::records::Genesis {
        nd_engine::records::Genesis {
            params: Default::default(),
            markets: vec![],
            frontend_keys: vec![],
            pool_owner: [0; 20],
            pool_key: [0; 32],
            pool_seed: 0,
            oracle_key: [0; 32],
            rules: nd_engine::records::RULES_CURRENT,
        }
    }

    #[test]
    fn old_entries_and_headers_are_served_from_disk_and_new_ones_from_memory() {
        let mut r = [0u8; 8];
        getrandom::fill(&mut r).unwrap();
        let dir = std::env::temp_dir().join(format!("nd-repl-test-{}", hex::encode(r)));
        let op = || nd_crypto::Keypair::from_seed(b"op");
        let mut node = Node::create(&dir, &genesis(), op(), nd_node::Durability::Process).unwrap();
        let mut tick = 1_000;
        for _ in 0..3_000 {
            tick += 70;
            node.submit(EntryBody::Tick, tick);
        }
        node.seal().unwrap();
        drop(node);
        let mut node = Node::open(&dir, op(), nd_node::Durability::Process).unwrap();
        let mut tail = node.take_log_tail();
        tail.entries.drain(..tail.entries.len() - 100);
        let mut blocks = nd_node::node::index_blocks(&dir, 10).unwrap();
        assert!(blocks.count > 1_100);
        let mut log = ReplicationLog::new(Vec::new(), [0; 32], dir.clone(), tail, std::mem::take(&mut blocks));
        let (all, _) = nd_node::logfile::read_all(&dir.join("ingest.log")).unwrap();
        let encoded = |from: usize, n: usize| -> Vec<Bytes> {
            all[from - 1..]
                .iter()
                .take(n)
                .map(|e| Bytes::from(nd_crypto::encode(e)))
                .collect()
        };
        for (from, max) in [(1, 5), (1_025, 3), (2_899, 10), (2_901, 5), (3_000, 9), (3_001, 9)] {
            let span = log.entries(from, max);
            assert_eq!(matches!(span, Span::Disk { .. }), from <= 2_900, "from {from}");
            assert_eq!(span.load().unwrap(), encoded(from as usize, max), "from {from}");
        }
        let headers: Vec<SignedBlockHeader> = nd_node::node::read_blocks(&dir)
            .unwrap()
            .into_iter()
            .map(|(h, _)| h)
            .collect();
        for from in [0, 1_024, headers.len() as u64 - 11, headers.len() as u64 - 3] {
            let got = log.headers(from, 4).load().unwrap();
            assert_eq!(
                got,
                headers[from as usize..].iter().take(4).cloned().collect::<Vec<_>>()
            );
        }

        node.submit(EntryBody::Tick, tick + 500);
        let mut sealed = node.seal().unwrap().unwrap();
        let entry = sealed.outputs[0].entry.clone();
        log.release(&mut sealed);
        assert_eq!(log.last_seq(), 3_001);
        assert!(matches!(log.entries(3_001, 1), Span::Memory(ref v) if v == &[Bytes::from(nd_crypto::encode(&entry))]));
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
