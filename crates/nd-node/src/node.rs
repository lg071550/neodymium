use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use borsh::BorshDeserialize;
use nd_crypto::Keypair;
use nd_engine::records::Genesis;
use nd_engine::{Engine, MemStore, SigPolicy, VerifyAll, log};
use nd_replica::{Block, Replica, height_of, sign_header};
use nd_types::*;

use crate::logfile::{self, LogFile};

#[derive(Clone, Default)]
struct SigLog {
    inline: [bool; 4],
    len: usize,
    extra: Vec<bool>,
}

impl SigLog {
    fn push(&mut self, ok: bool) {
        if self.extra.is_empty() && self.len < 4 {
            self.inline[self.len] = ok;
            self.len += 1;
        } else {
            if self.extra.is_empty() {
                self.extra.extend_from_slice(&self.inline[..self.len]);
            }
            self.extra.push(ok);
        }
    }

    fn get(&self, idx: usize) -> Option<bool> {
        if self.extra.is_empty() {
            (idx < self.len).then(|| self.inline[idx])
        } else {
            self.extra.get(idx).copied()
        }
    }
}

#[derive(Default)]
pub struct RecordingVerify {
    log: RefCell<SigLog>,
}

impl RecordingVerify {
    fn take(&self) -> SigLog {
        std::mem::take(&mut *self.log.borrow_mut())
    }
}

impl SigPolicy for RecordingVerify {
    fn verify_tx(&self, key: &PubKey, tx: &SignedTx) -> bool {
        let ok = VerifyAll.verify_tx(key, tx);
        self.log.borrow_mut().push(ok);
        ok
    }

    fn verify_frontend(&self, key: &PubKey, tx: &SignedTx, sig: &Sig) -> bool {
        let ok = VerifyAll.verify_frontend(key, tx, sig);
        self.log.borrow_mut().push(ok);
        ok
    }

    fn verify_oracle(&self, key: &PubKey, b: &SignedPriceBatch) -> bool {
        let ok = VerifyAll.verify_oracle(key, b);
        self.log.borrow_mut().push(ok);
        ok
    }
}

#[derive(Default)]
struct ReplayVerify {
    state: RefCell<(SigLog, usize)>,
}

impl ReplayVerify {
    fn load(&self, log: SigLog) {
        *self.state.borrow_mut() = (log, 0);
    }

    fn next(&self) -> Option<bool> {
        let mut st = self.state.borrow_mut();
        let ok = st.0.get(st.1);
        if ok.is_some() {
            st.1 += 1;
        }
        ok
    }
}

impl SigPolicy for ReplayVerify {
    fn verify_tx(&self, key: &PubKey, tx: &SignedTx) -> bool {
        self.next().unwrap_or_else(|| VerifyAll.verify_tx(key, tx))
    }

    fn verify_frontend(&self, key: &PubKey, tx: &SignedTx, sig: &Sig) -> bool {
        self.next().unwrap_or_else(|| VerifyAll.verify_frontend(key, tx, sig))
    }

    fn verify_oracle(&self, key: &PubKey, b: &SignedPriceBatch) -> bool {
        self.next().unwrap_or_else(|| VerifyAll.verify_oracle(key, b))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Durability {
    Process,
    Power,
}

struct Pending {
    entry: IngestEntry,
    bytes: Vec<u8>,
    entry_hash: Hash,
    prev_log_hash: Hash,
    events: Vec<EventRecord>,
    sigs: SigLog,
}

#[derive(Clone, Debug)]
pub struct Output {
    pub entry: IngestEntry,

    pub bytes: Vec<u8>,

    pub log_offset: u64,
    pub ack: Ack,
    pub events: Vec<EventRecord>,
    pub prev_log_hash: Hash,

    later: (Arc<[Hash]>, usize),
    checkpoint: Arc<SignedCheckpoint>,
}

impl Output {
    pub fn receipt(&self) -> Receipt {
        Receipt {
            seq: self.entry.seq,
            prev_log_hash: self.prev_log_hash,
            later: self.later.0[self.later.1..].to_vec(),
            checkpoint: (*self.checkpoint).clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Sealed {
    pub checkpoint: SignedCheckpoint,
    pub outputs: Vec<Output>,
    pub blocks: Vec<(SignedBlockHeader, Block)>,

    pub block_offsets: Vec<u64>,
}

#[derive(Debug, Default)]
pub struct LogTail {
    pub entries: VecDeque<Vec<u8>>,

    pub index: logfile::SparseIndex,
    pub last_seq: Seq,
}

pub const TAIL_ENTRIES: usize = 100_000;

pub struct Node {
    engine: Engine<MemStore, RecordingVerify>,
    operator: Keypair,
    durability: Durability,
    file: LogFile,
    log_len: u64,
    seq: Seq,
    last_tick: Tick,
    log_hash: Hash,
    pending: Vec<Pending>,
    builder: Replica<ReplayVerify>,

    core_block: Option<(u64, Vec<Hash>)>,
    blocks_file: LogFile,
    blocks_len: u64,
    dir: PathBuf,
    snapshot_seq: Seq,
    snap_worker: Option<JoinHandle<io::Result<()>>>,
    tail: Option<LogTail>,
    _lock: fs::File,
}

impl Drop for Node {
    fn drop(&mut self) {
        self.join_snapshot();
    }
}

fn genesis_path(dir: &Path) -> PathBuf {
    dir.join("genesis.bin")
}

fn log_path(dir: &Path) -> PathBuf {
    dir.join("ingest.log")
}

fn blocks_path(dir: &Path) -> PathBuf {
    dir.join("blocks.log")
}

fn snapshot_path(dir: &Path) -> PathBuf {
    dir.join("snapshot.bin")
}

pub const LOCK_FILE: &str = "LOCK";

pub const SNAPSHOT_EVERY: Seq = 5_000;

const SNAPSHOT_MAGIC: [u8; 8] = *b"ndsnap02";

#[derive(borsh::BorshSerialize, borsh::BorshDeserialize)]
struct NodeSnapshot {
    magic: [u8; 8],
    seq: Seq,
    last_tick: Tick,

    log_hash: Hash,

    store: MemStore,
    builder: nd_replica::SnapshotMeta,
    core_block: Option<(u64, Vec<Hash>)>,
    blocks_len: u64,
}

fn read_snapshot(dir: &Path) -> Option<NodeSnapshot> {
    let bytes = fs::read(snapshot_path(dir)).ok()?;
    if bytes.get(..8) != Some(&SNAPSHOT_MAGIC[..]) {
        eprintln!("snapshot.bin has an older layout; replaying the whole log");
        return None;
    }
    match borsh::from_slice(&bytes) {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!("snapshot.bin does not decode ({e}); replaying the whole log");
            None
        }
    }
}

pub fn entry_hash_from_bytes(e: &IngestEntry, bytes: &[u8]) -> Hash {
    let body_hash = nd_crypto::hash_domain(domain::ENTRY, &bytes[16..]);
    let h = nd_crypto::hash_parts(
        domain::ENTRY,
        &[
            &e.seq.to_le_bytes(),
            &e.tick.to_le_bytes(),
            &[log::kind(&e.body)],
            &body_hash,
        ],
    );
    debug_assert_eq!(h, log::entry_hash(e));
    h
}

fn lock_dir(dir: &Path) -> io::Result<fs::File> {
    let path = dir.join(LOCK_FILE);
    let f = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(fs::TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("{} is in use: another node holds {}", dir.display(), path.display()),
        )),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

pub fn read_blocks(dir: &Path) -> io::Result<Vec<(SignedBlockHeader, Block)>> {
    let bytes = match fs::read(blocks_path(dir)) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(len) = bytes.get(pos..pos + 4) {
        let len = u32::from_le_bytes(len.try_into().expect("4 bytes")) as usize;
        let Some(rec) = bytes.get(pos + 4..pos + 4 + len) else {
            break;
        };
        out.push(borsh::from_slice(rec).map_err(|e| invalid(format!("blocks: {e}")))?);
        pos += 4 + len;
    }
    Ok(out)
}

#[derive(Debug, Default)]
pub struct BlockTail {
    pub headers: VecDeque<SignedBlockHeader>,
    pub count: u64,

    pub index: logfile::SparseIndex,
}

fn header_of(frame: &[u8]) -> io::Result<SignedBlockHeader> {
    SignedBlockHeader::deserialize(&mut &frame[..]).map_err(|e| invalid(format!("blocks: {e}")))
}

pub fn index_blocks(dir: &Path, keep: usize) -> io::Result<BlockTail> {
    let mut out = BlockTail::default();
    let f = match fs::File::open(blocks_path(dir)) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    let mut r = io::BufReader::with_capacity(1 << 20, f);
    let (mut pos, mut buf) = (0u64, Vec::new());
    while len - pos >= 4 {
        let mut n = [0u8; 4];
        r.read_exact(&mut n)?;
        let n = u32::from_le_bytes(n) as u64;
        if len - pos - 4 < n {
            break;
        }
        buf.resize(n as usize, 0);
        r.read_exact(&mut buf)?;
        out.index.note(out.count, pos);
        if keep > 0 {
            if out.headers.len() == keep {
                out.headers.pop_front();
            }
            out.headers.push_back(header_of(&buf)?);
        }
        out.count += 1;
        pos += 4 + n;
    }
    Ok(out)
}

pub fn read_headers(
    dir: &Path,
    index: &logfile::SparseIndex,
    from: u64,
    max: usize,
) -> io::Result<Vec<SignedBlockHeader>> {
    read_headers_at(dir, index.seek(from), from, max)
}

pub fn read_headers_at(
    dir: &Path,
    (mut n, at): (u64, u64),
    from: u64,
    max: usize,
) -> io::Result<Vec<SignedBlockHeader>> {
    let mut out = Vec::new();
    if n > from {
        return Ok(out);
    }
    let mut f = fs::File::open(blocks_path(dir))?;
    let len = f.metadata()?.len();
    f.seek(io::SeekFrom::Start(at))?;
    let mut r = io::BufReader::with_capacity(1 << 16, f);
    let (mut pos, mut buf) = (at, Vec::new());
    while out.len() < max && len - pos >= 4 {
        let mut b = [0u8; 4];
        r.read_exact(&mut b)?;
        let size = u32::from_le_bytes(b) as u64;
        if len - pos - 4 < size {
            break;
        }
        buf.resize(size as usize, 0);
        r.read_exact(&mut buf)?;
        if n >= from {
            out.push(header_of(&buf)?);
        }
        n += 1;
        pos += 4 + size;
    }
    Ok(out)
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

impl Node {
    pub fn create(dir: &Path, genesis: &Genesis, operator: Keypair, durability: Durability) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = lock_dir(dir)?;
        if genesis_path(dir).exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a node already exists in this directory",
            ));
        }
        fs::write(genesis_path(dir), nd_crypto::encode(genesis))?;
        Self::open_locked(dir, lock, operator, durability)
    }

    pub fn open(dir: &Path, operator: Keypair, durability: Durability) -> io::Result<Self> {
        let lock = lock_dir(dir)?;
        Self::open_locked(dir, lock, operator, durability)
    }

    fn open_locked(dir: &Path, lock: fs::File, operator: Keypair, durability: Durability) -> io::Result<Self> {
        let genesis: Genesis =
            borsh::from_slice(&fs::read(genesis_path(dir))?).map_err(|e| invalid(format!("genesis: {e}")))?;
        let blocks_on_disk = fs::metadata(blocks_path(dir)).map_or(0, |m| m.len());
        let snap = read_snapshot(dir).filter(|s| {
            let whole = blocks_on_disk >= s.blocks_len;
            if !whole {
                eprintln!(
                    "blocks.log holds {blocks_on_disk} bytes but snapshot.bin expects {}; replaying the whole log",
                    s.blocks_len
                );
            }
            whole
        });

        let genesis_hash = log::genesis_log_hash(&genesis);
        let mut log_hash = genesis_hash;
        let mut snap_ok = snap.as_ref().filter(|s| s.seq == 0).map(|s| s.log_hash == genesis_hash);

        let keep_from = snap.as_ref().map_or(1, |s| s.seq + 1);
        let mut replay: Vec<(IngestEntry, Hash)> = Vec::new();
        let mut tail = LogTail::default();
        let scan = logfile::scan(&log_path(dir), |_, bytes, e| {
            let h = entry_hash_from_bytes(&e, bytes);
            log_hash = log::fold(&log_hash, &h);
            if tail.entries.len() == TAIL_ENTRIES {
                tail.entries.pop_front();
            }
            tail.entries.push_back(bytes.to_vec());
            if let Some(s) = snap.as_ref().filter(|s| s.seq == e.seq) {
                snap_ok = Some(s.log_hash == log_hash);
            }
            if e.seq >= keep_from {
                replay.push((e, h));
            }
            Ok(())
        })?;
        tail.index = scan.index.clone();
        tail.last_seq = scan.last_seq;
        let snap = match (snap, snap_ok) {
            (Some(s), Some(true)) => Some(s),
            (Some(s), _) => {
                eprintln!(
                    "snapshot.bin (entry {}) does not match ingest.log (entry {}); replaying the whole log",
                    s.seq, scan.last_seq
                );
                None
            }
            (None, _) => None,
        };
        if snap.is_none() && keep_from > 1 {
            replay.clear();
            logfile::scan(&log_path(dir), |_, bytes, e| {
                let h = entry_hash_from_bytes(&e, bytes);
                replay.push((e, h));
                Ok(())
            })?;
        }
        let log_on_disk = fs::metadata(log_path(dir)).map_or(0, |m| m.len());
        if log_on_disk > scan.valid_len {
            eprintln!(
                "ingest.log: cutting a torn final write ({} bytes after entry {})",
                log_on_disk - scan.valid_len,
                scan.last_seq
            );
        }
        let file = LogFile::open(&log_path(dir), scan.valid_len)?;

        let mut node = match snap {
            Some(s) => {
                let blocks_file = LogFile::open(&blocks_path(dir), s.blocks_len)?;
                let builder = Replica::from_parts(s.store.clone(), s.builder, ReplayVerify::default());
                Self {
                    engine: Engine::resume(s.store, RecordingVerify::default()),
                    operator,
                    durability,
                    file,
                    log_len: scan.valid_len,
                    seq: s.seq,
                    last_tick: s.last_tick,
                    log_hash: s.log_hash,
                    pending: Vec::new(),
                    builder,
                    core_block: s.core_block,
                    blocks_file,
                    blocks_len: s.blocks_len,
                    dir: dir.to_path_buf(),
                    snapshot_seq: s.seq,
                    snap_worker: None,
                    tail: None,
                    _lock: lock,
                }
            }
            None => Self {
                engine: Engine::genesis(&genesis, RecordingVerify::default()),
                operator,
                durability,
                file,
                log_len: scan.valid_len,
                seq: 0,
                last_tick: 0,
                log_hash: genesis_hash,
                pending: Vec::new(),
                builder: Replica::new_with(&genesis, ReplayVerify::default()),
                core_block: None,
                blocks_file: LogFile::open(&blocks_path(dir), 0)?,
                blocks_len: 0,
                dir: dir.to_path_buf(),
                snapshot_seq: 0,
                snap_worker: None,
                tail: None,
                _lock: lock,
            },
        };
        for (e, h) in &replay {
            node.replay(e, h)?;
        }
        debug_assert_eq!(node.log_hash, log_hash);
        node.tail = Some(tail);
        Ok(node)
    }

    pub fn take_log_tail(&mut self) -> LogTail {
        self.tail.take().unwrap_or_default()
    }

    fn replay(&mut self, e: &IngestEntry, entry_hash: &Hash) -> io::Result<()> {
        let mut events = Vec::new();
        self.engine.sigs().take();
        self.engine
            .apply(e, &mut events)
            .map_err(|f| invalid(format!("log replay: {f}")))?;
        let sigs = self.engine.sigs().take();
        self.log_hash = log::fold(&self.log_hash, entry_hash);
        self.seq = e.seq;
        self.last_tick = e.tick;
        self.build(e, entry_hash, &events, sigs)?;
        Ok(())
    }

    fn join_snapshot(&mut self) {
        if let Some(h) = self.snap_worker.take() {
            match h.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    eprintln!("writing snapshot.bin failed: {e} (the log is intact; the next start replays more of it)")
                }
                Err(_) => {
                    eprintln!("the snapshot writer panicked (the log is intact; the next start replays more of it)")
                }
            }
        }
    }

    fn build_snapshot(&mut self) -> io::Result<NodeSnapshot> {
        if !self.pending.is_empty() {
            return Err(io::Error::other("seal the pending entries before taking a snapshot"));
        }
        debug_assert_eq!(
            self.engine.store.digest(),
            self.builder.store().digest(),
            "the builder has applied every sealed entry"
        );
        if self.durability == Durability::Power {
            self.blocks_file.sync()?;
        }
        Ok(NodeSnapshot {
            magic: SNAPSHOT_MAGIC,
            seq: self.seq,
            last_tick: self.last_tick,
            log_hash: self.log_hash,
            store: self.engine.store.clone(),
            builder: self.builder.snapshot_meta(),
            core_block: self.core_block.clone(),
            blocks_len: self.blocks_len,
        })
    }

    fn write_snapshot_file(dir: &Path, s: &NodeSnapshot, sync: bool) -> io::Result<()> {
        let tmp = dir.join("snapshot.tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&borsh::to_vec(s).map_err(|e| invalid(e.to_string()))?)?;
        if sync {
            f.sync_all()?;
        }
        drop(f);
        fs::rename(&tmp, snapshot_path(dir))?;
        Ok(())
    }

    pub fn write_snapshot(&mut self) -> io::Result<()> {
        self.join_snapshot();
        let s = self.build_snapshot()?;
        Self::write_snapshot_file(&self.dir, &s, self.durability == Durability::Power)?;
        self.snapshot_seq = self.seq;
        Ok(())
    }

    fn write_snapshot_async(&mut self) {
        self.join_snapshot();
        self.snapshot_seq = self.seq;
        let s = match self.build_snapshot() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("skipping a snapshot: {e}");
                return;
            }
        };
        let (dir, sync) = (self.dir.clone(), self.durability == Durability::Power);
        match std::thread::Builder::new()
            .name("nd-snapshot".into())
            .spawn(move || Self::write_snapshot_file(&dir, &s, sync))
        {
            Ok(h) => self.snap_worker = Some(h),
            Err(e) => eprintln!("skipping a snapshot: no writer thread: {e}"),
        }
    }

    pub fn operator_pubkey(&self) -> PubKey {
        self.operator.pubkey()
    }

    pub fn engine(&mut self) -> &mut Engine<MemStore, RecordingVerify> {
        &mut self.engine
    }

    pub fn log_hash(&self) -> Hash {
        self.log_hash
    }

    pub fn last_seq(&self) -> Seq {
        self.seq
    }

    pub fn last_tick(&self) -> Tick {
        self.last_tick
    }

    pub fn durability(&self) -> Durability {
        self.durability
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn next_due(&mut self) -> Option<Tick> {
        self.engine.next_due()
    }

    pub fn submit(&mut self, body: EntryBody, tick: Tick) -> Seq {
        self.seq += 1;
        self.last_tick = self.last_tick.max(tick);
        let entry = IngestEntry {
            seq: self.seq,
            tick: self.last_tick,
            body,
        };
        let mut events = Vec::new();
        self.engine.sigs().take();
        self.engine
            .apply(&entry, &mut events)
            .expect("the node assigns dense seqs and monotone ticks");
        let sigs = self.engine.sigs().take();
        let bytes = nd_crypto::encode(&entry);
        let entry_hash = entry_hash_from_bytes(&entry, &bytes);
        let prev_log_hash = self.log_hash;
        self.log_hash = log::fold(&prev_log_hash, &entry_hash);
        self.pending.push(Pending {
            entry,
            bytes,
            entry_hash,
            prev_log_hash,
            events,
            sigs,
        });
        self.seq
    }

    pub fn seal(&mut self) -> io::Result<Option<Sealed>> {
        if self.pending.is_empty() {
            return Ok(None);
        }
        let size: usize = self.pending.iter().map(|p| 8 + p.bytes.len()).sum();
        let mut frames = Vec::with_capacity(size);
        let mut offsets = Vec::with_capacity(self.pending.len());
        for p in &self.pending {
            offsets.push(self.log_len + frames.len() as u64);
            logfile::frame_bytes(&p.bytes, &mut frames);
        }
        self.file.append(&frames)?;
        if self.durability == Durability::Power {
            self.file.sync()?;
        }
        self.log_len += frames.len() as u64;
        let checkpoint = Checkpoint {
            last_seq: self.seq,
            tick: self.last_tick,
            log_hash: self.log_hash,
        };
        let sig = self.operator.sign(domain::CHECKPOINT, &nd_crypto::encode(&checkpoint));
        let checkpoint = SignedCheckpoint { checkpoint, sig };

        let mut pending = std::mem::take(&mut self.pending);
        let mut blocks = Vec::new();
        let mut block_offsets = Vec::new();
        for p in &mut pending {
            let sigs = std::mem::take(&mut p.sigs);
            if let Some((h, b, at)) = self.build(&p.entry, &p.entry_hash, &p.events, sigs)? {
                blocks.push((h, b));
                block_offsets.push(at);
            }
        }
        let hashes: Arc<[Hash]> = pending.iter().map(|p| p.entry_hash).collect();
        let shared = Arc::new(checkpoint.clone());
        let outputs = pending
            .into_iter()
            .zip(offsets)
            .enumerate()
            .map(|(i, (p, log_offset))| Output {
                ack: Ack {
                    seq: p.entry.seq,
                    tick: p.entry.tick,
                    entry_hash: p.entry_hash,
                    status: ack_status(&p.events),
                },
                entry: p.entry,
                bytes: p.bytes,
                log_offset,
                events: p.events,
                prev_log_hash: p.prev_log_hash,
                later: (hashes.clone(), i + 1),
                checkpoint: shared.clone(),
            })
            .collect();
        if self.seq >= self.snapshot_seq + SNAPSHOT_EVERY {
            self.write_snapshot_async();
        }
        Ok(Some(Sealed {
            checkpoint,
            outputs,
            blocks,
            block_offsets,
        }))
    }

    fn build(
        &mut self,
        entry: &IngestEntry,
        entry_hash: &Hash,
        core_events: &[EventRecord],
        sigs: SigLog,
    ) -> io::Result<Option<(SignedBlockHeader, Block, u64)>> {
        let height = height_of(entry.tick);
        let finished_core = match &self.core_block {
            Some((h, _)) if *h < height => self.core_block.take(),
            _ => None,
        };
        self.builder.sigs().load(sigs);
        let block = self
            .builder
            .apply_hashed(entry, entry_hash)
            .map_err(|f| invalid(format!("builder: {f}")))?;
        let leaves = core_events.iter().map(log::event_leaf);
        match &mut self.core_block {
            Some((_, l)) => l.extend(leaves),
            None => self.core_block = Some((height, leaves.collect())),
        }
        let Some(block) = block else { return Ok(None) };
        if let Some((_, core)) = finished_core
            && nd_crypto::merkle::root(&core) != block.header.event_root
        {
            return Err(io::Error::other(format!(
                "determinism failure in block {}: builder and core disagree; halting",
                block.header.height
            )));
        }
        let signed = sign_header(&self.operator, block.header.clone());
        let bytes = nd_crypto::encode(&(&signed, &block));
        let mut frame = Vec::with_capacity(4 + bytes.len());
        frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        frame.extend_from_slice(&bytes);
        self.blocks_file.append(&frame)?;
        let at = self.blocks_len;
        self.blocks_len += frame.len() as u64;
        Ok(Some((signed, block, at)))
    }
}

fn ack_status(events: &[EventRecord]) -> AckStatus {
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
