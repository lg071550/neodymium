use nd_types::*;

use crate::store::Store;
use crate::{Engine, SigPolicy};

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub fn insurance_balance(&mut self) -> i64 {
        self.store.ledger(INSURANCE_ACCOUNT).map_or(0, |l| l.collateral)
    }

    pub fn insurance_target(&mut self) -> i128 {
        let (bps, markets) = {
            let g = self.store.globals();
            (g.params.insurance_target_bps_of_oi as i128, g.markets.clone())
        };
        if bps == 0 {
            return 0;
        }
        let mut total_oi_notional: i128 = 0;
        for m in markets {
            if let Some(mk) = self.store.market(m) {
                total_oi_notional += mk.open_interest as i128 * mk.mark as i128 * mk.config.quote_per_tick_lot as i128;
            }
        }
        total_oi_notional * bps / 10_000
    }

    pub(crate) fn split_liquidation_surplus(&mut self, from: AccountId, surplus: i64) {
        if surplus <= 0 {
            return;
        }
        let share_bps = self.store.globals().params.insurance_penalty_share_bps as i128;
        let bal = self.insurance_balance() as i128;
        let target = self.insurance_target();
        let ins_share = if share_bps == 0 {
            0
        } else if target == 0 || bal < target {
            let raw = (surplus as i128 * share_bps / 10_000).min(surplus as i128);
            if target > 0 {
                raw.min((target - bal).max(0)) as i64
            } else {
                raw as i64
            }
        } else {
            0
        };
        let nlpv_share = surplus - ins_share;
        if ins_share > 0 {
            self.transfer(from, INSURANCE_ACCOUNT, ins_share);
            let new_bal = self.insurance_balance();
            self.emit(Event::InsuranceFunded {
                amount: ins_share as u64,
                balance: new_bal,
            });
        }
        if nlpv_share > 0 {
            self.transfer(from, POOL_ACCOUNT, nlpv_share);
        }
    }

    pub(crate) fn socialize_loss(&mut self, bankrupt: AccountId, amount: i128) {
        let n = self.store.globals().next_account;
        let mut claims: Vec<(AccountId, i128)> = Vec::new();
        let mut total: i128 = 0;
        for a in 1..n {
            if a == bankrupt || is_reserved_account(a) || is_nlpv_account(a) {
                continue;
            }
            let mut e = self.total_equity(a).unwrap_or(0);
            if self.v5() {
                e = e.min(i64::MAX as i128);
            }
            if e > 0 {
                claims.push((a, e));
                total += e;
            }
        }
        if total <= 0 {
            return;
        }

        let mut carry = 0;
        for (a, e) in claims {
            let share = if self.v5() {
                let numerator = amount.min(total) * e + carry;
                carry = numerator % total;
                numerator / total
            } else {
                amount.checked_mul(e).map_or(e, |p| (p + total - 1) / total)
            };
            let take = share.min(e).min(i64::MAX as i128) as i64;
            if take <= 0 {
                continue;
            }

            let cross = self.margin(a).map_or(0, |m| m.equity).max(0);
            let mut rest = (take as i128 - cross).max(0);
            if rest > 0 {
                let buckets: Vec<MarketId> = self
                    .store
                    .activity(a)
                    .map(|x| {
                        x.margin_settings
                            .iter()
                            .filter(|m| m.isolated)
                            .map(|m| m.market)
                            .collect()
                    })
                    .unwrap_or_default();
                for m in buckets {
                    if rest == 0 {
                        break;
                    }
                    let have = self.isolated_margin(a, m).map_or(0, |v| v.equity).max(0);
                    let x = rest.min(have).min(self.bucket(a, m).max(0) as i128) as i64;
                    if x > 0 {
                        self.move_to_bucket(a, m, -x);
                        rest -= x as i128;
                    }
                }
            }
            self.transfer(a, POOL_ACCOUNT, take);
            self.emit(Event::LossSocialized {
                account: a,
                amount: take,
            });
        }
    }

    pub(crate) fn cover_bad_debt(&mut self, account: AccountId, market: MarketId, deficit: i64) -> (i64, i64) {
        if deficit <= 0 {
            return (0, 0);
        }
        let ins_avail = self.insurance_balance().max(0);
        let paid_ins = deficit.min(ins_avail);
        if paid_ins > 0 {
            self.emit(Event::LiquidationStage {
                account,
                market,
                stage: 3,
            });
            self.transfer(INSURANCE_ACCOUNT, account, paid_ins);
            self.emit(Event::InsuranceDraw {
                account,
                amount: paid_ins as u64,
            });
        }
        let paid_nlpv = deficit - paid_ins;
        if paid_nlpv > 0 {
            if self.v3() {
                let short = paid_nlpv as i128 - self.pool_mark_equity().max(0);
                if short > 0 {
                    self.socialize_loss(account, short);
                }
            }
            self.emit(Event::LiquidationStage {
                account,
                market,
                stage: 4,
            });
            self.transfer(POOL_ACCOUNT, account, paid_nlpv);
        }
        (paid_ins, paid_nlpv)
    }
}
