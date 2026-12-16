use nd_types::*;

use crate::store::Store;
use crate::{Engine, SigPolicy};

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub fn pool_nav(&mut self) -> i128 {
        self.vault_mark_nav(NLPV_VAULT_ID)
    }

    pub(crate) fn pool_deposit(&mut self, account: AccountId, amount: u64) -> Result<(), RejectReason> {
        self.vault_deposit(NLPV_VAULT_ID, account, amount)
    }

    pub(crate) fn pool_redeem(&mut self, account: AccountId, shares: u64) -> Result<(), RejectReason> {
        self.vault_request_redeem(NLPV_VAULT_ID, account, shares, true, false)
    }

    pub fn share_value(&mut self, per: u64) -> Option<i128> {
        self.vault_share_value(NLPV_VAULT_ID, per)
    }
}
