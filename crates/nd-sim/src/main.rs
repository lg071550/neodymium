mod arena;
use std::collections::VecDeque;
use std::time::Instant;

use nd_engine::records::{BookSide, Genesis, MarketConfig, Params};
use nd_engine::store::Store;
use nd_engine::{Engine, MemStore, PreVerified};
use nd_mm::pool::{PoolMarket, Tuning};
use nd_mm::{MarketMaker, MmConfig, View};
use nd_types::*;
use nd_zk::eddsa::SecretKey;

const MARKET: MarketId = 1;
const POOL: AccountId = 0;
const T0: Tick = 1_000;
const START_PRICE: f64 = 100_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Pool,
    Retail,
    Arb,
    Informed,
    Momentum,
    Sweeper,
}

const COUNTERPARTIES: [Kind; 5] = [Kind::Retail, Kind::Momentum, Kind::Arb, Kind::Informed, Kind::Sweeper];

fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)) | 1
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(mix(seed))
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
    fn normal(&mut self) -> f64 {
        let u = (1.0 - self.unit()).max(f64::MIN_POSITIVE);
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()
    }
}

#[derive(Clone)]
struct Strategy {
    name: String,
    tuning: Option<Tuning>,
}

struct Args {
    minutes: u64,
    seeds: Vec<u64>,
    delays: Vec<u32>,
    mm_latency: u64,
    oracle_lag: u64,
    trend: f64,
    momentum_rate: f64,
    classic: bool,
    strategies: Vec<Strategy>,
    verbose: bool,
    jsonl: bool,
    real: Option<String>,
    real_vol: bool,
    live_mix: bool,
    max_inventory: u64,
}

fn set(t: &mut Tuning, key: &str, v: &str) {
    let f = || {
        v.parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .unwrap_or_else(|| panic!("{key}={v}: expected finite number"))
    };
    let b = || match v {
        "1" | "true" | "yes" => true,
        "0" | "false" | "no" => false,
        _ => panic!("{key}={v}: expected boolean"),
    };
    match key {
        "improve_depth" => t.improve_depth = b(),
        "skew_bps" => t.skew_bps = f(),
        "min_half_bps" => t.min_half_bps = f(),
        "sigma_spread" => t.sigma_spread = b(),
        "half_sigma_k" => t.half_sigma_k = f(),
        "horizon_s" => t.horizon_s = f(),
        "sigma_tau_s" => t.sigma_tau_s = f(),
        "flow_bps" => t.flow_bps = f(),
        "flow_tau_s" => t.flow_tau_s = f(),
        "flow_norm_pct" => t.flow_norm_pct = f(),
        "mom_k" => t.mom_k = f(),
        "mom_tau_s" => t.mom_tau_s = f(),
        "rpi_tight" => t.rpi_tight = b(),
        "rpi_half_bps" => t.rpi_half_bps = f(),
        "tox_k" => t.tox_k = f(),
        "tox_horizon_s" => t.tox_horizon_s = f(),
        "tox_fills" => t.tox_fills = f(),
        "tox_max_bps" => t.tox_max_bps = f(),
        "learn_spread" => t.learn_spread = b(),
        "learn_epoch_s" => t.learn_epoch_s = f(),
        "learn_horizon_s" => t.learn_horizon_s = f(),
        "learn_explore" => t.learn_explore = f(),
        "learn_discount" => t.learn_discount = f(),
        other => panic!("unknown tuning key {other}"),
    }
}

fn strategy(spec: &str) -> Strategy {
    let (base, over) = spec.split_once(':').unwrap_or((spec, ""));
    let mut t = match base {
        "baseline" => Tuning::baseline(),
        "reference" => Tuning::reference(),
        "default" => Tuning::default(),
        "simple" => {
            return Strategy {
                name: "simple".into(),
                tuning: None,
            };
        }
        other => panic!("unknown strategy {other}: baseline, reference, default or simple"),
    };
    for kv in over.split(';').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or_else(|| panic!("{kv}: expected key=value"));
        set(&mut t, k.trim(), v.trim());
    }
    Strategy {
        name: spec.into(),
        tuning: Some(t),
    }
}

fn parse_args() -> Args {
    let mut a = Args {
        minutes: 10,
        seeds: vec![1],
        delays: vec![100],
        mm_latency: 5,
        oracle_lag: 60,
        trend: 3.0,
        momentum_rate: 1.0,
        classic: false,
        strategies: vec![strategy("default")],
        verbose: false,
        jsonl: false,
        real: None,
        real_vol: false,
        live_mix: false,
        max_inventory: 5_000,
    };
    let mut simple = false;
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut val = || it.next().unwrap_or_else(|| panic!("{flag} needs a value"));
        match flag.as_str() {
            "--minutes" => a.minutes = val().parse().expect("--minutes"),
            "--seed" => a.seeds = vec![val().parse().expect("--seed")],
            "--seeds" => {
                let v = val();
                a.seeds = match v.split_once('-') {
                    Some((lo, hi)) => (lo.parse().expect("--seeds")..=hi.parse().expect("--seeds")).collect(),
                    None => v.split(',').map(|s| s.trim().parse().expect("--seeds")).collect(),
                };
            }
            "--mm-latency" => a.mm_latency = val().parse().expect("--mm-latency"),
            "--oracle-lag" => a.oracle_lag = val().parse().expect("--oracle-lag"),
            "--trend" => a.trend = val().parse().expect("--trend"),
            "--momentum-rate" => a.momentum_rate = val().parse().expect("--momentum-rate"),
            "--delays" => a.delays = val().split(',').map(|s| s.trim().parse().expect("--delays")).collect(),
            "--strategies" => a.strategies = val().split(',').map(|s| strategy(s.trim())).collect(),
            "--simple-mm" => simple = true,
            "--classic-mm" => {
                simple = true;
                a.classic = true;
            }
            "--jsonl" => a.jsonl = true,
            "--verbose" => a.verbose = true,
            "--max-inventory" => a.max_inventory = val().parse().expect("--max-inventory"),
            "--real" => a.real = Some(val()),
            "--real-vol" => {
                a.real = Some(val());
                a.real_vol = true;
            }
            "--mix" => {
                a.live_mix = match val().as_str() {
                    "live" => true,
                    "full" => false,
                    other => panic!("--mix {other}: live or full"),
                }
            }
            other => panic!(
                "unknown flag {other}; flags: --minutes N --seed N --seeds A-B --mm-latency MS --oracle-lag MS --trend T \
                 --momentum-rate R --delays A,B,C --strategies S1,S2 --simple-mm --classic-mm --verbose --jsonl --real FILE --mix live|full --max-inventory LOTS"
            ),
        }
    }
    assert!(
        a.minutes > 0 && !a.seeds.is_empty(),
        "expected positive minutes and at least one seed"
    );
    assert!(
        a.trend.is_finite() && a.momentum_rate.is_finite() && a.momentum_rate >= 0.0,
        "invalid trend or momentum rate"
    );
    assert!(
        a.max_inventory <= i64::MAX as u64,
        "inventory limit exceeds signed range"
    );
    assert!(!(a.jsonl && a.verbose), "--jsonl and --verbose are mutually exclusive");
    if simple {
        a.strategies = vec![Strategy {
            name: "simple".into(),
            tuning: None,
        }];
    }
    a
}

fn load_real(path: &str) -> Vec<Vec<f64>> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let v: serde_json::Value = serde_json::from_str(&text).expect("candle backfill JSON");
    let mut out = Vec::new();
    for m in ["1", "2", "3"] {
        let bars = v["markets"][m]["minutes"].as_array().cloned().unwrap_or_default();
        let closes: Vec<f64> = bars.iter().filter_map(|b| b.get(4).and_then(|c| c.as_f64())).collect();
        if closes.len() > 10 {
            out.push(closes);
        }
    }
    assert!(!out.is_empty(), "{path}: no minute bars");
    out
}

fn real_path(seed: u64, ms: usize, real: &[Vec<f64>]) -> Vec<f64> {
    let mut r = Rng::new(seed ^ 0x1234_5678);
    let series = &real[(seed as usize) % real.len()];
    let minutes = ms.div_ceil(60_000) + 1;
    assert!(
        series.len() > minutes + 1,
        "the real series is shorter than the run ({} minutes)",
        minutes
    );
    let start = (mix(seed) as usize) % (series.len() - minutes - 1);
    let k = START_PRICE / series[start];
    let mut out = Vec::with_capacity(ms);
    let mut walk = vec![0f64; 60_001];
    for m in 0..minutes {
        let (a, b) = (series[start + m] * k, series[start + m + 1] * k);
        for i in 1..=60_000 {
            let u = r.unit();
            walk[i] = walk[i - 1]
                + if u < 0.05 {
                    1.0
                } else if u < 0.10 {
                    -1.0
                } else {
                    0.0
                };
        }
        let end = walk[60_000];
        for (i, &w) in walk.iter().enumerate().take(60_000) {
            if out.len() == ms {
                return out;
            }
            let f = i as f64 / 60_000.0;
            out.push(a + (b - a) * f + w - f * end);
        }
    }
    out
}

fn real_vol_path(seed: u64, ms: usize, real: &[Vec<f64>]) -> Vec<f64> {
    let mut r = Rng::new(seed ^ 0x0f0f_f0f0);
    let series = &real[(seed as usize) % real.len()];
    let minutes = ms.div_ceil(60_000) + 5;
    assert!(series.len() > minutes + 6, "the real series is shorter than the run");
    let start = (mix(seed) as usize) % (series.len() - minutes - 6);
    let absret: Vec<f64> = (start..start + minutes + 5)
        .map(|i| (series[i + 1] / series[i]).ln().abs())
        .collect();
    let mut p = START_PRICE;
    let mut out = Vec::with_capacity(ms);
    for m in 0..minutes {
        let sd_min = absret[m..m + 5].iter().sum::<f64>() / 5.0 * 1.2533 * START_PRICE;
        let sd_ms = sd_min / (60_000f64).sqrt();
        for _ in 0..60_000 {
            if out.len() == ms {
                return out;
            }
            p += sd_ms * r.normal();
            out.push(p);
        }
    }
    out
}

fn price_path(seed: u64, ms: usize, trend: f64) -> Vec<f64> {
    let mut r = Rng::new(seed ^ 0xa5a5_5a5a);
    let mut p = START_PRICE;
    let mut drift = 0.0;
    let mut out = Vec::with_capacity(ms);
    for _ in 0..ms {
        let u = r.unit();
        if u < 0.05 {
            p += 1.0;
        } else if u < 0.10 {
            p -= 1.0;
        }
        if r.unit() < 1.0 / 30_000.0 {
            let jump = r.range(20, 60) as f64;
            p += if r.unit() < 0.5 { jump } else { -jump };
        }
        if r.unit() < 1.0 / 90_000.0 {
            drift = r.normal() * trend / 1_000.0;
        }
        p += drift;
        out.push(p);
    }
    out
}

struct PoolFill {
    tick: Tick,
    sign: i64,
    price: u64,
    qty: u64,
    counter: Kind,
    rpi: bool,
}

#[derive(Default, Clone)]
struct Report {
    near: f64,
    uptime: f64,
    spread: f64,
    drawdown: f64,
    holding: f64,
    net_exit: f64,
    pool_volume: u64,
    pnl: f64,
    edge: f64,
    final_position: i64,
    max_abs_position: i64,
    avg_abs_position: f64,
    markout_1s: f64,
    markout_5s: f64,
    markout_30s: f64,
    markout_60s: f64,
    markout_300s: f64,
    by_kind: Vec<(Kind, u64, f64, f64)>,
    rpi_volume: u64,
    arb_orders: u64,
    arb_filled: u64,
    mmp_trips: u64,
    pool_rejects: u64,
    entries: u64,
    book_updates: u64,
    fill_count: u64,
    apply_p50_us: f64,
    apply_p99_us: f64,
}

struct Sim<'a> {
    engine: Engine<MemStore, PreVerified>,
    seq: Seq,
    nonces: Vec<u64>,
    kinds: Vec<Kind>,
    frontend: PubKey,
    fills: Vec<PoolFill>,
    apply_ns: Vec<u64>,
    mmp_trips: u64,
    arb_filled: u64,
    book_updates: u64,
    fill_count: u64,
    fair: &'a [f64],
    mark_feed: VecDeque<(Tick, u64, u64)>,
    fill_feed: VecDeque<(Tick, i64, u64, bool)>,
    peak_position: i64,
    last: Vec<EventRecord>,
}

impl Sim<'_> {
    fn apply(&mut self, tick: Tick, body: EntryBody) {
        self.seq += 1;
        let mut ev: Vec<EventRecord> = Vec::new();
        let t = Instant::now();
        self.engine
            .apply(
                &IngestEntry {
                    seq: self.seq,
                    tick,
                    body,
                },
                &mut ev,
            )
            .expect("well-formed log");
        self.apply_ns.push(t.elapsed().as_nanos() as u64);

        self.peak_position = self.peak_position.max(self.position(POOL).abs());
        let now = self.engine.now();
        for e in &ev {
            match e.event {
                Event::OrderRested { .. } | Event::LadderSet { .. } | Event::LadderCleared { .. } => {
                    self.book_updates += 1
                }
                Event::OrderCancelled {
                    reason:
                        CancelReason::User
                        | CancelReason::MassCancel
                        | CancelReason::MmpTriggered
                        | CancelReason::DeadMan
                        | CancelReason::SelfTradePrevention,
                    ..
                } => self.book_updates += 1,
                Event::Fill { .. } => self.fill_count += 1,
                _ => {}
            }
            match e.event {
                Event::Fill {
                    maker_account,
                    taker_account,
                    taker_side,
                    price,
                    qty,
                    rpi,
                    ..
                } if maker_account == POOL => {
                    let counter = self.kinds[taker_account as usize];
                    if counter == Kind::Arb {
                        self.arb_filled += qty;
                    }
                    let sign = if taker_side == Side::Ask { 1 } else { -1 };
                    self.fills.push(PoolFill {
                        tick: now,
                        sign,
                        price,
                        qty,
                        counter,
                        rpi,
                    });
                    self.fill_feed.push_back((now, sign * qty as i64, price, rpi));
                }
                Event::Fill { taker_account, qty, .. } if self.kinds[taker_account as usize] == Kind::Arb => {
                    self.arb_filled += qty
                }
                Event::MmpTriggered { account: POOL, .. } => self.mmp_trips += 1,
                Event::MarkUpdated {
                    market: MARKET,
                    index,
                    mark,
                } => self.mark_feed.push_back((now, mark, index)),
                _ => {}
            }
        }
        self.last = ev;
    }

    fn tx(&mut self, tick: Tick, account: AccountId, actions: Vec<Action>, retail: bool) {
        self.nonces[account as usize] += 1;
        let body = TxBody {
            account,
            key_slot: 0,
            nonce: self.nonces[account as usize],
            actions,
        };
        let frontend = retail.then_some(FrontendSig {
            key: self.frontend,
            sig: [0; 64],
        });
        self.apply(
            tick,
            EntryBody::Tx(SignedTx {
                body,
                sig: [0; 64],
                frontend,
            }),
        );
    }

    fn best(&mut self, book: BookSide) -> Option<u64> {
        self.engine.best_price(MARKET, book.side(), book.is_rpi())
    }

    fn position(&mut self, account: AccountId) -> i64 {
        self.engine.store.ledger(account).map_or(0, |l| l.position(MARKET))
    }

    fn fair_at(&self, tick: Tick) -> f64 {
        let i = (tick.saturating_sub(T0) as usize).min(self.fair.len() - 1);
        self.fair[i]
    }
}

fn ioc(side: Side, price: u64, qty: u64) -> Action {
    Action::Place(NewOrder {
        market: MARKET,
        side,
        price,
        qty,
        tif: TimeInForce::Ioc,
        kind: OrderKind::Limit,
        stp: StpMode::CancelMaker,
        client_id: 0,
        reduce_only: false,
    })
}

struct PoolMm {
    st: PoolMarket,
    rng: nd_mm::rng::Rng,
    last_send: Tick,
    rejects: u64,
    reasons: std::collections::BTreeMap<String, u64>,
    retry_at: Tick,
}

impl PoolMm {
    fn step(&mut self, sim: &mut Sim, t: Tick, latency: u64) {
        while sim.mark_feed.front().is_some_and(|m| m.0 + latency <= t) {
            let (_, mark, index) = sim.mark_feed.pop_front().expect("front");
            self.st.on_prices(mark, Some(index), t);
        }
        while sim.fill_feed.front().is_some_and(|f| f.0 + latency <= t) {
            let (_, d, price, rpi) = sim.fill_feed.pop_front().expect("front");
            self.st.on_fill(d, price, rpi, t);
        }
        if t < self.retry_at {
            return;
        }
        let Some((q, specs)) = self.st.plan(&mut self.rng, t) else {
            return;
        };
        let must = specs.iter().any(|x| x.2);
        if !must && !self.st.needs_clear() && t < self.last_send + 1_000 {
            return;
        }
        let mut actions = Vec::new();
        let mut which: Vec<Option<usize>> = Vec::new();
        let clear = self.st.needs_clear();
        if clear {
            actions.push(Action::ClearLadder { market: MARKET });
            which.push(None);
        }
        for (i, spec, moved) in &specs {
            if !clear && !*moved && self.st.already_quoted(*i, spec) {
                continue;
            }
            actions.push(Action::SetLadder(*spec));
            which.push(Some(*i));
        }
        actions.push(Action::DeadMan {
            timeout_ms: Some(3_000),
        });
        which.push(None);
        sim.tx(t, POOL, actions, false);
        self.last_send = t;
        for e in &sim.last {
            if let Event::ActionRejected { reason } | Event::TxRejected { reason } = e.event {
                self.rejects += 1;
                self.retry_at = t + 10;
                *self.reasons.entry(format!("{reason:?}")).or_default() += 1;
                match which.get(e.index as usize).copied().flatten() {
                    Some(i) => self.st.unquote(i),
                    None => self.st.requote_all(),
                }
            }
        }
        if !sim.last.iter().any(|e| matches!(e.event, Event::TxRejected { .. })) {
            for e in &sim.last {
                match e.event {
                    Event::LadderCleared { account: POOL, .. } if clear => self.st.requote_all(),
                    Event::LadderSet { account: POOL, .. } => {
                        if let Some(i) = which[e.index as usize]
                            && let Some((_, spec, _)) = specs.iter().find(|v| v.0 == i)
                        {
                            self.st.sent(i, spec, q);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

const QPTL: f64 = 100.0;

fn venue(fair: &[f64], delay: u32, kinds: Vec<Kind>) -> Sim<'_> {
    let frontend = [7u8; 32];
    let mut market = MarketConfig::new(MARKET, "BTC-PERP");
    market.quote_per_tick_lot = QPTL as u64;
    market.standard_delay_ms = delay;
    market.retail_delay_ms = delay + 100;
    market.max_price = 10_000_000;
    let genesis = Genesis {
        params: Params::default(),
        markets: vec![market],
        frontend_keys: vec![frontend],
        pool_owner: [0; 20],
        pool_key: [0; 32],
        pool_seed: 0,
        oracle_key: [0; 32],
        rules: nd_engine::records::RULES_CURRENT,
    };
    let mut sim = Sim {
        engine: Engine::genesis(&genesis, PreVerified),
        seq: 0,
        nonces: vec![0; kinds.len()],
        kinds: kinds.clone(),
        frontend,
        fills: Vec::new(),
        apply_ns: Vec::new(),
        mmp_trips: 0,
        arb_filled: 0,
        book_updates: 0,
        fill_count: 0,
        fair,
        mark_feed: VecDeque::new(),
        peak_position: 0,
        fill_feed: VecDeque::new(),
        last: Vec::new(),
    };
    sim.apply(
        T0 - 1,
        EntryBody::Dev(DevAction::Credit {
            account: POOL,
            amount: 3_000_000_000_000,
        }),
    );
    for i in 1..kinds.len() as u32 {
        let key = SecretKey::from_seed(format!("sim-{i}").as_bytes()).pubkey();
        sim.apply(T0 - 1, EntryBody::Dev(DevAction::CreateAccount { owner: [0; 20], key }));
        sim.apply(
            T0 - 1,
            EntryBody::Dev(DevAction::Credit {
                account: i,
                amount: 1 << 40,
            }),
        );
    }

    sim
}

fn run(args: &Args, delay: u32, fair: &[f64], seed: u64, strat: &Strategy) -> Report {
    let total_ms = args.minutes * 60_000;
    let mut kinds = vec![Kind::Pool];
    kinds.extend([Kind::Retail; 20]);
    kinds.extend([Kind::Arb; 2]);
    kinds.push(Kind::Informed);
    kinds.push(Kind::Sweeper);
    kinds.extend([Kind::Momentum; 6]);
    let mut sim = venue(fair, delay, kinds);
    let oracle = |sim: &mut Sim, t: Tick, ms: u64| {
        let px = fair[ms.saturating_sub(args.oracle_lag) as usize].round().max(1.0) as u64;
        let batch = PriceBatch {
            timestamp_ms: t,
            prices: vec![OraclePrice {
                market: MARKET,
                price: px,
            }],
        };
        sim.apply(t, EntryBody::Oracle(SignedPriceBatch { batch, sig: [0; 64] }));
    };

    let mut simple = None;
    let mut pool = None;
    match strat.tuning {
        None => {
            let mm = MarketMaker::new(MmConfig {
                ladder: !args.classic,
                ..MmConfig::default_for(MARKET)
            });
            sim.tx(T0, POOL, mm.setup(), false);
            simple = Some(mm);
        }
        Some(tuning) => {
            oracle(&mut sim, T0, 0);
            let s = nd_mm::pool::shape_at(
                MARKET,
                START_PRICE as u64,
                nd_mm::pool::profile(MARKET, "crypto"),
                args.max_inventory as f64 * START_PRICE * 1e-4,
            );
            let setup = vec![Action::SetMmp {
                market: MARKET,
                config: Some(nd_mm::pool::mmp_config(&s)),
            }];
            sim.tx(T0, POOL, setup, false);
            let mut rng = nd_mm::rng::Rng::new(seed ^ 0x5eed);
            pool = Some(PoolMm {
                st: PoolMarket::with_shape(s, tuning, &mut rng, T0),
                rng,
                last_send: 0,
                rejects: 0,
                reasons: Default::default(),
                retry_at: 0,
            });
        }
    }
    let cash0 = sim.engine.store.ledger(POOL).map_or(0, |l| l.cash()) as f64;
    let mut r = Rng::new(seed.wrapping_mul(31).wrapping_add(7));
    let mut arb_rng = Rng::new(mix(seed ^ 0xabad1dea));
    let (mut samples, mut two, mut near, mut spreads, mut holding) = (0u64, 0u64, 0u64, 0.0, 0u64);
    let (mut peak, mut drawdown) = (0.0f64, 0.0f64);
    let mut arb_busy = [0 as Tick; 2];
    let mut arb_orders = 0u64;
    let mut sum_abs_position = 0f64;
    let (mut mom, mut mom_mark, mut mom_t) = (0f64, 0u64, T0);
    let mom_p = args.momentum_rate / 1_000.0;

    for ms in 0..total_ms {
        let t = T0 + ms;
        let f = fair[ms as usize];
        let seq_before = sim.seq;

        if pool.is_some() && ms % 100 == 0 && ms > 0 {
            oracle(&mut sim, t, ms);
        }
        let position = sim.position(POOL);
        sum_abs_position += position.abs() as f64;
        if let Some(mm) = simple.as_mut() {
            let observed = fair[ms.saturating_sub(args.mm_latency) as usize];
            let second_ago = fair[ms.saturating_sub(args.mm_latency + 1_000) as usize];
            let view = View {
                now: t,
                fair: observed,
                position,
                volatility: (observed - second_ago).abs(),
            };
            if let Some(actions) = mm.on_tick(&view) {
                sim.tx(t, POOL, actions, false);
            }
        }
        if let Some(mm) = pool.as_mut() {
            mm.step(&mut sim, t, args.mm_latency);
        }

        if position != 0 {
            holding += 1;
        }
        if ms % 100 == 0 {
            samples += 1;
            let bid = sim.engine.depth(MARKET, Side::Bid, false, 64);
            let ask = sim.engine.depth(MARKET, Side::Ask, false, 64);
            if let (Some(b), Some(a)) = (bid.first(), ask.first()) {
                two += 1;
                spreads += (a.0 - b.0) as f64 * 1e4 / f;
                near += bid
                    .iter()
                    .chain(&ask)
                    .filter(|(px, _)| (*px as f64 - f).abs() <= f * 0.0002)
                    .map(|x| x.1)
                    .sum::<u64>();
            }
            let pending: i128 = sim
                .engine
                .position_margins(POOL)
                .iter()
                .map(|m| m.pending_funding as i128)
                .sum();
            let value =
                ((sim.engine.store.ledger(POOL).unwrap().cash() + pending) as f64 - cash0) / QPTL + position as f64 * f;
            peak = peak.max(value);
            drawdown = drawdown.max(peak - value);
        }
        for (i, busy) in arb_busy.iter_mut().enumerate() {
            if arb_rng.unit() > 0.3 || args.live_mix || t < *busy {
                continue;
            }
            let acct = 21 + i as AccountId;
            if let Some(ask) = sim.best(BookSide::LitAsk)
                && (ask as f64) < f - 1.0
            {
                sim.tx(t, acct, vec![ioc(Side::Bid, (f - 1.0).floor() as u64, 20)], false);
                arb_orders += 20;
                *busy = t + delay as Tick + 2;
            } else if let Some(bid) = sim.best(BookSide::LitBid)
                && (bid as f64) > f + 1.0
            {
                sim.tx(t, acct, vec![ioc(Side::Ask, (f + 1.0).ceil() as u64, 20)], false);
                arb_orders += 20;
                *busy = t + delay as Tick + 2;
            }
        }

        if !args.live_mix && r.unit() < 0.003 {
            let acct = 1 + (r.next() % 20) as AccountId;
            let (side, px) = if r.unit() < 0.5 {
                (Side::Bid, f + 20.0)
            } else {
                (Side::Ask, f - 20.0)
            };
            sim.tx(t, acct, vec![ioc(side, px as u64, r.range(1, 10))], true);
        }

        if !args.live_mix && r.unit() < 1.0 / 2_000.0 {
            let ahead = fair[((ms + 2_000) as usize).min(fair.len() - 1)];
            if (ahead - f).abs() > 4.0 {
                let (side, px) = if ahead > f {
                    (Side::Bid, f + 6.0)
                } else {
                    (Side::Ask, f - 6.0)
                };
                sim.tx(t, 23, vec![ioc(side, px as u64, 30)], false);
            }
        }

        if let Some(mark) = sim.engine.mark(MARKET) {
            if mom_mark > 0 && mark != mom_mark {
                let dt = (t - mom_t) as f64 / 1e3;
                mom = mom * (-dt / 6.0).exp() + (mark as f64 - mom_mark as f64) / mom_mark as f64 * 1e4;
                mom_t = t;
            }
            mom_mark = mark;
            if r.unit() < mom_p {
                let acct = 25 + (r.next() % 6) as AccountId;
                let cap = 1_800f64;
                let lean = (sim.position(acct) as f64 / cap).clamp(-1.0, 1.0);
                let p_buy = (0.5 + 0.15 * (mom / 2.0).tanh() - 0.5 * lean).clamp(0.02, 0.98);
                let qty = (20.0 * (1.25 * r.normal()).exp()).round().clamp(1.0, 1_000.0) as u64;
                let buy = r.unit() < p_buy;
                let px = if buy { f * 1.0003 } else { f * 0.9997 };
                sim.tx(
                    t,
                    acct,
                    vec![ioc(if buy { Side::Bid } else { Side::Ask }, px as u64, qty)],
                    r.unit() < 0.9,
                );
            }
        }

        if !args.live_mix && r.unit() < 1.0 / 60_000.0 {
            let (side, px) = if r.unit() < 0.5 {
                (Side::Bid, f + 25.0)
            } else {
                (Side::Ask, f - 25.0)
            };
            sim.tx(t, 24, vec![ioc(side, px as u64, 300)], false);
        }

        if sim.seq == seq_before && sim.engine.next_due().is_some_and(|d| d < t) {
            sim.apply(t, EntryBody::Tick);
        }
    }
    sim.apply(T0 + total_ms + 1_000, EntryBody::Tick);

    let end_fair = sim.fair_at(T0 + total_ms);
    let ledger = sim.engine.store.ledger(POOL).unwrap().clone();
    let position = ledger.position(MARKET);
    let pending: i128 = sim
        .engine
        .position_margins(POOL)
        .iter()
        .map(|m| m.pending_funding as i128)
        .sum();
    let markout =
        |fl: &PoolFill, h: Tick| fl.sign as f64 * (sim.fair_at(fl.tick + h) - fl.price as f64) * fl.qty as f64;
    let by_kind = COUNTERPARTIES
        .iter()
        .map(|k| {
            let fs = sim.fills.iter().filter(|x| x.counter == *k);
            let (vol, m, m60) = fs.fold((0u64, 0f64, 0f64), |(v, m, m60), x| {
                (v + x.qty, m + markout(x, 5_000), m60 + markout(x, 60_000))
            });
            (*k, vol, m, m60)
        })
        .collect();
    let mut ns = sim.apply_ns.clone();
    ns.sort_unstable();
    let pct = |p: usize| ns[(ns.len() - 1) * p / 100] as f64 / 1_000.0;
    let pnl = ((ledger.cash() + pending) as f64 - cash0) / QPTL + position as f64 * end_fair;
    if args.verbose
        && let Some(p) = &pool
    {
        println!("    refusals: {:?}", p.reasons);
        if p.st.tuning.learn_spread {
            let s: Vec<String> =
                p.st.arm_stats()
                    .iter()
                    .map(|(m, r, n)| format!("x{m}: {r:+.0} (w {n:.1})"))
                    .collect();
            println!("    spread arms (reward, weight): {}", s.join("  "));
        }
    }
    Report {
        near: near as f64 / (2 * samples.max(1)) as f64,
        uptime: two as f64 * 100. / samples.max(1) as f64,
        spread: spreads / two.max(1) as f64,
        holding: holding as f64 / 1e3,
        drawdown: drawdown.max(peak - pnl),
        net_exit: pnl - position.unsigned_abs() as f64 * end_fair * 0.0002,
        pool_volume: sim.fills.iter().map(|x| x.qty).sum(),
        pnl,
        edge: sim.fills.iter().map(|x| markout(x, 0)).sum(),
        final_position: position,
        max_abs_position: sim.peak_position,
        avg_abs_position: sum_abs_position / total_ms as f64,
        markout_1s: sim.fills.iter().map(|x| markout(x, 1_000)).sum(),
        markout_5s: sim.fills.iter().map(|x| markout(x, 5_000)).sum(),
        markout_30s: sim.fills.iter().map(|x| markout(x, 30_000)).sum(),
        markout_60s: sim.fills.iter().map(|x| markout(x, 60_000)).sum(),
        markout_300s: sim.fills.iter().map(|x| markout(x, 300_000)).sum(),
        by_kind,
        rpi_volume: sim.fills.iter().filter(|x| x.rpi).map(|x| x.qty).sum(),
        arb_orders,
        arb_filled: sim.arb_filled,
        mmp_trips: sim.mmp_trips,
        pool_rejects: pool.as_ref().map_or(0, |p| p.rejects),
        entries: sim.seq,
        book_updates: sim.book_updates,
        fill_count: sim.fill_count,
        apply_p50_us: pct(50),
        apply_p99_us: pct(99),
    }
}

fn per_lot(total: f64, vol: u64) -> String {
    if vol == 0 {
        "-".into()
    } else {
        format!("{:+.2}", total / vol as f64)
    }
}

fn mean(xs: &[f64]) -> f64 {
    xs.iter().sum::<f64>() / xs.len().max(1) as f64
}

fn sd(xs: &[f64]) -> f64 {
    let m = mean(xs);
    (xs.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (xs.len().max(2) - 1) as f64).sqrt()
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--train") {
        return arena::serve();
    }
    let args = parse_args();
    let total_ms = (args.minutes * 60_000) as usize;
    if !args.jsonl {
        println!(
            "Neodymium simulator: {} min of market time, seeds {:?}, market maker {} ms late, oracle {} ms behind, trend {} ticks/s.",
            args.minutes, args.seeds, args.mm_latency, args.oracle_lag, args.trend
        );
        println!(
            "Prices in ticks, sizes in lots. PnL and markouts are ticks x lots, from the pool's side; columns are means over the seeds.\n"
        );
    }
    let real = args.real.as_deref().map(load_real);
    let paths: Vec<Vec<f64>> = args
        .seeds
        .iter()
        .map(|s| match &real {
            Some(rs) if args.real_vol => real_vol_path(*s, total_ms + 301_000, rs),
            Some(rs) => real_path(*s, total_ms + 301_000, rs),
            None => price_path(*s, total_ms + 301_000, args.trend),
        })
        .collect();
    let mut cols: Vec<(String, Vec<Report>)> = Vec::new();
    for strat in &args.strategies {
        for d in &args.delays {
            let name = if args.delays.len() > 1 {
                format!("{} @{}ms", strat.name, d)
            } else {
                strat.name.clone()
            };
            let reps: Vec<Report> = args
                .seeds
                .iter()
                .zip(&paths)
                .map(|(s, p)| {
                    let rep = run(&args, *d, p, *s, strat);
                    if args.jsonl {
                        println!(
                            "{}",
                            serde_json::json!({
                                "strategy": strat.name, "seed": s, "delay_ms": d,
                                "minutes": args.minutes, "oracle_lag_ms": args.oracle_lag,
                                "mm_latency_ms": args.mm_latency, "trend": args.trend,
                                "max_inventory": args.max_inventory,
                                "depth_2bp": rep.near, "uptime_pct": rep.uptime, "spread_bp": rep.spread,
                                "drawdown": rep.drawdown, "holding_s": rep.holding,
                                "net_exit": rep.net_exit, "pnl": rep.pnl, "volume": rep.pool_volume,
                                "final_position": rep.final_position, "peak_position": rep.max_abs_position,
                                "avg_abs_position": rep.avg_abs_position, "mmp_trips": rep.mmp_trips,
                                "pool_rejects": rep.pool_rejects, "entries": rep.entries,
                                "apply_p50_us": rep.apply_p50_us, "apply_p99_us": rep.apply_p99_us,
                            })
                        );
                    }
                    if args.verbose {
                        println!(
                            "  {name} seed {s}: pnl {:+.0} edge {:+.0} volume {} max inv {}",
                            rep.pnl, rep.edge, rep.pool_volume, rep.max_abs_position
                        );
                    }
                    rep
                })
                .collect();
            cols.push((name, reps));
        }
    }
    if args.jsonl {
        return;
    }
    let w = cols.iter().map(|c| c.0.len()).max().unwrap_or(10).max(12) + 2;
    println!(
        "{:<36}{}",
        "",
        cols.iter().map(|c| format!("{:>w$}", c.0)).collect::<String>()
    );
    let row = |label: &str, f: &dyn Fn(&[Report]) -> String| {
        println!(
            "{:<36}{}",
            label,
            cols.iter().map(|c| format!("{:>w$}", f(&c.1))).collect::<String>()
        );
    };
    let m = |rs: &[Report], f: &dyn Fn(&Report) -> f64| mean(&rs.iter().map(f).collect::<Vec<_>>());
    row("lit lots/side within 2bp of fair", &|rs| {
        format!("{:.1}", m(rs, &|r| r.near))
    });
    row("two-sided uptime %", &|rs| format!("{:.2}", m(rs, &|r| r.uptime)));
    row("mean two-sided spread bp", &|rs| format!("{:.3}", m(rs, &|r| r.spread)));
    row("mean max drawdown (100ms)", &|rs| {
        format!("{:.0}", m(rs, &|r| r.drawdown))
    });
    row("seconds with inventory", &|rs| format!("{:.1}", m(rs, &|r| r.holding)));
    row("PnL after 2bp assumed exit", &|rs| {
        format!("{:.0}", m(rs, &|r| r.net_exit))
    });
    let vol = |rs: &[Report]| m(rs, &|r| r.pool_volume as f64);
    row("pool PnL, marked to true price", &|rs| {
        format!("{:+.0}", m(rs, &|r| r.pnl))
    });
    row("  sd over seeds", &|rs| {
        format!("{:.0}", sd(&rs.iter().map(|r| r.pnl).collect::<Vec<_>>()))
    });
    row("  seeds profitable", &|rs| {
        format!("{}/{}", rs.iter().filter(|r| r.pnl > 0.0).count(), rs.len())
    });
    row("  per lot traded", &|rs| per_lot(m(rs, &|r| r.pnl), vol(rs) as u64));
    row("  edge at fill (vs true price)", &|rs| {
        format!("{:+.0}", m(rs, &|r| r.edge))
    });
    row("  inventory (the rest)", &|rs| {
        format!("{:+.0}", m(rs, &|r| r.pnl - r.edge))
    });
    row("pool volume (lots)", &|rs| format!("{:.0}", vol(rs)));
    row("markout after 1 s, per lot", &|rs| {
        per_lot(m(rs, &|r| r.markout_1s), vol(rs) as u64)
    });
    row("markout after 5 s, per lot", &|rs| {
        per_lot(m(rs, &|r| r.markout_5s), vol(rs) as u64)
    });
    row("markout after 30 s, per lot", &|rs| {
        per_lot(m(rs, &|r| r.markout_30s), vol(rs) as u64)
    });
    row("markout after 1 min, per lot", &|rs| {
        per_lot(m(rs, &|r| r.markout_60s), vol(rs) as u64)
    });
    row("markout after 5 min, per lot", &|rs| {
        per_lot(m(rs, &|r| r.markout_300s), vol(rs) as u64)
    });
    for (i, k) in COUNTERPARTIES.iter().enumerate() {
        if cols.iter().all(|c| c.1.iter().all(|r| r.by_kind[i].1 == 0)) {
            continue;
        }
        row(&format!("  vs {k:?}: volume"), &|rs| {
            format!("{:.0}", m(rs, &|r| r.by_kind[i].1 as f64))
        });
        row(&format!("  vs {k:?}: 5 s / 1 min markout"), &|rs| {
            let v = m(rs, &|r| r.by_kind[i].1 as f64) as u64;
            format!(
                "{}/{}",
                per_lot(m(rs, &|r| r.by_kind[i].2), v),
                per_lot(m(rs, &|r| r.by_kind[i].3), v)
            )
        });
    }
    row("RPI volume (lots)", &|rs| {
        format!("{:.0}", m(rs, &|r| r.rpi_volume as f64))
    });
    row("arbitrage: lots sent / filled", &|rs| {
        format!(
            "{:.0}/{:.0}",
            m(rs, &|r| r.arb_orders as f64),
            m(rs, &|r| r.arb_filled as f64)
        )
    });
    row("MMP trips", &|rs| format!("{:.1}", m(rs, &|r| r.mmp_trips as f64)));
    row("pool actions refused", &|rs| {
        format!("{:.1}", m(rs, &|r| r.pool_rejects as f64))
    });
    row("max |inventory| (lots)", &|rs| {
        format!("{:.0}", m(rs, &|r| r.max_abs_position as f64))
    });
    row("mean |inventory| (lots)", &|rs| {
        format!("{:.0}", m(rs, &|r| r.avg_abs_position))
    });
    row("final inventory (lots)", &|rs| {
        format!("{:+.0}", m(rs, &|r| r.final_position as f64))
    });
    row("log entries", &|rs| format!("{:.0}", m(rs, &|r| r.entries as f64)));
    row("book updates per second", &|rs| {
        format!("{:.0}", m(rs, &|r| r.book_updates as f64) / (args.minutes * 60) as f64)
    });
    row("fills", &|rs| format!("{:.0}", m(rs, &|r| r.fill_count as f64)));
    row("engine apply p50 / p99 (us)", &|rs| {
        format!("{:.1}/{:.1}", m(rs, &|r| r.apply_p50_us), m(rs, &|r| r.apply_p99_us))
    });
}
