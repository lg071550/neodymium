use nd_engine::{Engine, MemStore, VerifyAll, records::*, store::Store, testkit::Harness};
use nd_settle::{
    circuit::BatchCircuit,
    model::Settlement,
    prove::{Batcher, Prover},
};
use nd_types::*;

fn scenario<S: Store>(rules: u32, queued: bool, split: bool) -> Vec<BatchCircuit> {
    let mut h = Harness::<MemStore>::build_rules(
        1,
        vec![MarketConfig::new(1, "TEST")],
        Params {
            pool_lockup_ms: 0,
            instant_exit_fee_bps: 0,
            liquidity_reserve_bps: if queued { 7500 } else { 500 },
            ..Params::default()
        },
        10_000_000,
        rules,
    );
    h.tx(1, vec![Action::PoolDeposit { amount: 2_000_000 }]);
    for (to, amount) in [
        (NLPV_CRYPTO_ACCOUNT, if split { 300_000 } else { 1_500_000 }),
        (NLPV_TRADFI_ACCOUNT, if split { 1_200_000 } else { 0 }),
    ] {
        if amount > 0 {
            h.tx(
                0,
                vec![Action::VaultRebalance {
                    vault: 0,
                    from: 0,
                    to,
                    amount,
                }],
            );
        }
    }
    h.tx(1, vec![Action::PoolRedeem { shares: 1_500_000 }]);
    if queued {
        for t in [60_000, 120_000, 180_000] {
            h.tick_to(t);
        }
    }
    let mut m = Settlement::genesis(&h.genesis);
    let mut replay = Engine::<S, VerifyAll>::genesis(&h.genesis, VerifyAll);
    let mut batches = vec![];
    for entry in &h.log {
        let mut ev = vec![];
        replay.apply(entry, &mut ev).unwrap();
        let mut b = Batcher::new(2, &m).dev(true);
        b.push(m.ingest(entry, &ev));
        while let Some(x) = b.next_full() {
            batches.push(x);
        }
        if let Some(x) = b.flush(&mut m) {
            batches.push(x);
        }
        let parity = m.check_against(
            &mut replay,
            &[1],
            &[
                0,
                1,
                NLPV_CRYPTO_ACCOUNT,
                NLPV_TRADFI_ACCOUNT,
                NLPV_LIQUIDATOR_ACCOUNT,
                INSURANCE_ACCOUNT,
            ],
        );
        if rules == RULES_V3 && entry.seq == h.seq {
            assert_eq!(parity.unwrap_err(), "account 0 cash: engine 0 vs model -500000");
        } else {
            parity.unwrap();
        }
        nd_engine::ledger::check_invariants(&mut replay.store).unwrap();
    }
    assert_eq!(replay.store.ledger(0).unwrap().collateral, 0);
    if !queued {
        assert_eq!(replay.store.ledger(1).unwrap().collateral, 9_000_000);
        if !split {
            assert_eq!(replay.store.ledger(NLPV_CRYPTO_ACCOUNT).unwrap().collateral, 1_000_000);
        }
    } else {
        assert!(replay.store.ledger(1).unwrap().collateral > 8_500_000);
    }
    batches
}

#[test]
fn every_sweep_is_accounted_for_before_payment() {
    scenario::<MemStore>(RULES_V3, false, false);
    for rules in [RULES_V4, RULES_CURRENT] {
        for queued in [true, false] {
            for split in [true, false] {
                scenario::<MemStore>(rules, queued, split);
                scenario::<nd_engine::TreeStore>(rules, queued, split);
            }
        }
    }
}

#[test]
#[ignore = "real two-slot Groth16 setup and proof"]
fn prove_sweep_and_redemption() {
    let batches = scenario::<MemStore>(RULES_CURRENT, false, false);
    use nd_settle::{da, model::Kind, solidity};

    let mut transfers = 0;
    let mut first = batches.len();
    while transfers < 2 {
        first -= 1;
        transfers += batches[first].slots.iter().filter(|s| s.kind == Kind::Transfer).count();
    }
    assert_eq!(transfers, 2);
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let p = Prover::setup(2, true);
    let setup = start.elapsed();
    let mut prove = Duration::ZERO;
    let mut verify = Duration::ZERO;
    let mut fixtures = Vec::new();
    for (i, batch) in batches[first..].iter().enumerate() {
        let circuit = batch.clone();
        let t = Instant::now();
        let proof = p.prove(circuit);
        prove += t.elapsed();
        let t = Instant::now();
        assert!(p.verify_kind(false, &batch.public_inputs(), &proof));
        verify += t.elapsed();
        let (a, b, c) = solidity::proof_calldata(&proof);
        let vector = a
            .into_iter()
            .chain(b.into_iter().flatten())
            .chain(c)
            .chain(batch.public_inputs().iter().map(solidity::fr))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let payload = da::encode_batch_da(&da::DaBatch {
            proof_seq: i as u64 + 1,
            inbox_from: 0,
            inbox_to: 0,
            root_prev: solidity::fr_bytes(&batch.root_in),
            root_next: solidity::fr_bytes(&batch.root_out),
            records: da::collect_dirty_leaves(&batch.slots),
            outbox: vec![],
        });
        fixtures.push((vector, hex::encode(payload)));
    }
    eprintln!(
        "redemption batches={} slots_per_batch=2 setup_ms={} prove_ms={} verify_us={} batches_per_s={:.4}",
        fixtures.len(),
        setup.as_millis(),
        prove.as_millis(),
        verify.as_micros(),
        fixtures.len() as f64 / prove.as_secs_f64()
    );
    if let Some(forge) = std::env::var_os("ND_REDEMPTION_FORGE") {
        verify_on_local_rollup(forge, &p, &fixtures);
    }
}

fn verify_on_local_rollup(forge: std::ffi::OsString, p: &Prover, fixtures: &[(String, String)]) {
    use std::{fs, path::Path};
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts");
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).unwrap();
    let dir = std::env::temp_dir().join(format!("nd-sweep-{}", hex::encode(id)));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::create_dir(dir.join("test")).unwrap();
    for entry in fs::read_dir(src.join("src")).unwrap().flatten() {
        if entry.path().extension().is_some_and(|ext| ext == "sol") {
            fs::copy(entry.path(), dir.join("src").join(entry.file_name())).unwrap();
        }
    }
    fs::copy(src.join("foundry.toml"), dir.join("foundry.toml")).unwrap();
    fs::write(
        dir.join("src/SettlementVerifier.sol"),
        nd_settle::solidity::verifier_contract(&p.full.pk.vk, "SettlementVerifier", true),
    )
    .unwrap();
    let mut test = fs::read_to_string(src.join("test/Contracts.t.sol")).unwrap();
    test.push_str(
        r#"
contract RedemptionTest is ContractsTest {
    function test_sweep_and_payment() public {
        uint256[16] memory v = _read("test/0.txt");
        Rollup r = _newRollup(v[8], v[9]);
        r.setProver(address(this), true);
        _wire(address(r));
"#,
    );
    for (i, (vector, da)) in fixtures.iter().enumerate() {
        fs::write(dir.join(format!("test/{i}.txt")), vector).unwrap();
        test.push_str(&format!(
            r#"
        v = _read("test/{i}.txt");
        _submitVector(r, v, false, hex"{da}");
        require(r.root() == v[10] && r.regsHash() == v[11]);
"#
        ));
    }
    test.push_str(" } }");
    fs::write(dir.join("test/Redemption.t.sol"), test).unwrap();
    let status = std::process::Command::new(forge)
        .current_dir(&dir)
        .args(["test", "--offline", "--match-test", "test_sweep_and_payment"])
        .status()
        .unwrap();
    assert!(status.success(), "fixture at {}", dir.display());
    fs::remove_dir_all(dir).unwrap();
}
