use nd_types::*;

use crate::records::{AdlEntry, AdlKey};
use crate::store::Store;
use crate::{Engine, SigPolicy};

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub(crate) fn adl_sync(
        &mut self,
        account: AccountId,
        market: MarketId,
        old_size: i64,
        old_entry: i64,
        new_size: i64,
        new_entry: i64,
    ) {
        if is_reserved_account(account) {
            return;
        }
        if old_size != 0 {
            let old_key = AdlKey::of(market, account, old_size, old_entry);
            self.store.adl_remove(&old_key);
        }
        if new_size != 0 {
            let new_key = AdlKey::of(market, account, new_size, new_entry);
            self.store.adl_put(
                new_key,
                AdlEntry {
                    size: new_size,
                    entry_notional: new_entry,
                },
            );
        }
    }

    pub(crate) fn adl_socialized(
        &mut self,
        account: AccountId,
        market: MarketId,
        size: i64,
        budget: i128,
    ) -> (i64, i128) {
        if size == 0 {
            return (0, 0);
        }
        let Some((mark, qptl)) = self.store.market(market).map(|m| (m.mark, m.config.quote_per_tick_lot)) else {
            return (size, 0);
        };
        let (mark_i, q_i) = (mark as i128, qptl.max(1) as i128);
        let max_ops = self.store.globals().params.adl_max_ops as usize;
        let want_long = size < 0;
        let mut left = size.unsigned_abs();
        let mut ops = 0usize;
        let mut absorbed = 0i128;
        let mut counterparties = Vec::new();
        while left > 0 && ops < max_ops {
            let mut cur = self.store.adl_first(market, want_long);
            while let Some((k, _)) = cur {
                if k.account == account {
                    cur = self.store.adl_next(&k);
                } else {
                    break;
                }
            }
            let Some((key, entry)) = cur else { break };
            let cp = key.account;
            let q = left.min(entry.size.unsigned_abs());
            let lots = entry.size.unsigned_abs().max(1) as i128;

            let gain = if size > 0 {
                (-(entry.entry_notional as i128)).div_euclid(lots) - mark_i * q_i
            } else {
                mark_i * q_i - (entry.entry_notional as i128 + lots - 1).div_euclid(lots)
            };
            let want = budget - absorbed;
            let ticks = if want > 0 && gain > 0 {
                let per_tick = q as i128 * q_i;

                let band = mark_i * crate::SYS_FILL_BAND_BPS as i128 / 10_000;
                ((want + per_tick - 1) / per_tick).min(gain / q_i).min(band)
            } else {
                0
            };
            let price = if size > 0 {
                (mark_i + ticks).min(u64::MAX as i128) as Price
            } else {
                (mark_i - ticks).max(1) as Price
            };
            absorbed += q as i128 * (price as i128 - mark_i).abs() * q_i;
            let delta = if size > 0 { q as i64 } else { -(q as i64) };
            self.settle(account, market, -delta, price, qptl);
            self.settle(cp, market, delta, price, qptl);
            left -= q;
            ops += 1;
            self.emit(Event::AutoDeleveraged {
                account,
                counterparty: cp,
                market,
                qty: q,
                price,
            });
            counterparties.push(cp);
        }
        counterparties.sort_unstable();
        counterparties.dedup();
        for cp in counterparties {
            self.socialize_flat(cp);
        }
        let residual = if size > 0 { left as i64 } else { -(left as i64) };
        (residual, absorbed.min(budget.max(0)))
    }

    pub(crate) fn auto_deleverage(&mut self, account: AccountId, market: MarketId, size: i64) -> i64 {
        if size == 0 {
            return 0;
        }
        let Some((mark, qptl)) = self.store.market(market).map(|m| (m.mark, m.config.quote_per_tick_lot)) else {
            return size;
        };
        let max_ops = self.store.globals().params.adl_max_ops as usize;
        let want_long = size < 0;
        let mut left = size.unsigned_abs();
        let mut ops = 0usize;
        while left > 0 && ops < max_ops {
            let mut cur = self.store.adl_first(market, want_long);
            while let Some((k, _)) = cur {
                if k.account == account {
                    cur = self.store.adl_next(&k);
                } else {
                    break;
                }
            }
            let Some((key, entry)) = cur else { break };
            let cp = key.account;
            let q = left.min(entry.size.unsigned_abs());
            let delta = if size > 0 { q as i64 } else { -(q as i64) };
            self.settle(account, market, -delta, mark, qptl);
            self.settle(cp, market, delta, mark, qptl);
            left -= q;
            ops += 1;
            self.emit(Event::AutoDeleveraged {
                account,
                counterparty: cp,
                market,
                qty: q,
                price: mark,
            });
        }
        if left == 0 {
            0
        } else if size > 0 {
            left as i64
        } else {
            -(left as i64)
        }
    }
}
