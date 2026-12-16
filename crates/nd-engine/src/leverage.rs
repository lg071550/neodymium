use nd_types::*;

use crate::margin::{initial_requirement_by, max_leverage};
use crate::records::MarketMargin;
use crate::store::Store;
use crate::{Engine, Res, SigPolicy};

impl<S: Store, V: SigPolicy> Engine<S, V> {
    fn busy_in(&mut self, account: AccountId, market: MarketId) -> bool {
        if self.store.ledger(account).is_some_and(|l| l.position(market) != 0) {
            return true;
        }
        if self
            .store
            .activity(account)
            .is_some_and(|a| a.open_orders.iter().any(|o| o.key.market == market) || a.ladder_markets.contains(&market))
        {
            return true;
        }
        self.store
            .market(market)
            .is_some_and(|m| m.triggers.iter().any(|t| t.account == account))
    }

    pub(crate) fn set_leverage(&mut self, account: AccountId, market: MarketId, leverage: u16, isolated: bool) -> Res {
        let tiers = self
            .store
            .market(market)
            .map(|m| m.config.margin_tiers.clone())
            .ok_or(RejectReason::UnknownMarket)?;
        if let Some(vid) = self.vault_of_account(account)
            && vid != NLPV_VAULT_ID
            && let Some(vr) = self.store.vault(vid).cloned()
        {
            if !vr.params.allowed_markets.allows(market) {
                return Err(RejectReason::VaultMarketNotAllowed);
            }
            if vr.params.max_leverage > 0 && leverage > vr.params.max_leverage as u16 {
                return Err(RejectReason::InvalidLeverage);
            }
        }
        if leverage == 0 || leverage > max_leverage(&tiers) {
            return Err(RejectReason::InvalidLeverage);
        }
        let act = self.store.activity(account).ok_or(RejectReason::UnknownAccount)?;
        let old_settings = act.margin_settings.clone();
        let cur = act.margin_setting(market).copied();
        if cur.is_some_and(|c| c.isolated) != isolated && self.busy_in(account, market) {
            return Err(RejectReason::MarginModeLocked);
        }
        let before = self.margin(account).map_or(0, |m| m.initial);
        let margin = if isolated { cur.map_or(0, |c| c.margin) } else { 0 };
        self.put_setting(
            account,
            MarketMargin {
                market,
                leverage,
                isolated,
                margin,
            },
        );
        if isolated && let Some(v) = self.isolated_margin(account, market) {
            let short = v.initial as i128 - v.equity;
            if short > 0 {
                if self.v1() && short > self.cross_free(account) {
                    if let Some(a) = self.store.activity_mut(account) {
                        a.margin_settings = old_settings;
                    }
                    return Err(RejectReason::InsufficientMargin);
                }
                self.move_to_bucket(account, market, short.min(i64::MAX as i128) as i64);
            }
        }
        let after = self.margin(account).expect("account exists");
        if after.initial as i128 > after.equity && after.initial > before {
            if let Some(a) = self.store.activity_mut(account) {
                a.margin_settings = old_settings;
            }
            return Err(RejectReason::InsufficientMargin);
        }
        Ok(())
    }

    fn put_setting(&mut self, account: AccountId, s: MarketMargin) {
        let Some(a) = self.store.activity_mut(account) else {
            return;
        };
        match a.margin_settings.iter_mut().find(|m| m.market == s.market) {
            Some(m) => *m = s,
            None => a.margin_settings.push(s),
        }
    }

    pub(crate) fn move_to_bucket(&mut self, account: AccountId, market: MarketId, x: i64) {
        if let Some(m) = self
            .store
            .activity_mut(account)
            .and_then(|a| a.margin_settings.iter_mut().find(|m| m.market == market))
        {
            m.margin = m.margin.saturating_add(x);
        }
    }

    pub(crate) fn set_bucket(&mut self, account: AccountId, market: MarketId, x: i64) {
        if let Some(m) = self
            .store
            .activity_mut(account)
            .and_then(|a| a.margin_settings.iter_mut().find(|m| m.market == market))
        {
            m.margin = x;
        }
    }

    pub(crate) fn bucket(&mut self, account: AccountId, market: MarketId) -> i64 {
        self.store
            .activity(account)
            .and_then(|a| a.margin_setting(market))
            .map_or(0, |m| m.margin)
    }

    pub(crate) fn after_isolated_fill(
        &mut self,
        account: AccountId,
        market: MarketId,
        collateral_before: i64,
        size_before: i64,
        price: Price,
        qptl: u64,
    ) {
        let Some((collateral, size)) = self.store.ledger(account).map(|l| (l.collateral, l.position(market))) else {
            return;
        };
        let (leverage, liquidating) = match self.store.activity(account) {
            Some(a) => (a.margin_setting(market).map_or(0, |m| m.leverage), a.liquidating),
            None => return,
        };
        let tiers = self
            .store
            .market(market)
            .map(|m| m.config.margin_tiers.clone())
            .unwrap_or_default();
        let v1 = self.v1();
        let unit = price as u128 * qptl as u128;
        let im = |s: i64| initial_requirement_by(&tiers, s.unsigned_abs() as u128 * unit, leverage, v1) as i128;
        let held = if size_before.signum() * size.signum() < 0 {
            0
        } else {
            im(size_before)
        };
        let mut add = (im(size) - held).max(0).min(i64::MAX as i128) as i64;
        if self.v5()
            && let Some(mark) = self.mark(market)
        {
            let pct = if self.market_open(market) {
                100
            } else {
                self.store.market(market).unwrap().config.offhours.im_pct
            };
            let im = |s: i64| {
                crate::margin::initial_requirement_scaled(
                    &tiers,
                    s.unsigned_abs() as u128 * mark as u128 * qptl as u128,
                    leverage,
                    pct,
                    true,
                )
            };
            let loss = ((size as i128 - size_before as i128) * (price as i128 - mark as i128) * qptl as i128).max(0);
            add = crate::margin::isolated_add(size_before, size, im(size_before), im(size), loss).min(i64::MAX as i128)
                as i64;
        }
        self.move_to_bucket(account, market, collateral - collateral_before);
        if v1 && add > 0 {
            add = add.min(self.cross_free(account).min(i64::MAX as i128) as i64);
        }
        self.move_to_bucket(account, market, add);
        if size == 0 && !liquidating {
            self.set_bucket(account, market, 0);
        }
    }
}
