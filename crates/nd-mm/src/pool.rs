use nd_types::*;

use crate::rng::Rng;

#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub market: MarketId,
    pub unit: u64,
    pub size: u64,
    pub max_inventory: i64,
    pub steps: [u64; 3],
}

pub type LadderPlan = (usize, LadderSpec, bool);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Profile {
    pub weight: f64,
    pub steps_bps: [f64; 3],
}

pub fn profile(market: MarketId, class: &str) -> Profile {
    let (weight, steps_bps) = match (market, class) {
        (1, _) => (0.20, [0.15, 0.5, 1.75]),
        (2, _) => (0.15, [0.2, 0.6, 2.0]),
        (3, _) => (0.08, [0.4, 1.0, 3.0]),
        (_, "equity" | "commodity") => (0.04, [0.6, 1.25, 3.5]),
        _ => (0.05, [0.75, 1.5, 4.0]),
    };
    Profile { weight, steps_bps }
}

pub fn unit_at(market: MarketId, price: u64) -> u64 {
    let bps = match market {
        1 => 0.02,
        2 => 0.05,
        3 => 0.25,
        _ => 0.5,
    };
    ((price as f64 * bps * 1e-4).round() as u64).max(1)
}

pub fn side_units() -> f64 {
    LAYERS.iter().map(|l| l.levels as f64 * l.size_pct as f64 / 100.0).sum()
}

pub fn shape_at(market: MarketId, price: u64, p: Profile, inventory_usd: f64) -> Shape {
    let px = price.max(1) as f64;
    let unit = unit_at(market, price);
    let step = |bps: f64| ((px * bps * 1e-4).round() as u64).max(unit);
    let mut steps = p.steps_bps.map(step);
    steps[1] = steps[1].max(steps[0] + 1);
    steps[2] = steps[2].max(steps[1] + 2);
    let lots = if inventory_usd.is_finite() && inventory_usd > 0.0 && price > 0 {
        (inventory_usd * 10_000.0 / px).floor().min(1e10)
    } else {
        0.0
    };
    Shape {
        market,
        unit,
        size: ((lots / side_units()).round() as u64).max(1),
        max_inventory: lots.round() as i64,
        steps,
    }
}

pub fn mmp_config(s: &Shape) -> MmpConfig {
    let m = s.max_inventory.unsigned_abs().max(1);
    MmpConfig {
        window_ms: 1_000,
        qty_limit: m * 6,
        fill_limit: 0,
        freeze_ms: 300,
        notional_limit: 0,
        delta_limit: m * 8 / 5,
    }
}

pub fn shape(market: MarketId) -> Shape {
    match market {
        1 => Shape {
            market,
            unit: 1,
            size: 200,
            max_inventory: 5_000,
            steps: [2, 3, 7],
        },
        2 => Shape {
            market,
            unit: 1,
            size: 200,
            max_inventory: 12_000,
            steps: [2, 3, 7],
        },
        _ => Shape {
            market,
            unit: 5,
            size: 1_000,
            max_inventory: 25_000,
            steps: [10, 13, 37],
        },
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    pub improve_depth: bool,
    pub skew_bps: f64,
    pub min_half_bps: f64,
    pub sigma_spread: bool,
    pub half_sigma_k: f64,
    pub horizon_s: f64,
    pub sigma_tau_s: f64,
    pub flow_bps: f64,
    pub flow_tau_s: f64,
    pub flow_norm_pct: f64,
    pub mom_k: f64,
    pub mom_tau_s: f64,
    pub rpi_tight: bool,
    pub rpi_half_bps: f64,
    pub tox_k: f64,
    pub tox_horizon_s: f64,
    pub tox_fills: f64,
    pub tox_max_bps: f64,
    pub learn_spread: bool,
    pub learn_epoch_s: f64,
    pub learn_horizon_s: f64,
    pub learn_explore: f64,
    pub learn_discount: f64,
}

pub const SPREAD_ARMS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

impl Tuning {
    pub fn baseline() -> Self {
        Tuning {
            improve_depth: false,
            skew_bps: 10.0,
            min_half_bps: 0.5,
            sigma_spread: false,
            half_sigma_k: 0.0,
            horizon_s: 0.0,
            sigma_tau_s: 30.0,
            flow_bps: 0.0,
            flow_tau_s: 10.0,
            flow_norm_pct: 100.0,
            mom_k: 0.0,
            mom_tau_s: 5.0,
            rpi_tight: false,
            rpi_half_bps: 0.0,
            tox_k: 0.0,
            tox_horizon_s: 2.0,
            tox_fills: 30.0,
            tox_max_bps: 0.0,
            learn_spread: false,
            learn_epoch_s: 30.0,
            learn_horizon_s: 10.0,
            learn_explore: 1.0,
            learn_discount: 0.97,
        }
    }
}

struct Epoch {
    arm: usize,
    start: u64,
    end: u64,
    reward: f64,
    open: u32,
}

#[derive(Clone, Copy, Default)]
struct ArmStat {
    n: f64,
    sum: f64,
    sum2: f64,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            skew_bps: 40.0,
            mom_k: 0.25,
            half_sigma_k: 0.9,

            learn_spread: false,
            ..Self::reference()
        }
    }
}

impl Tuning {
    pub fn reference() -> Self {
        Tuning {
            improve_depth: true,
            sigma_spread: true,
            half_sigma_k: 1.0,
            horizon_s: 0.4,

            skew_bps: 20.0,
            learn_spread: true,
            learn_explore: 0.4,
            ..Tuning::baseline()
        }
    }
}

pub const BACKSTOP_LEVELS: u16 = 8;
const BACKSTOP_SIZE_PCT: u64 = 25;
const BACKSTOP_GAP: u64 = 4;
const BACKSTOP_WIDEN_BPS: f64 = 20.0;

pub fn skew_ticks(position: i64, s: Shape, mark: u64, skew_bps: f64) -> i64 {
    let inv = (position as f64 / s.max_inventory.max(1) as f64).clamp(-1.5, 1.5);
    (inv * skew_bps / 1e4 * mark as f64).round() as i64
}

#[derive(Clone, Copy, Debug)]
pub struct Layer {
    pub slot: u8,
    pub levels: u16,
    pub size_pct: u64,
    pub threshold: u64,
    pub offset: (u64, u64),
    pub reshape_s: (f64, f64),
}

pub const LAYERS: [Layer; 3] = [
    Layer {
        slot: 0,
        levels: 16,
        size_pct: 150,
        threshold: 1,
        offset: (0, 0),
        reshape_s: (4.0, 9.0),
    },
    Layer {
        slot: 1,
        levels: 20,
        size_pct: 175,
        threshold: 3,
        offset: (1, 3),
        reshape_s: (8.0, 18.0),
    },
    Layer {
        slot: 2,
        levels: 24,
        size_pct: 170,
        threshold: 6,
        offset: (6, 10),
        reshape_s: (15.0, 40.0),
    },
];

pub const GROW_CUT: [f64; 3] = [1.0, 0.85, 0.5];

pub const REFILL_MS: u64 = 250;

pub const JITTER: f64 = 0.3;

#[derive(Clone, Copy, Debug)]
pub struct Form {
    pub jitter: f64,
    pub bid_offset: u64,
    pub ask_offset: u64,
}

impl Form {
    pub fn first(rng: &mut Rng, layer: &Layer) -> Self {
        Form {
            jitter: rng.range(1.0 - 0.8 * JITTER, 1.0 + 0.8 * JITTER),
            bid_offset: 0,
            ask_offset: 0,
        }
        .offsets(rng, layer)
    }

    fn offsets(self, rng: &mut Rng, layer: &Layer) -> Self {
        Form {
            bid_offset: rng.int(layer.offset.0, layer.offset.1),
            ask_offset: rng.int(layer.offset.0, layer.offset.1),
            ..self
        }
    }

    pub fn next(self, rng: &mut Rng, layer: &Layer) -> Self {
        let jitter = (1.0 + 0.6 * (self.jitter - 1.0) + rng.range(-0.6 * JITTER, 0.6 * JITTER))
            .clamp(1.0 - JITTER, 1.0 + JITTER);
        Form { jitter, ..self }.offsets(rng, layer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quote {
    pub centre: i64,
    pub half_bid: u64,
    pub half_ask: u64,
    pub rpi: Option<u64>,
}

impl Quote {
    pub fn symmetric(centre: i64, half: u64) -> Self {
        Quote {
            centre,
            half_bid: half,
            half_ask: half,
            rpi: None,
        }
    }
}

fn candidate_ladders(s: Shape, position: i64, forms: [Form; 3], mark: u64, q: Quote) -> [LadderSpec; 3] {
    let u = s.unit as i64;
    let centre = q.centre;
    let inv = position as f64 / s.max_inventory.max(1) as f64;
    let long_full = position >= s.max_inventory;
    let short_full = position <= -s.max_inventory;
    let cushion = (2 * u).min(q.half_bid.min(q.half_ask) as i64 * u).max(1);
    let bid_top0 = (centre - q.half_bid as i64 * u).min(mark as i64 - cushion);
    let ask_top0 = (centre + q.half_ask as i64 * u).max(mark as i64 + cushion);

    let backstop = (long_full || short_full)
        .then(|| {
            let (form, step) = (forms[2], s.steps[2]);
            let size = (s.size * BACKSTOP_SIZE_PCT / 100).max(1);
            let span = (BACKSTOP_LEVELS as i64 - 1) * step as i64;
            let widen = ((inv.abs() - 1.0).max(0.0) * BACKSTOP_WIDEN_BPS / 1e4 * mark as f64).round() as i64;
            let gap = (form.bid_offset.max(form.ask_offset) + BACKSTOP_GAP) as i64 * u + widen;
            let (bid_top, ask_top) = if long_full {
                (bid_top0 - gap, 0)
            } else {
                (0, ask_top0 + gap)
            };
            let bid_top = if bid_top - span > 0 { bid_top } else { 0 };
            (bid_top > 0 || ask_top > 0).then_some(LadderSpec {
                market: s.market,
                bid_top: bid_top as u64,
                ask_top: ask_top as u64,
                step,
                levels: BACKSTOP_LEVELS,
                size,
                rpi_bid: 0,
                rpi_ask: 0,
                rpi_size: 0,
                slot: LAYERS[2].slot,
            })
        })
        .flatten();
    std::array::from_fn(|i| {
        let (layer, form, step) = (LAYERS[i], forms[i], s.steps[i]);
        if i == 2
            && let Some(b) = backstop
        {
            return b;
        }
        let mut lots = (s.size * layer.size_pct) as f64 / 100.0 * form.jitter;
        if i == 1 && backstop.is_some() {
            let wide = LAYERS[2];
            lots +=
                (s.size * wide.size_pct * wide.levels as u64) as f64 / 100.0 / layer.levels as f64 * forms[2].jitter;
        }
        let size = lots.round().max(1.0) as u64;
        let bid_top = bid_top0 - form.bid_offset as i64 * u;
        let ask_top = ask_top0 + form.ask_offset as i64 * u;
        let span = (layer.levels as i64 - 1) * step as i64;
        let quote_bid = inv < GROW_CUT[i] && bid_top - span > 0;
        let quote_ask = -inv < GROW_CUT[i];
        let (rpi_bid, rpi_ask) = if layer.slot == 0 && q.half_bid.min(q.half_ask) >= 2 {
            let (rb, ra) = match q.rpi {
                None => (
                    bid_top + (q.half_bid as i64 * 2 / 5).max(1) * u,
                    ask_top - (q.half_ask as i64 * 2 / 5).max(1) * u,
                ),
                Some(d) => (centre - d.max(1) as i64 * u, centre + d.max(1) as i64 * u),
            };
            let (rb, ra) = (rb.min(mark as i64 - 1), ra.max(mark as i64 + 1));
            if rb > bid_top && ra < ask_top && rb < ra {
                (rb as u64, ra as u64)
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        };
        let (rpi_bid, rpi_ask) = (if quote_bid { rpi_bid } else { 0 }, if quote_ask { rpi_ask } else { 0 });
        LadderSpec {
            market: s.market,
            bid_top: if quote_bid { bid_top as u64 } else { 0 },
            ask_top: if quote_ask { ask_top as u64 } else { 0 },
            step,
            levels: layer.levels,
            size,
            rpi_bid,
            rpi_ask,
            rpi_size: if rpi_bid > 0 || rpi_ask > 0 {
                (size / 2).max(1)
            } else {
                0
            },
            slot: layer.slot,
        }
    })
}

pub fn depth(s: &LadderSpec) -> [u64; 2] {
    let n = s.size * s.levels as u64;
    [
        (if s.bid_top > 0 { n } else { 0 }) + if s.rpi_bid > 0 { s.rpi_size } else { 0 },
        (if s.ask_top > 0 { n } else { 0 }) + if s.rpi_ask > 0 { s.rpi_size } else { 0 },
    ]
}

fn room(s: Shape, position: i64) -> [u64; 2] {
    let limit = s.max_inventory.max(0) as u64;
    [
        limit.saturating_sub(position.max(0) as u64),
        limit.saturating_sub(position.min(0).unsigned_abs()),
    ]
}

fn allocate(specs: &mut [LadderSpec; 3], mut free: [u64; 2]) {
    for s in specs {
        let target = s.size * s.levels as u64;
        let remaining = [
            if s.bid_top > 0 { free[0] } else { 0 },
            if s.ask_top > 0 { free[1] } else { 0 },
        ];
        let mut most = remaining[0].max(remaining[1]);

        if s.slot == 0 && remaining[0].min(remaining[1]) > 0 {
            most = remaining[0].min(remaining[1]);
        }
        let levels = (most / s.size).min(s.levels as u64);
        if levels == 0 {
            s.size = most.max(1);
            s.levels = 1;
        } else {
            s.levels = levels as u16;
        }
        let lit = s.size * s.levels as u64;
        if remaining[0] < lit {
            s.bid_top = 0;
            s.rpi_bid = 0;
        }
        if remaining[1] < lit {
            s.ask_top = 0;
            s.rpi_ask = 0;
        }
        if s.rpi_bid > 0 {
            s.rpi_size = s.rpi_size.min(remaining[0] - lit);
        }
        if s.rpi_ask > 0 {
            s.rpi_size = s.rpi_size.min(remaining[1] - lit);
        }
        if s.rpi_size == 0 {
            s.rpi_bid = 0;
            s.rpi_ask = 0;
        }
        if s.rpi_bid == 0 && s.rpi_ask == 0 {
            s.rpi_size = 0;
        }
        debug_assert!(lit <= target);
        let used = depth(s);
        free[0] -= used[0];
        free[1] -= used[1];
    }
}

pub fn ladders(s: Shape, position: i64, forms: [Form; 3], mark: u64, q: Quote) -> [LadderSpec; 3] {
    let mut specs = candidate_ladders(s, position, forms, mark, q);
    allocate(&mut specs, room(s, position));
    specs
}

#[derive(Clone, Copy, Debug)]
pub struct Quoted {
    pub quote: Quote,
    pub bid_top: u64,
    pub ask_top: u64,
    pub rpi_bid: u64,
    pub rpi_ask: u64,
    pub spec: LadderSpec,
}

pub fn must_move(q: Quoted, layer: &Layer, unit: u64, now: Quote, mark: u64) -> bool {
    let th = layer.threshold * unit;
    (q.quote.centre - now.centre).unsigned_abs() >= th
        || q.quote.half_bid.abs_diff(now.half_bid) * unit >= th
        || q.quote.half_ask.abs_diff(now.half_ask) * unit >= th
        || q.bid_top >= mark
        || (q.ask_top > 0 && q.ask_top <= mark)
        || q.rpi_bid > mark
        || (q.rpi_ask > 0 && q.rpi_ask < mark)
}

struct Ladder {
    form: Form,
    next_reshape: u64,
    reshaped: bool,
    quoted: Option<Quoted>,
}

struct Pending {
    due: u64,
    sign: i64,
    price: f64,
}

pub struct PoolMarket {
    pub shape: Shape,
    pub tuning: Tuning,
    pub mark: Option<f64>,
    pub index: Option<f64>,
    pub position: i64,
    last_mark: Option<(f64, u64)>,
    vol: f64,
    last_index: Option<(f64, u64)>,
    sig2: f64,
    mom: f64,
    flow: f64,
    last_flow: u64,
    tox: [f64; 2],
    pending: std::collections::VecDeque<Pending>,
    ladders: [Ladder; 3],
    epochs: std::collections::VecDeque<Epoch>,
    arms: [ArmStat; SPREAD_ARMS.len()],
    learn_fills: std::collections::VecDeque<(u64, i64, f64, f64, u64)>,
    refill_at: Option<u64>,
    cooldown_room: [u64; 2],
    pub limits: [u64; 2],
    clear_required: bool,
}

impl PoolMarket {
    pub fn new(market: MarketId, tuning: Tuning, rng: &mut Rng, now: u64) -> Self {
        Self::with_shape(shape(market), tuning, rng, now)
    }

    pub fn with_shape(shape: Shape, tuning: Tuning, rng: &mut Rng, now: u64) -> Self {
        let ladders = LAYERS.map(|layer| Ladder {
            form: Form::first(rng, &layer),
            next_reshape: now + (rng.range(layer.reshape_s.0, layer.reshape_s.1) * 1e3) as u64,
            reshaped: false,
            quoted: None,
        });
        PoolMarket {
            shape,
            tuning,
            mark: None,
            index: None,
            position: 0,
            last_mark: None,
            vol: 0.0,
            last_index: None,
            sig2: 0.0,
            mom: 0.0,
            flow: 0.0,
            last_flow: now,
            tox: [0.0; 2],
            pending: Default::default(),
            ladders,
            epochs: Default::default(),
            arms: [ArmStat::default(); SPREAD_ARMS.len()],
            learn_fills: Default::default(),
            refill_at: None,
            cooldown_room: [u64::MAX; 2],
            limits: [u64::MAX; 2],
            clear_required: false,
        }
    }

    pub fn set_shape(&mut self, shape: Shape) {
        self.shape = shape;
        self.requote_all();
    }

    pub fn spread_arm(&self) -> f64 {
        match self.epochs.back() {
            Some(e) if self.tuning.learn_spread => SPREAD_ARMS[e.arm],
            _ => 1.0,
        }
    }

    pub fn arm_stats(&self) -> Vec<(f64, f64, f64)> {
        SPREAD_ARMS
            .iter()
            .zip(&self.arms)
            .map(|(m, a)| (*m, if a.n > 0.0 { a.sum / a.n } else { 0.0 }, a.n))
            .collect()
    }

    fn choose_arm(&self) -> usize {
        let t = &self.tuning;
        if let Some(i) = (0..SPREAD_ARMS.len())
            .filter(|&i| self.arms[i].n < 0.5)
            .min_by(|&a, &b| self.arms[a].n.total_cmp(&self.arms[b].n))
        {
            return i;
        }
        let total: f64 = self.arms.iter().map(|a| a.n).sum();
        let (s, s2) = self.arms.iter().fold((0.0, 0.0), |(s, s2), a| (s + a.sum, s2 + a.sum2));
        let var = (s2 / total - (s / total).powi(2)).max(1e-12);
        (0..SPREAD_ARMS.len())
            .max_by(|&a, &b| {
                let ucb = |i: usize| {
                    let x = &self.arms[i];
                    x.sum / x.n + t.learn_explore * (var * total.ln().max(1.0) / x.n).sqrt()
                };
                ucb(a).total_cmp(&ucb(b))
            })
            .unwrap_or(2)
    }

    fn learn_step(&mut self, now: u64) {
        let t = self.tuning;
        if !t.learn_spread {
            return;
        }
        let horizon = (t.learn_horizon_s * 1e3) as u64;
        while let Some(e) = self.epochs.front() {
            let current = self.epochs.len() == 1 && now < e.end;
            if current || (e.open > 0 && now < e.end + 3 * horizon) {
                break;
            }
            let e = self.epochs.pop_front().expect("front");
            let secs = (e.end.saturating_sub(e.start) as f64 / 1e3).max(1.0);
            let r = if e.reward == 0.0 && SPREAD_ARMS[e.arm] > 1.0 {
                -(SPREAD_ARMS[e.arm] - 1.0) * 1e-3
            } else {
                e.reward / secs
            };
            for a in self.arms.iter_mut() {
                a.n *= t.learn_discount;
                a.sum *= t.learn_discount;
                a.sum2 *= t.learn_discount;
            }
            let a = &mut self.arms[e.arm];
            a.n += 1.0;
            a.sum += r;
            a.sum2 += r * r;
        }
        if self.epochs.back().is_none_or(|e| now >= e.end) {
            let arm = self.choose_arm();
            self.epochs.push_back(Epoch {
                arm,
                start: now,
                end: now + (t.learn_epoch_s * 1e3) as u64,
                reward: 0.0,
                open: 0,
            });
        }
    }

    pub fn on_prices(&mut self, mark: u64, index: Option<u64>, now: u64) {
        let p = mark as f64;
        if let Some((prev, at)) = self.last_mark {
            let dt = (now.saturating_sub(at) as f64 / 1e3).max(0.005);
            self.vol = 0.9 * self.vol + 0.1 * ((p - prev).abs() / dt);
        }
        self.last_mark = Some((p, now));
        self.mark = Some(p);
        if let Some(i) = index.filter(|&i| i > 0).map(|i| i as f64) {
            if let Some((prev, at)) = self.last_index {
                let dt = (now.saturating_sub(at) as f64 / 1e3).max(0.02);
                let r = (i - prev) / prev * 1e4;
                let t = &self.tuning;
                let a = 1.0 - (-dt / t.sigma_tau_s.max(0.1)).exp();
                self.sig2 = if self.sig2 == 0.0 {
                    r * r / dt
                } else {
                    self.sig2 + a * (r * r / dt - self.sig2)
                };
                self.mom = self.mom * (-dt / t.mom_tau_s.max(0.1)).exp() + r;
            }
            self.last_index = Some((i, now));
            self.index = Some(i);
            while self.pending.front().is_some_and(|f| f.due <= now) {
                let f = self.pending.pop_front().expect("front");
                let m = f.sign as f64 * (i - f.price) / f.price * 1e4;
                let side = if f.sign > 0 { 0 } else { 1 };
                let a = 1.0 / self.tuning.tox_fills.max(1.0);
                self.tox[side] += a * (m - self.tox[side]);
            }
            while self.learn_fills.front().is_some_and(|f| f.0 <= now) {
                let (_, sign, price, qty, start) = self.learn_fills.pop_front().expect("front");
                if let Some(e) = self.epochs.iter_mut().find(|e| e.start == start) {
                    e.reward += sign as f64 * (i - price) / price * 1e4 * qty;
                    e.open = e.open.saturating_sub(1);
                }
            }
        }
    }

    pub fn on_fill(&mut self, delta: i64, price: u64, rpi: bool, now: u64) {
        self.position += delta;
        self.refill_at.get_or_insert(now + REFILL_MS);
        let i = usize::from(delta < 0);
        let live = self
            .ladders
            .iter()
            .filter_map(|l| l.quoted)
            .map(|q| depth(&q.spec)[i])
            .sum();
        self.cooldown_room[i] = self.cooldown_room[i].min(live).saturating_sub(delta.unsigned_abs());
        let t = self.tuning;
        let dt = now.saturating_sub(self.last_flow) as f64 / 1e3;
        self.flow = self.flow * (-dt / t.flow_tau_s.max(0.1)).exp() - delta as f64;
        self.last_flow = now;
        if !rpi && self.pending.len() < 10_000 {
            self.pending.push_back(Pending {
                due: now + (t.tox_horizon_s * 1e3) as u64,
                sign: delta.signum(),
                price: price as f64,
            });
        }
        if t.learn_spread
            && price > 0
            && self.learn_fills.len() < 100_000
            && let Some(e) = self.epochs.back_mut()
        {
            e.open += 1;
            self.learn_fills.push_back((
                now + (t.learn_horizon_s * 1e3) as u64,
                delta.signum(),
                price as f64,
                delta.unsigned_abs() as f64,
                e.start,
            ));
        }
    }

    pub fn requote_all(&mut self) {
        self.ladders.iter_mut().for_each(|l| l.quoted = None);
    }

    pub fn unquote(&mut self, i: usize) {
        self.ladders[i].quoted = None;
    }

    pub fn sigma(&self) -> f64 {
        self.sig2.sqrt()
    }

    pub fn lean_bps(&self, now: u64) -> f64 {
        let t = &self.tuning;
        let mut lean = t.mom_k * self.mom;
        if t.flow_bps > 0.0 {
            let dt = now.saturating_sub(self.last_flow) as f64 / 1e3;
            let flow = self.flow * (-dt / t.flow_tau_s.max(0.1)).exp();
            let norm = (self.shape.size as f64 * t.flow_norm_pct / 100.0).max(1.0);
            lean += t.flow_bps * (flow / norm).tanh();
        }
        lean
    }

    pub fn quote(&self, mark: u64, now: u64) -> Quote {
        let s = self.shape;
        let t = &self.tuning;
        let bps = |b: f64| b / 1e4 * mark as f64 / s.unit as f64;
        let anchor = match self.index {
            Some(x) if (x - mark as f64).abs() <= mark as f64 * 0.02 => x,
            _ => mark as f64,
        };
        let fair = anchor * (1.0 + self.lean_bps(now).clamp(-20.0, 20.0) / 1e4);
        let centre = fair.round() as i64 - skew_ticks(self.position, s, mark, t.skew_bps);
        let floor = bps(t.min_half_bps).ceil().max(2.0);
        let (half_bid, half_ask) = if t.sigma_spread {
            let h = (t.half_sigma_k * (self.sig2 * t.horizon_s).sqrt() * self.spread_arm()).max(t.min_half_bps);
            let tox = |side: usize| (t.tox_k * (-self.tox[side]).max(0.0)).min(t.tox_max_bps);
            let inv = (self.position as f64 / s.max_inventory.max(1) as f64).clamp(-1.0, 1.0);
            let inv_widen = |side: usize| {
                if side == 0 {
                    inv.max(0.0) * 3.0
                } else {
                    (-inv).max(0.0) * 3.0
                }
            };
            let cap = bps(50.0).max(floor);
            let side = |side: usize| bps(h + tox(side) + inv_widen(side)).ceil().clamp(floor, cap) as u64;
            (side(0), side(1))
        } else {
            let h = (floor + self.vol / (400.0 * s.unit as f64)).min(floor.max(20.0) * 2.0) as u64;
            (h, h)
        };
        let rpi = t.rpi_tight.then(|| bps(t.rpi_half_bps).round().max(1.0) as u64);
        Quote {
            centre,
            half_bid,
            half_ask,
            rpi,
        }
    }

    pub fn already_quoted(&self, i: usize, spec: &LadderSpec) -> bool {
        self.ladders
            .get(i)
            .and_then(|l| l.quoted)
            .is_some_and(|qd| qd.spec == *spec)
    }

    pub fn quoted(&self, i: usize) -> Option<LadderSpec> {
        self.ladders.get(i).and_then(|l| l.quoted).map(|qd| qd.spec)
    }

    pub fn quoted_mask(&self) -> u8 {
        self.ladders
            .iter()
            .enumerate()
            .fold(0, |mask, (i, l)| mask | ((l.quoted.is_some() as u8) << i))
    }

    pub fn needs_clear(&self) -> bool {
        if self.clear_required {
            return true;
        }
        let Some(mark) = self.mark.map(|m| m.round() as u64) else {
            return false;
        };
        self.ladders.iter().any(|l| {
            l.quoted.is_some_and(|qd| {
                qd.bid_top >= mark
                    || (qd.ask_top > 0 && qd.ask_top <= mark)
                    || qd.rpi_bid > mark
                    || (qd.rpi_ask > 0 && qd.rpi_ask < mark)
            })
        })
    }

    pub fn plan(&mut self, rng: &mut Rng, now: u64) -> Option<(Quote, Vec<LadderPlan>)> {
        let mark = self.mark?.round() as u64;
        let s = self.shape;
        self.learn_step(now);
        for (l, layer) in self.ladders.iter_mut().zip(&LAYERS) {
            if now >= l.next_reshape {
                l.form = l.form.next(rng, layer);
                l.next_reshape = now + (rng.range(layer.reshape_s.0, layer.reshape_s.1) * 1e3) as u64;
                l.reshaped = true;
            }
        }
        let q = self.quote(mark, now);
        let mut specs = candidate_ladders(s, self.position, std::array::from_fn(|i| self.ladders[i].form), mark, q);
        if self.tuning.improve_depth {
            let inner = specs[0].levels as u64;
            let outer = specs[2].levels as u64;
            let extra = (specs[0].size / 6).min(specs[2].size.saturating_sub(1) * outer / inner);
            specs[0].size += extra;
            specs[2].size -= (extra * inner).div_ceil(outer);
        }
        let refill = self.refill_at.is_some_and(|t| now >= t);
        if refill {
            self.refill_at = None;
            self.cooldown_room = [u64::MAX; 2];
        }
        let mut free = room(s, self.position);
        for (i, f) in free.iter_mut().enumerate() {
            *f = (*f).min(self.limits[i]).min(self.cooldown_room[i]);
        }
        allocate(&mut specs, free);
        let active = |i: usize| specs[i].bid_top > 0 || specs[i].ask_top > 0;
        self.clear_required = (0..3).any(|i| !active(i) && self.ladders[i].quoted.is_some());
        let moved: Vec<bool> = LAYERS
            .iter()
            .zip(&self.ladders)
            .enumerate()
            .map(|(i, (layer, l))| {
                active(i)
                    && (self.clear_required
                        || refill
                        || l.quoted.is_none_or(|qd| {
                            depth(&qd.spec) != depth(&specs[i]) || must_move(qd, layer, s.unit, q, mark)
                        }))
            })
            .collect();
        let all = moved.iter().any(|&m| m);
        let out = (0..LAYERS.len())
            .filter(|&i| active(i) && (all || self.ladders[i].reshaped))
            .map(|i| {
                let move_now = moved[i] || self.ladders[i].reshaped || self.ladders[i].quoted.is_none();
                let spec = if move_now {
                    specs[i]
                } else {
                    self.ladders[i].quoted.expect("quoted").spec
                };
                (i, spec, moved[i])
            })
            .collect();
        Some((q, out))
    }

    pub fn sent(&mut self, i: usize, spec: &LadderSpec, q: Quote) {
        let keep_quote = self.ladders[i].quoted.filter(|qd| qd.spec == *spec).map(|qd| qd.quote);
        self.ladders[i].quoted = Some(Quoted {
            quote: keep_quote.unwrap_or(q),
            bid_top: spec.bid_top,
            ask_top: spec.ask_top,
            rpi_bid: spec.rpi_bid,
            rpi_ask: spec.rpi_ask,
            spec: *spec,
        });
        if keep_quote.is_none() {
            self.ladders[i].reshaped = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn all_on() -> Tuning {
        Tuning {
            sigma_spread: true,
            half_sigma_k: 1.5,
            horizon_s: 0.3,
            flow_bps: 3.0,
            mom_k: 0.3,
            rpi_tight: true,
            rpi_half_bps: 0.2,
            tox_k: 1.0,
            tox_max_bps: 5.0,
            ..Tuning::baseline()
        }
    }

    fn book(specs: &[LadderSpec], side: Side) -> Vec<(u64, u64)> {
        let mut levels: BTreeMap<u64, u64> = BTreeMap::new();
        for s in specs {
            let top = if side == Side::Bid { s.bid_top } else { s.ask_top };
            for l in 0..s.levels as u64 {
                if top > 0 {
                    let price = if side == Side::Bid {
                        top - l * s.step
                    } else {
                        top + l * s.step
                    };
                    *levels.entry(price).or_default() += s.size;
                }
            }
        }
        let mut out: Vec<(u64, u64)> = levels.into_iter().collect();
        if side == Side::Bid {
            out.reverse();
        }
        out
    }

    fn check(s: &LadderSpec, mark: u64) {
        let span = (s.levels as u64 - 1) * s.step;
        assert!(s.slot < MAX_LADDER_SLOTS && s.levels > 0 && s.levels <= MAX_LADDER_LEVELS && s.step > 0 && s.size > 0);
        assert!(s.bid_top > 0 || s.ask_top > 0);
        assert!(
            s.bid_top == 0 || (s.bid_top > span && s.bid_top < mark),
            "{s:?} at {mark}"
        );
        assert!(s.ask_top == 0 || s.ask_top > mark, "{s:?} at {mark}");
        assert!(s.rpi_bid == 0 || (s.rpi_bid > s.bid_top && s.rpi_bid <= mark && s.rpi_size > 0));
        assert!(s.rpi_ask == 0 || (s.rpi_ask < s.ask_top && s.rpi_ask >= mark && s.rpi_size > 0));
        assert!(s.rpi_bid == 0 || s.rpi_ask == 0 || s.rpi_bid < s.rpi_ask);
    }

    #[test]
    fn candidate_geometry_is_valid_before_budgeting() {
        let mut rng = Rng::new(1);
        for market in [1u16, 2, 3] {
            let s = shape(market);
            for _ in 0..2_000 {
                let mut forms = LAYERS.map(|l| Form::first(&mut rng, &l));
                for _ in 0..rng.int(0, 5) {
                    forms = std::array::from_fn(|i| forms[i].next(&mut rng, &LAYERS[i]));
                }
                let mark = rng.int(20_000, 900_000);
                let position = (rng.range(-1.1, 1.1) * s.max_inventory as f64) as i64;
                let centre = mark as i64 - skew_ticks(position, s, mark, 10.0);
                let half = rng.int(2, 20);
                let rpi = if rng.chance(0.5) { Some(rng.int(1, 12)) } else { None };
                let specs = candidate_ladders(
                    s,
                    position,
                    forms,
                    mark,
                    Quote {
                        centre,
                        half_bid: half,
                        half_ask: rng.int(2, 20),
                        rpi,
                    },
                );
                let full = position.unsigned_abs() >= s.max_inventory as u64;
                for (spec, layer) in specs.iter().zip(&LAYERS) {
                    check(spec, mark);
                    let mut nominal = (s.size * layer.size_pct) as f64 / 100.0;
                    if full && layer.slot == 1 {
                        let wide = LAYERS[2];
                        nominal += (s.size * wide.size_pct * wide.levels as u64) as f64 / 100.0 / layer.levels as f64;
                    }
                    assert!(spec.size as f64 <= nominal * (1.0 + JITTER) + 1.0);
                    if position == 0 {
                        assert!(spec.size as f64 >= nominal * (1.0 - JITTER) - 1.0);
                    }
                }
                assert_eq!(specs[0].bid_top == 0, position >= s.max_inventory);
                assert_eq!(specs[0].ask_top == 0, position <= -s.max_inventory);
            }
        }
    }

    #[test]
    fn candidate_backstop_stays_two_sided_and_the_backstop_moves_out() {
        let mut rng = Rng::new(4);
        for market in [1u16, 2, 3] {
            let s = shape(market);
            let mark = 600_000u64;
            let forms = LAYERS.map(|l| Form::first(&mut rng, &l));
            let mut last_gap: [i64; 2] = [0, 0];
            for frac in [0.5, 1.0, 1.3, 1.7, 2.5, 4.0] {
                let two_sided = true;
                for sign in [1i64, -1] {
                    let position = sign * (frac * s.max_inventory as f64) as i64;
                    let centre = mark as i64 - skew_ticks(position, s, mark, 10.0);
                    let specs = candidate_ladders(s, position, forms, mark, Quote::symmetric(centre, 2));
                    specs.iter().for_each(|sp| check(sp, mark));
                    let bids: u64 = specs
                        .iter()
                        .filter(|sp| sp.bid_top > 0)
                        .map(|sp| sp.levels as u64 * sp.size)
                        .sum();
                    let asks: u64 = specs
                        .iter()
                        .filter(|sp| sp.ask_top > 0)
                        .map(|sp| sp.levels as u64 * sp.size)
                        .sum();
                    let (grow, reduce) = if sign > 0 { (bids, asks) } else { (asks, bids) };
                    assert!(reduce > 0, "{market} at {position}: nothing reduces it");
                    assert_eq!(grow > 0, two_sided, "{market} at {position}: growing side {grow}");
                    if frac >= 1.0 {
                        assert!(
                            grow * 20 < reduce,
                            "{market} at {position}: backstop {grow} vs {reduce}"
                        );
                        let gap = if sign > 0 {
                            mark as i64
                                - specs
                                    .iter()
                                    .filter(|sp| sp.bid_top > 0)
                                    .map(|sp| sp.bid_top as i64)
                                    .max()
                                    .unwrap()
                        } else {
                            specs
                                .iter()
                                .filter(|sp| sp.ask_top > 0)
                                .map(|sp| sp.ask_top as i64)
                                .min()
                                .unwrap()
                                - mark as i64
                        };
                        let k = (sign < 0) as usize;
                        assert!(
                            gap > last_gap[k],
                            "{market} at {position}: gap {gap} not past {}",
                            last_gap[k]
                        );
                        last_gap[k] = gap;
                    }
                }
            }
        }
    }

    fn side_total(specs: &[LadderSpec], side: Side) -> u64 {
        book(specs, side).iter().map(|l| l.1).sum()
    }

    #[test]
    fn what_the_pool_shows_is_what_it_trades() {
        let mut rng = Rng::new(6);
        let classes = ["crypto", "crypto", "crypto", "crypto", "equity", "commodity"];
        for (i, market) in [1u16, 2, 3, 6, 12, 21].into_iter().enumerate() {
            let p = profile(market, classes[i]);
            for _ in 0..300 {
                let price = rng.int(5_000, 2_000_000);
                let s = shape_at(market, price, p, rng.range(1e4, 5e7));
                let mmp = mmp_config(&s);
                let forms = LAYERS.map(|l| Form::first(&mut rng, &l));
                let position = (rng.range(-0.999, 0.999) * s.max_inventory as f64) as i64;
                let centre = price as i64 - skew_ticks(position, s, price, 10.0);
                let specs = ladders(s, position, forms, price, Quote::symmetric(centre, rng.int(2, 30)));
                for (side, sign) in [(Side::Bid, 1i64), (Side::Ask, -1)] {
                    let swept = side_total(&specs, side);
                    assert!(
                        swept < mmp.delta_limit,
                        "{market}: a sweep of {swept} trips MMP at {}",
                        mmp.delta_limit
                    );
                    let after = position + sign * swept as i64;
                    assert!(
                        after.abs() as f64 <= 1.5 * (1.0 + JITTER) * s.max_inventory as f64 + 64.0,
                        "{market} at {position}: one sweep leaves {after} of {}",
                        s.max_inventory
                    );
                }
            }
        }
    }

    #[test]
    fn depth_follows_the_pool_equity_and_shrinks_on_the_growing_side() {
        let p = profile(1, "crypto");
        let forms = [Form {
            jitter: 1.0,
            bid_offset: 2,
            ask_offset: 2,
        }; 3];
        let mark = 900_000;
        let at = |usd: f64, pos_frac: f64| {
            let s = shape_at(1, mark, p, usd);
            let position = (pos_frac * s.max_inventory as f64) as i64;
            let specs = ladders(s, position, forms, mark, Quote::symmetric(mark as i64, 50));
            (s, side_total(&specs, Side::Bid), side_total(&specs, Side::Ask))
        };
        let (small, sb, _) = at(300_000.0, 0.0);
        let (big, bb, _) = at(3_000_000.0, 0.0);
        assert!((big.max_inventory as f64 / small.max_inventory as f64 - 10.0).abs() < 0.1);
        assert!((bb as f64 / sb as f64 - 10.0).abs() < 0.5, "{sb} -> {bb}");
        let full_side = big.max_inventory as f64;
        assert!(
            (bb as f64 / full_side - 1.0).abs() < 0.05,
            "a flat side is the budget: {bb} vs {full_side}"
        );
        let mut last = bb;
        for frac in [0.3, 0.6, 0.9, 1.0, 1.4] {
            let (_, bids, asks) = at(3_000_000.0, frac);
            assert!(
                bids < last || frac == 0.3 || (frac > 1.0 && bids <= last),
                "bids {bids} at {frac}"
            );
            if frac >= 1.0 {
                assert_eq!(bids, 0);
            }

            assert!(
                asks as f64 >= (if frac == 0.9 { 0.80 } else { 0.95 }) * full_side,
                "reducing side {asks} at {frac}"
            );
            assert!((asks as f64) < 1.05 * full_side, "reducing side {asks} at {frac}");
            last = bids;
        }
        assert_eq!(last, 0);
    }

    #[test]
    fn hard_depth_includes_hidden_lots_and_rounding() {
        let mut rng = Rng::new(17);
        for usd in [0., 600., 600_000.] {
            let s = shape_at(1, 600_000, profile(1, "crypto"), usd);
            for _ in 0..10_000 {
                let forms = LAYERS.map(|l| Form::first(&mut rng, &l));
                for pos in [0, s.max_inventory / 2, -s.max_inventory, s.max_inventory] {
                    let specs = ladders(s, pos, forms, 600_000, Quote::symmetric(600_000, 30));
                    for i in 0..2 {
                        let total: u64 = specs.iter().map(|x| depth(x)[i]).sum();
                        assert!(total <= room(s, pos)[i]);
                        if pos == 0 && usd > 0.0 {
                            assert!(total > 0);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn taken_depth_is_refilled_soon_after_a_fill() {
        let mut rng = Rng::new(7);
        let mut st = PoolMarket::new(1, Tuning::baseline(), &mut rng, 0);
        st.on_prices(600_000, Some(600_000), 0);
        let (q, first) = st.plan(&mut rng, 0).expect("a mark");
        for (i, spec, _) in &first {
            st.sent(*i, spec, q);
        }
        let (_, quiet) = st.plan(&mut rng, 100).expect("a mark");
        assert!(quiet.iter().all(|x| !x.2), "nothing moved, nothing to send");
        st.on_fill(1, 600_001, false, 100);
        let (_, early) = st.plan(&mut rng, 100 + REFILL_MS - 1).expect("a mark");

        let before: u64 = first.iter().map(|x| depth(&x.1)[0]).sum();
        if !early.is_empty() {
            assert!(early.iter().map(|x| depth(&x.1)[0]).sum::<u64>() < before);
            for (i, s, _) in &early {
                st.sent(*i, s, q);
            }
        }
        let (_, refill) = st.plan(&mut rng, 100 + REFILL_MS).expect("a mark");
        assert_eq!(refill.iter().filter(|x| x.2).count(), 3, "every ladder is re-sent");
        for (i, s, _) in &refill {
            st.sent(*i, s, q);
        }
        let (_, after) = st.plan(&mut rng, 100 + REFILL_MS + 1).expect("a mark");
        assert!(after.iter().filter(|x| x.2).count() < 3, "once per fill burst");
    }

    #[test]
    fn centred_on_the_index_the_quotes_pull_the_mid_back_to_it() {
        let mut rng = Rng::new(5);
        let s = shape(1);
        let t0 = 0u64;
        let mut st = PoolMarket::new(1, Tuning::baseline(), &mut rng, t0);
        st.mark = Some(610_192.0);
        st.index = Some(609_239.0);
        let (_, specs) = st.plan(&mut rng, t0).expect("a mark");
        let specs: Vec<LadderSpec> = specs.into_iter().map(|x| x.1).collect();
        let bid = specs.iter().map(|sp| sp.bid_top.max(sp.rpi_bid)).max().unwrap();
        let ask = specs
            .iter()
            .filter(|sp| sp.ask_top > 0)
            .map(|sp| {
                if sp.rpi_ask > 0 {
                    sp.ask_top.min(sp.rpi_ask)
                } else {
                    sp.ask_top
                }
            })
            .min()
            .unwrap();
        let mid = (bid + ask) / 2;
        assert!(mid < 610_192 - 300, "mid {mid} should sit well below the mark");
        specs.iter().for_each(|sp| check(sp, 610_192));
        let _ = s;
    }

    #[test]
    fn the_book_is_tight_at_the_touch_irregular_and_deeper_further_out() {
        let mut rng = Rng::new(2);
        let n = 500;
        let (mut distinct, mut mirrored, mut deeper, mut repeats) = (0, 0, 0, 0);
        for k in 0..n {
            let s = Shape {
                max_inventory: 20_000,
                ..shape(1)
            };
            let forms = LAYERS.map(|l| Form::first(&mut rng, &l));
            let mark = rng.int(500_000, 700_000);
            let specs = ladders(s, 0, forms, mark, Quote::symmetric(mark as i64, 2));
            let (bids, asks) = (book(&specs, Side::Bid), book(&specs, Side::Ask));
            assert_eq!(asks[0].0 - bids[0].0, 4);
            for side in [&bids, &asks] {
                let top: Vec<u64> = side.iter().take(11).map(|l| l.1).collect();
                let mut sizes = top.clone();
                sizes.sort_unstable();
                sizes.dedup();
                distinct += sizes.len();
                repeats += top.windows(2).filter(|w| w[0] == w[1]).count();
                let near: u64 = top[..3].iter().sum();
                let far: u64 = side.iter().skip(3).take(19).map(|l| l.1).sum();
                deeper += (far * 3 > near * 19) as usize;
                if k < 3 && std::env::var("SHOW_BOOK").is_ok() {
                    println!(
                        "{:?}",
                        side.iter()
                            .take(22)
                            .map(|l| ((l.0 as i64 - mark as i64), l.1))
                            .collect::<Vec<_>>()
                    );
                }
            }
            let sizes = |b: &[(u64, u64)]| b.iter().take(11).map(|l| l.1).collect::<Vec<_>>();
            mirrored += (sizes(&bids) == sizes(&asks)) as usize;
        }
        if std::env::var("SHOW_BOOK").is_ok() {
            println!("distinct {distinct} mirrored {mirrored} deeper {deeper} repeats {repeats} over {n} books");
        }
        assert!(distinct >= 4 * 2 * n, "{distinct} distinct sizes over {n} books");
        assert!(repeats < 2 * n, "{repeats} equal neighbours over {n} books");
        assert!(
            deeper * 10 >= 9 * 2 * n,
            "larger behind the touch in only {deeper} of {} sides",
            2 * n
        );
        assert!(mirrored * 4 < n, "{mirrored} of {n} books mirrored");
    }

    #[test]
    fn the_ladders_never_cross_each_other_as_the_mark_moves() {
        let mut rng = Rng::new(3);
        for (market, tuning) in [
            (1u16, Tuning::baseline()),
            (3, Tuning::baseline()),
            (1, Tuning::default()),
            (3, Tuning::default()),
            (1, all_on()),
            (3, all_on()),
        ] {
            let t0 = 0u64;
            let mut st = PoolMarket::new(market, tuning, &mut rng, t0);
            let mut live: [Option<LadderSpec>; 3] = [None; 3];
            let mut mark = 600_000i64;
            let (mut inner_moves, mut other_moves) = (0u32, 0u32);
            for step in 0..20_000u64 {
                let now = t0 + 50 * step;
                let jump = if rng.chance(0.02) { 40 } else { 3 } * st.shape.unit as i64;
                mark += rng.int(0, 2 * jump as u64) as i64 - jump;
                let index = mark as f64 + (step as f64 / 700.0).cos() * 60.0 * st.shape.unit as f64;
                st.on_prices(mark as u64, Some(index as u64), now);
                st.vol = if step % 3_000 < 300 { 4_000.0 } else { 0.0 };
                if rng.chance(0.05) {
                    let q = rng.int(1, 200) as i64 * if rng.chance(0.5) { 1 } else { -1 };
                    st.on_fill(q, mark as u64, rng.chance(0.3), now);
                }
                st.position = ((step as f64 / 900.0).sin() * 1.7 * st.shape.max_inventory as f64) as i64;
                let (centre, specs) = st.plan(&mut rng, now).expect("a mark");
                if specs.iter().any(|x| x.2) || step % 20 == 0 {
                    if specs.iter().any(|x| x.2) {
                        live = [None; 3];
                    }
                    for (i, spec, moved) in &specs {
                        check(spec, mark as u64);
                        st.sent(*i, spec, centre);
                        if rng.chance(0.1) {
                            st.unquote(*i);
                            continue;
                        }
                        live[*i] = Some(*spec);
                        if *moved {
                            *(if *i == 0 { &mut inner_moves } else { &mut other_moves }) += 1;
                        }
                    }
                }
                let specs: Vec<LadderSpec> = live.iter().flatten().copied().collect();
                let best_bid = specs
                    .iter()
                    .filter(|s| s.bid_top > 0)
                    .map(|s| s.bid_top.max(s.rpi_bid))
                    .max();
                let best_ask = specs
                    .iter()
                    .filter(|s| s.ask_top > 0)
                    .map(|s| {
                        if s.rpi_ask > 0 {
                            s.ask_top.min(s.rpi_ask)
                        } else {
                            s.ask_top
                        }
                    })
                    .min();
                if let (Some(b), Some(a)) = (best_bid, best_ask) {
                    assert!(b < a, "crossed at step {step}: bid {b} ask {a} mark {mark} {specs:?}");
                    assert!(b <= mark as u64 && a >= mark as u64);
                }
            }
            assert!(other_moves < inner_moves, "{other_moves} vs {inner_moves}");
        }
    }
}
