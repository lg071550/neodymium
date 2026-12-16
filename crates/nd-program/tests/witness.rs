use nd_engine::TreeStore;
use nd_engine::testkit::*;
use nd_program::{ProgramError, ProofInput, event_root, run};
use nd_tree::Tree;
use nd_types::EventRecord;

struct Traced {
    input: ProofInput,
    pre_root: [u8; 32],
    post_root: [u8; 32],
    events: Vec<EventRecord>,
    log_hash: [u8; 32],
}

fn traced_range(seed: u64, n: usize) -> Traced {
    let mut h = Harness::<TreeStore>::new(6);
    let mut r = Rng::new(seed);
    random_flow(&mut h, &mut r, 600, 6);
    let pre_root = h.engine.store.begin_trace();
    let prev_log_hash = h.log_hash;
    let start = h.log.len();
    let events = random_flow(&mut h, &mut r, n, 6);
    let (post_root, witness) = h.engine.store.end_trace();
    let input = ProofInput {
        prev_log_hash,
        entries: h.log[start..].to_vec(),
        witness,
    };
    Traced {
        input,
        pre_root,
        post_root,
        events,
        log_hash: h.log_hash,
    }
}

#[test]
fn program_reproduces_the_traced_range_from_the_witness() {
    for seed in [3u64, 99, 0xabcdef] {
        let t = traced_range(seed, 300);
        let pv = run(&t.input).expect("valid input");
        assert_eq!(pv.prev_state_root, t.pre_root, "witness hashes to the pre-state root");
        assert_eq!(pv.state_root, t.post_root);
        assert_eq!(pv.log_hash, t.log_hash);
        assert_eq!(pv.event_root, event_root(&t.events));
        assert_eq!(pv.event_count as usize, t.events.len());
        assert_eq!(pv.last_seq, t.input.entries.last().unwrap().seq);
    }
}

#[test]
fn witness_is_a_small_fraction_of_a_large_state() {
    use nd_types::Side;
    let mut h = Harness::<TreeStore>::new(6);
    for acct in 5..=6u32 {
        for chunk in 0..3u64 {
            let mut actions = Vec::new();
            for i in 0..30u64 {
                actions.push(post(Side::Bid, 1 + chunk * 30 + i, 1));
                actions.push(post(Side::Ask, 300 + chunk * 30 + i, 1));
            }
            h.tx(acct, actions);
        }
    }
    let mut r = Rng::new(5);
    random_flow(&mut h, &mut r, 100, 4);
    h.engine.store.commit();
    let full = h.engine.store.tree.to_pruned().bytes.len();
    h.engine.store.begin_trace();
    let start = h.log.len();
    random_flow(&mut h, &mut r, 20, 4);
    let (_, witness) = h.engine.store.end_trace();
    let w = witness.bytes.len();
    println!(
        "witness {w} bytes for {} entries; full state {full} bytes",
        h.log.len() - start
    );
    assert!(w * 4 < full, "witness {w} vs full {full}");
}

#[test]
fn a_witness_missing_a_needed_node_aborts() {
    let mut t = traced_range(11, 200);
    let mut tree = Tree::from_pruned(&t.input.witness).unwrap();
    assert!(tree.stub_first_leaf());
    assert_eq!(
        tree.root_hash(),
        t.pre_root,
        "the root still matches, so only execution can catch it"
    );
    t.input.witness = tree.to_pruned();
    let input = t.input;
    let outcome = std::panic::catch_unwind(move || run(&input));
    assert!(outcome.is_err(), "execution must abort, not produce a different result");
}

#[test]
fn a_gap_in_the_entries_is_rejected() {
    let mut t = traced_range(13, 100);
    assert!(run(&t.input).is_ok());
    t.input.entries.remove(50);
    assert!(matches!(run(&t.input), Err(ProgramError::BadLog(_))));
}
