use borsh::BorshSerialize;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

pub mod merkle;

pub type Hash = [u8; 32];
pub type PubKey = [u8; 32];
pub type Sig = [u8; 64];

pub mod domain {
    pub const MERKLE_NODE: &[u8] = b"nd/merkle-node";
    pub const MERKLE_EMPTY: &[u8] = b"nd/merkle-empty";
    pub const DEV_KEY_SEED: &[u8] = b"nd/dev-key-seed";
}

pub fn hash_domain(domain: &[u8], data: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update((domain.len() as u32).to_le_bytes());
    h.update(domain);
    h.update(data);
    h.finalize().into()
}

pub fn hash_parts(domain: &[u8], parts: &[&[u8]]) -> Hash {
    let mut h = Sha256::new();
    h.update((domain.len() as u32).to_le_bytes());
    h.update(domain);
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

pub fn encode<T: BorshSerialize>(value: &T) -> Vec<u8> {
    borsh::to_vec(value).expect("borsh serialization into a Vec cannot fail")
}

pub fn hash_borsh<T: BorshSerialize>(domain: &[u8], value: &T) -> Hash {
    hash_domain(domain, &encode(value))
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
        let sig = k.sign(b"a", b"payload");
        assert!(verify(&k.pubkey(), b"a", b"payload", &sig));
        assert!(!verify(&k.pubkey(), b"b", b"payload", &sig));
        assert!(!verify(&k.pubkey(), b"a", b"payloaD", &sig));
    }

    #[test]
    fn hash_parts_matches_hash_domain() {
        assert_eq!(hash_parts(b"d", &[b"ab", b"cd"]), hash_domain(b"d", b"abcd"));
    }

    #[test]
    fn hex_round_trip() {
        let bytes = [0u8, 1, 0xab, 0xff];
        assert_eq!(from_hex(&to_hex(&bytes)).unwrap(), bytes);
        assert!(from_hex("abc").is_none());
    }
}
