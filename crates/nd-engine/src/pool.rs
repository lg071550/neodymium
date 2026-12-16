use std::collections::BTreeMap;

use nd_types::*;

use crate::store::Store;
use crate::{Engine, SigPolicy};

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub(crate) fn account_conservative_equity(&mut self, account: AccountId) -> i128 {
        let (collateral, positions) = {
            let Some(l) = self.store.ledger(account) else { return 0 };
            if l.positions.is_empty() {
                return l.collateral as i128;
            }
            (l.collateral, l.positions.clone())
        };
        let mut e = collateral as i128;
        for p in &positions {
            let Some(mk) = self.store.market(p.market) else {
                continue;
            };
            let funding = crate::funding::pending(p.size, mk.funding_index, p.funding_snap) as i128;
            let qptl = mk.config.quote_per_tick_lot as i128;
            let un_mark = if mk.mark > 0 {
                p.size as i128 * mk.mark as i128 * qptl - p.entry_notional as i128
            } else {
                0
            } + funding;
            let un_idx = if mk.index > 0 {
                p.size as i128 * mk.index as i128 * qptl - p.entry_notional as i128
            } else {
                un_mark
            } + funding;
            e += un_mark.min(un_idx).min(0);
        }
        e
    }

    pub fn vault_conservative_equity(&mut self, vault: VaultId) -> i128 {
        let accounts = self
            .store
            .vault(vault)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        accounts.into_iter().map(|a| self.account_conservative_equity(a)).sum()
    }

    pub fn pool_equity(&mut self) -> i128 {
        self.vault_conservative_equity(NLPV_VAULT_ID)
    }

    pub fn pool_mark_equity(&mut self) -> i128 {
        let accounts = self
            .store
            .vault(NLPV_VAULT_ID)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        accounts.into_iter().map(|a| self.total_equity(a).unwrap_or(0)).sum()
    }

    pub(crate) fn pool_caps(&mut self) -> (i128, i128, bool) {
        let e = self.pool_equity();
        let (mx, ix, min_cap_bps) = {
            let p = &self.store.globals().params;
            (
                p.pool_market_cap_x as i128,
                p.pool_inventory_cap_x as i128,
                p.unwind_min_cap_bps as i128,
            )
        };
        let (unwind, u_bps) = self
            .store
            .vault(NLPV_VAULT_ID)
            .map_or((false, 0), |v| (v.unwind, v.unwind_u_bps as i128));
        let mut capacity = e.max(0);
        if unwind {
            let mult = (10_000 - u_bps).max(min_cap_bps);
            capacity = capacity * mult / 10_000;
        }

        let drawdown = self
            .store
            .vault(NLPV_VAULT_ID)
            .is_some_and(|v| v.params.drawdown_brake_bps > 0)
            && self.vault_drawdown_braked(NLPV_VAULT_ID, e);
        let braked = e <= 0 || drawdown;
        (capacity * mx, capacity * ix, braked)
    }

    pub(crate) fn notional(&mut self, market: MarketId, lots: u64) -> i128 {
        self.store.market(market).map_or(0, |m| {
            lots as i128 * m.mark as i128 * m.config.quote_per_tick_lot as i128
        })
    }

    pub(crate) fn check_pool_growth(
        &mut self,
        account: AccountId,
        after: &BTreeMap<MarketId, u64>,
        market: MarketId,
    ) -> Result<(), RejectReason> {
        if self.store.vault(NLPV_VAULT_ID).is_some_and(|v| v.unwind) {
            return Err(RejectReason::VaultUnwinding);
        }
        let (market_cap, total_cap, braked) = self.pool_caps();
        if braked {
            return Err(RejectReason::PoolBrake);
        }
        let siblings: Vec<AccountId> = self
            .store
            .vault(NLPV_VAULT_ID)
            .map(|v| v.strategy_accounts.iter().copied().filter(|&a| a != account).collect())
            .unwrap_or_default();
        let mut combined = after.clone();
        for sib in siblings {
            if let Some(l) = self.store.ledger(sib)
                && !l.positions.is_empty()
            {
                for p in &l.positions {
                    *combined.entry(p.market).or_default() += p.size.unsigned_abs();
                }
            }
        }
        let mut total = 0;
        for (&m, &lots) in &combined {
            let n = self.notional(m, lots);
            if m == market && n > market_cap {
                return Err(RejectReason::PoolCap);
            }
            total += n;
        }
        if total > total_cap {
            return Err(RejectReason::PoolCap);
        }
        Ok(())
    }

    pub fn pool_required_equity(&mut self) -> i128 {
        let accounts = self
            .store
            .vault(NLPV_VAULT_ID)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        let (mx, ix) = {
            let p = &self.store.globals().params;
            (
                p.pool_market_cap_x.max(1) as i128,
                p.pool_inventory_cap_x.max(1) as i128,
            )
        };
        let mut by_market: BTreeMap<MarketId, u64> = BTreeMap::new();
        for a in accounts {
            if let Some(l) = self.store.ledger(a) {
                for p in &l.positions {
                    *by_market.entry(p.market).or_default() += p.size.unsigned_abs();
                }
            }
        }
        let (mut total, mut need) = (0i128, 0i128);
        for (m, lots) in by_market {
            let n = self.notional(m, lots);
            total += n;
            need = need.max((n + mx - 1) / mx);
        }
        need.max((total + ix - 1) / ix)
    }

    pub(crate) fn check_pool_quote(
        &mut self,
        account: AccountId,
        market: MarketId,
        side: Side,
        price: Price,
        post_only: bool,
    ) -> Result<(), RejectReason> {
        if !is_nlpv_account(account) {
            return Ok(());
        }
        if !post_only {
            return Err(RejectReason::PoolQuoteBand);
        }
        match (self.mark(market), side) {
            (Some(mark), Side::Bid) if price > mark => Err(RejectReason::PoolQuoteBand),
            (Some(mark), Side::Ask) if price < mark => Err(RejectReason::PoolQuoteBand),
            _ => Ok(()),
        }
    }

    pub(crate) fn pool_room(&mut self, market: MarketId, size: i64) -> i64 {
        let (market_cap, total_cap, braked) = self.pool_caps();
        let accounts = self
            .store
            .vault(NLPV_VAULT_ID)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        let mut others = 0i128;
        let mut held = 0i64;
        for a in accounts {
            let Some(l) = self.store.ledger(a).cloned() else {
                continue;
            };
            for p in &l.positions {
                if p.market != market {
                    others += self.notional(p.market, p.size.unsigned_abs());
                } else {
                    held = held.saturating_add(p.size);
                }
            }
        }
        let unit = self.notional(market, 1).max(1);
        let allowed = if braked {
            0
        } else {
            (market_cap.min(total_cap - others)).max(0) / unit
        };
        let allowed = allowed.min(i64::MAX as i128) as i64;
        if size > 0 {
            size.min((allowed - held).max(0))
        } else {
            size.max((-allowed - held).min(0))
        }
    }
}
