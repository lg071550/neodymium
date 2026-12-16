use nd_engine::{Engine, MemStore, VerifyAll, records::Genesis, store::Store};
use nd_settle::{
    model::Settlement,
    prove::{Batcher, Prover},
};
use std::{path::PathBuf, time::Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let data = PathBuf::from(args.next().ok_or("expected test log directory")?);
    let keys = PathBuf::from(args.next().ok_or("expected dev key directory")?);
    let skip: usize = args
        .next()
        .ok_or("expected number of batches to skip")?
        .to_string_lossy()
        .parse()?;
    let count: usize = args
        .next()
        .ok_or("expected number of batches to prove")?
        .to_string_lossy()
        .parse()?;
    let genesis: Genesis = borsh::from_slice(&std::fs::read(data.join("genesis.bin"))?)?;
    let mut engine = Engine::<MemStore, VerifyAll>::genesis(&genesis, VerifyAll);
    let markets = genesis.markets.iter().map(|m| m.id).collect::<Vec<_>>();
    let mut model = Settlement::genesis(&genesis);
    let mut cutter = Batcher::new(8, &model).dev(true);
    let prover = Prover::local(&keys, 8, true, false)?;
    prover.try_warm_up()?;
    let mut n = 0usize;
    let mut proved = 0;
    let mut sum = 0u128;
    let path = data.join("ingest.log");
    let scan = nd_node::logfile::scan(&path, |_, _, entry| {
        if proved == count {
            return Ok(());
        }
        let mut events = Vec::new();
        engine
            .apply(&entry, &mut events)
            .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
        cutter.push(model.ingest(&entry, &events));
        let accounts = nd_engine::ledger::all_account_ids(engine.store.globals().next_account);
        model
            .check_against(&mut engine, &markets, &accounts)
            .map_err(std::io::Error::other)?;
        while let Some(b) = cutter.next_full() {
            n += 1;
            if n <= skip {
                continue;
            }
            if proved == count {
                break;
            }
            let t = Instant::now();
            let z = prover.synthesize(&b);
            let synth = t.elapsed();
            let t = Instant::now();
            let proof = prover.prove_assignment(b.quote, &z);
            let compute = t.elapsed();
            if !prover.verify_kind(b.quote, &b.public_inputs(), &proof) {
                return Err(std::io::Error::other(format!("bad proof for batch {n}")));
            }
            sum += compute.as_micros();
            println!(
                "batch {n} quote={} synth_us={} compute_us={}",
                b.quote,
                synth.as_micros(),
                compute.as_micros()
            );
            proved += 1;
        }
        Ok(())
    })?;
    if scan.valid_len != path.metadata()?.len() || proved != count || proved == 0 {
        return Err("incomplete test log".into());
    }
    println!("{proved} verified, average proof time {} us", sum / proved as u128);
    Ok(())
}
