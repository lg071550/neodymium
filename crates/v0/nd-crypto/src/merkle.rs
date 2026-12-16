use borsh::{BorshDeserialize, BorshSerialize};
use nd_types::{Hash, domain};

use crate::hash_domain;

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct ProofStep {
    pub sibling: Hash,
    pub sibling_on_left: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MerkleProof {
    pub leaf_index: u64,
    pub steps: Vec<ProofStep>,
}

fn node(left: &Hash, right: &Hash) -> Hash {
    let mut buf = [0u8; 64];
    buf[..32].copy_from_slice(left);
    buf[32..].copy_from_slice(right);
    hash_domain(domain::MERKLE_NODE, &buf)
}

fn next_level(level: &[Hash]) -> Vec<Hash> {
    level
        .chunks(2)
        .map(|c| if c.len() == 2 { node(&c[0], &c[1]) } else { c[0] })
        .collect()
}

pub fn root(leaves: &[Hash]) -> Hash {
    if leaves.is_empty() {
        return hash_domain(domain::MERKLE_EMPTY, &[]);
    }
    let mut level = leaves.to_vec();
    while level.len() > 1 {
        level = next_level(&level);
    }
    level[0]
}

pub fn prove(leaves: &[Hash], index: usize) -> Option<MerkleProof> {
    if index >= leaves.len() {
        return None;
    }
    let mut steps = Vec::new();
    let mut level = leaves.to_vec();
    let mut i = index;
    while level.len() > 1 {
        let sibling = i ^ 1;
        if sibling < level.len() {
            steps.push(ProofStep {
                sibling: level[sibling],
                sibling_on_left: i % 2 == 1,
            });
        }
        level = next_level(&level);
        i /= 2;
    }
    Some(MerkleProof {
        leaf_index: index as u64,
        steps,
    })
}

pub fn verify(root_hash: &Hash, leaf: &Hash, proof: &MerkleProof) -> bool {
    let mut acc = *leaf;
    for s in &proof.steps {
        acc = if s.sibling_on_left {
            node(&s.sibling, &acc)
        } else {
            node(&acc, &s.sibling)
        };
    }
    &acc == root_hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves(n: usize) -> Vec<Hash> {
        (0..n)
            .map(|i| hash_domain(b"test-leaf", &(i as u64).to_le_bytes()))
            .collect()
    }

    #[test]
    fn every_leaf_proves_for_many_sizes() {
        for n in 1..40 {
            let ls = leaves(n);
            let r = root(&ls);
            for (i, l) in ls.iter().enumerate() {
                let p = prove(&ls, i).unwrap();
                assert!(verify(&r, l, &p), "n={n} i={i}");
                assert!(
                    !verify(&r, &ls[(i + 1) % n], &p) || n == 1,
                    "wrong leaf accepted n={n} i={i}"
                );
            }
        }
    }

    #[test]
    fn root_changes_when_any_leaf_changes() {
        let mut ls = leaves(9);
        let r = root(&ls);
        ls[7][0] ^= 1;
        assert_ne!(r, root(&ls));
    }
}
