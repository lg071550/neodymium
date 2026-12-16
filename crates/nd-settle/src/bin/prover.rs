use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nd_engine::records::Genesis;
use nd_engine::store::Store;
use nd_engine::{Engine, MemStore, VerifyAll};
use nd_settle::circuit::BatchCircuit;
use nd_settle::l1::{self, Rpc, SendError};
use nd_settle::model::{Kind, Regs, Settlement, SlotWitness};
use nd_settle::prove::Batcher;
use nd_settle::{solidity, stream};
use nd_types::*;
use sha3::{Digest, Keccak256};

const K: usize = 8;

static NODE_HTTP: std::sync::LazyLock<ureq::Agent> =
    std::sync::LazyLock::new(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build());

const ADMIN_HEADER: &str = "x-nd-admin-token";
const ADMIN_FILE: &str = "admin-token";

const L1_TRIES: u32 = 20;

struct Meta {
    witness_bytes: Option<usize>,
    da_hash: Option<[u8; 32]>,
    quote: bool,
    took: Duration,
    paid: usize,
    op_count: usize,
    root_in: [u8; 32],
    regs_in: [u8; 32],
    regs_out: [u8; 32],
    root_out: [u8; 32],
}

mod common;
use common::arg;

fn halt(msg: impl std::fmt::Display) -> ! {
    eprintln!("nd-prover: STOPPED: {msg}");
    std::process::exit(1)
}

fn get(url: &str) -> Result<Vec<u8>, String> {
    let resp = NODE_HTTP.get(url).call().map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

fn fetch_genesis(node: &str) -> Result<Genesis, String> {
    let url = format!("{node}/v1/replication/genesis");
    let g = get(&url).map_err(|e| format!("{url}: {e}"))?;
    let body = g
        .len()
        .checked_sub(32)
        .map(|n| &g[..n])
        .ok_or_else(|| format!("{url}: {} bytes, too short for a genesis and the operator key", g.len()))?;
    borsh::from_slice(body).map_err(|e| format!("{url}: not a genesis: {e}"))
}

fn fetch_entries(node: &str, from: Seq, max: usize) -> Result<Vec<IngestEntry>, String> {
    let bytes = get(&format!("{node}/v1/replication/entries?from={from}&max={max}"))?;
    borsh::from_slice(&bytes).map_err(|e| format!("entries from seq {from}: not a borsh entry list: {e}"))
}

fn valid_token(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

fn admin_token(data: &Path) -> Option<String> {
    if let Ok(t) = std::env::var("ND_ADMIN_TOKEN") {
        let t = t.trim();
        if valid_token(t) {
            return Some(t.to_string());
        }
        eprintln!(
            "ND_ADMIN_TOKEN is not 64 hex characters; reading {}",
            data.join(ADMIN_FILE).display()
        );
    }
    let t = std::fs::read_to_string(data.join(ADMIN_FILE)).ok()?;
    let t = t.trim();
    valid_token(t).then(|| t.to_string())
}

struct L1 {
    streaming: bool,
    rpc: Rpc,
    rollup: String,
    vault: String,
    operator: String,

    deploy_block: u64,
}

fn block_number(v: &serde_json::Value) -> Option<u64> {
    match v {
        serde_json::Value::Number(n) => n.as_u64(),
        serde_json::Value::String(s) => match s.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        },
        _ => None,
    }
}

fn parse_l1(text: &str) -> Result<L1, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if v["provisional"] == true {
        return Err("deployment is provisional".into());
    }
    let field = |name: &str| {
        v[name]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("missing {name}"))
    };
    Ok(L1 {
        streaming: v["settlement_version"] == 16,
        rpc: Rpc::new(field("rpc")?),
        rollup: field("rollup")?.into(),
        vault: field("vault")?.into(),
        operator: field(if v["prover"].is_null() { "operator" } else { "prover" })?.into(),
        deploy_block: match v.get("deploy_block") {
            None => 0,
            Some(b) => block_number(b).ok_or("invalid deploy_block")?,
        },
    })
}

fn load_l1(data: &Path) -> Option<L1> {
    let path = data.join("l1.json");
    match std::fs::read_to_string(&path) {
        Ok(text) => Some(parse_l1(&text).unwrap_or_else(|e| halt(format!("{}: {e}", path.display())))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => halt(format!("{}: {e}", path.display())),
    }
}

struct OnChain {
    batches: u64,
    root: [u8; 32],
    regs: [u8; 32],
    processed_inbox: u64,
}

fn on_chain(l1: &L1) -> Result<OnChain, String> {
    Ok(OnChain {
        batches: l1.rpc.view_u64(&l1.rollup, "batches()")?,
        root: l1.rpc.view_word(&l1.rollup, "root()")?,
        regs: l1.rpc.view_word(&l1.rollup, "regsHash()")?,
        processed_inbox: l1.rpc.view_u64(&l1.vault, "processedInbox()")?,
    })
}

fn landed(l1: &L1, n: u64, expected: &Meta) -> Result<u64, String> {
    let count = l1.rpc.view_u64(&l1.rollup, "batches()")?;
    if count >= n {
        let mut history = History::load(l1, n)?;
        let regs = history.regs(l1, n)?;
        if history.root(n) != Some(expected.root_out) || regs != expected.regs_out {
            halt(format!(
                "batch {n}: Rollup root or register hash differs from the local proof"
            ));
        }
    }
    Ok(count)
}

fn calldata(
    streaming: bool,
    batch_seq: u64,
    inbox_from: u64,
    b: &BatchCircuit,
    inbox_index: u64,
    proof: &ark_groth16::Proof<ark_bn254::Bn254>,
) -> (Vec<u8>, Vec<u8>) {
    let ws = l1::withdrawals(&b.slots);
    let da_batch = nd_settle::da::DaBatch {
        proof_seq: batch_seq,
        inbox_from: inbox_from as u32,
        inbox_to: inbox_index as u32,
        root_prev: solidity::fr_bytes(&b.root_in),
        root_next: solidity::fr_bytes(&b.root_out),
        records: nd_settle::da::collect_dirty_leaves(&b.slots),
        outbox: ws.clone(),
    };
    let da_bytes = if streaming {
        let wire = stream::wire::encode_batch(b).unwrap_or_else(|e| halt(e));
        nd_settle::da::encode_stream_da(&da_batch, &wire)
    } else {
        nd_settle::da::encode_batch_da(&da_batch)
    };
    let root_out = solidity::fr(&b.root_out);
    let regs_out = solidity::fr(&register_commitment(&b.regs_out, streaming));
    let inbox_out = solidity::fr(&b.regs_out.inbox);
    let outbox_out = solidity::fr(&b.regs_out.outbox);
    let cd = l1::submit_batch_with_da_calldata(
        &l1::BatchCalldata {
            quote: b.quote,
            proof,
            root_out: &root_out,
            regs_out: &regs_out,
            inbox_out: &inbox_out,
            inbox_index,
            outbox_out: &outbox_out,
            ws: &ws,
        },
        &da_bytes,
    );
    (cd, da_bytes)
}

impl Meta {
    fn report(&self, batch: u64, (first_seq, last_seq): (Seq, Seq), l1: bool) -> serde_json::Value {
        let word = |x: &[u8; 32]| format!("0x{}", hex::encode(x));
        serde_json::json!({
            "batch": batch, "first_seq": first_seq, "last_seq": last_seq, "quote": self.quote,
            "l1": l1, "op_count": self.op_count, "prove_ms": self.took.as_millis() as u64,

            "proof_bytes": (2 + 4 + 2) * 32, "witness_bytes": self.witness_bytes,
            "da_hash": self.da_hash.as_ref().map(word),
            "prev_root": word(&self.root_in), "new_root": word(&self.root_out),
            "prev_regs": word(&self.regs_in), "new_regs": word(&self.regs_out),
        })
    }
}

fn report(node: &str, data: &Path, batch: u64, range: (Seq, Seq), meta: &Meta, l1: bool) {
    let body = meta.report(batch, range, l1);
    let mut req = NODE_HTTP
        .post(&format!("{node}/v1/proven"))
        .timeout(Duration::from_secs(2));
    match admin_token(data) {
        Some(t) => req = req.set(ADMIN_HEADER, &t),
        None => eprintln!(
            "batch {batch}: no admin token (ND_ADMIN_TOKEN or {}); the node will refuse the report",
            data.join(ADMIN_FILE).display()
        ),
    }
    match req.send_json(body) {
        Ok(response) => {
            if let Err(e) = std::io::copy(&mut response.into_reader(), &mut std::io::sink()) {
                eprintln!("batch {batch}: reading the node's acknowledgement failed: {e}");
            }
        }
        Err(e) => eprintln!("batch {batch}: reporting to the node failed: {e}"),
    }
}

fn resubmit(l1: &L1, n: u64, data: &[u8], expected: &Meta, first: SendError) -> String {
    eprintln!("batch {n}: L1 submit failed ({first}); checking the Rollup");
    let mut last = first;
    let mut resent = false;
    let mut tries = 0u32;
    let mut wait = Duration::from_secs(1);
    loop {
        match landed(l1, n, expected) {
            Ok(batches) if batches >= n => {
                return format!("verified on L1 (found on the Rollup after: {last})");
            }
            Ok(batches) if batches + 1 < n => halt(format!(
                "batch {n}: the Rollup is at batch {batches}, so batch {} is missing",
                batches + 1
            )),
            Ok(_) => {
                let refused = match &last {
                    SendError::NotSent { reverts, .. } => *reverts,

                    SendError::Reverted { .. } => resent,
                    SendError::Unknown { .. } => false,
                };
                if refused {
                    halt(format!("batch {n}: the Rollup refuses it: {last}"));
                }
                tries += 1;
                if tries > L1_TRIES {
                    halt(format!(
                        "batch {n}: not on L1 after {L1_TRIES} attempts; last error: {last}"
                    ));
                }
                match l1
                    .rpc
                    .send_and_wait(&l1.operator, &l1.rollup, data, Duration::from_secs(600))
                {
                    Ok(_) => return format!("verified on L1 (after {tries} resubmission(s))"),
                    Err(e) => {
                        eprintln!("batch {n}: resubmission failed: {e}");
                        last = e;
                        resent = true;
                    }
                }
            }
            Err(e) => {
                tries += 1;
                if tries > L1_TRIES {
                    halt(format!(
                        "batch {n}: cannot read the Rollup ({e}); last submit error: {last}"
                    ));
                }
                eprintln!("batch {n}: reading the Rollup failed ({e}); retrying");
            }
        }
        std::thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_secs(10));
    }
}

struct SeqRanges {
    queued: VecDeque<Seq>,
    done: Seq,
}

impl SeqRanges {
    fn cut(&mut self, k: usize, ingested: Seq) -> (Seq, Seq) {
        let n = k.min(self.queued.len());
        self.queued.drain(..n);
        let last = self
            .queued
            .front()
            .map_or(ingested, |&s| s.saturating_sub(1))
            .max(self.done);
        let range = (self.done + 1, last);
        self.done = last;
        range
    }
}

struct Cut {
    n: u64,
    batch: BatchCircuit,
    range: (Seq, Seq),
    inbox_from: u64,
}

fn inbox_slots(b: &BatchCircuit) -> u64 {
    b.slots.iter().filter(|w| w.kind == Kind::Inbox).count() as u64
}

struct Chain {
    markets: Vec<MarketId>,
    engine: Engine<MemStore, VerifyAll>,
    model: Settlement,
    batcher: Batcher,
    ranges: SeqRanges,

    batches: u64,

    inbox: u64,
}

impl Chain {
    fn genesis(g: &Genesis, dev: bool) -> Self {
        Self::with_scheme(g, dev, false)
    }
    fn with_scheme(g: &Genesis, dev: bool, streaming: bool) -> Self {
        let model = if streaming {
            Settlement::stream_genesis(g)
        } else {
            Settlement::genesis(g)
        };
        Self {
            markets: g.markets.iter().map(|m| m.id).collect(),
            engine: Engine::genesis(g, VerifyAll),
            batcher: Batcher::new(K, &model).dev(dev),
            model,
            ranges: SeqRanges {
                queued: VecDeque::new(),
                done: 0,
            },
            batches: 0,
            inbox: 0,
        }
    }

    fn cut(&mut self, batch: BatchCircuit, ingested: Seq) -> Cut {
        self.batches += 1;
        let inbox_from = self.inbox;
        self.inbox += inbox_slots(&batch);
        let range = self.ranges.cut(batch.slots.len(), ingested);
        Cut {
            n: self.batches,
            batch,
            range,
            inbox_from,
        }
    }

    fn check_replay(&mut self, seq: Seq) -> Result<(), String> {
        let accounts = nd_engine::ledger::all_account_ids(self.engine.store.globals().next_account);
        self.model
            .check_against(&mut self.engine, &self.markets, &accounts)
            .map_err(|reason| format!("entry {seq}: settlement replay mismatch: {reason}"))
    }

    fn apply(&mut self, e: &IngestEntry) -> Result<(usize, Vec<Cut>), String> {
        let ops = self.replay(e)?;
        Ok(self.queue(e.seq, ops))
    }
    fn replay(&mut self, e: &IngestEntry) -> Result<Vec<SlotWitness>, String> {
        let mut events = Vec::new();
        if let Err(f) = self.engine.apply(e, &mut events) {
            return Err(format!("replaying entry {}: {f}", e.seq));
        }
        let ops = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.model.ingest(e, &events)))
            .map_err(|_| format!("entry {}: settlement model could not ingest the entry", e.seq))?;
        self.check_replay(e.seq)?;
        Ok(ops)
    }
    fn queue(&mut self, seq: Seq, ops: Vec<SlotWitness>) -> (usize, Vec<Cut>) {
        let made = ops.len();
        self.ranges.queued.extend(ops.iter().map(|_| seq));
        self.batcher.push(ops);
        let mut cuts = Vec::new();
        while let Some(b) = self.batcher.next_full() {
            cuts.push(self.cut(b, seq));
        }
        (made, cuts)
    }

    fn flush(&mut self, ingested: Seq) -> Option<Cut> {
        let b = self.batcher.flush(&mut self.model)?;
        Some(self.cut(b, ingested))
    }

    fn root(&self) -> [u8; 32] {
        solidity::fr_bytes(&self.model.root())
    }

    fn regs(&self) -> [u8; 32] {
        solidity::fr_bytes(&register_commitment(&self.model.regs, self.model.is_stream()))
    }

    fn flushed_regs(&mut self) -> [u8; 32] {
        if self.model.is_stream() {
            return self.regs();
        }
        let saved = self.model.regs;
        for _ in self.batcher.pending()..K {
            self.model.noop();
        }
        let h = self.regs();
        self.model.regs = saved;
        h
    }
}

#[cfg(test)]
fn regs_hash(r: &Regs) -> [u8; 32] {
    solidity::fr_bytes(&r.hash())
}

struct History {
    roots: Vec<[u8; 32]>,
    txs: Vec<String>,
    regs: BTreeMap<u64, [u8; 32]>,
}

impl History {
    fn load(l1: &L1, upto: u64) -> Result<Self, String> {
        let topic = format!(
            "0x{}",
            hex::encode(Keccak256::digest(b"BatchProven(uint256,uint256,uint256,uint256)"))
        );
        let latest = l1.rpc.block_number()?;
        let mut found: BTreeMap<u64, ([u8; 32], String)> = BTreeMap::new();
        let (mut from, mut window) = (l1.deploy_block, 10_000u64);
        while from <= latest {
            let to = from.saturating_add(window - 1).min(latest);
            let logs = match l1.rpc.logs(&l1.rollup, &[Some(topic.clone())], from, to) {
                Ok(logs) => logs,
                Err(e) if window > 1 => {
                    window = (window / 4).max(1);
                    eprintln!("eth_getLogs {from}..{to}: {e}; narrowing the range to {window} blocks");
                    continue;
                }
                Err(e) => return Err(format!("reading BatchProven logs from block {from}: {e}")),
            };
            for log in logs {
                if log["removed"].as_bool() == Some(true) {
                    continue;
                }
                let n = log["topics"][1]
                    .as_str()
                    .ok_or("BatchProven log without a batch topic")
                    .and_then(|t| l1::word_of(t).map_err(|_| "bad batch topic"))
                    .and_then(|w| l1::word_u64_of(&w).map_err(|_| "bad batch topic"))?;
                let root = l1::word_of(log["data"].as_str().ok_or("BatchProven log without data")?)?;
                let tx = log["transactionHash"]
                    .as_str()
                    .ok_or("BatchProven log without a transaction hash")?;
                found.insert(n, (root, tx.to_string()));
            }
            from = to + 1;
        }
        let mut h = Self {
            roots: Vec::new(),
            txs: Vec::new(),
            regs: BTreeMap::new(),
        };
        for n in 1..=upto {
            let (root, tx) = found.remove(&n).ok_or_else(|| {
                format!(
                    "no BatchProven log for batch {n} at or after block {} (is l1.json's deploy_block right?)",
                    l1.deploy_block
                )
            })?;
            h.roots.push(root);
            h.txs.push(tx);
        }
        Ok(h)
    }

    fn root(&self, n: u64) -> Option<[u8; 32]> {
        self.roots.get(usize::try_from(n).ok()?.checked_sub(1)?).copied()
    }

    fn regs(&mut self, l1: &L1, n: u64) -> Result<[u8; 32], String> {
        if let Some(r) = self.regs.get(&n) {
            return Ok(*r);
        }
        let tx = &self.txs[(n - 1) as usize];
        let input = l1
            .rpc
            .tx_input(tx)?
            .ok_or_else(|| format!("batch {n}: the L1 node does not know transaction {tx}"))?;

        let word = |i: usize| -> Option<[u8; 32]> { input.get(4 + 32 * i..4 + 32 * (i + 1))?.try_into().ok() };
        let direct = input.get(..4) == Some(&l1::selector(l1::SUBMIT_BATCH_WITH_DA)[..]);
        match (direct, word(9), word(10)) {
            (true, Some(root), Some(regs)) if Some(root) == self.root(n) => {
                self.regs.insert(n, regs);
                Ok(regs)
            }
            _ => Err(format!(
                "batch {n}: transaction {tx} is not a direct submitBatchWithDA call with the logged root"
            )),
        }
    }
}

fn catch_up(chain: &mut Chain, node: &str, l1: &L1, on: &OnChain) -> Result<(Seq, Vec<Cut>), String> {
    let finish = |root: [u8; 32], regs: [u8; 32], inbox: u64, last_seq: Seq| -> Result<(), String> {
        if (root, regs) != (on.root, on.regs) {
            return Err(format!(
                "after batch {} the model has root 0x{} / regs 0x{}, but L1 has 0x{} / 0x{}",
                on.batches,
                hex::encode(root),
                hex::encode(regs),
                hex::encode(on.root),
                hex::encode(on.regs)
            ));
        }
        if inbox != on.processed_inbox {
            return Err(format!(
                "after batch {} the model consumed {inbox} inbox messages but the Vault processed {}",
                on.batches, on.processed_inbox
            ));
        }
        if on.batches > 0 {
            println!(
                "L1 batch {} ends at seq {last_seq} (inbox {inbox}); proving from batch {}",
                on.batches,
                on.batches + 1
            );
        }
        Ok(())
    };
    if on.batches == 0 {
        finish(chain.root(), chain.regs(), 0, 0).map_err(|e| format!("{e} (is l1.json for this exchange?)"))?;
        return Ok((1, Vec::new()));
    }
    println!("L1 has {} batches; finding where they end in the log ...", on.batches);
    let mut hist = History::load(l1, on.batches)?;
    let target = |hist: &mut History, n: u64| -> Result<[u8; 32], String> {
        if n == on.batches { Ok(on.regs) } else { hist.regs(l1, n) }
    };
    let mut next_seq: Seq = 1;
    loop {
        let entries = match fetch_entries(node, next_seq, 2_000) {
            Ok(es) => es,
            Err(e) => {
                eprintln!("node: {e}");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        if entries.is_empty() {
            return Err(format!(
                "the node's log ends at seq {} with {} of L1's {} batches matched",
                next_seq - 1,
                chain.batches,
                on.batches
            ));
        }
        for e in &entries {
            let (_, cuts) = chain.apply(e)?;
            next_seq = e.seq + 1;
            let mut cuts = cuts.into_iter();
            while let Some(c) = cuts.next() {
                let root = solidity::fr_bytes(&c.batch.root_out);
                if hist.root(c.n) != Some(root) {
                    return Err(format!(
                        "batch {} (seqs {}..={}): the model's root 0x{} differs from L1's",
                        c.n,
                        c.range.0,
                        c.range.1,
                        hex::encode(root)
                    ));
                }
                if c.n == on.batches {
                    let inbox = c.inbox_from + inbox_slots(&c.batch);
                    finish(
                        root,
                        solidity::fr_bytes(&register_commitment(&c.batch.regs_out, chain.model.is_stream())),
                        inbox,
                        c.range.1,
                    )?;
                    return Ok((next_seq, cuts.collect()));
                }
            }
            let n = chain.batches + 1;
            if chain.batcher.pending() > 0
                && hist.root(n) == Some(chain.root())
                && chain.flushed_regs() == target(&mut hist, n)?
            {
                let c = chain.flush(e.seq).expect("slots are pending");
                if c.n == on.batches {
                    finish(
                        chain.root(),
                        solidity::fr_bytes(&register_commitment(&c.batch.regs_out, chain.model.is_stream())),
                        chain.inbox,
                        c.range.1,
                    )?;
                    return Ok((next_seq, Vec::new()));
                }
            }
        }
    }
}

fn stream_resume(chain: &mut Chain, node: &str, l1: &L1, on: &OnChain) -> Result<(Seq, Vec<Cut>), String> {
    let mut left = l1.rpc.view_u64(&l1.rollup, "operations()")?;
    let inbox = l1.rpc.view_word(&l1.rollup, "inbox()")?;
    let outbox = l1.rpc.view_word(&l1.rollup, "outbox()")?;
    if left < on.batches || left > on.batches.saturating_mul(stream::LOCAL.slots as u64) {
        return Err("invalid stream operation count".into());
    }
    let report = NODE_HTTP
        .get(&format!("{node}/v1/proofs/batches?limit=1"))
        .call()
        .ok()
        .and_then(|r| r.into_json::<serde_json::Value>().ok())
        .and_then(|v| {
            let last = v["batches"].as_array()?.last()?;
            if last["batch"] != on.batches
                || last["l1"] != true
                || last["new_root"] != format!("0x{}", hex::encode(on.root))
                || last["new_regs"] != format!("0x{}", hex::encode(on.regs))
            {
                return None;
            }
            last["last_seq"].as_u64()
        })
        .unwrap_or(0);
    let mut next = 1;
    let mut committed = 0;
    let mut consumed = 0;
    let mut root = chain.model.root();
    let mut regs = chain.model.regs;
    let mut remainder = vec![];
    while left > 0 || committed < report {
        let entries = fetch_entries(node, next, 2000)?;
        if entries.is_empty() {
            return Err("node log ends before the committed stream".into());
        }
        for e in entries {
            if e.seq != next {
                return Err(format!("stream replay expected entry {next}"));
            }
            let mut slots = chain.replay(&e)?;
            let n = slots.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            consumed += slots[..n].iter().filter(|w| w.kind == Kind::Inbox).count() as u64;
            if n > 0 {
                let w = &slots[n - 1];
                root = stream::path_root(w.leaves.last().expect("leaf"), true);
                regs = w.regs_after;
                left -= n as u64;
            }
            next += 1;
            if n < slots.len() {
                if e.seq <= report {
                    return Err("reported receipt covers an incomplete stream entry".into());
                }
                remainder = slots.split_off(n);
                break;
            }
            committed = e.seq;
            if left == 0 && committed >= report {
                break;
            }
        }
        if !remainder.is_empty() {
            break;
        }
    }
    if left != 0
        || solidity::fr_bytes(&root) != on.root
        || solidity::fr_bytes(&stream::commitment(&regs)) != on.regs
        || solidity::fr_bytes(&regs.inbox) != inbox
        || solidity::fr_bytes(&regs.outbox) != outbox
        || consumed != on.processed_inbox
    {
        return Err("replayed stream differs from the Rollup or its Vault".into());
    }
    chain.batches = on.batches;
    chain.inbox = consumed;
    chain.ranges.done = committed;
    chain.batcher = Batcher::stream_at(root, regs);
    let (_, cuts) = chain.queue(next - 1, remainder);
    Ok((next, cuts))
}

fn stream_workers(
    p: Arc<stream::Authorizer>,
    jobs: Arc<Mutex<mpsc::Receiver<(u64, BatchCircuit)>>>,
    done: mpsc::SyncSender<(u64, BatchCircuit, ark_groth16::Proof<ark_bn254::Bn254>, Duration)>,
    timings: bool,
) {
    let (send, assignments) = mpsc::sync_channel(2);
    let (proofs, verify) = mpsc::sync_channel(2);
    std::thread::spawn(move || {
        while let Ok((n, b)) = jobs.lock().expect("synthesis queue").recv() {
            let time = Instant::now();
            let z = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut trace = stream::Trace::empty(stream::LOCAL);
                for w in &b.slots {
                    trace.push(w).unwrap_or_else(|e| halt(format!("batch {n}: {e}")));
                }
                trace.assignment().expect("stream witness")
            }))
            .unwrap_or_else(|_| halt(format!("batch {n}: synthesis failed")));
            if send.send((n, b, z, time.elapsed())).is_err() {
                return;
            }
        }
    });
    let prover = p.clone();
    std::thread::spawn(move || {
        for (n, b, z, synth) in assignments {
            let time = Instant::now();
            let proof = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| prover.prove(&z)))
                .unwrap_or_else(|_| halt(format!("batch {n}: proving failed")));
            let compute = time.elapsed();
            let public = z[1..=stream::LOCAL.inputs()].to_vec();
            if proofs.send((n, b, public, proof, synth, compute)).is_err() {
                return;
            }
        }
    });
    std::thread::spawn(move || {
        for (n, b, public, proof, synth, compute) in verify {
            let time = Instant::now();
            if !p.verify(&public, &proof) {
                halt(format!("batch {n}: local Groth16 verification failed"));
            }
            let verified = time.elapsed();
            if timings {
                println!(
                    "stage batch={n} quote=false synth_us={} compute_us={} verify_us={} slots={}",
                    synth.as_micros(),
                    compute.as_micros(),
                    verified.as_micros(),
                    b.slots.len()
                );
            }
            if done.send((n, b, proof, synth + compute + verified)).is_err() {
                return;
            }
        }
    });
}

fn register_commitment(r: &Regs, streaming: bool) -> nd_zk::F {
    if streaming { stream::commitment(r) } else { r.hash() }
}
fn main() {
    let stream_arg = std::env::args().any(|a| a == "--stream");
    if std::env::args().any(|a| a == "--key-prefix") {
        if stream_arg {
            let shape = stream::LOCAL;
            println!(
                "stream-v16-{}-{}-{}-{}",
                shape.signatures, shape.actions, shape.balances, shape.slots
            );
            return;
        }
        println!("settle-v{}", nd_settle::prove::CIRCUIT_VERSION);
        return;
    }
    if let Some(acct) = arg("--escape") {
        return escape_proof(acct.parse().expect("--escape ACCOUNT"));
    }
    if std::env::args().any(|a| a == "--genesis") {
        let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data/node".into()));
        let path = data.join("genesis.bin");
        let bytes = std::fs::read(&path).unwrap_or_else(|e| halt(format!("{}: {e}", path.display())));
        let g = borsh::from_slice(&bytes).unwrap_or_else(|e| halt(format!("{}: {e}", path.display())));
        let (root, regs) = if stream_arg
            || std::fs::read(data.join("l1.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .is_some_and(|v| v["settlement_version"] == 16)
        {
            stream::genesis_commitment(&g)
        } else {
            Settlement::genesis_commitment(&g)
        };
        println!("{} {}", solidity::fr(&root), solidity::fr(&regs));
        return;
    }
    let node = arg("--node").unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data/node".into()));
    let workers: usize = arg("--workers").and_then(|x| x.parse().ok()).unwrap_or(1).max(1);
    let flush_after = Duration::from_millis(arg("--flush-ms").map_or(900, |v| {
        v.parse::<u64>().expect("--flush-ms must be a duration in milliseconds")
    }));
    let l1 = if std::env::args().any(|a| a == "--no-submit") {
        if std::fs::read(data.join("l1.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|v| v["settlement_version"] == 16)
        {
            halt(
                "v16 needs the local EVM to verify the authenticated state openings. Use the dev Rollup or run independent replay with reconcile.",
            );
        }
        None
    } else {
        load_l1(&data)
    };
    println!(
        "prover: following {node}; {}",
        if l1.is_some() {
            "submitting proofs to the L1 Rollup"
        } else {
            "not submitting (no l1.json or --no-submit)"
        }
    );

    let genesis = fetch_genesis(&node).unwrap_or_else(|e| halt(e));
    let dev = std::env::args().any(|a| a == "--dev");
    let streaming = l1.as_ref().is_some_and(|l| l.streaming) || stream_arg;
    if streaming && (!dev || l1.as_ref().is_none_or(|l| !l.streaming)) {
        halt("stream settlement requires --dev and a local stream Rollup");
    }
    let mut chain = if streaming {
        Chain::with_scheme(&genesis, dev, true)
    } else {
        Chain::genesis(&genesis, dev)
    };

    let (mut next_seq, rest) = match &l1 {
        Some(l) => {
            let on = on_chain(l).unwrap_or_else(|e| halt(format!("reading the L1 state: {e}")));
            let t = Instant::now();
            let r = if streaming {
                stream_resume(&mut chain, &node, l, &on)
            } else {
                catch_up(&mut chain, &node, l, &on)
            }
            .unwrap_or_else(|e| halt(format!("resuming after L1 batch {}: {e}", on.batches)));
            if on.batches > 0 {
                println!("caught up with L1 in {:.1?}", t.elapsed());
            }
            r
        }
        None => (1, Vec::new()),
    };
    let (first_batch, first_inbox) = rest
        .first()
        .map_or((chain.batches + 1, chain.inbox), |c| (c.n, c.inbox_from));
    let batch_seqs: Arc<Mutex<BTreeMap<u64, (Seq, Seq)>>> = Arc::default();

    let timings = std::env::var_os("ND_PROVER_TIMINGS").is_some();
    let capacity = workers.max(2) * 2;
    let (job_tx, job_rx) = mpsc::sync_channel::<(u64, BatchCircuit)>(capacity);
    let (done_tx, done_rx) =
        mpsc::sync_channel::<(u64, BatchCircuit, ark_groth16::Proof<ark_bn254::Bn254>, Duration)>(capacity);
    let job_rx = Arc::new(Mutex::new(job_rx));
    if streaming {
        let t = Instant::now();
        let p = Arc::new(common::stream(false).unwrap_or_else(|e| halt(e)));
        let l = l1.as_ref().expect("stream Rollup");
        if l.rpc.view_u64(&l.rollup, "DA_VERSION()") != Ok(3)
            || l.rpc.view_word(&l.rollup, "verifierVkHash()") != Ok(solidity::vk_hash(&p.keys().pk.vk))
        {
            halt("stream verification key or Rollup version mismatch");
        }
        let (constraints, domain, gpu) = p.dimensions();
        println!(
            "prover ready in {:.1?} (local stream, {constraints} constraints, domain {domain}, CUDA={gpu})",
            t.elapsed()
        );
        stream_workers(p, job_rx.clone(), done_tx.clone(), timings);
    } else {
        println!("loading proving keys (k = {K}) ...");
        let prover = Arc::new(common::prover(K, dev, l1.is_none()).unwrap_or_else(|e| halt(e)));
        if let Some(l) = &l1 {
            l.rpc.check_verifiers(&l.rollup, &prover).unwrap_or_else(|e| halt(e));
        }
        let t_warm = Instant::now();
        prover.try_warm_up().unwrap_or_else(|e| halt(e));
        let devices = prover.gpu_count();

        println!(
            "prover ready in {:.1?} (full: {}, quote: {}, {devices} CUDA devices, parallel CPU synthesis)",
            t_warm.elapsed(),
            prover.backend(false),
            prover.backend(true)
        );
        if devices > 0 {
            let (synth_tx, synth_rx) = mpsc::sync_channel::<(u64, BatchCircuit, Vec<nd_zk::F>, Duration)>(devices * 2);
            let synth_rx = Arc::new(Mutex::new(synth_rx));
            for _ in 0..devices {
                let job_rx = job_rx.clone();
                let synth_tx = synth_tx.clone();
                let p_synth = prover.clone();
                std::thread::spawn(move || {
                    loop {
                        let job = job_rx.lock().expect("synthesis queue").recv();
                        let Ok((n, b)) = job else { return };
                        let t = Instant::now();
                        let assign = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p_synth.synthesize(&b)))
                            .unwrap_or_else(|_| halt(format!("batch {n}: synthesis panicked (message above)")));
                        if synth_tx.send((n, b, assign, t.elapsed())).is_err() {
                            return;
                        }
                    }
                });
                let p_gpu = prover.clone();
                let tx = done_tx.clone();
                let synth_rx = synth_rx.clone();
                std::thread::spawn(move || {
                    loop {
                        let job = synth_rx.lock().expect("CUDA queue").recv();
                        let Ok((n, b, assign, t_synth)) = job else { return };
                        let public = b.public_inputs();
                        let t_gpu = Instant::now();
                        let proof = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            p_gpu.prove_assignment(b.quote, &assign)
                        }))
                        .unwrap_or_else(|_| halt(format!("batch {n}: proving panicked (message above)")));
                        let compute = t_gpu.elapsed();
                        let took = t_synth + compute;
                        let verify = Instant::now();
                        if !p_gpu.verify_kind(b.quote, &public, &proof) {
                            halt(format!(
                                "batch {n}: its proof does not verify (proving keys in target/settle-keys out of date with the circuit?)"
                            ));
                        }
                        if timings {
                            println!(
                                "stage batch={n} quote={} synth_us={} compute_us={} verify_us={}",
                                b.quote,
                                t_synth.as_micros(),
                                compute.as_micros(),
                                verify.elapsed().as_micros()
                            );
                        }
                        if tx.send((n, b, proof, took)).is_err() {
                            return;
                        }
                    }
                });
            }
        } else {
            for _ in 0..workers {
                let (rx, tx, p) = (job_rx.clone(), done_tx.clone(), prover.clone());
                std::thread::spawn(move || {
                    loop {
                        let job = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                        let Ok((n, b)) = job else { return };
                        let public = b.public_inputs();
                        let t = Instant::now();
                        let (proof, synth) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let assign = p.synthesize(&b);
                            let synth = t.elapsed();
                            (p.prove_assignment(b.quote, &assign), synth)
                        }))
                        .unwrap_or_else(|_| halt(format!("batch {n}: proving panicked (message above)")));
                        let took = t.elapsed();
                        let verify = Instant::now();
                        if !p.verify_kind(b.quote, &public, &proof) {
                            halt(format!(
                                "batch {n}: its proof does not verify (proving keys in target/settle-keys out of date with the circuit?)"
                            ));
                        }
                        if timings {
                            println!(
                                "stage batch={n} quote={} synth_us={} compute_us={} verify_us={}",
                                b.quote,
                                synth.as_micros(),
                                (took - synth).as_micros(),
                                verify.elapsed().as_micros()
                            );
                        }
                        if tx.send((n, b, proof, took)).is_err() {
                            return;
                        }
                    }
                });
            }
        }
    }
    drop(job_rx);
    drop(done_tx);
    let (seqs, node_url, data_dir) = (batch_seqs.clone(), node.clone(), data.clone());
    let depth: usize = arg("--inflight").and_then(|x| x.parse().ok()).unwrap_or(4);
    std::thread::spawn(move || {
        let run = std::panic::AssertUnwindSafe(|| {
            let mut ready: BTreeMap<u64, (BatchCircuit, ark_groth16::Proof<ark_bn254::Bn254>, Duration)> =
                BTreeMap::new();
            let mut meta: BTreeMap<u64, Meta> = BTreeMap::new();
            let mut next = first_batch;
            let mut inbox_index = first_inbox;
            let started = Instant::now();
            let mut sender = l1.as_ref().map(|l| {
                let sender = l1::Sender::new(l.rpc.clone(), &l.operator, &l.rollup, depth);
                if streaming { sender.local_stream() } else { sender }
            });
            let report_done = |n: u64, status: String, m: Meta| {
                let range = seqs.lock().ok().and_then(|mut x| x.remove(&n));
                if let Some(range) = range {
                    if timings {
                        println!(
                            "landed batch={n} first={} last={} slots={} since_ms={}",
                            range.0,
                            range.1,
                            m.op_count,
                            started.elapsed().as_millis()
                        );
                    }
                    report(&node_url, &data_dir, n, range, &m, l1.is_some());
                }
                let paid = if m.paid > 0 {
                    format!(", {} withdrawal(s) payable", m.paid)
                } else {
                    String::new()
                };
                let kind = if m.quote { "quote" } else { "full" };
                println!(
                    "batch {n} ({kind}): proved in {:.1?}, {status}{paid} ({:.0?} running)",
                    m.took,
                    started.elapsed()
                );
            };
            let handle = |done: Vec<l1::Done>, meta: &mut BTreeMap<u64, Meta>| {
                let Some(l1) = &l1 else { return };
                for d in done {
                    let Some(m) = meta.remove(&d.tag) else { continue };
                    let status = match d.result {
                        Ok(()) => "verified on L1".to_string(),
                        Err(e) => resubmit(l1, d.tag, &d.data, &m, e),
                    };
                    report_done(d.tag, status, m);
                }
            };
            loop {
                let poll_ms = if meta.is_empty() { 300 } else { 30 };
                match done_rx.recv_timeout(Duration::from_millis(poll_ms)) {
                    Ok((n, b, p, took)) => {
                        ready.insert(n, (b, p, took));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        if let Some(s) = sender.as_mut() {
                            let done = s.drain();
                            handle(done, &mut meta);
                        }
                        return;
                    }
                }
                while let Some((b, p, took)) = ready.remove(&next) {
                    let inbox_from = inbox_index;
                    inbox_index += inbox_slots(&b);
                    let paid = l1::withdrawals(&b.slots).len();
                    let mut m = Meta {
                        witness_bytes: None,
                        da_hash: None,
                        quote: b.quote,
                        took,
                        paid,
                        op_count: b.slots.iter().filter(|s| s.kind != Kind::Noop).count(),
                        root_in: solidity::fr_bytes(&b.root_in),
                        regs_in: solidity::fr_bytes(&register_commitment(&b.regs_in, streaming)),
                        regs_out: solidity::fr_bytes(&register_commitment(&b.regs_out, streaming)),
                        root_out: solidity::fr_bytes(&b.root_out),
                    };
                    match sender.as_mut() {
                        Some(s) => {
                            let (cd, da_bytes) = calldata(streaming, next, inbox_from, &b, inbox_index, &p);
                            m.da_hash = Some(nd_settle::da::da_hash(&da_bytes));
                            if streaming {
                                m.witness_bytes =
                                    Some(nd_settle::da::stream_wire(&da_bytes).unwrap_or_else(|e| halt(e)).len());
                            }
                            meta.insert(next, m);
                            let extra_gas = paid as u64 * 100_000 + da_bytes.len() as u64 * 25;
                            let done = s.send(next, cd, extra_gas);
                            handle(done, &mut meta);
                        }
                        None => report_done(next, "verified locally".into(), m),
                    }
                    next += 1;
                }
                if let Some(s) = sender.as_mut() {
                    let done = s.poll();
                    handle(done, &mut meta);
                }
            }
        });
        if std::panic::catch_unwind(run).is_err() {
            halt("the L1 submitter thread panicked (message above)");
        }
    });

    let send_job = |c: Cut| {
        batch_seqs.lock().expect("batch seqs").insert(c.n, c.range);
        if job_tx.send((c.n, c.batch)).is_err() {
            halt("the proving workers are gone");
        }
    };
    for c in rest {
        send_job(c);
    }
    let mut pending_since = Instant::now();
    loop {
        let entries = match fetch_entries(&node, next_seq, 2_000) {
            Ok(es) => es,
            Err(e) => {
                eprintln!("node: {e}");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        for e in &entries {
            let empty = chain.batcher.pending() == 0;
            let (_, cuts) = chain.apply(e).unwrap_or_else(|err| halt(err));

            if empty || !cuts.is_empty() {
                pending_since = Instant::now();
            }
            for c in cuts {
                send_job(c);
            }
            next_seq = e.seq + 1;
        }
        if entries.len() < 2_000
            && chain.batcher.pending() > 0
            && pending_since.elapsed() >= flush_after
            && batch_seqs.lock().expect("batch seqs").len() <= workers
            && let Some(c) = chain.flush(next_seq - 1)
        {
            send_job(c);
        }
        if entries.len() < 2_000 {
            std::thread::sleep(Duration::from_millis(if entries.is_empty() { 65 } else { 25 }));
        }
    }
}

fn escape_proof(account: u64) {
    let node = arg("--node").unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data/node".into()));
    let l1 = load_l1(&data).expect("l1.json");
    let root = l1
        .rpc
        .eth_call(&l1.rollup, &l1::selector("root()"))
        .expect("Rollup.root()");
    let proven = root.trim_start_matches("0x").to_ascii_lowercase();
    let hex_root = |x: &nd_zk::F| hex::encode(solidity::fr_bytes(x));
    let genesis = fetch_genesis(&node).unwrap_or_else(|e| halt(e));
    let mut engine = Engine::<MemStore, VerifyAll>::genesis(&genesis, VerifyAll);
    let mut model = if l1.streaming {
        Settlement::stream_genesis(&genesis)
    } else {
        Settlement::genesis(&genesis)
    };
    let mut found = (hex_root(&model.root()) == proven)
        .then(|| model.account_proof(account))
        .flatten();
    let mut next_seq: Seq = 1;
    loop {
        let entries = fetch_entries(&node, next_seq, 5_000).unwrap_or_else(|e| halt(e));
        if entries.is_empty() {
            break;
        }
        for e in &entries {
            let mut events = Vec::new();
            if let Err(f) = engine.apply(e, &mut events) {
                halt(format!("replaying entry {}: {f}", e.seq));
            }
            let ops = model.ingest(e, &events);
            let Some(j) = ops.iter().rposition(|w| {
                hex_root(&if l1.streaming {
                    stream::path_root(w.leaves.last().expect("leaf"), true)
                } else {
                    nd_settle::model::root_after(w)
                }) == proven
            }) else {
                next_seq = e.seq + 1;
                continue;
            };
            let Some((mut leaf, _)) = model.account_proof(account) else {
                next_seq = e.seq + 1;
                continue;
            };
            let mut tree = model.tree.clone();
            for w in ops[j + 1..].iter().rev() {
                for l in w.leaves.iter().rev() {
                    tree.update(l.index, l.old);
                }
                let writes_first = matches!(
                    w.kind,
                    Kind::Credit
                        | Kind::Inbox
                        | Kind::Debit
                        | Kind::Transfer
                        | Kind::PosMove
                        | Kind::FillBook
                        | Kind::FillLadder
                        | Kind::TakerEnd
                );
                if writes_first
                    && w.account == account
                    && w.leaves
                        .iter()
                        .any(|l| l.index == nd_settle::account_index(account) && l.old != l.new)
                {
                    leaf = w.acc_old;
                }
                if matches!(w.kind, Kind::Transfer | Kind::PosMove) && w.account2 == account {
                    leaf = w.acc2_old;
                }
            }
            assert_eq!(hex_root(&tree.root()), proven, "rebuilt the proven tree");
            found = Some((leaf, tree.path(nd_settle::account_index(account))));
            next_seq = e.seq + 1;
        }
    }
    let Some((leaf, path)) = found else {
        eprintln!("account {account} is not in the last proven state {proven}");
        std::process::exit(1);
    };
    let path_arg = format!(
        "[{}]",
        path.iter()
            .map(|s| format!(
                "[{},{},{}]",
                solidity::fr(&s[0]),
                solidity::fr(&s[1]),
                solidity::fr(&s[2])
            ))
            .collect::<Vec<_>>()
            .join(",")
    );
    println!(
        "account {account}: proven cash {} quote units, {} open position(s)",
        leaf.collateral, leaf.open
    );
    println!(
        "cast send --rpc-url {} --private-key <OWNER_KEY> {} \\",
        l1.rpc.url, l1.vault
    );
    println!(
        "  \"escape(uint256,int256,uint256,uint256[3][{}])\" {account} {} {} \"{path_arg}\"",
        nd_settle::LEVELS,
        leaf.collateral,
        leaf.open
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use nd_engine::records::{MarketConfig, Params};

    #[test]
    fn repeated_log_polls_share_one_connection() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let node = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            drop(listener);
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(socket);
            for _ in 0..8 {
                loop {
                    let mut line = String::new();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                reader
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n\0\0\0\0")
                    .unwrap();
            }
        });
        for _ in 0..8 {
            assert!(fetch_entries(&node, 1, 2000).unwrap().is_empty());
        }
        server.join().unwrap();
    }

    fn genesis() -> Genesis {
        Genesis {
            params: Params::default(),
            markets: vec![MarketConfig::new(1, "TEST")],
            frontend_keys: vec![],
            pool_owner: [0; 20],
            pool_key: nd_zk::eddsa::SecretKey::from_seed(b"pool").pubkey(),
            pool_seed: 0,
            oracle_key: [0; 32],
            rules: nd_engine::records::RULES_CURRENT,
        }
    }

    #[test]
    fn a_predicted_flush_matches_the_real_one_and_changes_nothing() {
        let mut chain = Chain::genesis(&genesis(), false);
        let ops: Vec<_> = (0..3).map(|_| chain.model.noop()).collect();
        chain.ranges.queued.extend([4, 4, 5]);
        chain.batcher.push(ops);
        let (root, regs) = (chain.root(), chain.model.regs);
        let predicted = chain.flushed_regs();
        assert_eq!(chain.model.regs, regs, "the prediction leaves the model as it was");
        assert_ne!(predicted, regs_hash(&regs));
        let c = chain.flush(6).expect("pending slots");
        assert_eq!((c.n, c.range), (1, (1, 6)));
        assert_eq!(regs_hash(&c.batch.regs_out), predicted);
        assert_eq!(solidity::fr_bytes(&c.batch.root_out), root);
        assert_eq!(chain.regs(), predicted);
        assert!(chain.flush(6).is_none());
    }

    #[test]
    fn stop_before_cutting_when_replayed_cash_disagrees() {
        let mut chain = Chain::genesis(&genesis(), false);
        chain.check_replay(0).unwrap();
        nd_engine::ledger::credit(chain.engine.store.ledger_mut(POOL_ACCOUNT).unwrap(), 1);
        let err = chain
            .apply(&IngestEntry {
                seq: 1,
                tick: 1,
                body: EntryBody::Tick,
            })
            .err()
            .unwrap();
        assert!(err.contains("entry 1") && err.contains("cash"), "{err}");
        assert_eq!(chain.batches, 0);
        assert_eq!(chain.batcher.pending(), 0);
    }

    #[test]
    fn custody_report_keeps_both_commitments_even_for_split_entries() {
        let meta = Meta {
            witness_bytes: None,
            da_hash: None,
            quote: false,
            took: Duration::from_millis(12),
            paid: 0,
            op_count: 7,
            root_in: [1; 32],
            root_out: [2; 32],
            regs_in: [3; 32],
            regs_out: [4; 32],
        };
        let r = meta.report(8, (11, 10), false);
        assert_eq!(r["prev_root"], format!("0x{}", "01".repeat(32)));
        assert_eq!(r["new_regs"], format!("0x{}", "04".repeat(32)));
        assert_eq!(r["op_count"], 7);
        assert_eq!(r["proof_bytes"], 256);
        assert_eq!(r["last_seq"], 10);
        assert_eq!(r["l1"], false);
        assert!(r.get("vk_hash").is_none());
        assert!(r["da_hash"].is_null());
        let posted = Meta {
            da_hash: Some([9; 32]),
            ..meta
        }
        .report(8, (11, 10), true);
        assert_eq!(posted["da_hash"], format!("0x{}", "09".repeat(32)));
    }

    #[test]
    fn seq_ranges_follow_the_cut_slots() {
        let mut r = SeqRanges {
            queued: VecDeque::from([1, 1, 2, 3, 3]),
            done: 0,
        };
        assert_eq!(r.cut(2, 3), (1, 1));
        assert_eq!(r.cut(2, 3), (2, 2));
        assert_eq!(r.cut(2, 7), (3, 7));
    }

    #[test]
    fn invalid_deployment_cannot_be_mistaken_for_local_mode() {
        assert!(parse_l1("{").is_err());
        assert!(parse_l1(r#"{"provisional":true}"#).is_err());
        assert!(parse_l1(r#"{"rpc":"local","rollup":"r","operator":"p"}"#).is_err());
        let mut v = serde_json::json!({"rpc":"local","rollup":"r","operator":"p","vault":"v"});
        assert_eq!(parse_l1(&v.to_string()).unwrap().operator, "p");
        v["prover"] = "q".into();
        assert_eq!(parse_l1(&v.to_string()).unwrap().operator, "q");
        v["deploy_block"] = "invalid".into();
        assert!(parse_l1(&v.to_string()).is_err());
    }

    #[test]
    fn deploy_block_and_tokens_parse() {
        use serde_json::json;
        assert_eq!(block_number(&json!(123)), Some(123));
        assert_eq!(block_number(&json!("0x10")), Some(16));
        assert_eq!(block_number(&json!("17")), Some(17));
        assert_eq!(block_number(&serde_json::Value::Null), None);
        assert!(valid_token(&"ab".repeat(32)));
        assert!(!valid_token("ab"));
        assert!(!valid_token(&"zz".repeat(32)));
    }
}
