use nd_types::*;

use crate::store::Store;
use crate::{Engine, SigPolicy};

const BASIS_SCALE: i64 = 1_000;

pub(crate) const BASIS_SCALE_V1: i64 = 1_000_000;

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub(crate) fn apply_oracle(&mut self, b: &SignedPriceBatch) {
        let (key, last_ms, max_age, max_ahead) = {
            let g = self.store.globals();
            (
                g.oracle_key,
                g.oracle_ms,
                g.params.oracle_max_age_ms,
                g.params.oracle_max_ahead_ms,
            )
        };
        if !self.sigs.verify_oracle(&key, b) {
            return self.emit(Event::OracleRejected {
                reason: RejectReason::BadOracleSignature,
            });
        }
        let ts = b.batch.timestamp_ms;
        if ts <= last_ms || ts.saturating_add(max_age) < self.now || ts > self.now.saturating_add(max_ahead) {
            return self.emit(Event::OracleRejected {
                reason: RejectReason::OracleTimestamp,
            });
        }
        let mut seen: Vec<MarketId> = Vec::with_capacity(b.batch.prices.len());
        for p in &b.batch.prices {
            let ok = self
                .store
                .market(p.market)
                .is_some_and(|m| p.price > 0 && p.price <= m.config.max_price);
            if !ok || seen.contains(&p.market) {
                return self.emit(Event::OracleRejected {
                    reason: RejectReason::BadOraclePrice,
                });
            }
            seen.push(p.market);
        }
        self.store.globals_mut().oracle_ms = ts;

        let priced_at = if self.v3() { ts } else { self.now };
        for p in &b.batch.prices {
            self.update_mark(p.market, p.price, priced_at);
        }
        if self.v5()
            && self
                .store
                .vault(NLPV_VAULT_ID)
                .is_some_and(|v| v.params.drawdown_brake_bps > 0)
            && self.pool_caps().2
        {
            self.clear_growing_quotes();
        }
    }

    fn update_mark(&mut self, market: MarketId, index: Price, now: Tick) {
        let bid = self.best_price(market, Side::Bid, false);
        let ask = self.best_price(market, Side::Ask, false);
        let open = self.market_open(market);
        let v1 = self.v1();
        let max_age = self.store.globals().params.oracle_max_age_ms;
        let Some(m) = self.store.market_mut(market) else { return };
        let mut changed = None;
        if open != m.session_open {
            m.session_open = open;
            if !open {
                m.anchor = if m.index > 0 { m.index } else { index };
            }
            changed = Some((open, m.anchor));
        } else if !open && m.anchor == 0 {
            m.anchor = index;
        }
        let index = if open {
            index
        } else {
            let w = (m.anchor as u128 * m.config.offhours.index_band_bps as u128 / 10_000) as Price;
            index.clamp(m.anchor.saturating_sub(w).max(1), m.anchor.saturating_add(w))
        };
        let mid = match (bid, ask) {
            (Some(b), Some(a)) if b < a => Some(b + (a - b) / 2),
            _ => None,
        };
        if let Some(mid) = mid {
            let scale = if v1 { BASIS_SCALE_V1 } else { BASIS_SCALE };
            let sample = (mid as i64 - index as i64).saturating_mul(scale);
            if v1 {
                let window_ms = (m.config.basis_window.max(1) as i128) * 1_000;
                let dt = if m.mark == 0 {
                    0
                } else {
                    now.saturating_sub(m.oracle_tick).min(max_age) as i128
                };
                let step = (sample as i128 - m.basis_milli as i128) * dt.min(window_ms) / window_ms;
                m.basis_milli += step as i64;
            } else {
                let w = m.config.basis_window.max(1) as i64;
                m.basis_milli += (sample - m.basis_milli) / w;
            }
        }
        let scale = if v1 { BASIS_SCALE_V1 } else { BASIS_SCALE };
        let with_basis = (index as i64 + m.basis_milli / scale).max(1) as Price;
        let mut v = [index, with_basis, mid.unwrap_or(with_basis)];
        v.sort_unstable();
        let band = (index as u128 * m.config.mark_clamp_bps as u128 / 10_000) as Price;
        let mark = v[1].clamp(index.saturating_sub(band).max(1), index.saturating_add(band));
        m.index = index;
        m.mark = mark;
        m.oracle_tick = now;
        if let Some((open, anchor)) = changed {
            self.emit(Event::SessionChanged { market, open, anchor });
        }
        self.emit(Event::MarkUpdated { market, index, mark });
        self.fire_triggers(market, mark);
    }

    pub fn is_stale(&mut self, market: MarketId) -> bool {
        let max_age = self.store.globals().params.oracle_max_age_ms;
        let now = self.now;
        self.store
            .market(market)
            .is_none_or(|m| m.mark == 0 || now.saturating_sub(m.oracle_tick) > max_age)
    }

    pub fn mark(&mut self, market: MarketId) -> Option<Price> {
        self.store.market(market).map(|m| m.mark).filter(|&p| p > 0)
    }
}
