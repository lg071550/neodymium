use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use nd_server::setup::{KeyStore, Signer};
use nd_types::*;
use serde_json::Value;

const USAGE: &str = "\
nd-oracle [options]
  --node URL        node to feed (default http://127.0.0.1:8080), started with --oracle external
  --keys DIR        directory holding oracle.seed (default DATA/keys)
  --data DIR        exchange directory: the default key directory, and the node's per-run
                    admin token (<data>/admin-token, or ND_ADMIN_TOKEN) for /v1/oracle/status
                    (default data/node)
  --mode live|sim   live blend of Binance, Hyperliquid, Lighter (default), or a random walk
  --weights a,b,c   live blend weights (default 0.5,0.3,0.2)
  --vol X           random-walk volatility per 100 ms step (default 0.00002)";

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() -> std::process::ExitCode {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return std::process::ExitCode::SUCCESS;
    }
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nd-oracle: {e}");
            std::process::ExitCode::from(2)
        }
    }
}

fn get(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let resp = agent.get(url).call().map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

const ADMIN_HEADER: &str = "x-nd-admin-token";

fn admin_token(data: &Path) -> Option<String> {
    let t = std::env::var("ND_ADMIN_TOKEN")
        .ok()
        .or_else(|| std::fs::read_to_string(data.join("admin-token")).ok())?;
    let t = t.trim();
    (t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())).then(|| t.to_string())
}

struct Latest<T> {
    slot: Mutex<(Option<T>, bool)>,
    ready: Condvar,
}

impl<T> Latest<T> {
    fn new() -> Self {
        Self {
            slot: Mutex::new((None, false)),
            ready: Condvar::new(),
        }
    }

    fn put(&self, v: T) -> bool {
        let Ok(mut s) = self.slot.lock() else { return false };
        if s.1 {
            return false;
        }
        s.0 = Some(v);
        self.ready.notify_one();
        true
    }

    fn take(&self) -> Option<T> {
        let mut s = self.slot.lock().ok()?;
        loop {
            if let Some(v) = s.0.take() {
                return Some(v);
            }
            s = self.ready.wait(s).ok()?;
        }
    }

    fn close(&self) {
        if let Ok(mut s) = self.slot.lock() {
            s.1 = true;
        }
    }
}

fn genesis_oracle_key(agent: &ureq::Agent, node: &str) -> Result<PubKey, String> {
    let mut warned = false;
    let bytes = loop {
        match get(agent, &format!("{node}/v1/replication/genesis")) {
            Ok(b) => break b,
            Err(e) => {
                if !warned {
                    eprintln!("nd-oracle: node not reachable yet ({e}); waiting");
                    warned = true;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    };
    let g = bytes.len().checked_sub(32).ok_or("genesis: too short")?;
    let genesis: nd_engine::records::Genesis = borsh::from_slice(&bytes[..g]).map_err(|e| format!("genesis: {e}"))?;
    Ok(genesis.oracle_key)
}

fn starting_prices(agent: &ureq::Agent, node: &str) -> Vec<(MarketId, u64)> {
    let marks: Value = get(agent, &format!("{node}/v1/markets"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let mark = |m: MarketId| {
        marks["markets"]
            .as_array()?
            .iter()
            .find(|x| x["id"].as_u64() == Some(m as u64))?["mark"]
            .as_u64()
            .filter(|&p| p > 0)
    };
    nd_server::oracle::starting_prices(mark)
}

fn run() -> Result<(), String> {
    let node = arg("--node")
        .unwrap_or_else(|| "http://127.0.0.1:8080".into())
        .trim_end_matches('/')
        .to_string();
    let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data/node".into()));
    let keys = KeyStore::new(KeyStore::dir_for(&data, arg("--keys")), false);
    let key: Arc<dyn Signer> = Arc::new(keys.secret("oracle").map_err(|e| e.to_string())?);
    let mode = arg("--mode").unwrap_or_else(|| "live".into());
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(2)).build();

    let expected = genesis_oracle_key(&agent, &node)?;
    if key.pubkey() != expected {
        return Err(format!(
            "{} is not the oracle key of {node}'s genesis ({}); its batches would all be refused",
            keys.seed_path("oracle").display(),
            hex::encode(expected)
        ));
    }
    println!("nd-oracle: {mode} prices for {node}, key {}", hex::encode(key.pubkey()));

    let out = Arc::new(Latest::<SignedPriceBatch>::new());
    let status = Arc::new(RwLock::new(Value::Null));
    {
        let (agent, node, status, out, data) = (agent.clone(), node.clone(), status.clone(), out.clone(), data.clone());
        std::thread::Builder::new()
            .name("post".into())
            .spawn(move || {
                post_batches(&agent, &node, &data, &out, &status);
                out.close();
            })
            .map_err(|e| e.to_string())?;
    }
    let publish = move |b: SignedPriceBatch| out.put(b);
    match mode.as_str() {
        "live" => {
            let mut cfg = nd_server::feeds::Blend::default();
            let w: Vec<f64> = arg("--weights")
                .map(|w| w.split(',').filter_map(|x| x.parse().ok()).collect())
                .unwrap_or_default();
            if w.len() == 3 {
                cfg.weights = [w[0], w[1], w[2]];
            }
            nd_server::feeds::run(&*key, cfg, status, publish);
        }
        "sim" => {
            let vol: f64 = arg("--vol").and_then(|p| p.parse().ok()).unwrap_or(0.00002);
            if let Ok(mut s) = status.write() {
                *s = serde_json::json!({ "mode": "sim" });
            }
            nd_server::oracle::run(&*key, starting_prices(&agent, &node), vol, publish);
        }
        other => return Err(format!("--mode {other}: use live or sim")),
    }
    Ok(())
}

fn post_batches(agent: &ureq::Agent, node: &str, data: &Path, out: &Latest<SignedPriceBatch>, status: &RwLock<Value>) {
    let url = format!("{node}/v1/oracle/batch");
    let (mut sent, mut failures) = (0u64, 0u64);
    let mut last_status: Option<Instant> = None;
    let mut last_report = Instant::now();
    let mut token = admin_token(data);
    let mut token_warned = false;
    while let Some(b) = out.take() {
        let body = match borsh::to_vec(&b) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match agent
            .post(&url)
            .set("content-type", "application/octet-stream")
            .send_bytes(&body)
        {
            Ok(_) => {
                sent += 1;
                if failures > 0 {
                    eprintln!("nd-oracle: node accepting batches again");
                    failures = 0;
                }
            }
            Err(ureq::Error::Status(404, _)) => {
                failures += 1;
                if failures == 1 || failures.is_multiple_of(100) {
                    eprintln!("nd-oracle: {url} not found: start the node with --oracle external");
                }
            }
            Err(ureq::Error::Status(409, _)) => {}
            Err(e) => {
                failures += 1;
                if failures <= 3 || failures.is_multiple_of(100) {
                    eprintln!("nd-oracle: posting a batch failed ({failures} in a row): {e}");
                }
            }
        }
        if last_status.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            last_status = Some(Instant::now());
            let s = status.read().map(|s| s.clone()).unwrap_or(Value::Null);
            if s.is_object() {
                #[allow(clippy::result_large_err)]
                let post = |t: &Option<String>| {
                    let req = agent.post(&format!("{node}/v1/oracle/status"));
                    let req = match t {
                        Some(t) => req.set(ADMIN_HEADER, t),
                        None => req,
                    };
                    req.send_json(s.clone())
                };
                let mut r = post(&token);
                if matches!(r, Err(ureq::Error::Status(401 | 403, _))) {
                    token = admin_token(data);
                    r = post(&token);
                }
                match r {
                    Err(ureq::Error::Status(code @ (401 | 403), _)) if !token_warned => {
                        token_warned = true;
                        eprintln!(
                            "nd-oracle: the node refused the source report ({code}): set ND_ADMIN_TOKEN or point --data \
                             at the node's directory (it writes admin-token there at each start)"
                        );
                    }
                    Ok(_) => token_warned = false,
                    _ => {}
                }
            }
        }
        if last_report.elapsed() >= Duration::from_secs(60) {
            println!("nd-oracle: {sent} batches accepted so far");
            last_report = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_batch_waits() {
        let l = Latest::new();
        assert!(l.put(1));
        assert!(l.put(2));
        assert!(l.put(3));
        assert_eq!(l.take(), Some(3), "older batches are replaced, not queued");
        let l = Arc::new(l);
        let reader = {
            let l = l.clone();
            std::thread::spawn(move || l.take())
        };
        std::thread::sleep(Duration::from_millis(20));
        assert!(l.put(4));
        assert_eq!(reader.join().unwrap(), Some(4), "a waiting reader wakes up");
        l.close();
        assert!(!l.put(5), "a closed mailbox tells the feed to stop");
    }

    #[test]
    fn the_admin_token_must_be_64_hex() {
        let dir = std::env::temp_dir().join(format!("nd-oracle-token-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        if std::env::var_os("ND_ADMIN_TOKEN").is_none() {
            assert_eq!(admin_token(&dir), None);
            std::fs::write(dir.join("admin-token"), format!("{}\n", "ab".repeat(32))).unwrap();
            assert_eq!(admin_token(&dir), Some("ab".repeat(32)));
            std::fs::write(dir.join("admin-token"), "short").unwrap();
            assert_eq!(admin_token(&dir), None);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
