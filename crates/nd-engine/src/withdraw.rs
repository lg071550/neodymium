use nd_types::*;

use crate::store::Store;
use crate::{Engine, SigPolicy};

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub fn withdrawable(&mut self, account: AccountId) -> i64 {
        let Some(m) = self.margin(account) else { return 0 };
        let Some(collateral) = self.store.ledger(account).map(|l| l.collateral) else {
            return 0;
        };
        if self.v1() {
            return self.withdrawable_v1(account, collateral, m.equity, m.initial);
        }
        let cross = collateral - self.isolated_total(account);
        ((cross as i128).min(m.equity) - m.initial as i128)
            .max(0)
            .min(i64::MAX as i128) as i64
    }

    fn withdrawable_v1(&mut self, account: AccountId, collateral: i64, equity: i128, initial: u128) -> i64 {
        let Some(settings) = self.store.activity(account).map(|a| a.margin_settings.clone()) else {
            return 0;
        };
        let Some(positions) = self.store.ledger(account).map(|l| l.positions.clone()) else {
            return 0;
        };
        let buckets: i128 = settings
            .iter()
            .filter(|s| s.isolated)
            .map(|s| s.margin.max(0) as i128)
            .sum();
        let mut equity = equity;
        for p in &positions {
            let isolated = settings.iter().any(|s| s.market == p.market && s.isolated);
            if isolated {
                if let Some(v) = self.isolated_margin(account, p.market) {
                    equity += v.equity.min(0);
                }
                continue;
            }
            if self.is_stale(p.market)
                && let Some(mk) = self.store.market(p.market)
            {
                let notional = p.size.unsigned_abs() as i128 * mk.mark as i128 * mk.config.quote_per_tick_lot as i128;
                equity -= notional * mk.config.price_band_bps as i128 / 10_000;
            }
        }
        ((collateral as i128 - buckets).min(equity) - initial as i128)
            .max(0)
            .min(i64::MAX as i128) as i64
    }

    fn settle_all_funding(&mut self, account: AccountId) {
        let markets: Vec<MarketId> = self
            .store
            .ledger(account)
            .map(|l| l.positions.iter().map(|p| p.market).collect())
            .unwrap_or_default();
        for m in markets {
            let before = self.store.ledger(account).map_or(0, |l| l.collateral);
            self.settle_funding(account, m);
            let moved = self.store.ledger(account).map_or(0, |l| l.collateral) - before;
            if moved != 0 && self.store.activity(account).is_some_and(|a| a.isolated(m)) {
                self.move_to_bucket(account, m, moved);
            }
        }
    }

    pub(crate) fn withdraw(&mut self, account: AccountId, amount: u64) {
        if is_reserved_account(account) || self.store.ledger(account).is_none() {
            return self.emit(Event::WithdrawalRejected {
                account,
                reason: RejectReason::UnknownAccount,
            });
        }
        if self.vault_of_account(account).is_some() {
            return self.emit(Event::WithdrawalRejected {
                account,
                reason: RejectReason::VaultOperatorForbidden,
            });
        }
        if self.v1() {
            self.settle_all_funding(account);
        }
        let w = self.withdrawable(account);
        let pay = (amount.min(i64::MAX as u64) as i64).min(w);
        if pay <= 0 {
            return self.emit(Event::WithdrawalRejected {
                account,
                reason: RejectReason::NothingWithdrawable,
            });
        }
        let Some(l) = self.store.ledger_mut(account) else {
            return;
        };
        l.collateral -= pay;
        let owner = l.owner;
        self.store.globals_mut().vault_total -= pay;
        self.emit(Event::Withdrawal {
            account,
            owner,
            amount: pay as u64,
        });
    }
}
