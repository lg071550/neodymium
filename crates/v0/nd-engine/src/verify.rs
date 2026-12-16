use nd_crypto::{header_hash, verify_header};
use nd_types::*;

use crate::{apply_batch, commit, state::State};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    BadOperatorSignature { height: u64 },
    UnexpectedHeight { expected: u64, got: u64 },
    BrokenHeaderChain { height: u64 },
    PrevStateRootMismatch { height: u64 },
    TxCountMismatch { height: u64 },
    TxRootMismatch { height: u64 },
    Execution { height: u64, error: crate::BatchError },
    EventsMismatch { height: u64, first_diff: usize },
    EventRootMismatch { height: u64 },
    StateRootMismatch { height: u64 },
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for VerifyError {}

pub struct Replayer {
    pub state: State,
    pub operator: PubKey,
    pub next_height: u64,
    pub prev_header_hash: Hash,
    pub state_root: Hash,
}

impl Replayer {
    pub fn new(operator: PubKey) -> Self {
        let state = State::new(operator);
        let state_root = state.root();
        Self {
            state,
            operator,
            next_height: 0,
            prev_header_hash: [0; 32],
            state_root,
        }
    }

    pub fn apply(&mut self, rec: &BatchRecord) -> Result<(), VerifyError> {
        let h = &rec.header.header;
        let height = h.height;
        if !verify_header(&self.operator, &rec.header) {
            return Err(VerifyError::BadOperatorSignature { height });
        }
        if height != self.next_height {
            return Err(VerifyError::UnexpectedHeight {
                expected: self.next_height,
                got: height,
            });
        }
        if h.prev_header_hash != self.prev_header_hash {
            return Err(VerifyError::BrokenHeaderChain { height });
        }
        if h.prev_state_root != self.state_root {
            return Err(VerifyError::PrevStateRootMismatch { height });
        }
        if h.tx_count as usize != rec.txs.len() {
            return Err(VerifyError::TxCountMismatch { height });
        }
        if commit::tx_root(&rec.txs) != h.tx_root {
            return Err(VerifyError::TxRootMismatch { height });
        }
        let events = apply_batch(&mut self.state, h.timestamp, &rec.txs)
            .map_err(|error| VerifyError::Execution { height, error })?;
        if events != rec.events {
            let first_diff = events.iter().zip(&rec.events).take_while(|(a, b)| a == b).count();
            return Err(VerifyError::EventsMismatch { height, first_diff });
        }
        if h.event_count as usize != events.len() || commit::event_root(&events) != h.event_root {
            return Err(VerifyError::EventRootMismatch { height });
        }
        let root = self.state.root();
        if root != h.state_root {
            return Err(VerifyError::StateRootMismatch { height });
        }
        self.state_root = root;
        self.prev_header_hash = header_hash(h);
        self.next_height += 1;
        Ok(())
    }
}
