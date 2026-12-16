use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nd_mm::rng::Rng;
use nd_mm::ws;
use nd_sdk::{Node, SecretKey, Trader};
use nd_types::*;
use serde_json::{Value, json};

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

const ARRIVALS_PER_S: f64 = 4.0;
const BRANCH: f64 = 0.4;
const CLUSTER_S: f64 = 1.5;
const HERD_S: f64 = 4.0;
const PASSIVE_SHARE: f64 = 0.24;
const PASSIVE_LIFE_S: (f64, f64) = (3.0, 30.0);
const PASSIVE_GAP: u64 = 12;
const PASSIVE_MAX: usize = 3;
const TAKER_MEDIAN_BTC: f64 = 0.02;
const TAKER_SIGMA: f64 = 1.25;
const BTC_USD_GUESS: f64 = 60_000.0;
const TAKER_MAX_X: f64 = 50.0;
const RETAIL_CAP_X: f64 = 30.0;
const THROUGH_BPS: (f64, f64) = (2.0, 5.0);
const MARKET_SHARE: [f64; 3] = [0.30, 0.20, 0.15];

const MAKER_HALF_BPS: [f64; 4] = [0.5, 1.0, 1.25, 0.75];
const MAKER_SKEW: [f64; 4] = [1.2, 3.0, 1.2, 1.2];
const MAKER_MEDIAN_X: f64 = 4.0;
const MAKER_SIGMA: f64 = 0.9;
const MAKER_CAP_X: f64 = 90.0;
const MAKER_THINK_S: (f64, f64) = (1.5, 6.0);
const MAKER_PASS: Duration = Duration::from_millis(300);
const MAKER_BATCH: usize = 8;
const MAJORS: MarketId = 3;
const DEAD_MAN_MS: u32 = 5_000;
const RETAIL_DEAD_MAN_MS: u32 = 45_000;

const PARENT_EVERY_S: f64 = 20.0;
const PARENT_X: (f64, f64) = (15.0, 60.0);
const CHILD_X: (f64, f64) = (1.5, 5.0);
const CHILD_EVERY_S: f64 = 0.8;
const CHILD_THROUGH_BPS: f64 = 8.0;
const ARB_EDGE_BPS: f64 = 0.3;
const ARB_X: f64 = 3.0;
const ARB_PAUSE: Duration = Duration::from_millis(400);
const WIDE_CAP_X: f64 = 360.0;

const DEPOSIT_USD: f64 = 500_000.0;

const POOL_USD: f64 = 30_000_000.0;
const FLOOR_USD: f64 = 350_000.0;
const MARGIN_STOP: f64 = 0.2;
const FRESH: Duration = Duration::from_millis(1_500);

fn unit(market: MarketId, mark: u64) -> u64 {
    nd_mm::pool::unit_at(market, mark)
}

fn share(market: MarketId) -> f64 {
    MARKET_SHARE
        .get((market as usize).wrapping_sub(1))
        .copied()
        .unwrap_or(0.03)
}

fn quotes_market(maker: usize, market: MarketId) -> bool {
    market <= MAJORS || (market as usize + maker).is_multiple_of(3)
}

fn react(style: usize, account: AccountId) -> Duration {
    Duration::from_millis(20 + 40 * style as u64 + 15 * (account as u64 % 5))
}

#[derive(Default)]
struct Market {
    id: MarketId,
    lot_size: f64,
    qptl: f64,
    mark: u64,
    index: u64,
    bid: Option<u64>,
    ask: Option<u64>,
    seen: Option<Instant>,

    momentum: f64,
    vol: f64,

    excite: f64,
    bias: f64,
    decayed: Option<Instant>,
    arb_after: Option<Instant>,
}

impl Market {
    fn fresh(&self) -> bool {
        self.mark > 0 && self.seen.is_some_and(|t| t.elapsed() < FRESH)
    }

    fn live(&self) -> bool {
        self.fresh() && self.bid.is_some() && self.ask.is_some()
    }

    fn usd_per_lot(&self) -> f64 {
        self.mark as f64 * self.qptl / 1e6
    }

    fn fair(&self) -> u64 {
        if self.index > 0 { self.index } else { self.mark }
    }

    fn half_ticks(&self, style: usize) -> f64 {
        let bps = MAKER_HALF_BPS[style] + if style == 2 { (self.vol * 1.5).min(4.0) } else { 0.0 };
        (self.fair() as f64 * bps * 1e-4).max(unit(self.id, self.mark) as f64)
    }

    fn decay(&mut self, now: Instant) {
        if let Some(t) = self.decayed {
            let dt = now.saturating_duration_since(t).as_secs_f64();
            self.excite *= (-dt / CLUSTER_S).exp();
            self.bias *= (-dt / HERD_S).exp();
        }
        self.decayed = Some(now);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Maker(usize),
    Retail,
    Parent,
    Arb,
}

struct Resting {
    id: OrderId,
    market: MarketId,
    placed: Instant,
    expires: Instant,
}

struct Planned {
    market: MarketId,
    bid: (Option<usize>, u64),
    ask: (Option<usize>, u64),
}

struct Quote {
    bid: u64,
    ask: u64,
    fair: u64,
    due: Instant,
}

struct Account {
    trader: Trader,
    seed: String,
    role: Role,
    position: BTreeMap<MarketId, i64>,
    equity_usd: f64,
    margin_use: f64,
    resting: Vec<Resting>,
    quotes: BTreeMap<MarketId, Quote>,
    last_tx: Instant,
}

struct Parent {
    market: MarketId,
    buy: bool,
    left_usd: f64,
    next: Instant,
}

enum Msg {
    Mark(MarketId, u64),
    Book(Vec<Value>),
    Fill {
        market: MarketId,
        taker: AccountId,
        maker: AccountId,
        taker_buy: bool,
        price: u64,
        qty: u64,
    },
}

fn stream(base: String, tx: mpsc::Sender<Msg>) {
    loop {
        let mut s = match ws::connect(&base, "/v1/stream") {
            Ok(s) => s,
            Err(e) => {
                eprintln!("stream: {e}; retrying");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        while let Ok(m) = ws::read(&mut s) {
            let Some(text) = m else { continue };
            let Ok(mut v) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let msg = match v["type"].as_str() {
                Some("MarkUpdated") => match (v["market"].as_u64(), v["mark"].as_u64()) {
                    (Some(m), Some(p)) => Msg::Mark(m as MarketId, p),
                    _ => continue,
                },
                Some("Snapshot") => match v["data"]["markets"].take() {
                    Value::Array(markets) => Msg::Book(markets),
                    _ => continue,
                },
                Some("Fill") => {
                    let n = |k: &str| v[k].as_u64();
                    let (Some(market), Some(taker), Some(maker), Some(price), Some(qty)) = (
                        n("market"),
                        n("taker_account"),
                        n("maker_account"),
                        n("price"),
                        n("qty"),
                    ) else {
                        continue;
                    };
                    Msg::Fill {
                        market: market as MarketId,
                        taker: taker as AccountId,
                        maker: maker as AccountId,
                        taker_buy: v["taker_side"] == "buy",
                        price,
                        qty,
                    }
                }
                _ => continue,
            };
            if tx.send(msg).is_err() {
                return;
            }
        }
        eprintln!("stream dropped; reconnecting");
    }
}

fn refusals(reply: &Value) -> Vec<String> {
    reply["events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["type"].as_str().is_some_and(|t| t.contains("Rejected")))
        .map(|e| e["reason"].as_str().unwrap_or("?").to_string())
        .collect()
}

fn place(market: MarketId, side: Side, price: u64, qty: u64, tif: TimeInForce) -> Action {
    Action::Place(NewOrder {
        market,
        side,
        price,
        qty,
        tif,
        kind: OrderKind::Limit,
        stp: StpMode::CancelTaker,
        client_id: 0,
        reduce_only: false,
    })
}

fn rested(events: &[Value], index: usize) -> Option<OrderId> {
    events
        .iter()
        .find(|e| e["index"].as_u64() == Some(index as u64) && e["type"] == "OrderRested")
        .and_then(|e| e["order_id"].as_u64())
}

#[derive(Default)]
struct Stats {
    takers: u32,
    retail: u32,
    taker_fills: u32,
    volume_usd: f64,
    passive: u32,
    expired: u32,
    requotes: u32,
    maker_fills: u32,
    children: u32,
    arbs: u32,
    refused: u32,
    errors: u32,
    top_ups: u32,
    sends: u32,
    send_ms: f64,
}

struct Flow {
    window: nd_mm::ProofWindow,
    node: Node,
    path: PathBuf,
    frontend: Option<SecretKey>,
    rng: Rng,
    rate: f64,
    markets: BTreeMap<MarketId, Market>,
    accounts: Vec<Account>,
    stats: Stats,
    refusal_log: BTreeMap<String, u32>,
    liquidations: u32,
    parent: Option<Parent>,
    next_parent: Instant,
}

impl Flow {
    fn open_accounts(&mut self, makers: usize, retail: usize) {
        let n = makers + retail + 2;
        let saved: Value = std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        let mut found: Vec<(AccountId, String)> = Vec::new();
        for t in saved["traders"].as_array().into_iter().flatten() {
            let (Some(account), Some(seed)) = (t["account"].as_u64(), t["seed"].as_str()) else {
                continue;
            };
            let Ok(bytes) = hex::decode(seed) else { continue };
            let key = hex::encode(SecretKey::from_seed(&bytes).pubkey());
            let ours = self
                .node
                .account(account as AccountId)
                .is_ok_and(|a| a["keys"][0].as_str() == Some(key.as_str()));
            if ours {
                found.push((account as AccountId, seed.to_string()));
            }
        }
        found.truncate(n);
        let reused = found.len();
        while found.len() < n {
            let mut seed = [0u8; 32];
            getrandom::fill(&mut seed).expect("OS randomness for a trader key");
            let account = self
                .node
                .create_account(&SecretKey::from_seed(&seed).pubkey())
                .expect("create an account (is the node running in dev mode?)");
            self.node.credit(account, (DEPOSIT_USD * 1e6) as u64).expect("deposit");
            found.push((account, hex::encode(seed)));
        }
        let list: Vec<Value> = found.iter().map(|(a, s)| json!({ "account": a, "seed": s })).collect();
        let file = json!({ "traders": list, "lp": saved["lp"].clone() });
        if let Err(e) = write_private(&self.path, file.to_string().as_bytes()) {
            eprintln!(
                "could not write {}: {e} (new accounts will be made next time)",
                self.path.display()
            );
        }
        println!("flow: {n} accounts ({reused} reused from {})", self.path.display());
        let now = Instant::now();
        for (i, (account, seed)) in found.into_iter().enumerate() {
            let key = SecretKey::from_seed(&hex::decode(&seed).expect("hex"));
            let trader = Trader::new(&self.node, account, key, 0).expect("account");
            let role = if i < makers {
                Role::Maker(i)
            } else if i < makers + retail {
                Role::Retail
            } else if i + 2 == n {
                Role::Parent
            } else {
                Role::Arb
            };
            self.accounts.push(Account {
                trader,
                seed,
                role,
                position: BTreeMap::new(),
                equity_usd: DEPOSIT_USD,
                margin_use: 0.0,
                resting: Vec::new(),
                quotes: BTreeMap::new(),
                last_tx: now,
            });
        }
    }

    fn fund_pool(&mut self, target_usd: f64) {
        if target_usd <= 0.0 {
            return;
        }
        let equity = |node: &Node| {
            let v = node.vault(NLPV_VAULT_ID).ok()?;
            v["equity"].as_str()?.parse::<f64>().ok().map(|e| e / 1e6)
        };
        let Some(have) = equity(&self.node) else {
            eprintln!("flow: could not read the pool vault; the pool stays as it is");
            return;
        };
        let need = target_usd - have;
        if need < target_usd * 0.02 {
            println!("flow: the pool holds ${have:.0}");
            return;
        }
        let mut saved: Value = std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        let known = (|| {
            let account = saved["lp"]["account"].as_u64()? as AccountId;
            let key = SecretKey::from_seed(&hex::decode(saved["lp"]["seed"].as_str()?).ok()?);
            let ours = self.node.account(account).ok()?["keys"][0].as_str() == Some(hex::encode(key.pubkey()).as_str());
            ours.then_some((account, key))
        })();
        let (account, key) = match known {
            Some(k) => k,
            None => {
                let mut seed = [0u8; 32];
                getrandom::fill(&mut seed).expect("OS randomness for the provider's key");
                let key = SecretKey::from_seed(&seed);
                let account = self
                    .node
                    .create_account(&key.pubkey())
                    .expect("create an account (is the node running in dev mode?)");
                saved["lp"] = json!({ "account": account, "seed": hex::encode(seed) });
                if let Err(e) = write_private(&self.path, saved.to_string().as_bytes()) {
                    eprintln!(
                        "could not write {}: {e} (the provider's key is not kept)",
                        self.path.display()
                    );
                }
                (account, key)
            }
        };
        let amount = (need * 1e6) as u64;
        let deposit = Action::VaultDeposit {
            vault: NLPV_VAULT_ID,
            amount,
        };
        let sent = self.node.credit(account, amount).and_then(|_| {
            let mut lp = Trader::new(&self.node, account, key, 0)?;
            lp.send(vec![deposit], false)
        });
        match sent {
            Ok(reply) if refusals(&reply).is_empty() => println!(
                "flow: account {account} deposited ${need:.0} into the pool, which now holds ${:.0}",
                equity(&self.node).unwrap_or(have + need)
            ),
            Ok(reply) => eprintln!("flow: the pool deposit was refused: {:?}", refusals(&reply)),
            Err(e) => eprintln!("flow: the pool deposit failed: {e}"),
        }
    }

    fn send(&mut self, i: usize, actions: Vec<Action>, retail: bool) -> Option<Value> {
        let a = &mut self.accounts[i];
        let mut tx = a.trader.sign(actions);
        if let (true, Some(fe)) = (retail, &self.frontend) {
            let msg = nd_zk::txhash::frontend_message(nd_zk::txhash::tx_hash(&tx.body));
            tx.frontend = Some(FrontendSig {
                key: fe.pubkey(),
                sig: fe.sign(msg).to_bytes(),
            });
        }
        let sent = Instant::now();
        a.last_tx = sent;
        let reply = self.node.submit(&tx);
        self.stats.sends += 1;
        self.stats.send_ms += sent.elapsed().as_secs_f64() * 1e3;
        match reply {
            Ok(reply) => {
                if let Some(seq) = reply["seq"].as_u64() {
                    self.window.sent(seq);
                }
                if refusals(&reply).iter().any(|r| r == "StaleNonce") {
                    self.resync(i);
                }
                Some(reply)
            }
            Err(e) => {
                self.stats.errors += 1;
                if self.stats.errors <= 2 {
                    eprintln!("account {}: send failed: {e}", self.accounts[i].trader.account);
                }
                self.resync(i);
                None
            }
        }
    }

    fn resync(&mut self, i: usize) {
        let a = &mut self.accounts[i];
        if let Ok(t) = Trader::new(
            &self.node,
            a.trader.account,
            SecretKey::from_seed(&hex::decode(&a.seed).expect("hex")),
            0,
        ) {
            a.trader = t;
        }
    }

    fn count_refusals(&mut self, reply: &Value, expected: &[&str]) {
        for r in refusals(reply) {
            if !expected.contains(&r.as_str()) {
                self.stats.refused += 1;
                *self.refusal_log.entry(r).or_default() += 1;
            }
        }
    }

    fn poll(&mut self, i: usize) {
        let id = self.accounts[i].trader.account;
        let Ok(v) = self.node.account(id) else { return };
        let money = |k: &str| v[k].as_str().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0) / 1e6;
        let open: Vec<OrderId> = v["orders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| o["order_id"].as_u64())
            .collect();
        let liquidating = v["liquidating"] == true;
        let a = &mut self.accounts[i];
        a.position = v["positions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p["market"].as_u64()? as MarketId, p["size"].as_i64()?)))
            .collect();
        a.equity_usd = money("equity");
        a.margin_use = if a.equity_usd > 0.0 {
            money("initial_margin") / a.equity_usd
        } else {
            1.0
        };
        a.resting
            .retain(|o| open.contains(&o.id) || o.placed.elapsed() < Duration::from_secs(2));
        if liquidating {
            self.liquidations += 1;
            eprintln!(
                "account {id} is being liquidated (equity ${:.0})",
                self.accounts[i].equity_usd
            );
        }
        if self.accounts[i].equity_usd < FLOOR_USD {
            let add = DEPOSIT_USD - self.accounts[i].equity_usd;
            if self.node.credit(id, (add * 1e6) as u64).is_ok() {
                self.stats.top_ups += 1;
                self.accounts[i].equity_usd += add;
                println!("flow: account {id} topped up with ${add:.0} of test USDC");
            }
        }
    }

    fn on_msg(&mut self, m: Msg) {
        let now = Instant::now();
        match m {
            Msg::Mark(id, p) => {
                let mk = self.markets.entry(id).or_default();
                if let (Some(at), true) = (mk.seen, mk.mark > 0) {
                    let decay = (-at.elapsed().as_secs_f64() / 6.0).exp();
                    let moved = (p as f64 - mk.mark as f64) / mk.mark as f64 * 1e4;
                    mk.momentum = mk.momentum * decay + moved;
                    mk.vol = mk.vol * decay + moved.abs() * (1.0 - decay);
                }
                (mk.id, mk.mark, mk.seen) = (id, p, Some(now));
            }
            Msg::Book(markets) => {
                for v in &markets {
                    let Some(id) = v["id"].as_u64() else { continue };
                    let mk = self.markets.entry(id as MarketId).or_default();
                    mk.id = id as MarketId;
                    mk.lot_size = v["lot_size"].as_f64().unwrap_or(1.0);
                    mk.qptl = v["quote_per_tick_lot"].as_f64().unwrap_or(1.0);
                    mk.index = v["index"].as_u64().unwrap_or(0);
                    mk.bid = v["bids"][0][0].as_u64();
                    mk.ask = v["asks"][0][0].as_u64();

                    let fair = mk.fair();
                    for a in &mut self.accounts {
                        let (Role::Maker(k), Some(q)) = (a.role, a.quotes.get_mut(&mk.id)) else {
                            continue;
                        };
                        if fair.abs_diff(q.fair) as f64 * 3.0 > mk.half_ticks(k % 4) {
                            q.due = q.due.min(now + react(k % 4, a.trader.account));
                        }
                    }
                }
            }
            Msg::Fill {
                market,
                taker,
                maker,
                taker_buy,
                price,
                qty,
            } => {
                let usd = price as f64 * qty as f64 * self.markets.get(&market).map_or(0.0, |m| m.qptl) / 1e6;
                let signed = if taker_buy { qty as i64 } else { -(qty as i64) };
                for a in &mut self.accounts {
                    if a.trader.account == taker {
                        *a.position.entry(market).or_default() += signed;
                        self.stats.taker_fills += 1;
                        self.stats.volume_usd += usd;
                    }
                    if a.trader.account == maker {
                        *a.position.entry(market).or_default() -= signed;
                        self.stats.maker_fills += 1;
                        if let (Role::Maker(k), Some(q)) = (a.role, a.quotes.get_mut(&market)) {
                            if taker_buy {
                                q.ask = 0;
                            } else {
                                q.bid = 0;
                            }
                            q.due = q.due.min(now + react(k % 4, a.trader.account));
                        }
                    }
                }
            }
        }
    }

    fn median_usd(&self) -> f64 {
        let btc = self
            .markets
            .get(&1)
            .filter(|m| m.mark > 0 && m.lot_size > 0.0)
            .map_or(BTC_USD_GUESS, |m| m.usd_per_lot() / m.lot_size);
        TAKER_MEDIAN_BTC * btc
    }

    fn role(&self, role: Role) -> Option<usize> {
        self.accounts.iter().position(|a| a.role == role)
    }

    fn intensity(&mut self, now: Instant) -> (f64, Option<MarketId>) {
        let base = ARRIVALS_PER_S * self.rate / self.markets.keys().map(|m| share(*m)).sum::<f64>().max(1e-9);
        let mut rates: Vec<(MarketId, f64)> = Vec::new();
        for mk in self.markets.values_mut() {
            mk.decay(now);
            if mk.live() {
                rates.push((mk.id, base * share(mk.id) + mk.excite));
            }
        }
        let total: f64 = rates.iter().map(|r| r.1).sum();
        let mut x = self.rng.range(0.0, total);
        let pick = rates.iter().find(|r| {
            x -= r.1;
            x < 0.0
        });
        (total, pick.or(rates.last()).map(|r| r.0))
    }

    fn room(&self, i: usize, market: MarketId, cap_x: f64) -> (i64, i64, f64) {
        let per_lot = self.markets[&market].usd_per_lot().max(1e-9);
        let cap_lots = (cap_x * self.median_usd() / per_lot) as i64;
        let position = self.accounts[i].position.get(&market).copied().unwrap_or(0);
        let lean = position as f64 / cap_lots.max(1) as f64;
        (cap_lots - position, cap_lots + position, lean.clamp(-1.0, 1.0))
    }

    fn retail_order(&mut self, market: MarketId, now: Instant) {
        let retail: Vec<usize> = (0..self.accounts.len())
            .filter(|i| self.accounts[*i].role == Role::Retail)
            .collect();
        let (Some(bid), Some(ask)) = (self.markets[&market].bid, self.markets[&market].ask) else {
            return;
        };
        if retail.is_empty() {
            return;
        }
        let i = retail[self.rng.int(0, retail.len() as u64 - 1) as usize];
        let median = self.median_usd();
        let (room_buy, room_sell, lean) = self.room(i, market, RETAIL_CAP_X);
        let mk = &self.markets[&market];
        let per_lot = mk.usd_per_lot().max(1e-9);
        let u = unit(market, mk.mark);
        let p_buy = (0.5 + 0.22 * mk.bias + 0.16 * (mk.momentum / 2.0).tanh() - 0.5 * lean).clamp(0.02, 0.98);
        let through = ((mk.mark as f64 * self.rng.range(THROUGH_BPS.0, THROUGH_BPS.1) / 1e4).round() as u64).max(2);
        let stretched = self.accounts[i].margin_use > MARGIN_STOP;
        let reduces = |buy: bool| if buy { lean < 0.0 } else { lean > 0.0 };
        let mut buy = self.rng.chance(p_buy);
        if (if buy { room_buy } else { room_sell }) <= 0 || (stretched && !reduces(buy)) {
            buy = !buy;
        }
        if stretched && !reduces(buy) {
            return;
        }
        let room = if buy { room_buy } else { room_sell };
        let usd = self.rng.lognormal(median, TAKER_SIGMA).min(TAKER_MAX_X * median);
        let mut lots = ((usd / per_lot).round() as i64).clamp(1, room.max(1));
        if stretched {
            lots = lots.min((room_buy - room_sell).abs() / 2).max(1);
        }
        let mk = self.markets.get_mut(&market).expect("market");
        mk.bias = 0.75 * mk.bias + if buy { 0.25 } else { -0.25 };
        mk.excite += BRANCH / CLUSTER_S;
        let side = if buy { Side::Bid } else { Side::Ask };

        if !stretched && self.rng.chance(PASSIVE_SHARE) && self.accounts[i].resting.len() < PASSIVE_MAX {
            let inside = (ask.saturating_sub(bid) / (2 * u)).min(4);
            let step = if inside > 0 && self.rng.chance(0.35) {
                -((self.rng.int(1, inside) * u) as i64)
            } else {
                (self.rng.int(0, PASSIVE_GAP) * u) as i64
            };
            let price = if buy {
                (bid as i64 - step).min(ask as i64 - 1)
            } else {
                (ask as i64 + step).max(bid as i64 + 1)
            };
            if price <= 0 {
                return;
            }
            let life = Duration::from_secs_f64(self.rng.range(PASSIVE_LIFE_S.0, PASSIVE_LIFE_S.1));
            let order = place(market, side, price as u64, lots as u64, TimeInForce::PostOnly);
            let Some(reply) = self.send(i, vec![order], false) else {
                return;
            };
            if let Some(id) = rested(reply["events"].as_array().map_or(&[][..], Vec::as_slice), 0) {
                self.accounts[i].resting.push(Resting {
                    id,
                    market,
                    placed: now,
                    expires: now + life,
                });
                self.stats.passive += 1;
            }
            self.count_refusals(&reply, &["StaleNonce", "PostOnlyWouldCross"]);
            return;
        }

        let price = if buy {
            ask + through
        } else {
            bid.saturating_sub(through).max(1)
        };
        let order = place(market, side, price, lots as u64, TimeInForce::Ioc);
        let retail = self.frontend.is_some() && self.rng.chance(0.9);
        let Some(reply) = self.send(i, vec![order], retail) else {
            return;
        };
        self.stats.takers += 1;
        let parked_retail = reply["events"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|e| e["type"] == "TxParked" && e["detail"].as_str().is_some_and(|d| d.contains("Retail")));
        self.stats.retail += parked_retail as u32;
        self.count_refusals(&reply, &["StaleNonce"]);
    }

    fn expire(&mut self, now: Instant) {
        for i in 0..self.accounts.len() {
            let a = &mut self.accounts[i];
            let mut actions = Vec::new();
            a.resting.retain(|o| {
                if now < o.expires || actions.len() >= 16 {
                    return true;
                }
                actions.push(Action::Cancel {
                    market: o.market,
                    order_id: o.id,
                });
                false
            });
            if actions.is_empty() {
                continue;
            }
            self.stats.expired += actions.len() as u32;
            if let Some(reply) = self.send(i, actions, false) {
                self.count_refusals(&reply, &["StaleNonce", "UnknownOrder"]);
            }
        }
    }

    fn work_parent(&mut self, now: Instant) {
        let Some(i) = self.role(Role::Parent) else { return };
        let median = self.median_usd();
        let Some(p) = &self.parent else {
            if now < self.next_parent {
                return;
            }
            self.next_parent = now + Duration::from_secs_f64(self.rng.exponential(PARENT_EVERY_S / self.rate));
            let (_, Some(market)) = self.intensity(now) else { return };
            let lean = self.room(i, market, WIDE_CAP_X).2;
            self.parent = Some(Parent {
                market,
                buy: self.rng.chance(0.5 - 0.5 * lean),
                left_usd: self.rng.range(PARENT_X.0, PARENT_X.1) * median,
                next: now,
            });
            return;
        };
        if now < p.next {
            return;
        }
        let (market, buy, left) = (p.market, p.buy, p.left_usd);
        let (room_buy, room_sell, _) = self.room(i, market, WIDE_CAP_X);
        let room = if buy { room_buy } else { room_sell };
        let mk = &self.markets[&market];
        let (true, Some(bid), Some(ask)) = (mk.live() && room > 0, mk.bid, mk.ask) else {
            self.parent = None;
            return;
        };
        if self.accounts[i].margin_use > MARGIN_STOP {
            self.parent = None;
            return;
        }
        let usd = left.min(self.rng.range(CHILD_X.0, CHILD_X.1) * median);
        let lots = ((usd / mk.usd_per_lot().max(1e-9)).round() as i64).clamp(1, room);
        let through = ((mk.mark as f64 * CHILD_THROUGH_BPS / 1e4).round() as u64).max(2);
        let (side, price) = if buy {
            (Side::Bid, ask + through)
        } else {
            (Side::Ask, bid.saturating_sub(through).max(1))
        };
        let next = now + Duration::from_secs_f64(self.rng.exponential(CHILD_EVERY_S / self.rate));
        self.parent = (left - usd > 0.5 * median).then_some(Parent {
            market,
            buy,
            left_usd: left - usd,
            next,
        });
        self.markets.get_mut(&market).expect("market").excite += 0.5 * BRANCH / CLUSTER_S;
        if let Some(reply) = self.send(
            i,
            vec![place(market, side, price, lots as u64, TimeInForce::Ioc)],
            false,
        ) {
            self.stats.children += 1;
            self.count_refusals(&reply, &["StaleNonce"]);
        }
    }

    fn arb(&mut self, market: MarketId, now: Instant) {
        let Some(i) = self.role(Role::Arb) else { return };
        let Some(mk) = self.markets.get(&market) else { return };
        let (true, Some(bid), Some(ask)) = (mk.live() && mk.index > 0, mk.bid, mk.ask) else {
            return;
        };
        if mk.arb_after.is_some_and(|t| now < t) {
            return;
        }
        let fair = mk.index;
        let edge = ((fair as f64 * ARB_EDGE_BPS * 1e-4).round() as u64).max(unit(market, mk.mark));
        let buy = if ask + edge < fair {
            true
        } else if bid > fair + edge {
            false
        } else {
            return;
        };
        let (room_buy, room_sell, lean) = self.room(i, market, WIDE_CAP_X);
        let room = if buy { room_buy } else { room_sell };
        let reduces = if buy { lean < 0.0 } else { lean > 0.0 };
        if room <= 0 || (self.accounts[i].margin_use > MARGIN_STOP && !reduces) {
            return;
        }
        let per_lot = mk.usd_per_lot().max(1e-9);
        let lots = ((ARB_X * self.median_usd() / per_lot).round() as i64).clamp(1, room);
        let (side, price) = if buy {
            (Side::Bid, fair - 1)
        } else {
            (Side::Ask, fair + 1)
        };
        self.markets.get_mut(&market).expect("market").arb_after = Some(now + ARB_PAUSE);
        if let Some(reply) = self.send(
            i,
            vec![place(market, side, price, lots as u64, TimeInForce::Ioc)],
            false,
        ) {
            self.stats.arbs += 1;
            self.count_refusals(&reply, &["StaleNonce"]);
        }
    }

    fn make(&mut self, i: usize, now: Instant) {
        let Role::Maker(maker) = self.accounts[i].role else {
            return;
        };
        let style = maker % 4;
        let median = self.median_usd();
        let mut due: Vec<(Instant, MarketId)> = self
            .markets
            .values()
            .filter(|m| m.live() && quotes_market(maker, m.id))
            .filter_map(|m| {
                let at = self.accounts[i].quotes.get(&m.id).map_or(now, |q| q.due);
                (at <= now).then_some((at, m.id))
            })
            .collect();
        due.sort();
        due.truncate(MAKER_BATCH);
        let stretched = self.accounts[i].margin_use > MARGIN_STOP;
        let mut actions: Vec<Action> = Vec::new();
        let mut plan: Vec<Planned> = Vec::new();
        for (_, market) in due {
            let (_, _, lean) = self.room(i, market, MAKER_CAP_X);
            let think = self.rng.range(MAKER_THINK_S.0, MAKER_THINK_S.1) * (1.0 + 0.5 * style as f64);
            let again = now + Duration::from_secs_f64(think);
            let size = self
                .rng
                .lognormal(MAKER_MEDIAN_X * median, MAKER_SIGMA)
                .min(TAKER_MAX_X * median);
            let mk = &self.markets[&market];
            let (Some(bid), Some(ask)) = (mk.bid, mk.ask) else {
                continue;
            };
            let (fair, u) = (mk.fair(), unit(market, mk.mark));
            let half = mk.half_ticks(style);
            let signal = if style == 3 {
                (0.4 * mk.momentum).clamp(-2.0, 2.0) * MAKER_HALF_BPS[3] * fair as f64 * 1e-4
            } else {
                0.0
            };
            let center = fair as f64 - lean * half * MAKER_SKEW[style] + signal;
            let mut b = ((center - half).round().max(1.0) as u64).min(ask.saturating_sub(1));
            let mut a = ((center + half).round() as u64).max(bid + 1);
            if style == 0 {
                b = b.max((bid + u).min(fair.saturating_sub(u))).min(ask.saturating_sub(1));
                a = a.min(ask.saturating_sub(u).max(fair + u)).max(bid + 1);
            }
            let want_bid = lean < 0.7 && !(stretched && lean >= 0.0) && b > 0 && b < a;
            let want_ask = lean > -0.7 && !(stretched && lean <= 0.0) && b < a;
            let keep = (half / 3.0).max(u as f64);
            if let Some(q) = self.accounts[i].quotes.get_mut(&market) {
                let same = |have: u64, want: bool, px: u64| {
                    if want {
                        have > 0 && (have.abs_diff(px) as f64) <= keep
                    } else {
                        have == 0
                    }
                };
                if same(q.bid, want_bid, b) && same(q.ask, want_ask, a) {
                    q.due = again;
                    continue;
                }
            }
            let qty = ((size / mk.usd_per_lot().max(1e-9)).round() as u64).max(1);
            actions.push(Action::CancelAll { market: Some(market) });
            let mut post = |want: bool, side: Side, px: u64| {
                want.then(|| {
                    actions.push(place(market, side, px, qty, TimeInForce::PostOnly));
                    actions.len() - 1
                })
            };
            let (bi, ai) = (post(want_bid, Side::Bid, b), post(want_ask, Side::Ask, a));
            plan.push(Planned {
                market,
                bid: (bi, b),
                ask: (ai, a),
            });
            self.accounts[i].quotes.insert(
                market,
                Quote {
                    bid: 0,
                    ask: 0,
                    fair,
                    due: again,
                },
            );
        }
        let a = &self.accounts[i];
        let account = a.trader.account;
        if actions.is_empty() {
            let quoting = a.quotes.values().any(|q| q.bid > 0 || q.ask > 0);
            let idle = a.last_tx.elapsed().as_millis() as u32 >= DEAD_MAN_MS / 3;
            if quoting && idle {
                self.send(
                    i,
                    vec![Action::DeadMan {
                        timeout_ms: Some(DEAD_MAN_MS),
                    }],
                    false,
                );
            }
            return;
        }
        actions.push(Action::DeadMan {
            timeout_ms: Some(DEAD_MAN_MS),
        });
        let Some(reply) = self.send(i, actions, false) else {
            return;
        };
        self.stats.requotes += plan.len() as u32;
        let events = reply["events"].as_array().cloned().unwrap_or_default();
        for Planned {
            market,
            bid: (bi, b),
            ask: (ai, a),
        } in plan
        {
            let q = self.accounts[i].quotes.get_mut(&market).expect("planned");
            let on = |at: Option<usize>, px: u64| at.and_then(|n| rested(&events, n)).map_or(0, |_| px);
            (q.bid, q.ask) = (on(bi, b), on(ai, a));

            if (bi.is_some() && q.bid == 0) || (ai.is_some() && q.ask == 0) {
                q.due = q.due.min(now + 4 * react(style, account));
            }
        }
        self.count_refusals(&reply, &["StaleNonce", "PostOnlyWouldCross"]);
    }

    fn report(&mut self, secs: f64) {
        let s = std::mem::take(&mut self.stats);
        let usd = |a: &Account, part: fn(i64) -> i64| -> f64 {
            a.position
                .iter()
                .map(|(m, p)| part(*p) as f64 * self.markets.get(m).map_or(0.0, |m| m.usd_per_lot()))
                .sum()
        };
        let group = |want: fn(Role) -> bool| -> (f64, f64) {
            self.accounts
                .iter()
                .filter(|a| want(a.role))
                .fold((0.0, 0.0), |(l, sh), a| {
                    (l + usd(a, |p| p.max(0)), sh + usd(a, |p| p.min(0)))
                })
        };
        let (rl, rs) = group(|r| r == Role::Retail);
        let (ml, ms) = group(|r| matches!(r, Role::Maker(_)));
        let (ol, os) = group(|r| matches!(r, Role::Parent | Role::Arb));
        let quotes: usize = self
            .accounts
            .iter()
            .flat_map(|a| a.quotes.values())
            .map(|q| (q.bid > 0) as usize + (q.ask > 0) as usize)
            .sum();
        let resting: usize = self.accounts.iter().map(|a| a.resting.len()).sum();
        let margin = self.accounts.iter().map(|a| a.margin_use).fold(0.0, f64::max);
        let equity = self.accounts.iter().map(|a| a.equity_usd).fold(f64::INFINITY, f64::min);
        let refused = if self.refusal_log.is_empty() {
            String::new()
        } else {
            format!(" {:?}", std::mem::take(&mut self.refusal_log))
        };
        let k = |v: f64| format!("{:+.0}k", v / 1e3);
        println!(
            "flow {secs:.0}s: retail {} takers ({} Retail class) and {} rested ({} expired, {} live), {} fills ${:.0} | \
             makers {} requotes, {} quotes live, {} fills | parent {} children | fast taker {} | \
             long/short retail {}/{} makers {}/{} other {}/{} | refused {}{refused} errors {} | \
             submit {:.1} ms average over {} | margin use max {:.1}% min equity ${:.0}k top-ups {} liquidations {}",
            s.takers,
            s.retail,
            s.passive,
            s.expired,
            resting,
            s.taker_fills,
            s.volume_usd,
            s.requotes,
            quotes,
            s.maker_fills,
            s.children,
            s.arbs,
            k(rl),
            k(rs),
            k(ml),
            k(ms),
            k(ol),
            k(os),
            s.refused,
            s.errors,
            s.send_ms / s.sends.max(1) as f64,
            s.sends,
            margin * 100.0,
            equity / 1e3,
            s.top_ups,
            self.liquidations,
        );
    }
}

fn frontend_key(keys: &Path) -> Option<SecretKey> {
    let seed = std::fs::read_to_string(keys.join("frontend.seed")).ok()?;
    Some(SecretKey::from_seed(&hex::decode(seed.trim()).ok()?))
}

fn write_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(contents)?;
    f.sync_all()?;
    drop(f);
    restrict_to_owner(&tmp)?;
    std::fs::rename(&tmp, path)
}

#[cfg(windows)]
fn restrict_to_owner(path: &Path) -> std::io::Result<()> {
    let user = std::env::var("USERNAME").map_err(|_| std::io::Error::other("USERNAME is not set"))?;
    let who = match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{d}\\{user}"),
        _ => user,
    };
    let ok = std::process::Command::new("icacls")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &format!("{who}:F")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        Ok(())
    } else {
        let _ = std::fs::remove_file(path);
        Err(std::io::Error::other(
            "could not restrict it to the current user (icacls)",
        ))
    }
}

#[cfg(not(windows))]
fn restrict_to_owner(_: &Path) -> std::io::Result<()> {
    Ok(())
}

fn main() {
    let base = arg("--node").unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data/node".into()));
    let rate: f64 = arg("--rate")
        .and_then(|r| r.parse().ok())
        .filter(|r: &f64| *r > 0.0)
        .unwrap_or(1.0);
    let count =
        |name: &str, default: usize, max: usize| arg(name).and_then(|r| r.parse().ok()).unwrap_or(default).min(max);
    let paced = std::env::args().any(|a| a == "--paced");
    let focus = arg("--market").map(|x| x.parse::<MarketId>().expect("--market requires a market ID"));
    let makers = if paced { 0 } else { count("--makers", 6, 12) };
    let retail = count("--retail", if paced { 3 } else { 32 }, 96).max(1);
    let pool_usd: f64 = arg("--pool")
        .and_then(|r| r.parse().ok())
        .filter(|r: &f64| r.is_finite() && *r >= 0.0)
        .unwrap_or(POOL_USD);
    let keys = arg("--keys").map_or_else(|| data.join("keys"), PathBuf::from);
    let node = Node::new(&base);
    let frontend = frontend_key(&keys);
    if frontend.is_none() {
        eprintln!(
            "no front-end key in {}: every order will be Standard",
            keys.join("frontend.seed").display()
        );
    }
    let start = Instant::now();
    let mut flow = Flow {
        window: nd_mm::ProofWindow::follow(&base, paced),
        node,
        path: data.join(if paced { "flow-paced.json" } else { "flow.json" }),
        frontend,
        rng: Rng::from_clock(),
        rate,
        markets: BTreeMap::new(),
        accounts: Vec::new(),
        stats: Stats::default(),
        refusal_log: BTreeMap::new(),
        liquidations: 0,
        parent: None,
        next_parent: start + Duration::from_secs(5),
    };
    flow.open_accounts(makers, retail);
    flow.fund_pool(pool_usd);

    for i in 0..flow.accounts.len() {
        flow.poll(i);
        let timeout_ms = match flow.accounts[i].role {
            Role::Maker(_) => DEAD_MAN_MS,
            Role::Retail => RETAIL_DEAD_MAN_MS,
            Role::Parent | Role::Arb => continue,
        };
        flow.send(
            i,
            vec![
                Action::CancelAll { market: None },
                Action::DeadMan {
                    timeout_ms: Some(timeout_ms),
                },
            ],
            false,
        );
    }
    let (tx, rx) = mpsc::channel();
    {
        let base = base.clone();
        std::thread::spawn(move || stream(base, tx));
    }
    if paced {
        println!("flow: proof-paced retail arrivals from {retail} accounts, market {focus:?}, on {base}");
    } else {
        println!(
            "flow: about {:.1} retail orders a second over all markets, in bursts, from {retail} accounts; {makers} competing makers, parent orders and a fast taker, on {base}",
            ARRIVALS_PER_S * rate / (1.0 - BRANCH),
        );
    }

    let mut ceiling = 0.0;
    let mut next_arrival = start + Duration::from_secs(2);
    let mut next_pass = start + Duration::from_secs(2);
    let mut next_poll = start;
    let mut next_report = start + Duration::from_secs(10);
    let (mut poll_turn, mut last_report) = (0usize, start);
    loop {
        let now = Instant::now();
        let parent_due = if paced {
            next_report
        } else {
            flow.parent.as_ref().map_or(flow.next_parent, |p| p.next)
        };
        let due = next_arrival
            .min(next_pass)
            .min(next_poll)
            .min(next_report)
            .min(parent_due);
        let mut moved: Vec<MarketId> = Vec::new();
        let first = rx.recv_timeout(due.saturating_duration_since(now));
        for m in first.into_iter().chain(std::iter::from_fn(|| rx.try_recv().ok())) {
            if let Msg::Book(markets) = &m {
                moved = markets
                    .iter()
                    .filter_map(|v| Some(v["id"].as_u64()? as MarketId))
                    .collect();
            }
            flow.on_msg(m);
        }
        if let Some(id) = focus {
            flow.markets.retain(|market, _| *market == id);
            moved.retain(|market| *market == id);
        }
        let now = Instant::now();
        if !paced {
            for market in moved {
                flow.arb(market, now);
            }
        }
        if now >= next_arrival {
            let (total, market) = flow.intensity(now);
            if let (Some(market), true) = (market, ceiling > 0.0 && flow.rng.chance(total / ceiling))
                && flow.window.ready()
            {
                flow.retail_order(market, now);
            }
            ceiling = flow.intensity(now).0;
            let wait = if ceiling > 0.0 {
                flow.rng.exponential(1.0 / ceiling).min(2.0)
            } else {
                0.5
            };
            next_arrival = now + Duration::from_secs_f64(wait);
        }
        if !paced {
            flow.work_parent(now);
        }
        if now >= next_pass {
            for i in 0..flow.accounts.len() {
                flow.make(i, now);
            }
            flow.expire(now);
            next_pass = now + MAKER_PASS;
        }
        if now >= next_poll {
            flow.poll(poll_turn % flow.accounts.len());
            poll_turn += 1;
            next_poll = now + Duration::from_millis(4_000 / flow.accounts.len() as u64);
        }
        if now >= next_report {
            flow.report(last_report.elapsed().as_secs_f64());
            last_report = now;
            next_report = now + Duration::from_secs(10);
        }
    }
}
