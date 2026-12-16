use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use nd_types::*;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::core::{Request, Snapshot};

pub const INBOX_TOPIC: &str = "0x60cef6fda657875dc18dc3dbd0e57e38ba5d44aa636cc0f4bedd92e6c8b1d0d8";

#[derive(Clone, Debug)]
pub struct L1 {
    pub streaming: bool,
    pub rpc: String,
    pub vault: String,
    pub rollup: String,
    pub usdc: String,
    pub operator: String,
    pub cast: String,

    pub deploy_block: u64,

    pub confirmations: u64,
}

pub const DEV_CHAIN_ID: u64 = 31337;

pub fn default_confirmations(chain_id: Option<u64>) -> u64 {
    if chain_id == Some(DEV_CHAIN_ID) { 0 } else { 6 }
}

pub fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        let s = v.as_str()?.trim();
        match s.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        }
    })
}

fn loopback_url(url: &str) -> bool {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?']).next().unwrap_or("");
    let name = match host.strip_prefix('[') {
        Some(h) => h.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(n, _)| n),
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

impl L1 {
    pub fn load(dir: &Path) -> Option<Self> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("l1.json")).ok()?).ok()?;
        let s = |k: &str| v[k].as_str().map(String::from);
        let rpc = s("rpc")?;
        let confirmations = match json_u64(&v["chain_id"]) {
            Some(id) => default_confirmations(Some(id)),

            None => match InboxReader::new(&rpc, "").chain_id() {
                Ok(id) => default_confirmations(Some(id)),
                Err(e) => {
                    let local = loopback_url(&rpc);
                    eprintln!(
                        "L1: no chain_id in l1.json and eth_chainId failed ({e}); assuming {} chain: {} confirmation(s) \
                         (set --l1-confirmations to choose)",
                        if local { "the local" } else { "a public" },
                        if local { 0 } else { 6 }
                    );
                    if local { 0 } else { default_confirmations(None) }
                }
            },
        };
        Some(Self {
            streaming: v["settlement_version"] == 16,
            vault: s("vault")?,
            rollup: s("rollup")?,
            usdc: s("usdc")?,
            operator: s("operator")?,
            cast: std::env::var("ND_CAST").unwrap_or_else(|_| "cast".into()),
            deploy_block: json_u64(&v["deploy_block"]).unwrap_or(0),
            confirmations,
            rpc,
        })
    }

    pub fn send(&self, to: &str, sig: &str, args: &[String]) -> Result<(), String> {
        let out = Command::new(&self.cast)
            .args([
                "send",
                "--rpc-url",
                &self.rpc,
                "--unlocked",
                "--from",
                &self.operator,
                to,
                sig,
            ])
            .args(args)
            .output()
            .map_err(|e| format!("running cast: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    pub fn inbox(&self) -> InboxReader {
        InboxReader::new(&self.rpc, &self.vault)
    }
}

fn word(data: &str, i: usize) -> Option<&str> {
    data.trim_start_matches("0x").get(i * 64..(i + 1) * 64)
}

fn bytes32(hexs: &str) -> Option<[u8; 32]> {
    hex::decode(hexs.trim_start_matches("0x")).ok()?.try_into().ok()
}

fn num(w: &str) -> Result<u64, String> {
    let w = w.trim_start_matches("0x").trim_start_matches('0');
    if w.is_empty() {
        Ok(0)
    } else {
        u64::from_str_radix(w, 16).map_err(|e| format!("{w}: {e}"))
    }
}

pub fn parse_logs(logs: &Value) -> Result<Vec<InboxMsg>, String> {
    Ok(parse_logs_at(logs)?.into_iter().map(|(_, m)| m).collect())
}

pub fn parse_logs_at(logs: &Value) -> Result<Vec<(u64, InboxMsg)>, String> {
    let small = |w: &str, what: &str| -> Result<u64, String> { num(w).map_err(|e| format!("{what}: {e}")) };
    let mut out = Vec::new();
    for log in logs.as_array().ok_or("logs")? {
        let topics = log["topics"].as_array().ok_or("topics")?;
        let index = num(topics.get(1).and_then(|t| t.as_str()).ok_or("index")?)?;
        let owner_word = bytes32(topics.get(2).and_then(|t| t.as_str()).ok_or("owner")?).ok_or("owner")?;
        let data = log["data"].as_str().ok_or("data")?;
        let kind = u8::try_from(small(word(data, 0).ok_or("kind")?, "kind")?)
            .ok()
            .and_then(InboxKind::from_u8)
            .ok_or("unknown kind")?;
        let sub = u8::try_from(small(word(data, 1).ok_or("sub")?, "sub")?).map_err(|_| "sub out of range")?;
        let key = bytes32(word(data, 2).ok_or("key")?).ok_or("key")?;
        let amount = num(word(data, 3).ok_or("amount")?)?;
        let arg = u32::try_from(small(word(data, 4).ok_or("arg")?, "arg")?).map_err(|_| "arg out of range")?;
        let block = log.get("blockNumber").and_then(|b| b.as_str()).map_or(Ok(0), num)?;
        let mut owner = [0u8; 20];
        owner.copy_from_slice(&owner_word[12..]);
        out.push((
            block,
            InboxMsg {
                index,
                kind,
                owner,
                sub,
                key,
                amount,
                arg,
            },
        ));
    }
    out.sort_by_key(|(_, d)| d.index);
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct InboxReader {
    pub rpc: String,
    pub vault: String,
    agent: ureq::Agent,
}

impl InboxReader {
    pub fn new(rpc: &str, vault: &str) -> Self {
        Self {
            rpc: rpc.to_string(),
            vault: vault.to_string(),
            agent: ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build(),
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let r: Value = self
            .agent
            .post(&self.rpc)
            .send_json(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
            .map_err(|e| e.to_string())?
            .into_json()
            .map_err(|e| e.to_string())?;
        if let Some(e) = r.get("error") {
            return Err(e.to_string());
        }
        Ok(r["result"].clone())
    }

    pub fn block_number(&self) -> Result<u64, String> {
        num(self
            .call("eth_blockNumber", json!([]))?
            .as_str()
            .ok_or("eth_blockNumber")?)
    }

    pub fn chain_id(&self) -> Result<u64, String> {
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
        let r: Value = agent
            .post(&self.rpc)
            .send_json(json!({ "jsonrpc": "2.0", "id": 1, "method": "eth_chainId", "params": [] }))
            .map_err(|e| e.to_string())?
            .into_json()
            .map_err(|e| e.to_string())?;
        num(r["result"].as_str().ok_or("eth_chainId")?)
    }

    pub fn read(&self, from: u64, to: Option<u64>) -> Result<Vec<InboxMsg>, String> {
        Ok(self.read_at(from, to)?.into_iter().map(|(_, m)| m).collect())
    }

    pub fn read_at(&self, from: u64, to: Option<u64>) -> Result<Vec<(u64, InboxMsg)>, String> {
        let to = to.map_or_else(|| json!("latest"), |b| json!(format!("0x{b:x}")));
        let logs = self.call(
            "eth_getLogs",
            json!([{ "address": self.vault, "topics": [INBOX_TOPIC], "fromBlock": format!("0x{from:x}"), "toBlock": to }]),
        )?;
        parse_logs_at(&logs)
    }
}

pub const MAX_LOG_RANGE: u64 = 2_000;

pub const MAX_SCAN_BLOCKS: u64 = 20 * MAX_LOG_RANGE;

pub const REREAD_BLOCKS: u64 = 64;

#[derive(Clone, Debug)]
pub struct InboxScan {
    pub start: u64,

    pub next_block: u64,
    pub confirmations: u64,

    pub safe: u64,
}

impl InboxScan {
    pub fn new(start: u64, confirmations: u64) -> Self {
        Self {
            start,
            next_block: start,
            confirmations,
            safe: 0,
        }
    }

    pub fn poll(
        &mut self,
        head: impl FnOnce() -> Result<u64, String>,
        mut read: impl FnMut(u64, u64) -> Result<Vec<(u64, InboxMsg)>, String>,
    ) -> Result<(Vec<(u64, InboxMsg)>, bool), String> {
        let safe = head()?.saturating_sub(self.confirmations);
        self.safe = safe;
        let from = self.next_block.saturating_sub(REREAD_BLOCKS).max(self.start);
        if safe < from {
            return Ok((Vec::new(), true));
        }
        let to = safe.min(from.saturating_add(MAX_SCAN_BLOCKS - 1));
        let mut out = Vec::new();
        let mut b = from;
        while b <= to {
            let end = to.min(b.saturating_add(MAX_LOG_RANGE - 1));
            out.extend(read(b, end)?);
            b = end + 1;
        }
        self.next_block = self.next_block.max(to + 1);
        Ok((out, to == safe))
    }

    pub fn rewind_to(&mut self, block: u64) {
        self.next_block = self.next_block.min(block.max(self.start));
    }
}

pub fn inbox_mismatch(node: &InboxMsg, l1: &InboxMsg) -> Vec<&'static str> {
    let mut d = Vec::new();
    if node.index != l1.index {
        d.push("index");
    }
    if node.kind != l1.kind {
        d.push("kind");
    }
    if node.owner != l1.owner {
        d.push("owner");
    }
    if node.sub != l1.sub {
        d.push("sub");
    }
    if node.amount != l1.amount {
        d.push("amount");
    }
    if node.arg != l1.arg {
        d.push("arg");
    }
    if node.key != l1.key {
        d.push("key");
    }
    d
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    Accepted,

    Rejected(String),

    Stopped,
}

pub const RETRY_FIRST: Duration = Duration::from_secs(1);
pub const RETRY_MAX: Duration = Duration::from_secs(60);

pub fn retry_after(attempts: u32) -> Duration {
    RETRY_FIRST
        .saturating_mul(1u32 << attempts.saturating_sub(1).min(16))
        .min(RETRY_MAX)
}

#[derive(Clone, Debug)]
pub struct Stall {
    pub index: u64,
    pub kind: InboxKind,
    pub reason: String,
    pub attempts: u32,
    pub since: Instant,
    pub retry_at: Instant,
}

#[derive(Clone, Debug)]
pub struct Bridge {
    pub next: u64,
    pub delivered: u64,
    pub stall: Option<Stall>,
    pub read_error: Option<String>,
}

impl Bridge {
    pub fn new(next: u64) -> Self {
        Self {
            next,
            delivered: 0,
            stall: None,
            read_error: None,
        }
    }

    pub fn due(&self, now: Instant) -> bool {
        self.stall.as_ref().is_none_or(|s| now >= s.retry_at)
    }

    pub fn deliver(&mut self, msgs: &[InboxMsg], now: Instant, mut submit: impl FnMut(&InboxMsg) -> Delivery) -> bool {
        if !self.due(now) {
            return true;
        }
        let start = self.next;
        for m in msgs.iter().filter(|m| m.index >= start) {
            if m.index != self.next {
                break;
            }
            match submit(m) {
                Delivery::Accepted => {
                    if let Some(s) = self.stall.take() {
                        eprintln!(
                            "L1 bridge: inbox message {} accepted after {} refusals over {:.0?}; the inbox is moving again",
                            s.index,
                            s.attempts,
                            now.saturating_duration_since(s.since)
                        );
                    }
                    println!(
                        "L1 inbox {}: {:?} {} from 0x{} (sub-account {})",
                        m.index,
                        m.kind,
                        m.amount,
                        hex::encode(m.owner),
                        m.sub
                    );
                    self.next += 1;
                    self.delivered += 1;
                }
                Delivery::Rejected(reason) => {
                    let (attempts, since) = match &self.stall {
                        Some(s) if s.index == m.index => (s.attempts + 1, s.since),
                        _ => (1, now),
                    };
                    let wait = retry_after(attempts);
                    eprintln!(
                        "L1 BRIDGE STALLED: inbox message {} ({:?} from 0x{}, sub {}) refused {attempts} time(s): {reason}. \
                         Every later L1 message waits behind it, and once it is older than FORCE_DELAY anyone can \
                         freeze the Vault. Retrying in {wait:.0?}; see GET /v1/status.",
                        m.index,
                        m.kind,
                        hex::encode(m.owner),
                        m.sub
                    );
                    self.stall = Some(Stall {
                        index: m.index,
                        kind: m.kind,
                        reason,
                        attempts,
                        since,
                        retry_at: now + wait,
                    });
                    return true;
                }
                Delivery::Stopped => return false,
            }
        }
        true
    }

    pub fn status(&self, now: Instant) -> Value {
        let state = if self.stall.is_some() {
            "stalled"
        } else if self.read_error.is_some() {
            "l1_unreachable"
        } else {
            "running"
        };
        json!({
            "state": state,
            "next_index": self.next,
            "delivered": self.delivered,
            "stall": self.stall.as_ref().map(|s| json!({
                "index": s.index,
                "kind": format!("{:?}", s.kind),
                "reason": s.reason,
                "attempts": s.attempts,
                "stalled_for_ms": now.saturating_duration_since(s.since).as_millis() as u64,
                "retry_in_ms": s.retry_at.saturating_duration_since(now).as_millis() as u64,
            })),
            "l1_error": self.read_error,
        })
    }
}

fn submit(tx: &Sender<Request>, d: &InboxMsg) -> Delivery {
    let (reply, rx) = oneshot::channel();
    if tx
        .send(Request::Entry {
            body: EntryBody::Inbox(d.clone()),
            reply: Some(reply),
        })
        .is_err()
    {
        return Delivery::Stopped;
    }
    match rx.blocking_recv() {
        Ok(v) => match v["events"]
            .as_array()
            .and_then(|es| es.iter().find(|e| e["type"] == "InboxRejected"))
        {
            Some(e) => Delivery::Rejected(e["detail"].as_str().map_or_else(|| e.to_string(), String::from)),
            None if v.to_string().contains("InboxRejected") => Delivery::Rejected(v.to_string()),
            None => Delivery::Accepted,
        },
        Err(_) => Delivery::Stopped,
    }
}

pub const MAX_BUFFERED: u64 = 100_000;

pub const RESCAN_EVERY: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub struct Feed {
    pub scan: InboxScan,
    pub buffer: BTreeMap<u64, InboxMsg>,
    last_rescan: Option<Instant>,
}

impl Feed {
    pub fn new(scan: InboxScan) -> Self {
        Self {
            scan,
            buffer: BTreeMap::new(),
            last_rescan: None,
        }
    }

    pub fn add(&mut self, found: Vec<(u64, InboxMsg)>, next: u64) {
        let limit = next.saturating_add(MAX_BUFFERED);
        for (block, m) in found {
            if m.index < next {
                continue;
            }
            if m.index >= limit {
                self.scan.rewind_to(block);
                continue;
            }
            self.buffer.insert(m.index, m);
        }
    }

    pub fn settle(&mut self, next: u64, caught_up: bool, now: Instant) {
        self.buffer = self.buffer.split_off(&next);
        let gap = self.buffer.first_key_value().is_some_and(|(&i, _)| i > next);
        if gap && caught_up && self.last_rescan.is_none_or(|t| now.duration_since(t) >= RESCAN_EVERY) {
            eprintln!(
                "L1 bridge: inbox message {next} is missing below {} read ones; reading the Vault's events again from block {}",
                self.buffer.len(),
                self.scan.start
            );
            self.last_rescan = Some(now);
            self.scan.next_block = self.scan.start;
        }
    }

    pub fn pending(&self) -> Vec<InboxMsg> {
        self.buffer.values().cloned().collect()
    }
}

pub fn start(l1: L1, tx: Sender<Request>, snapshot: Snapshot, status: Arc<RwLock<Value>>) {
    std::thread::Builder::new()
        .name("l1-deposits".into())
        .spawn(move || {
            let reader = l1.inbox();
            let next = loop {
                let n = snapshot.borrow().inbox_count;
                if let Some(n) = n {
                    break n + 1;
                }
                std::thread::sleep(Duration::from_millis(200));
            };
            println!(
                "L1 bridge: vault {}, next inbox message {next}, reading from block {} with {} confirmation(s)",
                l1.vault, l1.deploy_block, l1.confirmations
            );
            let mut bridge = Bridge::new(next);
            let mut feed = Feed::new(InboxScan::new(l1.deploy_block, l1.confirmations));
            let mut read_failures = 0u32;
            loop {
                let mut caught_up = true;
                match feed
                    .scan
                    .poll(|| reader.block_number(), |a, b| reader.read_at(a, Some(b)))
                {
                    Ok((found, done)) => {
                        read_failures = 0;
                        bridge.read_error = None;
                        caught_up = done;
                        feed.add(found, bridge.next);
                    }
                    Err(e) => {
                        read_failures += 1;
                        if read_failures <= 3 || read_failures.is_multiple_of(60) {
                            eprintln!("l1 bridge: reading the inbox failed ({read_failures} in a row): {e}");
                        }
                        bridge.read_error = Some(e);
                    }
                }
                if bridge.due(Instant::now())
                    && !feed.buffer.is_empty()
                    && !bridge.deliver(&feed.pending(), Instant::now(), |d| submit(&tx, d))
                {
                    return;
                }
                feed.settle(bridge.next, caught_up, Instant::now());
                if let Ok(mut s) = status.write() {
                    let mut v = bridge.status(Instant::now());
                    v["l1_block"] = json!(feed.scan.safe);
                    v["confirmations"] = json!(feed.scan.confirmations);
                    *s = v;
                }
                if caught_up {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        })
        .expect("spawn bridge");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(index: u64) -> InboxMsg {
        InboxMsg {
            index,
            kind: InboxKind::Deposit,
            owner: [index as u8; 20],
            sub: 0,
            key: [0; 32],
            amount: 1_000_000 * index,
            arg: 0,
        }
    }

    #[test]
    fn a_refused_message_is_retried_with_backoff_and_never_skipped() {
        let msgs: Vec<InboxMsg> = (1..=3).map(msg).collect();
        let mut b = Bridge::new(1);
        let t0 = Instant::now();
        let mut refuse = 2;
        let mut seen = Vec::new();
        let run = |b: &mut Bridge, at: Instant, seen: &mut Vec<u64>, refuse: &mut u32| {
            b.deliver(&msgs, at, |m| {
                seen.push(m.index);
                if m.index == 2 && *refuse > 0 {
                    *refuse -= 1;
                    Delivery::Rejected("InboxRejected { reason: AccountSpaceFull }".into())
                } else {
                    Delivery::Accepted
                }
            })
        };
        assert!(run(&mut b, t0, &mut seen, &mut refuse));
        assert_eq!(seen, [1, 2], "stops at the refused message");
        assert_eq!(b.next, 2);
        let s = b.stall.clone().expect("stalled");
        assert_eq!((s.index, s.attempts), (2, 1));
        assert_eq!(s.retry_at, t0 + RETRY_FIRST);
        let st = b.status(t0);
        assert_eq!(st["state"], "stalled");
        assert_eq!(st["stall"]["index"], 2);
        assert!(st["stall"]["reason"].as_str().unwrap().contains("AccountSpaceFull"));

        assert!(run(&mut b, t0 + Duration::from_millis(500), &mut seen, &mut refuse));
        assert_eq!(seen, [1, 2]);

        assert!(run(&mut b, t0 + RETRY_FIRST, &mut seen, &mut refuse));
        assert_eq!(seen, [1, 2, 2]);
        let s = b.stall.clone().unwrap();
        assert_eq!(s.attempts, 2);
        assert_eq!(s.since, t0, "the stall keeps its start");
        assert_eq!(s.retry_at, t0 + RETRY_FIRST + 2 * RETRY_FIRST);

        assert!(run(&mut b, t0 + Duration::from_secs(3), &mut seen, &mut refuse));
        assert_eq!(seen, [1, 2, 2, 2, 3]);
        assert_eq!(b.next, 4);
        assert_eq!(b.delivered, 3);
        assert!(b.stall.is_none());
        assert_eq!(b.status(t0)["state"], "running");
    }

    #[test]
    fn gaps_wait_and_a_stopped_core_ends_the_bridge() {
        let mut b = Bridge::new(1);
        let now = Instant::now();
        assert!(b.deliver(&[msg(2), msg(3)], now, |_| panic!("message 1 not read yet")));
        assert_eq!(b.next, 1);
        assert!(!b.deliver(&[msg(1)], now, |_| Delivery::Stopped));
        b.read_error = Some("connection refused".into());
        assert_eq!(b.status(now)["state"], "l1_unreachable");
    }

    fn chain(logs: &[(u64, u64)]) -> impl Fn(u64, u64) -> Result<Vec<(u64, InboxMsg)>, String> + '_ {
        move |from, to| {
            assert!(to - from < MAX_LOG_RANGE, "range {from}..={to} too wide");
            Ok(logs
                .iter()
                .filter(|(b, _)| (from..=to).contains(b))
                .map(|&(b, i)| (b, msg(i)))
                .collect())
        }
    }

    #[test]
    fn the_scan_reads_confirmed_blocks_once_in_capped_ranges_with_a_reread_margin() {
        let logs = [(100, 1), (5_000, 2), (60_000, 3), (60_010, 4)];
        let mut scan = InboxScan::new(100, 6);
        let mut seen = Vec::new();
        let mut reads = Vec::new();
        let poll = |scan: &mut InboxScan, head: u64, seen: &mut Vec<u64>, reads: &mut Vec<(u64, u64)>| {
            let read = chain(&logs);
            let (found, done) = scan
                .poll(
                    || Ok(head),
                    |a, b| {
                        reads.push((a, b));
                        read(a, b)
                    },
                )
                .unwrap();
            seen.extend(found.into_iter().map(|(_, m)| m.index));
            done
        };

        assert!(!poll(&mut scan, 60_010, &mut seen, &mut reads));
        assert_eq!(reads.first(), Some(&(100, 100 + MAX_LOG_RANGE - 1)));
        assert_eq!(scan.next_block, 100 + MAX_SCAN_BLOCKS);
        assert_eq!(seen, [1, 2]);

        assert!(poll(&mut scan, 60_010, &mut seen, &mut reads));
        assert_eq!(seen, [1, 2, 3]);
        assert_eq!(scan.safe, 60_004);

        reads.clear();
        assert!(poll(&mut scan, 60_016, &mut seen, &mut reads));
        assert_eq!(reads, [(60_005 - REREAD_BLOCKS, 60_010)]);
        assert_eq!(seen, [1, 2, 3, 3, 4]);

        let before = scan.clone();
        assert!(scan.poll(|| Ok(70_000), |_, _| Err("timeout".into())).is_err());
        assert_eq!(scan.next_block, before.next_block);
        assert!(scan.poll(|| Err("down".into()), |_, _| unreachable!()).is_err());
    }

    #[test]
    fn the_feed_delivers_each_message_once_in_order_and_rescans_a_gap() {
        let mut feed = Feed::new(InboxScan::new(10, 0));
        let mut b = Bridge::new(2);
        let mut got = Vec::new();
        let t0 = Instant::now();

        feed.add(vec![(10, msg(1)), (12, msg(3))], b.next);
        assert_eq!(feed.buffer.keys().copied().collect::<Vec<_>>(), [3]);
        assert!(b.deliver(&feed.pending(), t0, |m| {
            got.push(m.index);
            Delivery::Accepted
        }));
        assert!(got.is_empty(), "3 waits for 2");
        feed.scan.next_block = 50;
        feed.settle(b.next, true, t0);
        assert_eq!(feed.scan.next_block, 10, "a gap rereads from the deploy block");
        feed.scan.next_block = 50;
        feed.settle(b.next, true, t0 + Duration::from_secs(1));
        assert_eq!(feed.scan.next_block, 50, "at most once a minute");

        feed.add(vec![(11, msg(2)), (12, msg(3))], b.next);
        assert!(b.deliver(&feed.pending(), t0, |m| {
            got.push(m.index);
            Delivery::Accepted
        }));
        feed.settle(b.next, true, t0);
        assert_eq!(got, [2, 3]);
        assert!(feed.buffer.is_empty());

        feed.scan.next_block = 900;
        feed.add(vec![(700, msg(4 + MAX_BUFFERED))], b.next);
        assert!(feed.buffer.is_empty());
        assert_eq!(feed.scan.next_block, 700);
    }

    #[test]
    fn confirmations_default_to_none_on_the_local_chain_only() {
        assert_eq!(default_confirmations(Some(DEV_CHAIN_ID)), 0);
        assert_eq!(default_confirmations(Some(1)), 6);
        assert_eq!(default_confirmations(None), 6);
        assert_eq!(json_u64(&json!(31337)), Some(31337));
        assert_eq!(json_u64(&json!("0x7a69")), Some(31337));
        assert_eq!(json_u64(&json!("12")), Some(12));
        assert!(loopback_url("http://127.0.0.1:8545"));
        assert!(loopback_url("http://localhost:8545/"));
        assert!(loopback_url("http://[::1]:8545"));
        assert!(!loopback_url("https://eth.example.org/v1/key"));
    }

    #[test]
    fn backoff_doubles_to_a_minute() {
        assert_eq!(retry_after(1), Duration::from_secs(1));
        assert_eq!(retry_after(2), Duration::from_secs(2));
        assert_eq!(retry_after(6), Duration::from_secs(32));
        assert_eq!(retry_after(7), RETRY_MAX);
        assert_eq!(retry_after(1_000), RETRY_MAX);
    }

    #[test]
    fn inbox_logs_decode_and_compare_field_by_field() {
        let w = |x: u64| format!("{x:064x}");
        let key = "11".repeat(32);
        let owner = "ab".repeat(20);
        let logs = json!([{
            "topics": [INBOX_TOPIC, format!("0x{}", w(7)), format!("0x{}{owner}", "0".repeat(24))],
            "data": format!("0x{}{}{key}{}{}", w(1), w(3), w(25_000_000), w(9)),
        }]);
        let got = parse_logs(&logs).unwrap();
        let want = InboxMsg {
            index: 7,
            kind: InboxKind::Deposit,
            owner: [0xab; 20],
            sub: 3,
            key: [0x11; 32],
            amount: 25_000_000,
            arg: 9,
        };
        assert_eq!(got, vec![want.clone()]);
        assert!(inbox_mismatch(&want, &got[0]).is_empty());
        let mut forged = want.clone();
        forged.amount += 1;
        forged.owner[0] = 0;
        assert_eq!(inbox_mismatch(&forged, &want), ["owner", "amount"]);
        assert!(parse_logs(&json!([{ "topics": [], "data": "0x" }])).is_err());
        let wide = json!([{
            "topics": [INBOX_TOPIC, format!("0x{}", w(7)), format!("0x{}{owner}", "0".repeat(24))],
            "data": format!("0x{}{}{key}{}{}", w(1), w(256), w(25_000_000), w(9)),
        }]);
        assert!(
            parse_logs(&wide).is_err(),
            "a sub-account above 255 is refused, not truncated"
        );
    }
}
