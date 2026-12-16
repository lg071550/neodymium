#![allow(clippy::result_large_err)]

mod fast;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use nd_types::*;
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};

use crate::core::{Gate, OracleParams, Published, Replication, Request, Snapshot, Span};

pub struct DesertCache {
    pub seq: Seq,
    pub engine: nd_engine::Engine<nd_engine::MemStore, nd_engine::VerifyAll>,
    pub model: nd_settle::model::Settlement,
}

pub type DesertSlot = Arc<tokio::sync::Mutex<Option<DesertCache>>>;

const DESERT_STEP: usize = 200_000;

pub struct OracleInbox {
    pub start: OracleParams,

    pub last_ms: AtomicU64,
}

impl OracleInbox {
    pub fn new(key: PubKey, last_ms: u64, max_age_ms: u64, max_ahead_ms: u64) -> Self {
        Self {
            start: OracleParams {
                key,
                max_age_ms,
                max_ahead_ms,
                markets: usize::MAX,
            },
            last_ms: AtomicU64::new(last_ms),
        }
    }
}

#[derive(Clone)]
pub struct App {
    pub tx: Sender<Request>,

    pub gate: Gate,

    pub read_gate: Gate,

    pub admin_token: Option<Arc<String>>,
    pub admission: Arc<crate::admission::Admission>,

    pub streams: Arc<Streams>,
    pub snapshot: Snapshot,
    pub events: broadcast::Sender<Published>,

    pub cosigner: Option<Arc<crate::cosign::Cosigner>>,

    pub dev_token: Option<Arc<String>>,

    pub oracle_in: Option<Arc<OracleInbox>>,
    pub replication: Replication,
    pub oracle: Arc<RwLock<Value>>,

    pub bridge: Arc<RwLock<Value>>,

    pub info: Arc<Value>,
    pub l1: Option<crate::l1::L1>,
    pub proofs: Arc<Mutex<Option<(Instant, Value)>>>,

    pub proven: Arc<Mutex<crate::proven::Proven>>,
    pub desert: DesertSlot,
}

pub const MAX_STREAMS: usize = 1_024;

pub const MAX_STREAMS_PER_CLIENT: usize = 16;

const LOCAL_STREAMS: usize = 32;

pub const DEFAULT_CORS_ORIGINS: [&str; 2] = ["http://127.0.0.1:3000", "http://localhost:3000"];

pub fn cors(origins: &[String]) -> Result<tower_http::cors::CorsLayer, String> {
    let list = origins
        .iter()
        .map(|o| {
            let o = o.trim().trim_end_matches('/');
            if o == "*" || o.is_empty() {
                return Err(format!("CORS origin {o:?}: name each origin (scheme://host:port)"));
            }
            HeaderValue::from_str(o).map_err(|e| format!("CORS origin {o}: {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(tower_http::cors::CorsLayer::new()
        .allow_origin(tower_http::cors::AllowOrigin::list(list))
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([
            axum::http::header::CONTENT_TYPE,
            HeaderName::from_static(crate::devtoken::HEADER),
        ]))
}

pub fn router(app: App, cors_origins: &[String]) -> Result<Router, String> {
    let mut r = Router::new()
        .route("/v1/markets", get(markets))
        .route("/v1/account/{id}", get(account))
        .route("/v1/account/{id}/history", get(history))
        .route("/v1/account/{id}/equity", get(equity))
        .route("/v1/account/{id}/transfers", get(transfers))
        .route("/v1/pool", get(pool))
        .route("/v1/vaults", get(vaults))
        .route("/v1/vault/{id}", get(vault))
        .route("/v1/vault/{id}/holders/{account}", get(vault_holder))
        .route("/v1/vault/{id}/queue", get(vault_queue))
        .route("/v1/insurance", get(insurance))
        .route("/v1/desert/{account}", get(desert_proof))
        .route("/v1/proofs/batches", get(proof_batches))
        .route("/v1/markets/{id}/tiers", get(tiers))
        .route("/v1/candles/{market}", get(candles))
        .route("/v1/funding/{market}", get(funding))
        .route("/v1/receipt/{seq}", get(receipt))
        .route("/v1/order/{order_id}", get(order))
        .route("/v1/proofs", get(proofs))
        .route("/v1/proven", post(proven))
        .route("/v1/owner/{address}", get(owner))
        .route(
            "/v1/tx",
            post(submit_tx).layer(axum::extract::DefaultBodyLimit::max(MAX_TX_BYTES)),
        )
        .route(
            "/v1/owner-tx",
            post(submit_owner_tx).layer(axum::extract::DefaultBodyLimit::max(4 * 1024)),
        )
        .route("/v1/stream", get(stream))
        .route("/v1/fast/orders", get(fast::orders))
        .route("/v1/fast/book/{market}", get(fast::book))
        .route("/v1/oracle", get(oracle_status))
        .route("/v1/status", get(status))
        .route("/v1/replication/genesis", get(repl_genesis))
        .route("/v1/replication/entries", get(repl_entries))
        .route("/v1/replication/headers", get(repl_headers))
        .route("/v1/replication/checkpoint", get(repl_checkpoint));
    if app.cosigner.is_some() {
        r = r.route("/v1/cosign", post(cosign));
    }
    if app.oracle_in.is_some() {
        r = r
            .route(
                "/v1/oracle/batch",
                post(oracle_batch).layer(axum::extract::DefaultBodyLimit::max(MAX_ORACLE_BATCH_BYTES)),
            )
            .route(
                "/v1/oracle/status",
                post(oracle_status_in).layer(axum::extract::DefaultBodyLimit::max(256 * 1024)),
            );
    }
    if app.dev_token.is_some() {
        r = dev::routes(r);
    }
    Ok(r.with_state(app).layer(cors(cors_origins)?))
}

#[cfg(not(feature = "dev"))]
mod dev {
    pub(super) fn routes(r: axum::Router<super::App>) -> axum::Router<super::App> {
        r
    }
}

const MAX_TX_BYTES: usize = 64 * 1024;

const MAX_ORACLE_BATCH_BYTES: usize = 64 * 1024;

fn bad(msg: impl std::fmt::Display) -> Response {
    (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": msg.to_string() }))).into_response()
}

fn unavailable(msg: &str) -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({ "error": msg }))).into_response()
}

fn too_many(msg: &str) -> Response {
    (StatusCode::TOO_MANY_REQUESTS, axum::Json(json!({ "error": msg }))).into_response()
}

fn to_core(app: &App, r: Request) -> Result<(), Response> {
    let gate = match r {
        Request::Entry { .. } | Request::Auth { .. } => &app.gate,
        _ => &app.read_gate,
    };
    let Some(permit) = gate.try_acquire() else {
        return Err(unavailable("the node is busy; retry shortly"));
    };
    app.tx
        .send(Request::Gated(permit, Box::new(r)))
        .map_err(|_| unavailable("core stopped"))
}

fn enqueue(app: &App, body: EntryBody) -> Result<oneshot::Receiver<Value>, Response> {
    let (reply, rx) = oneshot::channel();
    to_core(
        app,
        Request::Entry {
            body,
            reply: Some(reply),
        },
    )?;
    Ok(rx)
}

async fn entry(app: &App, body: EntryBody) -> Response {
    let rx = match enqueue(app, body) {
        Ok(rx) => rx,
        Err(resp) => return resp,
    };
    match rx.await {
        Ok(v) => axum::Json(v).into_response(),
        Err(_) => unavailable("core stopped"),
    }
}

fn admin_refusal(app: &App, peer: Option<SocketAddr>, headers: &axum::http::HeaderMap) -> Option<Response> {
    let Some(token) = &app.admin_token else {
        return Some(forbidden("this node has no admin token"));
    };
    crate::admission::check_admin(token, peer, headers).err().map(forbidden)
}

async fn oracle_status(State(app): State<App>) -> Response {
    let v = app.oracle.read().map(|s| s.clone()).unwrap_or(Value::Null);
    axum::Json(v).into_response()
}

async fn status(State(app): State<App>) -> Response {
    let mut v = (*app.info).clone();
    let snap = Arc::clone(&app.snapshot.borrow());
    v["seq"] = json!(snap.seq);
    v["inbox_count"] = json!(snap.inbox_count);
    v["bridge"] = app.bridge.read().map(|b| b.clone()).unwrap_or(Value::Null);
    axum::Json(v).into_response()
}

fn forbidden(msg: &str) -> Response {
    (StatusCode::FORBIDDEN, axum::Json(json!({ "error": msg }))).into_response()
}

fn peer(conn: &Option<axum::Extension<ConnectInfo<SocketAddr>>>) -> Option<SocketAddr> {
    conn.as_ref().map(|axum::Extension(ConnectInfo(a))| *a)
}

async fn oracle_batch(State(app): State<App>, body: Bytes) -> Response {
    let Some(inbox) = app.oracle_in.clone() else {
        return (StatusCode::NOT_FOUND, "the node does not take external oracle batches").into_response();
    };
    let params = app.snapshot.borrow().oracle.unwrap_or(inbox.start);
    let b: SignedPriceBatch = match borsh::from_slice(&body) {
        Ok(b) => b,
        Err(e) => return bad(format!("not a SignedPriceBatch: {e}")),
    };
    if b.batch.prices.len() > params.markets {
        return bad("more prices than markets");
    }
    let (ts, now) = (b.batch.timestamp_ms, crate::core::unix_ms());
    if ts > now.saturating_add(params.max_ahead_ms) {
        return bad("batch timestamp is ahead of the node's clock");
    }
    if ts.saturating_add(params.max_age_ms) < now {
        return bad("batch is older than oracle_max_age_ms");
    }
    let stale = |prev: u64| {
        (
            StatusCode::CONFLICT,
            axum::Json(json!({ "error": "stale batch", "last_ms": prev })),
        )
            .into_response()
    };
    let prev = inbox.last_ms.load(Ordering::SeqCst);
    if ts <= prev {
        return stale(prev);
    }
    let key = params.key;
    let check = b.clone();
    let signed = tokio::task::spawn_blocking(move || {
        nd_zk::eddsa::verify_bytes(&key, nd_zk::txhash::price_batch_hash(&check.batch), &check.sig)
    })
    .await
    .unwrap_or(false);
    if !signed {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({ "error": "not signed by the engine's oracle key" })),
        )
            .into_response();
    }
    let prev = inbox.last_ms.fetch_max(ts, Ordering::SeqCst);
    if ts <= prev {
        return stale(prev);
    }
    if let Err(resp) = to_core(
        &app,
        Request::Entry {
            body: EntryBody::Oracle(b),
            reply: None,
        },
    ) {
        return resp;
    }
    (StatusCode::ACCEPTED, axum::Json(json!({ "accepted": ts }))).into_response()
}

async fn oracle_status_in(
    State(app): State<App>,
    conn: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    headers: axum::http::HeaderMap,
    axum::Json(mut v): axum::Json<Value>,
) -> Response {
    if let Some(refused) = admin_refusal(&app, peer(&conn), &headers) {
        return refused;
    }
    if !v.is_object() {
        return bad("expected a JSON object");
    }
    v["feed"] = v.get("mode").cloned().unwrap_or(Value::Null);
    v["mode"] = json!("external");
    v["received_at"] = json!(crate::core::unix_ms());
    if let Ok(mut s) = app.oracle.write() {
        *s = v;
    }
    axum::Json(json!({ "ok": true })).into_response()
}

async fn markets(State(app): State<App>) -> Response {
    let snap = Arc::clone(&app.snapshot.borrow());
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        snap.markets_bytes(),
    )
        .into_response()
}

async fn account(State(app): State<App>, Path(id): Path<AccountId>) -> Response {
    ask(&app, |reply| Request::Account { account: id, reply }).await
}

async fn ask(app: &App, make: impl FnOnce(oneshot::Sender<Value>) -> Request) -> Response {
    let (reply, rx) = oneshot::channel();
    if let Err(resp) = to_core(app, make(reply)) {
        return resp;
    }
    match rx.await {
        Ok(v) if v.get("error").is_some() => (StatusCode::NOT_FOUND, axum::Json(v)).into_response(),
        Ok(v) => axum::Json(v).into_response(),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "core stopped").into_response(),
    }
}

#[derive(serde::Deserialize)]
struct LimitQuery {
    limit: Option<usize>,
    interval: Option<String>,
    source: Option<String>,

    before: Option<u64>,
}

async fn history(State(app): State<App>, Path(account): Path<AccountId>, Query(q): Query<LimitQuery>) -> Response {
    let limit = q.limit.unwrap_or(100).min(crate::core::HISTORY);
    ask(&app, |reply| Request::History { account, limit, reply }).await
}

async fn equity(State(app): State<App>, Path(account): Path<AccountId>, Query(q): Query<LimitQuery>) -> Response {
    let limit = q.limit.unwrap_or(1_440).min(crate::market_data::KEEP_EQUITY);
    ask(&app, |reply| Request::Equity { account, limit, reply }).await
}

async fn transfers(State(app): State<App>, Path(account): Path<AccountId>, Query(q): Query<LimitQuery>) -> Response {
    let limit = q.limit.unwrap_or(100).min(500);
    ask(&app, |reply| Request::Transfers { account, limit, reply }).await
}

#[derive(serde::Deserialize)]
struct PoolQuery {
    limit: Option<usize>,
    account: Option<AccountId>,
}

async fn pool(State(app): State<App>, Query(q): Query<PoolQuery>) -> Response {
    let limit = q.limit.unwrap_or(1_440).min(crate::market_data::KEEP_EQUITY);
    ask(&app, |reply| Request::Pool {
        limit,
        account: q.account,
        reply,
    })
    .await
}

async fn vaults(State(app): State<App>) -> Response {
    ask(&app, |reply| Request::Vaults {
        settled: app.l1.is_some(),
        reply,
    })
    .await
}

async fn vault(State(app): State<App>, Path(id): Path<VaultId>) -> Response {
    ask(&app, |reply| Request::Vault { id, reply }).await
}

async fn vault_holder(State(app): State<App>, Path((id, account)): Path<(VaultId, AccountId)>) -> Response {
    ask(&app, |reply| Request::VaultHolder { id, account, reply }).await
}

async fn vault_queue(State(app): State<App>, Path(id): Path<VaultId>) -> Response {
    ask(&app, |reply| Request::VaultQueue { id, reply }).await
}

async fn insurance(State(app): State<App>) -> Response {
    ask(&app, |reply| Request::Insurance { reply }).await
}

async fn proof_batches(State(app): State<App>, Query(q): Query<LimitQuery>) -> Response {
    let limit = q.limit.unwrap_or(100).min(10_000);
    let batches = app.proven.lock().map(|p| p.recent(limit)).unwrap_or_default();
    axum::Json(json!({ "batches": batches })).into_response()
}

async fn candles(State(app): State<App>, Path(market): Path<MarketId>, Query(q): Query<LimitQuery>) -> Response {
    let minutes = match q.interval.as_deref().unwrap_or("1m") {
        "1m" => 1,
        "5m" => 5,
        "15m" => 15,
        "1h" => 60,
        "4h" => 240,
        "1d" => 1_440,
        "1w" => 10_080,
        other => return bad(format!("interval {other}: use 1m, 5m, 15m, 1h, 4h, 1d or 1w")),
    };
    let source = match q.source.as_deref().unwrap_or("mark") {
        "mark" => crate::market_data::CandleSource::Mark,
        "last" => crate::market_data::CandleSource::Last,
        other => return bad(format!("source {other}: use last or mark")),
    };
    let limit = q.limit.unwrap_or(500).min(1_500);
    ask(&app, |reply| Request::Candles {
        market,
        minutes,
        limit,
        before: q.before,
        source,
        reply,
    })
    .await
}

async fn funding(State(app): State<App>, Path(market): Path<MarketId>, Query(q): Query<LimitQuery>) -> Response {
    let limit = q.limit.unwrap_or(500).min(1_500);
    ask(&app, |reply| Request::Funding { market, limit, reply }).await
}

async fn receipt(State(app): State<App>, Path(seq): Path<Seq>) -> Response {
    let (reply, rx) = oneshot::channel();
    if let Err(resp) = to_core(&app, Request::Receipt { seq, reply }) {
        return resp;
    }
    match rx.await {
        Ok(v) if v.get("error").is_some() => (StatusCode::NOT_FOUND, axum::Json(v)).into_response(),
        Ok(mut v) => {
            if let Ok(p) = app.proven.lock() {
                v["settlement"] = p.settlement(seq);
            }
            v["settlement_note"] =
                json!("reported by the prover (advisory); the L1 Rollup is the source of truth, see GET /v1/proofs");
            axum::Json(v).into_response()
        }
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "core stopped").into_response(),
    }
}

async fn order(State(app): State<App>, Path(order_id): Path<OrderId>) -> Response {
    ask(&app, |reply| Request::Order { order_id, reply }).await
}

async fn proven(State(app): State<App>, req: axum::extract::Request) -> Response {
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);
    if let Some(refused) = admin_refusal(&app, peer, req.headers()) {
        return refused;
    }
    let body = match axum::body::to_bytes(req.into_body(), 64 * 1024).await {
        Ok(b) => b,
        Err(e) => return bad(e),
    };
    let mut b: crate::proven::ProvenBatch = match serde_json::from_slice(&body) {
        Ok(b) => b,
        Err(e) => return bad(e),
    };
    if let Err(reason) = b.validate_custody() {
        return bad(reason);
    }
    b.at = crate::core::unix_ms();
    let result = app
        .proven
        .lock()
        .map_err(|e| e.to_string())
        .and_then(|mut p| p.record(b.clone()).map_err(|e| e.to_string()));
    match result {
        Ok(()) => axum::Json(json!({ "ok": true, "batch": b.batch })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(json!({ "error": e }))).into_response(),
    }
}

fn prover_progress(app: &App, mut v: Value) -> Value {
    let head = app.snapshot.borrow().seq;
    let (proven_seq, at) = app
        .proven
        .lock()
        .map(|p| p.progress_through(v.get("batches").and_then(Value::as_u64)))
        .unwrap_or((0, None));
    v["proven_seq"] = json!(proven_seq);
    v["head_seq"] = json!(head);
    v["lag_entries"] = json!(head.saturating_sub(proven_seq));
    v["last_batch_at"] = json!(at);
    v
}

async fn tiers(State(app): State<App>, Path(id): Path<MarketId>) -> Response {
    let snap = Arc::clone(&app.snapshot.borrow());
    match snap.market(id) {
        Some(m) => axum::Json(json!({ "market": id, "symbol": m["symbol"], "tiers": m["margin_tiers"], "max_leverage": m["max_leverage"] })).into_response(),
        None => (StatusCode::NOT_FOUND, axum::Json(json!({ "error": "unknown market" }))).into_response(),
    }
}

fn read_proofs(l1: &crate::l1::L1) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(2)).build();
    let rpc = |method: &str, params: Value| -> Result<String, String> {
        let r: Value = agent
            .post(&l1.rpc)
            .send_json(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
            .map_err(|e| e.to_string())?
            .into_json()
            .map_err(|e| e.to_string())?;
        if let Some(e) = r.get("error") {
            return Err(e.to_string());
        }
        r["result"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| "no result".to_string())
    };
    proof_snapshot(
        || rpc("eth_blockNumber", json!([])),
        |block| {
            let call = |to: &str, selector: &str| rpc("eth_call", json!([{ "to": to, "data": selector }, block]));
            let num = |h: &str| -> Result<u64, String> {
                let h = h.trim_start_matches("0x").trim_start_matches('0');
                if h.is_empty() {
                    Ok(0)
                } else {
                    u64::from_str_radix(h, 16).map_err(|e| e.to_string())
                }
            };
            let legacy_batches = num(&call(&l1.rollup, "0xcfdf677e")?)?;
            let legacy_root = call(&l1.rollup, "0xebf0c717")?;
            Ok(json!({
                "l1": true,
                "block": num(block)?,
                "rollup": l1.rollup, "vault": l1.vault,
                "batches": legacy_batches,
                "settlement_version": if l1.streaming {16} else {15},
                "state_witness": if l1.streaming {"keccak256"} else {"in-circuit"},
                "legacy_batches": legacy_batches,
                "root": legacy_root,
                "processed_inbox": num(&call(&l1.vault, "0x5694182c")?)?,
                "inbox_count": num(&call(&l1.vault, "0xa95f6a84")?)?,
            }))
        },
    )
}

fn proof_snapshot<T>(
    mut height: impl FnMut() -> Result<String, String>,
    mut read: impl FnMut(&str) -> Result<T, String>,
) -> Result<T, String> {
    let block = height()?;
    let snapshot = read(&block)?;
    if height()? == block { Ok(snapshot) } else { read(&block) }
}

async fn proofs(State(app): State<App>) -> Response {
    let Some(l1) = app.l1.clone() else {
        return axum::Json(prover_progress(&app, json!({ "l1": false }))).into_response();
    };
    let cached = |app: &App| {
        app.proofs
            .lock()
            .ok()
            .and_then(|c| c.clone())
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(1))
            .map(|(_, v)| v)
    };
    if let Some(v) = cached(&app) {
        return axum::Json(prover_progress(&app, v)).into_response();
    }

    static REFRESH: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    let _refresh = REFRESH.get_or_init(Default::default).lock().await;
    if let Some(v) = cached(&app) {
        return axum::Json(prover_progress(&app, v)).into_response();
    }
    let v = match tokio::task::spawn_blocking(move || read_proofs(&l1)).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => json!({ "l1": true, "error": e }),
        Err(e) => json!({ "l1": true, "error": e.to_string() }),
    };
    if let Ok(mut c) = app.proofs.lock() {
        *c = Some((Instant::now(), v.clone()));
    }
    axum::Json(prover_progress(&app, v)).into_response()
}

#[derive(serde::Deserialize)]
struct SubQuery {
    sub: Option<u8>,
}

async fn owner(State(app): State<App>, Path(address): Path<String>, Query(q): Query<SubQuery>) -> Response {
    let Some(owner) = hex::decode(address.trim_start_matches("0x"))
        .ok()
        .and_then(|b| <Address>::try_from(b).ok())
    else {
        return bad("address must be 20 bytes of hex");
    };
    let (reply, rx) = oneshot::channel();
    let req = Request::Owner {
        owner,
        sub: q.sub.unwrap_or(0),
        reply,
    };
    if let Err(resp) = to_core(&app, req) {
        return resp;
    }
    match rx.await {
        Ok(v) => axum::Json(v).into_response(),
        Err(_) => unavailable("core stopped"),
    }
}

fn decode_tx(bytes: &[u8]) -> Result<SignedTx, String> {
    let tx: SignedTx = borsh::from_slice(bytes).map_err(|e| format!("not a SignedTx: {e}"))?;
    if borsh::to_vec(&tx).map_err(|e| e.to_string())? != bytes {
        return Err("non-canonical encoding".into());
    }

    nd_types::classify(&tx.body.actions).map_err(|e| format!("invalid transaction: {e:?}"))?;

    if tx
        .body
        .actions
        .iter()
        .any(|a| matches!(a, nd_types::Action::SetLadder(l) if l.levels > nd_types::MAX_LADDER_LEVELS))
    {
        return Err("invalid transaction: a ladder has more than 64 levels".into());
    }
    Ok(tx)
}

fn ip_refusal(app: &App, conn: &Option<axum::Extension<ConnectInfo<SocketAddr>>>) -> Option<Response> {
    let ip = peer(conn).map_or(std::net::IpAddr::from([0, 0, 0, 0]), |p| {
        crate::cosign::client_key(p.ip())
    });
    (!app.admission.per_ip.allow(ip)).then(|| too_many("transaction rate limit reached for this client"))
}

fn account_refusal(app: &App, account: AccountId, owner: bool) -> Option<Response> {
    (!app.admission.per_account.allow((account, owner)))
        .then(|| too_many("transaction rate limit reached for this account"))
}

async fn auth(
    app: &App,
    account: AccountId,
    key_slot: u8,
    frontend: Option<PubKey>,
) -> Result<crate::core::Auth, Response> {
    let (reply, rx) = oneshot::channel();
    to_core(
        app,
        Request::Auth {
            account,
            key_slot,
            frontend,
            reply,
        },
    )?;
    rx.await.map_err(|_| unavailable("core stopped"))
}

async fn verify(app: &App, check: impl FnOnce() -> bool + Send + 'static) -> Result<bool, Response> {
    let _permit = app
        .admission
        .verify
        .acquire()
        .await
        .map_err(|_| unavailable("shutting down"))?;
    tokio::task::spawn_blocking(check)
        .await
        .map_err(|_| unavailable("signature check failed to run"))
}

async fn submit_tx(
    State(app): State<App>,
    conn: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    body: Bytes,
) -> Response {
    if let Some(refused) = ip_refusal(&app, &conn) {
        return refused;
    }
    match checked_tx(&app, &body).await {
        Ok(tx) => match account_refusal(&app, tx.body.account, false) {
            Some(refused) => refused,
            None => entry(&app, EntryBody::Tx(tx)).await,
        },
        Err(resp) => resp,
    }
}

fn settlement_compatible(tx: &SignedTx, settled: bool) -> Result<(), &'static str> {
    for action in &tx.body.actions {
        match action {
            Action::PlaceTrigger { order, .. }
                if !order.reduce_only || order.tif != TimeInForce::Ioc || tx.frontend.is_some() =>
            {
                return Err("settlement requires Standard reduce-only IOC triggers");
            }
            Action::VaultCreate { .. } if settled => return Err("public vaults are unavailable with L1 settlement"),
            Action::VaultDeposit { vault, .. }
            | Action::VaultRequestRedeem { vault, .. }
            | Action::VaultCancelRedeem { vault, .. }
            | Action::VaultSetParams { vault, .. }
            | Action::VaultRebalance { vault, .. }
                if settled && *vault != 0 =>
            {
                return Err("public vaults are unavailable with L1 settlement");
            }
            _ => {}
        }
    }
    Ok(())
}

async fn checked_tx(app: &App, bytes: &[u8]) -> Result<SignedTx, Response> {
    let tx = decode_tx(bytes).map_err(bad)?;
    settlement_compatible(&tx, app.l1.is_some()).map_err(bad)?;
    let fe = tx.frontend.as_ref().map(|f| f.key);
    let a = auth(app, tx.body.account, tx.body.key_slot, fe).await?;
    let key = a.key.ok_or_else(|| bad("unknown account or key slot"))?;
    if fe.is_some() && !a.frontend_registered {
        return Err(bad("the front-end key is not registered"));
    }
    let check = tx.clone();
    if !verify(app, move || {
        use nd_engine::SigPolicy;
        nd_engine::VerifyAll.verify_tx(&key, &check)
            && check
                .frontend
                .as_ref()
                .is_none_or(|f| nd_engine::VerifyAll.verify_frontend(&f.key, &check, &f.sig))
    })
    .await?
    {
        return Err(bad("bad signature"));
    }
    Ok(tx)
}

async fn submit_owner_tx(
    State(app): State<App>,
    conn: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    body: Bytes,
) -> Response {
    if let Some(refused) = ip_refusal(&app, &conn) {
        return refused;
    }
    let tx = match borsh::from_slice::<OwnerTx>(&body) {
        Ok(tx) => tx,
        Err(e) => return bad(format!("not an OwnerTx: {e}")),
    };
    let a = match auth(&app, tx.account, 0, None).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    let Some(owner) = a.owner else {
        return bad("unknown account");
    };
    if a.owner_domain == [0; 32] {
        return bad("owner transactions are not enabled on this exchange");
    }
    let check = tx.clone();
    let domain = a.owner_domain;
    let ok = verify(&app, move || {
        nd_engine::owner::recover(&nd_engine::owner::digest(&domain, &check), &check.sig) == Some(owner)
    })
    .await;
    match ok {
        Ok(true) => match account_refusal(&app, tx.account, true) {
            Some(refused) => refused,
            None => entry(&app, EntryBody::Owner(tx)).await,
        },
        Ok(false) => bad("bad owner signature"),
        Err(resp) => resp,
    }
}

async fn cosign(
    State(app): State<App>,
    conn: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    body: Bytes,
) -> Response {
    let Some(ip) = peer(&conn).map(|a| a.ip()).filter(|ip| ip.is_loopback()) else {
        return forbidden("only accepted from localhost");
    };
    let Some(c) = app.cosigner.clone() else {
        return (StatusCode::NOT_FOUND, "no co-signer").into_response();
    };
    match c.cosign(&body, ip, crate::core::unix_ms()) {
        Ok(fe) => axum::Json(json!({ "key": hex::encode(fe.key), "sig": hex::encode(fe.sig) })).into_response(),
        Err(e @ crate::cosign::Refusal::Limited(_)) => (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => bad(e),
    }
}

#[cfg(feature = "dev")]
mod dev {
    use super::*;
    use axum::http::HeaderMap;

    pub(super) fn routes(r: Router<App>) -> Router<App> {
        r.route("/v1/dev/account", post(account))
            .route("/v1/dev/credit", post(credit))
            .route("/v1/dev/withdraw", post(withdraw))
    }

    fn field<T: serde::de::DeserializeOwned>(v: &Value, name: &str) -> Result<T, String> {
        serde_json::from_value(v.get(name).cloned().ok_or(format!("missing {name}"))?)
            .map_err(|e| format!("{name}: {e}"))
    }

    fn guard(
        app: &App,
        conn: &Option<axum::Extension<ConnectInfo<SocketAddr>>>,
        headers: &HeaderMap,
    ) -> Option<Response> {
        let Some(token) = &app.dev_token else {
            return Some((StatusCode::NOT_FOUND, "no dev routes").into_response());
        };
        crate::devtoken::check(token, peer(conn), headers).err().map(forbidden)
    }

    pub(super) async fn account(
        State(app): State<App>,
        conn: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
        headers: HeaderMap,
        axum::Json(v): axum::Json<Value>,
    ) -> Response {
        if let Some(resp) = guard(&app, &conn, &headers) {
            return resp;
        }
        let key: Result<PubKey, String> = field::<String>(&v, "pubkey")
            .and_then(|h| hex::decode(h).map_err(|e| e.to_string()))
            .and_then(|b| b.try_into().map_err(|_| "pubkey must be 32 bytes".to_string()));
        match key {
            Ok(key) => {
                let owner = v
                    .get("owner")
                    .and_then(|o| o.as_str())
                    .and_then(|h| hex::decode(h).ok())
                    .and_then(|b| b.try_into().ok())
                    .unwrap_or([0; 20]);
                entry(&app, EntryBody::Dev(DevAction::CreateAccount { owner, key })).await
            }
            Err(e) => bad(e),
        }
    }

    pub(super) async fn credit(
        State(app): State<App>,
        conn: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
        headers: HeaderMap,
        axum::Json(v): axum::Json<Value>,
    ) -> Response {
        if let Some(resp) = guard(&app, &conn, &headers) {
            return resp;
        }
        match (field(&v, "account"), field(&v, "amount")) {
            (Ok(account), Ok(amount)) => entry(&app, EntryBody::Dev(DevAction::Credit { account, amount })).await,
            (Err(e), _) | (_, Err(e)) => bad(e),
        }
    }

    pub(super) async fn withdraw(
        State(app): State<App>,
        conn: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
        headers: HeaderMap,
        axum::Json(v): axum::Json<Value>,
    ) -> Response {
        if let Some(resp) = guard(&app, &conn, &headers) {
            return resp;
        }
        match (field(&v, "account"), field(&v, "amount")) {
            (Ok(account), Ok(amount)) => entry(&app, EntryBody::Dev(DevAction::Withdraw { account, amount })).await,
            (Err(e), _) | (_, Err(e)) => bad(e),
        }
    }
}

#[derive(serde::Deserialize)]
struct StreamQuery {
    account: Option<AccountId>,
}

#[derive(Debug, Default)]
pub struct Streams(Mutex<(usize, HashMap<std::net::IpAddr, usize>)>);

struct StreamSlot(Arc<Streams>, Option<std::net::IpAddr>);

impl Streams {
    fn open(self: &Arc<Self>, peer: Option<SocketAddr>) -> Result<StreamSlot, &'static str> {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let local = peer.is_none_or(|p| p.ip().is_loopback());
        if g.0 >= MAX_STREAMS + if local { LOCAL_STREAMS } else { 0 } {
            return Err("too many open streams");
        }
        let client = peer.filter(|_| !local).map(|p| crate::cosign::client_key(p.ip()));
        if let Some(c) = client {
            let n = g.1.entry(c).or_insert(0);
            if *n >= MAX_STREAMS_PER_CLIENT {
                return Err("too many open streams from this client");
            }
            *n += 1;
        }
        g.0 += 1;
        Ok(StreamSlot(self.clone(), client))
    }
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut g = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        g.0 = g.0.saturating_sub(1);
        if let Some(c) = self.1
            && let Some(n) = g.1.get_mut(&c)
        {
            *n -= 1;
            if *n == 0 {
                g.1.remove(&c);
            }
        }
    }
}

async fn stream(
    State(app): State<App>,
    conn: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    Query(q): Query<StreamQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let slot = match app.streams.open(peer(&conn)) {
        Ok(slot) => slot,
        Err(e) => return unavailable(e),
    };
    ws.max_message_size(64 * 1024).on_upgrade(move |socket| async move {
        let _slot = slot;
        run_stream(app, q.account, socket).await
    })
}

async fn run_stream(app: App, account: Option<AccountId>, mut socket: WebSocket) {
    let mut events = app.events.subscribe();
    let mut every = tokio::time::interval(std::time::Duration::from_millis(200));
    let mut last: Option<Arc<crate::core::SnapshotData>> = None;
    loop {
        let msg = tokio::select! {
            ev = events.recv() => match ev {
                Ok(p) if p.public || (p.owner.is_some() && p.owner == account) => p.text,
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(n)) => axum::extract::ws::Utf8Bytes::from(json!({ "type": "Lagged", "missed": n }).to_string()),
                Err(_) => return,
            },
            _ = every.tick() => {
                let snap = Arc::clone(&app.snapshot.borrow());
                if last.as_ref().is_some_and(|l| Arc::ptr_eq(l, &snap)) {
                    continue;
                }
                let frame = snap.ws_frame();
                last = Some(snap);
                frame
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,

                Some(Ok(_)) => continue,
            },
        };
        if socket.send(Message::Text(msg)).await.is_err() {
            return;
        }
    }
}

#[derive(serde::Deserialize)]
struct Range {
    from: Option<u64>,
    max: Option<u64>,
}

fn borsh_response<T: borsh::BorshSerialize>(v: &T) -> Response {
    match borsh::to_vec(v) {
        Ok(b) => ([(axum::http::header::CONTENT_TYPE, "application/octet-stream")], b).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

fn lock_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        axum::Json(json!({ "error": "lock" })),
    )
        .into_response()
}

fn borsh_vec(items: &[Bytes]) -> Response {
    let mut out = Vec::with_capacity(4 + items.iter().map(Bytes::len).sum::<usize>());
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    for b in items {
        out.extend_from_slice(b);
    }
    ([(axum::http::header::CONTENT_TYPE, "application/octet-stream")], out).into_response()
}

async fn read_disk<T: Send + 'static>(
    app: &App,
    read: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, Response> {
    let _permit = app
        .admission
        .disk
        .acquire()
        .await
        .map_err(|_| unavailable("shutting down"))?;
    match tokio::task::spawn_blocking(read).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({ "error": format!("reading the log: {e}") })),
        )
            .into_response()),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({ "error": e.to_string() })),
        )
            .into_response()),
    }
}

async fn repl_genesis(State(app): State<App>) -> Response {
    let Ok(r) = app.replication.read() else {
        return lock_error();
    };
    let mut out = r.genesis.clone();
    out.extend_from_slice(&r.operator);
    drop(r);
    ([(axum::http::header::CONTENT_TYPE, "application/octet-stream")], out).into_response()
}

async fn repl_entries(State(app): State<App>, Query(q): Query<Range>) -> Response {
    let from = q.from.unwrap_or(1).max(1);
    let max = q.max.unwrap_or(5_000).min(50_000) as usize;
    let span = match app.replication.read() {
        Ok(r) => r.entries(from, max),
        Err(_) => return lock_error(),
    };
    let items = match span {
        Span::Memory(v) => v,
        disk => match read_disk(&app, move || disk.load()).await {
            Ok(v) => v,
            Err(resp) => return resp,
        },
    };
    borsh_vec(&items)
}

async fn repl_headers(State(app): State<App>, Query(q): Query<Range>) -> Response {
    let from = q.from.unwrap_or(0);
    let max = q.max.unwrap_or(5_000).min(50_000) as usize;
    let span = match app.replication.read() {
        Ok(r) => r.headers(from, max),
        Err(_) => return lock_error(),
    };
    let headers = match span {
        Span::Memory(v) => v,
        disk => match read_disk(&app, move || disk.load()).await {
            Ok(v) => v,
            Err(resp) => return resp,
        },
    };
    borsh_response(&headers)
}

async fn repl_checkpoint(State(app): State<App>) -> Response {
    let checkpoint = match app.replication.read() {
        Ok(r) => r.checkpoint.clone(),
        Err(_) => return lock_error(),
    };
    borsh_response(&checkpoint)
}

fn fmt_path(path: &[nd_zk::smt::Siblings]) -> Vec<[String; 3]> {
    path.iter()
        .map(|s| {
            [
                nd_settle::solidity::fr(&s[0]),
                nd_settle::solidity::fr(&s[1]),
                nd_settle::solidity::fr(&s[2]),
            ]
        })
        .collect()
}

fn desert_advance(
    streaming: bool,
    slot: &mut Option<DesertCache>,
    replication: &Replication,
    target: Seq,
    budget: usize,
) -> Result<bool, String> {
    if slot.as_ref().is_some_and(|c| c.seq > target) {
        *slot = None;
    }
    if slot.is_none() {
        let bytes = replication.read().map_err(|_| "lock".to_string())?.genesis.clone();
        let genesis: nd_engine::records::Genesis = borsh::from_slice(&bytes).map_err(|e| e.to_string())?;
        *slot = Some(DesertCache {
            seq: 0,
            engine: nd_engine::Engine::genesis(&genesis, nd_engine::VerifyAll),
            model: if streaming {
                nd_settle::model::Settlement::stream_genesis(&genesis)
            } else {
                nd_settle::model::Settlement::genesis(&genesis)
            },
        });
    }
    let c = slot.as_mut().expect("set above");
    let mut done = 0usize;
    while c.seq < target && done < budget {
        let want = ((target - c.seq) as usize).min(budget - done).min(5_000);
        let span = replication
            .read()
            .map_err(|_| "lock".to_string())?
            .entries(c.seq + 1, want);
        let chunk = span.load().map_err(|e| format!("reading the log: {e}"))?;
        if chunk.is_empty() {
            return Err(format!("the log ends before entry {target}"));
        }
        for bytes in chunk {
            let e: IngestEntry = borsh::from_slice(&bytes).map_err(|e| e.to_string())?;
            let mut events = Vec::new();
            if let Err(err) = c.engine.apply(&e, &mut events) {
                let msg = format!("replay {}: {err}", e.seq);
                *slot = None;
                return Err(msg);
            }
            let _ = c.model.ingest(&e, &events);
            c.seq = e.seq;
            done += 1;
        }
    }
    Ok(c.seq == target)
}

async fn desert_proof(State(app): State<App>, Path(account): Path<AccountId>) -> Response {
    let slot = match tokio::time::timeout(Duration::from_secs(20), app.desert.clone().lock_owned()).await {
        Ok(slot) => slot,
        Err(_) => return unavailable("another desert proof is being built; retry shortly"),
    };
    if account >= 1 << nd_settle::ACCOUNT_BITS {
        return unavailable("account outside settlement tree");
    }
    let streaming = app.l1.as_ref().is_some_and(|l| l.streaming);
    let last = app.proven.lock().ok().and_then(|p| p.recent(1).pop());
    let proven_seq = last.as_ref().map_or(0, |b| b.last_seq);
    let commitment = last.and_then(|b| b.new_root);
    let target_seq = if proven_seq > 0 || streaming {
        proven_seq
    } else {
        match app.replication.read() {
            Ok(r) => r.last_seq(),
            Err(_) => return unavailable("lock"),
        }
    };
    let replication = app.replication.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<Option<Value>, String> {
        let mut slot = slot;
        let advanced = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            desert_advance(streaming, &mut slot, &replication, target_seq, DESERT_STEP)
        }));
        let reached = match advanced {
            Ok(Ok(reached)) => reached,
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                *slot = None;
                return Err("the settlement model could not replay the log".into());
            }
        };
        if !reached {
            return Ok(None);
        }
        let c = slot.as_mut().expect("advanced");
        let mut view = nd_settle::model::ExitView::new(&c.model, account as u64);
        if let Some(expected) = commitment {
            let matches = |v: &nd_settle::model::ExitView| {
                hex::encode(nd_settle::solidity::fr_bytes(&v.root()))
                    .eq_ignore_ascii_case(expected.trim_start_matches("0x"))
            };
            if !matches(&view) {
                let more = replication
                    .read()
                    .map_err(|_| "lock".to_string())?
                    .entries(target_seq + 1, 1);
                let bytes = more
                    .load()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .next()
                    .ok_or("proven root is ahead of the log")?;
                let e: IngestEntry = borsh::from_slice(&bytes).map_err(|e| e.to_string())?;
                let mut events = vec![];
                c.engine.apply(&e, &mut events).map_err(|e| e.to_string())?;
                let ops = c.model.ingest(&e, &events);
                c.seq = e.seq;
                for w in &ops {
                    view.apply(w);
                    if matches(&view) {
                        break;
                    }
                }
                if !matches(&view) {
                    return Err("settlement root differs from the proof report".into());
                }
            }
        }
        let root = view.root();
        let Some((acc, acc_path, positions)) = view.proof() else {
            return Err(format!("account {account} not found at seq {target_seq}"));
        };
        let pos_json: Vec<Value> = positions
            .into_iter()
            .map(|(m, sz, p_path, mk, m_path)| {
                json!({
                    "market": m,
                    "size": sz.to_string(),
                    "position_path": fmt_path(&p_path),
                    "market_qptl": mk.qptl,
                    "market_ladder_table_hash":view.ladder_hash(m).map(|v|nd_settle::solidity::fr(&v)),
                    "market_index": mk.index,
                    "market_mark": mk.mark,
                    "market_clamp_bps": mk.clamp_bps,
                    "market_mark_time": mk.mark_time,
                    "market_path": fmt_path(&m_path),
                })
            })
            .collect();
        Ok(Some(json!({
            "account": account,
            "seq": target_seq,
            "tree": if streaming {"keccak256"}else{"poseidon"},
            "root": nd_settle::solidity::fr(&root),
            "cash": acc.collateral.to_string(),
            "owner": format!("0x{}", hex::encode(&nd_settle::solidity::fr_bytes(&acc.owner)[12..])),
            "open_positions": acc.open,
            "account_path": fmt_path(&acc_path),
            "positions": pos_json,
        })))
    })
    .await;
    match res {
        Ok(Ok(Some(v))) => axum::Json(v).into_response(),
        Ok(Ok(None)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({ "error": "replaying the log up to the proven state; retry", "target_seq": target_seq })),
        )
            .into_response(),
        Ok(Err(e)) => (StatusCode::NOT_FOUND, axum::Json(json!({ "error": e }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::proof_snapshot;

    #[test]
    fn mining_cannot_mix_a_new_count_with_an_old_root() {
        let mut tips = ["0xb5", "0xb6"].into_iter();
        let mut reads = [(165, "root164"), (164, "root164")].into_iter();
        let snapshot = proof_snapshot(
            || Ok(tips.next().unwrap().into()),
            |block| {
                assert_eq!(block, "0xb5");
                Ok(reads.next().unwrap())
            },
        )
        .unwrap();
        assert_eq!(snapshot, (164, "root164"));
        let mut reads = 0;
        assert_eq!(
            proof_snapshot(
                || Ok("0xb5".into()),
                |_| {
                    reads += 1;
                    Ok(reads)
                }
            ),
            Ok(1)
        );
    }

    #[test]
    fn missing_historical_state_fails_closed() {
        let mut tips = ["0xb5", "0xb6"].into_iter();
        let mut reads = [Ok(165), Err("unavailable".to_owned())].into_iter();
        let snapshot = proof_snapshot(|| Ok(tips.next().unwrap().into()), |_| reads.next().unwrap());
        assert_eq!(snapshot, Err("unavailable".to_owned()));
    }
}
