use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use nd_types::*;
use serde_json::{Value, json};
use tungstenite::Message;

use crate::core::unix_ms;
use crate::setup::{MARKETS, Signer};

const MIN_GAP: Duration = Duration::from_millis(20);
const KEEPALIVE: Duration = Duration::from_millis(100);
const POLL: Duration = Duration::from_millis(250);
const REFRESH: Duration = Duration::from_millis(1_000);
const SILENCE: Duration = Duration::from_secs(5);
const HL_PING: Duration = Duration::from_secs(20);
const REPORT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Binance,
    Hyperliquid,
    Lighter,
}

pub const SOURCES: [Source; 3] = [Source::Binance, Source::Hyperliquid, Source::Lighter];

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Binance => "binance",
            Source::Hyperliquid => "hyperliquid",
            Source::Lighter => "lighter",
        }
    }

    fn poll_interval(self) -> Duration {
        match self {
            Source::Lighter => Duration::from_millis(1_000),
            _ => POLL,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    fn stream(self) -> Option<(String, Vec<String>)> {
        match self {
            Source::Binance => {
                let streams: Vec<String> = MARKETS
                    .iter()
                    .filter_map(|l| l.binance)
                    .map(|s| format!("{}@bookTicker", s.to_lowercase()))
                    .collect();
                Some((
                    format!("wss://fstream.binance.com/stream?streams={}", streams.join("/")),
                    Vec::new(),
                ))
            }
            Source::Hyperliquid => {
                let mut subs =
                    vec![json!({ "method": "subscribe", "subscription": { "type": "allMids" } }).to_string()];
                for dex in hl_dexes() {
                    subs.push(
                        json!({ "method": "subscribe", "subscription": { "type": "allMids", "dex": dex } }).to_string(),
                    );
                }
                subs.extend(MARKETS.iter().filter_map(|l| l.hyperliquid).map(|c| {
                    json!({ "method": "subscribe", "subscription": { "type": "bbo", "coin": c } }).to_string()
                }));
                Some(("wss://api.hyperliquid.xyz/ws".into(), subs))
            }
            Source::Lighter => None,
        }
    }
}

fn hl_dexes() -> Vec<&'static str> {
    let mut d: Vec<&'static str> = MARKETS
        .iter()
        .filter_map(|l| l.hyperliquid?.split_once(':').map(|x| x.0))
        .collect();
    d.sort_unstable();
    d.dedup();
    d
}

fn market_of(source: Source, symbol: &str) -> Option<MarketId> {
    MARKETS
        .iter()
        .find(|l| match source {
            Source::Binance => l.binance == Some(symbol),
            Source::Hyperliquid => l.hyperliquid == Some(symbol),
            Source::Lighter => l.lighter.is_some_and(|x| x.1 == symbol),
        })
        .map(|l| l.id)
}

#[derive(Clone, Copy, Debug)]
struct Quote {
    usd: f64,
    at: Instant,
}

#[derive(Default)]
struct Stat {
    ws: AtomicBool,
    updates: AtomicU64,
    transit: Mutex<Vec<i64>>,
}

#[derive(Default)]
struct BookInner {
    quotes: Vec<(Source, MarketId, Quote)>,
    seq: u64,
}

#[derive(Default)]
struct Shared {
    book: Mutex<BookInner>,
    news: Condvar,
    stats: [Stat; 3],
}

type Feeds = Arc<Shared>;

fn store(feeds: &Feeds, source: Source, market: MarketId, usd: f64, exchange_ms: Option<u64>) -> bool {
    if !(usd.is_finite() && usd > 0.0) {
        return false;
    }

    let transit = exchange_ms.map_or(0, |t| unix_ms().abs_diff(t));
    let q = Quote {
        usd,
        at: Instant::now() - Duration::from_millis(transit.min(86_400_000)),
    };
    {
        let mut b = feeds.book.lock().expect("feed lock");
        match b.quotes.iter_mut().find(|(s, m, _)| *s == source && *m == market) {
            Some(x) => x.2 = q,
            None => b.quotes.push((source, market, q)),
        }
        b.seq += 1;
    }
    feeds.news.notify_one();
    let st = &feeds.stats[source.index()];
    st.updates.fetch_add(1, Ordering::Relaxed);
    if let Some(t) = exchange_ms {
        st.transit.lock().expect("stat lock").push(unix_ms() as i64 - t as i64);
    }
    true
}

pub(crate) fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

pub(crate) fn http_agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(timeout).build()
}

fn throttled(e: &ureq::Error) -> bool {
    matches!(e, ureq::Error::Status(403 | 405 | 418 | 429, _))
}

fn fetch(agent: &ureq::Agent, source: Source) -> Result<Vec<(MarketId, f64)>, (bool, String)> {
    let err = |e: ureq::Error| (throttled(&e), e.to_string());
    let bad = |e: std::io::Error| (false, e.to_string());
    match source {
        Source::Binance => {
            let v: Value = agent
                .get("https://fapi.binance.com/fapi/v1/ticker/bookTicker")
                .call()
                .map_err(err)?
                .into_json()
                .map_err(bad)?;
            let all = v.as_array().ok_or((false, "not a list".into()))?;
            Ok(all
                .iter()
                .filter_map(|t| {
                    let m = market_of(source, t["symbol"].as_str()?)?;
                    Some((m, (num(&t["bidPrice"])? + num(&t["askPrice"])?) / 2.0))
                })
                .collect())
        }
        Source::Hyperliquid => {
            let mut out = Vec::new();
            let bodies = std::iter::once(json!({ "type": "allMids" }))
                .chain(hl_dexes().into_iter().map(|d| json!({ "type": "allMids", "dex": d })));
            for body in bodies {
                let v: Value = agent
                    .post("https://api.hyperliquid.xyz/info")
                    .send_json(body)
                    .map_err(err)?
                    .into_json()
                    .map_err(bad)?;
                out.extend(MARKETS.iter().filter_map(|l| Some((l.id, num(&v[l.hyperliquid?])?))));
            }
            Ok(out)
        }
        Source::Lighter => {
            let v: Value = agent
                .get("https://mainnet.zklighter.elliot.ai/api/v1/orderBookDetails")
                .call()
                .map_err(err)?
                .into_json()
                .map_err(bad)?;
            let all = v["order_book_details"]
                .as_array()
                .ok_or((false, "no order_book_details".into()))?;
            Ok(MARKETS
                .iter()
                .filter_map(|l| {
                    let (id, symbol) = l.lighter?;
                    let t = all.iter().find(|x| {
                        x["market_id"].as_u64() == Some(id as u64) && x["symbol"] == symbol && x["status"] == "active"
                    })?;
                    Some((l.id, num(&t["mark_price"])?))
                })
                .collect())
        }
    }
}

fn poll(source: Source, feeds: &Feeds, agent: &ureq::Agent, how_long: Option<Duration>, failures: &mut u32) {
    let start = Instant::now();
    loop {
        let t = Instant::now();
        let mut pause = source.poll_interval();
        match fetch(agent, source) {
            Ok(quotes) => {
                *failures = 0;
                for (m, usd) in quotes {
                    store(feeds, source, m, usd, None);
                }
            }
            Err((throttle, e)) => {
                *failures += 1;
                if throttle {
                    pause = Duration::from_secs(5 * u64::from((*failures).min(12)));
                }
                if *failures <= 3 || (*failures).is_multiple_of(100) {
                    eprintln!(
                        "oracle: {} REST unavailable ({failures} in a row){}: {e}",
                        source.name(),
                        if throttle { ", backing off" } else { "" }
                    );
                }
            }
        }
        if how_long.is_some_and(|d| start.elapsed() >= d) {
            return;
        }
        std::thread::sleep(pause.saturating_sub(t.elapsed()));
    }
}

fn on_message(source: Source, feeds: &Feeds, text: &str) -> usize {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return 0;
    };
    match source {
        Source::Binance => {
            let d = &v["data"];
            let Some(m) = d["s"].as_str().and_then(|s| market_of(source, s)) else {
                return 0;
            };
            match (num(&d["b"]), num(&d["a"])) {
                (Some(b), Some(a)) => store(feeds, source, m, (b + a) / 2.0, d["E"].as_u64()) as usize,
                _ => 0,
            }
        }
        Source::Hyperliquid => match v["channel"].as_str() {
            Some("bbo") => {
                let d = &v["data"];
                let Some(m) = d["coin"].as_str().and_then(|c| market_of(source, c)) else {
                    return 0;
                };
                match (num(&d["bbo"][0]["px"]), num(&d["bbo"][1]["px"])) {
                    (Some(b), Some(a)) => store(feeds, source, m, (b + a) / 2.0, d["time"].as_u64()) as usize,
                    _ => 0,
                }
            }
            Some("allMids") => {
                let mids = &v["data"]["mids"];
                MARKETS
                    .iter()
                    .filter(|l| {
                        l.hyperliquid
                            .and_then(|c| num(&mids[c]))
                            .is_some_and(|p| store(feeds, source, l.id, p, None))
                    })
                    .count()
            }
            _ => 0,
        },
        Source::Lighter => 0,
    }
}

fn session(source: Source, feeds: &Feeds, url: &str, subs: &[String]) -> (bool, String) {
    let st = &feeds.stats[source.index()];
    let fail = |got: bool, e: String| (got, e);
    let host = url
        .trim_start_matches("wss://")
        .split(['/', '?'])
        .next()
        .unwrap_or_default();
    let addr = match (host, 443).to_socket_addrs().map(|mut a| a.next()) {
        Ok(Some(a)) => a,
        Ok(None) => return fail(false, format!("{host}: no address")),
        Err(e) => return fail(false, format!("{host}: {e}")),
    };
    let tcp = match TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
        Ok(t) => t,
        Err(e) => return fail(false, format!("connect: {e}")),
    };
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(5)));
    let ctl = match tcp.try_clone() {
        Ok(c) => c,
        Err(e) => return fail(false, e.to_string()),
    };
    let mut ws = match tungstenite::client_tls(url, tcp) {
        Ok((ws, _)) => ws,
        Err(e) => return fail(false, format!("handshake: {e}")),
    };
    let _ = ctl.set_read_timeout(Some(Duration::from_millis(500)));
    for s in subs {
        if let Err(e) = ws.send(Message::text(s.clone())) {
            return fail(false, format!("subscribe: {e}"));
        }
    }
    let (mut got, mut last_data, mut last_ping) = (false, Instant::now(), Instant::now());
    let end = loop {
        match ws.read() {
            Ok(Message::Text(t)) => {
                if on_message(source, feeds, t.as_str()) > 0 {
                    last_data = Instant::now();
                    if !got {
                        got = true;
                        st.ws.store(true, Ordering::Relaxed);
                        eprintln!("oracle: {} stream up ({url})", source.name());
                    }
                }
            }
            Ok(Message::Close(c)) => break format!("closed by server: {c:?}"),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => break e.to_string(),
        }
        if last_data.elapsed() > SILENCE {
            break format!("no prices for {} s", SILENCE.as_secs());
        }
        if source == Source::Hyperliquid && last_ping.elapsed() > HL_PING {
            last_ping = Instant::now();
            if let Err(e) = ws.send(Message::text(json!({ "method": "ping" }).to_string())) {
                break format!("ping: {e}");
            }
        }
    };
    st.ws.store(false, Ordering::Relaxed);
    let _ = ws.close(None);
    (got, end)
}

fn feed(source: Source, feeds: Feeds) {
    let agent = http_agent(Duration::from_secs(5));
    let mut rest_failures = 0u32;
    let Some((url, subs)) = source.stream() else {
        eprintln!(
            "oracle: {} on REST, every {} ms",
            source.name(),
            source.poll_interval().as_millis()
        );
        return poll(source, &feeds, &agent, None, &mut rest_failures);
    };
    {
        let feeds = feeds.clone();
        std::thread::Builder::new()
            .name(format!("feed-{}-refresh", source.name()))
            .spawn(move || {
                let agent = http_agent(Duration::from_secs(5));
                loop {
                    if let Ok(quotes) = fetch(&agent, source) {
                        for (m, usd) in quotes {
                            store(&feeds, source, m, usd, None);
                        }
                    }
                    std::thread::sleep(REFRESH);
                }
            })
            .expect("spawn refresh");
    }
    let mut backoff = Duration::from_millis(500);
    let mut ws_failures = 0u32;
    loop {
        let (healthy, why) = session(source, &feeds, &url, &subs);
        if healthy {
            ws_failures = 0;
            backoff = Duration::from_millis(500);
        }
        ws_failures += 1;
        if ws_failures <= 3 || ws_failures.is_multiple_of(20) {
            eprintln!(
                "oracle: {} stream down ({why}); REST for {} ms, then reconnect",
                source.name(),
                backoff.as_millis()
            );
        }
        poll(source, &feeds, &agent, Some(backoff), &mut rest_failures);
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

#[derive(Clone, Debug)]
pub struct Blend {
    pub weights: [f64; 3],
    pub max_age: Duration,
    pub max_dev_bps: f64,
}

impl Default for Blend {
    fn default() -> Self {
        Self {
            weights: [0.5, 0.3, 0.2],
            max_age: Duration::from_secs(2),
            max_dev_bps: 50.0,
        }
    }
}

fn blend(cfg: &Blend, quotes: &[(Source, Quote)]) -> (Option<f64>, Vec<Value>) {
    let fresh: Vec<(Source, f64)> = quotes
        .iter()
        .filter(|(_, q)| q.at.elapsed() <= cfg.max_age)
        .map(|(s, q)| (*s, q.usd))
        .collect();
    let mut sorted: Vec<f64> = fresh.iter().map(|x| x.1).collect();
    sorted.sort_by(f64::total_cmp);
    let median = match sorted.len() {
        0 => None,
        n if n % 2 == 1 => Some(sorted[n / 2]),
        n => Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2.0),
    };
    let mut used = Vec::new();
    let mut breakdown = Vec::new();
    for (s, q) in quotes {
        let fresh_q = q.at.elapsed() <= cfg.max_age;
        let dev = median.map(|m| (q.usd - m).abs() / m * 10_000.0);
        let ok = fresh_q && dev.is_some_and(|d| d <= cfg.max_dev_bps);
        let w = cfg.weights[SOURCES.iter().position(|x| x == s).unwrap_or(0)];
        if ok && w > 0.0 {
            used.push((w, q.usd));
        }
        breakdown.push(json!({
            "source": s.name(), "usd": q.usd, "age_ms": q.at.elapsed().as_millis() as u64,
            "weight": w, "used": ok && w > 0.0, "deviation_bps": dev,
        }));
    }
    let total: f64 = used.iter().map(|x| x.0).sum();
    let price = (total > 0.0).then(|| used.iter().map(|(w, p)| w * p).sum::<f64>() / total);
    (price, breakdown)
}

fn median(v: &mut [f64]) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => None,
        n if n % 2 == 1 => Some(v[n / 2]),
        n => Some((v[n / 2 - 1] + v[n / 2]) / 2.0),
    }
}

struct Meter {
    rate_at: Instant,
    rate_counts: [u64; 3],
    rates: [f64; 3],
    report_at: Instant,
    report_counts: [u64; 3],
    publishes: u64,
    ages: [Vec<f64>; 3],
}

impl Meter {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            rate_at: now,
            rate_counts: [0; 3],
            rates: [0.0; 3],
            report_at: now,
            report_counts: [0; 3],
            publishes: 0,
            ages: Default::default(),
        }
    }

    fn tick(&mut self, feeds: &Feeds) {
        let dt = self.rate_at.elapsed();
        if dt >= Duration::from_secs(1) {
            for (i, st) in feeds.stats.iter().enumerate() {
                let n = st.updates.load(Ordering::Relaxed);
                self.rates[i] = (n - self.rate_counts[i]) as f64 / dt.as_secs_f64();
                self.rate_counts[i] = n;
            }
            self.rate_at = Instant::now();
        }
        let dt = self.report_at.elapsed();
        if dt < REPORT {
            return;
        }
        let secs = dt.as_secs_f64();
        eprintln!(
            "oracle: last {:.0} s: {:.1} publishes/s",
            secs,
            self.publishes as f64 / secs
        );
        for s in SOURCES {
            let (i, st) = (s.index(), &feeds.stats[s.index()]);
            let n = st.updates.load(Ordering::Relaxed);
            let mut transit: Vec<f64> = std::mem::take(&mut *st.transit.lock().expect("stat lock"))
                .into_iter()
                .map(|x| x as f64)
                .collect();
            let fmt = |x: Option<f64>| x.map_or("-".to_string(), |v| format!("{v:.0} ms"));
            eprintln!(
                "oracle:   {:<11} {:<4} {:>6.1} updates/s  median quote age at publish {}  exchange->here {} (incl. clock skew)",
                s.name(),
                if st.ws.load(Ordering::Relaxed) { "ws" } else { "rest" },
                (n - self.report_counts[i]) as f64 / secs,
                fmt(median(&mut self.ages[i])),
                fmt(median(&mut transit)),
            );
            self.report_counts[i] = n;
            self.ages[i].clear();
        }
        self.publishes = 0;
        self.report_at = Instant::now();
    }
}

pub fn run(
    key: &dyn Signer,
    cfg: Blend,
    status: Arc<RwLock<Value>>,
    mut publish: impl FnMut(SignedPriceBatch) -> bool,
) {
    let feeds: Feeds = Arc::new(Shared::default());
    for s in SOURCES {
        let f = feeds.clone();
        std::thread::Builder::new()
            .name(format!("feed-{}", s.name()))
            .spawn(move || feed(s, f))
            .expect("spawn feed");
    }
    let mut last_ts = 0;
    let mut seen = 0u64;
    let mut last_pub = Instant::now();
    let mut last_ticks: Vec<Option<Price>> = Vec::new();
    let mut meter = Meter::new();
    loop {
        {
            let wait = KEEPALIVE.saturating_sub(last_pub.elapsed());
            let b = feeds.book.lock().expect("feed lock");
            drop(
                feeds
                    .news
                    .wait_timeout_while(b, wait, |b| b.seq == seen)
                    .expect("feed lock"),
            );
        }
        std::thread::sleep(MIN_GAP.saturating_sub(last_pub.elapsed()));
        let snapshot = {
            let b = feeds.book.lock().expect("feed lock");
            seen = b.seq;
            b.quotes.clone()
        };
        meter.tick(&feeds);

        let mut prices = Vec::new();
        let mut report = Vec::new();
        let mut ticks_now = Vec::new();
        for &crate::setup::Listing {
            id: market,
            symbol,
            tick_usd,
            ..
        } in MARKETS
        {
            let quotes: Vec<(Source, Quote)> = snapshot.iter().filter(|x| x.1 == market).map(|x| (x.0, x.2)).collect();
            let (usd, breakdown) = blend(&cfg, &quotes);
            let ticks = usd.map(|p| (p / tick_usd).round() as Price).filter(|&t| t > 0);
            ticks_now.push(ticks);
            if let Some(t) = ticks {
                prices.push(OraclePrice { market, price: t });
            }
            report.push((market, symbol, usd, ticks, breakdown));
        }
        let keepalive = last_pub.elapsed() >= KEEPALIVE;
        if ticks_now == last_ticks && !keepalive {
            continue;
        }
        last_pub = Instant::now();
        last_ticks = ticks_now;

        let feed_info = |s: &str| {
            let i = SOURCES.iter().position(|x| x.name() == s).unwrap_or(0);
            (
                if feeds.stats[i].ws.load(Ordering::Relaxed) {
                    "ws"
                } else {
                    "rest"
                },
                (meter.rates[i] * 10.0).round() / 10.0,
            )
        };
        let markets: Vec<Value> = report
            .into_iter()
            .map(|(market, symbol, usd, ticks, mut breakdown)| {
                for b in &mut breakdown {
                    let (transport, rate) = feed_info(b["source"].as_str().unwrap_or_default());
                    b["transport"] = json!(transport);
                    b["updates_per_s"] = json!(rate);
                }
                let usable=breakdown.iter().filter(|b|b["used"]==true).count();
                json!({ "market": market, "symbol": symbol, "usd": usd, "ticks": ticks, "usable_sources":usable, "sources": breakdown })
            })
            .collect();
        let sources: Vec<Value> = SOURCES
            .iter()
            .map(|s| {
                let (transport, rate) = feed_info(s.name());
                json!({ "source": s.name(), "transport": transport, "updates_per_s": rate })
            })
            .collect();
        if let Ok(mut s) = status.write() {
            *s = json!({ "mode": "live", "observed_at":unix_ms(),"weights": cfg.weights, "max_dev_bps": cfg.max_dev_bps, "feeds": sources, "markets": markets });
        }
        if prices.is_empty() {
            continue;
        }
        for (s, _, q) in &snapshot {
            let age = q.at.elapsed();
            if age <= cfg.max_age {
                meter.ages[s.index()].push(age.as_secs_f64() * 1000.0);
            }
        }
        meter.publishes += 1;
        let ts = unix_ms().max(last_ts + 1);
        last_ts = ts;
        let batch = PriceBatch {
            timestamp_ms: ts,
            prices,
        };
        let sig = key.sign(nd_zk::txhash::price_batch_hash(&batch));
        if !publish(SignedPriceBatch { batch, sig }) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outliers_and_stale_quotes_are_left_out_and_weights_renormalise() {
        let cfg = Blend::default();
        let now = Instant::now();
        let q = |usd| Quote { usd, at: now };
        let (p, b) = blend(
            &cfg,
            &[
                (Source::Binance, q(100.0)),
                (Source::Hyperliquid, q(100.08)),
                (Source::Lighter, q(102.0)),
            ],
        );
        let expect = (0.5 * 100.0 + 0.3 * 100.08) / 0.8;
        assert!((p.unwrap() - expect).abs() < 1e-9);
        assert_eq!(b.iter().filter(|x| x["used"] == true).count(), 2);
        let old = Quote {
            usd: 100.0,
            at: now - Duration::from_secs(5),
        };
        assert_eq!(blend(&cfg, &[(Source::Binance, old)]).0, None);
        assert_eq!(blend(&cfg, &[(Source::Lighter, q(70.0))]).0, Some(70.0));
    }

    #[test]
    fn delayed_venue_observations_do_not_become_fresh_on_receipt() {
        let feeds: Feeds = Arc::new(Shared::default());
        store(&feeds, Source::Binance, 1, 100., Some(unix_ms() - 6000));
        let q = feeds.book.lock().unwrap().quotes[0].2;
        assert!(blend(&Blend::default(), &[(Source::Binance, q)]).0.is_none());
    }
    #[test]
    fn stream_messages_parse_into_quotes() {
        let feeds: Feeds = Arc::new(Shared::default());
        let bn = r#"{"stream":"ethusdt@bookTicker","data":{"e":"bookTicker","u":1,"s":"ETHUSDT","ps":"ETHUSDT","b":"1686.04","B":"44.8","a":"1686.06","A":"132.4","T":1795313329752,"E":1795313329752}}"#;
        assert_eq!(on_message(Source::Binance, &feeds, bn), 1);
        let hl = r#"{"channel":"bbo","data":{"coin":"BTC","time":1795313395610,"bbo":[{"px":"60085.0","sz":"5.7","n":16},{"px":"60086.0","sz":"6.4","n":13}]}}"#;
        assert_eq!(on_message(Source::Hyperliquid, &feeds, hl), 1);
        let mids =
            r##"{"channel":"allMids","data":{"mids":{"BTC":"60072.5","ETH":"1685.95","SOL":"70.3215","#1":"0.5"}}}"##;
        assert_eq!(on_message(Source::Hyperliquid, &feeds, mids), 3);
        assert_eq!(on_message(Source::Hyperliquid, &feeds, r#"{"channel":"pong"}"#), 0);
        let gold = r#"{"stream":"xauusdt@bookTicker","data":{"e":"bookTicker","s":"XAUUSDT","b":"3633.60","a":"3633.62","E":1795313329752}}"#;
        assert_eq!(on_message(Source::Binance, &feeds, gold), 1);
        let aapl = r#"{"channel":"bbo","data":{"coin":"xyz:AAPL","time":1795313395610,"bbo":[{"px":"350.80"},{"px":"350.82"}]}}"#;
        assert_eq!(on_message(Source::Hyperliquid, &feeds, aapl), 1);
        let xyz = r#"{"channel":"allMids","data":{"dex":"xyz","mids":{"xyz:TSLA":"386.72","xyz:GOLD":"3629.35"}}}"#;
        assert_eq!(on_message(Source::Hyperliquid, &feeds, xyz), 2);
        let b = feeds.book.lock().unwrap();
        let get = |s, m| b.quotes.iter().find(|x| x.0 == s && x.1 == m).map(|x| x.2.usd);
        assert_eq!(get(Source::Binance, 2), Some(1686.05));
        assert_eq!(get(Source::Hyperliquid, 1), Some(60072.5));
        assert_eq!(get(Source::Hyperliquid, 3), Some(70.3215));
        assert!((get(Source::Binance, 21).unwrap() - 3633.61).abs() < 1e-9);
        assert!((get(Source::Hyperliquid, 11).unwrap() - 350.81).abs() < 1e-9);
        assert_eq!(get(Source::Hyperliquid, 13), Some(386.72));
        assert_eq!(b.seq, 9);
    }
}
