use super::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};

const AGENT: AccountId = 1;
const LIMIT: i64 = 250;
const START: u64 = 500_000;
const CAP: i64 = 1000;

fn number(v: &Value, name: &str, default: u64, low: u64, high: u64) -> Result<u64, String> {
    let n = match v.get(name) {
        None => default,
        Some(x) => x.as_u64().ok_or_else(|| format!("expected unsigned {name}"))?,
    };
    if !(low..=high).contains(&n) {
        return Err(format!("{name} outside {low}..={high}"));
    }
    Ok(n)
}

enum Job {
    Clock,
    Think(AccountId),
    Replace(AccountId, u64, u64, u64, u64),
    Trade(AccountId, Side, u64, u64, bool),
    Expire(AccountId, u64),
    Flatten,
}
fn limit(side: Side, price: u64, qty: u64, client_id: u64) -> Action {
    Action::Place(NewOrder {
        market: MARKET,
        side,
        price,
        qty,
        tif: TimeInForce::PostOnly,
        kind: OrderKind::Limit,
        stp: StpMode::CancelTaker,
        client_id,
        reduce_only: false,
    })
}
fn cancel() -> Action {
    Action::CancelAll { market: Some(MARKET) }
}

struct Arena {
    sim: Sim<'static>,
    pool: PoolMm,
    jobs: BTreeMap<(u64, u64), Job>,
    serial: u64,
    decision: u64,
    horizon: u64,
    step: u64,
    send: u64,
    feed: u64,
    ack: u64,
    makers: u32,
    retail: u32,
    delay: u64,
    volatile: bool,
    rate: f64,
    noise: Rng,
    flow: Rng,
    maker_rng: Vec<Rng>,
    fundamental: f64,
    impact: f64,
    excitation: f64,
    bias: f64,
    parent: i64,
    price: u64,
    momentum: f64,
    vol: f64,
    fees: f64,
    risk: f64,
    fees_paid: f64,
    initial: f64,
    prior: f64,
    high: f64,
    drawdown: f64,
    maker_volume: Vec<u64>,
    signed_volume: i64,
    volume: u64,
    trades: u64,
    rejects: u64,
    last_ack: u64,
    peak: i64,
    cancels: u64,
    posts: u64,
    takers: u64,
    next_book: u64,
    next_private: u64,
    books: VecDeque<Value>,
    accounts: VecDeque<(Value, i64, f64)>,
    replay: Vec<(u64, u64)>,
    replay_i: usize,
}
impl Arena {
    fn new(v: &Value) -> Result<Self, String> {
        let seed = number(v, "seed", 1, 0, u64::MAX)?;
        let makers = number(v, "competing_makers", 6, 0, 32)? as u32;
        let retail = number(v, "retail_agents", 64, 1, 1000)? as u32;
        let step = number(v, "step_us", 20_000, 100, 1_000_000)?;
        let horizon = START + number(v, "duration_ms", 60_000, 1, 3_600_000)? * 1000;
        let send = number(v, "latency_us", 500, 0, 200_000)?;
        let feed = number(v, "feed_us", 500, 0, 200_000)?;
        let ack = number(v, "ack_us", 500, 0, 200_000)?;
        let delay = number(v, "taker_delay_ms", 100, 0, 1000)?;
        let volatile = match v.get("regime").and_then(Value::as_str).unwrap_or("normal") {
            "normal" => false,
            "volatile" => true,
            _ => return Err("regime must be normal or volatile".into()),
        };
        let rate = number(v, "orders_per_s", 32, 1, 300)? as f64;
        let fees = number(v, "fee_ppm", 0, 0, 1000)? as f64 / 1e6;
        let risk = number(v, "inventory_penalty", 25, 0, 10000)? as f64;
        let mut replay = Vec::new();
        if let Some(history) = v.get("prices") {
            for row in history.as_array().ok_or("prices must be an array")? {
                let t = row[0]
                    .as_u64()
                    .filter(|t| *t <= 3_600_000)
                    .ok_or("bad price timestamp")?
                    * 1000
                    + START;
                let px = row[1]
                    .as_u64()
                    .filter(|p| (50_000..=150_000).contains(p))
                    .ok_or("bad price")?;
                if replay.last().is_some_and(|&(prev, _)| prev >= t) {
                    return Err("price times must increase".into());
                }
                replay.push((t, px));
            }
            if replay.first() != Some(&(START, 100_000)) {
                return Err("start replay at [0,100000]".into());
            }
        }
        let mut kinds = vec![Kind::Pool, Kind::Retail];
        kinds.extend(vec![Kind::Momentum; makers as usize]);
        kinds.extend(vec![Kind::Retail; retail as usize]);
        kinds.extend([Kind::Arb, Kind::Sweeper]);
        let mut sim = venue(&[], delay as u32, kinds);
        let initial = sim.engine.store.ledger(AGENT).unwrap().cash() as f64;
        let mut rng = nd_mm::rng::Rng::new(seed ^ 0x5eed);
        let shape = nd_mm::pool::shape_at(
            MARKET,
            START_PRICE as u64,
            nd_mm::pool::profile(MARKET, "crypto"),
            50_000.,
        );
        sim.tx(
            T0,
            POOL,
            vec![Action::SetMmp {
                market: MARKET,
                config: Some(nd_mm::pool::mmp_config(&shape)),
            }],
            false,
        );
        let pool = PoolMm {
            st: PoolMarket::with_shape(shape, Tuning::default(), &mut rng, T0),
            rng,
            last_send: 0,
            rejects: 0,
            reasons: Default::default(),
            retry_at: 0,
        };
        let mut a = Self {
            sim,
            pool,
            jobs: BTreeMap::new(),
            serial: 0,
            decision: START,
            horizon,
            step,
            send,
            feed,
            ack,
            makers,
            retail,
            delay,
            volatile,
            rate,
            noise: Rng::new(seed ^ 0x3411),
            flow: Rng::new(seed ^ 0x1578),
            maker_rng: (0..makers).map(|i| Rng::new(seed ^ mix(i as u64 + 100))).collect(),
            fundamental: START_PRICE,
            impact: 0.,
            excitation: 0.,
            bias: 0.,
            parent: 0,
            price: 100_000,
            momentum: 0.,
            vol: 0.,
            fees,
            risk,
            fees_paid: 0.,
            initial,
            prior: 0.,
            high: 0.,
            drawdown: 0.,
            maker_volume: vec![0; makers as usize + 2],
            signed_volume: 0,
            volume: 0,
            trades: 0,
            rejects: 0,
            last_ack: 0,
            peak: 0,
            cancels: 0,
            posts: 0,
            takers: 0,
            replay,
            replay_i: 0,
            next_book: START - feed,
            next_private: START - ack,
            books: VecDeque::new(),
            accounts: VecDeque::new(),
        };
        a.at(0, Job::Clock);
        for id in 2..makers + 2 {
            a.at(10_000 + id as u64 * 83, Job::Think(id));
        }
        Ok(a)
    }
    fn at(&mut self, t: u64, job: Job) {
        self.serial += 1;
        self.jobs.insert((t, self.serial), job);
    }
    fn observe_events(&mut self, t: u64, agent: bool) {
        for record in &self.sim.last {
            match record.event {
                Event::Fill {
                    maker_account,
                    taker_account,
                    taker_side,
                    qty,
                    price,
                    ..
                } => {
                    let sign = if taker_side == Side::Bid { 1 } else { -1 };
                    self.signed_volume += sign * qty as i64;
                    self.volume += qty;
                    self.trades += 1;
                    if t >= START
                        && let Some(v) = self.maker_volume.get_mut(maker_account as usize)
                    {
                        *v += qty;
                    }
                    if maker_account == AGENT || taker_account == AGENT {
                        self.fees_paid += price as f64 * qty as f64 * self.fees;
                    }
                    self.impact = (self.impact + sign as f64 * qty as f64 * 0.013).clamp(-60., 60.);
                }
                Event::OrderCancelled { .. } => self.cancels += 1,
                Event::OrderRested { .. } => self.posts += 1,
                Event::TxRejected { .. } | Event::ActionRejected { .. } if agent => self.rejects += 1,
                _ => {}
            }
        }
        self.peak = self.peak.max(self.sim.position(AGENT).abs());
    }
    fn tx(&mut self, t: u64, id: AccountId, actions: Vec<Action>, retail: bool) {
        self.sim.tx(T0 + t / 1000, id, actions, retail);
        self.observe_events(t, id == AGENT);
        if id == AGENT {
            self.last_ack = t;
        }
    }
    fn clock(&mut self, t: u64) {
        let tick = T0 + t / 1000;
        if self.sim.engine.next_due().is_some_and(|d| d < tick) {
            self.sim.apply(tick, EntryBody::Tick);
            self.observe_events(t, false);
        }
        self.impact *= 0.999;
        if self.replay.is_empty() {
            let jump = self.noise.unit() < if self.volatile { 0.0006 } else { 0.00008 };
            let scale = if jump {
                30.
            } else if self.volatile {
                0.65
            } else {
                0.21
            };
            self.fundamental = (self.fundamental + scale * self.noise.normal()).clamp(50_000., 150_000.);
        } else {
            while let Some(&(time, px)) = self.replay.get(self.replay_i) {
                if time > t {
                    break;
                }
                self.fundamental = px as f64;
                self.replay_i += 1;
            }
        }
        let px = (self.fundamental + self.impact).round() as u64;
        let diff = px as f64 - self.price as f64;
        self.momentum = self.momentum * 0.995 + diff;
        self.vol = self.vol * 0.995 + diff.abs() * 0.005;
        self.price = px;
        if t.is_multiple_of(100_000) {
            self.sim.apply(
                tick,
                EntryBody::Oracle(SignedPriceBatch {
                    batch: PriceBatch {
                        timestamp_ms: tick,
                        prices: vec![OraclePrice {
                            market: MARKET,
                            price: px,
                        }],
                    },
                    sig: [0; 64],
                }),
            );
            self.observe_events(t, false);
        }
        let seq = self.sim.seq;
        self.pool.step(&mut self.sim, tick, 5);
        if self.sim.seq != seq {
            self.observe_events(t, false);
        }

        self.sim.fills.clear();
        self.sim.apply_ns.clear();
        self.retail_flow(t);
        self.at(t + 1000, Job::Clock);
    }
    fn touch(&mut self) -> (u64, u64) {
        (
            self.sim.best(BookSide::LitBid).unwrap_or(self.price - 10),
            self.sim.best(BookSide::LitAsk).unwrap_or(self.price + 10),
        )
    }
    fn retail_flow(&mut self, t: u64) {
        self.excitation *= 0.99;
        self.bias *= 0.996;
        let end = 2 + self.makers + self.retail;
        if self.flow.unit() < (self.rate + self.excitation).min(850.) / 1000. {
            self.excitation = (self.excitation + 3.5).min(600.);
            let id = self.flow.range((2 + self.makers) as u64, (end - 1) as u64) as u32;
            let inv = self.sim.position(id) as f64;
            let p = (0.5 + self.bias * 0.22 + 0.16 * (self.momentum / 4.).tanh() - inv / 1800.).clamp(0.04, 0.96);
            let buy = self.flow.unit() < p;
            self.bias = 0.75 * self.bias + if buy { 0.25 } else { -0.25 };
            let qty = (11. * (self.flow.normal() * 1.2).exp()).round().clamp(1., 350.) as u64;
            let (bid, ask) = self.touch();
            let arrival = t + self.flow.range(500, 40_000);
            if self.flow.unit() < 0.24 {
                let gap = self.flow.range(0, 12);
                let life = self.flow.range(100_000, 4_000_000);
                self.at(
                    arrival,
                    Job::Replace(
                        id,
                        bid.saturating_sub(gap),
                        ask + gap,
                        if buy { qty } else { 0 },
                        if buy { 0 } else { qty },
                    ),
                );
                self.at(arrival + life, Job::Expire(id, arrival));
            } else {
                let through = self.flow.range(5, 45);
                self.at(
                    arrival,
                    Job::Trade(
                        id,
                        if buy { Side::Bid } else { Side::Ask },
                        if buy {
                            ask + through
                        } else {
                            bid.saturating_sub(through).max(1)
                        },
                        qty,
                        true,
                    ),
                );
            }
        }

        if self.parent == 0 && self.flow.unit() < 0.0005 {
            self.parent = self.flow.range(200, 1500) as i64 * if self.flow.unit() < 0.5 { 1 } else { -1 };
        }
        if self.parent != 0 && self.flow.unit() < 0.012 {
            let qty = self.parent.unsigned_abs().min(self.flow.range(20, 110));
            let buy = self.parent > 0;
            self.parent -= self.parent.signum() * qty as i64;
            self.at(
                t + 3000,
                Job::Trade(
                    end + 1,
                    if buy { Side::Bid } else { Side::Ask },
                    if buy { self.price + 60 } else { self.price - 60 },
                    qty,
                    false,
                ),
            );
        }

        if (t / 1000).is_multiple_of(self.delay + 5) {
            let (bid, ask) = self.touch();
            if ask + 1 < self.price {
                self.at(t + 180, Job::Trade(end, Side::Bid, self.price - 1, 50, false));
            } else if bid > self.price + 1 {
                self.at(t + 180, Job::Trade(end, Side::Ask, self.price + 1, 50, false));
            }
        }
    }
    fn think(&mut self, t: u64, id: AccountId) {
        let (bid, ask) = self.touch();
        let inv = self.sim.position(id);
        let rng = &mut self.maker_rng[(id - 2) as usize];
        let style = (id - 2) % 4;
        let half = match style {
            0 => 2.,
            1 => 4.,
            2 => 5. + self.vol * 14.,
            _ => 3.,
        };
        let skew = inv as f64 / if style == 1 { 18. } else { 40. };
        let signal = if style == 3 { self.momentum * 0.4 } else { 0. };
        let center = (self.price as f64 - skew + signal).round() as u64;
        let mut b = center.saturating_sub(half as u64).min(ask.saturating_sub(1));
        let mut a = (center + half as u64).max(bid + 1);
        if style == 0 {
            b = b
                .max(bid.saturating_add(1).min(self.price.saturating_sub(1)))
                .min(ask - 1);
            a = a.min(ask.saturating_sub(1).max(self.price + 1)).max(bid + 1);
        }
        let qty = rng.range(8, 45);
        let reaction = rng.range(150, 750) + style as u64 * 550;
        let next = t + rng.range(5000, 22_000) * (1 + style as u64);
        if b < a {
            self.at(t + reaction, Job::Replace(id, b, a, qty, qty));
        }
        self.at(next, Job::Think(id));
    }
    fn perform(&mut self, t: u64, job: Job) {
        match job {
            Job::Clock => self.clock(t),
            Job::Think(id) => self.think(t, id),
            Job::Replace(id, b, a, bq, aq) => {
                let pos = self.sim.position(id);
                let cap = if id == AGENT { LIMIT } else { CAP };
                let mut actions = vec![cancel()];
                for (side, px, qty, room) in [(Side::Bid, b, bq, cap - pos), (Side::Ask, a, aq, cap + pos)] {
                    let size = qty.min(room.max(0) as u64);
                    if size > 0 {
                        actions.push(limit(side, px, size, t * 2 + u64::from(side == Side::Ask)));
                    }
                }
                self.tx(t, id, actions, false);
            }
            Job::Expire(id, tag) => {
                if self
                    .sim
                    .engine
                    .store
                    .activity(id)
                    .is_some_and(|a| a.open_orders.iter().any(|o| o.client_id / 2 == tag))
                {
                    self.tx(t, id, vec![cancel()], false);
                }
            }
            Job::Trade(id, side, px, qty, retail) => {
                self.takers += u64::from(t >= START);
                self.tx(t, id, vec![ioc(side, px, qty)], retail);
            }
            Job::Flatten => {
                self.tx(t, AGENT, vec![cancel()], false);
                let pos = self.sim.position(AGENT);
                if pos != 0 {
                    let mut order = ioc(
                        if pos > 0 { Side::Ask } else { Side::Bid },
                        if pos > 0 { self.price - 120 } else { self.price + 120 },
                        pos.unsigned_abs(),
                    );
                    if let Action::Place(o) = &mut order {
                        o.reduce_only = true;
                    }
                    self.tx(t, AGENT, vec![order], false);
                }
            }
        }
    }
    fn advance(&mut self, t: u64) {
        while self.jobs.first_key_value().is_some_and(|(&(time, _), _)| time <= t) {
            let ((time, _), job) = self.jobs.pop_first().unwrap();
            self.perform(time, job);
        }
    }
    fn action(&mut self, v: &Value) -> Result<(), String> {
        if self.decision >= self.horizon {
            return Err("episode ended, reset required".into());
        }
        let t = self.decision + self.send;
        let job = match v["op"].as_str() {
            Some("hold") => None,
            Some("cancel") => Some(Job::Replace(AGENT, 0, 0, 0, 0)),
            Some("flatten") => Some(Job::Flatten),
            Some("quote") => {
                let b = number(v, "bid", 0, 0, 10_000_000)?;
                let a = number(v, "ask", 0, 0, 10_000_000)?;
                let bq = number(v, "bid_qty", 0, 0, LIMIT as u64)?;
                let aq = number(v, "ask_qty", 0, 0, LIMIT as u64)?;
                if (bq > 0 && b == 0) || (aq > 0 && a == 0) || (bq > 0 && aq > 0 && b >= a) {
                    return Err("invalid quote prices".into());
                }
                Some(Job::Replace(AGENT, b, a, bq, aq))
            }
            _ => return Err("expected reset, hold, quote, cancel or flatten".into()),
        };
        if let Some(j) = job {
            self.at(t, j);
        }
        self.decision = (self.decision + self.step).min(self.horizon);
        Ok(())
    }
    fn public(&mut self) -> Value {
        let engine = &mut self.sim.engine;
        json!({"bids":engine.depth(MARKET,Side::Bid,false,5),"asks":engine.depth(MARKET,Side::Ask,false,5),
            "mark":engine.mark(MARKET).unwrap_or(100_000),"signed_volume":self.signed_volume,
            "volume":self.volume,"trades":self.trades,"posts":self.posts,"cancels":self.cancels})
    }
    fn private(&mut self) -> (Value, i64, f64) {
        let store = &mut self.sim.engine.store;
        let l = store.ledger(AGENT).unwrap();
        let pos = l.position(MARKET);
        let cash = l.cash();
        let live = store.activity(AGENT).unwrap().open_orders.clone();
        let orders: Vec<_> = live
            .iter()
            .filter_map(|o| {
                store.book_get(&o.key).map(|rest| {
                    json!([
                        if o.key.book.side() == Side::Bid { 1 } else { -1 },
                        o.key.price(),
                        rest.remaining
                    ])
                })
            })
            .collect();
        let pending: i128 = self
            .sim
            .engine
            .position_margins(AGENT)
            .iter()
            .map(|m| m.pending_funding as i128)
            .sum();
        let basis = ((cash + pending) as f64 - self.initial) / QPTL - self.fees_paid;
        (
            json!({"inventory":pos,"open":orders,"rejected":self.rejects,"last_ack_us":self.last_ack.checked_sub(START),
            "maker_lots":self.maker_volume[1],"fees":self.fees_paid}),
            pos,
            basis,
        )
    }
    fn observation(&mut self, reset: bool) -> Value {
        let done = self.decision == self.horizon;

        let public_t = if done { self.decision } else { self.decision - self.feed };
        let private_t = if done { self.decision } else { self.decision - self.ack };
        let (book, (account, pos, cash)) = if done {
            self.advance(self.horizon);
            (self.public(), self.private())
        } else {
            while self.next_book.min(self.next_private) <= public_t.max(private_t) {
                let t = self.next_book.min(self.next_private);
                self.advance(t);
                if t == self.next_book {
                    let view = self.public();
                    self.books.push_back(view);
                    self.next_book += self.step;
                }
                if t == self.next_private {
                    let view = self.private();
                    self.accounts.push_back(view);
                    self.next_private += self.step;
                }
            }
            (self.books.pop_front().unwrap(), self.accounts.pop_front().unwrap())
        };
        let mark = book["mark"].as_u64().unwrap() as f64;
        let pnl = cash + pos as f64 * mark;
        self.high = self.high.max(pnl);
        self.drawdown = self.drawdown.max(self.high - pnl);
        let penalty = if reset {
            0.
        } else {
            self.risk
                * (pos as f64 / LIMIT as f64).powi(2)
                * (((self.decision - START - 1) % self.step + 1) as f64 / 1e6)
        };
        let exit = if done {
            pos.unsigned_abs() as f64 * mark * (0.0002 + self.fees)
        } else {
            0.
        };
        let reward = pnl - self.prior - penalty - exit;
        self.prior = pnl;
        let mut v = json!({"time_us":self.decision-START,"book_us":public_t as i64-START as i64,
            "account_us":private_t as i64-START as i64,"book":book,"account":account,
            "pnl":pnl,"reward":reward,"penalty":penalty,"exit_cost":exit,"done":done});
        if done {
            v["summary"] = json!({"max_inventory":self.peak,"drawdown":self.drawdown,
            "pool_lots":self.maker_volume[0],"competitor_lots":&self.maker_volume[2..],
            "taker_orders":self.takers,"net_exit":pnl-exit});
        }
        v
    }
}

fn request(state: &mut Option<Arena>, v: &Value) -> Result<Value, String> {
    if v["op"] == "reset" {
        let mut a = Arena::new(v)?;
        let obs = a.observation(true);
        *state = Some(a);
        Ok(obs)
    } else {
        let a = state.as_mut().ok_or("reset required")?;
        a.action(v)?;
        Ok(a.observation(false))
    }
}

pub(super) fn serve() {
    let mut state = None;
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let response = serde_json::from_str(&line)
            .map_err(|e| e.to_string())
            .and_then(|v| request(&mut state, &v))
            .unwrap_or_else(|e| json!({"error":e}));
        if writeln!(out, "{response}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directional_latency_and_distinct_quote_ids() {
        let mut a = Arena::new(&json!({"seed":21,"competing_makers":2,"retail_agents":5,
            "step_us":500,"duration_ms":50,"latency_us":750,"feed_us":100,"ack_us":2000}))
        .unwrap();
        a.observation(true);
        a.action(&json!({"op":"quote","bid":99500,"ask":100500,"bid_qty":10,"ask_qty":10}))
            .unwrap();
        for n in 1..=6 {
            if n > 1 {
                a.action(&json!({"op":"hold"})).unwrap();
            }
            let obs = a.observation(false);
            assert_eq!(obs["account"]["rejected"], 0);
            if n < 6 {
                assert!(obs["account"]["last_ack_us"].is_null());
            } else {
                assert_eq!(obs["account"]["last_ack_us"], 750);
                assert_eq!(obs["account"]["open"].as_array().unwrap().len(), 2);
            }
        }
    }

    #[test]
    fn paired_paths_compete_and_account_for_terminal_cost() {
        let config = json!({"seed":25,"duration_ms":5000,"retail_agents":12,"competing_makers":6,"fee_ppm":10});
        let mut a = Arena::new(&config).unwrap();
        let mut b = Arena::new(&config).unwrap();
        let mut obs = a.observation(true);
        assert_eq!(obs, b.observation(true));
        let mut total = 0.;
        while obs["done"] == false {
            let bid = obs["book"]["bids"][0][0].as_u64().unwrap();
            let ask = obs["book"]["asks"][0][0].as_u64().unwrap();
            let d = u64::from(ask > bid + 2);
            let cmd = json!({"op":"quote","bid":bid+d,"ask":ask-d,"bid_qty":40,"ask_qty":40});
            a.action(&cmd).unwrap();
            b.action(&cmd).unwrap();
            obs = a.observation(false);
            assert_eq!(obs, b.observation(false));
            total += obs["reward"].as_f64().unwrap() + obs["penalty"].as_f64().unwrap();
        }
        assert!(a.peak <= LIMIT);
        assert!(a.maker_volume[1] > 0);
        assert!(a.maker_volume[2..].iter().filter(|v| **v > 0).count() >= 2);
        assert!((total - obs["summary"]["net_exit"].as_f64().unwrap()).abs() < 1e-6);
        assert!(a.action(&json!({"op":"hold"})).is_err());
    }

    #[test]
    fn prices_are_causal_and_invalid_quotes_do_not_advance_time() {
        let mut a = Arena::new(&json!({"seed":2,"prices":[[0,100000],[500,100120]]})).unwrap();
        let mut b = Arena::new(&json!({"seed":2,"prices":[[0,100000],[500,99870]]})).unwrap();
        assert_eq!(a.observation(true), b.observation(true));
        assert!(
            a.action(&json!({"op":"quote","bid":100,"ask":99,"bid_qty":2,"ask_qty":1}))
                .is_err()
        );
        for _ in 0..24 {
            a.action(&json!({"op":"hold"})).unwrap();
            b.action(&json!({"op":"hold"})).unwrap();
            assert_eq!(a.observation(false), b.observation(false));
        }
    }
}
