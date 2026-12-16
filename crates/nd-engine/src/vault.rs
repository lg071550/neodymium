use nd_types::*;

use crate::records::*;
use crate::store::Store;
use crate::{Engine, Res, SigPolicy};

pub const VAULT_MIN_OPERATOR_DEPOSIT: u64 = 1_000_000_000;

pub const VAULT_CREATE_LOCK_MS: Tick = 30 * 86_400_000;

pub const VAULT_REARM_COOLDOWN_MS: Tick = 86_400_000;

pub const MAX_VAULTS_PER_OWNER: usize = 4;

pub const VAULT_ACCOUNT_HEADROOM: AccountId = 1_024;

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub fn vault_of_account(&mut self, account: AccountId) -> Option<VaultId> {
        let va = &self.store.globals().vault_accounts;
        va.binary_search_by_key(&account, |x| x.0).ok().map(|i| va[i].1)
    }

    pub fn vault_mark_nav(&mut self, vault: VaultId) -> i128 {
        let accounts = self
            .store
            .vault(vault)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        let mut nav = 0i128;
        for a in accounts {
            let Some(l) = self.store.ledger(a).cloned() else {
                continue;
            };
            nav += l.collateral as i128;
            for p in &l.positions {
                let Some(mk) = self.store.market(p.market) else {
                    continue;
                };
                nav += crate::funding::pending(p.size, mk.funding_index, p.funding_snap) as i128;
                if mk.mark > 0 {
                    nav += p.size as i128 * mk.mark as i128 * mk.config.quote_per_tick_lot as i128
                        - p.entry_notional as i128;
                }
            }
        }
        nav
    }

    pub fn vault_index_nav(&mut self, vault: VaultId) -> i128 {
        let accounts = self
            .store
            .vault(vault)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        let mut nav = 0i128;
        for a in accounts {
            let Some(l) = self.store.ledger(a).cloned() else {
                continue;
            };
            nav += l.collateral as i128;
            for p in &l.positions {
                let Some(mk) = self.store.market(p.market) else {
                    continue;
                };
                nav += crate::funding::pending(p.size, mk.funding_index, p.funding_snap) as i128;
                let px = if mk.index > 0 { mk.index } else { mk.mark };
                if px > 0 {
                    nav +=
                        p.size as i128 * px as i128 * mk.config.quote_per_tick_lot as i128 - p.entry_notional as i128;
                }
            }
        }
        nav
    }

    pub fn vault_nav_deposit(&mut self, vault: VaultId) -> i128 {
        if self.v1() {
            return self.vault_nav_v1(vault, true);
        }
        self.vault_index_nav(vault).max(self.vault_mark_nav(vault))
    }

    pub fn vault_nav_redeem(&mut self, vault: VaultId) -> i128 {
        if self.v1() {
            return self.vault_nav_v1(vault, false);
        }
        self.vault_index_nav(vault).min(self.vault_mark_nav(vault))
    }

    fn vault_nav_v1(&mut self, vault: VaultId, deposit: bool) -> i128 {
        let Some((accounts, protocol)) = self
            .store
            .vault(vault)
            .map(|v| (v.strategy_accounts.clone(), v.is_protocol))
        else {
            return 0;
        };
        let mut nav = 0i128;
        for a in accounts {
            let Some(l) = self.store.ledger(a).cloned() else {
                continue;
            };
            let mut value = l.collateral as i128;
            for p in &l.positions {
                let Some(mk) = self.store.market(p.market) else {
                    continue;
                };
                value += crate::funding::pending(p.size, mk.funding_index, p.funding_snap) as i128;
                let qptl = mk.config.quote_per_tick_lot as i128;
                let at = |px: Price| p.size as i128 * px as i128 * qptl - p.entry_notional as i128;
                let un_mark = if mk.mark > 0 { at(mk.mark) } else { 0 };
                let un_index = if mk.index > 0 { at(mk.index) } else { un_mark };
                value += if deposit {
                    un_mark.max(un_index)
                } else {
                    un_mark.min(un_index)
                };
            }
            if !deposit && !protocol && self.liquidation_pending(a) {
                value = value.min(0);
            }
            nav += value;
        }
        nav
    }

    fn liquidation_pending(&mut self, account: AccountId) -> bool {
        self.store.activity(account).is_some_and(|a| a.liquidating) || self.liquidatable(account).is_some()
    }

    pub fn vault_marks_fresh(&mut self, vault: VaultId) -> bool {
        let accounts = self
            .store
            .vault(vault)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        let mut markets = Vec::new();
        for a in accounts {
            if let Some(l) = self.store.ledger(a) {
                for p in &l.positions {
                    if !markets.contains(&p.market) {
                        markets.push(p.market);
                    }
                }
            }
        }
        markets.into_iter().all(|m| !self.is_stale(m))
    }

    fn vault_total_im(&mut self, vault: VaultId) -> i128 {
        let accounts = self
            .store
            .vault(vault)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        let mut im = 0i128;
        for a in accounts {
            if let Some(m) = self.margin(a) {
                im += m.initial as i128;
            }
            im += self.isolated_total(a).max(0) as i128;
        }
        im
    }

    pub fn vault_free_cash(&mut self, vault: VaultId) -> i128 {
        let Some(vr) = self.store.vault(vault).cloned() else {
            return 0;
        };
        let equity = self.vault_conservative_equity(vault);
        let collateral_sum: i128 = vr
            .strategy_accounts
            .iter()
            .filter_map(|&a| self.store.ledger(a).map(|l| l.collateral as i128))
            .sum();
        let required = if vr.is_protocol {
            self.pool_required_equity()
        } else {
            self.vault_total_im(vault)
        };
        let reserve_bps = self.store.globals().params.liquidity_reserve_bps as i128;
        let reserve = equity.max(0) * reserve_bps / 10_000;
        let mut free = (collateral_sum.min(equity) - required - reserve).max(0);

        if self.v4()
            && let Some((&primary, siblings)) = vr.strategy_accounts.split_first()
        {
            let mut available = self.store.ledger(primary).map_or(0, |l| l.collateral as i128);
            for &sib in siblings {
                available += self.sweepable_cash(sib);
            }
            free = free.min(available.max(0));
        }
        if vr.unwind {
            free = (free - vr.unwind_new_deposits.max(0) as i128).max(0);
        }
        free
    }

    pub fn vault_share_value(&mut self, vault: VaultId, per: u64) -> Option<i128> {
        let total = self.store.vault(vault)?.total_shares as u128;
        let v_shares = self.store.globals().params.v_shares as u128;
        let nav = self.vault_nav_redeem(vault);
        if total == 0 {
            return None;
        }
        Some(nav * per as i128 / (total + v_shares) as i128)
    }

    fn vault_user_checks(
        &mut self,
        vault: VaultId,
        account: AccountId,
        need_fresh: bool,
    ) -> Result<VaultRecord, RejectReason> {
        if is_reserved_account(account) || self.store.ledger(account).is_none() {
            return Err(RejectReason::UnknownAccount);
        }
        if self.vault_of_account(account).is_some() {
            return Err(RejectReason::VaultOperatorForbidden);
        }
        if self.store.activity(account).is_some_and(|a| a.liquidating) {
            return Err(RejectReason::Liquidating);
        }
        let vr = self.store.vault(vault).cloned().ok_or(RejectReason::UnknownVault)?;
        if need_fresh && !self.vault_marks_fresh(vault) {
            return Err(RejectReason::MarketStale);
        }
        Ok(vr)
    }

    pub(crate) fn vault_create(&mut self, operator: AccountId, params: &VaultParams) -> Res {
        if is_reserved_account(operator) || self.store.ledger(operator).is_none() {
            return Err(RejectReason::UnknownAccount);
        }

        if self.v2() && !self.store.globals().params.dev_mode {
            return Err(RejectReason::PublicVaultsDisabled);
        }
        if self.vault_of_account(operator).is_some() {
            return Err(RejectReason::VaultOperatorForbidden);
        }
        if self.store.activity(operator).is_some_and(|a| a.liquidating) {
            return Err(RejectReason::Liquidating);
        }
        let (max_fee, min_op_floor) = {
            let p = &self.store.globals().params;
            (p.max_vault_perf_fee_bps, p.min_operator_share_bps)
        };
        if params.perf_fee_bps > max_fee {
            return Err(RejectReason::VaultFeeTooHigh);
        }
        if params.min_operator_share_bps < min_op_floor
            || params.min_operator_share_bps > 10_000
            || params.drawdown_brake_bps > 10_000
            || params.max_leverage == 0
            || params.lockup_ms > 365 * 86_400_000
        {
            return Err(RejectReason::BadVaultParams);
        }
        if let MarketSet::Only(ms) = &params.allowed_markets {
            if ms.is_empty() {
                return Err(RejectReason::BadVaultParams);
            }
            for &m in ms {
                self.check_market(m)?;
            }
        }
        let v1 = self.v1();
        if v1 {
            if self.store.globals().next_account.saturating_add(VAULT_ACCOUNT_HEADROOM) > RESERVED_ACCOUNT_START {
                return Err(RejectReason::ReservedAccount);
            }
            if params.max_tvl != 0 && params.max_tvl < VAULT_MIN_OPERATOR_DEPOSIT {
                return Err(RejectReason::BadVaultParams);
            }
            if self.vaults_of_owner(operator) >= MAX_VAULTS_PER_OWNER {
                return Err(RejectReason::TooManyVaults);
            }
            if self.withdrawable(operator) < VAULT_MIN_OPERATOR_DEPOSIT as i64 {
                return Err(RejectReason::InsufficientMargin);
            }
            let p = &self.store.globals().params;
            if p.v_shares == 0 || p.v_assets == 0 {
                return Err(RejectReason::BadVaultParams);
            }
        }
        let (trading_account, vault_id) = {
            let g = self.store.globals_mut();
            if g.next_account >= RESERVED_ACCOUNT_START {
                return Err(RejectReason::ReservedAccount);
            }
            let acc = g.next_account;
            g.next_account += 1;
            let vid = g.next_vault;
            g.next_vault += 1;
            let idx = g.vault_accounts.binary_search_by_key(&acc, |x| x.0).unwrap_err();
            g.vault_accounts.insert(idx, (acc, vid));
            (acc, vid)
        };
        let op_keys = self
            .store
            .activity(operator)
            .map(|a| a.keys.clone())
            .unwrap_or_default();
        let mut act = Activity {
            keys: op_keys
                .into_iter()
                .map(|mut k| {
                    k.nonce = 0;
                    k
                })
                .collect(),
            ..Activity::new([0; 32])
        };
        if act.keys.is_empty() {
            act.keys.clear();
        }
        self.store.create_account(trading_account, Ledger::new([0; 20]), act);
        let vr = VaultRecord {
            id: vault_id,
            operator,
            strategy_accounts: vec![trading_account],
            params: params.clone(),
            total_shares: 0,
            protocol_shares: 0,
            pending_redeem_shares: 0,
            unwind: false,
            unwind_u_bps: 0,
            unwind_new_deposits: 0,
            next_request_id: 1,
            queue: Vec::new(),
            peak_equity: 0,
            is_protocol: false,
        };
        self.store.put_vault(vault_id, vr);
        self.emit(Event::VaultCreated {
            vault: vault_id,
            operator,
            trading_account,
            name: params.name,
        });
        if v1 {
            self.vault_deposit(vault_id, operator, VAULT_MIN_OPERATOR_DEPOSIT)?;

            let until = self.now.saturating_add(VAULT_CREATE_LOCK_MS);
            if let Some(h) = self.store.holder_mut(vault_id, operator) {
                for t in &mut h.tranches {
                    t.unlock_at = t.unlock_at.max(until);
                }
            }
        }
        Ok(())
    }

    fn vaults_of_owner(&mut self, account: AccountId) -> usize {
        let Some(owner) = self.store.ledger(account).map(|l| l.owner) else {
            return 0;
        };
        let next = self.store.globals().next_vault;
        let mut n = 0;
        for v in 1..next {
            let Some(op) = self.store.vault(v).map(|v| v.operator) else {
                continue;
            };
            if self.store.ledger(op).is_some_and(|l| l.owner == owner) {
                n += 1;
            }
        }
        n
    }

    pub(crate) fn vault_set_params(
        &mut self,
        account: AccountId,
        vault: VaultId,
        max_tvl: Option<u64>,
        drawdown_brake_bps: Option<u16>,
    ) -> Res {
        let Some(vr) = self.store.vault(vault).cloned() else {
            return Err(RejectReason::UnknownVault);
        };
        if vr.is_protocol || vr.operator != account {
            return Err(RejectReason::VaultOperatorForbidden);
        }
        if let Some(new_tvl) = max_tvl {
            if vr.params.max_tvl == 0 && new_tvl != 0 {
                return Err(RejectReason::BadVaultParams);
            }
            if vr.params.max_tvl > 0 && new_tvl > 0 && new_tvl < vr.params.max_tvl {
                return Err(RejectReason::BadVaultParams);
            }
        }
        if let Some(new_brake) = drawdown_brake_bps {
            if new_brake > 10_000 {
                return Err(RejectReason::BadVaultParams);
            }
            if vr.params.drawdown_brake_bps > 0 && (new_brake == 0 || new_brake > vr.params.drawdown_brake_bps) {
                return Err(RejectReason::BadVaultParams);
            }
        }

        let rearm = if drawdown_brake_bps.is_some() && self.v1() {
            let eq = self.vault_conservative_equity(vault);
            if self.vault_drawdown_braked(vault, eq) {
                let key = crate::EXT_VAULT_REARM | (vault as u16 & 0x3FFF);
                let last: Option<Tick> = if vault < 0x4000 { self.ext_get(key) } else { None };
                if vault >= 0x4000 || last.is_some_and(|t| self.now < t.saturating_add(VAULT_REARM_COOLDOWN_MS)) {
                    return Err(RejectReason::BadVaultParams);
                }
                let now = self.now;
                self.ext_put(key, &now);
                Some(eq.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
            } else {
                None
            }
        } else {
            None
        };
        let vr = self.store.vault_mut(vault).expect("checked");
        if let Some(new_tvl) = max_tvl {
            vr.params.max_tvl = new_tvl;
        }
        if let Some(new_brake) = drawdown_brake_bps {
            vr.params.drawdown_brake_bps = new_brake;
        }
        if let Some(eq) = rearm {
            vr.peak_equity = eq;
        }
        Ok(())
    }

    pub(crate) fn vault_rebalance(
        &mut self,
        caller: AccountId,
        vault: VaultId,
        from: AccountId,
        to: AccountId,
        amount: u64,
    ) -> Res {
        let Some(vr) = self.store.vault(vault).cloned() else {
            return Err(RejectReason::UnknownVault);
        };
        if caller != vr.operator {
            return Err(RejectReason::VaultOperatorForbidden);
        }
        if from == to || !vr.strategy_accounts.contains(&from) || !vr.strategy_accounts.contains(&to) {
            return Err(RejectReason::VaultOperatorForbidden);
        }
        let amt = i64::try_from(amount).map_err(|_| RejectReason::OutOfRange)?;
        if amt <= 0 {
            return Err(RejectReason::ZeroQty);
        }
        let from_col = self.store.ledger(from).map_or(0, |l| l.collateral);
        let from_eq = self.account_conservative_equity(from);
        let from_im = self.margin(from).map_or(0, |m| m.initial as i128);
        let avail = (from_col as i128).min(from_eq) - from_im;
        if (amt as i128) > avail {
            return Err(RejectReason::InsufficientMargin);
        }
        self.transfer(from, to, amt);
        self.emit(Event::VaultRebalanced {
            vault,
            from,
            to,
            amount,
        });
        Ok(())
    }

    pub(crate) fn vault_deposit(&mut self, vault: VaultId, account: AccountId, amount: u64) -> Res {
        let vr = self.vault_user_checks(vault, account, true)?;
        let amt = i64::try_from(amount).map_err(|_| RejectReason::OutOfRange)?;
        if amt <= 0 {
            return Err(RejectReason::ZeroQty);
        }
        let v1 = self.v1();
        if v1 && !vr.is_protocol {
            for a in vr.strategy_accounts.clone() {
                if self.liquidation_pending(a) {
                    return Err(RejectReason::Liquidating);
                }
            }
        }
        let free = self.withdrawable(account);
        if amt > free {
            return Err(RejectReason::InsufficientMargin);
        }
        let nav_deposit = self.vault_nav_deposit(vault);
        let (v_shares, v_assets, max_tranches) = {
            let p = &self.store.globals().params;
            (p.v_shares as u128, p.v_assets as u128, p.max_tranches.max(1) as usize)
        };
        if nav_deposit + v_assets as i128 <= 0 {
            return Err(RejectReason::PoolInsolvent);
        }
        if vr.params.max_tvl > 0 && nav_deposit + amt as i128 > vr.params.max_tvl as i128 {
            return Err(RejectReason::VaultFull);
        }
        let total_before = vr.total_shares;
        let denom = (nav_deposit + v_assets as i128) as u128;
        let num = (amt as u128)
            .checked_mul(total_before as u128 + v_shares)
            .ok_or(RejectReason::OutOfRange)?;
        let minted = num / denom;
        if minted == 0 || minted > u64::MAX as u128 - total_before as u128 {
            return Err(RejectReason::InsufficientShares);
        }
        let minted = minted as u64;

        let lockup = vr.params.lockup_ms;
        let tranche_unlock = if lockup == 0 {
            self.now
        } else {
            let bucket = (lockup / 8).max(1);
            self.now.saturating_add(lockup).div_ceil(bucket).saturating_mul(bucket)
        };

        let entry_nav_ps = denom.saturating_mul(HWM_SCALE) / (total_before as u128 + v_shares);

        let dest = vr.strategy_accounts[0];
        self.transfer(account, dest, amt);

        let mut holder = self
            .store
            .holder(vault, account)
            .cloned()
            .unwrap_or_else(|| HolderRecord::new(vault, account));
        let old_shares = holder.total_shares() as u128;
        if old_shares == 0 || holder.hwm_nav_per_share == 0 {
            holder.hwm_nav_per_share = entry_nav_ps;
        } else {
            holder.hwm_nav_per_share =
                (old_shares * holder.hwm_nav_per_share + minted as u128 * entry_nav_ps) / (old_shares + minted as u128);
        }
        add_tranche(&mut holder.tranches, minted, tranche_unlock, self.now, max_tranches);
        self.store.put_holder(vault, account, holder);

        self.pool_flow(vault, amt);
        let eq_after = self
            .vault_conservative_equity(vault)
            .clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        if let Some(v) = self.store.vault_mut(vault) {
            v.total_shares += minted;
            if v.unwind {
                v.unwind_new_deposits = v.unwind_new_deposits.saturating_add(amt);
            }
            if eq_after > v.peak_equity {
                v.peak_equity = eq_after;
            }
        }

        let nav_i64 = nav_deposit.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        self.emit(Event::VaultDeposited {
            vault,
            account,
            amount,
            shares: minted,
            nav: nav_i64,
            total_shares: total_before,
            tranche_unlock,
        });
        if vault == NLPV_VAULT_ID {
            self.emit(Event::PoolDeposited {
                account,
                amount,
                shares: minted,
                nav: nav_i64,
                total_shares: total_before,
                unlock: tranche_unlock,
            });
        }
        Ok(())
    }

    pub(crate) fn vault_request_redeem(
        &mut self,
        vault: VaultId,
        account: AccountId,
        shares: u64,
        allow_queue: bool,
        l1: bool,
    ) -> Res {
        let v1 = self.v1();

        let stale_l1 = l1 && self.v3() && !self.vault_marks_fresh(vault);
        let vr = self.vault_user_checks(vault, account, !stale_l1)?;
        if shares == 0 {
            return Err(RejectReason::ZeroQty);
        }
        let holder = self
            .store
            .holder(vault, account)
            .cloned()
            .unwrap_or_else(|| HolderRecord::new(vault, account));
        let active_shares = holder.total_shares().saturating_sub(holder.queued_shares);
        if shares > active_shares {
            return Err(RejectReason::InsufficientShares);
        }
        let unlocked = holder.unlocked_shares(self.now);
        if shares > unlocked {
            return Err(RejectReason::PoolLocked);
        }
        if !vr.is_protocol && account == vr.operator && vr.params.min_operator_share_bps > 0 {
            let op_total = holder.total_shares();
            let external = vr.total_shares.saturating_sub(op_total);
            if external > 0 {
                let op_rem = active_shares.saturating_sub(shares) as u128;
                let total_after = vr
                    .total_shares
                    .saturating_sub(holder.queued_shares)
                    .saturating_sub(shares) as u128;
                if op_rem * 10_000 < total_after * vr.params.min_operator_share_bps as u128 {
                    return Err(RejectReason::VaultOperatorFloor);
                }
            }
        }

        let nav_redeem = self.vault_nav_redeem(vault);
        let total = vr.total_shares;
        if nav_redeem <= 0 || total == 0 {
            return Err(RejectReason::PoolInsolvent);
        }
        let (v_shares, v_assets, instant_fee_bps, epoch_ms, min_shares) = {
            let p = &self.store.globals().params;
            (
                p.v_shares as u128,
                p.v_assets as u128,
                p.instant_exit_fee_bps as u128,
                p.redeem_epoch_ms,
                p.redeem_min_shares,
            )
        };

        if vr.queue.is_empty() && !vr.unwind && !stale_l1 {
            let eff_nav = (nav_redeem as u128) * (10_000 - instant_fee_bps) / 10_000;
            let (fee_shares, burn_shares) = compute_hwm_fee(&vr, &holder, shares, eff_nav, v_shares, v_assets);
            let payout = (burn_shares as u128 * eff_nav / (total as u128 + v_shares)).min(i64::MAX as u128) as i64;
            let free = self.vault_free_cash(vault);
            if (payout as i128) <= free {
                let mut h = holder;
                let _ = consume_unlocked(&mut h.tranches, shares, self.now);
                let exit_nps = (eff_nav + v_assets).saturating_mul(HWM_SCALE) / (total as u128 + v_shares);

                h.hwm_nav_per_share = if h.total_shares() == 0 {
                    0
                } else if v1 {
                    h.hwm_nav_per_share
                } else {
                    h.hwm_nav_per_share.max(exit_nps)
                };
                self.store.put_holder(vault, account, h);

                if fee_shares > 0 {
                    self.credit_operator_fee(vault, vr.operator, fee_shares);
                }
                if payout > 0 {
                    self.pay_from_vault(vault, account, payout);
                }
                if let Some(v) = self.store.vault_mut(vault) {
                    v.total_shares -= burn_shares;
                }
                let nav_i64 = nav_redeem.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
                self.emit(Event::VaultRedeemSettled {
                    vault,
                    account,
                    request: 0,
                    shares,
                    amount: payout as u64,
                    nav: nav_i64,
                    partial: false,
                });
                if vault == NLPV_VAULT_ID {
                    self.emit(Event::PoolRedeemed {
                        account,
                        shares,
                        amount: payout as u64,
                        nav: nav_i64,
                        total_shares: total,
                    });
                }
                return Ok(());
            }
        }

        if !allow_queue {
            return Err(RejectReason::PoolIlliquid);
        }

        if shares < min_shares && shares < unlocked {
            return Err(RejectReason::InsufficientShares);
        }

        let open = if v1 {
            vr.queue.iter().position(|r| r.account == account)
        } else {
            None
        };
        if vr.queue.len() >= MAX_VAULT_QUEUE && open.is_none() && !(v1 && l1) {
            return Err(RejectReason::VaultQueueFull);
        }
        let mut h = holder;
        let restored_unlock = consume_unlocked(&mut h.tranches, shares, self.now);
        h.queued_shares += shares;
        self.store.put_holder(vault, account, h);

        let eligible_at = if epoch_ms == 0 {
            self.now
        } else {
            let target = self.now.saturating_add(epoch_ms);
            target.div_ceil(epoch_ms).saturating_mul(epoch_ms)
        };
        let now = self.now;
        let (req_id, req_shares) = {
            let v = self.store.vault_mut(vault).expect("checked");
            v.pending_redeem_shares += shares;
            let req = match open {
                Some(i) => {
                    let mut r = v.queue.remove(i);
                    r.shares += shares;
                    r.requested_at = now;
                    r.eligible_at = eligible_at;
                    r.restored_unlock = r.restored_unlock.max(restored_unlock);
                    r
                }
                None => {
                    let id = v.next_request_id;
                    v.next_request_id += 1;
                    RedeemRequest {
                        id,
                        account,
                        shares,
                        requested_at: now,
                        eligible_at,
                        restored_unlock,
                    }
                }
            };
            let out = (req.id, req.shares);
            v.queue.push(req);
            out
        };

        self.emit(Event::VaultRedeemRequested {
            vault,
            account,
            request: req_id,
            shares: req_shares,
            eligible_tick: eligible_at,
        });
        self.refresh_unwind(vault);
        Ok(())
    }

    pub(crate) fn vault_cancel_redeem(&mut self, vault: VaultId, account: AccountId, request: u64) -> Res {
        let Some(vr) = self.store.vault(vault).cloned() else {
            return Err(RejectReason::UnknownVault);
        };
        let Some(pos) = vr.queue.iter().position(|r| r.id == request && r.account == account) else {
            return Err(RejectReason::UnknownRedeemRequest);
        };
        let req = {
            let v = self.store.vault_mut(vault).expect("checked");
            let r = v.queue.remove(pos);
            v.pending_redeem_shares -= r.shares;
            if v.queue.is_empty() {
                v.unwind_new_deposits = 0;
            }
            r
        };
        let max_tranches = self.store.globals().params.max_tranches.max(1) as usize;
        let mut h = self
            .store
            .holder(vault, account)
            .cloned()
            .unwrap_or_else(|| HolderRecord::new(vault, account));
        h.queued_shares -= req.shares;
        add_tranche(&mut h.tranches, req.shares, req.restored_unlock, self.now, max_tranches);
        self.store.put_holder(vault, account, h);

        self.emit(Event::VaultRedeemCancelled {
            vault,
            account,
            request,
            shares: req.shares,
        });
        self.refresh_unwind(vault);
        Ok(())
    }

    pub(crate) fn settle_vault_epochs(&mut self) {
        let (epoch_ms, last_epoch, next_vault, v_shares, v_assets) = {
            let g = self.store.globals();
            (
                g.params.redeem_epoch_ms,
                g.redeem_epoch_tick,
                g.next_vault,
                g.params.v_shares as u128,
                g.params.v_assets as u128,
            )
        };
        if epoch_ms == 0 {
            return;
        }
        let t_k = (self.now / epoch_ms) * epoch_ms;
        let v1 = self.v1();
        if t_k <= last_epoch {
            return;
        }
        self.store.globals_mut().redeem_epoch_tick = t_k;

        for vault in 0..next_vault {
            let Some(vr) = self.store.vault(vault).cloned() else {
                continue;
            };
            if vr.queue.is_empty() && !vr.unwind {
                continue;
            }
            if !self.vault_marks_fresh(vault) {
                continue;
            }
            if self.vault_nav_redeem(vault) <= 0 {
                continue;
            }
            let mut free = self.vault_free_cash(vault);

            while let Some(head) = self.store.vault(vault).and_then(|v| v.queue.first().cloned()) {
                if head.eligible_at > t_k || free <= 0 {
                    break;
                }
                let nav_redeem = self.vault_nav_redeem(vault);
                if nav_redeem <= 0 {
                    break;
                }
                let nav_u128 = nav_redeem as u128;
                let vr_now = self.store.vault(vault).cloned().expect("checked");
                let total = vr_now.total_shares;
                let denom = total as u128 + v_shares;
                let full_value = head.shares as u128 * nav_u128 / denom;
                let (settle_shares, partial) = if full_value <= free as u128 {
                    (head.shares, false)
                } else {
                    let s = ((free as u128) * denom / nav_u128).min(head.shares as u128) as u64;
                    if s == 0 {
                        break;
                    }
                    (s, s < head.shares)
                };

                let holder = self
                    .store
                    .holder(vault, head.account)
                    .cloned()
                    .unwrap_or_else(|| HolderRecord::new(vault, head.account));
                let (fee_shares, burn_shares) =
                    compute_hwm_fee(&vr_now, &holder, settle_shares, nav_u128, v_shares, v_assets);
                let payout = (burn_shares as u128 * nav_u128 / denom)
                    .min(free as u128)
                    .min(i64::MAX as u128) as i64;

                let mut h = holder;
                h.queued_shares -= settle_shares;
                let exit_nps = (nav_u128 + v_assets).saturating_mul(HWM_SCALE) / denom;
                h.hwm_nav_per_share = if h.total_shares() == 0 {
                    0
                } else if v1 {
                    h.hwm_nav_per_share
                } else {
                    h.hwm_nav_per_share.max(exit_nps)
                };
                self.store.put_holder(vault, head.account, h);

                if fee_shares > 0 {
                    self.credit_operator_fee(vault, vr_now.operator, fee_shares);
                }
                if payout > 0 {
                    self.pay_from_vault(vault, head.account, payout);
                    free -= payout as i128;
                }
                {
                    let v = self.store.vault_mut(vault).expect("checked");
                    v.total_shares -= burn_shares;
                    v.pending_redeem_shares -= settle_shares;
                    if partial {
                        v.queue[0].shares -= settle_shares;
                    } else {
                        v.queue.remove(0);
                    }
                    if v.queue.is_empty() {
                        v.unwind_new_deposits = 0;
                    }
                }
                let nav_i64 = nav_redeem.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
                self.emit(Event::VaultRedeemSettled {
                    vault,
                    account: head.account,
                    request: head.id,
                    shares: settle_shares,
                    amount: payout as u64,
                    nav: nav_i64,
                    partial,
                });
                if vault == NLPV_VAULT_ID {
                    self.emit(Event::PoolRedeemed {
                        account: head.account,
                        shares: settle_shares,
                        amount: payout as u64,
                        nav: nav_i64,
                        total_shares: total,
                    });
                }
                if partial {
                    break;
                }
            }
            self.refresh_unwind(vault);
        }
    }

    fn refresh_unwind(&mut self, vault: VaultId) {
        let Some(vr) = self.store.vault(vault).cloned() else {
            return;
        };
        let (v_shares, unwind_exit_bps) = {
            let p = &self.store.globals().params;
            (p.v_shares as u128, p.unwind_exit_bps as i128)
        };
        let nav = self.vault_nav_redeem(vault).max(0) as u128;
        let queued_value = if vr.pending_redeem_shares == 0 {
            0i128
        } else {
            (vr.pending_redeem_shares as u128 * nav / (vr.total_shares as u128 + v_shares)) as i128
        };
        let free = self.vault_free_cash(vault);
        let equity = self.vault_conservative_equity(vault).max(1);
        let u_bps = ((queued_value * 10_000) / equity).clamp(0, 10_000) as u32;

        let next_on = if !vr.unwind {
            queued_value > free
        } else {
            !(queued_value <= free * unwind_exit_bps / 10_000)
        };
        let next_u = if next_on { u_bps } else { 0 };
        let changed = next_on != vr.unwind || (next_on && next_u != vr.unwind_u_bps);
        if let Some(v) = self.store.vault_mut(vault) {
            v.unwind = next_on;
            v.unwind_u_bps = next_u;
            if !next_on {
                v.unwind_new_deposits = 0;
            }
        }
        if self.v5() && next_on && !vr.unwind {
            for &account in &vr.strategy_accounts {
                self.cancel_all(account, None, CancelReason::MassCancel);
            }
        }
        if changed {
            self.emit(Event::VaultUnwind {
                vault,
                on: next_on,
                u_bps: next_u,
            });
        }
    }

    fn credit_operator_fee(&mut self, vault: VaultId, operator: AccountId, fee_shares: u64) {
        let max_tranches = self.store.globals().params.max_tranches.max(1) as usize;
        let mut op = self
            .store
            .holder(vault, operator)
            .cloned()
            .unwrap_or_else(|| HolderRecord::new(vault, operator));
        add_tranche(&mut op.tranches, fee_shares, self.now, self.now, max_tranches);
        self.store.put_holder(vault, operator, op);
        self.emit(Event::VaultFeeCrystallized {
            vault,
            operator,
            fee_shares,
        });
    }

    fn sweepable_cash(&mut self, account: AccountId) -> i128 {
        let cash = self.store.ledger(account).map_or(0, |l| l.collateral as i128);
        let equity = self.account_conservative_equity(account);
        let im = self.margin(account).map_or(0, |m| m.initial as i128);
        (cash.min(equity) - im).max(0)
    }

    fn pay_from_vault(&mut self, vault: VaultId, account: AccountId, payout: i64) {
        let accounts = self
            .store
            .vault(vault)
            .map(|v| v.strategy_accounts.clone())
            .unwrap_or_default();
        if accounts.is_empty() {
            return;
        }
        let primary = accounts[0];
        let mut have = self.store.ledger(primary).map_or(0, |l| l.collateral);
        if have < payout {
            for &sib in &accounts[1..] {
                if have >= payout {
                    break;
                }
                let sweepable = self.sweepable_cash(sib).min(payout as i128 - have as i128) as i64;
                if sweepable > 0 {
                    self.transfer(sib, primary, sweepable);
                    if self.v4() {
                        self.emit(Event::VaultRebalanced {
                            vault,
                            from: sib,
                            to: primary,
                            amount: sweepable as u64,
                        });
                    }
                    have += sweepable;
                }
            }
        }
        self.transfer(primary, account, payout);
        self.pool_flow(vault, -payout);
    }

    pub(crate) fn check_public_vault_trade(&mut self, vault: VaultId, market: MarketId, grows: bool) -> Res {
        let Some(vr) = self.store.vault(vault).cloned() else {
            return Err(RejectReason::UnknownVault);
        };
        if !vr.params.allowed_markets.allows(market) {
            return Err(RejectReason::VaultMarketNotAllowed);
        }
        if grows && vr.unwind {
            return Err(RejectReason::VaultUnwinding);
        }
        let eq = self.vault_conservative_equity(vault);
        if self.vault_drawdown_braked(vault, eq) && grows {
            return Err(RejectReason::PoolBrake);
        }
        Ok(())
    }

    pub(crate) fn vault_drawdown_braked(&mut self, vault: VaultId, eq: i128) -> bool {
        let Some((peak, bps)) = self
            .store
            .vault(vault)
            .map(|v| (v.peak_equity, v.params.drawdown_brake_bps as i128))
        else {
            return false;
        };
        let eq_i64 = eq.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        if eq_i64 > peak
            && let Some(v) = self.store.vault_mut(vault)
        {
            v.peak_equity = eq_i64;
        }
        let peak = peak.max(eq_i64) as i128;
        bps > 0 && peak > 0 && eq < peak * (10_000 - bps) / 10_000
    }

    fn pool_flow(&mut self, vault: VaultId, amount: i64) {
        if self.v1() {
            let after = self.vault_conservative_equity(vault);
            let before = after - amount as i128;
            if let Some(v) = self.store.vault_mut(vault) {
                v.peak_equity = if before > 0 && after >= 0 {
                    (v.peak_equity as i128 * after / before).clamp(i64::MIN as i128, i64::MAX as i128) as i64
                } else {
                    v.peak_equity.saturating_add(amount)
                };
            }
            return;
        }
        if vault == NLPV_VAULT_ID
            && self.store.vault(vault).is_some_and(|v| v.params.drawdown_brake_bps > 0)
            && let Some(v) = self.store.vault_mut(vault)
        {
            v.peak_equity = v.peak_equity.saturating_add(amount);
        }
    }
}

fn add_tranche(tranches: &mut Vec<LockupTranche>, shares: u64, unlock_at: Tick, now: Tick, max_tranches: usize) {
    if shares == 0 {
        return;
    }
    if let Some(t) = tranches.iter_mut().find(|t| t.unlock_at == unlock_at) {
        t.shares += shares;
        return;
    }
    if tranches.len() >= max_tranches {
        let mut unlocked_sum = 0u64;
        tranches.retain(|t| {
            if t.unlock_at <= now {
                unlocked_sum += t.shares;
                false
            } else {
                true
            }
        });
        if unlocked_sum > 0 {
            tranches.insert(
                0,
                LockupTranche {
                    shares: unlocked_sum,
                    unlock_at: 0,
                },
            );
        }
    }
    let pos = tranches
        .iter()
        .position(|t| t.unlock_at > unlock_at)
        .unwrap_or(tranches.len());
    tranches.insert(pos, LockupTranche { shares, unlock_at });
    while tranches.len() > max_tranches {
        let first = tranches.remove(0);
        tranches[0].shares += first.shares;
    }
}

fn consume_unlocked(tranches: &mut Vec<LockupTranche>, mut shares: u64, now: Tick) -> Tick {
    let mut restored_unlock = 0;
    let mut i = 0;
    while shares > 0 && i < tranches.len() {
        if tranches[i].unlock_at > now {
            break;
        }
        let take = shares.min(tranches[i].shares);
        tranches[i].shares -= take;
        shares -= take;
        restored_unlock = restored_unlock.max(tranches[i].unlock_at);
        if tranches[i].shares == 0 {
            tranches.remove(i);
        } else {
            i += 1;
        }
    }
    restored_unlock
}

fn compute_hwm_fee(
    vr: &VaultRecord,
    holder: &HolderRecord,
    shares: u64,
    eff_nav: u128,
    v_shares: u128,
    v_assets: u128,
) -> (u64, u64) {
    if vr.is_protocol || vr.params.perf_fee_bps == 0 || holder.account == vr.operator || holder.hwm_nav_per_share == 0 {
        return (0, shares);
    }
    let denom = vr.total_shares as u128 + v_shares;
    let exit_nps = (eff_nav + v_assets).saturating_mul(HWM_SCALE) / denom.max(1);
    if exit_nps <= holder.hwm_nav_per_share {
        return (0, shares);
    }
    let gain = exit_nps - holder.hwm_nav_per_share;
    let fee_shares =
        ((shares as u128) * gain * (vr.params.perf_fee_bps as u128) / (exit_nps * 10_000)).min(shares as u128) as u64;
    (fee_shares, shares - fee_shares)
}
