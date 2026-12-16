use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc;
use std::sync::{Arc, RwLock};

use axum::serve::ListenerExt;
use nd_engine::store::Store;
use nd_node::node::{Durability, Node};
use nd_server::setup::{self, Chain, GenesisKeys, KeyStore, OracleMode, Profile, Signer};
use nd_server::{admission, api, core, cosign, devtoken, oracle};

const USAGE: &str = "\
neodymium-node [options]
  --data DIR          exchange directory (default data/node)
  --init              create the exchange (keys and genesis.bin) and exit without
                      serving: deploy.sh runs it between the Vault and the Rollup,
                      which is deployed at the genesis state
  --profile dev|prod  required when creating a new exchange:
                        dev   local demo: dev mode, $3M seeded pool, /v1/dev faucet, keys generated
                        prod  dev mode off, no pool seed, keys provisioned, oracle external
                      an existing exchange keeps the profile of its genesis
  --keys DIR          key files (default DATA/keys); keys are generated only when a
                      dev exchange is created, never for an existing one or in prod
  --pool-owner 0x..   L1 owner of the pool and insurance accounts (prod default: l1.json
                      pool_owner, else governance)
  --oracle MODE       live | sim | external | none (dev default live, prod requires external)
  --bind ADDR         address to listen on (default 127.0.0.1)
  --port N            HTTP port (default 8080)
  --durability MODE   process | power: when a sealed batch counts as written, and so
                      when it is acknowledged and served to replicas and provers
                      (process: handed to the OS; power: fsynced. prod default power,
                      dev default process)
  --tx-rate A,I       transactions per second per account and per client IP
                      (default 100,1000; 0 turns a limit off)
  --l1-confirmations N  L1 blocks the bridge waits before it reads a deposit
                      (default 0 on chain 31337, else 6)
  --cors-origin LIST  comma-separated browser origins allowed to call the API
                      (default http://127.0.0.1:3000,http://localhost:3000)
  --vol X             sim oracle volatility per step (default 0.00002)
  --weights a,b,c     live oracle weights for Binance, Hyperliquid, Lighter";

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() -> ExitCode {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("neodymium-node: {e}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let io = |what: &str| {
        let what = what.to_string();
        move |e: std::io::Error| format!("{what}: {e}")
    };
    let dir = PathBuf::from(arg("--data").unwrap_or_else(|| "data/node".into()));
    let port: u16 = match arg("--port") {
        Some(p) => p.parse().map_err(|e| format!("--port {p}: {e}"))?,
        None => 8080,
    };
    let bind: IpAddr = match arg("--bind") {
        Some(a) => a.parse().map_err(|e| format!("--bind {a}: {e}"))?,
        None => IpAddr::from([127, 0, 0, 1]),
    };
    let tx_limits = match arg("--tx-rate") {
        Some(s) => admission::TxLimits::parse(&s)?,
        None => admission::TxLimits::default(),
    };
    let l1_confirmations: Option<u64> = arg("--l1-confirmations")
        .map(|s| s.parse().map_err(|e| format!("--l1-confirmations {s}: {e}")))
        .transpose()?;
    let vol: f64 = arg("--vol").and_then(|p| p.parse().ok()).unwrap_or(0.00002);
    let weights: Vec<f64> = arg("--weights")
        .map(|w| w.split(',').filter_map(|x| x.parse().ok()).collect())
        .unwrap_or_default();
    let cors_origins: Vec<String> = match arg("--cors-origin") {
        Some(list) => list
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        None => api::DEFAULT_CORS_ORIGINS.iter().map(|s| s.to_string()).collect(),
    };

    let init = std::env::args().any(|a| a == "--init");
    let addr = SocketAddr::new(bind, port);
    let listener = if init {
        None
    } else {
        let l = std::net::TcpListener::bind(addr).map_err(|e| format!("listening on {addr}: {e}"))?;
        l.set_nonblocking(true).map_err(io("listener"))?;
        Some(l)
    };

    let genesis_path = dir.join("genesis.bin");
    let stored: Option<nd_engine::records::Genesis> = if genesis_path.exists() {
        let bytes = std::fs::read(&genesis_path).map_err(io("genesis.bin"))?;
        Some(borsh::from_slice(&bytes).map_err(|e| format!("{}: {e}", genesis_path.display()))?)
    } else {
        None
    };
    let requested = arg("--profile").map(|p| Profile::parse(&p)).transpose()?;
    let profile = Profile::select(stored.as_ref(), requested).map_err(|e| format!("{}: {e}", dir.display()))?;
    let oracle_mode = OracleMode::select(profile, arg("--oracle").as_deref())?;
    let durability = match arg("--durability").as_deref() {
        Some("process") => Durability::Process,
        Some("power") => Durability::Power,
        Some(other) => return Err(format!("--durability {other}: use process or power")),
        None if profile == Profile::Prod => Durability::Power,
        None => Durability::Process,
    };

    let keys = KeyStore::new(
        KeyStore::dir_for(&dir, arg("--keys")),
        profile == Profile::Dev && stored.is_none(),
    );
    if profile == Profile::Prod && keys.dir.starts_with(&dir) {
        eprintln!(
            "warning: production keys in {} sit inside the data directory; keep them elsewhere (--keys)",
            keys.dir.display()
        );
    }
    let operator = keys.operator().map_err(io("operator key"))?;

    let mut node = match &stored {
        Some(_) => {
            println!(
                "Replaying the log in {} ({} profile) ...",
                dir.display(),
                profile.name()
            );
            Node::open(&dir, operator, durability).map_err(io("opening the node"))?
        }
        None => {
            let chain = Chain::load(&dir, profile, arg("--pool-owner").as_deref())?;
            let gkeys = GenesisKeys::load(&keys).map_err(io("genesis keys"))?;
            let genesis = setup::genesis(profile, &gkeys, &chain);
            println!(
                "Creating a new {} exchange in {} (dev mode {}, pool seed {}, pool owner 0x{}) ...",
                profile.name(),
                dir.display(),
                genesis.params.dev_mode,
                genesis.pool_seed,
                hex::encode(genesis.pool_owner)
            );
            Node::create(&dir, &genesis, operator, durability).map_err(io("creating the node"))?
        }
    };
    println!(
        "  at seq {}, operator key {}, durability {durability:?}",
        node.last_seq(),
        hex::encode(node.operator_pubkey())
    );
    if init {
        println!("  initialised {}; not serving (--init)", dir.display());
        return Ok(());
    }
    let listener = listener.expect("bound unless --init");
    let start = oracle::starting_prices(|m| node.engine().mark(m));
    let (dev_mode_now, oracle_key, oracle_ms, max_age_ms, max_ahead_ms) = {
        let g = node.engine().store.globals();
        (
            g.params.dev_mode,
            g.oracle_key,
            g.oracle_ms,
            g.params.oracle_max_age_ms,
            g.params.oracle_max_ahead_ms,
        )
    };

    let log_tail = node.take_log_tail();
    let blocks = nd_node::node::index_blocks(&dir, core::TAIL_HEADERS).map_err(io("blocks.log"))?;
    let genesis_bytes = std::fs::read(&genesis_path).map_err(io("genesis.bin"))?;
    let stored_genesis: nd_engine::records::Genesis =
        borsh::from_slice(&genesis_bytes).map_err(|e| format!("genesis: {e}"))?;
    let replication = Arc::new(RwLock::new(core::ReplicationLog::new(
        genesis_bytes,
        node.operator_pubkey(),
        dir.clone(),
        log_tail,
        blocks,
    )));

    let (tx, rx) = mpsc::channel();
    let snapshot = tokio::sync::watch::channel(core::SnapshotData::empty()).0;
    let (events, _) = tokio::sync::broadcast::channel(65_536);
    let (start_seq, start_hash) = (node.last_seq(), node.log_hash());
    let core = core::Core::new(
        node,
        rx,
        snapshot.clone(),
        events.clone(),
        replication.clone(),
        &stored_genesis,
        start_seq > 0,
    );
    std::thread::Builder::new()
        .name("core".into())
        .spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || core.run())).is_err() {
                eprintln!("neodymium-node: the core thread panicked; stopping (the log is intact up to the last seal)");
                std::process::exit(70);
            }
        })
        .map_err(io("core thread"))?;
    if start_seq > 0 {
        let (tx, dir) = (tx.clone(), dir.clone());
        std::thread::Builder::new()
            .name("rebuild".into())
            .spawn(move || {
                let t = std::time::Instant::now();
                let result = nd_server::market_data::rebuild(&dir, start_seq, start_hash).map(Box::new);
                if result.is_ok() {
                    println!(
                        "Replayed {start_seq} entries for the read models in {:.1?}",
                        t.elapsed()
                    );
                }
                let _ = tx.send(core::Request::Rebuilt(result));
            })
            .map_err(io("rebuild thread"))?;
    }

    let oracle_status = Arc::new(RwLock::new(serde_json::json!({ "mode": oracle_mode.name() })));
    let oracle_signer: Option<Arc<dyn Signer>> = if oracle_mode.needs_key() {
        let key = keys.secret("oracle").map_err(io("oracle key"))?;
        if key.pubkey() != oracle_key {
            return Err(format!(
                "{} does not hold the genesis oracle key {}",
                keys.seed_path("oracle").display(),
                hex::encode(oracle_key)
            ));
        }
        Some(Arc::new(key))
    } else {
        None
    };
    let backfill = |tx: &mpsc::Sender<core::Request>| {
        let (fill_tx, dir) = (tx.clone(), dir.clone());
        std::thread::Builder::new()
            .name("backfill".into())
            .spawn(move || nd_server::backfill::run(dir, fill_tx))
            .map(|_| ())
            .map_err(io("backfill thread"))
    };
    match (oracle_mode, oracle_signer) {
        (OracleMode::Live, Some(key)) => {
            let mut cfg = nd_server::feeds::Blend::default();
            if weights.len() == 3 {
                cfg.weights = [weights[0], weights[1], weights[2]];
            }
            println!(
                "Oracle: live blend of Binance futures, Hyperliquid, Lighter, weights {:?}",
                cfg.weights
            );
            let (feed_tx, status) = (tx.clone(), oracle_status.clone());
            std::thread::Builder::new()
                .name("oracle".into())
                .spawn(move || nd_server::feeds::run(&*key, cfg, status, oracle::to_core(feed_tx)))
                .map_err(io("oracle thread"))?;
            backfill(&tx)?;
        }
        (OracleMode::Sim, Some(key)) => {
            println!("Oracle: simulated random walk");
            let tx = tx.clone();
            std::thread::Builder::new()
                .name("oracle".into())
                .spawn(move || oracle::run(&*key, start, vol, oracle::to_core(tx)))
                .map_err(io("oracle thread"))?;
        }
        (OracleMode::External, _) => {
            println!(
                "Oracle: external; signed batches at POST /v1/oracle/batch, key {} (run nd-oracle)",
                hex::encode(oracle_key)
            );
            backfill(&tx)?;
        }
        _ => println!("Oracle: none (markets stay unpriced)"),
    }

    let oracle_in = (oracle_mode == OracleMode::External)
        .then(|| Arc::new(api::OracleInbox::new(oracle_key, oracle_ms, max_age_ms, max_ahead_ms)));

    let admin_token = admission::create_admin_token(&dir).map_err(io("admin token"))?;
    println!(
        "Admin routes (/v1/proven, /v1/oracle/status): localhost with the x-nd-admin-token from {}",
        dir.join(admission::ADMIN_FILE).display()
    );

    let dev_routes = profile == Profile::Dev && setup::DEV_BUILD && dev_mode_now;
    let dev_token = if dev_routes {
        let token = devtoken::create(&dir).map_err(io("dev token"))?;
        println!(
            "Dev routes on (/v1/dev/*): localhost with the x-nd-dev-token from {}",
            dir.join(devtoken::FILE).display()
        );
        Some(Arc::new(token))
    } else {
        devtoken::remove(&dir);
        None
    };
    let cosigner = if dev_routes {
        match keys.secret("frontend") {
            Ok(k) if stored_genesis.frontend_keys.contains(&k.pubkey()) => {
                let snap = snapshot.clone();
                let marks: cosign::Marks = Arc::new(move |m| snap.borrow().mark(m));
                Some(Arc::new(cosign::Cosigner::new(
                    Arc::new(k),
                    cosign::Limits::default(),
                    marks,
                )))
            }
            Ok(_) => {
                eprintln!("no in-node Retail co-signer: frontend.seed is not a genesis front-end key");
                None
            }
            Err(e) => {
                eprintln!("no in-node Retail co-signer: {e}");
                None
            }
        }
    } else {
        None
    };

    let bridge = Arc::new(RwLock::new(serde_json::json!({ "state": "off" })));
    let mut l1 = nd_server::l1::L1::load(&dir);
    if let (Some(l1), Some(n)) = (l1.as_mut(), l1_confirmations) {
        l1.confirmations = n;
    }
    if let Some(l1) = l1.clone() {
        nd_server::l1::start(l1, tx.clone(), snapshot.clone(), bridge.clone());
    }

    let proven = Arc::new(std::sync::Mutex::new(nd_server::proven::Proven::load(&dir)));
    let info = serde_json::json!({
        "profile": profile.name(),
        "dev_mode": dev_mode_now,
        "dev_routes": dev_routes,
        "oracle": oracle_mode.name(),
        "oracle_key": hex::encode(oracle_key),
        "l1": l1.is_some(),
        "cors_origins": cors_origins,
        "durability": format!("{durability:?}").to_lowercase(),
    });
    let app = api::App {
        tx,
        gate: core::Gate::default(),
        read_gate: core::Gate::new(core::Gate::READ_CAP),
        admin_token: Some(Arc::new(admin_token)),
        admission: Arc::new(admission::Admission::new(tx_limits)),
        streams: Default::default(),
        snapshot,
        events,
        cosigner,
        dev_token,
        oracle_in,
        replication,
        oracle: oracle_status,
        bridge,
        info: Arc::new(info),
        l1,
        proofs: Default::default(),
        proven,
        desert: Default::default(),
    };
    let router = api::router(app, &cors_origins)?;
    let rt = tokio::runtime::Runtime::new().map_err(io("tokio"))?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::from_std(listener)?.tap_io(|tcp| {
            let _ = tcp.set_nodelay(true);
        });
        println!("Listening on http://{addr}  (GET /v1/markets, /v1/status, WS /v1/stream)");
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    })
    .map_err(io("server"))
}
