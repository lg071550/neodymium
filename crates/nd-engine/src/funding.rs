use nd_types::*;

use crate::records::MarketConfig;
use crate::store::Store;
use crate::{Engine, SigPolicy};

pub const FUNDING_ONE: i128 = 1 << 32;

pub fn pending(size: i64, index: i128, snapshot: i128) -> i64 {
    let x = (-(size as i128))
        .saturating_mul(index - snapshot)
        .div_euclid(FUNDING_ONE);
    x.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

pub fn rate_ppm_hour(c: &MarketConfig, mark: Price, index: Price) -> i128 {
    let (mark, index) = (mark as i128, index as i128);
    let premium_ppm = (mark - index) * 1_000_000 / index.max(1);
    let cap = c.funding_cap_ppm_hour as i128;
    (premium_ppm / c.funding_period_hours.max(1) as i128).clamp(-cap, cap)
}

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub fn funding_rate_ppm_hour(&mut self, market: MarketId) -> i64 {
        if self.is_stale(market) || !self.market_open(market) {
            return 0;
        }
        self.store
            .market(market)
            .map_or(0, |m| rate_ppm_hour(&m.config, m.mark, m.index) as i64)
    }

    pub(crate) fn accrue_funding(&mut self) {
        let now = self.now;
        let last = self.store.globals().funding_tick;
        let secs = now.saturating_sub(last) / 1_000;
        if secs == 0 {
            return;
        }
        let markets = self.store.globals().markets.clone();
        self.store.globals_mut().funding_tick = last + secs * 1_000;
        for m in markets {
            if self.is_stale(m) || !self.market_open(m) {
                continue;
            }
            let Some(mk) = self.store.market_mut(m) else { continue };
            let mark = mk.mark as i128;
            let c = &mk.config;
            let rate = rate_ppm_hour(c, mk.mark, mk.index);
            let per_second = mark * c.quote_per_tick_lot as i128 * rate * FUNDING_ONE / 3_600_000_000;
            if per_second == 0 {
                continue;
            }
            mk.funding_index = mk.funding_index.saturating_add(per_second.saturating_mul(secs as i128));
            let index = mk.funding_index;
            self.emit(Event::FundingAccrued {
                market: m,
                rate_ppm_hour: rate as i32,
                index,
            });
        }
    }

    pub(crate) fn settle_funding(&mut self, account: AccountId, market: MarketId) {
        let Some(index) = self.store.market(market).map(|m| m.funding_index) else {
            return;
        };
        let Some(l) = self.store.ledger_mut(account) else {
            return;
        };
        let Some(p) = l.positions.iter_mut().find(|p| p.market == market) else {
            return;
        };
        let owed = pending(p.size, index, p.funding_snap);
        p.funding_snap = index;
        if owed == 0 {
            return;
        }
        crate::ledger::credit(l, owed);
        if let Some(mk) = self.store.market_mut(market) {
            mk.funding_pot = mk.funding_pot.saturating_sub(owed);
        }
        self.emit(Event::FundingSettled {
            account,
            market,
            amount: owed,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payments_round_up_and_receipts_round_down() {
        let step = FUNDING_ONE / 3;
        assert_eq!(pending(1, step, 0), -1, "a long pays 1/3, rounded up to 1");
        assert_eq!(pending(-1, step, 0), 0, "a short receives 1/3, rounded down to 0");
        assert_eq!(pending(3, step * 3, 0), -3);
        assert_eq!(pending(-3, step * 3, 0), 2, "3 x (1 - 1 / 2^32 x 1) rounds down");
        assert_eq!(pending(5, 0, 0), 0);
    }
}
