use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use nd_server::cosign::{self, Cosigner, Limits, Refusal};
use nd_server::devtoken;
use nd_server::setup::KeyStore;
use nd_types::{MarketId, Price};
use tower_http::services::ServeDir;

const USAGE: &str = "\
nd-frontend [options]
  --port N                 HTTP port (default 3000)
  --bind ADDR              address to listen on (default 127.0.0.1)
  --node URL               the node, for live marks and the dev token's target
                           (default http://127.0.0.1:8080)
  --web DIR                web UI directory (default web)
  --data DIR               exchange directory, for the dev token (default data/node)
  --keys DIR               key directory holding frontend.seed (default DATA/keys)
  --account-limits a,b,c,d Retail orders per account per second,minute,hour,day (default 5,60,600,3000)
  --ip-limits a,b,c,d      the same per client IP (default 5,60,600,3000)
  --max-notional-usd N     largest Retail transaction (default 250000)
  --max-lots N             largest Retail order (default 1000000)
  --trust-proxy            take the client IP from the last X-Forwarded-For entry
                           (only behind a reverse proxy that sets it; turns off
                           the dev token in pages)";

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

#[derive(Clone)]
struct Ctx {
    cosigner: Arc<Cosigner>,
    data: PathBuf,
    trust_proxy: bool,

    local_only: bool,

    node_origins: Vec<String>,
}

fn client_ip(ctx: &Ctx, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
    if ctx.trust_proxy
        && let Some(ip) = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .filter_map(|s| s.trim().parse::<IpAddr>().ok())
            .next_back()
    {
        return ip;
    }
    peer.ip()
}

async fn cosign(
    State(ctx): State<Ctx>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let ip = client_ip(&ctx, peer, &headers);
    match ctx.cosigner.cosign(&body, ip, nd_server::core::unix_ms()) {
        Ok(fe) => {
            axum::Json(serde_json::json!({ "key": hex::encode(fe.key), "sig": hex::encode(fe.sig) })).into_response()
        }
        Err(e @ Refusal::Limited(_)) => (StatusCode::TOO_MANY_REQUESTS, e.to_string()).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

async fn cosign_limits(State(ctx): State<Ctx>) -> Response {
    let l = &ctx.cosigner.limits;
    axum::Json(serde_json::json!({
        "max_notional_usd": l.max_notional_usd,
        "max_lots": l.max_lots,
        "per_account": l.per_account,
        "per_ip": l.per_ip,
    }))
    .into_response()
}

fn looks_like_html(path: &str) -> bool {
    let last = path.rsplit('/').next().unwrap_or("");
    last.is_empty() || last.ends_with(".html") || !last.contains('.')
}

async fn dev_token_pages(State(ctx): State<Ctx>, mut req: Request, next: Next) -> Response {
    let local = ctx.local_only && !ctx.trust_proxy && devtoken::loopback_host(req.headers());
    let token = (local && looks_like_html(req.uri().path()))
        .then(|| devtoken::read(&ctx.data))
        .flatten();
    let Some(token) = token else {
        return next.run(req).await;
    };

    req.headers_mut().remove(header::IF_MODIFIED_SINCE);
    req.headers_mut().remove(header::IF_NONE_MATCH);
    let resp = next.run(req).await;
    let html = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if resp.status() != StatusCode::OK || !html {
        return resp;
    }
    let (mut parts, body) = resp.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 16 * 1024 * 1024).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let out = devtoken::inject_into_html(&bytes, &devtoken::inject_script(&token, &ctx.node_origins));
    for h in [header::CONTENT_LENGTH, header::ETAG, header::LAST_MODIFIED] {
        parts.headers.remove(h);
    }
    parts
        .headers
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Response::from_parts(parts, Body::from(out))
}

fn limits() -> Result<Limits, String> {
    let mut l = Limits::default();
    if let Some(s) = arg("--account-limits") {
        l.per_account = cosign::parse_limits(&s)?;
    }
    if let Some(s) = arg("--ip-limits") {
        l.per_ip = cosign::parse_limits(&s)?;
    }
    if let Some(s) = arg("--max-notional-usd") {
        l.max_notional_usd = s.parse().map_err(|e| format!("--max-notional-usd {s}: {e}"))?;
    }
    if let Some(s) = arg("--max-lots") {
        l.max_lots = s.parse().map_err(|e| format!("--max-lots {s}: {e}"))?;
    }
    Ok(l)
}

fn main() -> std::process::ExitCode {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return std::process::ExitCode::SUCCESS;
    }
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nd-frontend: {e}");
            std::process::ExitCode::from(2)
        }
    }
}

fn follow_marks(node: String) -> cosign::Marks {
    const STALE: Duration = Duration::from_secs(15);
    let marks: Arc<RwLock<HashMap<MarketId, (Price, Instant)>>> = Arc::default();
    let shared = marks.clone();
    std::thread::Builder::new()
        .name("marks".into())
        .spawn(move || {
            let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
            let mut warned = false;
            loop {
                let got = agent
                    .get(&format!("{node}/v1/markets"))
                    .call()
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.into_json::<serde_json::Value>().map_err(|e| e.to_string()));
                match got {
                    Ok(v) => {
                        warned = false;
                        let now = Instant::now();
                        if let (Ok(mut m), Some(list)) = (shared.write(), v["markets"].as_array()) {
                            for x in list {
                                if let (Some(id), Some(mark)) = (x["id"].as_u64(), x["mark"].as_u64())
                                    && let Ok(id) = MarketId::try_from(id)
                                {
                                    m.insert(id, (mark, now));
                                }
                            }
                        }
                    }
                    Err(e) if !warned => {
                        eprintln!("marks from {node}: {e} (Retail co-signing waits for live prices)");
                        warned = true;
                    }
                    Err(_) => {}
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("marks thread");
    Arc::new(move |m| {
        let marks = marks.read().ok()?;
        marks.get(&m).filter(|(_, at)| at.elapsed() < STALE).map(|(p, _)| *p)
    })
}

fn run() -> Result<(), String> {
    let port: u16 = arg("--port").and_then(|p| p.parse().ok()).unwrap_or(3000);
    let bind: IpAddr = match arg("--bind") {
        Some(a) => a.parse().map_err(|e| format!("--bind {a}: {e}"))?,
        None => IpAddr::from([127, 0, 0, 1]),
    };
    let node = arg("--node")
        .unwrap_or_else(|| "http://127.0.0.1:8080".into())
        .trim_end_matches('/')
        .to_string();
    let node_origin = devtoken::origin_of(&node).ok_or_else(|| format!("--node {node}: not a URL"))?;
    let web = PathBuf::from(arg("--web").unwrap_or_else(|| "web".into()));
    let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data/node".into()));

    let keys = KeyStore::new(KeyStore::dir_for(&data, arg("--keys")), false);
    let key = keys
        .secret("frontend")
        .map_err(|e| format!("{e} (start the node first, or provision the key)"))?;
    let limits = limits()?;
    println!(
        "Retail co-signer: key {}, per account {:?}, per IP {:?} orders per s/min/h/day, at most {} lots and ${} a transaction",
        hex::encode(key.pubkey()),
        limits.per_account,
        limits.per_ip,
        limits.max_lots,
        limits.max_notional_usd
    );
    let trust_proxy = std::env::args().any(|a| a == "--trust-proxy");
    let ctx = Ctx {
        cosigner: Arc::new(Cosigner::new(Arc::new(key), limits, follow_marks(node))),
        data,
        trust_proxy,
        local_only: bind.is_loopback(),
        node_origins: vec![node_origin],
    };
    if !ctx.local_only || trust_proxy {
        println!("Dev token pages off (listening beyond loopback or behind a proxy)");
    }
    let app = Router::new()
        .route("/cosign", post(cosign).get(cosign_limits))
        .fallback_service(ServeDir::new(&web))
        .layer(axum::middleware::from_fn_with_state(ctx.clone(), dev_token_pages))
        .with_state(ctx)
        .layer(tower_http::set_header::SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        ));
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let addr = SocketAddr::new(bind, port);
        let listener = tokio::net::TcpListener::bind(addr).await?;
        println!(
            "Web UI on http://{addr}  (serving {}; Retail co-signing at /cosign)",
            web.display()
        );
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
    })
    .map_err(|e| e.to_string())
}
