use nd_crypto::Keypair;
use nd_engine::records::{Genesis, MarketConfig, Params};
use nd_engine::testkit::SecretKey;
use nd_engine::testkit::*;
use nd_engine::{MemStore, log};
use nd_replica::*;
use nd_types::*;

fn harness_genesis() -> Genesis {
    Genesis {
        params: Params::default(),
        markets: vec![MarketConfig::new(MARKET, "TEST-PERP")],
        frontend_keys: vec![SecretKey::from_seed(b"frontend").pubkey()],
        pool_owner: [0; 20],
        pool_key: SecretKey::from_seed(b"acct-0").pubkey(),
        pool_seed: 0,
        oracle_key: [0; 32],
        rules: nd_engine::records::RULES_CURRENT,
    }
}

fn traded_log(seed: u64, n: usize) -> Harness<MemStore> {
    let mut h = Harness::<MemStore>::new(5);
    random_flow(&mut h, &mut Rng::new(seed), n, 5);
    h
}

fn replay(entries: &[IngestEntry]) -> (Replica, Vec<Block>) {
    let mut r = Replica::new(&harness_genesis());
    let blocks = entries.iter().filter_map(|e| r.apply(e).unwrap()).collect();
    (r, blocks)
}

#[test]
fn blocks_close_on_100_tick_boundaries_and_chain() {
    let h = traded_log(1, 1_500);
    let (_, blocks) = replay(&h.log);
    assert!(blocks.len() > 20);
    let mut prev = [0u8; 32];
    let mut next_seq = 1;
    for b in &blocks {
        let hd = &b.header;
        assert_eq!(hd.prev_header, prev);
        assert_eq!(hd.first_seq, next_seq, "blocks are contiguous");
        assert_eq!(height_of(hd.last_tick), hd.height);
        assert_eq!(hd.event_root, log::event_root(&b.events));
        let first = &h.log[(hd.first_seq - 1) as usize];
        assert_eq!(height_of(first.tick), hd.height);
        assert_eq!(hd.log_hash, {
            let mut lh = log::genesis_log_hash(&harness_genesis());
            for e in &h.log[..hd.last_seq as usize] {
                lh = log::next_log_hash(&lh, e);
            }
            lh
        });
        prev = log::header_hash(hd);
        next_seq = hd.last_seq + 1;
    }
}

#[test]
fn every_block_state_root_matches_a_from_scratch_rebuild() {
    let h = traded_log(2, 1_000);
    let (_, blocks) = replay(&h.log);
    let mut plain =
        nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&harness_genesis(), nd_engine::VerifyAll);
    let mut sink = Vec::new();
    let mut applied = 0usize;
    for b in &blocks {
        while (applied as u64) < b.header.last_seq {
            plain.apply(&h.log[applied], &mut sink).unwrap();
            applied += 1;
        }
        assert_eq!(
            plain.store.state_root(),
            b.header.state_root,
            "block {}",
            b.header.height
        );
    }
}

#[test]
fn fills_have_inclusion_proofs_against_the_block_header() {
    let h = traded_log(3, 800);
    let (_, blocks) = replay(&h.log);
    let mut proved = 0;
    for b in &blocks {
        for (i, e) in b.events.iter().enumerate() {
            if matches!(e.event, Event::Fill { .. }) {
                let p = b.prove_event(i).unwrap();
                assert!(nd_crypto::merkle::verify(&b.header.event_root, &log::event_leaf(e), &p));
                proved += 1;
            }
        }
    }
    assert!(proved > 50);
}

#[test]
fn a_snapshot_resumes_to_identical_headers() {
    let h = traded_log(4, 1_200);
    let (_, all) = replay(&h.log);
    let cut = h.log.len() / 2;
    let mut r = Replica::new(&harness_genesis());
    let mut blocks: Vec<Block> = h.log[..cut].iter().filter_map(|e| r.apply(e).unwrap()).collect();
    let snap = borsh::to_vec(&r.snapshot()).unwrap();
    drop(r);
    let mut r = Replica::from_snapshot(borsh::from_slice(&snap).unwrap());
    blocks.extend(h.log[cut..].iter().filter_map(|e| r.apply(e).unwrap()));
    assert_eq!(blocks, all);
}

#[test]
fn a_full_node_accepts_honest_headers_and_catches_a_lie() {
    let h = traded_log(5, 800);
    let (_, blocks) = replay(&h.log);
    let op = Keypair::from_seed(b"operator");
    let signed: Vec<SignedBlockHeader> = blocks.iter().map(|b| sign_header(&op, b.header.clone())).collect();
    let n = verify_chain(&harness_genesis(), &op.pubkey(), &h.log, &signed).unwrap();
    assert_eq!(n, signed.len());

    let mut lie = signed.clone();
    let mut hd = lie[5].header.clone();
    hd.state_root[0] ^= 1;
    lie[5] = sign_header(&op, hd);
    let err = verify_chain(&harness_genesis(), &op.pubkey(), &h.log, &lie).unwrap_err();
    assert!(err.contains("differs"), "{err}");

    let mut edited = h.log.clone();
    let i = edited
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e.body, EntryBody::Tx(_)))
        .nth(200)
        .unwrap()
        .0;
    let EntryBody::Tx(tx) = &mut edited[i].body else {
        unreachable!()
    };
    tx.body.nonce += 1_000_000;
    assert!(verify_chain(&harness_genesis(), &op.pubkey(), &edited, &signed).is_err());
}
