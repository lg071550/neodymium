use nd_engine::{Engine, MemStore, VerifyAll, records::Genesis, store::Store};
use nd_settle::model::Settlement;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, Instant},
};

fn audit_stream(
    b: &[nd_settle::model::SlotWitness],
    row: &serde_json::Value,
    batch: u64,
    inbox: &mut u32,
    tree: &mut nd_zk::smt::Smt,
) -> std::io::Result<()> {
    use nd_settle::{da, l1, solidity::fr_bytes, stream};
    use std::io::Error;
    let first = b.first().ok_or_else(|| Error::other("empty batch"))?;
    let last = b.last().unwrap();
    let root_prev = fr_bytes(&stream::path_root(&first.leaves[0], false));
    let root_next = fr_bytes(&stream::path_root(last.leaves.last().unwrap(), true));
    let regs_in = fr_bytes(&stream::commitment(&first.regs_before));
    let regs_out = fr_bytes(&stream::commitment(&last.regs_after));
    let count = b.iter().filter(|w| w.kind == nd_settle::model::Kind::Inbox).count() as u32;
    let da = da::DaBatch {
        proof_seq: batch,
        inbox_from: *inbox,
        inbox_to: *inbox + count,
        root_prev,
        root_next,
        records: da::collect_dirty_leaves(b),
        outbox: l1::withdrawals(b),
    };
    let wire = stream::wire::encode(b).map_err(Error::other)?;
    let bytes = da::encode_stream_da(&da, &wire);
    for (field, expected) in [
        ("prev_root", root_prev),
        ("new_root", root_next),
        ("prev_regs", regs_in),
        ("new_regs", regs_out),
        ("da_hash", da::da_hash(&bytes)),
    ] {
        if row[field] != format!("0x{}", hex::encode(expected)) {
            return Err(Error::other(format!(
                "stream batch {batch}: independent {field} mismatch"
            )));
        }
    }
    da::apply_da_to_tree(tree, &bytes).map_err(Error::other)?;
    *inbox += count;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(std::env::args_os().nth(1).ok_or("expected a copied node directory")?);
    let genesis: Genesis = borsh::from_slice(&std::fs::read(dir.join("genesis.bin"))?)?;
    let markets = genesis.markets.iter().map(|m| m.id).collect::<Vec<_>>();
    let mut engine = Engine::<MemStore, VerifyAll>::genesis(&genesis, VerifyAll);
    let stream = std::env::args().any(|a| a == "--stream")
        || std::fs::read(dir.join("l1.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|v| v["settlement_version"] == 16);
    let mut model = if stream {
        Settlement::stream_genesis(&genesis)
    } else {
        Settlement::genesis(&genesis)
    };
    let mut batcher = nd_settle::prove::Batcher::new(8, &model);
    let mut packed = 0usize;
    let audit = std::env::args().skip_while(|x| x != "--audit-stream").nth(1);
    let audit: serde_json::Value = if let Some(path) = audit {
        if !stream {
            return Err("stream settlement expected".into());
        }
        serde_json::from_slice(&std::fs::read(path)?)?
    } else {
        serde_json::json!({"batches":[],"samples":[]})
    };
    let rows = audit["batches"].as_array().ok_or("missing batches")?;
    let samples = audit["samples"].as_array().ok_or("missing samples")?;
    let mut row = 0usize;
    let mut proof_ops = vec![];
    let mut inbox = 0u32;
    let mut tree = model.tree.clone();
    let mut arrivals = vec![];
    let mut waits = vec![];
    let path = dir.join("ingest.log");
    let len = path.metadata()?.len();
    let stats = std::env::args().any(|a| a == "--workload");
    let bound = |flag: &str, fallback| -> Result<u64, Box<dyn std::error::Error>> {
        let mut args = std::env::args().skip(2);
        Ok(if args.any(|a| a == flag) {
            args.next().ok_or("missing sequence bound")?.parse()?
        } else {
            fallback
        })
    };
    let lo = bound("--after", 0)?;
    let hi = bound("--through", u64::MAX)?;
    let settled = bound("--settled-through", hi)?;
    if hi < lo || settled > hi {
        return Err("invalid workload range".into());
    }
    let mut first_waiting = None;
    let mut settled_signed = 0u64;
    let mut settled_places = 0u64;
    let mut full = 0;
    let mut quote = 0;

    let mut prefix = 0usize;
    let mut slots = BTreeMap::<String, usize>::new();
    let mut actions = BTreeMap::<String, usize>::new();
    let mut signed = 0u64;
    let mut first = None;
    let mut last = 0;
    let mut engine_time = Duration::ZERO;
    let mut model_time = Duration::ZERO;
    let mut parity_time = Duration::ZERO;
    let scan = nd_node::logfile::scan(&path, |_, _, entry| {
        let measured = stats && entry.seq > lo && entry.seq <= hi;
        let start = Instant::now();
        let mut events = vec![];
        engine
            .apply(&entry, &mut events)
            .map_err(|e| std::io::Error::other(format!("seq {} {e:?}", entry.seq)))?;
        let after_engine = Instant::now();
        let ops = model.ingest(&entry, &events);
        if row < rows.len() {
            for op in &ops {
                if row == rows.len() {
                    break;
                }
                let report = &rows[row];
                proof_ops.push(op.clone());
                if report["op_count"] == proof_ops.len() {
                    if report["batch"] != row + 1 || report["l1"] != true || report["quote"] != false {
                        return Err(std::io::Error::other("invalid stream report"));
                    }
                    audit_stream(&proof_ops, report, row as u64 + 1, &mut inbox, &mut tree)?;
                    proof_ops.clear();
                    row += 1;
                }
            }
        }
        if !ops.is_empty() {
            arrivals.push((entry.seq, entry.tick));
        }
        while let Some(sample) = samples.get(waits.len()) {
            if sample["head_seq"] != entry.seq {
                break;
            }
            let last = sample["proven_seq"]
                .as_u64()
                .ok_or_else(|| std::io::Error::other("missing proven_seq"))?;
            let i = arrivals.partition_point(|(seq, _)| *seq <= last);
            waits.push(arrivals.get(i).map_or(0, |(_, tick)| entry.tick.saturating_sub(*tick)));
        }
        if stats && entry.seq <= lo {
            prefix += ops.len();
        }
        if measured {
            engine_time += after_engine.duration_since(start);
            model_time += after_engine.elapsed();
            first.get_or_insert(entry.tick);
            last = entry.tick;
            if entry.seq > settled && !ops.is_empty() {
                first_waiting.get_or_insert(entry.tick);
            }
            if let nd_types::EntryBody::Tx(tx) = &entry.body {
                signed += 1;
                settled_signed += u64::from(entry.seq <= settled);
                for a in &tx.body.actions {
                    let name = match a {
                        nd_types::Action::Place(_) => {
                            settled_places += u64::from(entry.seq <= settled);
                            "place"
                        }
                        nd_types::Action::SetLadder(_) => "ladder",
                        nd_types::Action::DeadMan { .. } => "heartbeat",
                        nd_types::Action::Cancel { .. } | nd_types::Action::CancelAll { .. } => "cancel",
                        _ => "other",
                    };
                    *actions.entry(name.into()).or_default() += 1;
                }
            }
            for op in &ops {
                let name = if op.kind == nd_settle::model::Kind::Action {
                    format!("Action.{:?}", op.effect)
                } else {
                    format!("{:?}", op.kind)
                };
                *slots.entry(name).or_default() += 1;
            }
            batcher.push(ops);
            while let Some(b) = batcher.next_full() {
                packed += b.slots.len();
                if b.quote {
                    quote += 1;
                } else {
                    full += 1;
                }
            }
        }
        let check_start = Instant::now();
        let accounts = nd_engine::ledger::all_account_ids(engine.store.globals().next_account);
        model
            .check_against(&mut engine, &markets, &accounts)
            .map_err(|e| std::io::Error::other(format!("first mismatch at seq {}: {e}", entry.seq)))?;
        if measured {
            parity_time += check_start.elapsed();
        }
        Ok(())
    })?;
    if row != rows.len() || waits.len() != samples.len() {
        return Err("incomplete replay of proof reports or samples".into());
    }
    if scan.valid_len != len {
        return Err("incomplete log tail".into());
    }
    if stats {
        if hi != u64::MAX && hi > scan.last_seq {
            return Err("range extends past the log".into());
        }
        println!(
            "{}",
            serde_json::json!({"duration_ms":last.saturating_sub(first.unwrap_or(0)),
            "replay_ms":{"engine":engine_time.as_millis(),"settlement":model_time.as_millis(),"check":parity_time.as_millis()},
            "sample_waits_ms":waits,"audited_batches":row,
            "oldest_wait_ms":last.saturating_sub(first_waiting.unwrap_or(last)),
            "settled_signed":settled_signed,"settled_places":settled_places,
            "prefix_slots":prefix,"packed_full":full,"packed_quote":quote,"partial":batcher.pending(),"packed_slots":packed,"stream":stream,
            "signed_txs":signed,"actions":actions,"total_slots":slots.values().sum::<usize>(),"slots":slots})
        );
    }
    println!(
        "native parity through seq {}, rules {} to {}, {} markets",
        scan.last_seq,
        genesis.rules,
        engine.rules(),
        markets.len()
    );
    Ok(())
}
