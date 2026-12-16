use std::collections::BTreeMap;

use nd_types::*;

use crate::records::{BookKey, LadderState, MarginTier};
use crate::store::Store;
use crate::{Engine, SigPolicy};

#[derive(Clone, Copy, Default, Debug)]
struct Exposure {
    size: i64,
    entry: i64,
    funding_snap: i128,
    bids: u64,
    asks: u64,
    leverage: u16,
    isolated: bool,
    bucket: i64,
}

impl Exposure {
    fn worst(&self) -> u64 {
        let up = (self.size as i128 + self.bids as i128).unsigned_abs();
        let down = (self.size as i128 - self.asks as i128).unsigned_abs();
        up.max(down).min(u64::MAX as u128) as u64
    }
}

pub(crate) enum Change<'a> {
    Order {
        market: MarketId,
        side: Side,
        qty: Qty,
    },
    Amend {
        market: MarketId,
        side: Side,
        from: Qty,
        to: Qty,
    },
    Ladder(&'a LadderSpec),
}

#[inline]
fn ladder_totals(l: &LadderState) -> (u64, u64) {
    l.totals()
}

fn spec_totals(s: &LadderSpec) -> (u64, u64) {
    let lit = s.levels as u64 * s.size;
    let bids = if s.bid_top > 0 { lit } else { 0 } + if s.rpi_bid > 0 { s.rpi_size } else { 0 };
    let asks = if s.ask_top > 0 { lit } else { 0 } + if s.rpi_ask > 0 { s.rpi_size } else { 0 };
    (bids, asks)
}

pub fn requirement(tiers: &[MarginTier], notional: u128, maintenance: bool) -> u128 {
    let t = tiers
        .iter()
        .find(|t| notional <= t.max_notional as u128)
        .or(tiers.last());
    t.map_or(0, |t| {
        notional * if maintenance { t.mm_bps } else { t.im_bps } as u128 / 10_000
    })
}

pub fn requirement_marginal(tiers: &[MarginTier], notional: u128, maintenance: bool) -> u128 {
    bracketed(tiers, notional, |t| if maintenance { t.mm_bps } else { t.im_bps })
}

pub(crate) fn requirement_by(tiers: &[MarginTier], notional: u128, maintenance: bool, marginal: bool) -> u128 {
    if marginal {
        requirement_marginal(tiers, notional, maintenance)
    } else {
        requirement(tiers, notional, maintenance)
    }
}

fn bracketed(tiers: &[MarginTier], notional: u128, rate: impl Fn(&MarginTier) -> u32) -> u128 {
    let (mut acc, mut lo) = (0u128, 0u128);
    for (i, t) in tiers.iter().enumerate() {
        if lo >= notional {
            break;
        }
        let hi = if i + 1 == tiers.len() {
            notional
        } else {
            (t.max_notional as u128).min(notional)
        };
        if hi > lo {
            acc = acc.saturating_add((hi - lo).saturating_mul(rate(t) as u128));
            lo = hi;
        }
    }
    acc / 10_000
}

pub fn initial_requirement(tiers: &[MarginTier], notional: u128, leverage: u16) -> u128 {
    initial_requirement_scaled(tiers, notional, leverage, 100, false)
}

pub(crate) fn initial_requirement_by(tiers: &[MarginTier], notional: u128, leverage: u16, marginal: bool) -> u128 {
    initial_requirement_scaled(tiers, notional, leverage, 100, marginal)
}

#[inline]
pub(crate) fn initial_requirement_scaled(
    tiers: &[MarginTier],
    notional: u128,
    leverage: u16,
    im_pct: u32,
    marginal: bool,
) -> u128 {
    let rate = |t: &MarginTier| {
        if im_pct == 100 {
            t.im_bps
        } else {
            ((t.im_bps as u64 * im_pct as u64 / 100).min(10_000) as u32).max(t.mm_bps)
        }
    };
    let req = if marginal {
        bracketed(tiers, notional, rate)
    } else {
        let t = tiers
            .iter()
            .find(|t| notional <= t.max_notional as u128)
            .or(tiers.last());
        t.map_or(0, |t| notional * rate(t) as u128 / 10_000)
    };
    if leverage == 0 {
        req
    } else {
        req.max(notional.div_ceil(leverage as u128))
    }
}

pub fn max_leverage(tiers: &[MarginTier]) -> u16 {
    tiers
        .first()
        .map_or(1, |t| (10_000 / t.im_bps.max(1)).clamp(1, u16::MAX as u32) as u16)
}

pub fn cap_leverage(tiers: &[MarginTier], max: u16) -> Vec<MarginTier> {
    let max = max.max(1) as u32;
    let mut im = (10_000 / max).max(1);
    if 10_000 / im > max {
        im += 1;
    }
    let mut out: Vec<MarginTier> = Vec::with_capacity(tiers.len());
    for t in tiers {
        let t = MarginTier {
            max_notional: t.max_notional,
            im_bps: t.im_bps.max(im),
            mm_bps: t.mm_bps.max(im / 2),
        };
        match out.last_mut() {
            Some(l) if (l.im_bps, l.mm_bps) == (t.im_bps, t.mm_bps) => l.max_notional = t.max_notional,
            _ => out.push(t),
        }
    }
    out
}

pub fn cap_leverage_im(tiers: &[MarginTier], max: u16) -> Vec<MarginTier> {
    let max = max.max(1) as u32;
    let mut im = (10_000 / max).max(1);
    if 10_000 / im > max {
        im += 1;
    }
    let mut out: Vec<MarginTier> = Vec::with_capacity(tiers.len());
    for t in tiers {
        let t = MarginTier {
            max_notional: t.max_notional,
            im_bps: t.im_bps.max(im),
            mm_bps: t.mm_bps,
        };
        match out.last_mut() {
            Some(l) if (l.im_bps, l.mm_bps) == (t.im_bps, t.mm_bps) => l.max_notional = t.max_notional,
            _ => out.push(t),
        }
    }
    out
}

pub(crate) struct FillGuard {
    side: Side,
    mark: i128,
    qptl: i128,
    isolated: bool,
    equity: i128,
    size0: i64,
    other_im: u128,
    other_mm: u128,
    bids: u64,
    asks: u64,
    order_qty: u64,
    rests: bool,
    tiers: Vec<MarginTier>,
    leverage: u16,
    im_pct: u32,
    delta: i64,
    cash: i128,
    topup: i128,
    cross_free: i128,
    v5: bool,
    pub(crate) maker: bool,
    filled: u64,
}

pub(crate) fn isolated_add(prev: i64, next: i64, old_im: u128, new_im: u128, loss: i128) -> i128 {
    if next == 0 || (prev.signum() == next.signum() && next.unsigned_abs() <= prev.unsigned_abs()) {
        return 0;
    }
    let held = if prev.signum() == next.signum() { old_im } else { 0 };
    let opened = if prev.signum() == next.signum() {
        next.abs_diff(prev)
    } else {
        next.unsigned_abs()
    };
    let filled = next.abs_diff(prev) as i128;
    new_im.saturating_sub(held) as i128 + (loss / filled) * opened as i128
}

impl FillGuard {
    fn im(&self, notional: u128) -> u128 {
        initial_requirement_scaled(&self.tiers, notional, self.leverage, self.im_pct, true)
    }

    fn step(&self, x: u64, price: Price) -> (i64, i64, i128, i128, i128) {
        let d = match self.side {
            Side::Bid => x as i64,
            Side::Ask => -(x as i64),
        };
        let prev = self.size0 + self.delta;
        let next = prev + d;
        let mut topup = 0;
        if self.isolated && self.v5 {
            let unit = (self.mark * self.qptl) as u128;
            let im = |s: i64| self.im(s.unsigned_abs() as u128 * unit);

            let used = self.filled + x;
            let mut e = Exposure {
                size: next,
                bids: self.bids,
                asks: self.asks,
                ..Default::default()
            };
            let side = if self.side == Side::Bid {
                &mut e.bids
            } else {
                &mut e.asks
            };
            if self.maker {
                *side = side.saturating_sub(used);
            } else if self.rests {
                *side = side.saturating_add(self.order_qty.saturating_sub(used));
            }
            let reserve = self.im(e.worst() as u128 * unit).saturating_sub(im(next)) as i128;
            let available = (self.cross_free - reserve).max(0);
            let loss = (d as i128 * (price as i128 - self.mark) * self.qptl).max(0);
            topup = isolated_add(prev, next, im(prev), im(next), loss).min(available);
        } else if self.isolated {
            let unit = price as u128 * self.qptl as u128;
            let im = |s: i64| {
                initial_requirement_scaled(&self.tiers, s.unsigned_abs() as u128 * unit, self.leverage, 100, true)
                    as i128
            };
            let held = if prev.signum() * next.signum() < 0 { 0 } else { im(prev) };
            topup = (im(next) - held).max(0).min(self.cross_free.max(0));
        }
        let value =
            |delta: i64, cash: i128, topup: i128| self.equity + delta as i128 * self.mark * self.qptl - cash + topup;
        let before = value(self.delta, self.cash, self.topup);
        let after = value(
            self.delta + d,
            self.cash + d as i128 * price as i128 * self.qptl,
            self.topup + topup,
        );
        (prev, next, before, after, topup)
    }

    pub(crate) fn allows(&self, x: u64, price: Price) -> bool {
        let (prev, next, before, after, _) = self.step(x, price);
        let unit = (self.mark * self.qptl) as u128;
        let rest = if self.rests {
            self.order_qty.saturating_sub(self.filled + x)
        } else {
            0
        };
        let (im, mm) = if self.isolated {
            let n = next.unsigned_abs() as u128 * unit;
            (self.im(n), requirement_marginal(&self.tiers, n, true))
        } else {
            let (b, a) = match self.side {
                Side::Bid => (self.bids.saturating_add(rest), self.asks),
                Side::Ask => (self.bids, self.asks.saturating_add(rest)),
            };
            let e = Exposure {
                size: next,
                bids: b,
                asks: a,
                ..Exposure::default()
            };
            (
                self.other_im + self.im(e.worst() as u128 * unit),
                self.other_mm + requirement_marginal(&self.tiers, next.unsigned_abs() as u128 * unit, true),
            )
        };
        if after >= im as i128 {
            return true;
        }
        let reducing = prev != 0 && (next == 0 || (prev.signum() == next.signum() && next.abs() < prev.abs()));
        reducing && (after >= mm as i128 || after >= before || after >= 0)
    }

    pub(crate) fn commit(&mut self, x: u64, price: Price) {
        let (_, _, _, _, topup) = self.step(x, price);
        let d = match self.side {
            Side::Bid => x as i64,
            Side::Ask => -(x as i64),
        };
        self.delta += d;
        self.cash += d as i128 * price as i128 * self.qptl;
        self.topup += topup;
        self.cross_free -= topup;
        self.filled += x;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarginState {
    pub equity: i128,
    pub initial: u128,
    pub maintenance: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionMargin {
    pub market: MarketId,
    pub size: i64,
    pub entry_notional: i64,
    pub mark: Price,
    pub unrealized: i128,
    pub pending_funding: i64,
    pub initial: u128,
    pub maintenance: u128,
    pub mm_bps: u32,
    pub liquidation_price: Option<Price>,
    pub isolated: bool,
    pub leverage: u16,
    pub isolated_margin: i64,
}

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub fn position_margins(&mut self, account: AccountId) -> Vec<PositionMargin> {
        let Some(collateral) = self.store.ledger(account).map(|l| l.collateral) else {
            return Vec::new();
        };
        let mg = self.v1();
        let ex = self.exposures(account);
        let iso = self.isolated_total(account);
        let total = self.cross(&ex, collateral - iso);
        let mut out = Vec::new();
        for (&m, e) in &ex {
            if e.size == 0 {
                continue;
            }
            let pending_funding = self.store.market(m).map_or(0, |mk| {
                crate::funding::pending(e.size, mk.funding_index, e.funding_snap)
            });
            let mut p = PositionMargin {
                market: m,
                size: e.size,
                entry_notional: e.entry,
                mark: 0,
                unrealized: 0,
                pending_funding,
                initial: 0,
                maintenance: 0,
                mm_bps: 0,
                liquidation_price: None,
                isolated: e.isolated,
                leverage: e.leverage,
                isolated_margin: if e.isolated { e.bucket } else { 0 },
            };
            let open = self.market_open(m);
            let mut liq_input = None;
            if let Some(mk) = self.store.market(m)
                && mk.mark > 0
            {
                let mark = mk.mark;
                let qptl = mk.config.quote_per_tick_lot;
                let im_pct = if open { 100 } else { mk.config.offhours.im_pct };
                let tiers = &mk.config.margin_tiers;
                let unit = mark as u128 * qptl as u128;
                let notional = e.size.unsigned_abs() as u128 * unit;
                p.mark = mark;
                p.unrealized = e.size as i128 * unit as i128 - e.entry as i128;
                p.maintenance = requirement_by(tiers, notional, true, mg);
                p.initial = initial_requirement_scaled(tiers, e.worst() as u128 * unit, e.leverage, im_pct, mg);
                let tier = tiers
                    .iter()
                    .find(|t| notional <= t.max_notional as u128)
                    .or(tiers.last());
                p.mm_bps = tier.map_or(0, |t| t.mm_bps);

                let below = (notional * p.mm_bps as u128 / 10_000) as i128 - p.maintenance as i128;
                liq_input = Some((mark, qptl, below));
            }
            if let Some((mark, qptl, below)) = liq_input {
                let (s, q) = (e.size as i128, qptl as i128);
                let (m_other, equity) = if e.isolated {
                    (-below, self.isolated_value(m, e).map_or(0, |v| v.equity))
                } else {
                    ((total.maintenance - p.maintenance) as i128 - below, total.equity)
                };
                let num = (m_other - equity + s * q * mark as i128) * 10_000;
                let den = q * (s * 10_000 - s.abs() * p.mm_bps as i128);
                if den != 0 {
                    let (n, d) = if den < 0 { (-num, -den) } else { (num, den) };
                    let x = if s > 0 {
                        n.div_euclid(d)
                    } else {
                        n.div_euclid(d) + (n.rem_euclid(d) != 0) as i128
                    };
                    p.liquidation_price = (x > 0 && x <= u64::MAX as i128).then_some(x as Price);
                }
            }
            out.push(p);
        }
        out
    }

    fn exposures(&mut self, account: AccountId) -> BTreeMap<MarketId, Exposure> {
        let mut out: BTreeMap<MarketId, Exposure> = BTreeMap::new();
        if let Some(l) = self.store.ledger(account) {
            for p in &l.positions {
                let e = out.entry(p.market).or_default();
                e.size = p.size;
                e.entry = p.entry_notional;
                e.funding_snap = p.funding_snap;
            }
        }
        let settings = self
            .store
            .activity(account)
            .map(|a| a.margin_settings.clone())
            .unwrap_or_default();
        let (keys, ladder_markets) = match self.store.activity(account) {
            Some(a) => (
                a.open_orders.iter().map(|o| o.key).collect::<Vec<_>>(),
                a.ladder_markets.clone(),
            ),
            None => return out,
        };
        for k in keys {
            if let Some(o) = self.store.book_get(&k) {
                let e = out.entry(k.market).or_default();
                match k.book.side() {
                    Side::Bid => e.bids += o.remaining,
                    Side::Ask => e.asks += o.remaining,
                }
            }
        }
        for m in ladder_markets {
            let totals = self.store.market(m).map(|mk| {
                mk.ladders
                    .iter()
                    .filter(|l| l.account == account)
                    .map(ladder_totals)
                    .fold((0u64, 0u64), |(x, y), (b, a)| (x + b, y + a))
            });
            if let Some((b, a)) = totals {
                let e = out.entry(m).or_default();
                e.bids += b;
                e.asks += a;
            }
        }
        if self.v1() {
            for m in self.trigger_markets(account) {
                let totals = self.store.market(m).map(|mk| {
                    mk.triggers
                        .iter()
                        .filter(|t| t.account == account && !t.order.reduce_only)
                        .fold((0u64, 0u64), |(b, a), t| match t.order.side {
                            Side::Bid => (b.saturating_add(t.order.qty), a),
                            Side::Ask => (b, a.saturating_add(t.order.qty)),
                        })
                });
                if let Some((b, a)) = totals
                    && (b, a) != (0, 0)
                {
                    let e = out.entry(m).or_default();
                    e.bids = e.bids.saturating_add(b);
                    e.asks = e.asks.saturating_add(a);
                }
            }
        }
        for mm in settings {
            let e = out.entry(mm.market).or_default();
            (e.leverage, e.isolated, e.bucket) = (mm.leverage, mm.isolated, mm.margin);
        }
        if let Some(vid) = self.vault_of_account(account)
            && let Some(max_lev) = self.store.vault(vid).map(|v| v.params.max_leverage as u16)
            && max_lev > 0
        {
            for e in out.values_mut() {
                if e.leverage == 0 || e.leverage > max_lev {
                    e.leverage = max_lev;
                }
            }
        }
        out
    }

    pub fn isolated_total(&mut self, account: AccountId) -> i64 {
        self.store.activity(account).map_or(0, |a| {
            a.margin_settings.iter().filter(|m| m.isolated).map(|m| m.margin).sum()
        })
    }

    fn isolated_value(&mut self, market: MarketId, e: &Exposure) -> Option<MarginState> {
        let mg = self.v1();
        let open = self.market_open(market);
        let mk = self.store.market(market)?;
        if mk.mark == 0 {
            return None;
        }
        let funding = crate::funding::pending(e.size, mk.funding_index, e.funding_snap);
        let im_pct = if open { 100 } else { mk.config.offhours.im_pct };
        let unit = mk.mark as u128 * mk.config.quote_per_tick_lot as u128;
        let notional = e.size.unsigned_abs() as u128 * unit;
        Some(MarginState {
            equity: e.bucket as i128 + funding as i128 + e.size as i128 * unit as i128 - e.entry as i128,
            initial: initial_requirement_scaled(&mk.config.margin_tiers, notional, e.leverage, im_pct, mg),
            maintenance: requirement_by(&mk.config.margin_tiers, notional, true, mg),
        })
    }

    pub fn isolated_margin(&mut self, account: AccountId, market: MarketId) -> Option<MarginState> {
        let ex = self.exposures(account);
        let e = *ex.get(&market).filter(|e| e.isolated)?;
        self.isolated_value(market, &e)
    }

    pub fn total_equity(&mut self, account: AccountId) -> Option<i128> {
        let (collateral, positions) = {
            let l = self.store.ledger(account)?;
            if l.positions.is_empty() {
                return Some(l.collateral as i128);
            }
            (l.collateral, l.positions.clone())
        };
        let mut eq = collateral as i128;
        for p in &positions {
            if p.size == 0 && p.entry_notional == 0 {
                continue;
            }
            let Some(mk) = self.store.market(p.market) else {
                continue;
            };
            eq += crate::funding::pending(p.size, mk.funding_index, p.funding_snap) as i128;
            if mk.mark > 0 {
                eq += p.size as i128 * (mk.mark as i128 * mk.config.quote_per_tick_lot as i128)
                    - p.entry_notional as i128;
            }
        }
        Some(eq)
    }

    pub fn liquidatable(&mut self, account: AccountId) -> Option<Option<MarketId>> {
        let collateral = {
            let l = self.store.ledger(account)?;
            if l.positions.is_empty() {
                return None;
            }
            l.collateral
        };
        let ex = self.exposures(account);

        let v1 = self.v1();
        let fresh = |s: &mut Self, m: MarketId| !v1 || !s.is_stale(m);
        let cross_held = ex.values().any(|e| !e.isolated && e.size != 0);
        let cross_fresh = ex
            .iter()
            .filter(|(_, e)| !e.isolated && e.size != 0)
            .map(|(&m, _)| m)
            .collect::<Vec<_>>()
            .into_iter()
            .any(|m| fresh(self, m));
        let iso = self.isolated_total(account);
        let c = self.cross(&ex, collateral - iso);
        if cross_held && cross_fresh && c.equity < c.maintenance as i128 {
            return Some(None);
        }
        for (&m, e) in &ex {
            if e.isolated
                && e.size != 0
                && fresh(self, m)
                && self
                    .isolated_value(m, e)
                    .is_some_and(|v| v.equity < v.maintenance as i128)
            {
                return Some(Some(m));
            }
        }
        if v1 && cross_held && c.equity < c.maintenance as i128 {
            return Some(None);
        }
        None
    }

    pub(crate) fn scope_margin(&mut self, account: AccountId, scope: Option<MarketId>) -> Option<MarginState> {
        match scope {
            None => self.margin(account),
            Some(m) => self.isolated_margin(account, m),
        }
    }

    fn cross_market_initial(&mut self, market: MarketId, e: &Exposure) -> u128 {
        let mg = self.v1();
        let open = self.market_open(market);
        let Some(mk) = self.store.market(market) else { return 0 };
        if mk.mark == 0 {
            return 0;
        }
        let im_pct = if open { 100 } else { mk.config.offhours.im_pct };
        let unit = mk.mark as u128 * mk.config.quote_per_tick_lot as u128;
        let worst = initial_requirement_scaled(
            &mk.config.margin_tiers,
            e.worst() as u128 * unit,
            e.leverage,
            im_pct,
            mg,
        );
        if e.isolated {
            let held = initial_requirement_scaled(
                &mk.config.margin_tiers,
                e.size.unsigned_abs() as u128 * unit,
                e.leverage,
                im_pct,
                mg,
            );
            worst.saturating_sub(held)
        } else {
            worst
        }
    }

    fn cross(&mut self, ex: &BTreeMap<MarketId, Exposure>, collateral: i64) -> MarginState {
        let mg = self.v1();
        let mut s = MarginState {
            equity: collateral as i128,
            initial: 0,
            maintenance: 0,
        };
        for (&m, e) in ex {
            let open = self.market_open(m);
            let Some(mk) = self.store.market(m) else { continue };
            if e.isolated {
                if mk.mark > 0 {
                    let im_pct = if open { 100 } else { mk.config.offhours.im_pct };
                    let unit = mk.mark as u128 * mk.config.quote_per_tick_lot as u128;
                    let worst = initial_requirement_scaled(
                        &mk.config.margin_tiers,
                        e.worst() as u128 * unit,
                        e.leverage,
                        im_pct,
                        mg,
                    );
                    let held = initial_requirement_scaled(
                        &mk.config.margin_tiers,
                        e.size.unsigned_abs() as u128 * unit,
                        e.leverage,
                        im_pct,
                        mg,
                    );
                    s.initial += worst.saturating_sub(held);
                }
                continue;
            }
            let funding = crate::funding::pending(e.size, mk.funding_index, e.funding_snap);
            s.equity += funding as i128;
            if mk.mark == 0 {
                continue;
            }
            let im_pct = if open { 100 } else { mk.config.offhours.im_pct };
            let unit = mk.mark as u128 * mk.config.quote_per_tick_lot as u128;
            s.equity += e.size as i128 * unit as i128 - e.entry as i128;
            s.maintenance += requirement_by(&mk.config.margin_tiers, e.size.unsigned_abs() as u128 * unit, true, mg);
            s.initial += initial_requirement_scaled(
                &mk.config.margin_tiers,
                e.worst() as u128 * unit,
                e.leverage,
                im_pct,
                mg,
            );
        }
        s
    }

    pub fn margin(&mut self, account: AccountId) -> Option<MarginState> {
        let collateral = self.store.ledger(account)?.collateral;
        let ex = self.exposures(account);
        let iso = self.isolated_total(account);
        Some(self.cross(&ex, collateral - iso))
    }

    pub(crate) fn cross_free(&mut self, account: AccountId) -> i128 {
        let Some(collateral) = self.store.ledger(account).map(|l| l.collateral) else {
            return 0;
        };
        let ex = self.exposures(account);
        let cross = collateral - self.isolated_total(account);
        let c = self.cross(&ex, cross);
        ((cross as i128).min(c.equity) - c.initial as i128).max(0)
    }

    pub(crate) fn maker_equity(&mut self, account: AccountId, market: MarketId) -> Option<i128> {
        if is_nlpv_account(account) {
            return None;
        }
        let collateral = self.store.ledger(account)?.collateral;
        let ex = self.exposures(account);
        let e = ex.get(&market).copied().unwrap_or_default();
        if e.isolated {
            return self.isolated_value(market, &e).map(|v| v.equity);
        }
        let iso = self.isolated_total(account);
        Some(self.cross(&ex, collateral - iso).equity)
    }

    pub(crate) fn fill_guard(
        &mut self,
        account: AccountId,
        market: MarketId,
        side: Side,
        qty: Qty,
        rests: bool,
    ) -> Option<FillGuard> {
        if is_nlpv_account(account) {
            return None;
        }
        let collateral = self.store.ledger(account)?.collateral;
        let open = self.market_open(market);
        let (mark, qptl, tiers, im_pct) = {
            let mk = self.store.market(market)?;
            if mk.mark == 0 {
                return None;
            }
            let im_pct = if open { 100 } else { mk.config.offhours.im_pct };
            (
                mk.mark,
                mk.config.quote_per_tick_lot,
                mk.config.margin_tiers.clone(),
                im_pct,
            )
        };
        let ex = self.exposures(account);
        let e = ex.get(&market).copied().unwrap_or_default();
        let iso = self.isolated_total(account);
        let cross = self.cross(&ex, collateral - iso);
        let unit = mark as u128 * qptl as u128;
        let (equity, other_im, other_mm, cross_free) = if e.isolated {
            let v = self.isolated_value(market, &e)?;
            let reserved = if self.v5() {
                self.cross_market_initial(market, &e)
            } else {
                0
            };
            let free = (((collateral - iso) as i128).min(cross.equity)
                - cross.initial.saturating_sub(reserved) as i128)
                .max(0);
            (v.equity, 0, 0, free)
        } else {
            let own_im = initial_requirement_scaled(&tiers, e.worst() as u128 * unit, e.leverage, im_pct, true);
            let own_mm = requirement_marginal(&tiers, e.size.unsigned_abs() as u128 * unit, true);
            (
                cross.equity,
                cross.initial.saturating_sub(own_im),
                cross.maintenance.saturating_sub(own_mm),
                0,
            )
        };
        Some(FillGuard {
            side,
            mark: mark as i128,
            qptl: qptl as i128,
            isolated: e.isolated,
            equity,
            size0: e.size,
            other_im,
            other_mm,
            bids: e.bids,
            asks: e.asks,
            order_qty: qty,
            rests,
            tiers,
            leverage: e.leverage,
            im_pct,
            delta: 0,
            cash: 0,
            topup: 0,
            cross_free,
            maker: false,
            v5: self.v5(),
            filled: 0,
        })
    }

    pub(crate) fn clear_growing_quotes(&mut self) {
        let accounts = self
            .store
            .vault(NLPV_VAULT_ID)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        for a in accounts {
            for (m, e) in self.exposures(a) {
                if e.bids > e.size.min(0).unsigned_abs() || e.asks > e.size.max(0) as u64 {
                    self.cancel_all(a, Some(m), CancelReason::MassCancel);
                }
            }
        }
    }

    fn single_market_worst(&mut self, account: AccountId, change: &Change) -> (MarketId, u64, u64, bool) {
        let market = match change {
            Change::Order { market, .. } | Change::Amend { market, .. } => *market,
            Change::Ladder(spec) => spec.market,
        };
        let size = self.store.ledger(account).map_or(0, |l| l.position(market));
        let mut bids = 0u64;
        let mut asks = 0u64;
        let open_in_market: Vec<BookKey> = self
            .store
            .activity(account)
            .map(|a| {
                a.open_orders
                    .iter()
                    .filter(|o| o.key.market == market)
                    .map(|o| o.key)
                    .collect()
            })
            .unwrap_or_default();
        for k in open_in_market {
            if let Some(o) = self.store.book_get(&k) {
                match k.book.side() {
                    Side::Bid => bids += o.remaining,
                    Side::Ask => asks += o.remaining,
                }
            }
        }
        let mut old_slot = (0u64, 0u64);
        let target_slot = match change {
            Change::Ladder(spec) => Some(spec.slot),
            _ => None,
        };
        if let Some(mk) = self.store.market(market) {
            for l in &mk.ladders {
                if l.account == account {
                    let (b, a) = ladder_totals(l);
                    bids += b;
                    asks += a;
                    if target_slot == Some(l.spec.slot) {
                        old_slot = (b, a);
                    }
                }
            }
        }
        let worst = |b: u64, a: u64| {
            let up = (size as i128 + b as i128).unsigned_abs();
            let down = (size as i128 - a as i128).unsigned_abs();
            up.max(down).min(u64::MAX as u128) as u64
        };
        let before_worst = worst(bids, asks);
        let (ab, aa) = match change {
            Change::Order {
                side: Side::Bid, qty, ..
            } => (bids.saturating_add(*qty), asks),
            Change::Order {
                side: Side::Ask, qty, ..
            } => (bids, asks.saturating_add(*qty)),
            Change::Amend {
                side: Side::Bid,
                from,
                to,
                ..
            } => (bids.saturating_sub(*from).saturating_add(*to), asks),
            Change::Amend {
                side: Side::Ask,
                from,
                to,
                ..
            } => (bids, asks.saturating_sub(*from).saturating_add(*to)),
            Change::Ladder(spec) => {
                let (nb, na) = spec_totals(spec);
                (
                    bids.saturating_sub(old_slot.0).saturating_add(nb),
                    asks.saturating_sub(old_slot.1).saturating_add(na),
                )
            }
        };
        let reducing = ab <= size.min(0).unsigned_abs() && aa <= size.max(0) as u64;
        (market, before_worst, worst(ab, aa), reducing)
    }

    pub(crate) fn check_through_mark(
        &mut self,
        account: AccountId,
        market: MarketId,
        quotes: &[(Side, Price, Qty)],
    ) -> Result<(), RejectReason> {
        if !self.v1() || is_nlpv_account(account) {
            return Ok(());
        }
        let Some((mark, qptl)) = self
            .store
            .market(market)
            .filter(|m| m.mark > 0)
            .map(|m| (m.mark as i128, m.config.quote_per_tick_lot as i128))
        else {
            return Ok(());
        };
        let loss: i128 = quotes
            .iter()
            .map(|&(side, price, qty)| {
                let through = match side {
                    Side::Bid => price as i128 - mark,
                    Side::Ask => mark - price as i128,
                };
                through.max(0) * qty as i128 * qptl
            })
            .sum();
        if loss == 0 {
            return Ok(());
        }
        let Some(collateral) = self.store.ledger(account).map(|l| l.collateral) else {
            return Err(RejectReason::UnknownAccount);
        };
        let ex = self.exposures(account);
        let e = ex.get(&market).copied().unwrap_or_default();
        let reduces = quotes.iter().all(|&(side, _, qty)| match side {
            Side::Bid => e.size < 0 && qty <= e.size.unsigned_abs(),
            Side::Ask => e.size > 0 && qty <= e.size.unsigned_abs(),
        });
        let (equity, initial) = if e.isolated {
            match self.isolated_value(market, &e) {
                Some(v) => (v.equity, v.initial),
                None => return Err(RejectReason::InsufficientMargin),
            }
        } else {
            let cross_collateral = collateral - self.isolated_total(account);
            let c = self.cross(&ex, cross_collateral);
            (c.equity, c.initial)
        };
        let floor = if reduces { 0 } else { initial as i128 };
        if equity - loss < floor {
            return Err(RejectReason::InsufficientMargin);
        }
        Ok(())
    }

    fn stale_haircut(&mut self, ex: &BTreeMap<MarketId, Exposure>) -> i128 {
        let mut cut = 0i128;
        for (&m, e) in ex {
            if e.isolated || e.size == 0 || !self.is_stale(m) {
                continue;
            }
            if let Some(mk) = self.store.market(m) {
                let notional = e.size.unsigned_abs() as i128 * mk.mark as i128 * mk.config.quote_per_tick_lot as i128;
                cut += notional * mk.config.price_band_bps as i128 / 10_000;
            }
        }
        cut
    }

    pub(crate) fn check_margin(&mut self, account: AccountId, change: Change) -> Result<(), RejectReason> {
        let Some(collateral) = self.store.ledger(account).map(|l| l.collateral) else {
            return Err(RejectReason::UnknownAccount);
        };
        if is_nlpv_account(account) {
            let (market, before_worst, after_worst, reducing) = self.single_market_worst(account, &change);
            if self.v5() && !reducing {
                if self.store.vault(NLPV_VAULT_ID).is_some_and(|v| v.unwind) {
                    return Err(RejectReason::VaultUnwinding);
                }
                if account == NLPV_LIQUIDATOR_ACCOUNT || self.pool_caps().2 {
                    return Err(RejectReason::PoolBrake);
                }
            }
            if after_worst <= before_worst {
                return Ok(());
            }
            if self.is_stale(market) {
                let require = self.store.globals().params.require_mark;
                let has_mark = self.store.market(market).is_some_and(|m| m.mark > 0);
                if require || has_mark {
                    return Err(RejectReason::MarketStale);
                }
            }
            let ex = self.exposures(account);
            let mut after_worst_map: BTreeMap<MarketId, u64> = ex.iter().map(|(&m, e)| (m, e.worst())).collect();
            after_worst_map.insert(market, after_worst);
            return self.check_pool_growth(account, &after_worst_map, market);
        }

        let mut ex = self.exposures(account);
        let market = match change {
            Change::Order { market, .. } | Change::Amend { market, .. } => market,
            Change::Ladder(spec) => spec.market,
        };
        let before_e = ex.get(&market).copied().unwrap_or_default();
        match change {
            Change::Order { market, side, qty } => {
                let e = ex.entry(market).or_default();
                match side {
                    Side::Bid => e.bids = e.bids.saturating_add(qty),
                    Side::Ask => e.asks = e.asks.saturating_add(qty),
                }
            }
            Change::Amend { market, side, from, to } => {
                let e = ex.entry(market).or_default();
                let v = match side {
                    Side::Bid => &mut e.bids,
                    Side::Ask => &mut e.asks,
                };
                *v = v.saturating_sub(from).saturating_add(to);
            }
            Change::Ladder(spec) => {
                let old = self.store.market(spec.market).and_then(|mk| {
                    mk.ladders
                        .iter()
                        .find(|l| l.account == account && l.spec.slot == spec.slot)
                        .map(ladder_totals)
                });
                let (ob, oa) = old.unwrap_or((0, 0));
                let (nb, na) = spec_totals(spec);
                let e = ex.entry(spec.market).or_default();
                e.bids = e.bids.saturating_sub(ob).saturating_add(nb);
                e.asks = e.asks.saturating_sub(oa).saturating_add(na);
            }
        }
        let grows = ex.get(&market).map_or(0, |e| e.worst()) > before_e.worst();
        if self.is_stale(market) {
            let require = self.store.globals().params.require_mark;
            let has_mark = self.store.market(market).is_some_and(|m| m.mark > 0);
            if grows && (require || has_mark) {
                return Err(RejectReason::MarketStale);
            }
        }
        if grows {
            let (cap, limit, oi, mark, qptl) = match self.store.market(market) {
                Some(m) => (
                    m.config.max_open_interest,
                    m.config.max_position_notional,
                    m.open_interest,
                    m.mark,
                    m.config.quote_per_tick_lot,
                ),
                None => (0, 0, 0, 0, 1),
            };

            if !self.v5() && cap > 0 && oi >= cap {
                return Err(RejectReason::OpenInterestCap);
            }
            let worst = ex.get(&market).map_or(0, |e| e.worst()) as u128;
            if limit > 0 && mark > 0 && worst * mark as u128 * qptl as u128 > limit as u128 {
                return Err(RejectReason::PositionLimit);
            }
        }
        if let Some(vid) = self.vault_of_account(account) {
            self.check_public_vault_trade(vid, market, grows)?;
            if let Some(max_lev) = self.store.vault(vid).map(|v| v.params.max_leverage as u16)
                && max_lev > 0
                && let Some(e) = ex.get_mut(&market)
                && (e.leverage == 0 || e.leverage > max_lev)
            {
                e.leverage = max_lev;
            }
        }
        let after_e = ex.get(&market).copied().unwrap_or_default();
        let before_im = self.cross_market_initial(market, &before_e);
        let after_im = self.cross_market_initial(market, &after_e);
        if after_im > before_im {
            let cross_collateral = collateral - self.isolated_total(account);
            let a = self.cross(&ex, cross_collateral);

            let haircut = if self.v2() { self.stale_haircut(&ex) } else { 0 };
            if a.initial as i128 > a.equity - haircut {
                return Err(RejectReason::InsufficientMargin);
            }
        }
        if grows
            && after_e.isolated
            && self
                .isolated_value(market, &after_e)
                .is_some_and(|v| v.equity < v.initial as i128)
        {
            return Err(RejectReason::InsufficientMargin);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_apply_to_the_whole_notional() {
        let t = crate::records::default_margin_tiers();
        assert_eq!(requirement(&t, 1_000, false), 50);
        assert_eq!(requirement(&t, 1_000, true), 25);
        assert_eq!(requirement(&t, 2_000_000_000_000, false), 200_000_000_000);
        assert_eq!(requirement(&t, u128::MAX / 10_000, true), u128::MAX / 10_000 / 10);
    }

    #[test]
    fn a_leverage_cap_only_tightens_and_merges_the_tiers_it_flattens() {
        let tier = |max_notional, im_bps, mm_bps| MarginTier {
            max_notional,
            im_bps,
            mm_bps,
        };
        let t = vec![
            tier(25_000, 10, 5),
            tier(100_000, 50, 25),
            tier(250_000, 100, 50),
            tier(1_000_000, 500, 250),
            tier(u64::MAX, 2_000, 1_000),
        ];
        let capped = cap_leverage(&t, 100);
        assert_eq!(
            capped,
            vec![
                tier(250_000, 100, 50),
                tier(1_000_000, 500, 250),
                tier(u64::MAX, 2_000, 1_000)
            ]
        );
        assert_eq!(max_leverage(&capped), 100);
        assert_eq!(cap_leverage(&capped, 1_000), capped, "a looser cap changes nothing");
        for n in [1u128, 24_000, 99_000, 240_000, 900_000, 9_000_000] {
            assert!(requirement(&capped, n, false) >= requirement(&t, n, false));
            assert!(requirement(&capped, n, false) >= n / 100);
        }
        for l in 1..=2_000u16 {
            let m = max_leverage(&cap_leverage(&t, l));
            assert!(m <= l && (l > 100 || m == l), "cap {l} gave {m}x");
        }
    }
}
