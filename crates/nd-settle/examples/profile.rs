use std::time::Instant;

use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem, OptimizationGoal, SynthesisMode};
use nd_settle::model::Settlement;
use nd_settle::prove::{Batcher, Prover};
use nd_zk::F;

fn main() {
    let k = 8;
    let key = nd_zk::eddsa::SecretKey::from_seed(b"p").pubkey();
    let g = nd_engine::records::Genesis {
        params: Default::default(),
        markets: vec![nd_engine::records::MarketConfig::new(1, "P")],
        frontend_keys: vec![],
        pool_owner: [0; 20],
        pool_key: key,
        pool_seed: 5,
        oracle_key: [0; 32],
        rules: nd_engine::records::RULES_CURRENT,
    };
    let mut s = Settlement::genesis(&g);
    let mut b = Batcher::new(k, &s);
    let pad: Vec<_> = (0..k).map(|_| s.noop()).collect();
    b.push(pad);
    let mut full_batch = b.next_full().unwrap();
    full_batch.quote = false;
    let mut quote_batch = full_batch.clone();
    quote_batch.quote = true;

    for (name, batch) in [("full", &full_batch), ("quote", &quote_batch)] {
        let cs = ConstraintSystem::<F>::new_ref();
        cs.set_optimization_goal(OptimizationGoal::Constraints);
        cs.set_mode(SynthesisMode::Prove {
            construct_matrices: true,
            generate_lc_assignments: false,
        });
        let t = Instant::now();
        batch.clone().generate_constraints(cs.clone()).unwrap();
        let synth = t.elapsed();
        let t = Instant::now();
        cs.finalize();
        let nc = cs.num_constraints();
        let dom = (nc + cs.num_instance_variables()).next_power_of_two();
        println!(
            "{name} (k={k}): seq-synth {synth:.2?}, finalize {:.2?}, {nc} constraints (domain 2^{} = {dom})",
            t.elapsed(),
            dom.trailing_zeros()
        );
    }

    let p = Prover::load_or_setup(std::path::Path::new("target/settle-keys"), k, false);
    let t = Instant::now();
    p.warm_up();
    println!(
        "warm_up (matrices + compact queries + GPU upload): {:.2?} | backend: {}",
        t.elapsed(),
        if p.gpu_active() { "CUDA GPU" } else { "CPU" }
    );

    for (name, batch) in [("full", &full_batch), ("quote", &quote_batch)] {
        let public = batch.public_inputs();
        for run in 0..3 {
            let t0 = Instant::now();
            let assign = p.synthesize(batch);
            let t_synth = t0.elapsed();
            let t1 = Instant::now();
            let proof = p.prove_assignment(batch.quote, &assign);
            let t_prove = t1.elapsed();
            assert!(p.verify_kind(batch.quote, &public, &proof));
            println!(
                "{name} run {run}: par-synth {t_synth:.2?}, prove {t_prove:.2?}, total {:.2?} ({:.1} ops/s)",
                t0.elapsed(),
                k as f64 / t0.elapsed().as_secs_f64()
            );
        }
    }
}
