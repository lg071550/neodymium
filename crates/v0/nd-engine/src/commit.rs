use nd_crypto::{event_leaf, merkle, tx_leaf};
use nd_types::*;

pub fn tx_leaves(txs: &[Tx]) -> Vec<Hash> {
    txs.iter().map(tx_leaf).collect()
}

pub fn event_leaves(events: &[EventRecord]) -> Vec<Hash> {
    events.iter().map(event_leaf).collect()
}

pub fn tx_root(txs: &[Tx]) -> Hash {
    merkle::root(&tx_leaves(txs))
}

pub fn event_root(events: &[EventRecord]) -> Hash {
    merkle::root(&event_leaves(events))
}

pub fn prove_event(events: &[EventRecord], index: usize) -> Option<merkle::MerkleProof> {
    merkle::prove(&event_leaves(events), index)
}

pub fn prove_tx(txs: &[Tx], index: usize) -> Option<merkle::MerkleProof> {
    merkle::prove(&tx_leaves(txs), index)
}
