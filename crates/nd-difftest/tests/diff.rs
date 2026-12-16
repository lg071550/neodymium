use nd_difftest::*;

fn compare(seed: u64, n: usize) {
    let ops = random_ops(seed, n);
    let mut new = NewDriver::new();
    let mut old = V0Driver::new();
    let mut fills = 0;
    for (i, op) in ops.iter().enumerate() {
        let a = new.run(op);
        let b = old.run(op);
        assert_eq!(a, b, "seed {seed:#x}: diverged at op {i}: {op:?}");
        fills += a.iter().filter(|e| matches!(e, Norm::Fill { .. })).count();
    }
    assert_eq!(new.books(), old.books(), "seed {seed:#x}: final books differ");
    assert!(fills > n / 20, "seed {seed:#x}: flow should trade (only {fills} fills)");
}

#[test]
fn new_engine_matches_v0_on_random_flow() {
    for seed in [1, 2, 3, 0xdead_beef, 0x5eed_cafe, 0x1234_5678_9abc] {
        compare(seed, 3_000);
    }
}
