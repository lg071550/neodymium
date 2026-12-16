use std::time::{Duration, Instant};

use nd_crypto::{Keypair, header_hash, sign_header};
use nd_engine::{BatchError, State, apply_batch, commit};
use nd_types::*;

pub struct Sequencer {
    state: State,
    operator: Keypair,
    height: u64,
    prev_header_hash: Hash,
    state_root: Hash,
    pending: Vec<Tx>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SealTimings {
    pub execute: Duration,
    pub commit: Duration,
}

impl Sequencer {
    pub fn new(operator: Keypair) -> Self {
        let state = State::new(operator.pubkey());
        let state_root = state.root();
        Self {
            state,
            operator,
            height: 0,
            prev_header_hash: [0; 32],
            state_root,
            pending: Vec::new(),
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn operator_pubkey(&self) -> PubKey {
        self.operator.pubkey()
    }

    pub fn submit(&mut self, tx: Tx) {
        self.pending.push(tx);
    }

    pub fn seal(&mut self, timestamp: Timestamp) -> Result<(BatchRecord, SealTimings), BatchError> {
        let txs = std::mem::take(&mut self.pending);
        let prev_state_root = self.state_root;

        let t0 = Instant::now();
        let events = apply_batch(&mut self.state, timestamp, &txs)?;
        let execute = t0.elapsed();

        let t1 = Instant::now();
        let state_root = self.state.root();
        let header = BatchHeader {
            version: 1,
            height: self.height,
            timestamp,
            prev_header_hash: self.prev_header_hash,
            prev_state_root,
            state_root,
            tx_root: commit::tx_root(&txs),
            event_root: commit::event_root(&events),
            tx_count: txs.len() as u32,
            event_count: events.len() as u32,
        };
        self.prev_header_hash = header_hash(&header);
        self.state_root = state_root;
        self.height += 1;
        let signed = sign_header(&self.operator, header);
        let commit = t1.elapsed();

        Ok((
            BatchRecord {
                header: signed,
                txs,
                events,
            },
            SealTimings { execute, commit },
        ))
    }
}
