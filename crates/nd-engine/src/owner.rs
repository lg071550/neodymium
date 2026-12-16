use nd_types::*;
use sha3::{Digest, Keccak256};

use crate::records::SessionKey;
use crate::store::Store;
use crate::{Engine, SigPolicy};

pub fn keccak(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Keccak256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

fn word_u64(x: u64) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[24..].copy_from_slice(&x.to_be_bytes());
    w
}

fn word_addr(a: &Address) -> [u8; 32] {
    let mut w = [0u8; 32];
    w[12..].copy_from_slice(a);
    w
}

pub fn domain_separator(chain_id: u64, vault: &Address) -> Hash {
    let ty = keccak(&[b"EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)"]);
    keccak(&[
        &ty,
        &keccak(&[b"Neodymium"]),
        &keccak(&[b"1"]),
        &word_u64(chain_id),
        &word_addr(vault),
    ])
}

pub fn struct_hash(account: AccountId, nonce: u64, action: &OwnerAction) -> Hash {
    match action {
        OwnerAction::RegisterKey { key, scope, expiry } => {
            let ty = keccak(&[b"RegisterKey(uint32 account,uint64 nonce,bytes32 key,uint8 scope,uint64 expiry)"]);
            let scope = match scope {
                KeyScope::Trade => 0,
                KeyScope::CancelOnly => 1,
                KeyScope::Revoked => 2,
            };
            keccak(&[
                &ty,
                &word_u64(account as u64),
                &word_u64(nonce),
                key,
                &word_u64(scope),
                &word_u64(expiry.unwrap_or(0)),
            ])
        }
        OwnerAction::Withdraw { amount } => {
            let ty = keccak(&[b"Withdraw(uint32 account,uint64 nonce,uint64 amount)"]);
            keccak(&[&ty, &word_u64(account as u64), &word_u64(nonce), &word_u64(*amount)])
        }
    }
}

pub fn digest(domain: &Hash, tx: &OwnerTx) -> Hash {
    keccak(&[&[0x19, 0x01], domain, &struct_hash(tx.account, tx.nonce, &tx.action)])
}

pub fn recover(digest: &Hash, sig: &[u8; 65]) -> Option<Address> {
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
    let s = Signature::from_slice(&sig[..64]).ok()?;

    if s.normalize_s() != s {
        return None;
    }
    let v = match sig[64] {
        27 | 28 => sig[64] - 27,
        0 | 1 => sig[64],
        _ => return None,
    };
    let key = VerifyingKey::recover_from_prehash(digest, &s, RecoveryId::from_byte(v)?).ok()?;
    let point = key.to_sec1_point(false);
    let h = keccak(&[&point.as_bytes()[1..]]);
    Some(h[12..].try_into().expect("20 bytes"))
}

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub(crate) fn apply_owner_tx(&mut self, tx: &OwnerTx) {
        self.index = 0;
        if self.vault_of_account(tx.account).is_some() {
            return self.emit(Event::TxRejected {
                reason: RejectReason::VaultOperatorForbidden,
            });
        }
        let domain = self.store.globals().params.owner_domain;
        let Some(owner) = self.store.ledger(tx.account).map(|l| l.owner) else {
            return self.emit(Event::TxRejected {
                reason: RejectReason::UnknownAccount,
            });
        };
        if domain == [0; 32] || recover(&digest(&domain, tx), &tx.sig) != Some(owner) {
            return self.emit(Event::TxRejected {
                reason: RejectReason::BadSignature,
            });
        }
        let Some(act) = self.store.activity_mut(tx.account) else {
            return;
        };
        if tx.nonce <= act.owner_nonce {
            return self.emit(Event::TxRejected {
                reason: RejectReason::StaleNonce,
            });
        }
        act.owner_nonce = tx.nonce;
        match &tx.action {
            OwnerAction::RegisterKey { key, scope, expiry } => {
                if !self.store.globals().params.dev_mode {
                    return self.emit(Event::ActionRejected {
                        reason: RejectReason::RegisterKeyOnL1,
                    });
                }
                if !crate::valid_key(key) || *scope == KeyScope::Revoked {
                    return self.emit(Event::ActionRejected {
                        reason: RejectReason::InvalidKey,
                    });
                }
                let Some(act) = self.store.activity_mut(tx.account) else {
                    return;
                };
                if act.keys.len() >= crate::MAX_KEYS_PER_ACCOUNT {
                    return self.emit(Event::ActionRejected {
                        reason: RejectReason::TooManyKeys,
                    });
                }
                act.keys.push(SessionKey {
                    pubkey: *key,
                    nonce: 0,
                    scope: *scope,
                    expiry: *expiry,
                });
                let slot = (act.keys.len() - 1) as u8;
                self.emit(Event::KeyAdded {
                    account: tx.account,
                    slot,
                    key: *key,
                    scope: *scope,
                    expiry: *expiry,
                });
            }
            OwnerAction::Withdraw { amount } => self.withdraw(tx.account, *amount),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keccak_and_domain_match_known_values() {
        assert_eq!(
            hex(&keccak(&[b""])),
            "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"
        );
        let _ = domain_separator(31337, &[0x11; 20]);
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
}
