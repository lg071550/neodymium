use std::fs::{self, File};
use std::io::BufWriter;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use nd_crypto::{Keypair, sign_system_tx, sign_user_tx, to_hex};
use nd_types::*;
use nd_v0_node::{log, sequencer::Sequencer};

const MARKET: MarketId = 1;
const RETAIL_BASE_ID: AccountId = 1000;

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
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }
    fn chance(&mut self, p: f64) -> bool {
        ((self.next() >> 11) as f64 / (1u64 << 53) as f64) < p
    }
    fn side(&mut self) -> Side {
        if self.below(2) == 0 { Side::Bid } else { Side::Ask }
    }
}

struct Actor {
    id: AccountId,
    key: Keypair,
    nonce: u64,
}

impl Actor {
    fn new(id: AccountId, label: &str) -> Self {
        Self {
            id,
            key: Keypair::from_seed(label.as_bytes()),
            nonce: 0,
        }
    }
    fn tx(&mut self, actions: Vec<Action>, gateway: Option<&Keypair>) -> Tx {
        self.nonce += 1;
        Tx::User(sign_user_tx(
            &self.key,
            UserTxBody {
                account: self.id,
                nonce: self.nonce,
                actions,
            },
            gateway,
        ))
    }
}

fn order(side: Side, price: Price, qty: Qty, tif: TimeInForce, order_type: OrderType) -> Action {
    Action::Place(NewOrder {
        market: MARKET,
        side,
        price,
        qty,
        tif,
        order_type,
        stp: StpMode::CancelMaker,
        client_id: 0,
    })
}

struct Args {
    batches: u64,
    batch_us: u64,
    out: PathBuf,
    seed: u64,
}

fn parse_args() -> Args {
    let mut a = Args {
        batches: 5000,
        batch_us: 2000,
        out: PathBuf::from("data"),
        seed: 0x5eed_cafe,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut val = || it.next().unwrap_or_else(|| panic!("{flag} needs a value"));
        match flag.as_str() {
            "--batches" => a.batches = val().parse().expect("--batches"),
            "--batch-us" => a.batch_us = val().parse().expect("--batch-us"),
            "--out" => a.out = PathBuf::from(val()),
            "--seed" => a.seed = val().parse().expect("--seed"),
            other => panic!("unknown flag {other}; flags: --batches N --batch-us N --out DIR --seed N"),
        }
    }
    a
}

fn pct(sorted: &[Duration], p: usize) -> Duration {
    if sorted.is_empty() {
        Duration::ZERO
    } else {
        sorted[(sorted.len() - 1) * p / 100]
    }
}

#[derive(Default)]
struct Stats {
    txs: u64,
    events: u64,
    fills: u64,
    volume: u64,
    retail_fills: u64,
    retail_qty: u64,
    rpi_fills: u64,
    rpi_qty: u64,
    rpi_improvement_tick_lots: u64,
    mmp_triggers: u64,
    dead_man_triggers: u64,
    post_only_rejects: u64,
    rejected: u64,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args();
    fs::create_dir_all(&args.out)?;
    let log_path = args.out.join("batches.bin");
    let mut out = BufWriter::new(File::create(&log_path)?);
    let mut rng = Rng(args.seed | 1);

    let op_signer = Keypair::from_seed(b"testnet-operator");
    let gateway = Keypair::from_seed(b"retail-gateway");
    let mut seq = Sequencer::new(Keypair::from_seed(b"testnet-operator"));
    fs::write(args.out.join("operator.pub"), to_hex(&seq.operator_pubkey()))?;

    let mut mms: Vec<Actor> = (0..3).map(|i| Actor::new(1 + i, &format!("mm-{i}"))).collect();
    let mut hft: Vec<Actor> = (0..5).map(|i| Actor::new(100 + i, &format!("hft-{i}"))).collect();
    let mut retail: Vec<Actor> = (0..50)
        .map(|i| Actor::new(RETAIL_BASE_ID + i, &format!("retail-{i}")))
        .collect();

    let mut sys_nonce = 0;
    let mut sys = |action| {
        sys_nonce += 1;
        Tx::System(sign_system_tx(
            &op_signer,
            SystemTxBody {
                nonce: sys_nonce,
                action,
            },
        ))
    };
    seq.submit(sys(SystemAction::RegisterRetailGateway {
        pubkey: gateway.pubkey(),
    }));
    seq.submit(sys(SystemAction::CreateMarket(MarketConfig {
        id: MARKET,
        symbol: "BTC-USD-PERP".into(),
        maker_fee_bps: -1,
        taker_fee_bps: 5,
        rpi_min_improvement_ticks: 1,
    })));
    for a in mms.iter().chain(&hft).chain(&retail) {
        seq.submit(sys(SystemAction::RegisterAccount {
            account: a.id,
            pubkey: a.key.pubkey(),
        }));
        seq.submit(sys(SystemAction::Deposit {
            account: a.id,
            amount: 10_000_000_000_000,
        }));
    }
    let mut ts: Timestamp = 1_000_000;
    let (rec, _) = seq.seal(ts)?;
    log::write_record(&mut out, &rec)?;

    for mm in &mut mms {
        let mmp = MmpConfig {
            window_us: 10_000,
            qty_limit: 400,
            fill_limit: 0,
            freeze_us: 50_000,
        };
        let tx = mm.tx(
            vec![Action::SetMmp {
                market: MARKET,
                config: Some(mmp),
            }],
            None,
        );
        seq.submit(tx);
    }

    let mut mid: Price = 600_000;
    let mut stats = Stats::default();
    let mut exec_times = Vec::with_capacity(args.batches as usize);
    let mut commit_times = Vec::with_capacity(args.batches as usize);
    let wall = Instant::now();

    for b in 0..args.batches {
        ts += args.batch_us;
        match rng.below(10) {
            0 | 1 => mid -= 1,
            2 | 3 => mid += 1,
            _ => {}
        }
        let bbo_bid = seq.state().best_lit(MARKET, Side::Bid);
        let bbo_ask = seq.state().best_lit(MARKET, Side::Ask);

        for (i, mm) in mms.iter_mut().enumerate() {
            let disconnected = i == 2 && (1500..1600).contains(&(b % 2000));
            let frozen = seq.state().mmp.get(&(mm.id, MARKET)).is_some_and(|s| s.is_frozen(ts));
            if disconnected || frozen || !rng.chance(0.6) {
                continue;
            }
            let hs = 2 + i as u64;
            let mut actions = vec![
                Action::CancelAll { market: Some(MARKET) },
                Action::ScheduleCancelAll {
                    timeout_us: Some(20_000),
                },
            ];
            for lvl in 0..5 {
                actions.push(order(
                    Side::Bid,
                    mid - hs - lvl,
                    50,
                    TimeInForce::PostOnly,
                    OrderType::Limit,
                ));
                actions.push(order(
                    Side::Ask,
                    mid + hs + lvl,
                    50,
                    TimeInForce::PostOnly,
                    OrderType::Limit,
                ));
            }
            if i < 2 {
                actions.push(order(
                    Side::Bid,
                    mid - hs + 1,
                    30,
                    TimeInForce::PostOnly,
                    OrderType::Rpi,
                ));
                actions.push(order(
                    Side::Ask,
                    mid + hs - 1,
                    30,
                    TimeInForce::PostOnly,
                    OrderType::Rpi,
                ));
            }
            let tx = mm.tx(actions, None);
            seq.submit(tx);
        }

        for h in &mut hft {
            let side = rng.side();
            let (qty, reach) = if rng.chance(0.004) {
                (2_000, 30)
            } else if rng.chance(0.08) {
                (rng.range(10, 120), 10)
            } else {
                continue;
            };
            let price = if side == Side::Bid { mid + reach } else { mid - reach };
            let tx = h.tx(vec![order(side, price, qty, TimeInForce::Ioc, OrderType::Limit)], None);
            seq.submit(tx);
        }

        for _ in 0..3 {
            if !rng.chance(0.15) {
                continue;
            }
            let r = &mut retail[rng.below(50) as usize];
            let side = rng.side();
            let price = if side == Side::Bid { mid + 25 } else { mid - 25 };
            let qty = rng.range(1, 25);
            let tx = r.tx(
                vec![order(side, price, qty, TimeInForce::Ioc, OrderType::Limit)],
                Some(&gateway),
            );
            seq.submit(tx);
        }

        let (rec, t) = seq.seal(ts)?;
        exec_times.push(t.execute);
        commit_times.push(t.commit);
        stats.txs += rec.txs.len() as u64;
        stats.events += rec.events.len() as u64;
        for e in &rec.events {
            match &e.event {
                Event::Fill {
                    qty,
                    price,
                    rpi,
                    taker_account,
                    taker_side,
                    ..
                } => {
                    stats.fills += 1;
                    stats.volume += qty;
                    if *taker_account >= RETAIL_BASE_ID {
                        stats.retail_fills += 1;
                        stats.retail_qty += qty;
                    }
                    if *rpi {
                        stats.rpi_fills += 1;
                        stats.rpi_qty += qty;
                        let improvement = match taker_side {
                            Side::Bid => bbo_ask.map_or(0, |a| a.saturating_sub(*price)),
                            Side::Ask => bbo_bid.map_or(0, |b| price.saturating_sub(b)),
                        };
                        stats.rpi_improvement_tick_lots += improvement * qty;
                    }
                }
                Event::MmpTriggered { .. } => stats.mmp_triggers += 1,
                Event::DeadManTriggered { .. } => stats.dead_man_triggers += 1,
                Event::OrderCancelled {
                    reason: CancelReason::PostOnlyWouldCross,
                    ..
                } => stats.post_only_rejects += 1,
                Event::TxRejected { .. } | Event::ActionRejected { .. } => stats.rejected += 1,
                _ => {}
            }
        }
        log::write_record(&mut out, &rec)?;
    }
    drop(out);
    let wall = wall.elapsed();

    exec_times.sort();
    commit_times.sort();
    let engine_total: Duration = exec_times.iter().sum();
    let s = &stats;
    let sim_secs = (args.batches * args.batch_us) as f64 / 1e6;
    println!("Neodymium testnet simulation");
    println!(
        "  batches              {} ({} us interval, {sim_secs:.1}s simulated, {:.2?} wall)",
        args.batches, args.batch_us, wall
    );
    println!("  transactions         {}   events {}", s.txs, s.events);
    println!("  fills                {}   volume {} lots", s.fills, s.volume);
    println!(
        "  retail fills         {}   volume {} lots",
        s.retail_fills, s.retail_qty
    );
    println!(
        "  RPI fills            {}   volume {} lots   avg improvement {:.2} ticks/lot vs pre-batch lit BBO",
        s.rpi_fills,
        s.rpi_qty,
        if s.rpi_qty > 0 {
            s.rpi_improvement_tick_lots as f64 / s.rpi_qty as f64
        } else {
            0.0
        }
    );
    println!("  MMP triggers         {}", s.mmp_triggers);
    println!("  dead-man triggers    {}", s.dead_man_triggers);
    println!(
        "  post-only rejects    {}   other rejections {}",
        s.post_only_rejects, s.rejected
    );
    println!(
        "engine execute per batch   p50 {:?}  p99 {:?}  max {:?}",
        pct(&exec_times, 50),
        pct(&exec_times, 99),
        pct(&exec_times, 100)
    );
    println!(
        "commit (roots+sign)        p50 {:?}  p99 {:?}  max {:?}",
        pct(&commit_times, 50),
        pct(&commit_times, 99),
        pct(&commit_times, 100)
    );
    if engine_total > Duration::ZERO {
        println!(
            "engine throughput          {:.0} tx/s of engine time",
            s.txs as f64 / engine_total.as_secs_f64()
        );
    }
    println!(
        "log written to {}  ({} bytes)",
        log_path.display(),
        fs::metadata(&log_path)?.len()
    );
    println!(
        "verify with: cargo run --release --bin nd-verify -- --dir {}",
        args.out.display()
    );
    Ok(())
}
