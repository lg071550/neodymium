use borsh::{BorshDeserialize, BorshSerialize};
use nd_engine::{Engine, TreeStore, VerifyAll, log};
use nd_tree::PrunedTree;
use nd_types::*;

#[derive(Clone, Debug, BorshSerialize, BorshDeserialize)]
pub struct ProofInput {
    pub prev_log_hash: Hash,
    pub entries: Vec<IngestEntry>,
    pub witness: PrunedTree,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PublicValues {
    pub prev_state_root: Hash,
    pub state_root: Hash,
    pub prev_log_hash: Hash,
    pub log_hash: Hash,
    pub last_seq: Seq,
    pub last_tick: Tick,
    pub event_root: Hash,
    pub event_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgramError {
    BadWitness(&'static str),
    BadLog(String),
}

pub use nd_engine::log::event_root;

pub fn run(input: &ProofInput) -> Result<PublicValues, ProgramError> {
    let mut store = TreeStore::from_witness(&input.witness).map_err(ProgramError::BadWitness)?;
    let prev_state_root = store.tree.root_hash();
    let mut engine = Engine::resume(store, VerifyAll);
    let mut log_hash = input.prev_log_hash;
    let mut events = Vec::new();
    for e in &input.entries {
        log_hash = log::next_log_hash(&log_hash, e);
        engine
            .apply(e, &mut events)
            .map_err(|f| ProgramError::BadLog(f.to_string()))?;
    }
    let mut store = engine.into_store();
    let state_root = store.commit();
    let (last_seq, last_tick) = {
        use nd_engine::store::Store;
        let g = store.globals();
        (g.last_seq, g.last_tick)
    };
    Ok(PublicValues {
        prev_state_root,
        state_root,
        prev_log_hash: input.prev_log_hash,
        log_hash,
        last_seq,
        last_tick,
        event_root: event_root(&events),
        event_count: events.len() as u32,
    })
}
