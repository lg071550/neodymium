use nd_types::*;
use sha2::{Digest, Sha256};

use crate::records::{Activity, Ledger, PHASE_PARKED, ParkedTaker, SchedKey, Scheduled, SessionKey};
use crate::store::Store;
use crate::{Engine, SigPolicy};

pub const MAX_PENALTY_BPS: u64 = 500;

pub const MIN_ORACLE_AGE_MS: u64 = 100;
pub const MAX_ORACLE_AGE_MS: u64 = 10_000;

pub fn fold(prev: &Hash, m: &InboxMsg) -> Hash {
    let mut amount = [0u8; 32];
    amount[24..].copy_from_slice(&m.amount.to_be_bytes());
    let mut h = Sha256::new();
    h.update(prev);
    h.update([m.kind as u8]);
    h.update(m.owner);
    h.update([m.sub]);
    h.update(m.key);
    h.update(amount);
    h.update(m.arg.to_be_bytes());
    h.finalize().into()
}

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub fn account_of(&mut self, owner: &Address, sub: u8) -> Option<AccountId> {
        let g = self.store.globals();
        g.owners
            .binary_search_by_key(&(*owner, sub), |x| x.0)
            .ok()
            .map(|i| g.owners[i].1)
    }

    pub(crate) fn apply_inbox(&mut self, m: &InboxMsg) {
        self.index = 0;
        let (count, prev) = {
            let g = self.store.globals();
            (g.inbox_count, g.inbox_hash)
        };
        if m.index != count + 1 {
            return self.emit(Event::InboxRejected {
                index: m.index,
                expected: count + 1,
            });
        }
        let existing = self.account_of(&m.owner, m.sub);
        let v1 = self.v1();
        let no_room = m.kind == InboxKind::Deposit
            && existing.is_none()
            && self.store.globals().next_account >= RESERVED_ACCOUNT_START;
        if no_room && !v1 {
            self.emit(Event::ActionRejected {
                reason: RejectReason::ReservedAccount,
            });
            return self.emit(Event::InboxRejected {
                index: m.index,
                expected: count + 1,
            });
        }
        {
            let g = self.store.globals_mut();
            g.inbox_count = m.index;
            g.inbox_hash = fold(&prev, m);
        }
        self.emit(Event::InboxApplied {
            index: m.index,
            kind: m.kind,
        });
        if no_room {
            return self.emit(Event::DepositRefunded {
                owner: m.owner,
                amount: m.amount,
            });
        }
        match m.kind {
            InboxKind::Deposit => self.inbox_deposit(m, existing),
            InboxKind::Admin => self.set_param(m.arg, m.amount),
            _ => {
                let Some(account) = existing else { return };
                match m.kind {
                    InboxKind::ForcedWithdraw => self.withdraw(account, m.amount),
                    InboxKind::ForcedCancelAll => self.cancel_everything(account),
                    InboxKind::ForcedClose => self.forced_close(account, m.arg as MarketId),
                    InboxKind::RevokeKey if self.v3() => self.revoke_key(account, m.arg),
                    InboxKind::ForcedVaultRedeem => {
                        if let Err(reason) = self.vault_request_redeem(m.arg as VaultId, account, m.amount, true, true)
                        {
                            self.emit(Event::ActionRejected { reason });
                        }
                    }
                    InboxKind::Deposit | InboxKind::Admin | InboxKind::RevokeKey => {}
                }
            }
        }
    }

    fn inbox_deposit(&mut self, m: &InboxMsg, existing: Option<AccountId>) {
        let account = match existing {
            Some(a) => {
                let keyless = is_reserved_account(a) && self.v1();
                let v3 = self.v3();
                if !keyless
                    && crate::valid_key(&m.key)
                    && let Some(act) = self.store.activity_mut(a)
                    && !act.keys.iter().any(|k| k.pubkey == m.key)
                    && let Some(slot) = act.keys.iter().position(|k| v3 && k.scope == KeyScope::Revoked).or((act
                        .keys
                        .len()
                        < crate::MAX_KEYS_PER_ACCOUNT)
                        .then_some(act.keys.len()))
                {
                    let key = SessionKey {
                        pubkey: m.key,
                        nonce: act.keys.get(slot).map_or(0, |k| k.nonce),
                        scope: KeyScope::Trade,
                        expiry: None,
                    };
                    if slot < act.keys.len() {
                        act.keys[slot] = key;
                    } else {
                        act.keys.push(key);
                    }
                    let slot = slot as u8;
                    self.emit(Event::KeyAdded {
                        account: a,
                        slot,
                        key: m.key,
                        scope: KeyScope::Trade,
                        expiry: None,
                    });
                }
                a
            }
            None => {
                let account = {
                    let g = self.store.globals_mut();
                    let a = g.next_account;
                    g.next_account += 1;
                    let i = g.owners.binary_search_by_key(&(m.owner, m.sub), |x| x.0).unwrap_err();
                    g.owners.insert(i, ((m.owner, m.sub), a));
                    a
                };
                self.store
                    .create_account(account, Ledger::new(m.owner), Activity::new(m.key));
                self.emit(Event::AccountCreated {
                    account,
                    owner: m.owner,
                    key: m.key,
                });
                account
            }
        };
        let amount = i64::try_from(m.amount).unwrap_or(i64::MAX);
        if let Some(l) = self.store.ledger_mut(account) {
            crate::ledger::deposit(l, amount);
            let g = self.store.globals_mut();
            g.vault_total = g.vault_total.saturating_add(amount);
        }
        self.emit(Event::Credited {
            account,
            amount: m.amount,
        });
    }

    fn revoke_key(&mut self, account: AccountId, slot: u32) {
        let Some(act) = self.store.activity_mut(account) else {
            return;
        };
        let Some(k) = act.keys.get_mut(slot as usize).filter(|k| k.scope != KeyScope::Revoked) else {
            return;
        };
        k.scope = KeyScope::Revoked;
        k.expiry = None;
        self.emit(Event::KeyRevoked {
            account,
            slot: slot as u8,
        });
    }

    pub(crate) fn cancel_everything(&mut self, account: AccountId) {
        self.cancel_all(account, None, CancelReason::MassCancel);
        let markets = self.store.globals().markets.clone();
        for m in markets {
            self.clear_ladder(account, m, CancelReason::MassCancel);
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
        self.mark_mass_cancel(account);
    }

    fn forced_close(&mut self, account: AccountId, market: MarketId) {
        let size = self.store.ledger(account).map_or(0, |l| l.position(market));
        let Some(delay) = self.store.market(market).map(|m| m.config.standard_delay_ms as Tick) else {
            return;
        };
        if size == 0 {
            return;
        }

        let client_id = if self.v1() { crate::SYSTEM_CLIENT_ID } else { 0 };
        let order = NewOrder {
            market,
            side: if size > 0 { Side::Ask } else { Side::Bid },
            price: 10_000,
            qty: size.unsigned_abs(),
            tif: TimeInForce::Ioc,
            kind: OrderKind::Market,
            stp: StpMode::CancelTaker,
            client_id,
            reduce_only: true,
        };
        let due = self.now + delay;
        self.store.sched_put(
            SchedKey {
                due,
                phase: PHASE_PARKED,
                id: self.seq,
            },
            Scheduled::Parked(ParkedTaker {
                seq: self.seq,
                account,
                class: OrderClass::Standard,
                orders: vec![(0, order)],
            }),
        );
        self.emit(Event::TxParked {
            account,
            order_class: OrderClass::Standard,
            effective_tick: due,
        });
    }

    fn set_param_v1(&mut self, param: u32, value: u64) {
        let ok = match param {
            1 => value <= MAX_PENALTY_BPS,
            3 => value <= 365 * 86_400_000,
            4 | 11..=14 => true,
            5 => (MIN_ORACLE_AGE_MS..=MAX_ORACLE_AGE_MS).contains(&value),
            6 => value <= 1,
            7 => value == 0,
            8 => (1..=1_024).contains(&value),
            9 => value <= u32::MAX as u64 && value >= self.now / crate::session::DAY_MS as u64,
            10 => value <= u32::MAX as u64,
            15 => (1..=10_000).contains(&value) && self.leverage_cap_halves_at_most(value),
            16 => value <= 10_000,
            17 => value > self.rules() as u64 && value <= crate::records::RULES_CURRENT as u64,
            _ => false,
        };
        if !ok {
            return self.emit(Event::ParamRejected { param, value });
        }
        match param {
            15 => {
                let markets = self.store.globals().markets.clone();
                for m in markets {
                    if let Some(mk) = self.store.market_mut(m) {
                        mk.config.margin_tiers = crate::margin::cap_leverage_im(&mk.config.margin_tiers, value as u16);
                    }
                }
            }
            16 => {
                let e = self.pool_equity().clamp(i64::MIN as i128, i64::MAX as i128) as i64;
                if let Some(v) = self.store.vault_mut(NLPV_VAULT_ID) {
                    if v.params.drawdown_brake_bps == 0 && value > 0 {
                        v.peak_equity = e;
                    }
                    v.params.drawdown_brake_bps = value as u16;
                }
            }
            17 => self.set_rules(value as u32),
            _ => return self.set_param_common(param, value),
        }
        if self.v5() && matches!(param, 16 | 17) {
            self.enforce_pool_mode(param == 17);
        }
        self.emit(Event::ParamChanged { param, value });
    }

    fn enforce_pool_mode(&mut self, upgrade: bool) {
        if self.store.vault(NLPV_VAULT_ID).is_some_and(|v| v.unwind) || self.pool_caps().2 {
            self.clear_growing_quotes();
        } else if upgrade {
            self.cancel_all(NLPV_LIQUIDATOR_ACCOUNT, None, CancelReason::MassCancel);
        }
    }

    fn leverage_cap_halves_at_most(&mut self, value: u64) -> bool {
        let markets = self.store.globals().markets.clone();
        markets.into_iter().all(|m| {
            self.store
                .market(m)
                .is_none_or(|mk| value * 2 >= crate::margin::max_leverage(&mk.config.margin_tiers) as u64)
        })
    }

    fn upgrade_to_v1(&mut self) {
        self.rebuild_trigger_markets();
        let markets = self.store.globals().markets.clone();
        for m in markets {
            if let Some(mk) = self.store.market_mut(m) {
                mk.basis_milli = mk.basis_milli.saturating_mul(crate::oracle::BASIS_SCALE_V1 / 1_000);
            }
        }
        let owner = self.store.ledger(POOL_ACCOUNT).map(|l| l.owner);
        if let Some(owner) = owner {
            let g = self.store.globals_mut();
            if let Err(i) = g.owners.binary_search_by_key(&(owner, crate::INSURANCE_SUB), |x| x.0) {
                g.owners.insert(i, ((owner, crate::INSURANCE_SUB), INSURANCE_ACCOUNT));
            }
        }
    }

    fn set_param(&mut self, param: u32, value: u64) {
        if self.v1() {
            return self.set_param_v1(param, value);
        }
        match param {
            15 if (1..=10_000).contains(&value) => {
                let markets = self.store.globals().markets.clone();
                for m in markets {
                    if let Some(mk) = self.store.market_mut(m) {
                        mk.config.margin_tiers = crate::margin::cap_leverage(&mk.config.margin_tiers, value as u16);
                    }
                }
                return self.emit(Event::ParamChanged { param, value });
            }

            17 if value > self.rules() as u64 && value <= crate::records::RULES_CURRENT as u64 => {
                let was_v1 = self.v1();
                self.set_rules(value as u32);
                if self.v1() && !was_v1 {
                    self.upgrade_to_v1();
                }
                if self.v5() {
                    self.enforce_pool_mode(true);
                }
                return self.emit(Event::ParamChanged { param, value });
            }
            16 => {
                let e = self.pool_equity().clamp(i64::MIN as i128, i64::MAX as i128) as i64;
                if let Some(v) = self.store.vault_mut(NLPV_VAULT_ID) {
                    v.params.drawdown_brake_bps = value.min(10_000) as u16;
                    v.peak_equity = e;
                }
                return self.emit(Event::ParamChanged { param, value });
            }
            _ => {}
        }
        self.set_param_common(param, value);
    }

    fn set_param_common(&mut self, param: u32, value: u64) {
        let mut lockup_updated = None;
        let p = &mut self.store.globals_mut().params;
        match param {
            1 => p.liquidation_penalty_bps = value.min(10_000) as u32,
            3 => {
                let v = value.min(365 * 86_400_000);
                p.pool_lockup_ms = v;
                lockup_updated = Some(v);
            }
            4 => p.pool_brake_loss = value,
            5 => p.oracle_max_age_ms = value.max(100),
            6 => p.require_mark = value != 0,
            7 => p.dev_mode = value != 0,
            8 => p.max_triggers_fired = value.min(1_024) as u16,
            9 | 10 if value <= u32::MAX as u64 => {
                let day = value as u32;
                match (param, p.closed_days.binary_search(&day)) {
                    (9, Err(i)) => p.closed_days.insert(i, day),
                    (10, Ok(i)) => {
                        p.closed_days.remove(i);
                    }
                    _ => {}
                }
            }
            11 => p.insurance_penalty_share_bps = value.min(10_000) as u32,
            12 => p.redeem_epoch_ms = value.clamp(10_000, 600_000),
            13 => p.liquidity_reserve_bps = value.min(2_000) as u32,
            14 => p.instant_exit_fee_bps = value.min(50) as u32,
            _ => {
                return self.emit(Event::ParamRejected { param, value });
            }
        }
        if let Some(lockup) = lockup_updated
            && let Some(v) = self.store.vault_mut(NLPV_VAULT_ID)
        {
            v.params.lockup_ms = lockup;
        }
        self.emit(Event::ParamChanged { param, value });
    }
}
