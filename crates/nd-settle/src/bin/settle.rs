use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem};
use nd_engine::MemStore;
use nd_engine::records::{Genesis, MarketConfig, Params};
use nd_engine::testkit::*;
use nd_settle::model::{Kind, Settlement};
use nd_settle::prove::{Batcher, Prover};
use nd_types::*;
use nd_zk::F;

fn arg(name: &str, default: u64) -> u64 {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn main() {
    let seconds = arg("--seconds", 30);
    let k = arg("--k", 8) as usize;
    let no_prove = std::env::args().any(|a| a == "--no-prove");

    let mut h = Harness::<MemStore>::new(4);
    let g = Genesis {
        params: Params::default(),
        markets: vec![MarketConfig::new(MARKET, "BTC-PERP")],
        frontend_keys: vec![h.frontend.pubkey()],
        pool_owner: [0; 20],
        pool_key: h.keys[0].pubkey(),
        pool_seed: 0,
        oracle_key: [0; 32],
        rules: nd_engine::records::RULES_CURRENT,
    };
    let mut s = Settlement::genesis(&g);
    let mut batcher = Batcher::new(k, &s).dev(true);
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&g, nd_engine::VerifyAll);

    assert!(k > 0, "--k must be positive");
    let t = Instant::now();
    let keys_dir = std::path::PathBuf::from("target/settle-keys");
    let prover = (!no_prove).then(|| {
        let p = Prover::load_or_setup(&keys_dir, k, true);
        p.warm_up();
        println!(
            "keys ready in {:.1?} (full: {}, quote: {})",
            t.elapsed(),
            p.backend(false),
            p.backend(true)
        );
        std::sync::Arc::new(p)
    });
    let workers = arg("--workers", 1).max(1) as usize;
    let (tx, rx) = mpsc::channel::<nd_settle::circuit::BatchCircuit>();
    let (ctx, crx) = mpsc::channel::<nd_settle::circuit::BatchCircuit>();
    let chain = std::thread::spawn(move || {
        let mut last_root: Option<F> = None;
        let mut constraints = 0;
        for b in crx {
            if constraints == 0 {
                let cs = ConstraintSystem::<F>::new_ref();
                b.clone().generate_constraints(cs.clone()).expect("synthesis");
                constraints = cs.num_constraints();
            }
            if let Some(r) = last_root {
                assert_eq!(r, b.root_in, "batches chain");
            }
            last_root = Some(b.root_out);
        }
        constraints
    });
    let started = Instant::now();
    let handles: Vec<_> = if let Some(prover) = prover.as_ref().filter(|p| p.gpu_active()) {
        let (stx, srx) = mpsc::sync_channel::<(nd_settle::circuit::BatchCircuit, Vec<F>, std::time::Duration)>(2);
        let p_synth = prover.clone();
        let h_synth = std::thread::spawn(move || {
            while let Ok(b) = rx.recv() {
                let t = Instant::now();
                let assign = p_synth.synthesize(&b);
                if stx.send((b, assign, t.elapsed())).is_err() {
                    break;
                }
            }
            Vec::new()
        });
        let p_gpu = prover.clone();
        let h_gpu = std::thread::spawn(move || {
            let mut times = Vec::new();
            while let Ok((b, assign, t_synth)) = srx.recv() {
                let public = b.public_inputs();
                let t_gpu = Instant::now();
                let proof = p_gpu.prove_assignment(b.quote, &assign);
                times.push(t_synth + t_gpu.elapsed());
                assert!(p_gpu.verify_kind(b.quote, &public, &proof), "proof verifies");
            }
            times
        });
        vec![h_synth, h_gpu]
    } else if let Some(prover) = prover {
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        (0..workers)
            .map(|_| {
                let rx = rx.clone();
                let prover = prover.clone();
                std::thread::spawn(move || {
                    let mut times = Vec::new();
                    loop {
                        let next = rx.lock().expect("queue").recv();
                        let Ok(b) = next else { break };
                        let public = b.public_inputs();
                        let t = Instant::now();
                        let assign = prover.synthesize(&b);
                        let proof = prover.prove_assignment(b.quote, &assign);
                        times.push(t.elapsed());
                        assert!(prover.verify_kind(b.quote, &public, &proof), "proof verifies");
                    }
                    times
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let tx_chain = ctx;

    let mut kinds: BTreeMap<Kind, usize> = BTreeMap::new();
    let mut done = 0usize;
    let send = |ops: Vec<nd_settle::model::SlotWitness>, b: &mut Batcher, kinds: &mut BTreeMap<Kind, usize>| {
        for w in &ops {
            *kinds.entry(w.kind).or_default() += 1;
        }
        b.push(ops);
        while let Some(x) = b.next_full() {
            tx_chain.send(x.clone()).expect("chain checker alive");
            if !no_prove {
                tx.send(x).expect("prover alive");
            }
        }
    };
    let mut r = Rng::new(2026);
    let mut fair = 100_000f64;
    let start_tick = h.tick;
    let wall = Instant::now();
    let mut entries = 0usize;
    for ms in 0..seconds * 1_000 {
        let u = r.below(1_000);
        if u < 50 {
            fair += 1.0;
        } else if u < 100 {
            fair -= 1.0;
        }
        let tick = start_tick + 1 + ms;
        let mut body: Option<(AccountId, Vec<Action>, bool)> = None;
        if ms % 100 == 0 {
            let mid = fair as u64;
            let spec = LadderSpec {
                rpi_bid: mid - 2,
                rpi_ask: mid + 2,
                rpi_size: 3,
                ..ladder(mid - 3, mid + 3, 2, 5, 10)
            };
            body = Some((
                1,
                vec![
                    Action::SetLadder(spec),
                    Action::DeadMan {
                        timeout_ms: Some(1_000),
                    },
                ],
                false,
            ));
        } else if r.below(1_000) < 3 {
            let side = if r.below(2) == 0 { Side::Bid } else { Side::Ask };
            let px = if side == Side::Bid {
                fair as u64 + 8
            } else {
                fair as u64 - 8
            };
            body = Some((2, vec![ioc(side, px, 1 + r.below(15))], false));
        } else if r.below(1_000) < 3 {
            let side = if r.below(2) == 0 { Side::Bid } else { Side::Ask };
            let px = if side == Side::Bid {
                fair as u64 + 20
            } else {
                fair as u64 - 20
            };
            body = Some((3, vec![ioc(side, px, 1 + r.below(8))], true));
        }
        let entry_body = match body {
            Some((acct, actions, retail)) => EntryBody::Tx(h.signed(acct, actions, retail)),
            None if h.engine.next_due().is_some_and(|d| d < tick) => EntryBody::Tick,
            None => continue,
        };
        let dt = tick - h.tick;
        h.apply(dt, entry_body);
        entries += 1;
        for e in &h.log[done..] {
            let mut ev = Vec::new();
            replay.apply(e, &mut ev).expect("replay");
            let ops = s.ingest(e, &ev);
            send(ops, &mut batcher, &mut kinds);
        }
        done = h.log.len();
    }
    if let Some(x) = batcher.flush(&mut s) {
        tx_chain.send(x.clone()).expect("chain checker alive");
        if !no_prove {
            tx.send(x).expect("prover alive");
        }
    }
    drop(tx);
    drop(tx_chain);
    let market_secs = seconds as f64;
    let engine_wall = wall.elapsed();
    let times: Vec<Duration> = handles
        .into_iter()
        .flat_map(|h| h.join().expect("prover thread"))
        .collect();
    let proving_wall = started.elapsed();
    let constraints = chain.join().expect("chain thread");
    let total_ops: usize = kinds.values().sum();
    let batches = total_ops.div_ceil(k);
    let prove_total = proving_wall;

    let label = if no_prove { "unproven" } else { "proven" };
    println!("\nMarket: {seconds} s, {entries} log entries, {total_ops} {label} ops, {batches} batches of {k}");
    println!("  ops by kind: {kinds:?}");
    println!("  ops per market second: {:.1}", total_ops as f64 / market_secs);
    println!(
        "Circuit: {constraints} constraints per batch ({} per slot)",
        constraints / k.max(1)
    );
    if !times.is_empty() {
        let per_batch = prove_total / times.len() as u32;
        let ops_per_sec = k as f64 / per_batch.as_secs_f64();
        let latency: Duration = times.iter().sum::<Duration>() / times.len() as u32;
        println!(
            "Proving ({workers} at once): {:.2?} of wall time per batch ({latency:.1?} each), {:.2} ops/s proven, all {} proofs verified and chained",
            per_batch,
            ops_per_sec,
            times.len()
        );
        let ratio = (total_ops as f64 / market_secs) / ops_per_sec;
        println!(
            "  proving needs {:.1}x real time for this market ({:.0} s of proving for {seconds} s of trading)",
            ratio,
            prove_total.as_secs_f64()
        );
    }
    println!("Engine and model wall time: {engine_wall:.1?}");
    let _ = F::from(0u64);
}
