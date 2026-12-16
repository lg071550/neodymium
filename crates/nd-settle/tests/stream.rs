use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem};
use nd_engine::{Engine, MemStore, VerifyAll, testkit::*};
use nd_settle::{
    da,
    model::{ExitView, Kind, Settlement, SlotWitness},
    prove::Batcher,
    solidity::fr_bytes,
    stream::{self, Shape, Trace, wire::Batch},
};
use nd_types::Side;
use nd_zk::F;

fn fixture() -> (Settlement, Vec<SlotWitness>) {
    let mut h = Harness::<MemStore>::new(3);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(1, vec![post(Side::Ask, 100, 10), post(Side::Ask, 101, 5)]);
    h.tx(2, vec![ioc(Side::Bid, 100, 7)]);
    h.tx(3, vec![ioc(Side::Bid, 101, 6)]);
    let mut s = Settlement::stream_genesis(&h.genesis);
    let initial = Settlement::stream_genesis(&h.genesis);
    assert_ne!(initial.root(), Settlement::genesis(&h.genesis).root());
    let mut engine = Engine::<MemStore, VerifyAll>::genesis(&h.genesis, VerifyAll);
    let mut slots = vec![];
    for e in &h.log {
        let mut events = vec![];
        engine.apply(e, &mut events).unwrap();
        slots.extend(s.ingest(e, &events));
    }
    assert!(slots.iter().any(|w| w.kind == Kind::FillBook));
    assert!(slots.iter().any(|w| w.kind == Kind::TakerEnd));
    (initial, slots)
}
fn satisfied(trace: Trace) -> bool {
    let cs = ConstraintSystem::<F>::new_ref();
    trace.generate_constraints(cs.clone()).unwrap();
    cs.is_satisfied().unwrap()
}

#[test]
fn disconnected_openings_and_failed_actions_cannot_enter_a_batch() {
    let (mut s, slots) = fixture();
    let action = slots.iter().find(|w| w.auth).unwrap();
    let mut invalid = action.clone();
    invalid.regs_after.tx_h += F::from(1u64);
    let mut trace = Trace::empty(stream::LOCAL);
    for _ in 0..stream::LOCAL.slots {
        assert!(trace.push(&invalid).is_err());
    }
    assert_eq!(trace.counts(), (0, 0));
    trace.push(action).unwrap();
    assert_eq!(trace.counts().0, 1);

    let mut batcher = Batcher::new(stream::LOCAL.slots, &s).dev(true);
    batcher.push(slots);
    let mut c = batcher.next_full().or_else(|| batcher.flush(&mut s)).unwrap();
    assert!(stream::wire::encode_batch(&c).is_ok());
    c.root_in += F::from(1u64);
    assert!(stream::wire::encode_batch(&c).is_err());
    c.slots[1].leaves[1].path[0][0] += F::from(1u64);
    assert!(stream::wire::encode(&c.slots).is_err());
    assert!(Batch::from_slots(c.slots).is_err());
}

#[test]
fn assignments_and_private_rows_match_the_constraint_system() {
    let (_, slots) = fixture();
    let w = slots.iter().find(|w| w.auth).unwrap();
    let shape = Shape {
        signatures: 1,
        actions: 3,
        balances: 1,
        slots: 2,
    };
    let single = |w: &SlotWitness| {
        let mut t = Trace::empty(shape);
        t.push(w).unwrap();
        t
    };
    let t = single(w);
    let z = t.clone().assignment().unwrap();
    let cs = ConstraintSystem::<F>::new_ref();
    t.generate_constraints(cs.clone()).unwrap();
    assert!(cs.is_satisfied().unwrap());
    let mem = cs.borrow().unwrap();
    assert_eq!(&z[..=shape.inputs()], mem.instance_assignment().unwrap());
    assert_eq!(&z[shape.inputs() + 1..], mem.witness_assignment().unwrap());
    let mut unsigned = w.clone();
    unsigned.sig = nd_zk::eddsa::SecretKey::from_seed(b"unrelated signer").sign(w.msg);
    assert!(!satisfied(single(&unsigned)));
    let mut invalid = w.clone();
    invalid.n_actions = 129;
    assert!(Trace::empty(shape).push(&invalid).is_err());
    let mut modified = w.clone();
    modified.regs_after.ops += F::from(1u64);
    assert!(!satisfied(single(&modified)));
    let mut invalid = slots.iter().find(|w| w.kind == Kind::FillBook).unwrap().clone();
    assert!(satisfied(single(&invalid)));
    invalid.leaves[2].new += F::from(1u64);
    assert!(!satisfied(single(&invalid)));
    let mut invalid = slots.iter().find(|w| w.kind == Kind::TakerEnd).unwrap().clone();
    assert!(satisfied(single(&invalid)));
    invalid.leaves[0].new += F::from(1u64);
    assert!(!satisfied(single(&invalid)));
}

#[test]
fn stream_is_contiguous_and_can_be_rebuilt_from_data_availability() {
    let (mut s, slots) = fixture();
    let mut tree = s.tree.clone();
    let mut indexer = ExitView::new(&s, 1);
    let mut batcher = Batcher::new(stream::LOCAL.slots, &s).dev(true);
    let total = slots.len();
    let last = slots.last().unwrap().regs_after;
    let mut seen = 0;
    let mut n = 0;
    batcher.push(slots);
    while let Some(c) = batcher.next_full().or_else(|| batcher.flush(&mut s)) {
        assert!(!c.quote);
        assert!(c.slots.iter().all(|w| w.kind != Kind::Noop));
        assert_eq!(tree.root(), c.root_in);
        let b = Batch::from_slots(c.slots).unwrap();
        assert_eq!((b.root_in, b.root_out), (c.root_in, c.root_out));
        assert!(b.trace(stream::LOCAL).is_ok());
        let wire = b.encode().unwrap();
        n += 1;
        let batch = da::DaBatch {
            proof_seq: n,
            inbox_from: 0,
            inbox_to: 0,
            root_prev: fr_bytes(&b.root_in),
            root_next: fr_bytes(&b.root_out),
            records: da::collect_dirty_leaves(&b.slots),
            outbox: vec![],
        };
        let payload = da::encode_stream_da(&batch, &wire);
        assert_eq!(da::stream_wire(&payload).unwrap(), wire);
        assert_eq!(da::decode_batch_da(&payload).unwrap(), batch);
        let mut bad = payload.clone();
        bad[102..104].copy_from_slice(&u16::MAX.to_be_bytes());
        assert!(da::stream_wire(&bad).is_err());
        let regs = 104 + 32 * u16::from_be_bytes([wire[1], wire[2]]) as usize;
        let mut bad = payload.clone();
        bad[regs..regs + 32].fill(0xff);
        assert!(da::stream_wire(&bad).is_err());
        let no_ops = &wire[..regs + 36 * 32 - 101];
        assert!(da::stream_wire(&da::encode_stream_da(&batch, no_ops)).is_err());
        let mut alias = payload.clone();
        let modulus = fr_bytes(&(-F::from(1u64)));
        let mut carry = 1u16;
        for (byte, m) in alias[27..59].iter_mut().zip(modulus).rev() {
            carry += u16::from(*byte) + u16::from(m);
            *byte = carry as u8;
            carry >>= 8;
        }
        assert!(da::decode_batch_da(&alias).is_err());
        let mut duplicate = batch.clone();
        duplicate.records.push(batch.records[0].clone());
        assert!(da::decode_batch_da(&da::encode_stream_da(&duplicate, &wire)).is_err());
        let mut bad = payload.clone();
        bad[97..101].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(da::apply_da_to_tree(&mut tree, &bad).is_err());
        assert_eq!(tree.root(), b.root_in);
        let mut bad = payload.clone();
        bad[83] ^= 1;
        assert!(da::apply_da_to_tree(&mut tree, &bad).is_err());
        assert_eq!(tree.root(), b.root_in);
        assert_eq!(da::apply_da_to_tree(&mut tree, &payload).unwrap(), b.root_out);
        for w in &b.slots {
            indexer.apply(w);
            assert_eq!(indexer.root(), stream::path_root(w.leaves.last().unwrap(), true));
        }
        seen += b.slots.len();
    }
    assert_eq!(total, seen);
    assert_ne!(last.ops, s.regs.ops);
    let (account, path, positions) = indexer.proof().unwrap();
    assert_eq!(
        nd_zk::smt::root_from_path_with(account.hash(), nd_settle::account_index(1), &path, stream::branch),
        tree.root()
    );
    assert!(!positions.is_empty());
    for (m, size, pp, mk, mp) in positions {
        assert_eq!(
            nd_zk::smt::root_from_path_with(
                nd_settle::position_hash(size),
                nd_settle::position_index(1, m),
                &pp,
                stream::branch
            ),
            tree.root()
        );
        let h = stream::digest(&mk.fields(indexer.ladder_hash(m).unwrap()));
        assert_eq!(
            nd_zk::smt::root_from_path_with(h, nd_settle::market_index(m), &mp, stream::branch),
            tree.root()
        );
    }
}

#[test]
fn signature_and_gas_capacity_bound_each_cut() {
    let (_, slots) = fixture();
    for (kind, expected) in [(Kind::RegKey, 7), (Kind::FillBook, 10), (Kind::Action, 8)] {
        let w = slots
            .iter()
            .find(|w| w.kind == kind && (kind != Kind::Action || w.auth))
            .unwrap();
        assert_eq!(
            stream::Budget::prefix(std::iter::repeat_n(w, 40), stream::LOCAL, false),
            Some(expected)
        );
    }
}

#[test]
fn local_statement_fits_the_gpu_domain() {
    use ark_relations::gr1cs::SynthesisMode;
    let cs = ConstraintSystem::<F>::new_ref();
    cs.set_mode(SynthesisMode::Setup);
    Trace::empty(stream::LOCAL).generate_constraints(cs.clone()).unwrap();
    assert_eq!(stream::LOCAL.inputs() + 1, cs.num_instance_variables());
    assert_eq!(
        (cs.num_constraints() + cs.num_instance_variables()).next_power_of_two(),
        131072
    );
}
