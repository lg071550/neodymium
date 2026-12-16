use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use nd_engine::log;
use nd_engine::records::Genesis;
use nd_replica::Replica;
use nd_server::l1::{InboxReader, InboxScan};
use nd_types::*;

const USAGE: &str = "\
nd-fullnode [options]
  --node URL             node to follow (default http://127.0.0.1:8080)
  --anvil-head           validate a local Anvil JSON snapshot on stdin and print its block height
  --once                 verify up to the node's head, then exit
  --timeout SECS         with --once: give up (exit 3) after this long (default 600)
  --l1 FILE              l1.json of the deployment: check inbox entries against the Vault
  --l1-rpc URL --vault ADDR   the same, given directly
  --l1-from-block N      first block to read (default l1.json deploy_block, else 0)
  --l1-confirmations N   blocks deep a Vault event must be (default 0 on chain 31337, else 6)
exit status: 1 MISMATCH (the node's data contradicts re-execution or L1),
             3 gave up (--once: the node or L1 stayed unreachable)";

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn fail(msg: String) -> ! {
    eprintln!("MISMATCH: {msg}");
    std::process::exit(1);
}

fn give_up(msg: String) -> ! {
    eprintln!("GAVE UP: {msg}");
    std::process::exit(3);
}

enum FetchError {
    NotFound,
    Other(String),
}

fn get(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, FetchError> {
    let resp = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(404, _) => FetchError::NotFound,
        e => FetchError::Other(e.to_string()),
    })?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf).map_err(|e| FetchError::Other(e.to_string()))?;
    Ok(buf)
}

struct Follow {
    agent: ureq::Agent,
    base: String,
    deadline: Option<Instant>,
}

impl Follow {
    fn check_deadline(&self, what: &str) {
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            give_up(format!("{what}: still failing at the --once deadline"));
        }
    }

    fn fetch<T: borsh::BorshDeserialize>(&self, path: &str) -> T {
        let url = format!("{}{path}", self.base);
        let mut wait = Duration::from_millis(500);
        let mut warned = false;
        loop {
            let err = match get(&self.agent, &url) {
                Ok(b) => match borsh::from_slice(&b) {
                    Ok(v) => {
                        if warned {
                            eprintln!("node answering again");
                        }
                        return v;
                    }
                    Err(e) => format!("{url}: undecodable answer ({e})"),
                },
                Err(FetchError::NotFound) => format!("{url}: 404"),
                Err(FetchError::Other(e)) => format!("{url}: {e}"),
            };
            if !warned {
                eprintln!("node unreachable or answering badly ({err}); retrying");
                warned = true;
            }
            self.check_deadline(&err);
            std::thread::sleep(wait);
            wait = (wait * 2).min(Duration::from_secs(5));
        }
    }
}

const L1_GRACE: Duration = Duration::from_secs(120);

const MAX_PENDING: usize = 100_000;

struct Waiting {
    seq: Seq,
    msg: InboxMsg,

    missing_since: Option<(Instant, u64)>,
}

struct L1Check {
    reader: InboxReader,
    scan: InboxScan,

    events: BTreeMap<u64, InboxMsg>,
    pending: VecDeque<Waiting>,
    matched: u64,

    matched_through: u64,

    head: u64,
    error: Option<String>,
}

impl L1Check {
    fn from_args() -> Option<Self> {
        let file: serde_json::Value = arg("--l1")
            .map(|p| {
                let text = std::fs::read_to_string(&p).unwrap_or_else(|e| give_up(format!("--l1 {p}: {e}")));
                serde_json::from_str(&text).unwrap_or_else(|e| give_up(format!("--l1 {p}: {e}")))
            })
            .unwrap_or(serde_json::Value::Null);
        let rpc = arg("--l1-rpc").or_else(|| file["rpc"].as_str().map(String::from))?;
        let vault = arg("--vault").or_else(|| file["vault"].as_str().map(String::from))?;
        let from = arg("--l1-from-block")
            .and_then(|b| b.parse().ok())
            .or_else(|| nd_server::l1::json_u64(&file["deploy_block"]))
            .unwrap_or(0);
        let reader = InboxReader::new(&rpc, &vault);
        let confirmations = match arg("--l1-confirmations") {
            Some(n) => n
                .parse()
                .unwrap_or_else(|_| give_up(format!("--l1-confirmations {n}: not a number"))),
            None => {
                let id = nd_server::l1::json_u64(&file["chain_id"]).or_else(|| reader.chain_id().ok());
                nd_server::l1::default_confirmations(id)
            }
        };
        Some(Self {
            reader,
            scan: InboxScan::new(from, confirmations),
            events: BTreeMap::new(),
            pending: VecDeque::new(),
            matched: 0,
            matched_through: 0,
            head: 0,
            error: None,
        })
    }

    fn push(&mut self, seq: Seq, m: &InboxMsg) {
        self.pending.push_back(Waiting {
            seq,
            msg: m.clone(),
            missing_since: None,
        });
    }

    fn full(&self) -> bool {
        self.pending.len() >= MAX_PENDING
    }

    fn fetch(&mut self) -> Result<(), String> {
        loop {
            let mut head = self.head;
            let (found, done) = self.scan.poll(
                || {
                    head = self.reader.block_number()?;
                    Ok(head)
                },
                |a, b| self.reader.read_at(a, Some(b)),
            )?;
            self.head = head;
            for (_, m) in found {
                if m.index <= self.matched_through {
                    continue;
                }
                if let Some(old) = self.events.insert(m.index, m.clone())
                    && old != m
                {
                    eprintln!(
                        "L1 inbox check: the Vault's inbox message {} changed after {} confirmation(s) \
                         (an L1 reorganisation); checking against the new one",
                        m.index, self.scan.confirmations
                    );
                }
            }
            if done {
                return Ok(());
            }
        }
    }

    fn check(&mut self) {
        if self.pending.iter().any(|w| !self.events.contains_key(&w.msg.index)) {
            match self.fetch() {
                Ok(()) => {
                    if self.error.take().is_some() {
                        eprintln!("L1 inbox check: L1 reachable again");
                    }
                    let (now, head) = (Instant::now(), self.head);
                    for w in &mut self.pending {
                        if w.missing_since.is_none() && !self.events.contains_key(&w.msg.index) {
                            w.missing_since = Some((now, head));
                        }
                    }
                }
                Err(e) => {
                    if self.error.is_none() {
                        eprintln!("L1 inbox check: reading the Vault events failed ({e}); retrying");
                    }
                    self.error = Some(e);
                    return;
                }
            }
        }
        while let Some(w) = self.pending.front() {
            match self.events.get(&w.msg.index) {
                Some(l1) => {
                    let diff = nd_server::l1::inbox_mismatch(&w.msg, l1);
                    if !diff.is_empty() {
                        fail(format!(
                            "entry {}: inbox message {} differs from the Vault event in {}\n  node: {:?}\n  L1:   {l1:?}",
                            w.seq,
                            w.msg.index,
                            diff.join(", "),
                            w.msg
                        ));
                    }
                    self.matched += 1;
                    self.matched_through = self.matched_through.max(w.msg.index);
                    self.pending.pop_front();
                }

                None if w
                    .missing_since
                    .is_some_and(|(t, h)| t.elapsed() > L1_GRACE && self.scan.safe >= h) =>
                {
                    fail(format!(
                        "entry {}: inbox message {} ({:?} {} for 0x{}) has no InboxMessage event on L1 (vault {}) \
                         after {:?} and {} confirmation(s)",
                        w.seq,
                        w.msg.index,
                        w.msg.kind,
                        w.msg.amount,
                        hex::encode(w.msg.owner),
                        self.reader.vault,
                        L1_GRACE,
                        self.scan.confirmations
                    ))
                }
                None => break,
            }
        }
        self.events = self.events.split_off(&(self.matched_through + 1));
    }
}

fn anvil_head(reader: impl std::io::Read) -> Result<u64, String> {
    #[derive(serde::Deserialize)]
    struct Snapshot {
        block: Block,
        #[serde(rename = "accounts")]
        _accounts: serde::de::IgnoredAny,
    }
    #[derive(serde::Deserialize)]
    struct Block {
        number: serde_json::Value,
    }
    let input = std::io::BufReader::with_capacity(256 * 1024, reader);
    let snapshot: Snapshot = serde_json::from_reader(input).map_err(|e| e.to_string())?;
    let number = snapshot.block.number;
    number
        .as_u64()
        .or_else(|| u64::from_str_radix(number.as_str()?.strip_prefix("0x")?, 16).ok())
        .ok_or_else(|| "invalid Anvil snapshot height".to_string())
}

#[test]
fn anvil_snapshot_requires_a_complete_document() {
    let input = br#"{"block":{"number":"0x2a"},"accounts":{},"transactions":[{"trace":[{}]}]}"#;
    assert_eq!(anvil_head(&input[..]), Ok(42));
    for len in 0..input.len() {
        assert!(anvil_head(&input[..len]).is_err());
    }
    assert!(anvil_head(&br#"{"block":{"number":42}}"#[..]).is_err());
    assert!(anvil_head(&br#"{"block":{"number":"bad"},"accounts":{}}"#[..]).is_err());
    assert!(anvil_head(&br#"{"block":{"number":42},"accounts":{}}{}"#[..]).is_err());
}

fn main() {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    if std::env::args().any(|a| a == "--anvil-head") {
        let height = anvil_head(std::io::stdin().lock()).unwrap_or_else(|e| fail(e));
        println!("{height}");
        return;
    }
    let base = arg("--node")
        .unwrap_or_else(|| "http://127.0.0.1:8080".into())
        .trim_end_matches('/')
        .to_string();
    let once = std::env::args().any(|a| a == "--once");
    let timeout = Duration::from_secs(arg("--timeout").and_then(|t| t.parse().ok()).unwrap_or(600));
    let follow = Follow {
        agent: ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build(),
        base: base.clone(),
        deadline: once.then(|| Instant::now() + timeout),
    };
    let mut l1 = L1Check::from_args();
    match &l1 {
        Some(c) => println!(
            "full node: checking inbox entries against the Vault {} via {} (from block {}, {} confirmation(s))",
            c.reader.vault, c.reader.rpc, c.scan.start, c.scan.confirmations
        ),
        None => println!(
            "full node: no L1 given (--l1 l1.json, or --l1-rpc URL --vault ADDR); inbox entries are not checked against L1"
        ),
    }
    let g = loop {
        let g: Vec<u8> = match get(&follow.agent, &format!("{base}/v1/replication/genesis")) {
            Ok(g) => g,
            Err(FetchError::NotFound) => give_up(format!("{base}: no /v1/replication/genesis")),
            Err(FetchError::Other(e)) => {
                follow.check_deadline(&e);
                eprintln!("node unreachable ({e}); retrying");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        break g;
    };
    let Some(split) = g.len().checked_sub(32) else {
        give_up(format!("genesis answer of {} bytes is too short", g.len()))
    };
    let (gbytes, op) = g.split_at(split);
    let genesis: Genesis = borsh::from_slice(gbytes).unwrap_or_else(|e| give_up(format!("genesis: {e}")));
    let operator: PubKey = op.try_into().expect("32 bytes");
    println!("full node: following {base}, operator {}", hex::encode(operator));

    let mut replica = Replica::new(&genesis);
    let mut next_seq: Seq = 1;
    let mut header_index = 0usize;
    let mut closed: VecDeque<BlockHeader> = VecDeque::new();
    let mut log_hashes: BTreeMap<Seq, Hash> = BTreeMap::new();
    let (mut blocks_ok, mut checkpoints_ok, mut last_cp) = (0u64, 0u64, 0);
    let mut last_report = Instant::now();
    let started = Instant::now();
    const PAGE: usize = 5_000;
    loop {
        let cp: Option<SignedCheckpoint> = follow.fetch("/v1/replication/checkpoint");

        let l1_full = l1.as_ref().is_some_and(L1Check::full);
        if l1_full {
            follow.check_deadline(&format!("waiting for L1 to confirm {MAX_PENDING} inbox messages"));
        }
        let entries: Vec<IngestEntry> = if l1_full {
            Vec::new()
        } else {
            follow.fetch(&format!("/v1/replication/entries?from={next_seq}&max={PAGE}"))
        };
        let caught_up = !l1_full && entries.len() < PAGE;
        for e in &entries {
            if e.seq != next_seq {
                fail(format!("expected seq {next_seq}, got {}", e.seq));
            }
            match replica.apply(e) {
                Ok(Some(block)) => closed.push_back(block.header),
                Ok(None) => {}
                Err(f) => fail(format!("entry {}: {f}", e.seq)),
            }
            log_hashes.insert(e.seq, replica.log_hash());
            if let (Some(c), EntryBody::Inbox(m)) = (l1.as_mut(), &e.body) {
                c.push(e.seq, m);
            }
            next_seq += 1;
        }
        if let Some(c) = l1.as_mut() {
            c.check();
        }
        while log_hashes.len() > 200_000 {
            log_hashes.pop_first();
        }

        let headers: Vec<SignedBlockHeader> = follow.fetch(&format!("/v1/replication/headers?from={header_index}"));
        for h in headers {
            let Some(mine) = closed.front() else { break };
            if !log::verify_header(&operator, &h) {
                fail(format!("block {}: bad operator signature", h.header.height));
            }
            if &h.header != mine {
                fail(format!(
                    "block {}: signed header differs from re-execution\n  signed: {:?}\n  mine:   {mine:?}",
                    h.header.height, h.header
                ));
            }
            closed.pop_front();
            header_index += 1;
            blocks_ok += 1;
        }

        if let Some(cp) = cp
            && cp.checkpoint.last_seq != last_cp
        {
            if !log::verify_checkpoint(&operator, &cp) {
                fail(format!("checkpoint {}: bad operator signature", cp.checkpoint.last_seq));
            }
            if let Some(mine) = log_hashes.get(&cp.checkpoint.last_seq) {
                if *mine != cp.checkpoint.log_hash {
                    fail(format!(
                        "checkpoint {}: log hash differs from re-execution",
                        cp.checkpoint.last_seq
                    ));
                }
                checkpoints_ok += 1;
                last_cp = cp.checkpoint.last_seq;
            }
        }

        if once
            && caught_up
            && let Some(c) = l1.as_mut()
        {
            while !c.pending.is_empty() {
                if follow.deadline.is_some_and(|d| Instant::now() >= d) {
                    give_up(format!(
                        "{} inbox message(s) not yet checked against L1 at the --once deadline{}",
                        c.pending.len(),
                        c.error.as_ref().map_or(String::new(), |e| format!(" (L1: {e})"))
                    ));
                }
                std::thread::sleep(Duration::from_secs(1));
                c.check();
            }
        }
        if last_report.elapsed() > Duration::from_secs(5) || (once && caught_up) {
            let inbox = l1.as_ref().map_or(String::new(), |c| {
                let waiting = if c.pending.is_empty() {
                    String::new()
                } else {
                    format!(" ({} waiting for L1)", c.pending.len())
                };
                format!(", {} inbox messages matched on L1{waiting}", c.matched)
            });
            println!(
                "verified {} entries, {blocks_ok} signed block headers, {checkpoints_ok} signed checkpoints{inbox} ({:.0?} running)",
                next_seq - 1,
                started.elapsed()
            );
            last_report = Instant::now();
        }
        if once && caught_up {
            return;
        }
        if caught_up || l1_full {
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}
