use borsh::{BorshDeserialize, BorshSerialize};
use nd_crypto::Keypair;
use nd_crypto::merkle::{self, MerkleProof};
use nd_engine::records::Genesis;
use nd_engine::{Engine, Fatal, MemStore, Recording, SigPolicy, VerifyAll, log};
use nd_tree::Tree;
use nd_types::*;

pub const BLOCK_TICKS: Tick = 100;

pub fn height_of(tick: Tick) -> u64 {
    tick / BLOCK_TICKS
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Block {
    pub header: BlockHeader,
    pub events: Vec<EventRecord>,
}

impl Block {
    pub fn prove_event(&self, i: usize) -> Option<MerkleProof> {
        let leaves: Vec<Hash> = self.events.iter().map(log::event_leaf).collect();
        merkle::prove(&leaves, i)
    }
}

pub fn sign_header(operator: &Keypair, header: BlockHeader) -> SignedBlockHeader {
    let sig = operator.sign(domain::BLOCK_HEADER, &log::header_hash(&header));
    SignedBlockHeader { header, sig }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
struct OpenBlock {
    height: u64,
    first_seq: Seq,
    last_seq: Seq,
    last_tick: Tick,
    log_hash: Hash,
    events: Vec<EventRecord>,
}

#[derive(Clone, Debug, BorshSerialize, BorshDeserialize)]
pub struct Snapshot {
    pub store: MemStore,
    pub log_hash: Hash,
    pub prev_header: Hash,
    open: Option<OpenBlock>,
}

#[derive(Clone, Debug, BorshSerialize, BorshDeserialize)]
pub struct SnapshotMeta {
    pub log_hash: Hash,
    pub prev_header: Hash,
    open: Option<OpenBlock>,
}

pub struct Replica<V: SigPolicy = VerifyAll> {
    pub engine: Engine<Recording, V>,
    tree: Tree,
    log_hash: Hash,
    prev_header: Hash,
    open: Option<OpenBlock>,
}

impl Replica<VerifyAll> {
    pub fn new(genesis: &Genesis) -> Self {
        Self::new_with(genesis, VerifyAll)
    }

    pub fn from_snapshot(s: Snapshot) -> Self {
        Self::from_snapshot_with(s, VerifyAll)
    }
}

impl<V: SigPolicy> Replica<V> {
    pub fn new_with(genesis: &Genesis, sigs: V) -> Self {
        let mut engine: Engine<Recording, V> = Engine::genesis(genesis, sigs);
        engine.store.take_dirty();
        let tree = engine.store.inner.to_tree();
        Self {
            engine,
            tree,
            log_hash: log::genesis_log_hash(genesis),
            prev_header: [0; 32],
            open: None,
        }
    }

    pub fn from_snapshot_with(s: Snapshot, sigs: V) -> Self {
        let meta = SnapshotMeta {
            log_hash: s.log_hash,
            prev_header: s.prev_header,
            open: s.open,
        };
        Self::from_parts(s.store, meta, sigs)
    }

    pub fn from_parts(store: MemStore, meta: SnapshotMeta, sigs: V) -> Self {
        let tree = store.to_tree();
        let engine = Engine::resume(Recording::new(store), sigs);
        Self {
            engine,
            tree,
            log_hash: meta.log_hash,
            prev_header: meta.prev_header,
            open: meta.open,
        }
    }

    pub fn sigs(&self) -> &V {
        self.engine.sigs()
    }

    pub fn snapshot(&self) -> Snapshot {
        let meta = self.snapshot_meta();
        Snapshot {
            store: self.engine.store.inner.clone(),
            log_hash: meta.log_hash,
            prev_header: meta.prev_header,
            open: meta.open,
        }
    }

    pub fn snapshot_meta(&self) -> SnapshotMeta {
        SnapshotMeta {
            log_hash: self.log_hash,
            prev_header: self.prev_header,
            open: self.open.clone(),
        }
    }

    pub fn store(&self) -> &MemStore {
        &self.engine.store.inner
    }

    pub fn log_hash(&self) -> Hash {
        self.log_hash
    }

    pub fn prev_header(&self) -> Hash {
        self.prev_header
    }

    pub fn apply(&mut self, e: &IngestEntry) -> Result<Option<Block>, Fatal> {
        self.apply_hashed(e, &log::entry_hash(e))
    }

    pub fn apply_hashed(&mut self, e: &IngestEntry, entry_hash: &Hash) -> Result<Option<Block>, Fatal> {
        debug_assert_eq!(*entry_hash, log::entry_hash(e));
        let height = height_of(e.tick);
        let closed = match &self.open {
            Some(b) if b.height < height => Some(self.close()),
            _ => None,
        };
        let mut events = Vec::new();
        self.engine.apply(e, &mut events)?;
        self.log_hash = log::fold(&self.log_hash, entry_hash);
        let b = self.open.get_or_insert_with(|| OpenBlock {
            height,
            first_seq: e.seq,
            last_seq: e.seq,
            last_tick: e.tick,
            log_hash: [0; 32],
            events: Vec::new(),
        });
        b.last_seq = e.seq;
        b.last_tick = e.tick;
        b.log_hash = self.log_hash;
        b.events.extend(events);
        Ok(closed)
    }

    fn close(&mut self) -> Block {
        let b = self.open.take().expect("close() needs an open block");
        self.engine.store.apply_to(&mut self.tree);
        let header = BlockHeader {
            height: b.height,
            first_seq: b.first_seq,
            last_seq: b.last_seq,
            last_tick: b.last_tick,
            log_hash: b.log_hash,
            prev_header: self.prev_header,
            state_root: self.tree.root_hash(),
            event_root: log::event_root(&b.events),
            event_count: b.events.len() as u32,
        };
        self.prev_header = log::header_hash(&header);
        Block {
            header,
            events: b.events,
        }
    }
}

pub fn verify_chain(
    genesis: &Genesis,
    operator: &PubKey,
    entries: &[IngestEntry],
    headers: &[SignedBlockHeader],
) -> Result<usize, String> {
    let mut r = Replica::new(genesis);
    let mut next = 0usize;
    for e in entries {
        if let Some(block) = r.apply(e).map_err(|f| format!("log: {f}"))? {
            let signed = headers
                .get(next)
                .ok_or_else(|| format!("missing header for block {}", block.header.height))?;
            if !log::verify_header(operator, signed) {
                return Err(format!("bad operator signature on block {}", signed.header.height));
            }
            if signed.header != block.header {
                return Err(format!(
                    "block {}: signed header differs from re-execution",
                    block.header.height
                ));
            }
            next += 1;
        }
    }
    Ok(next)
}
