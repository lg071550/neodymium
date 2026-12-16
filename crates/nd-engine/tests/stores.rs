use nd_engine::testkit::*;
use nd_engine::{MemStore, TreeStore};

#[test]
fn mem_and_tree_stores_agree_on_events_and_roots() {
    for seed in [1u64, 7, 0xfeed, 0x5eed_cafe] {
        let mut mem = Harness::<MemStore>::new(5);
        let mut tree = Harness::<TreeStore>::new(5);
        assert_eq!(
            mem.engine.store.state_root(),
            tree.engine.store.commit(),
            "after genesis and funding"
        );
        let (mut rm, mut rt) = (Rng::new(seed), Rng::new(seed));
        for round in 0..20 {
            let a = random_flow(&mut mem, &mut rm, 100, 5);
            let b = random_flow(&mut tree, &mut rt, 100, 5);
            assert_eq!(a, b, "seed {seed:#x} round {round}: events differ");
            assert_eq!(
                mem.engine.store.state_root(),
                tree.engine.store.commit(),
                "seed {seed:#x} round {round}: roots differ"
            );
        }
        assert_eq!(mem.log_hash, tree.log_hash);
    }
}
