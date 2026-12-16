use std::collections::BTreeMap;

use super::*;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn key(r: &mut Rng) -> Vec<u8> {
    match r.next() % 3 {
        0 => vec![0x01, 0, 0, (r.next() % 4) as u8, (r.next() % 64) as u8],
        1 => vec![0x80],
        _ => {
            let mut k = vec![0x90, 0, 1, (r.next() % 4) as u8];
            k.extend_from_slice(&(1_000 + r.next() % 40).to_be_bytes());
            k.extend_from_slice(&(r.next() % 1_000).to_be_bytes());
            k
        }
    }
}

fn build(m: &BTreeMap<Vec<u8>, Vec<u8>>) -> Tree {
    let mut t = Tree::new();
    for (k, v) in m {
        t.insert(k, v).unwrap();
    }
    t
}

#[test]
fn matches_a_btreemap_under_random_operations() {
    let mut r = Rng(7);
    let mut t = Tree::new();
    let mut m: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for i in 0..20_000u64 {
        let k = key(&mut r);
        match r.next() % 3 {
            0 => assert_eq!(t.remove(&k).unwrap(), m.remove(&k)),
            _ => {
                let v = i.to_le_bytes().to_vec();
                t.insert(&k, &v).unwrap();
                m.insert(k.clone(), v);
            }
        }
        assert_eq!(t.get(&k).unwrap(), m.get(&k).cloned());
        if i % 500 == 0 {
            assert_eq!(t.root_hash(), build(&m).root_hash(), "root depends only on the key set");
        }
    }
}

#[test]
fn ordered_queries_match_btreemap_ranges() {
    let mut r = Rng(11);
    let mut m: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for _ in 0..3_000 {
        m.insert(key(&mut r), vec![1]);
    }
    let mut t = build(&m);
    let prefixes: Vec<Vec<u8>> = vec![
        vec![0x01],
        vec![0x80],
        vec![0x90, 0, 1, 0],
        vec![0x90, 0, 1, 2],
        vec![0x90, 0, 1, 9],
        vec![0x90, 0, 2],
        vec![0xA0],
    ];
    for p in &prefixes {
        let expected: Vec<&Vec<u8>> = m.keys().filter(|k| k.starts_with(p)).collect();
        let mut got = Vec::new();
        let mut cur = t.first_with_prefix(p).unwrap();
        while let Some((k, _)) = cur {
            cur = t.next_after(&k, p).unwrap();
            got.push(k);
        }
        assert_eq!(got.iter().collect::<Vec<_>>(), expected, "prefix {p:?}");
    }
    for _ in 0..2_000 {
        let probe = key(&mut r);
        let p = &probe[..1];
        let expected = m
            .range::<Vec<u8>, _>((std::ops::Bound::Excluded(probe.clone()), std::ops::Bound::Unbounded))
            .next()
            .filter(|(k, _)| k.starts_with(p))
            .map(|(k, _)| k.clone());
        assert_eq!(
            t.next_after(&probe, p).unwrap().map(|(k, _)| k),
            expected,
            "after {probe:?}"
        );
    }
}

#[test]
fn membership_proofs_verify_and_reject_forgeries() {
    let mut r = Rng(3);
    let mut m: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for i in 0..500u64 {
        m.insert(key(&mut r), i.to_le_bytes().to_vec());
    }
    let mut t = build(&m);
    let root = t.root_hash();
    for (k, v) in m.iter().take(100) {
        let p = t.prove(k).unwrap().unwrap();
        assert!(verify_membership(&root, k, v, &p));
        assert!(!verify_membership(&root, k, b"other", &p));
    }
    assert!(t.prove(&[0x55]).unwrap().is_none());
}

#[test]
fn full_encoding_round_trips() {
    let mut r = Rng(5);
    let mut m: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for i in 0..300u64 {
        m.insert(key(&mut r), i.to_le_bytes().to_vec());
    }
    let mut t = build(&m);
    let mut u = Tree::from_pruned(&t.to_pruned()).unwrap();
    assert_eq!(u.root_hash(), t.root_hash());
}

#[test]
fn witness_replays_exactly_what_was_traced() {
    for seed in 1..20u64 {
        let mut r = Rng(seed * 7919);
        let mut full = Tree::new();
        for i in 0..2_000u64 {
            full.insert(&key(&mut r), &i.to_le_bytes()).unwrap();
        }
        let pre_root = full.root_hash();
        full.start_trace();

        #[derive(Debug)]
        enum Op {
            Get(Vec<u8>),
            Put(Vec<u8>, Vec<u8>),
            Del(Vec<u8>),
            First(Vec<u8>),
            Next(Vec<u8>, Vec<u8>),
        }
        let ops: Vec<Op> = (0..60u64)
            .map(|i| {
                let k = key(&mut r);
                match r.next() % 5 {
                    0 => Op::Get(k),
                    1 => Op::Put(k, (100_000 + i).to_le_bytes().to_vec()),
                    2 => Op::Del(k),
                    3 => Op::First(k[..4.min(k.len())].to_vec()),
                    _ => Op::Next(k.clone(), k[..1].to_vec()),
                }
            })
            .collect();
        let run = |t: &mut Tree| -> Result<Vec<Option<Vec<u8>>>, Pruned> {
            let mut out = Vec::new();
            for op in &ops {
                out.push(match op {
                    Op::Get(k) => t.get(k)?,
                    Op::Put(k, v) => {
                        t.insert(k, v)?;
                        None
                    }
                    Op::Del(k) => t.remove(k)?,
                    Op::First(p) => t.first_with_prefix(p)?.map(|(k, _)| k),
                    Op::Next(k, p) => t.next_after(k, p)?.map(|(k, _)| k),
                });
            }
            Ok(out)
        };
        let expected = run(&mut full).unwrap();
        let post_root = full.root_hash();
        let w = full.witness();

        let mut pruned = Tree::from_pruned(&w).unwrap();
        assert_eq!(pruned.root_hash(), pre_root, "witness hashes to the pre-state root");
        assert_eq!(run(&mut pruned).unwrap(), expected, "seed {seed}");
        assert_eq!(pruned.root_hash(), post_root, "seed {seed}");
        assert!(
            w.bytes.len() < full.to_pruned().bytes.len() / 4,
            "the witness is much smaller than the tree"
        );

        let mut broken = Tree::from_pruned(&w).unwrap();
        let leaf = broken
            .nodes
            .iter()
            .position(|n| matches!(n, Node::Leaf { .. }))
            .unwrap();
        let h = broken.hash_of(leaf as u32);
        broken.nodes[leaf] = Node::Stub(h);
        broken.hashes.iter_mut().for_each(|x| *x = None);
        assert_eq!(broken.root_hash(), pre_root);
        assert_eq!(run(&mut broken), Err(Pruned), "seed {seed}");
    }
}
