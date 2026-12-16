use borsh::BorshSerialize;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use nd_types::*;
use sha2::{Digest, Sha256};

pub mod merkle;

pub fn hash_domain(domain: &[u8], data: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update((domain.len() as u32).to_le_bytes());
    h.update(domain);
    h.update(data);
    h.finalize().into()
}

pub fn hash_borsh<T: BorshSerialize>(domain: &[u8], value: &T) -> Hash {
    hash_domain(domain, &encode(value))
}

pub fn encode<T: BorshSerialize>(value: &T) -> Vec<u8> {
    borsh::to_vec(value).expect("borsh serialization into a Vec cannot fail")
}

pub struct Keypair {
    sk: SigningKey,
}

impl Keypair {
    pub fn from_seed(seed: &[u8]) -> Self {
        Self {
            sk: SigningKey::from_bytes(&hash_domain(domain::DEV_KEY_SEED, seed)),
        }
    }

    pub fn from_secret(secret: [u8; 32]) -> Self {
        Self {
            sk: SigningKey::from_bytes(&secret),
        }
    }

    pub fn pubkey(&self) -> PubKey {
        self.sk.verifying_key().to_bytes()
    }

    pub fn sign(&self, domain: &[u8], msg: &[u8]) -> Sig {
        self.sk.sign(&hash_domain(domain, msg)).to_bytes()
    }
}

pub fn verify(pubkey: &PubKey, domain: &[u8], msg: &[u8], sig: &Sig) -> bool {
    let Ok(vk) = VerifyingKey::from_bytes(pubkey) else {
        return false;
    };
    vk.verify_strict(&hash_domain(domain, msg), &Signature::from_bytes(sig))
        .is_ok()
}

pub fn sign_user_tx(signer: &Keypair, body: UserTxBody, gateway: Option<&Keypair>) -> UserTx {
    let bytes = encode(&body);
    let signature = signer.sign(domain::USER_TX, &bytes);
    let retail_attestation = gateway.map(|g| RetailAttestation {
        gateway: g.pubkey(),
        signature: g.sign(domain::RETAIL_ATTESTATION, &bytes),
    });
    UserTx {
        body,
        signature,
        retail_attestation,
    }
}

pub fn sign_system_tx(operator: &Keypair, body: SystemTxBody) -> SystemTx {
    let signature = operator.sign(domain::SYSTEM_TX, &encode(&body));
    SystemTx { body, signature }
}

pub fn header_hash(header: &BatchHeader) -> Hash {
    hash_borsh(domain::BATCH_HEADER, header)
}

pub fn sign_header(operator: &Keypair, header: BatchHeader) -> SignedBatchHeader {
    let operator_signature = operator.sign(domain::BATCH_HEADER, &header_hash(&header));
    SignedBatchHeader {
        header,
        operator_signature,
    }
}

pub fn verify_header(operator: &PubKey, signed: &SignedBatchHeader) -> bool {
    verify(
        operator,
        domain::BATCH_HEADER,
        &header_hash(&signed.header),
        &signed.operator_signature,
    )
}

pub fn tx_leaf(tx: &Tx) -> Hash {
    hash_borsh(domain::TX_LEAF, tx)
}

pub fn event_leaf(event: &EventRecord) -> Hash {
    hash_borsh(domain::EVENT_LEAF, event)
}

pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 0xf) as usize] as char);
    }
    s
}

pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_are_domain_separated() {
        let k = Keypair::from_seed(b"alice");
        let sig = k.sign(domain::USER_TX, b"payload");
        assert!(verify(&k.pubkey(), domain::USER_TX, b"payload", &sig));
        assert!(!verify(&k.pubkey(), domain::SYSTEM_TX, b"payload", &sig));
        assert!(!verify(&k.pubkey(), domain::USER_TX, b"payloaD", &sig));
    }

    #[test]
    fn hex_round_trip() {
        let bytes = [0u8, 1, 0xab, 0xff];
        assert_eq!(from_hex(&to_hex(&bytes)).unwrap(), bytes);
        assert!(from_hex("abc").is_none());
    }
}
