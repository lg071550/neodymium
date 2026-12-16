use std::collections::BTreeMap;

use nd_zk::F;
use nd_zk::smt::Smt;
use sha2::{Digest, Sha256};

use crate::model::SlotWitness;
use crate::{LOCAL_MASK, NS_SHIFT, solidity};

pub const DA_MAGIC: &[u8; 4] = b"NDDA";

pub const DA_VERSION: u8 = 0x02;
pub const STREAM_VERSION: u8 = 3;
pub const DA_HEADER_LEN: usize = 97;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaLeafRecord {
    pub ns: u8,
    pub local_index: u32,
    pub cleared: bool,
    pub value: F,

    pub pre: Vec<F>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaBatch {
    pub proof_seq: u64,
    pub inbox_from: u32,
    pub inbox_to: u32,
    pub root_prev: [u8; 32],
    pub root_next: [u8; 32],
    pub records: Vec<DaLeafRecord>,
    pub outbox: Vec<([u8; 20], u64)>,
}

pub fn collect_dirty_leaves(slots: &[SlotWitness]) -> Vec<DaLeafRecord> {
    let mut initial: BTreeMap<u64, F> = BTreeMap::new();
    let mut final_val: BTreeMap<u64, (F, Vec<F>)> = BTreeMap::new();
    for slot in slots {
        for lw in &slot.leaves {
            if lw.old == lw.new {
                continue;
            }
            initial.entry(lw.index).or_insert(lw.old);
            final_val.insert(lw.index, (lw.new, lw.pre.clone()));
        }
    }
    let mut out = Vec::new();
    for (idx, (val, pre)) in final_val {
        if initial.get(&idx) == Some(&val) {
            continue;
        }
        let ns = (idx >> NS_SHIFT) as u8;
        let local_index = (idx & LOCAL_MASK) as u32;
        let cleared = val == F::from(0u64);
        out.push(DaLeafRecord {
            ns,
            local_index,
            cleared,
            value: val,
            pre: if cleared { Vec::new() } else { pre },
        });
    }
    out.sort_by_key(|r| (r.ns, r.local_index));
    out
}

pub fn encode_batch_da(batch: &DaBatch) -> Vec<u8> {
    let mut buf = Vec::with_capacity(DA_HEADER_LEN + batch.records.len() * 38 + batch.outbox.len() * 28);
    buf.extend_from_slice(DA_MAGIC);
    buf.push(DA_VERSION);
    buf.extend_from_slice(&batch.proof_seq.to_le_bytes());
    buf.extend_from_slice(&batch.inbox_from.to_le_bytes());
    buf.extend_from_slice(&batch.inbox_to.to_le_bytes());
    buf.extend_from_slice(&(batch.records.len() as u32).to_le_bytes());
    buf.extend_from_slice(&(batch.outbox.len() as u16).to_le_bytes());
    buf.extend_from_slice(&batch.root_prev);
    buf.extend_from_slice(&batch.root_next);
    buf.extend_from_slice(&[0u8; 6]);
    debug_assert_eq!(buf.len(), DA_HEADER_LEN);

    for r in &batch.records {
        buf.push(r.ns);
        buf.extend_from_slice(&r.local_index.to_le_bytes());
        let has_pre = !r.cleared && !r.pre.is_empty();
        buf.push(r.cleared as u8 | (has_pre as u8) << 1);
        if !r.cleared {
            buf.extend_from_slice(&solidity::fr_bytes(&r.value));
        }
        if has_pre {
            buf.push(r.pre.len() as u8);
            for x in &r.pre {
                buf.extend_from_slice(&solidity::fr_bytes(x));
            }
        }
    }
    for &(owner, amount) in &batch.outbox {
        buf.extend_from_slice(&owner);
        buf.extend_from_slice(&amount.to_le_bytes());
    }
    buf
}

pub fn encode_stream_da(batch: &DaBatch, wire: &[u8]) -> Vec<u8> {
    let mut payload = encode_batch_da(batch);
    payload[4] = STREAM_VERSION;
    let mut buf = Vec::with_capacity(payload.len() + 4 + wire.len());
    buf.extend_from_slice(&payload[..DA_HEADER_LEN]);
    buf.extend_from_slice(&u32::try_from(wire.len()).expect("wire length").to_le_bytes());
    buf.extend_from_slice(wire);
    buf.extend_from_slice(&payload[DA_HEADER_LEN..]);
    buf
}

pub fn stream_wire(payload: &[u8]) -> Result<&[u8], String> {
    if payload.get(4) != Some(&STREAM_VERSION) || payload.len() < 101 {
        return Err("missing stream witness".into());
    }
    let length = u32::from_le_bytes(payload[97..101].try_into().unwrap()) as usize;
    let wire = payload
        .get(101..101usize.saturating_add(length))
        .ok_or("short stream witness")?;
    if wire.len() < 3 || wire[0] == 0 || wire[0] as usize > crate::stream::LOCAL.slots {
        return Err("invalid stream witness".into());
    }
    let dictionary = u16::from_be_bytes([wire[1], wire[2]]) as usize;
    let registers = 3 + dictionary * 32;
    let ops = registers + 36 * 32;
    if wire.len() < ops + wire[0] as usize {
        return Err("truncated stream dictionary, registers or operations".into());
    }
    let max = solidity::fr_bytes(&(-F::from(1u64)));
    if wire[registers..ops].as_chunks::<32>().0.iter().any(|x| *x > max) {
        return Err("non-canonical stream register".into());
    }
    Ok(wire)
}

pub fn decode_batch_da(payload: &[u8]) -> Result<DaBatch, String> {
    if payload.len() < DA_HEADER_LEN {
        return Err("payload shorter than 97-byte NDDA header".into());
    }
    if &payload[0..4] != DA_MAGIC {
        return Err("bad NDDA magic".into());
    }
    let stream = payload[4] == STREAM_VERSION;
    if !stream && payload[4] != DA_VERSION {
        return Err(format!("unsupported NDDA version {}", payload[4]));
    }
    let proof_seq = u64::from_le_bytes(payload[5..13].try_into().unwrap());
    let inbox_from = u32::from_le_bytes(payload[13..17].try_into().unwrap());
    let inbox_to = u32::from_le_bytes(payload[17..21].try_into().unwrap());
    let n_records = u32::from_le_bytes(payload[21..25].try_into().unwrap()) as usize;
    let n_outbox = u16::from_le_bytes(payload[25..27].try_into().unwrap()) as usize;
    let root_prev: [u8; 32] = payload[27..59].try_into().unwrap();
    let root_next: [u8; 32] = payload[59..91].try_into().unwrap();

    if payload[91..DA_HEADER_LEN] != [0; 6] {
        return Err("nonzero reserved DA header bytes".into());
    }
    let mut pos = if stream {
        101 + stream_wire(payload)?.len()
    } else {
        DA_HEADER_LEN
    };
    let remaining = (payload.len() - pos)
        .checked_sub(n_outbox * 28)
        .ok_or("truncated DA outbox")?;
    if n_records > remaining / 6 {
        return Err("truncated DA record list".into());
    }

    let read_field = |raw: &[u8]| -> Result<F, String> {
        let v = bytes_to_f(raw);
        if stream && solidity::fr_bytes(&v) != raw {
            return Err("non-canonical field in stream DA".into());
        }
        Ok(v)
    };
    if stream {
        read_field(&root_prev)?;
        read_field(&root_next)?;
    }
    let mut previous = None;
    let mut records = Vec::with_capacity(n_records);
    for _ in 0..n_records {
        if pos + 6 > payload.len() {
            return Err("truncated DA leaf header".into());
        }
        let ns = payload[pos];
        let local_index = u32::from_le_bytes(payload[pos + 1..pos + 5].try_into().unwrap());
        if u64::from(local_index) > LOCAL_MASK || u64::from(ns) >= 1 << (crate::DEPTH - NS_SHIFT as usize) {
            return Err("DA leaf outside settlement tree".into());
        }
        let flags = payload[pos + 5];
        pos += 6;
        let cleared = (flags & 1) != 0;
        let has_pre = (flags & 2) != 0;
        if flags & !3 != 0 || (cleared && has_pre) {
            return Err("bad DA leaf flags".into());
        }
        let value = if cleared {
            F::from(0u64)
        } else {
            if pos + 32 > payload.len() {
                return Err("truncated DA leaf value".into());
            }
            let v = read_field(&payload[pos..pos + 32])?;
            pos += 32;
            v
        };
        let mut pre = Vec::new();
        if has_pre {
            let n = *payload.get(pos).ok_or("truncated DA preimage length")? as usize;
            pos += 1;
            if n == 0 || pos + 32 * n > payload.len() {
                return Err("truncated DA preimage".into());
            }
            for _ in 0..n {
                pre.push(read_field(&payload[pos..pos + 32])?);
                pos += 32;
            }
            let h = if stream && u64::from(ns) == crate::NS_MARKET {
                crate::stream::digest(&pre)
            } else {
                nd_zk::poseidon::hash(&pre)
            };
            if h != value {
                return Err("DA preimage does not hash to its leaf".into());
            }
        }
        if stream {
            let expected = match u64::from(ns) {
                _ if cleared => 0,
                crate::NS_ACCOUNT => 3,
                crate::NS_MARKET => 6,
                6 | 7 => 1,
                _ => 0,
            };
            if pre.len() != expected || cleared != (value == F::from(0u64)) {
                return Err("invalid stream DA preimage or empty leaf".into());
            }
            if previous.is_some_and(|last| last >= (ns, local_index)) {
                return Err("unordered or duplicate stream DA keys".into());
            }
            previous = Some((ns, local_index));
        }
        records.push(DaLeafRecord {
            ns,
            local_index,
            cleared,
            value,
            pre,
        });
    }
    let mut outbox = Vec::with_capacity(n_outbox);
    for _ in 0..n_outbox {
        if pos + 28 > payload.len() {
            return Err("truncated DA outbox entry".into());
        }
        let owner: [u8; 20] = payload[pos..pos + 20].try_into().unwrap();
        let amount = u64::from_le_bytes(payload[pos + 20..pos + 28].try_into().unwrap());
        pos += 28;
        outbox.push((owner, amount));
    }
    if pos != payload.len() {
        return Err("trailing bytes in DA payload".into());
    }
    Ok(DaBatch {
        proof_seq,
        inbox_from,
        inbox_to,
        root_prev,
        root_next,
        records,
        outbox,
    })
}

pub fn da_hash(payload: &[u8]) -> [u8; 32] {
    Sha256::digest(payload).into()
}

pub fn apply_da_to_tree(tree: &mut Smt, payload: &[u8]) -> Result<F, String> {
    let batch = decode_batch_da(payload)?;
    if solidity::fr_bytes(&tree.root()) != batch.root_prev {
        return Err("DA root_prev mismatch".into());
    }
    if tree.levels != crate::LEVELS {
        return Err("incorrect settlement tree depth".into());
    }

    let mut undo = Vec::with_capacity(batch.records.len());
    for r in &batch.records {
        let idx = crate::index(r.ns.into(), r.local_index.into());
        undo.push((idx, tree.get(idx)));
        tree.update(idx, r.value);
    }
    let new_root = tree.root();
    if solidity::fr_bytes(&new_root) != batch.root_next {
        for (idx, prev) in undo.into_iter().rev() {
            tree.update(idx, prev);
        }
        return Err("DA root_next mismatch after applying state diff".into());
    }
    Ok(new_root)
}

fn bytes_to_f(be: &[u8]) -> F {
    let mut x = F::from(0u64);
    for &b in be {
        x = x * F::from(256u64) + F::from(b as u64);
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LEVELS;
    use nd_engine::MemStore;
    use nd_engine::testkit::*;
    use nd_types::*;

    #[test]
    fn independent_indexer_reconstructs_settlement_root_from_l1_da_alone() {
        let mut h = Harness::<MemStore>::new(3);
        h.oracle_update(1, &[(MARKET, 100)]);
        h.tx(1, vec![post(Side::Ask, 100, 10)]);
        h.tx(2, vec![ioc(Side::Bid, 100, 10)]);
        h.tx(1, vec![post(Side::Bid, 95, 5)]);
        h.tx(3, vec![ioc(Side::Ask, 95, 5)]);

        let mut s = crate::model::Settlement::genesis(&h.genesis);
        let mut indexer_tree = s.tree.clone();
        let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
        let mut batch_seq = 0u64;
        for entry in &h.log {
            let prev = s.root();
            let mut ev = Vec::new();
            replay.apply(entry, &mut ev).unwrap();
            let ops = s.ingest(entry, &ev);
            if ops.is_empty() {
                continue;
            }
            batch_seq += 1;
            let next = s.root();
            let dirty = collect_dirty_leaves(&ops);
            let da = DaBatch {
                proof_seq: batch_seq,
                inbox_from: 0,
                inbox_to: 0,
                root_prev: solidity::fr_bytes(&prev),
                root_next: solidity::fr_bytes(&next),
                records: dirty,
                outbox: crate::l1::withdrawals(&ops),
            };
            assert!(
                da.records
                    .iter()
                    .filter(|r| r.ns as u64 == crate::NS_ACCOUNT && !r.cleared)
                    .all(|r| r.pre.len() == crate::ACC_FIELDS),
                "every changed account leaf carries its preimage"
            );
            let payload = encode_batch_da(&da);
            assert_eq!(decode_batch_da(&payload).expect("decodes"), da);
            if !da.records.is_empty() {
                let mut wrong = da.clone();
                wrong.root_next[0] ^= 1;
                assert!(apply_da_to_tree(&mut indexer_tree, &encode_batch_da(&wrong)).is_err());
                assert_eq!(indexer_tree.root(), prev, "failed reconstruction must be atomic");
                let mut outside = da.clone();
                outside.records.last_mut().unwrap().local_index = LOCAL_MASK as u32 + 1;
                assert!(apply_da_to_tree(&mut indexer_tree, &encode_batch_da(&outside)).is_err());
                assert_eq!(indexer_tree.root(), prev);
            }
            let rebuilt = apply_da_to_tree(&mut indexer_tree, &payload).expect("rebuilds exact root");
            assert_eq!(rebuilt, next);
            let mut bad = payload.clone();
            let last = bad.len() - 1;
            bad[last] ^= 1;
            assert_ne!(da_hash(&bad), da_hash(&payload));
        }
        assert_eq!(indexer_tree.root(), s.root());
        assert_eq!(LEVELS, 11);
    }
}
