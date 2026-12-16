use std::sync::mpsc;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use nd_server::admission::{Admission, TxLimits};
use nd_server::api::{self, App, OracleInbox};
use nd_server::core::{Auth, ReplicationLog, Request, SnapshotData};
use nd_types::*;
use nd_zk::eddsa::SecretKey;
use serde_json::{Value, json};

struct Node {
    base: String,
    entries: Arc<Mutex<Vec<EntryBody>>>,
    _dir: TempDir,
}

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct Options {
    settled: bool,
    dev_token: Option<String>,
    oracle_key: Option<PubKey>,
    admin_token: Option<String>,
    tx_limits: Option<TxLimits>,
}

fn start(opts: Options) -> Node {
    let mut r = [0u8; 8];
    getrandom::fill(&mut r).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("nd-http-test-{}", hex::encode(r))));
    std::fs::create_dir_all(&dir.0).unwrap();

    let (tx, rx) = mpsc::channel::<Request>();
    let entries: Arc<Mutex<Vec<EntryBody>>> = Arc::default();
    let seen = entries.clone();
    std::thread::spawn(move || {
        for req in rx {
            let req = match req {
                Request::Gated(_, r) => *r,
                r => r,
            };
            match req {
                Request::Entry { body, reply } => {
                    seen.lock().unwrap().push(body);
                    if let Some(reply) = reply {
                        let _ = reply.send(json!({ "seq": 1, "events": [] }));
                    }
                }
                Request::Account { account, reply } => {
                    let _ = reply.send(if account == 5 {
                        json!({ "account": account })
                    } else {
                        json!({ "error": "unknown account" })
                    });
                }

                Request::Auth {
                    account,
                    key_slot,
                    frontend,
                    reply,
                } => {
                    let _ = reply.send(Auth {
                        key: (account == 5 && key_slot == 0).then(|| SecretKey::from_seed(b"user").pubkey()),
                        frontend_registered: frontend == Some(SecretKey::from_seed(b"frontend").pubkey()),
                        owner: (account == 5).then_some([5; 20]),
                        owner_domain: [1; 32],
                    });
                }
                _ => {}
            }
        }
    });
    let (events, _) = tokio::sync::broadcast::channel(16);
    let app = App {
        tx,
        gate: nd_server::core::Gate::default(),
        read_gate: nd_server::core::Gate::new(nd_server::core::Gate::READ_CAP),
        admin_token: opts.admin_token.map(Arc::new),
        admission: Arc::new(Admission::new(opts.tx_limits.unwrap_or_default())),
        streams: Default::default(),
        snapshot: tokio::sync::watch::channel(SnapshotData::new(7, 3, Value::Null)).0,
        events,
        cosigner: None,
        dev_token: opts.dev_token.map(Arc::new),
        oracle_in: opts.oracle_key.map(|k| Arc::new(OracleInbox::new(k, 0, 2_000, 500))),
        replication: Arc::new(RwLock::new(ReplicationLog::new(
            Vec::new(),
            [0; 32],
            dir.0.clone(),
            Default::default(),
            Default::default(),
        ))),
        oracle: Arc::new(RwLock::new(json!({ "mode": "external" }))),
        bridge: Arc::new(RwLock::new(json!({ "state": "stalled", "next_index": 4 }))),
        info: Arc::new(json!({ "profile": "dev", "dev_routes": true })),
        l1: opts.settled.then(|| nd_server::l1::L1 {
            streaming: false,
            rpc: String::new(),
            vault: String::new(),
            rollup: String::new(),
            usdc: String::new(),
            operator: String::new(),
            cast: String::new(),
            deploy_block: 0,
            confirmations: 0,
        }),
        proofs: Default::default(),
        proven: Arc::new(Mutex::new(nd_server::proven::Proven::load(&dir.0))),
        desert: Default::default(),
    };
    let origins: Vec<String> = api::DEFAULT_CORS_ORIGINS.iter().map(|s| s.to_string()).collect();
    let router = api::router(app, &origins).unwrap();
    let (port_tx, port_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            port_tx.send(listener.local_addr().unwrap().port()).unwrap();
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
    });
    let port = port_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    Node {
        base: format!("http://127.0.0.1:{port}"),
        entries,
        _dir: dir,
    }
}

fn status_of(r: Result<ureq::Response, ureq::Error>) -> u16 {
    match r {
        Ok(r) => r.status(),
        Err(ureq::Error::Status(s, _)) => s,
        Err(e) => panic!("{e}"),
    }
}

fn post_json(base: &str, path: &str, token: Option<&str>, body: Value) -> u16 {
    let mut req = ureq::post(&format!("{base}{path}"));
    if let Some(t) = token {
        req = req.set("x-nd-dev-token", t);
    }
    status_of(req.send_json(body))
}

#[test]
fn dev_routes_need_the_per_run_token_and_exist_only_in_dev() {
    let token = "5a".repeat(32);
    let node = start(Options {
        dev_token: Some(token.clone()),
        ..Default::default()
    });
    let credit = json!({ "account": 1, "amount": 5 });
    assert_eq!(post_json(&node.base, "/v1/dev/credit", None, credit.clone()), 403);
    assert_eq!(
        post_json(&node.base, "/v1/dev/credit", Some(&"00".repeat(32)), credit.clone()),
        403
    );
    assert!(node.entries.lock().unwrap().is_empty(), "refused requests reach no log");
    assert_eq!(
        post_json(&node.base, "/v1/dev/credit", Some(&token), credit.clone()),
        200
    );
    assert!(matches!(
        node.entries.lock().unwrap().as_slice(),
        [EntryBody::Dev(DevAction::Credit { account: 1, amount: 5 })]
    ));

    let r = ureq::post(&format!("{}/v1/dev/credit", node.base))
        .set("x-nd-dev-token", &token)
        .set("host", "attacker.example")
        .send_json(credit.clone());
    assert_eq!(status_of(r), 403);

    assert_eq!(
        status_of(ureq::post(&format!("{}/v1/cosign", node.base)).send_bytes(b"x")),
        404
    );

    let prod = start(Options::default());
    assert_eq!(
        post_json(&prod.base, "/v1/dev/credit", Some(&token), credit.clone()),
        404
    );
    assert_eq!(
        post_json(&prod.base, "/v1/dev/account", Some(&token), json!({ "pubkey": "00" })),
        404
    );
    assert!(prod.entries.lock().unwrap().is_empty());
}

#[test]
fn cors_answers_only_the_local_web_ui() {
    let node = start(Options {
        dev_token: Some("5a".repeat(32)),
        ..Default::default()
    });
    let preflight = |origin: &str| {
        ureq::request("OPTIONS", &format!("{}/v1/dev/credit", node.base))
            .set("origin", origin)
            .set("access-control-request-method", "POST")
            .set("access-control-request-headers", "content-type,x-nd-dev-token")
            .call()
            .ok()
            .and_then(|r| r.header("access-control-allow-origin").map(String::from))
    };
    assert_eq!(
        preflight("http://127.0.0.1:3000").as_deref(),
        Some("http://127.0.0.1:3000")
    );
    assert_eq!(
        preflight("http://localhost:3000").as_deref(),
        Some("http://localhost:3000")
    );
    assert_eq!(preflight("https://evil.example"), None);
    assert_eq!(preflight("http://127.0.0.1:3001"), None);
    let get = |origin: &str| {
        ureq::get(&format!("{}/v1/status", node.base))
            .set("origin", origin)
            .call()
            .unwrap()
            .header("access-control-allow-origin")
            .map(String::from)
    };
    assert_eq!(get("http://127.0.0.1:3000").as_deref(), Some("http://127.0.0.1:3000"));
    assert_eq!(get("https://evil.example"), None);
    assert!(api::cors(&["*".to_string()]).is_err(), "no wildcard");
}

fn batch(key: &SecretKey, ts: u64) -> Vec<u8> {
    let batch = PriceBatch {
        timestamp_ms: ts,
        prices: vec![OraclePrice {
            market: 1,
            price: 600_000,
        }],
    };
    let sig = key.sign(nd_zk::txhash::price_batch_hash(&batch)).to_bytes();
    borsh::to_vec(&SignedPriceBatch { batch, sig }).unwrap()
}

fn post_batch(base: &str, body: &[u8]) -> u16 {
    status_of(
        ureq::post(&format!("{base}/v1/oracle/batch"))
            .set("content-type", "application/octet-stream")
            .send_bytes(body),
    )
}

#[test]
fn external_oracle_batches_are_checked_before_they_reach_the_log() {
    let oracle = SecretKey::from_seed(b"oracle");
    let admin = "c3".repeat(32);
    let node = start(Options {
        oracle_key: Some(oracle.pubkey()),
        admin_token: Some(admin.clone()),
        ..Default::default()
    });
    let now = nd_server::core::unix_ms();
    assert_eq!(
        post_batch(&node.base, &batch(&SecretKey::from_seed(b"operator"), now)),
        401
    );
    assert_eq!(post_batch(&node.base, b"junk"), 400);
    assert_eq!(
        post_batch(&node.base, &batch(&oracle, now + 60_000)),
        400,
        "ahead of the clock"
    );
    assert_eq!(post_batch(&node.base, &batch(&oracle, now - 60_000)), 400, "too old");
    assert!(node.entries.lock().unwrap().is_empty());
    assert_eq!(post_batch(&node.base, &batch(&oracle, now)), 202);
    assert_eq!(post_batch(&node.base, &batch(&oracle, now)), 409, "replay");
    assert_eq!(post_batch(&node.base, &batch(&oracle, now - 5)), 409, "older");
    assert_eq!(post_batch(&node.base, &batch(&oracle, now + 1)), 202);
    let got = node.entries.lock().unwrap().clone();
    assert_eq!(got.len(), 2);
    assert!(matches!(&got[0], EntryBody::Oracle(b) if b.batch.timestamp_ms == now));

    let report = json!({ "mode": "live", "markets": [{ "market": 1, "sources": [] }] });
    let r = ureq::post(&format!("{}/v1/oracle/status", node.base)).send_json(report.clone());
    assert_eq!(status_of(r), 403, "no admin token");
    let r = ureq::post(&format!("{}/v1/oracle/status", node.base))
        .set("x-nd-admin-token", &admin)
        .send_json(report);
    assert_eq!(status_of(r), 200);
    let v: Value = ureq::get(&format!("{}/v1/oracle", node.base))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(v["mode"], "external");
    assert_eq!(v["feed"], "live");
    assert_eq!(v["markets"][0]["market"], 1);

    let other = start(Options::default());
    assert_eq!(post_batch(&other.base, &batch(&oracle, now + 2)), 404);
}

#[test]
fn status_reports_the_profile_and_the_bridge() {
    let node = start(Options::default());
    let v: Value = ureq::get(&format!("{}/v1/status", node.base))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(v["profile"], "dev");
    assert_eq!(v["seq"], 7);
    assert_eq!(v["inbox_count"], 3);
    assert_eq!(v["bridge"]["state"], "stalled");
}

fn signed_tx(key: &SecretKey, account: AccountId, nonce: u64, frontend: Option<&SecretKey>) -> Vec<u8> {
    signed_actions(key, account, nonce, frontend, vec![Action::CancelAll { market: None }])
}

fn signed_actions(
    key: &SecretKey,
    account: AccountId,
    nonce: u64,
    frontend: Option<&SecretKey>,
    actions: Vec<Action>,
) -> Vec<u8> {
    let body = TxBody {
        account,
        key_slot: 0,
        nonce,
        actions,
    };
    let hash = nd_zk::txhash::tx_hash(&body);
    let frontend = frontend.map(|f| FrontendSig {
        key: f.pubkey(),
        sig: f.sign(nd_zk::txhash::frontend_message(hash)).to_bytes(),
    });
    borsh::to_vec(&SignedTx {
        body,
        sig: key.sign(hash).to_bytes(),
        frontend,
    })
    .unwrap()
}

fn post_tx(base: &str, path: &str, body: &[u8]) -> u16 {
    status_of(
        ureq::post(&format!("{base}{path}"))
            .set("content-type", "application/octet-stream")
            .send_bytes(body),
    )
}

#[test]
fn unknown_account_is_a_json_404() {
    let node = start(Options::default());
    let account = |id: u64| ureq::get(&format!("{}/v1/account/{id}", node.base));
    assert_eq!(account(5).call().unwrap().into_json::<Value>().unwrap()["account"], 5);
    let Err(ureq::Error::Status(404, response)) = account(6).call() else {
        panic!("expected HTTP 404");
    };
    assert_eq!(response.into_json::<Value>().unwrap()["error"], "unknown account");
}

#[test]
fn transactions_with_bad_signatures_never_reach_the_log() {
    let node = start(Options::default());
    let (user, other) = (SecretKey::from_seed(b"user"), SecretKey::from_seed(b"other"));
    let fe = SecretKey::from_seed(b"frontend");
    assert_eq!(
        post_tx(&node.base, "/v1/tx", &signed_tx(&other, 5, 1, None)),
        400,
        "wrong key"
    );
    assert_eq!(
        post_tx(&node.base, "/v1/tx", &signed_tx(&user, 6, 1, None)),
        400,
        "unknown account"
    );
    assert_eq!(
        post_tx(&node.base, "/v1/tx", &signed_tx(&user, 5, 1, Some(&other))),
        400,
        "unregistered front end"
    );
    let mut forged = borsh::from_slice::<SignedTx>(&signed_tx(&user, 5, 1, Some(&fe))).unwrap();
    let msg = nd_zk::txhash::frontend_message(nd_zk::txhash::tx_hash(&forged.body));
    forged.frontend.as_mut().unwrap().sig = other.sign(msg).to_bytes();
    assert_eq!(
        post_tx(&node.base, "/v1/tx", &borsh::to_vec(&forged).unwrap()),
        400,
        "bad co-signature"
    );
    let owner_tx = OwnerTx {
        account: 5,
        nonce: 1,
        action: OwnerAction::Withdraw { amount: 1 },
        sig: [1; 65],
    };
    assert_eq!(
        post_tx(&node.base, "/v1/owner-tx", &borsh::to_vec(&owner_tx).unwrap()),
        400
    );
    assert!(node.entries.lock().unwrap().is_empty(), "refused before sequencing");
    assert_eq!(post_tx(&node.base, "/v1/tx", &signed_tx(&user, 5, 1, None)), 200);
    assert_eq!(post_tx(&node.base, "/v1/tx", &signed_tx(&user, 5, 2, Some(&fe))), 200);
    assert_eq!(node.entries.lock().unwrap().len(), 2);
}

#[test]
fn transactions_are_rate_limited_per_account_and_per_client() {
    let node = start(Options {
        tx_limits: Some(TxLimits {
            per_account: 1.0,
            per_ip: 1_000.0,
        }),
        ..Default::default()
    });
    let user = SecretKey::from_seed(b"user");
    let codes: Vec<u16> = (1..=4)
        .map(|n| post_tx(&node.base, "/v1/tx", &signed_tx(&user, 5, n, None)))
        .collect();
    assert_eq!(&codes[..2], [200, 200], "a burst of twice the rate");
    assert!(codes[2..].contains(&429), "{codes:?}");
    let by_ip = start(Options {
        tx_limits: Some(TxLimits {
            per_account: 1_000.0,
            per_ip: 1.0,
        }),
        ..Default::default()
    });
    let codes: Vec<u16> = (1..=4)
        .map(|n| post_tx(&by_ip.base, "/v1/tx", &signed_tx(&user, 5, n, None)))
        .collect();
    assert!(codes.contains(&429), "{codes:?}");
}

#[test]
fn admin_routes_need_the_admin_token() {
    let admin = "a7".repeat(32);
    let node = start(Options {
        admin_token: Some(admin.clone()),
        ..Default::default()
    });
    let batch = json!({ "batch": 1, "first_seq": 1, "last_seq": 5, "quote": false, "l1": false });
    let post = |path: &str, token: Option<&str>, body: Value| {
        let mut r = ureq::post(&format!("{}{path}", node.base));
        if let Some(t) = token {
            r = r.set("x-nd-admin-token", t);
        }
        status_of(r.send_json(body))
    };
    assert_eq!(post("/v1/proven", None, batch.clone()), 403);
    assert_eq!(post("/v1/proven", Some(&"00".repeat(32)), batch.clone()), 403);
    assert_eq!(post("/v1/proven", Some(&admin), batch), 200);

    let none = start(Options::default());
    let r = ureq::post(&format!("{}/v1/proven", none.base)).send_json(json!({}));
    assert_eq!(status_of(r), 403);
}

#[test]
fn replication_serves_an_empty_log() {
    let node = start(Options::default());
    let get = |path: &str| {
        let r = ureq::get(&format!("{}{path}", node.base)).call().unwrap();
        let mut b = Vec::new();
        std::io::Read::read_to_end(&mut r.into_reader(), &mut b).unwrap();
        b
    };
    assert_eq!(get("/v1/replication/entries?from=1&max=10"), [0, 0, 0, 0]);
    assert_eq!(
        get(&format!("/v1/replication/entries?from={}&max={}", u64::MAX, u64::MAX)),
        [0, 0, 0, 0],
        "no overflow"
    );
    assert_eq!(get("/v1/replication/headers?from=0"), [0, 0, 0, 0]);
}

#[test]
fn fast_entry_preserves_fifo_across_refusals_and_window_boundaries() {
    use tungstenite::{Message, connect};
    let node = start(Options::default());
    let base = node.base.replacen("http://", "ws://", 1);
    let (mut ws, _) = connect(format!("{base}/v1/fast/orders")).unwrap();
    let key = SecretKey::from_seed(b"user");
    for id in 1u64..=40 {
        let mut frame = id.to_le_bytes().to_vec();
        if id != 2 {
            frame.extend(signed_tx(&key, 5, id, None));
        }
        ws.send(Message::Binary(frame.into())).unwrap();
    }
    for id in 1u64..=40 {
        let Message::Binary(frame) = ws.read().unwrap() else {
            panic!("missing receipt")
        };
        assert_eq!(&frame[..8], id.to_le_bytes().as_slice());
        let status = u16::from_le_bytes(frame[8..10].try_into().unwrap());
        assert_eq!(status, if id == 2 { 400 } else { 200 });
        let value: Value = serde_json::from_slice(&frame[10..]).unwrap();
        if id != 2 {
            assert_eq!(value["seq"], 1);
        }
    }
    let nonces: Vec<_> = node
        .entries
        .lock()
        .unwrap()
        .iter()
        .map(|body| {
            let EntryBody::Tx(tx) = body else { panic!() };
            tx.body.nonce
        })
        .collect();
    assert_eq!(nonces, (1..=40).filter(|&id| id != 2).collect::<Vec<_>>());
}

#[test]
fn both_transports_admit_only_settleable_trigger_shapes() {
    use tungstenite::{Message, connect};
    let node = start(Options::default());
    let base = node.base.replacen("http://", "ws://", 1);
    let (mut ws, _) = connect(format!("{base}/v1/fast/orders")).unwrap();
    let key = SecretKey::from_seed(b"user");
    let fe = SecretKey::from_seed(b"frontend");
    for (id, (reduce_only, tif, retail, expected)) in [
        (false, TimeInForce::Ioc, false, 400),
        (true, TimeInForce::Gtc, false, 400),
        (true, TimeInForce::Fok, false, 400),
        (true, TimeInForce::Ioc, true, 400),
        (true, TimeInForce::Ioc, false, 200),
    ]
    .into_iter()
    .enumerate()
    {
        let trigger = Action::PlaceTrigger {
            order: NewOrder {
                market: 1,
                side: Side::Ask,
                price: 98,
                qty: 1,
                tif,
                kind: OrderKind::Limit,
                stp: StpMode::CancelTaker,
                client_id: 1,
                reduce_only,
            },
            trigger_price: 99,
            above: false,
        };
        let tx = signed_actions(&key, 5, 1, retail.then_some(&fe), vec![trigger]);
        assert_eq!(post_tx(&node.base, "/v1/tx", &tx), expected);
        let mut frame = (id as u64).to_le_bytes().to_vec();
        frame.extend(tx);
        ws.send(Message::Binary(frame.into())).unwrap();
        let Message::Binary(reply) = ws.read().unwrap() else {
            panic!("missing receipt")
        };
        assert_eq!(u16::from_le_bytes(reply[8..10].try_into().unwrap()), expected);
    }
    assert_eq!(node.entries.lock().unwrap().len(), 2);
}

#[test]
fn l1_admission_keeps_the_builtin_pool_and_refuses_public_vaults() {
    let key = SecretKey::from_seed(b"user");
    let deposit = |vault| signed_actions(&key, 5, 1, None, vec![Action::VaultDeposit { vault, amount: 100 }]);
    for settled in [false, true] {
        let node = start(Options {
            settled,
            ..Default::default()
        });
        assert_eq!(post_tx(&node.base, "/v1/tx", &deposit(0)), 200);
        assert_eq!(
            post_tx(&node.base, "/v1/tx", &deposit(1)),
            if settled { 400 } else { 200 }
        );
        assert_eq!(node.entries.lock().unwrap().len(), if settled { 1 } else { 2 });
    }
}
