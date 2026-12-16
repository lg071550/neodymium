use std::path::PathBuf;

use nd_engine::records::{Genesis, MarketConfig, Params};
use nd_settle::model::Settlement;
use nd_settle::prove::Batcher;
use nd_settle::solidity;

mod common;
use common::arg;

fn main() {
    let k: usize = arg("--k").map_or(8, |x| x.parse().expect("--k requires a positive integer"));
    assert!(k > 0, "--k must be positive");
    let out = PathBuf::from(arg("--out").unwrap_or_else(|| "contracts".into()));
    let dev = std::env::args().any(|a| a == "--dev");
    if std::env::args().any(|a| a == "--stream") {
        let prover = common::stream(true).unwrap_or_else(|e| panic!("{e}"));
        let vk = &prover.keys().pk.vk;
        std::fs::create_dir_all(&out).expect("key export");
        for (i, piece) in solidity::vk_bytes(vk).chunks(10_000).enumerate() {
            std::fs::write(out.join(format!("vk-{i}.hex")), format!("0x{}", hex::encode(piece))).expect("key fragment");
        }
        std::fs::write(out.join("vk.hash"), format!("0x{}", hex::encode(solidity::vk_hash(vk)))).expect("key hash");
        return;
    }
    let prover = common::prover(k, dev, true).unwrap_or_else(|e| panic!("{e}"));
    if dev {
        std::fs::create_dir_all(out.join("src/dev")).expect("contracts/src/dev");
        std::fs::write(
            out.join("src/dev/SettlementVerifierDev.sol"),
            solidity::verifier_contract(&prover.full.pk.vk, "SettlementVerifierDev", prover.full.insecure),
        )
        .expect("write dev verifier");

        if std::env::args().any(|a| a == "--with-quote") {
            std::fs::write(
                out.join("src/QuoteVerifier.sol"),
                solidity::verifier_contract(&prover.quote.pk.vk, "QuoteVerifier", prover.quote.insecure),
            )
            .expect("write demo quote verifier");
        }
        println!("wrote {}/src/dev/SettlementVerifierDev.sol (k = {k})", out.display());
        return;
    }
    std::fs::create_dir_all(out.join("src")).expect("contracts/src");
    std::fs::create_dir_all(out.join("test")).expect("contracts/test");
    std::fs::write(
        out.join("src/SettlementVerifier.sol"),
        solidity::verifier_contract(&prover.full.pk.vk, "SettlementVerifier", prover.full.insecure),
    )
    .expect("write verifier");
    std::fs::write(
        out.join("src/QuoteVerifier.sol"),
        solidity::verifier_contract(&prover.quote.pk.vk, "QuoteVerifier", prover.quote.insecure),
    )
    .expect("write quote verifier");
    std::fs::write(out.join("src/PoseidonT5.sol"), solidity::poseidon_contract()).expect("write poseidon");
    let vectors: Vec<String> = (0..10u64)
        .map(|n| {
            solidity::fr(&nd_zk::poseidon::hash(
                &(0..n).map(|i| nd_zk::F::from(i * 7 + 3)).collect::<Vec<_>>(),
            ))
        })
        .collect();
    std::fs::write(out.join("test/poseidon.txt"), vectors.join("\n") + "\n").expect("write poseidon vectors");

    let pool = nd_zk::eddsa::SecretKey::from_seed(b"vector-pool");
    let g = Genesis {
        params: Params::default(),
        markets: vec![MarketConfig {
            quote_per_tick_lot: 100,
            ..MarketConfig::new(1, "BTC-PERP")
        }],
        frontend_keys: vec![],
        pool_owner: [0; 20],
        pool_key: pool.pubkey(),
        pool_seed: 0,
        oracle_key: [0; 32],
        rules: nd_engine::records::RULES_CURRENT,
    };
    let mut s = Settlement::genesis(&g);
    let mut b = Batcher::new(k, &s).dev(dev);
    let pad: Vec<_> = (0..k).map(|_| s.noop()).collect();
    b.push(pad);
    let mut batch = b.next_full().expect("a batch");
    batch.quote = false;
    let public = batch.public_inputs();
    let proof = prover.prove(batch);
    assert!(
        prover.verify_kind(false, &public, &proof),
        "the vector verifies natively"
    );
    let (a, bb, c) = solidity::proof_calldata(&proof);
    let lines = [
        a[0].clone(),
        a[1].clone(),
        bb[0][0].clone(),
        bb[0][1].clone(),
        bb[1][0].clone(),
        bb[1][1].clone(),
        c[0].clone(),
        c[1].clone(),
    ]
    .into_iter()
    .chain(public.iter().map(solidity::fr))
    .collect::<Vec<_>>()
    .join("\n");
    std::fs::write(out.join("test/vector.txt"), lines + "\n").expect("write vector");
    let mut qb = Batcher::resume(k, &s);
    let pad: Vec<_> = (0..k).map(|_| s.noop()).collect();
    qb.push(pad);
    let q = qb.next_full().expect("quote batch");
    assert!(q.quote);
    let qpublic = q.public_inputs();
    let qproof = prover.prove(q);
    assert!(
        prover.verify_kind(true, &qpublic, &qproof),
        "the quote vector verifies natively"
    );
    let (a, bb, c) = solidity::proof_calldata(&qproof);
    let qlines = [
        a[0].clone(),
        a[1].clone(),
        bb[0][0].clone(),
        bb[0][1].clone(),
        bb[1][0].clone(),
        bb[1][1].clone(),
        c[0].clone(),
        c[1].clone(),
    ]
    .into_iter()
    .chain(qpublic.iter().map(solidity::fr))
    .collect::<Vec<_>>()
    .join("\n");
    std::fs::write(out.join("test/quote_vector.txt"), qlines + "\n").expect("write quote vector");
    println!(
        "wrote {0}/src/SettlementVerifier.sol, {0}/src/QuoteVerifier.sol and test vectors (k = {k})",
        out.display()
    );
}
