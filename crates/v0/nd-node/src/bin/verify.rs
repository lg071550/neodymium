use std::fs::{self, File};
use std::io::BufReader;
use std::path::PathBuf;
use std::time::Instant;

use nd_crypto::{event_leaf, from_hex, header_hash, merkle, to_hex, tx_leaf};
use nd_engine::{Replayer, commit};
use nd_types::*;
use nd_v0_node::log;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut dir = PathBuf::from("data");
    let mut tamper = false;
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--dir" => dir = PathBuf::from(it.next().expect("--dir needs a value")),
            "--tamper" => tamper = true,
            other => panic!("unknown flag {other}; flags: --dir DIR --tamper"),
        }
    }

    let op_bytes = from_hex(&fs::read_to_string(dir.join("operator.pub"))?).ok_or("operator.pub is not hex")?;
    let operator: PubKey = op_bytes.try_into().map_err(|_| "operator.pub must be 32 bytes")?;
    let mut records = log::read_records(&mut BufReader::new(File::open(dir.join("batches.bin"))?))?;
    println!("operator {}", to_hex(&operator));
    println!("loaded {} batches", records.len());

    if tamper {
        'outer: for rec in records.iter_mut() {
            for e in rec.events.iter_mut() {
                if let Event::Fill { qty, .. } = &mut e.event {
                    *qty += 1;
                    println!("TAMPER: changed a fill quantity in batch {}", rec.header.header.height);
                    break 'outer;
                }
            }
        }
    }

    let t0 = Instant::now();
    let mut replayer = Replayer::new(operator);
    let (mut txs, mut events) = (0usize, 0usize);
    for rec in &records {
        if let Err(e) = replayer.apply(rec) {
            println!("VERIFICATION FAILED: {e}");
            std::process::exit(1);
        }
        txs += rec.txs.len();
        events += rec.events.len();
    }
    println!(
        "OK: re-executed {} batches ({txs} txs, {events} events) in {:.2?}; every signature, tx root, event root and state root matches",
        records.len(),
        t0.elapsed()
    );
    println!("head header  {}", to_hex(&replayer.prev_header_hash));
    println!("state root   {}", to_hex(&replayer.state_root));

    let find_last = |want_rpi: bool| {
        records.iter().rev().find_map(|rec| {
            rec.events
                .iter()
                .position(|e| matches!(e.event, Event::Fill { rpi, .. } if rpi || !want_rpi))
                .map(|i| (rec, i))
        })
    };
    let found = find_last(true).or_else(|| find_last(false));
    if let Some((rec, i)) = found {
        let h = &rec.header.header;
        let ev = &rec.events[i];
        let proof = commit::prove_event(&rec.events, i).expect("index in range");
        assert!(merkle::verify(&h.event_root, &event_leaf(ev), &proof));
        println!(
            "\nreceipt for event #{i} in batch {} (header {}):",
            h.height,
            to_hex(&header_hash(h))
        );
        println!("  {:?}", ev.event);
        println!(
            "  event inclusion proof: {} hashes -> event_root {} OK",
            proof.steps.len(),
            to_hex(&h.event_root)
        );
        if ev.tx_index != NO_TX {
            let ti = ev.tx_index as usize;
            let tproof = commit::prove_tx(&rec.txs, ti).expect("tx index in range");
            assert!(merkle::verify(&h.tx_root, &tx_leaf(&rec.txs[ti]), &tproof));
            println!(
                "  causing tx #{ti} inclusion proof: {} hashes -> tx_root {} OK",
                tproof.steps.len(),
                to_hex(&h.tx_root)
            );
        }
    }
    Ok(())
}
