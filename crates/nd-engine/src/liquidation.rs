use nd_types::*;

use crate::ledger;
use crate::records::{PHASE_PARKED, SchedKey, Scheduled};
use crate::store::Store;
use crate::{Engine, SigPolicy};

impl<S: Store, V: SigPolicy> Engine<S, V> {
    fn positions(&mut self, account: AccountId) -> Vec<(MarketId, i64)> {
        self.store
            .ledger(account)
            .map(|l| l.positions.iter().map(|p| (p.market, p.size)).collect())
            .unwrap_or_default()
    }

    fn scoped_positions(&mut self, account: AccountId, scope: Option<MarketId>) -> Vec<(MarketId, i64)> {
        let all = self.positions(account);
        let iso: Vec<MarketId> = self
            .store
            .activity(account)
            .map(|a| {
                a.margin_settings
                    .iter()
                    .filter(|m| m.isolated)
                    .map(|m| m.market)
                    .collect()
            })
            .unwrap_or_default();
        all.into_iter()
            .filter(|(m, _)| match scope {
                Some(s) => *m == s,
                None => !iso.contains(m),
            })
            .collect()
    }

    fn fresh_positions(&mut self, account: AccountId, scope: Option<MarketId>) -> Vec<(MarketId, i64)> {
        let all = self.scoped_positions(account, scope);
        all.into_iter().filter(|&(m, _)| !self.is_stale(m)).collect()
    }

    fn below(&mut self, account: AccountId, scope: Option<MarketId>) -> bool {
        self.scope_margin(account, scope)
            .is_some_and(|m| m.equity < m.maintenance as i128)
    }

    fn below_backstop(&mut self, equity: i128, maintenance: u128) -> bool {
        let (num, den) = {
            let p = &self.store.globals().params;
            (p.liq_backstop_mm_num as i128, p.liq_backstop_mm_den.max(1) as i128)
        };
        equity.saturating_mul(den) < (maintenance as i128).saturating_mul(num)
    }

    fn reject_liquidation(&mut self, account: AccountId, reason: RejectReason) {
        self.emit(Event::LiquidationRejected { account, reason });
    }

    pub(crate) fn apply_liquidate(&mut self, account: AccountId) {
        self.index = 0;
        if is_reserved_account(account) || self.store.ledger(account).is_none() {
            return self.reject_liquidation(account, RejectReason::UnknownAccount);
        }
        if self.store.activity(account).is_some_and(|a| a.liquidating) {
            return self.reject_liquidation(account, RejectReason::AlreadyLiquidating);
        }
        let v1 = self.v1();
        let positions = self.positions(account);
        if positions.is_empty() {
            if v1 && self.socialize_flat(account) {
                return;
            }
            return self.reject_liquidation(account, RejectReason::NotLiquidatable);
        }

        let stale = if v1 {
            positions.iter().all(|&(m, _)| self.is_stale(m))
        } else {
            positions.iter().any(|&(m, _)| self.is_stale(m))
        };
        if stale {
            return self.reject_liquidation(account, RejectReason::MarketStale);
        }
        let Some(scope) = self.liquidatable(account) else {
            return self.reject_liquidation(account, RejectReason::NotLiquidatable);
        };
        if v1 && self.fresh_positions(account, scope).is_empty() {
            return self.reject_liquidation(account, RejectReason::MarketStale);
        }
        let Some(before) = self.scope_margin(account, scope) else {
            return;
        };
        self.emit(Event::LiquidationStarted {
            account,
            equity: clamp(before.equity),
            maintenance: clamp(before.maintenance as i128),
        });

        self.cancel_all(account, scope, CancelReason::Liquidation);
        let markets = match scope {
            Some(m) => vec![m],
            None => self.store.globals().markets.clone(),
        };
        for m in markets {
            self.clear_ladder(account, m, CancelReason::Liquidation);
            let mine: Vec<OrderId> = self
                .store
                .market(m)
                .map(|mk| {
                    mk.triggers
                        .iter()
                        .filter(|t| t.account == account)
                        .map(|t| t.id)
                        .collect()
                })
                .unwrap_or_default();
            for id in mine {
                let _ = self.cancel_trigger(account, m, id);
            }
        }
        let Some(after) = self.scope_margin(account, scope) else {
            return;
        };
        if after.equity >= after.maintenance as i128 {
            return self.emit(Event::LiquidationEnded {
                account,
                closed_notional: 0,
                penalty: 0,
                bad_debt: 0,
            });
        }

        let start = if v1 {
            self.fresh_positions(account, scope)
        } else {
            self.scoped_positions(account, scope)
        };
        let mut largest: Option<(MarketId, i64, u128)> = None;
        for &(m, size) in &start {
            let Some(mk) = self.store.market(m) else { continue };
            let notional = size.unsigned_abs() as u128 * mk.mark as u128 * mk.config.quote_per_tick_lot as u128;
            if largest.is_none_or(|(_, _, n)| notional > n) {
                largest = Some((m, size, notional));
            }
        }
        let Some((market, size, _)) = largest else { return };

        if self.below_backstop(after.equity, after.maintenance) {
            if let Some(a) = self.store.activity_mut(account) {
                a.liquidating = true;
            }
            self.finish_liquidation(account, scope, &start, true);
            return;
        }

        self.emit(Event::LiquidationStage {
            account,
            market,
            stage: 1,
        });
        let (mark, qptl, delay) = {
            let mk = self.store.market(market).expect("held market");
            (
                mk.mark,
                mk.config.quote_per_tick_lot,
                mk.config.standard_delay_ms as Tick,
            )
        };
        let per_tick = size.unsigned_abs() as i128 * qptl as i128;
        let side = if size > 0 { Side::Ask } else { Side::Bid };
        let mut limit = match side {
            Side::Ask => (mark as i128 - after.equity.div_euclid(per_tick)).max(1),
            Side::Bid => mark as i128 + after.equity.div_euclid(per_tick),
        }
        .clamp(1, u64::MAX as i128) as Price;
        if let Some((low, high)) = self.band(market) {
            limit = limit.clamp(low, high);
        }
        if let Some(a) = self.store.activity_mut(account) {
            a.liquidating = true;
        }
        let order = NewOrder {
            market,
            side,
            price: limit,
            qty: size.unsigned_abs(),
            tif: TimeInForce::Ioc,
            kind: OrderKind::Limit,
            stp: StpMode::CancelTaker,
            client_id: 0,
            reduce_only: true,
        };
        let due = self.now + delay;
        let id = order_id(self.seq, 0);
        self.store.sched_put(
            SchedKey {
                due,
                phase: PHASE_PARKED,
                id: self.seq,
            },
            Scheduled::Liquidation {
                account,
                id,
                order: order.clone(),
                start,
            },
        );
        self.emit(Event::LiquidationOrderParked {
            account,
            order_id: id,
            market,
            side,
            price: limit,
            qty: order.qty,
            effective_tick: due,
        });
    }

    pub(crate) fn continue_liquidation(
        &mut self,
        account: AccountId,
        id: OrderId,
        order: &NewOrder,
        start: &[(MarketId, i64)],
        gap: bool,
    ) {
        if !gap
            && let Err(reason) = self.place(
                account,
                id,
                order,
                OrderClass::Standard,
                false,
                crate::matching::Taker::Liquidation,
            )
        {
            self.emit(Event::OrderRejected {
                order_id: id,
                account,
                reason,
            });
        }
        let scope = match start {
            [(m, _)] if self.store.activity(account).is_some_and(|a| a.isolated(*m)) => Some(*m),
            _ => None,
        };
        let need_backstop = self.below(account, scope);
        self.finish_liquidation(account, scope, start, need_backstop);
    }

    fn finish_liquidation(
        &mut self,
        account: AccountId,
        scope: Option<MarketId>,
        start: &[(MarketId, i64)],
        backstopped: bool,
    ) {
        let primary_market = scope.or_else(|| start.first().map(|&(m, _)| m)).unwrap_or(0);
        let v1 = self.v1();
        if backstopped {
            let all = self.scoped_positions(account, scope);
            let positions = if v1 {
                self.fresh_positions(account, scope)
            } else {
                all.clone()
            };

            let mut socialize = if v1 && positions.len() == all.len() {
                self.unabsorbable_deficit(account, scope)
            } else {
                0
            };
            for (market, size) in positions {
                self.emit(Event::LiquidationStage {
                    account,
                    market,
                    stage: 2,
                });
                let take = if socialize > 0 { 0 } else { self.pool_room(market, size) };
                if take != 0 {
                    self.pool_takeover(account, market, take);
                }
                if size != take {
                    self.emit(Event::LiquidationStage {
                        account,
                        market,
                        stage: 5,
                    });
                    let residual = if v1 {
                        let (residual, absorbed) = self.adl_socialized(account, market, size - take, socialize);
                        socialize -= absorbed;
                        residual
                    } else {
                        self.auto_deleverage(account, market, size - take)
                    };
                    if residual != 0 {
                        self.emit(Event::LiquidationStage {
                            account,
                            market,
                            stage: 4,
                        });
                        self.pool_takeover(account, market, residual);
                    }
                }
            }
        }
        let mut closed: u128 = 0;
        for &(m, was) in start {
            let now_size = self.store.ledger(account).map_or(0, |l| l.position(m));
            let reduced = (was as i128 - now_size as i128).unsigned_abs();
            if let Some(mk) = self.store.market(m) {
                closed += reduced * mk.mark as u128 * mk.config.quote_per_tick_lot as u128;
            }
        }
        let bps = self.store.globals().params.liquidation_penalty_bps as u128;
        let equity = match scope {
            Some(m) => self
                .isolated_margin(account, m)
                .map_or_else(|| self.bucket(account, m) as i128, |v| v.equity),
            None => self.margin(account).map_or(0, |m| m.equity),
        }
        .max(0) as u128;

        let stale_left = self.v1() && !self.scoped_positions(account, scope).is_empty();
        let penalty = if backstopped && !stale_left {
            equity
        } else {
            (closed * bps / 10_000).min(equity)
        };
        let penalty = penalty.min(i64::MAX as u128) as i64;
        if penalty > 0 {
            self.split_liquidation_surplus(account, penalty);
            if let Some(m) = scope {
                self.move_to_bucket(account, m, -penalty);
            }
        }

        let mut bad_debt = 0;
        if self.scoped_positions(account, scope).is_empty() {
            let c = match scope {
                Some(m) => self.bucket(account, m),
                None => self.store.ledger(account).map_or(0, |l| l.collateral) - self.isolated_total(account),
            };
            if c < 0 {
                bad_debt = -c;
                self.cover_bad_debt(account, primary_market, bad_debt);
            }
            if let Some(m) = scope {
                self.set_bucket(account, m, 0);
            }
        }
        if let Some(a) = self.store.activity_mut(account) {
            a.liquidating = false;
        }
        self.emit(Event::LiquidationEnded {
            account,
            closed_notional: clamp(closed as i128),
            penalty,
            bad_debt,
        });
    }

    fn unabsorbable_deficit(&mut self, account: AccountId, scope: Option<MarketId>) -> i128 {
        let equity = match scope {
            Some(m) => self.isolated_margin(account, m).map_or(0, |v| v.equity),
            None => self.margin(account).map_or(0, |m| m.equity),
        };
        if equity >= 0 {
            return 0;
        }

        let pool = if self.v3() {
            self.pool_mark_equity()
        } else {
            self.pool_equity()
        };
        let absorb = self.insurance_balance().max(0) as i128 + pool.max(0);
        (-equity - absorb).max(0)
    }

    pub(crate) fn socialize_flat(&mut self, account: AccountId) -> bool {
        if is_reserved_account(account) || self.store.activity(account).is_none_or(|a| a.liquidating) {
            return false;
        }
        let Some(collateral) = self
            .store
            .ledger(account)
            .filter(|l| l.positions.is_empty())
            .map(|l| l.collateral)
        else {
            return false;
        };
        if collateral >= 0 {
            return false;
        }

        self.cancel_everything(account);
        if let Some(a) = self.store.activity_mut(account) {
            for s in &mut a.margin_settings {
                s.margin = 0;
            }
        }
        let market = self.store.globals().markets.first().copied().unwrap_or(0);
        self.cover_bad_debt(account, market, -collateral);
        self.emit(Event::LiquidationEnded {
            account,
            closed_notional: 0,
            penalty: 0,
            bad_debt: -collateral,
        });
        true
    }

    fn pool_takeover(&mut self, account: AccountId, market: MarketId, size: i64) {
        let Some((mark, qptl)) = self.store.market(market).map(|m| (m.mark, m.config.quote_per_tick_lot)) else {
            return;
        };
        self.settle(account, market, -size, mark, qptl);
        self.settle(NLPV_LIQUIDATOR_ACCOUNT, market, size, mark, qptl);
        self.emit(Event::PoolTakeover {
            account,
            market,
            size,
            price: mark,
        });
    }

    pub(crate) fn transfer(&mut self, from: AccountId, to: AccountId, amount: i64) {
        if amount == 0 {
            return;
        }
        if let Some(l) = self.store.ledger_mut(from) {
            ledger::credit(l, -amount);
        }
        if let Some(l) = self.store.ledger_mut(to) {
            ledger::credit(l, amount);
        }
    }
}

fn clamp(x: i128) -> i64 {
    x.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}
