use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nd_mm::pool::{PoolMarket, Quote, Shape, Tuning, mmp_config, profile, shape_at};
use nd_mm::rng::Rng;
use nd_mm::ws;
use nd_sdk::{Node, SecretKey, Trader};
use nd_types::*;
use serde_json::Value;

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

use serde::Deserialize;
const STALE_MS: u64 = 2_000;
fn utc() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Deserialize, Debug)]
struct Protection {
    config: [u64; 6],
    qty: u64,
    delta: i64,
    frozen_until: Tick,
}
impl Protection {
    fn matches(&self, c: MmpConfig) -> bool {
        self.config
            == [
                c.window_ms as u64,
                c.qty_limit,
                c.fill_limit as u64,
                c.freeze_ms as u64,
                c.notional_limit,
                c.delta_limit,
            ]
    }
    fn room(&self, side: usize) -> u64 {
        let delta = if side == 0 {
            self.delta as i128
        } else {
            -(self.delta as i128)
        };
        let directional = (self.config[5] as i128 - delta).max(0) as u64;
        directional.min(self.config[1].saturating_sub(self.qty) / 2)
    }
}
#[derive(Deserialize, Debug, Default)]
struct Market {
    market: MarketId,
    class: String,
    mark: u64,
    index: u64,
    priced_at: Tick,
    stale: bool,
    session_open: bool,
    max_qty: u64,
    qptl: u64,
    positions: [i64; 4],
    orders: [[u64; 2]; 4],
    ids: [[OrderId; 3]; 4],
    remaining: [[[u64; 2]; 3]; 4],
    mmp: Option<Protection>,
}
#[derive(Deserialize, Debug)]
struct State {
    seq: Seq,
    tick: Tick,
    equity: String,
    braked: bool,
    unwind: bool,
    markets: Vec<Market>,
}
impl Market {
    fn fresh(&self, now: Tick) -> bool {
        !self.stale && self.mark > 0 && self.index > 0 && self.priced_at.abs_diff(now) < STALE_MS && self.qptl == 100
    }
    fn live(&self, i: usize) -> bool {
        self.ids[i] != [0; 3] || self.orders[i] != [0; 2]
    }
    fn net(&self) -> i64 {
        self.positions.iter().sum()
    }
    fn weight(&self) -> f64 {
        if self.class == "unknown" {
            return 0.0;
        }
        profile(self.market, &self.class).weight * if self.session_open { 1.0 } else { 0.5 }
    }

    fn sibling_risk(&self) -> u64 {
        (1..4)
            .map(|i| {
                let p = self.positions[i] as i128;
                let end = |side: usize| self.remaining[i].iter().map(|l| l[side]).sum::<u64>() + self.orders[i][side];
                (p + end(0) as i128).abs().max((p - end(1) as i128).abs()) as u64
            })
            .sum()
    }
    fn limits(&self, cap: u64, reduce: bool) -> [u64; 2] {
        let parent = self.positions[0];
        let room = cap.saturating_sub(self.sibling_risk());
        std::array::from_fn(|i| {
            let p = if i == 0 { parent } else { -parent };
            let close = p.min(0).unsigned_abs();
            let lots = if reduce {
                close
            } else {
                room.saturating_sub(p.max(0) as u64).max(close)
            };
            lots.saturating_sub(self.orders[0][i])
        })
    }
    fn exit(&self) -> Option<LadderSpec> {
        let p = self.positions[3];
        let size = p.unsigned_abs().min(self.max_qty);
        if size == 0 || self.mark < 2 {
            return None;
        }
        Some(LadderSpec {
            market: self.market,
            slot: 0,
            levels: 1,
            size,
            step: 1,
            bid_top: if p < 0 { self.mark - 1 } else { 0 },
            ask_top: if p > 0 { self.mark + 1 } else { 0 },
            rpi_bid: 0,
            rpi_ask: 0,
            rpi_size: 0,
        })
    }
}

fn budgets(markets: &[Market], base: f64) -> BTreeMap<MarketId, f64> {
    let mut out = BTreeMap::new();
    for (crypto, fraction) in [(true, 0.8f64), (false, 0.7)] {
        let group: Vec<_> = markets.iter().filter(|m| (m.class == "crypto") == crypto).collect();
        let scale = fraction / group.iter().map(|m| m.weight()).sum::<f64>().max(fraction);
        let mut spare = base * fraction;
        let mut growth = 0.0;
        let mut targets = Vec::new();
        for m in group {
            let target = base * m.weight() * scale;
            let p = m.positions[0] as i128;
            let end = |side: usize| m.remaining[0].iter().map(|v| v[side]).sum::<u64>() + m.orders[0][side];
            let parent = (p + end(0) as i128).abs().max((p - end(1) as i128).abs());
            let current = (parent + m.sibling_risk() as i128) as f64 * m.mark as f64 * m.qptl as f64 / 1e6;
            spare -= current;
            growth += (target - current).max(0.);
            targets.push((m.market, current, target));
        }
        let available = if growth > 0.0 {
            (spare / growth).clamp(0., 1.)
        } else {
            0.
        };
        for (m, current, target) in targets {
            out.insert(m, target.min(current + available * (target - current).max(0.)));
        }
    }
    out
}

fn coverage(v: &Value, now: Tick) -> BTreeMap<MarketId, Tick> {
    if v["mode"] == "sim" || (v["mode"] == "external" && v["feed"] == "sim") {
        return BTreeMap::from([(0, now + STALE_MS)]);
    }
    let Some(at) = v["observed_at"].as_u64().filter(|t| t.abs_diff(now) < STALE_MS) else {
        return BTreeMap::new();
    };
    v["markets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["market"].as_u64()? as MarketId;
            let mut ages: Vec<_> = m["sources"]
                .as_array()?
                .iter()
                .filter(|x| x["used"] == true)
                .filter_map(|x| x["age_ms"].as_u64())
                .collect();
            ages.sort_unstable();
            let age = *ages.get(usize::from(matches!(id, 1..=3)))?;
            Some((id, at.saturating_sub(age).saturating_add(STALE_MS)))
        })
        .collect()
}

type Books = BTreeMap<MarketId, [Vec<u64>; 2]>;

const THIN_SHARE: f64 = 0.25;

fn top_tiers(node: &Node) -> BTreeMap<MarketId, (f64, f64)> {
    let v = node.markets().unwrap_or(Value::Null);
    v["markets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let t = m["margin_tiers"].as_array()?.first()?;
            let tier = (t["max_notional_usd"].as_f64()?, t["max_leverage"].as_f64()?);
            Some((m["id"].as_u64()? as MarketId, tier))
        })
        .collect()
}

fn thin(tiers: &BTreeMap<MarketId, (f64, f64)>, sides: &BTreeMap<MarketId, f64>) -> Vec<(MarketId, f64)> {
    let mut out: Vec<(MarketId, f64)> = sides
        .iter()
        .filter(|(_, usd)| **usd > 0.0)
        .filter_map(|(m, usd)| Some((*m, tiers.get(m)?.0 / usd)))
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

const REFUSED_PAUSE: Duration = Duration::from_millis(400);

const SEND_GAP: Duration = Duration::from_millis(12);

enum Msg {
    Coverage(BTreeMap<MarketId, Tick>),
    Snapshot(Instant, State),
    Books(Instant, Books),
    Fill(Seq, MarketId, i64, u64, bool),
    Lost,
}

#[derive(Default)]
struct SealCursor {
    seen: Seq,
    pending: Seq,
}

impl SealCursor {
    fn fill(&mut self, seq: Seq) -> bool {
        if seq <= self.seen {
            return false;
        }
        self.pending = self.pending.max(seq);
        true
    }

    fn snapshot(&mut self, seq: Seq, required: Seq) -> bool {
        if seq <= self.seen || seq < self.pending {
            return false;
        }
        self.seen = seq;
        self.pending = 0;
        seq >= required
    }
}

fn parse(v: Value) -> Option<Msg> {
    match v["type"].as_str()? {
        "PoolState" => Some(
            serde_json::from_value(v)
                .map(|s| Msg::Snapshot(Instant::now(), s))
                .unwrap_or(Msg::Lost),
        ),
        "Lagged" | "PoolUnavailable" => Some(Msg::Lost),
        "Snapshot" => {
            let prices = |side: &Value| -> Vec<u64> {
                side.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|level| level[0].as_u64())
                    .take(16)
                    .collect()
            };
            let books = v["data"]["markets"]
                .as_array()?
                .iter()
                .filter_map(|m| {
                    Some((
                        MarketId::try_from(m["id"].as_u64()?).ok()?,
                        [prices(&m["bids"]), prices(&m["asks"])],
                    ))
                })
                .collect();
            Some(Msg::Books(Instant::now(), books))
        }
        "Fill" if v["maker_account"] == POOL_ACCOUNT => {
            let fill = || {
                let q = v["qty"].as_i64().filter(|q| *q > 0)?;
                let delta = match v["taker_side"].as_str()? {
                    "buy" => -q,
                    "sell" => q,
                    _ => return None,
                };
                Some(Msg::Fill(
                    v["seq"].as_u64().filter(|s| *s > 0)?,
                    MarketId::try_from(v["market"].as_u64()?).ok()?,
                    delta,
                    v["price"].as_u64().filter(|p| *p > 0)?,
                    v["rpi"].as_bool()?,
                ))
            };
            Some(fill().unwrap_or(Msg::Lost))
        }
        _ => None,
    }
}
fn stream(base: String, tx: mpsc::SyncSender<Msg>) {
    loop {
        if let Ok(mut socket) = ws::connect(&base, &format!("/v1/stream?account={POOL_ACCOUNT}")) {
            while let Ok(msg) = ws::read(&mut socket) {
                let Some(msg) = msg else { continue };
                let Ok(v) = serde_json::from_str(&msg) else { break };
                if let Some(m) = parse(v)
                    && tx.send(m).is_err()
                {
                    return;
                }
            }
        }
        if tx.send(Msg::Lost).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn resized(old: &Shape, new: &Shape) -> bool {
    let rel = |a: f64, b: f64| (a - b).abs() > 0.05 * a.abs().max(1.0);
    rel(old.max_inventory as f64, new.max_inventory as f64)
        || old.unit != new.unit
        || old
            .steps
            .iter()
            .zip(&new.steps)
            .any(|(a, b)| a.abs_diff(*b) * 10 > (*a).max(10))
}

struct Live {
    st: PoolMarket,
    ids: [OrderId; 3],
    last_price: Tick,
    exit: Option<(OrderId, LadderSpec)>,
    since: Option<Instant>,
    hold: Option<Instant>,
}
type Pending = (Action, Option<Quote>);

fn others(book: Option<&[Vec<u64>; 2]>, st: &PoolMarket) -> (u64, u64) {
    let Some([bids, asks]) = book else { return (0, 0) };
    let own = |bid: bool, px: u64| {
        (0..3).filter_map(|i| st.quoted(i)).any(|s| {
            let top = if bid { s.bid_top } else { s.ask_top };
            top > 0
                && (0..s.levels as u64).any(|k| {
                    if bid {
                        top.checked_sub(k * s.step) == Some(px)
                    } else {
                        top + k * s.step == px
                    }
                })
        })
    };
    let first = |levels: &[u64], bid: bool| levels.iter().copied().find(|p| !own(bid, *p)).unwrap_or(0);
    (first(bids, true), first(asks, false))
}

fn inside(mut s: LadderSpec, (bid, ask): (u64, u64)) -> LadderSpec {
    if ask > 1 {
        s.bid_top = s.bid_top.min(ask - 1);
        s.rpi_bid = s.rpi_bid.min(ask - 1);
    }
    if bid > 0 {
        if s.ask_top > 0 {
            s.ask_top = s.ask_top.max(bid + 1);
        }
        if s.rpi_ask > 0 {
            s.rpi_ask = s.rpi_ask.max(bid + 1);
        }
    }
    s
}
fn clear(m: MarketId) -> Pending {
    (Action::CancelAll { market: Some(m) }, None)
}
impl Live {
    #[allow(clippy::too_many_arguments)]
    fn plan(
        &mut self,
        m: &Market,
        cap: Shape,
        reduce: bool,
        rng: &mut Rng,
        now: u64,
        tick: Tick,
        book: Option<&[Vec<u64>; 2]>,
    ) -> Vec<Pending> {
        let market = m.market;
        let st = &mut self.st;
        let changed = resized(&st.shape, &cap);
        if changed {
            st.set_shape(cap);
        }
        if self.last_price != m.priced_at || st.mark != Some(m.mark as f64) {
            st.on_prices(m.mark, Some(m.index), now);
            self.last_price = m.priced_at;
        }
        st.position = if reduce { m.positions[0] } else { m.net() };
        let live = m.live(0);
        let cancel = || if live { vec![clear(market)] } else { vec![] };
        if cap.max_inventory == 0 || (reduce && m.positions[0] == 0) {
            return cancel();
        }
        let config = mmp_config(&st.shape);
        let Some(protection) = m.mmp.as_ref().filter(|v| v.matches(config)) else {
            let mut actions = cancel();
            actions.push((
                Action::SetMmp {
                    market,
                    config: Some(config),
                },
                None,
            ));
            return actions;
        };
        if protection.frozen_until > tick || m.orders[0] != [0; 2] {
            return cancel();
        }
        let mask = m.ids[0]
            .iter()
            .enumerate()
            .fold(0, |bits, (i, id)| bits | (((*id != 0) as u8) << i));
        if self.ids != m.ids[0] || changed || mask != st.quoted_mask() {
            st.requote_all();
            self.ids = [0; 3];
            if live {
                return cancel();
            }
        }
        st.limits = m.limits(cap.max_inventory as u64, reduce);
        for i in 0..2 {
            st.limits[i] = st.limits[i].min(protection.room(i));
        }
        let Some((quote, specs)) = st.plan(rng, now) else {
            return cancel();
        };
        let mut actions = Vec::new();

        let replace = st.needs_clear()
            || specs.iter().any(|(slot, s, _)| {
                let d = nd_mm::pool::depth(s);
                (0..2).any(|i| d[i] < m.remaining[0][*slot][i])
            });
        if replace && live {
            actions.push((Action::ClearLadder { market }, None));
        }
        let touch = others(book, st);
        for (i, s, moved) in specs {
            let s = inside(s, touch);
            if replace || moved || !st.already_quoted(i, &s) {
                actions.push((Action::SetLadder(s), Some(quote)));
            }
        }
        actions
    }
    fn exits(&mut self, m: &Market, enabled: bool) -> Vec<Pending> {
        if m.positions[3] != 0 {
            self.since.get_or_insert_with(Instant::now);
        } else if let Some(start) = self.since.take() {
            println!(
                "market {} takeover closed in {:.1}s",
                m.market,
                start.elapsed().as_secs_f64()
            );
        }
        let desired = enabled.then(|| m.exit()).flatten();
        if let Some((id, s)) = self.exit
            && m.ids[3] == [id, 0, 0]
            && desired == Some(s)
            && m.orders[3] == [0; 2]
        {
            return vec![];
        }
        if m.orders[3] != [0; 2] || m.ids[3][1..] != [0; 2] || (desired.is_none() && m.live(3)) {
            return vec![clear(m.market)];
        }
        desired.map(|s| (Action::SetLadder(s), None)).into_iter().collect()
    }
}

fn confirm(
    r: &Value,
    actions: &[Pending],
    book: &mut BTreeMap<MarketId, Live>,
    liquidator: bool,
    refused: &mut BTreeMap<String, u32>,
) -> Result<Seq, String> {
    let seq = r["seq"].as_u64().ok_or("missing receipt sequence")?;
    let events = r["events"].as_array().ok_or("missing events")?;
    if events.iter().any(|e| e["type"] == "TxRejected") {
        return Err(format!("transaction rejected {events:?}"));
    }
    for (i, (action, q)) in actions.iter().enumerate() {
        let has = |kind: &str| events.iter().any(|e| e["index"] == i && e["type"] == kind);
        let rejected = events
            .iter()
            .find(|e| e["index"] == i && matches!(e["type"].as_str(), Some("ActionRejected" | "OrderRejected")));
        if let Some(event) = rejected {
            if matches!(
                action,
                Action::ClearLadder { .. } | Action::CancelAll { .. } | Action::DeadMan { .. }
            ) {
                return Err("cancellation or expiry protection refused".into());
            }
            if let Action::SetLadder(spec) = action
                && !liquidator
                && let Some(live) = book.get_mut(&spec.market)
            {
                live.st.unquote(spec.slot as usize);
                live.hold = Some(Instant::now() + REFUSED_PAUSE);
            }
            *refused
                .entry(event["reason"].as_str().unwrap_or("?").to_string())
                .or_default() += 1;
            continue;
        }
        match action {
            Action::SetLadder(s) => {
                if !has("LadderSet") {
                    return Err("missing ladder acknowledgement".into());
                }
                let id = order_id(seq, i as u16);
                let live = book.get_mut(&s.market).ok_or("unknown market")?;
                if liquidator {
                    live.exit = Some((id, *s));
                } else {
                    let slot = s.slot as usize;
                    live.ids[slot] = id;
                    live.st.sent(slot, s, q.ok_or("missing quote")?);
                }
            }
            Action::CancelAll { market: Some(market) } | Action::ClearLadder { market } => {
                if let Some(live) = book.get_mut(market) {
                    if liquidator {
                        live.exit = None;
                    } else {
                        live.st.requote_all();
                        live.ids = [0; 3];
                    }
                }
            }
            _ => {}
        }
    }
    Ok(seq)
}

fn submit(
    trader: &mut Trader,
    groups: Vec<Vec<Pending>>,
    heartbeat: bool,
    book: &mut BTreeMap<MarketId, Live>,
    at: Instant,
    refused: &mut BTreeMap<String, u32>,
) -> Result<Option<Seq>, String> {
    let mut pending = Vec::new();
    for group in groups {
        if pending.len() + group.len() >= MAX_ACTIONS_PER_TX {
            break;
        }
        pending.extend(group);
    }
    if pending.is_empty() && !heartbeat {
        return Ok(None);
    }
    if at.elapsed() > Duration::from_millis(500) {
        return Err("state aged during submission".into());
    }
    pending.push((
        Action::DeadMan {
            timeout_ms: Some(3_000),
        },
        None,
    ));
    let reply = trader
        .send(pending.iter().map(|x| x.0.clone()).collect(), false)
        .map_err(|e| e.to_string())?;
    confirm(
        &reply,
        &pending,
        book,
        trader.account == NLPV_LIQUIDATOR_ACCOUNT,
        refused,
    )
    .map(Some)
}
fn stop(trader: &mut Trader) -> Option<Seq> {
    *trader = Trader::new(&trader.node, trader.account, trader.key.clone(), 0).ok()?;
    let r = trader.send(vec![Action::CancelAll { market: None }], false).ok()?;
    if r["events"]
        .as_array()?
        .iter()
        .any(|e| e["type"].as_str().is_some_and(|t| t.ends_with("Rejected")))
    {
        return None;
    }
    r["seq"].as_u64()
}

fn main() {
    let base = arg("--node").unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let node = Node::new(&base).with_timeout(Duration::from_millis(900));
    let shadow = std::env::args().any(|a| a == "--shadow");
    let paced = std::env::args().any(|a| a == "--paced");
    let mut window = nd_mm::ProofWindow::follow(&base, paced && !shadow);
    let focus = arg("--market").map(|x| x.parse::<MarketId>().expect("--market requires a market ID"));
    let mut traders = (!shadow).then(|| {
        let data = std::path::PathBuf::from(arg("--data").unwrap_or_else(|| "data/node".into()));
        let keys = arg("--keys").map_or_else(|| data.join("keys"), std::path::PathBuf::from);
        let seed = std::fs::read_to_string(keys.join("pool.seed"))
            .expect("pool.seed in the key directory (--keys, default DATA/keys; run neodymium-node first)");
        let key = SecretKey::from_seed(&hex::decode(seed.trim()).expect("hex seed"));
        let pool = Trader::new(&node, POOL_ACCOUNT, key.clone(), 0).expect("pool account");
        let exit = Trader::new(&node, NLPV_LIQUIDATOR_ACCOUNT, key, 0).expect("liquidator account");
        (pool, exit)
    });
    let mut tuning = if std::env::args().any(|a| a == "--baseline") {
        Tuning::baseline()
    } else {
        Tuning::default()
    };

    let risk = arg("--risk").map_or(1.0, |r| r.parse::<f64>().expect("--risk must be numeric"));
    assert!(risk.is_finite() && risk >= 0.0, "--risk must be finite and nonnegative");
    if std::env::args().any(|a| a == "--no-depth-tilt") {
        tuning.improve_depth = false;
    }
    let tiers = top_tiers(&node);
    let mut thin_seen = None;
    let (tx, rx) = mpsc::sync_channel(1024);
    let report_tx = tx.clone();
    std::thread::spawn(move || {
        loop {
            let report = node.oracle().unwrap_or(Value::Null);
            if report_tx.send(Msg::Coverage(coverage(&report, utc()))).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    let mut valid_until = BTreeMap::new();
    std::thread::spawn(move || stream(base, tx));
    let mut book = BTreeMap::<MarketId, Live>::new();
    let mut rng = Rng::from_clock();
    let started = Instant::now();
    let mut last_report = None::<Instant>;
    let mut last_send = [started; 2];
    let mut last_state = started;
    let mut cursor = SealCursor::default();
    let mut min_seq = 0;
    let mut uncertain = false;
    let mut stopped = false;
    let mut rotate = 0;
    let mut retry_at = started;
    let mut books: (Instant, Books) = (started, Books::new());
    let mut refused = BTreeMap::<String, u32>::new();
    println!("NLPV maker risk x{risk}, shadow={shadow}");
    loop {
        let mut latest = None;
        let now = started.elapsed().as_millis() as u64;
        for msg in rx
            .recv_timeout(Duration::from_millis(100))
            .into_iter()
            .chain(rx.try_iter().take(1024))
        {
            match msg {
                Msg::Coverage(valid) => valid_until = valid,
                Msg::Books(at, b) => books = (at, b),
                Msg::Lost => {
                    uncertain = true;
                    latest = None;
                }
                Msg::Snapshot(at, s) if cursor.snapshot(s.seq, min_seq) => {
                    latest = Some((at, s));
                }
                Msg::Fill(seq, m, d, p, r) if !uncertain && cursor.fill(seq) => {
                    latest = None;
                    if let Some(l) = book.get_mut(&m) {
                        l.st.on_fill(d, p, r, now);
                    }
                }
                _ => {}
            }
        }
        let wall = utc();
        if let Some((at, s)) = &latest {
            if s.tick.abs_diff(wall) > STALE_MS
                || s.markets.is_empty()
                || s.equity.parse::<i128>().is_err()
                || book.keys().any(|m| !s.markets.iter().any(|v| v.market == *m))
            {
                uncertain = true;
            } else {
                last_state = *at;
            }
        }
        if uncertain || last_state.elapsed() >= Duration::from_millis(STALE_MS) {
            book.clear();
            if !shadow && !stopped && Instant::now() >= retry_at {
                eprintln!("portfolio state uncertain, cancelling both quoting accounts");
                let (pool, exit) = traders.as_mut().expect("active maker");
                if let (Some(a), Some(b)) = (stop(pool), stop(exit)) {
                    min_seq = min_seq.max(a).max(b);
                    stopped = true;
                    uncertain = false;
                } else {
                    retry_at = Instant::now() + Duration::from_millis(500);
                }
            } else if stopped || shadow {
                uncertain = false;
            }
            continue;
        }
        let Some((at, s)) = latest else { continue };
        if Instant::now() < retry_at || at.elapsed() > Duration::from_millis(500) {
            continue;
        }
        stopped = false;
        let equity = s.equity.parse::<i128>().expect("validated").max(0) as f64 / 1e6;
        let reduce = s.unwind || s.braked;
        let allocations = budgets(&s.markets, equity * risk);
        let mut quotes = Vec::new();
        let mut exits = Vec::new();
        let report = last_report.is_none_or(|at| at.elapsed() >= Duration::from_secs(30));
        for m in &s.markets {
            let covered = valid_until
                .get(&m.market)
                .or_else(|| valid_until.get(&0))
                .is_some_and(|expiry| *expiry > wall);
            let fresh = m.fresh(wall) && covered && risk > 0.0;
            let quoting = fresh && focus.is_none_or(|id| id == m.market);
            let mut cap = shape_at(m.market, m.mark, profile(m.market, &m.class), allocations[&m.market]);
            let only_close = reduce || cap.max_inventory == 0;
            if only_close && m.positions[0] != 0 && risk > 0.0 {
                cap.max_inventory = cap
                    .max_inventory
                    .max(m.positions[0].unsigned_abs().min(10_000_000_000) as i64);
                cap.size = cap.size.max(cap.max_inventory as u64 / 100);
            }
            let live = book.entry(m.market).or_insert_with(|| Live {
                st: PoolMarket::with_shape(cap, tuning, &mut rng, now),
                ids: [0; 3],
                last_price: 0,
                exit: None,
                since: None,
                hold: None,
            });
            let seen = (books.0.elapsed() < Duration::from_secs(1))
                .then(|| books.1.get(&m.market))
                .flatten();
            let group = if live.hold.is_some_and(|until| Instant::now() < until) {
                vec![]
            } else if quoting {
                live.plan(m, cap, only_close, &mut rng, now, s.tick, seen)
            } else if m.live(0) {
                vec![clear(m.market)]
            } else {
                vec![]
            };
            if !group.is_empty() {
                quotes.push(group);
            }
            let group = live.exits(m, fresh);
            if !group.is_empty() {
                exits.push(group);
            }
            if report && let Some(since) = live.since {
                eprintln!(
                    "market {} takeover {} lots held {}s, resting={}, fresh={fresh}",
                    m.market,
                    m.positions[3],
                    since.elapsed().as_secs(),
                    m.live(3)
                );
            }
        }
        if report {
            println!(
                "seq {} equity {equity:.2}, reduce={reduce}, {} requotes, {} exit updates, refused since the last report {:?}",
                s.seq,
                quotes.len(),
                exits.len(),
                std::mem::take(&mut refused)
            );

            let shares = thin(&tiers, &allocations);
            let over = shares.iter().filter(|x| x.1 >= THIN_SHARE).count();
            let now_thin = shares
                .first()
                .filter(|_| over > 0)
                .map(|w| (over, w.0, (w.1 * 10.0).round() as i64));
            if now_thin != thin_seen {
                match (now_thin, shares.first()) {
                    (Some(_), Some((m, share))) => {
                        let (cap, lev) = tiers[m];
                        println!(
                            "thin against leverage: on {over} of {} markets one position at the top tier is {:.0}% of a side \
                             of the pool's book or more; worst is market {m}, {lev:.0}x up to ${cap:.0} against a ${:.0} side \
                             ({:.0}%). More pool equity, --risk, or a lower leverage cap (admin parameter 15) closes it.",
                            shares.len(),
                            THIN_SHARE * 100.0,
                            allocations[m],
                            share * 100.0
                        );
                    }
                    _ => println!("every book is now deep against the top leverage tier"),
                }
                thin_seen = now_thin;
            }
            last_report = Some(Instant::now());
        }
        let Some((pool, exit)) = traders.as_mut() else { continue };

        if paced {
            let ready = window.ready();
            let (mut safety, mut changes): (Vec<_>, Vec<_>) = quotes
                .into_iter()
                .partition(|g| matches!(g[0].0, Action::CancelAll { .. }));
            if ready && !changes.is_empty() {
                let key = |g: &Vec<Pending>| match &g[0].0 {
                    Action::SetMmp { market, .. } | Action::ClearLadder { market } => *market,
                    Action::SetLadder(spec) => spec.market,
                    _ => 0,
                };
                let next = changes.iter().position(|g| key(g) as usize > rotate).unwrap_or(0);
                changes.rotate_left(next);
                let mut actions = safety.iter().map(Vec::len).sum::<usize>();
                for group in changes {
                    if actions + group.len() > 7 {
                        break;
                    }
                    actions += group.len();
                    rotate = key(&group) as usize;
                    safety.push(group);
                }
            }
            quotes = safety;
        } else if !quotes.is_empty() {
            rotate = (rotate + 1) % quotes.len();
            quotes.rotate_left(rotate);
            quotes.sort_by_key(|g| !matches!(g[0].0, Action::CancelAll { .. }));
        }
        for (i, (trader, groups)) in [(pool, quotes), (exit, exits)].into_iter().enumerate() {
            let heartbeat = last_send[i].elapsed() >= Duration::from_secs(1)
                && s.markets.iter().any(|m| m.live(if i == 0 { 0 } else { 3 }));
            if (heartbeat || !groups.is_empty())
                && let Some(wait) = SEND_GAP.checked_sub(last_send[i].elapsed())
            {
                std::thread::sleep(wait);
            }
            let updated = i == 0 && !groups.is_empty();
            match submit(trader, groups, heartbeat, &mut book, at, &mut refused) {
                Ok(Some(seq)) => {
                    if updated {
                        window.sent(seq);
                    }
                    min_seq = min_seq.max(seq);
                    last_send[i] = Instant::now();
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!("uncertain receipt {e}");
                    uncertain = true;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_partial_seal_waits_for_its_portfolio() {
        let mut cursor = SealCursor::default();
        assert!(cursor.snapshot(10, 0));
        assert!(!cursor.fill(10));
        assert!(cursor.fill(12));
        assert!(cursor.fill(12));
        assert!(!cursor.snapshot(11, 0));
        assert!(cursor.snapshot(12, 0));
        assert!(!cursor.snapshot(13, 14));
        assert!(cursor.snapshot(14, 14));
        let mut fill = json!({"type":"Fill","maker_account":POOL_ACCOUNT,"seq":15,
            "market":1,"qty":4,"price":10,"taker_side":"buy","rpi":false});
        assert!(matches!(parse(fill.clone()), Some(Msg::Fill(15, 1, -4, 10, false))));
        fill["taker_side"] = json!("unknown");
        assert!(matches!(parse(fill), Some(Msg::Lost)));
    }

    #[test]
    fn venue_age_and_quorum_are_per_instrument() {
        let v = json!({"observed_at":5000,"markets":[
            {"market":1,"sources":[{"used":true,"age_ms":0}]},
            {"market":2,"sources":[{"used":true,"age_ms":10},{"used":true,"age_ms":900}]},
            {"market":9,"sources":[{"used":true,"age_ms":300}]}]});
        assert_eq!(coverage(&v, 5100), BTreeMap::from([(2, 6100), (9, 6700)]));
        assert!(coverage(&v, 7000).is_empty());
    }
    #[test]
    fn thin_ranks_markets_by_top_tier_notional_over_a_side() {
        let tiers = BTreeMap::from([(1, (250_000.0, 100.0)), (12, (250_000.0, 20.0)), (5, (100_000.0, 50.0))]);

        let sides = BTreeMap::from([
            (1, 600_000.0),
            (12, 120_000.0),
            (5, 150_000.0),
            (7, 150_000.0),
            (9, 0.0),
        ]);
        let ranked = thin(&tiers, &sides);
        assert_eq!(ranked.iter().map(|x| x.0).collect::<Vec<_>>(), vec![12, 5, 1]);
        assert!((ranked[0].1 - 250.0 / 120.0).abs() < 1e-12);
        assert_eq!(ranked.iter().filter(|x| x.1 >= THIN_SHARE).count(), 3);
        let deep = BTreeMap::from([(1, 6_000_000.0), (12, 1_200_000.0), (5, 1_500_000.0)]);
        assert_eq!(thin(&tiers, &deep).iter().filter(|x| x.1 >= THIN_SHARE).count(), 0);
    }

    #[test]
    fn over_budget_takeover_reserves_capacity_before_other_markets_grow() {
        let mk = |market| Market {
            market,
            class: "crypto".into(),
            mark: 10_000,
            qptl: 100,
            session_open: true,
            ..Default::default()
        };
        let mut first = mk(1);
        first.positions[3] = 750;
        let b = budgets(&[first, mk(2)], 1000.);
        assert_eq!(b[&2], 50.);
        assert_eq!(b[&1], 200.);
    }

    #[test]
    fn independent_freshness_and_gross_room() {
        let mut m = Market {
            mark: 1000,
            index: 1000,
            priced_at: 5000,
            qptl: 100,
            positions: [-10, 50, -50, 200],
            max_qty: 150,
            ..Default::default()
        };
        assert!(m.fresh(6999));
        assert!(!m.fresh(7000));
        assert_eq!(m.limits(400, false), [100, 90]);
        assert_eq!(m.limits(400, true), [10, 0]);
        let s = m.exit().unwrap();
        assert_eq!((s.size, s.ask_top, s.bid_top), (150, 1001, 0));
        m.remaining[3][0] = [0, 150];
        assert_eq!(m.sibling_risk(), 300);
        m.positions[3] = 0;
        assert!(m.exit().is_none());
        assert!(parse(json!({"type":"MarkUpdated"})).is_none());
        assert!(matches!(parse(json!({"type":"PoolState","seq":1})), Some(Msg::Lost)));
    }
    #[test]
    fn require_confirmed_protection_and_track_partial_receipts() {
        let mut rng = Rng::new(1);
        let cap = shape_at(1, 600000, profile(1, "crypto"), 600000.);
        let mut l = Live {
            st: PoolMarket::with_shape(cap, Tuning::default(), &mut rng, 0),
            ids: [0; 3],
            last_price: 0,
            exit: None,
            since: None,
            hold: None,
        };
        let mut m = Market {
            market: 1,
            mark: 600000,
            index: 600000,
            priced_at: 10,
            ..Default::default()
        };
        assert!(matches!(
            l.plan(&m, cap, false, &mut rng, 10, 10, None)[0].0,
            Action::SetMmp { .. }
        ));
        let c = mmp_config(&cap);
        m.mmp = Some(Protection {
            config: [1000, c.qty_limit, 0, 300, 0, c.delta_limit],
            qty: 0,
            delta: 0,
            frozen_until: 0,
        });
        let actions = l.plan(&m, cap, false, &mut rng, 11, 11, None);
        assert!(actions.len() >= 2);
        let mut b = BTreeMap::from([(1, l)]);
        let reply = json!({"seq":12,"events":[{"type":"LadderSet","index":0},
            {"type":"ActionRejected","index":1,"reason":"PostOnlyWouldCross"}]});
        let mut refused = BTreeMap::new();
        confirm(&reply, &actions[..2], &mut b, false, &mut refused).unwrap();
        assert_eq!(refused, BTreeMap::from([("PostOnlyWouldCross".to_string(), 1)]));
        assert!(b[&1].hold.is_some());
        assert_eq!(b[&1].st.quoted_mask(), 1);
        assert_eq!(b[&1].ids, [order_id(12, 0), 0, 0]);
        assert!(
            confirm(
                &json!({"seq":13,"events":[{"type":"TxRejected"}]}),
                &actions,
                &mut b,
                false,
                &mut refused
            )
            .is_err()
        );
        let l = b.get_mut(&1).unwrap();
        m.ids[0] = l.ids;
        m.ids[0][0] += 1;
        assert!(matches!(
            l.plan(&m, cap, false, &mut rng, 12, 12, None)[0].0,
            Action::CancelAll { .. }
        ));
    }

    #[test]
    fn ladders_stay_inside_the_other_makers_touch() {
        let spec = LadderSpec {
            market: 1,
            slot: 0,
            levels: 3,
            size: 5,
            step: 2,
            bid_top: 1004,
            ask_top: 1010,
            rpi_bid: 1006,
            rpi_ask: 1008,
            rpi_size: 1,
        };

        let s = inside(spec, (990, 1003));
        assert_eq!((s.bid_top, s.rpi_bid, s.ask_top, s.rpi_ask), (1002, 1002, 1010, 1008));

        let s = inside(spec, (1012, 0));
        assert_eq!((s.bid_top, s.rpi_bid, s.ask_top, s.rpi_ask), (1004, 1006, 1013, 1013));
        assert_eq!(inside(spec, (0, 0)), spec);

        let mut rng = Rng::new(1);
        let cap = shape_at(1, 600000, profile(1, "crypto"), 600000.);
        let mut st = PoolMarket::with_shape(cap, Tuning::default(), &mut rng, 0);
        st.sent(0, &spec, Quote::symmetric(1007, 3));
        let book = [vec![1004, 1002, 1001, 990], vec![1010, 1011, 1012]];
        assert_eq!(others(Some(&book), &st), (1001, 1011));
        assert_eq!(others(None, &st), (0, 0));
        let fresh: Msg = parse(json!({"type":"Snapshot","data":{"markets":[
            {"id":1,"bids":[[1004,5],[1002,5]],"asks":[[1010,5]]}]}}))
        .unwrap();
        assert!(matches!(fresh, Msg::Books(_, b) if b[&1] == [vec![1004, 1002], vec![1010]]));
    }
}
