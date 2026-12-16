use nd_types::*;

pub fn kind(body: &EntryBody) -> u8 {
    match body {
        EntryBody::Tick => 0,
        EntryBody::Tx(_) => 1,
        EntryBody::Dev(_) => 2,
        EntryBody::Oracle(_) => 3,
        EntryBody::Liquidate { .. } => 4,
        EntryBody::Inbox(_) => 5,
        EntryBody::Owner(_) => 6,
    }
}

pub fn body_hash(body: &EntryBody) -> Hash {
    nd_crypto::hash_borsh(domain::ENTRY, body)
}

pub fn entry_hash(e: &IngestEntry) -> Hash {
    nd_crypto::hash_parts(
        domain::ENTRY,
        &[
            &e.seq.to_le_bytes(),
            &e.tick.to_le_bytes(),
            &[kind(&e.body)],
            &body_hash(&e.body),
        ],
    )
}

pub fn fold(prev: &Hash, entry_hash: &Hash) -> Hash {
    nd_crypto::hash_parts(domain::LOG, &[prev, entry_hash])
}

pub fn next_log_hash(prev: &Hash, e: &IngestEntry) -> Hash {
    fold(prev, &entry_hash(e))
}

pub fn verify_checkpoint(operator: &PubKey, c: &SignedCheckpoint) -> bool {
    nd_crypto::verify(operator, domain::CHECKPOINT, &nd_crypto::encode(&c.checkpoint), &c.sig)
}

pub fn verify_receipt(operator: &PubKey, entry: &IngestEntry, r: &Receipt) -> bool {
    let cp = &r.checkpoint.checkpoint;
    if r.seq != entry.seq || entry.seq + r.later.len() as u64 != cp.last_seq {
        return false;
    }
    let mut h = next_log_hash(&r.prev_log_hash, entry);
    for eh in &r.later {
        h = fold(&h, eh);
    }
    h == cp.log_hash && verify_checkpoint(operator, &r.checkpoint)
}

pub fn is_fault(operator: &PubKey, a: &SignedCheckpoint, b: &SignedCheckpoint) -> bool {
    a.checkpoint.last_seq == b.checkpoint.last_seq
        && a.checkpoint.log_hash != b.checkpoint.log_hash
        && verify_checkpoint(operator, a)
        && verify_checkpoint(operator, b)
}

pub fn event_leaf(e: &EventRecord) -> Hash {
    nd_crypto::hash_borsh(domain::EVENT_LEAF, e)
}

pub fn event_root(events: &[EventRecord]) -> Hash {
    let leaves: Vec<Hash> = events.iter().map(event_leaf).collect();
    nd_crypto::merkle::root(&leaves)
}

pub fn header_hash(h: &BlockHeader) -> Hash {
    nd_crypto::hash_borsh(domain::BLOCK_HEADER, h)
}

pub fn verify_header(operator: &PubKey, h: &SignedBlockHeader) -> bool {
    nd_crypto::verify(operator, domain::BLOCK_HEADER, &header_hash(&h.header), &h.sig)
}

pub fn genesis_log_hash(genesis: &crate::records::Genesis) -> Hash {
    nd_crypto::hash_borsh(domain::GENESIS, genesis)
}
