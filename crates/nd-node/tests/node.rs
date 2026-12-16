use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use nd_crypto::Keypair;
use nd_engine::log::{is_fault, verify_receipt};
use nd_engine::records::{Genesis, MarketConfig, Params};
use nd_engine::testkit::{MARKET, SecretKey, ioc, post, sign_tx};
use nd_node::{Durability, Node};
use nd_types::SignedBlockHeader;
use nd_types::*;

static N: AtomicU32 = AtomicU32::new(0);

fn tmpdir() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "nd-node-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn operator() -> Keypair {
    Keypair::from_seed(b"operator")
}

fn user(i: u32) -> SecretKey {
    SecretKey::from_seed(format!("user-{i}").as_bytes())
}

fn genesis() -> Genesis {
    Genesis {
        params: Params::default(),
        markets: vec![MarketConfig::new(MARKET, "BTC-PERP")],
        frontend_keys: vec![],
        pool_owner: [0; 20],
        pool_key: user(0).pubkey(),
        pool_seed: 0,
        oracle_key: [0; 32],
        rules: nd_engine::records::RULES_CURRENT,
    }
}

fn populate(node: &mut Node, nonces: &mut [u64; 3], mut tick: Tick) -> Tick {
    for i in 1..=2u32 {
        node.submit(
            EntryBody::Dev(DevAction::CreateAccount {
                owner: [i as u8; 20],
                key: user(i).pubkey(),
            }),
            tick,
        );
        node.submit(
            EntryBody::Dev(DevAction::Credit {
                account: i,
                amount: 1_000_000,
            }),
            tick,
        );
    }
    for round in 0..20u64 {
        tick += 7;
        let mut tx = |acct: u32, actions| {
            nonces[acct as usize] += 1;
            let body = TxBody {
                account: acct,
                key_slot: 0,
                nonce: nonces[acct as usize],
                actions,
            };
            EntryBody::Tx(sign_tx(&user(acct), body, None))
        };
        let maker = tx(
            1,
            vec![
                Action::CancelAll { market: Some(MARKET) },
                post(Side::Ask, 100 + round % 3, 5),
                post(Side::Bid, 90, 5),
            ],
        );
        let taker = tx(2, vec![ioc(Side::Bid, 102, 3)]);
        node.submit(maker, tick);
        node.submit(taker, tick + 1);
    }
    tick + 500
}

#[test]
fn every_receipt_verifies_with_only_the_operator_key() {
    let dir = tmpdir();
    let mut node = Node::create(&dir, &genesis(), operator(), Durability::Process).unwrap();
    let mut nonces = [0; 3];
    populate(&mut node, &mut nonces, 1_000);
    let sealed = node.seal().unwrap().unwrap();
    let op = operator().pubkey();
    assert_eq!(sealed.checkpoint.checkpoint.last_seq, node.last_seq());
    for o in &sealed.outputs {
        assert!(verify_receipt(&op, &o.entry, &o.receipt()), "seq {}", o.entry.seq);
        assert_eq!(o.ack.entry_hash, nd_engine::log::entry_hash(&o.entry));
    }
    let o = &sealed.outputs[10];
    let mut tampered = o.entry.clone();
    tampered.tick += 1;
    assert!(
        !verify_receipt(&op, &tampered, &o.receipt()),
        "a different entry does not fit the receipt"
    );
    assert!(!verify_receipt(
        &Keypair::from_seed(b"impostor").pubkey(),
        &o.entry,
        &o.receipt()
    ));
    let mut short = o.receipt();
    short.later.pop();
    assert!(!verify_receipt(&op, &o.entry, &short));
}

#[test]
fn acks_report_accepted_parked_and_rejected() {
    let dir = tmpdir();
    let mut node = Node::create(&dir, &genesis(), operator(), Durability::Power).unwrap();
    let mut nonces = [0; 3];
    let tick = populate(&mut node, &mut nonces, 1_000);
    node.seal().unwrap();
    let maker = EntryBody::Tx(sign_tx(
        &user(1),
        TxBody {
            account: 1,
            key_slot: 0,
            nonce: 100,
            actions: vec![post(Side::Bid, 80, 1)],
        },
        None,
    ));
    let taker = EntryBody::Tx(sign_tx(
        &user(2),
        TxBody {
            account: 2,
            key_slot: 0,
            nonce: 100,
            actions: vec![ioc(Side::Ask, 80, 1)],
        },
        None,
    ));
    let forged = EntryBody::Tx(sign_tx(
        &user(2),
        TxBody {
            account: 1,
            key_slot: 0,
            nonce: 101,
            actions: vec![post(Side::Bid, 80, 1)],
        },
        None,
    ));
    node.submit(maker, tick);
    node.submit(taker, tick);
    node.submit(forged, tick);
    let out = node.seal().unwrap().unwrap().outputs;
    assert_eq!(out[0].ack.status, AckStatus::Accepted);
    assert_eq!(
        out[1].ack.status,
        AckStatus::Parked {
            class: OrderClass::Standard,
            effective_tick: tick + 100
        }
    );
    assert_eq!(
        out[2].ack.status,
        AckStatus::Rejected {
            reason: RejectReason::BadSignature
        }
    );
}

#[test]
fn restart_replays_to_the_same_state_and_continues() {
    let dir = tmpdir();
    let mut nonces = [0; 3];
    let (root, log_hash, seq, tick) = {
        let mut node = Node::create(&dir, &genesis(), operator(), Durability::Process).unwrap();
        let tick = populate(&mut node, &mut nonces, 1_000);
        node.seal().unwrap();
        (node.engine().store.state_root(), node.log_hash(), node.last_seq(), tick)
    };
    let mut node = Node::open(&dir, operator(), Durability::Process).unwrap();
    assert_eq!(node.engine().store.state_root(), root);
    assert_eq!(node.log_hash(), log_hash);
    assert_eq!(node.last_seq(), seq);
    let s = node.submit(EntryBody::Tick, tick);
    assert_eq!(s, seq + 1);
    let sealed = node.seal().unwrap().unwrap();
    assert!(verify_receipt(
        &operator().pubkey(),
        &sealed.outputs[0].entry,
        &sealed.outputs[0].receipt()
    ));
}

#[test]
fn unsealed_entries_were_never_released_and_are_gone_after_a_crash() {
    let dir = tmpdir();
    let mut nonces = [0; 3];
    let seq = {
        let mut node = Node::create(&dir, &genesis(), operator(), Durability::Process).unwrap();
        let tick = populate(&mut node, &mut nonces, 1_000);
        node.seal().unwrap();
        let sealed_seq = node.last_seq();
        node.submit(EntryBody::Tick, tick);
        node.submit(EntryBody::Tick, tick + 1);
        sealed_seq
    };
    let node = Node::open(&dir, operator(), Durability::Process).unwrap();
    assert_eq!(node.last_seq(), seq);
}

#[test]
fn a_torn_final_frame_is_truncated_on_restart() {
    let dir = tmpdir();
    let mut nonces = [0; 3];
    let (root, seq, tick) = {
        let mut node = Node::create(&dir, &genesis(), operator(), Durability::Process).unwrap();
        let tick = populate(&mut node, &mut nonces, 1_000);
        node.seal().unwrap();
        (node.engine().store.state_root(), node.last_seq(), tick)
    };
    let mut f = OpenOptions::new().append(true).open(dir.join("ingest.log")).unwrap();
    f.write_all(&[200, 0, 0, 0, 1, 2, 3, 4, 9, 9, 9]).unwrap();
    drop(f);
    let mut node = Node::open(&dir, operator(), Durability::Process).unwrap();
    assert_eq!(node.engine().store.state_root(), root);
    node.submit(EntryBody::Tick, tick);
    node.seal().unwrap();
    drop(node);
    let node = Node::open(&dir, operator(), Durability::Process).unwrap();
    assert_eq!(node.last_seq(), seq + 1, "the log is clean again after truncation");
}

#[test]
fn conflicting_checkpoints_are_a_provable_fault() {
    let op = operator();
    let sign = |log_hash: Hash| {
        let c = Checkpoint {
            last_seq: 42,
            tick: 7,
            log_hash,
        };
        let sig = op.sign(domain::CHECKPOINT, &nd_crypto::encode(&c));
        SignedCheckpoint { checkpoint: c, sig }
    };
    let (a, b) = (sign([1; 32]), sign([2; 32]));
    assert!(is_fault(&op.pubkey(), &a, &b));
    assert!(!is_fault(&op.pubkey(), &a, &a.clone()));
}

#[test]
fn the_node_emits_signed_blocks_that_a_full_node_verifies_from_its_files() {
    let dir = tmpdir();
    let mut nonces = [0; 3];
    let mut node = Node::create(&dir, &genesis(), operator(), Durability::Process).unwrap();
    let mut tick = 1_000;
    let mut blocks = Vec::new();
    for _ in 0..5 {
        tick = populate_more(&mut node, &mut nonces, tick);
        blocks.extend(node.seal().unwrap().unwrap().blocks);
    }
    assert!(
        blocks.len() >= 5,
        "blocks close as time passes ({} so far)",
        blocks.len()
    );
    let op = operator().pubkey();
    for (signed, block) in &blocks {
        assert!(nd_engine::log::verify_header(&op, signed));
        assert_eq!(signed.header, block.header);
    }
    let (entries, _) = nd_node::logfile::read_all(&dir.join("ingest.log")).unwrap();
    let on_disk = nd_node::node::read_blocks(&dir).unwrap();
    assert_eq!(on_disk.len(), blocks.len());
    let headers: Vec<SignedBlockHeader> = on_disk.into_iter().map(|(h, _)| h).collect();
    let checked = nd_replica::verify_chain(&genesis(), &op, &entries, &headers).unwrap();
    assert_eq!(checked, headers.len());

    let before = std::fs::read(dir.join("blocks.log")).unwrap();
    drop(node);
    let _node = Node::open(&dir, operator(), Durability::Process).unwrap();
    assert_eq!(std::fs::read(dir.join("blocks.log")).unwrap(), before);
}

fn populate_more(node: &mut Node, nonces: &mut [u64; 3], tick: Tick) -> Tick {
    if node.last_seq() == 0 {
        return populate(node, nonces, tick);
    }
    let mut t = tick;
    for round in 0..20u64 {
        t += 23;
        nonces[1] += 1;
        let body = TxBody {
            account: 1,
            key_slot: 0,
            nonce: nonces[1],
            actions: vec![
                Action::CancelAll { market: Some(MARKET) },
                post(Side::Ask, 100 + round % 3, 5),
            ],
        };
        node.submit(EntryBody::Tx(sign_tx(&user(1), body, None)), t);
        nonces[2] += 1;
        let body = TxBody {
            account: 2,
            key_slot: 0,
            nonce: nonces[2],
            actions: vec![ioc(Side::Bid, 102, 2)],
        };
        node.submit(EntryBody::Tx(sign_tx(&user(2), body, None)), t + 3);
    }
    t + 200
}

#[test]
fn a_restart_from_a_snapshot_matches_a_full_replay() {
    let dir = tmpdir();
    let mut node = Node::create(&dir, &genesis(), operator(), Durability::Process).unwrap();
    let mut nonces = [0; 3];
    let tick = populate(&mut node, &mut nonces, 1_000);
    node.seal().unwrap();
    node.write_snapshot().unwrap();
    let at_snapshot = node.last_seq();
    let mut t = tick;
    for round in 0..30u64 {
        t += 37;
        nonces[1] += 1;
        let body = TxBody {
            account: 1,
            key_slot: 0,
            nonce: nonces[1],
            actions: vec![post(Side::Bid, 80 + round % 5, 1)],
        };
        node.submit(EntryBody::Tx(sign_tx(&user(1), body, None)), t);
        node.seal().unwrap();
    }
    node.submit(EntryBody::Tick, t + 300);
    node.seal().unwrap();
    let (seq, hash, digest) = (node.last_seq(), node.log_hash(), node.engine().store.digest());
    let blocks = nd_node::node::read_blocks(&dir).unwrap();
    drop(node);

    let mut again = Node::open(&dir, operator(), Durability::Process).unwrap();
    assert!(seq > at_snapshot);
    assert_eq!((again.last_seq(), again.log_hash()), (seq, hash));
    assert_eq!(
        again.engine().store.digest(),
        digest,
        "same state as before the restart"
    );
    assert_eq!(
        nd_node::node::read_blocks(&dir).unwrap().len(),
        blocks.len(),
        "blocks kept, none duplicated"
    );
    let (entries, _) = nd_node::logfile::read_all(&dir.join("ingest.log")).unwrap();
    let headers: Vec<SignedBlockHeader> = blocks.into_iter().map(|(h, _)| h).collect();
    let n = nd_replica::verify_chain(&genesis(), &operator().pubkey(), &entries, &headers).unwrap();
    assert!(n > 3);
}

fn sealed_node(dir: &std::path::Path) -> (Seq, Hash) {
    let mut node = Node::create(dir, &genesis(), operator(), Durability::Process).unwrap();
    let mut nonces = [0; 3];
    populate(&mut node, &mut nonces, 1_000);
    node.seal().unwrap();
    (node.last_seq(), node.engine().store.digest())
}

#[test]
fn a_second_node_cannot_open_a_directory_in_use() {
    let dir = tmpdir();
    let node = Node::create(&dir, &genesis(), operator(), Durability::Process).unwrap();
    let err = Node::open(&dir, operator(), Durability::Process).err().expect("locked");
    assert!(err.to_string().contains("in use"), "{err}");
    drop(node);
    Node::open(&dir, operator(), Durability::Process).unwrap();
}

#[test]
fn damage_before_intact_frames_refuses_to_start_and_truncates_nothing() {
    let dir = tmpdir();
    let (_, _) = sealed_node(&dir);
    let path = dir.join("ingest.log");
    let mut bytes = std::fs::read(&path).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x55;
    std::fs::write(&path, &bytes).unwrap();
    let err = Node::open(&dir, operator(), Durability::Process)
        .err()
        .expect("refused");
    assert!(err.to_string().contains("intact frame follows"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), bytes, "nothing cut");
}

#[test]
fn a_frame_that_passes_its_checksum_but_does_not_decode_refuses_to_start() {
    let dir = tmpdir();
    let (_, _) = sealed_node(&dir);
    let path = dir.join("ingest.log");
    let before = std::fs::read(&path).unwrap();
    let junk = [7u8; 5];
    let mut frame = Vec::new();
    frame.extend_from_slice(&(junk.len() as u32).to_le_bytes());
    frame.extend_from_slice(&crc32fast::hash(&junk).to_le_bytes());
    frame.extend_from_slice(&junk);
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&frame)
        .unwrap();
    let err = Node::open(&dir, operator(), Durability::Process)
        .err()
        .expect("refused");
    assert!(err.to_string().contains("does not decode"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap().len(), before.len() + frame.len());
}

#[test]
fn a_zero_filled_tail_is_cut_like_a_torn_write() {
    let dir = tmpdir();
    let (seq, digest) = sealed_node(&dir);
    let path = dir.join("ingest.log");
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&[0; 4096])
        .unwrap();
    let mut node = Node::open(&dir, operator(), Durability::Process).unwrap();
    assert_eq!((node.last_seq(), node.engine().store.digest()), (seq, digest));
}

#[test]
fn a_snapshot_from_another_log_is_ignored() {
    let (a, b) = (tmpdir(), tmpdir());
    {
        let mut node = Node::create(&a, &genesis(), operator(), Durability::Process).unwrap();
        let mut nonces = [0; 3];
        populate(&mut node, &mut nonces, 1_000);
        node.seal().unwrap();
        node.write_snapshot().unwrap();
    }
    let (seq, digest) = {
        let mut node = Node::create(&b, &genesis(), operator(), Durability::Process).unwrap();
        let mut nonces = [0; 3];
        populate(&mut node, &mut nonces, 5_000);
        node.seal().unwrap();
        (node.last_seq(), node.engine().store.digest())
    };
    std::fs::copy(a.join("snapshot.bin"), b.join("snapshot.bin")).unwrap();
    let mut node = Node::open(&b, operator(), Durability::Process).unwrap();
    assert_eq!((node.last_seq(), node.engine().store.digest()), (seq, digest));
}

#[test]
fn a_short_blocks_log_discards_the_snapshot_instead_of_padding_it() {
    let dir = tmpdir();
    let mut nonces = [0; 3];
    let mut node = Node::create(&dir, &genesis(), operator(), Durability::Power).unwrap();
    let mut tick = 1_000;
    for _ in 0..3 {
        tick = populate_more(&mut node, &mut nonces, tick);
        node.seal().unwrap();
    }
    node.write_snapshot().unwrap();
    let digest = node.engine().store.digest();
    drop(node);
    let blocks = dir.join("blocks.log");
    let full = std::fs::read(&blocks).unwrap();
    std::fs::write(&blocks, &full[..full.len() / 2]).unwrap();
    let mut node = Node::open(&dir, operator(), Durability::Power).unwrap();
    assert_eq!(node.engine().store.digest(), digest);
    drop(node);
    assert_eq!(std::fs::read(&blocks).unwrap(), full, "rebuilt from the log, no zeros");
}

#[test]
fn a_failed_background_snapshot_does_not_fail_sealing() {
    let dir = tmpdir();
    let mut node = Node::create(&dir, &genesis(), operator(), Durability::Process).unwrap();
    std::fs::create_dir_all(dir.join("snapshot.tmp")).unwrap();
    let mut tick = 1_000;
    for _ in 0..(nd_node::node::SNAPSHOT_EVERY / 500 + 2) {
        for _ in 0..500 {
            tick += 1;
            node.submit(EntryBody::Tick, tick);
        }
        node.seal().expect("sealing goes on without a snapshot");
    }
    drop(node);
    assert!(!dir.join("snapshot.bin").exists());
    Node::open(&dir, operator(), Durability::Process).unwrap();
}

#[test]
fn the_log_and_headers_read_back_from_disk_through_the_index() {
    let dir = tmpdir();
    let mut node = Node::create(&dir, &genesis(), operator(), Durability::Process).unwrap();
    let mut tick = 1_000;
    let mut offsets = Vec::new();
    let mut block_offsets = Vec::new();
    for _ in 0..6 {
        for _ in 0..500 {
            tick += 50;
            node.submit(EntryBody::Tick, tick);
        }
        let sealed = node.seal().unwrap().unwrap();
        offsets.extend(
            sealed
                .outputs
                .iter()
                .map(|o| (o.entry.seq, o.log_offset, o.bytes.clone())),
        );
        block_offsets.extend(sealed.block_offsets);
    }
    let last = node.last_seq();
    drop(node);
    let mut node = Node::open(&dir, operator(), Durability::Process).unwrap();
    let tail = node.take_log_tail();
    assert_eq!(tail.last_seq, last);
    assert_eq!(tail.entries.back(), offsets.last().map(|o| &o.2));
    let path = dir.join("ingest.log");
    for from in [1, 2, 1_024, 1_025, 2_049, last - 3, last] {
        let got = nd_node::logfile::read_range(&path, &tail.index, from, last, 10).unwrap();
        let want: Vec<Vec<u8>> = offsets[from as usize - 1..]
            .iter()
            .take(10)
            .map(|o| o.2.clone())
            .collect();
        assert_eq!(got, want, "from {from}");
    }
    let mut index = nd_node::logfile::SparseIndex::default();
    for (seq, at, _) in &offsets {
        index.note(seq - 1, *at);
    }
    assert_eq!(nd_node::logfile::read_range(&path, &index, 2_000, 2_002, 5).unwrap(), {
        offsets[1_999..2_002].iter().map(|o| o.2.clone()).collect::<Vec<_>>()
    });
    let headers: Vec<SignedBlockHeader> = nd_node::node::read_blocks(&dir)
        .unwrap()
        .into_iter()
        .map(|(h, _)| h)
        .collect();
    assert_eq!(headers.len(), block_offsets.len());
    let bt = nd_node::node::index_blocks(&dir, 5).unwrap();
    assert_eq!(bt.count as usize, headers.len());
    assert_eq!(
        bt.headers.iter().cloned().collect::<Vec<_>>(),
        headers[headers.len() - 5..]
    );
    assert!(headers.len() > 1_100, "{} blocks", headers.len());
    for from in [0, 1, 7, 1_023, 1_024, 1_030, headers.len() as u64 - 2] {
        let got = nd_node::node::read_headers(&dir, &bt.index, from, 4).unwrap();
        let want: Vec<_> = headers[from as usize..].iter().take(4).cloned().collect();
        assert_eq!(got, want, "headers from {from}");
    }
}
