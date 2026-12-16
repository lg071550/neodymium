use std::collections::BTreeMap;

use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem};
use nd_engine::MemStore;
use nd_engine::records::{Genesis, MarketConfig, Params};
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_settle::circuit::BatchCircuit;
use nd_settle::model::{Kind, Settlement, SlotWitness};
use nd_settle::prove::{Batcher, Prover};
use nd_zk::F;

fn genesis_of(h: &Harness<MemStore>) -> Genesis {
    Genesis {
        params: Params::default(),
        markets: vec![MarketConfig::new(MARKET, "TEST-PERP")],
        frontend_keys: vec![h.frontend.pubkey()],
        pool_owner: [0; 20],
        pool_key: h.keys[0].pubkey(),
        pool_seed: 0,
        oracle_key: [0; 32],
        rules: h.genesis.rules,
    }
}

fn flow(seed: u64, steps: usize, k: usize) -> (Vec<BatchCircuit>, BTreeMap<Kind, usize>) {
    let mut h = Harness::<MemStore>::new(4);
    let g = genesis_of(&h);
    let mut s = Settlement::genesis(&g);
    let mut b = Batcher::new(k, &s).dev(true);
    let mut kinds = BTreeMap::new();
    let mut batches = Vec::new();
    let push =
        |b: &mut Batcher, ops: Vec<SlotWitness>, kinds: &mut BTreeMap<Kind, usize>, batches: &mut Vec<BatchCircuit>| {
            for w in &ops {
                *kinds.entry(w.kind).or_insert(0) += 1;
            }
            b.push(ops);
            while let Some(x) = b.next_full() {
                batches.push(x);
            }
        };
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&g, nd_engine::VerifyAll);
    let mut done = 0;
    let mut r = Rng::new(seed);
    for step in 0..=steps {
        if step > 0 {
            random_flow(&mut h, &mut r, 1, 4);
        }
        for e in &h.log[done..] {
            let mut ev = Vec::new();
            replay.apply(e, &mut ev).unwrap();
            let ops = s.ingest(e, &ev);
            push(&mut b, ops, &mut kinds, &mut batches);
        }
        done = h.log.len();
    }
    if let Some(x) = b.flush(&mut s) {
        batches.push(x);
    }
    (batches, kinds)
}

fn scenario(rounds: u64, k: usize) -> (Vec<BatchCircuit>, BTreeMap<Kind, usize>) {
    use nd_types::*;
    let mut h = Harness::<MemStore>::new(4);
    let g = genesis_of(&h);
    let mut s = Settlement::genesis(&g);
    let mut b = Batcher::new(k, &s).dev(true);
    let mut kinds = BTreeMap::new();
    let mut batches = Vec::new();
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&g, nd_engine::VerifyAll);
    let mut done = 0;
    let mut feed =
        |h: &Harness<MemStore>, s: &mut Settlement, b: &mut Batcher, done: &mut usize, extra: Vec<SlotWitness>| {
            let mut ops = extra;
            for e in &h.log[*done..] {
                let mut ev = Vec::new();
                replay.apply(e, &mut ev).unwrap();
                ops.extend(s.ingest(e, &ev));
            }
            *done = h.log.len();
            for w in &ops {
                *kinds.entry(w.kind).or_insert(0) += 1;
            }
            b.push(ops);
            while let Some(x) = b.next_full() {
                batches.push(x);
            }
        };
    feed(&h, &mut s, &mut b, &mut done, Vec::new());
    let mut r = Rng::new(77);
    let mut mid = 1_000u64;
    for round in 0..rounds {
        mid = if r.below(2) == 0 { mid + 1 } else { mid - 1 };
        let spec = LadderSpec {
            rpi_bid: mid - 2,
            rpi_ask: mid + 2,
            rpi_size: 3,
            ..ladder(mid - 3, mid + 3, 2, 4, 5)
        };
        h.submit(
            1,
            vec![
                Action::SetLadder(spec),
                Action::DeadMan {
                    timeout_ms: Some(5_000),
                },
            ],
            false,
        );
        if round % 3 == 0 {
            h.submit(
                2,
                vec![
                    Action::CancelAll { market: Some(MARKET) },
                    post(Side::Bid, mid - 4, 4),
                    post(Side::Ask, mid + 4, 4),
                    post(Side::Ask, mid + 5, 2),
                ],
                false,
            );
        }
        if round % 4 == 1
            && let Some(o) = h.engine.store.activity(2).and_then(|a| a.open_orders.first().copied())
        {
            h.submit(
                2,
                vec![Action::Amend {
                    market: MARKET,
                    order_id: o.id,
                    price: o.key.price(),
                    qty: 1,
                }],
                false,
            );
        }
        let taker_side = if r.below(2) == 0 { Side::Bid } else { Side::Ask };
        let reach = if taker_side == Side::Bid { mid + 12 } else { mid - 12 };
        match round % 5 {
            0 => h.submit(3, vec![ioc(taker_side, reach, 14)], false),
            1 => h.submit(4, vec![ioc(taker_side, reach, 4)], true),
            2 => h.submit(3, vec![fok(taker_side, reach, 500)], false),
            3 => h.submit(4, vec![gtc(taker_side, mid, 3)], false),
            _ => h.submit(3, vec![ioc(taker_side, reach, 25)], false),
        };
        let t = h.tick + 250;
        h.tick_to(t);
        feed(&h, &mut s, &mut b, &mut done, Vec::new());
    }
    if let Some(x) = b.flush(&mut s) {
        batches.push(x);
    }
    (batches, kinds)
}

fn check(b: &BatchCircuit) -> bool {
    let cs = ConstraintSystem::<F>::new_ref();
    b.clone().generate_constraints(cs.clone()).unwrap();
    cs.is_satisfied().unwrap()
}

#[test]
fn every_op_kind_satisfies_the_circuit() {
    let (batches, kinds) = flow(5, 120, 1);
    println!("ops by kind: {kinds:?}");
    let mut failures: BTreeMap<String, usize> = BTreeMap::new();
    let mut checked: BTreeMap<String, usize> = BTreeMap::new();
    for b in &batches {
        let w = &b.slots[0];
        let label = format!("{:?}/{:?}{}", w.kind, w.effect, if w.auth { "+auth" } else { "" });
        *checked.entry(label.clone()).or_default() += 1;
        if !check(b) {
            *failures.entry(label).or_default() += 1;
        }
    }
    println!("checked: {checked:?}");
    assert!(failures.is_empty(), "unsatisfied slots by kind: {failures:?}");
    for k in [
        Kind::Action,
        Kind::Remove,
        Kind::FillBook,
        Kind::FillLadder,
        Kind::TakerBegin,
        Kind::TakerEnd,
        Kind::LadderClear,
    ] {
        assert!(kinds.get(&k).copied().unwrap_or(0) > 0, "flow produced no {k:?}");
    }
}

#[test]
fn a_scripted_market_satisfies_the_circuit() {
    let (batches, kinds) = scenario(40, 1);
    println!("ops by kind: {kinds:?}");
    let mut failures: BTreeMap<String, usize> = BTreeMap::new();
    let mut checked: BTreeMap<String, usize> = BTreeMap::new();
    for b in &batches {
        let w = &b.slots[0];
        let label = format!(
            "{:?}/{:?}{}{}",
            w.kind,
            w.effect,
            if w.auth { "+auth" } else { "" },
            if w.absorb2 { "+2" } else { "" }
        );
        *checked.entry(label.clone()).or_default() += 1;
        if !check(b) {
            *failures.entry(label).or_default() += 1;
        }
    }
    println!("checked: {checked:?}");
    assert!(failures.is_empty(), "unsatisfied slots by kind: {failures:?}");
    assert!(kinds[&Kind::FillLadder] > 20, "ladder levels were swept");
    assert!(
        checked.keys().any(|l| l.ends_with("+2")),
        "two-action transactions were covered"
    );
}

#[test]
fn tampered_witnesses_are_rejected() {
    let (batches, _) = scenario(12, 1);
    let find = |k: Kind| {
        batches
            .iter()
            .find(|b| b.slots[0].kind == k)
            .cloned()
            .unwrap_or_else(|| panic!("no {k:?}"))
    };
    let mut b = find(Kind::FillBook);
    b.slots[0].qty += 1;
    assert!(!check(&b), "fill size tampered");
    let mut b = batches.iter().find(|b| b.slots[0].auth).cloned().unwrap();
    b.slots[0].msg += F::from(1u64);
    assert!(!check(&b), "signature over a different message");
    let mut b = find(Kind::FillLadder);
    b.root_out += F::from(1u64);
    assert!(!check(&b), "wrong final root");
    let mut b = find(Kind::Action);
    b.regs_out.tx_left += 1;
    assert!(!check(&b), "wrong carried registers");
}

#[test]
fn a_real_groth16_proof_of_a_multi_slot_batch() {
    let k = 4;
    let (batches, _) = flow(13, 40, k);
    let p = Prover::setup(k, true);
    let b = batches
        .iter()
        .find(|b| {
            b.slots
                .iter()
                .any(|w| w.kind == Kind::FillLadder || w.kind == Kind::FillBook)
        })
        .cloned()
        .unwrap_or_else(|| batches[batches.len() / 2].clone());
    assert!(check(&b));
    let public = b.public_inputs();
    let proof = p.prove(b);
    assert!(p.verify(&public, &proof));
    let mut wrong = public.clone();
    wrong[2] += F::from(1u64);
    assert!(
        !p.verify(&wrong, &proof),
        "the proof does not verify for another final root"
    );
}

#[test]
#[ignore]
fn diagnose_failures() {
    let (batches, _) = flow(5, 120, 1);
    for b in &batches {
        if check(b) {
            continue;
        }
        let w = &b.slots[0];
        let r = &w.regs_before;
        println!(
            "\n{:?}/{:?} flag={} rest={} book={} head={} | taker id={} side={} limit={} rem={} tif={} fills={} retail={} | qty={} oa={:?} oc={:?}",
            w.kind,
            w.effect,
            w.end_flag,
            w.rest,
            w.book,
            w.head,
            r.tk_id,
            r.tk_side,
            r.tk_limit,
            r.tk_rem,
            r.tk_tif,
            r.tk_fills,
            r.tk_retail,
            w.qty,
            w.oa,
            w.oc
        );
        for (j, l) in w.ladders.iter().enumerate() {
            if let Some(l) = l {
                println!(
                    "  ladder {j}: acct={} bid_top={} ask_top={} step={} levels={} size={} bid(l={},u={}) ask(l={},u={}) rpi {}/{} left {}/{} prio={} top_ask={:?} top_bid={:?}",
                    l.account,
                    l.bid_top,
                    l.ask_top,
                    l.step,
                    l.levels,
                    l.size,
                    l.bid_level,
                    l.bid_used,
                    l.ask_level,
                    l.ask_used,
                    l.rpi_bid,
                    l.rpi_ask,
                    l.rpi_bid_left,
                    l.rpi_ask_left,
                    l.priority,
                    l.top(true, false),
                    l.top(false, false)
                );
            }
        }
        if let Some(n) = &w.lad_new {
            println!("  new ladder: {n:?}; action {:?}; levels {}", w.action, w.levels);
        }
    }
}

fn money_flows() -> Harness<MemStore> {
    use nd_types::*;
    let params = Params {
        pool_market_cap_x: 5,
        pool_inventory_cap_x: 10,
        pool_brake_loss: 5_000,
        pool_lockup_ms: 20_000,
        redeem_min_shares: 1,
        ..Params::default()
    };
    let market = MarketConfig {
        price_band_bps: 2_000,
        mark_clamp_bps: 2_000,
        basis_window: 4,
        ..MarketConfig::new(MARKET, "TEST-PERP")
    };
    let mut h = Harness::<MemStore>::build(6, market, params, 300);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: INSURANCE_ACCOUNT,
            amount: 2_000,
        }),
    );
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: POOL_ACCOUNT,
            amount: 2_000,
        }),
    );
    let key = h.keys[0].pubkey();
    let msg = |index, kind, owner: u8, amount| InboxMsg {
        index,
        kind,
        owner: [owner; 20],
        sub: 0,
        key,
        amount,
        arg: 0,
    };
    h.apply(1, EntryBody::Inbox(msg(1, InboxKind::Deposit, 0xa1, 5_000)));
    h.apply(1, EntryBody::Inbox(msg(2, InboxKind::Deposit, 0xa1, 700)));
    h.apply(1, EntryBody::Inbox(msg(3, InboxKind::ForcedWithdraw, 0xa1, 300)));
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 1,
            amount: 3_000,
        }),
    );
    h.submit(1, vec![Action::PoolDeposit { amount: 2_500 }], false);
    let mut r = Rng::new(21);
    let mut index = 100u64;
    for step in 0..1_500 {
        random_flow(&mut h, &mut r, 1, 6);
        if r.below(2) == 0 {
            index = match r.below(10) {
                0 => index.saturating_sub(3).max(60),
                1 => (index + 3).min(140),
                2..=4 => index.saturating_sub(1).max(60),
                5..=7 => (index + 1).min(140),
                _ => index,
            };
            h.oracle_update(50 + r.below(300), &[(MARKET, index)]);
        }
        for a in 1..=6 {
            if h.engine.margin(a).is_some_and(|m| m.equity < m.maintenance as i128) {
                h.liquidate(0, a);
            }
        }
        if step % 40 == 7 {
            let side = if r.below(2) == 0 { Side::Bid } else { Side::Ask };
            h.submit(
                2,
                vec![Action::Place(NewOrder {
                    kind: OrderKind::Market,
                    ..order(side, 500, 3, TimeInForce::Ioc)
                })],
                false,
            );
            let pos = h.engine.store.ledger(3).map_or(0, |l| l.position(MARKET));
            if pos != 0 {
                let close = if pos > 0 { Side::Ask } else { Side::Bid };
                let px = if pos > 0 { 1 } else { 10_000 };
                h.submit(
                    3,
                    vec![Action::Place(NewOrder {
                        reduce_only: true,
                        ..order(close, px, pos.unsigned_abs() + 5, TimeInForce::Ioc)
                    })],
                    false,
                );
            }
        }
        if r.below(40) == 0 {
            h.apply(
                0,
                EntryBody::Dev(DevAction::Withdraw {
                    account: 1 + r.below(6) as u32,
                    amount: 1 + r.below(200),
                }),
            );
        }
        match r.below(50) {
            0 => {
                h.submit(
                    1 + r.below(6) as u32,
                    vec![Action::PoolDeposit {
                        amount: 1 + r.below(100),
                    }],
                    false,
                );
            }
            1 => {
                let a = 1 + r.below(6) as u32;
                let held = h
                    .engine
                    .store
                    .holder(NLPV_VAULT_ID, a)
                    .map_or(0, |x| x.unlocked_shares(h.tick));
                h.submit(
                    a,
                    vec![Action::PoolRedeem {
                        shares: 1 + r.below(held.max(1)),
                    }],
                    false,
                );
            }
            _ => {}
        }
    }
    h
}

#[test]
#[ignore = "generates local keys and checks the public inputs in Forge"]
fn stream_money_flows_match_solidity() {
    use nd_settle::{
        da,
        solidity::fr_bytes,
        stream::{self, Authorizer, LOCAL, wire::Batch},
    };
    use sha3::{Digest, Keccak256};
    use std::{fs, path::Path};
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts");
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).unwrap();
    let dir = std::env::temp_dir().join(format!("nd-stream-{}", hex::encode(id)));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::create_dir(dir.join("test")).unwrap();
    for entry in fs::read_dir(src.join("src")).unwrap() {
        let entry = entry.unwrap();
        if entry.path().extension().is_some_and(|ext| ext == "sol") {
            fs::copy(entry.path(), dir.join("src").join(entry.file_name())).unwrap();
        }
    }
    fs::copy(src.join("foundry.toml"), dir.join("foundry.toml")).unwrap();
    let h = money_flows();
    let mut s = Settlement::stream_genesis(&h.genesis);
    let mut replica = s.tree.clone();
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
    let mut batcher = Batcher::new(LOCAL.slots, &s).dev(true);
    let prover = Authorizer::local(&dir.join("keys"), LOCAL, true).unwrap();
    let mut kinds = BTreeMap::<Kind, usize>::new();
    let mut count = 0;
    let mut emit = |c: BatchCircuit| {
        let b = Batch::from_slots(c.slots).unwrap();
        assert_eq!((b.root_in, b.root_out), (c.root_in, c.root_out));
        let z = b.trace(LOCAL).unwrap().assignment().unwrap();
        let public = &z[1..=LOCAL.inputs()];
        let proof = prover.prove(&z);
        assert!(prover.verify(public, &proof), "batch {count}");
        if count == 0 {
            let action = 7 * LOCAL.signatures;
            let balance = action + 11 * LOCAL.actions;
            let history = balance + 7 * LOCAL.balances;
            for i in [
                4,
                action + 2,
                balance + 4,
                history,
                history + 1,
                history + 2,
                history + 3,
            ] {
                let mut changed = public.to_vec();
                changed[i] += nd_zk::F::from(1u64);
                assert!(!prover.verify(&changed, &proof), "changed public input {i}");
            }
            assert!(!prover.verify(&public[1..], &proof));
        }
        let mut data = Vec::new();
        for x in [
            b.root_in,
            stream::commitment(&b.regs_in),
            b.regs_in.inbox,
            b.regs_in.outbox,
            b.root_out,
            stream::commitment(&b.regs_out),
            b.regs_out.inbox,
            b.regs_out.outbox,
        ] {
            data.extend(fr_bytes(&x));
        }
        let mut hash = Keccak256::new();
        for x in public {
            hash.update(fr_bytes(x));
        }
        data.extend(hash.finalize());
        let wire = b.encode().unwrap();
        data.extend((wire.len() as u32).to_be_bytes());
        data.extend(&wire);
        let da = da::DaBatch {
            proof_seq: count + 1,
            inbox_from: 0,
            inbox_to: 0,
            root_prev: fr_bytes(&b.root_in),
            root_next: fr_bytes(&b.root_out),
            records: da::collect_dirty_leaves(&b.slots),
            outbox: vec![],
        };
        data.extend((da.records.len() as u32).to_be_bytes());
        data.extend(&da::encode_batch_da(&da)[da::DA_HEADER_LEN..]);
        assert_eq!(
            da::apply_da_to_tree(&mut replica, &da::encode_stream_da(&da, &wire)).unwrap(),
            b.root_out
        );
        fs::write(dir.join(format!("test/{count}.bin")), data).unwrap();
        count += 1;
        for w in &b.slots {
            *kinds.entry(w.kind).or_default() += 1;
        }
    };
    for e in &h.log {
        let mut ev = Vec::new();
        replay.apply(e, &mut ev).unwrap();
        batcher.push(s.ingest(e, &ev));
        while let Some(c) = batcher.next_full() {
            emit(c);
        }
    }
    if let Some(c) = batcher.flush(&mut s) {
        emit(c);
    }
    assert_eq!(replica.root(), s.root());
    println!("{count} Groth16 proofs, kinds {kinds:?}");
    for k in [
        Kind::Inbox,
        Kind::Debit,
        Kind::DebitCheck,
        Kind::Transfer,
        Kind::PosMove,
        Kind::SysBegin,
        Kind::OraclePrice,
        Kind::OracleEnd,
    ] {
        assert!(kinds.contains_key(&k), "missing {k:?}");
    }
    let mut test = String::from(
        r#"
pragma solidity ^0.8.20;
import {StreamMachine} from "../src/StreamMachine.sol";
import {StreamRecords} from "../src/StreamRecords.sol";
import {PoseidonHasher} from "../src/Vault.sol";
interface Fixtures {
    function readFileBinary(string calldata path) external view returns (bytes memory);
    function toString(uint256 i) external pure returns (string memory);
}
contract StreamVectors {
    Fixtures constant vm = Fixtures(address(uint160(uint256(keccak256("hevm cheat code")))));
    StreamMachine m;
    PoseidonHasher hasher;
    function setUp() public {
        hasher = new PoseidonHasher();
        m = new StreamMachine(address(hasher));
    }
    function check(uint256 i, uint256 end) internal view {
        for (; i < end; i++) {
            bytes memory row = vm.readFileBinary(string.concat("test/", vm.toString(i), ".bin"));
            this.compare(row);
        }
    }
    function compare(bytes calldata row) external view {
        (uint256[4] memory a, uint256[4] memory b, bytes32 expected) =
            abi.decode(row[:288], (uint256[4],uint256[4],bytes32));
        uint256 end = 292 + uint32(bytes4(row[288:292]));
        (uint256[] memory inputs, uint256[] memory writes) = m.evaluate(row[292:end], a, b);
        StreamRecords.check(row[end+4:], uint32(bytes4(row[end:end+4])), writes, hasher);
        require(keccak256(abi.encodePacked(inputs)) == expected, "different public inputs");
    }
"#,
    );
    for first in (0..count).step_by(20) {
        test.push_str(&format!(
            "function test_vectors_{first}() public view {{ check({first},{}); }}\n",
            (first + 20).min(count)
        ));
    }
    test.push('}');
    fs::write(dir.join("test/StreamVectors.t.sol"), test).unwrap();
    let forge = std::env::var_os("ND_REDEMPTION_FORGE").unwrap_or_else(|| "forge".into());
    let status = std::process::Command::new(forge)
        .current_dir(&dir)
        .args(["test", "--offline", "--match-contract", "StreamVectors", "-j", "2"])
        .status()
        .unwrap();
    assert!(status.success(), "fixtures at {}", dir.display());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_money_flows_satisfy_the_circuit() {
    let h = money_flows();
    let mut s = Settlement::genesis(&h.genesis);
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
    let mut b = Batcher::new(1, &s).dev(true);
    let mut batches = Vec::new();
    for e in &h.log {
        let mut ev = Vec::new();
        replay.apply(e, &mut ev).unwrap();
        b.push(s.ingest(e, &ev));
        while let Some(x) = b.next_full() {
            batches.push(x);
        }
    }
    let new_kinds = [
        Kind::Inbox,
        Kind::Debit,
        Kind::DebitCheck,
        Kind::Transfer,
        Kind::PosMove,
        Kind::SysBegin,
    ];
    let mut checked: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures: BTreeMap<String, usize> = BTreeMap::new();
    for (i, x) in batches.iter().enumerate() {
        let w = &x.slots[0];
        let market_or_reduce = w.kind == Kind::TakerBegin && w.parked.tif >= 4;
        let pool_shares = w.kind == Kind::Action && (w.action[0] == 14 || w.action[0] == 15);
        if !(new_kinds.contains(&w.kind)
            || market_or_reduce
            || pool_shares
            || (w.kind == Kind::TakerEnd && w.regs_before.tk_reduce == 1)
            || i % 60 == 0)
        {
            continue;
        }
        let label = format!(
            "{:?}{}",
            w.kind,
            if market_or_reduce {
                "/market-or-reduce"
            } else if pool_shares {
                "/pool-shares"
            } else {
                ""
            }
        );
        *checked.entry(label.clone()).or_default() += 1;
        if !check(x) {
            *failures.entry(label).or_default() += 1;
        }
    }
    println!("checked: {checked:?}");
    assert!(failures.is_empty(), "unsatisfied: {failures:?}");
    let inbox: Vec<_> = batches.iter().filter(|x| x.slots[0].kind == Kind::Inbox).collect();
    assert!(
        inbox.iter().any(|x| x.slots[0].create && x.slots[0].addkey),
        "a deposit created an account with its key"
    );
    for x in inbox {
        let mut p = x.clone();
        p.dev = false;
        assert!(check(&p), "the production circuit accepts every inbox slot");
    }
    for k in new_kinds {
        assert!(
            checked.keys().any(|l| l.starts_with(&format!("{k:?}"))),
            "the flow produced no {k:?}"
        );
    }
    assert!(
        checked.contains_key("TakerBegin/market-or-reduce"),
        "market or reduce-only orders were covered"
    );
    assert!(
        checked.contains_key("Action/pool-shares"),
        "pool deposits and redemptions were covered"
    );
    let find = |k: Kind| batches.iter().find(|x| x.slots[0].kind == k).cloned().unwrap();
    let mut x = find(Kind::Transfer);
    x.slots[0].amount_s += 1;
    assert!(!check(&x), "a transfer that is not zero-sum");
    let mut x = find(Kind::Debit);
    x.regs_out.outbox += F::from(1u64);
    assert!(!check(&x), "a withdrawal to someone else");
    let mut x = find(Kind::Inbox);
    x.slots[0].amount += 1;
    assert!(!check(&x), "a deposit that differs from the L1 inbox");
}

#[test]
fn the_quote_circuit_agrees_with_the_full_one() {
    let (batches, _) = scenario(30, 1);
    let quotes: Vec<_> = batches.iter().filter(|b| b.quote).cloned().collect();
    assert!(quotes.len() > 20, "the market produced requote batches");
    for b in &quotes {
        assert!(check(b), "quote circuit");
        let mut full = b.clone();
        full.quote = false;
        assert!(check(&full), "the full circuit accepts the same batch");
    }
    let mut b = quotes
        .iter()
        .find(|b| b.slots[0].effect == nd_settle::model::Effect::LadderSet && b.slots[0].auth)
        .cloned()
        .unwrap();
    b.slots[0].msg += F::from(1u64);
    assert!(!check(&b), "a requote with a bad signature");
    let mut b = quotes
        .iter()
        .find(|b| b.slots[0].effect == nd_settle::model::Effect::LadderSet)
        .cloned()
        .unwrap();
    b.regs_out.counter += 1;
    assert!(!check(&b), "wrong carried registers");
    let size = |b: &BatchCircuit| {
        let cs = ConstraintSystem::<F>::new_ref();
        b.clone().generate_constraints(cs.clone()).unwrap();
        cs.num_constraints()
    };
    let q = quotes.iter().find(|b| b.slots[0].auth).unwrap();
    let mut f = q.clone();
    f.quote = false;
    println!(
        "one requote slot: {} constraints in the quote circuit, {} in the full circuit",
        size(q),
        size(&f)
    );
    assert!(
        size(q) * 3 < size(&f) * 2,
        "the quote circuit is at least a third smaller"
    );
}

#[test]
fn shared_order_and_ladder_hashes_bind_the_same_state_as_the_full_circuit() {
    use nd_settle::model::Effect;
    use nd_types::{Action, Side};
    let mut h = Harness::<MemStore>::new(2);
    h.tx(
        1,
        vec![
            post(Side::Ask, 1003, 10),
            post(Side::Ask, 1001, 10),
            post(Side::Ask, 1002, 10),
            post(Side::Ask, 1004, 10),
        ],
    );
    h.tx(2, vec![Action::SetLadder(ladder(990, 1010, 2, 4, 10))]);
    h.tx(2, vec![Action::ClearLadder { market: MARKET }]);
    h.tx(1, vec![Action::CancelAll { market: Some(MARKET) }]);
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
    let mut s = Settlement::genesis(&h.genesis);
    let mut b = Batcher::new(1, &s).dev(true);
    let mut batches = Vec::new();
    for entry in &h.log {
        let mut events = Vec::new();
        replay.apply(entry, &mut events).unwrap();
        b.push(s.ingest(entry, &events));
        while let Some(batch) = b.next_full() {
            if batch.quote {
                assert!(check(&batch));
                let mut full = batch.clone();
                full.quote = false;
                assert!(check(&full));
            }
            batches.push(batch);
        }
    }
    let find = |test: fn(&SlotWitness) -> bool| batches.iter().find(|x| test(&x.slots[0])).unwrap();
    let first = find(|w| w.effect == Effect::Post && w.auth);
    assert!(!first.quote);
    assert!(check(first));
    let middle = find(|w| w.effect == Effect::Post && w.has_next && !w.at_head);
    assert!(middle.quote);
    {
        use ark_snark::SNARK;
        use ark_std::rand::{SeedableRng, rngs::StdRng};
        let prover = Prover::setup(1, false);
        for (i, batch) in [
            middle,
            find(|w| w.kind == Kind::Remove),
            find(|w| w.kind == Kind::LadderClear),
            middle,
        ]
        .into_iter()
        .enumerate()
        {
            let mut rng = StdRng::seed_from_u64(4721 + i as u64);
            let proof = prover.prove_with_rng(batch, &mut rng.clone());
            let expected =
                ark_groth16::Groth16::<ark_bn254::Bn254>::prove(&prover.quote.pk, batch.clone(), &mut rng).unwrap();
            assert_eq!(proof, expected);
            assert!(prover.verify_kind(true, &batch.public_inputs(), &proof));
            let mut wrong = batch.public_inputs();
            wrong[2] += F::from(1u64);
            assert!(!prover.verify_kind(true, &wrong, &proof));
        }
    }
    for change in [
        (|w: &mut SlotWitness| w.oa.price += 1) as fn(&mut SlotWitness),
        |w| w.ob.next += 1,
        |w| w.oc.price += 1,
        |w| w.next_slot += 1,
        |w| w.leaves[2].path[0][1] += F::from(1u64),
        |w| w.leaves[1].new += F::from(1u64),
        |w| w.leaves[0].index ^= 1,
        |w| w.at_head = true,
        |w| w.has_next = false,
    ] {
        let mut forged = middle.clone();
        change(&mut forged.slots[0]);
        assert!(!check(&forged));
    }
    let mut removed = find(|w| w.kind == Kind::Remove).clone();
    assert!(removed.quote);
    removed.regs_out.rm_id += 1;
    assert!(!check(&removed));
    let mut clear = find(|w| w.kind == Kind::LadderClear).clone();
    assert!(clear.quote);
    clear.slots[0].lad_j = (clear.slots[0].lad_j + 1) % nd_settle::LADDERS;
    assert!(!check(&clear));
    let mut changed = middle.clone();
    changed.root_out += F::from(1u64);
    assert!(!check(&changed));
    let mut unsupported = middle.clone();
    unsupported.slots[0].leaves[3].new += F::from(1u64);
    assert!(!nd_settle::circuit::quote_op(&unsupported.slots[0]));
    assert!(unsupported.synthesize_assignment().is_err());
}

#[test]
fn many_markets_with_their_own_qptl_satisfy_the_circuit() {
    use nd_types::*;
    let markets: Vec<MarketConfig> = (1..=27)
        .map(|id| MarketConfig {
            quote_per_tick_lot: match id {
                13 => 7,
                27 => 100,
                _ => 1,
            },
            ..MarketConfig::new(id, "M")
        })
        .collect();
    let mut h = Harness::<MemStore>::build_markets(4, markets, Params::default(), 1_000_000_000_000);
    let mut s = Settlement::genesis(&h.genesis);
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
    let mut b = Batcher::new(1, &s).dev(true);
    let mut batches = Vec::new();
    let mut done = 0usize;
    let place = |market: u16, side: Side, price: u64, qty: u64, tif: TimeInForce| {
        Action::Place(NewOrder {
            market,
            ..order(side, price, qty, tif)
        })
    };
    let mut round = |h: &mut Harness<MemStore>,
                     s: &mut Settlement,
                     b: &mut Batcher,
                     batches: &mut Vec<BatchCircuit>,
                     who: u32,
                     actions: Vec<Action>| {
        h.submit(who, actions, false);
        let t = h.tick + 500;
        h.tick_to(t);
        for e in &h.log[done..] {
            let mut ev = Vec::new();
            replay.apply(e, &mut ev).unwrap();
            b.push(s.ingest(e, &ev));
            while let Some(x) = b.next_full() {
                batches.push(x);
            }
        }
        done = h.log.len();
    };
    let spec = LadderSpec {
        market: 27,
        ..ladder(990, 1_010, 2, 4, 5)
    };
    round(&mut h, &mut s, &mut b, &mut batches, 1, vec![Action::SetLadder(spec)]);
    round(
        &mut h,
        &mut s,
        &mut b,
        &mut batches,
        2,
        vec![place(13, Side::Ask, 500, 4, TimeInForce::PostOnly)],
    );
    round(
        &mut h,
        &mut s,
        &mut b,
        &mut batches,
        4,
        vec![place(5, Side::Ask, 300, 3, TimeInForce::PostOnly)],
    );
    round(
        &mut h,
        &mut s,
        &mut b,
        &mut batches,
        3,
        vec![place(13, Side::Bid, 500, 4, TimeInForce::Ioc)],
    );
    round(
        &mut h,
        &mut s,
        &mut b,
        &mut batches,
        3,
        vec![place(27, Side::Bid, 1_010, 3, TimeInForce::Ioc)],
    );
    round(
        &mut h,
        &mut s,
        &mut b,
        &mut batches,
        3,
        vec![place(5, Side::Bid, 300, 3, TimeInForce::Ioc)],
    );
    assert_eq!((s.position(3, 13), s.position(3, 27), s.position(3, 5)), (4, 3, 3));
    assert_eq!(s.account(3).unwrap().open, 3, "three open positions");
    round(
        &mut h,
        &mut s,
        &mut b,
        &mut batches,
        4,
        vec![place(5, Side::Bid, 300, 3, TimeInForce::PostOnly)],
    );
    round(
        &mut h,
        &mut s,
        &mut b,
        &mut batches,
        3,
        vec![place(5, Side::Ask, 300, 3, TimeInForce::Ioc)],
    );
    assert_eq!((s.position(3, 5), s.account(3).unwrap().open), (0, 2));
    s.check_against(&mut h.engine, &[5, 13, 27], &[0, 1, 2, 3, 4])
        .expect("the model matches the engine across markets");
    assert_eq!(s.account(2).unwrap().collateral, 1_000_000_000_000 + 4 * 500 * 7);
    let mut failures = BTreeMap::<String, usize>::new();
    let mut kinds = BTreeMap::<Kind, usize>::new();
    for x in &batches {
        *kinds.entry(x.slots[0].kind).or_default() += 1;
        if !check(x) {
            *failures.entry(format!("{:?}", x.slots[0].kind)).or_default() += 1;
        }
    }
    assert!(failures.is_empty(), "unsatisfied: {failures:?}");
    for k in [Kind::FillBook, Kind::FillLadder, Kind::TakerEnd] {
        assert!(kinds.get(&k).copied().unwrap_or(0) >= 1, "{k:?} happened");
    }
    let fill_in = |m: u64| {
        batches
            .iter()
            .find(|x| x.slots[0].kind == Kind::FillBook && x.slots[0].book / 4 == m)
            .cloned()
            .unwrap()
    };
    let mut x = fill_in(13);
    x.slots[0].mk.qptl = 1;
    assert!(!check(&x), "the market leaf commits the qptl");
    let mut x = fill_in(13);
    x.slots[0].pos_old += 1;
    assert!(!check(&x), "the position leaf commits the size");
    let mut x = batches
        .iter()
        .find(|x| x.slots[0].kind == Kind::TakerEnd && x.slots[0].book / 4 == 27)
        .cloned()
        .unwrap();
    x.slots[0].leaves[0].index = nd_settle::position_index(x.slots[0].account, 13);
    assert!(!check(&x), "the position leaf is the taker's own, in the market");
}

#[test]
fn the_v3_rules_satisfy_the_circuit() {
    check_review_rules(nd_engine::records::RULES_V3);
}

#[test]
fn the_v5_rules_satisfy_the_circuit() {
    check_review_rules(nd_engine::records::RULES_V5);
}

fn check_review_rules(rules: u32) {
    use nd_engine::Engine;
    use nd_types::*;
    let params = Params {
        adl_max_ops: 0,
        ..Params::default()
    };
    let mut h = Harness::<MemStore>::build_rules(8, vec![MarketConfig::new(MARKET, "TEST-PERP")], params, 1_000, rules);
    let credit = |h: &mut Harness<MemStore>, account, amount| {
        h.apply(0, EntryBody::Dev(DevAction::Credit { account, amount }));
    };
    credit(&mut h, 2, 10_000_000);
    credit(&mut h, POOL_ACCOUNT, 100);
    credit(&mut h, INSURANCE_ACCOUNT, 100);
    for a in 5..=8 {
        credit(&mut h, a, 10_000_000);
    }
    let mut s = Settlement::genesis(&h.genesis);
    let mut replay = Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
    let mut b = Batcher::new(1, &s).dev(true);
    let mut batches = Vec::new();
    let mut events = Vec::new();
    let mut done = 0usize;
    let mut feed = |h: &Harness<MemStore>, replay: &mut Engine<MemStore, nd_engine::VerifyAll>| {
        for e in &h.log[done..] {
            let mut ev = Vec::new();
            replay.apply(e, &mut ev).unwrap();
            b.push(s.ingest(e, &ev));
            events.extend(ev.into_iter().map(|r| r.event));
            while let Some(x) = b.next_full() {
                batches.push(x);
            }
        }
        done = h.log.len();
    };

    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 200)]);
    h.tx(4, vec![ioc(Side::Bid, 100, 200)]);
    h.oracle_update(1, &[(MARKET, 91)]);
    h.liquidate(1, 4);
    h.oracle_update(1, &[(MARKET, 100)]);
    feed(&h, &mut replay);

    h.tx(1, vec![post(Side::Ask, 100, 100)]);
    h.tx(3, vec![Action::SetLadder(ladder(0, 101, 1, 4, 10))]);
    h.oracle_update(1, &[(MARKET, 150)]);
    h.tx(2, vec![ioc(Side::Bid, 157, 200)]);
    feed(&h, &mut replay);

    for a in [2, 5, 6, 7] {
        h.tx(a, vec![Action::SetLadder(ladder(149, 151, 1, 1, 1))]);
    }
    h.tx(8, vec![Action::SetLadder(ladder(148, 152, 1, 3, 50))]);
    for a in [2, 5, 6, 7, 8] {
        h.tx(a, vec![Action::ClearLadder { market: MARKET }]);
    }
    feed(&h, &mut replay);

    h.tx(6, vec![post(Side::Ask, 150, 10)]);
    h.tx(5, vec![ioc(Side::Bid, 150, 10)]);
    h.tx(6, vec![post(Side::Bid, 145, 20)]);
    h.tx(
        5,
        vec![Action::PlaceTrigger {
            order: NewOrder {
                reduce_only: true,
                ..order(Side::Ask, 1, 10, TimeInForce::Ioc)
            },
            trigger_price: 146,
            above: false,
        }],
    );
    h.oracle_update(1, &[(MARKET, 144)]);
    h.tick_to(h.tick + 500);
    feed(&h, &mut replay);

    h.tx(8, vec![post(Side::Ask, 144, 10)]);
    h.tx(7, vec![ioc(Side::Bid, 144, 10)]);
    for g in [h.engine.store.globals_mut(), replay.store.globals_mut()] {
        g.owners.push((([7; 20], 0), 7));
        g.owners.sort_unstable();
    }
    h.tick_to(h.tick + 3_000);
    assert!(h.engine.is_stale(MARKET));
    let index = h.engine.store.globals().inbox_count + 1;
    h.apply(
        1,
        EntryBody::Inbox(InboxMsg {
            index,
            kind: InboxKind::ForcedClose,
            owner: [7; 20],
            sub: 0,
            key: [0; 32],
            amount: 0,
            arg: MARKET as u32,
        }),
    );
    h.tick_to(h.tick + 500);
    assert_eq!(h.position(7), 0, "the forced close ran on the stale market");
    feed(&h, &mut replay);
    if let Some(x) = b.flush(&mut s) {
        batches.push(x);
    }

    let saw = |f: &dyn Fn(&Event) -> bool| events.iter().any(f);
    assert!(saw(&|e| matches!(e, Event::LossSocialized { .. })), "E11 happened");
    assert!(saw(&|e| matches!(
        e,
        Event::OrderCancelled {
            reason: CancelReason::MakerMargin,
            ..
        }
    )));
    assert!(saw(&|e| matches!(
        e,
        Event::LadderCleared {
            reason: CancelReason::MakerMargin,
            ..
        }
    )));
    assert!(saw(&|e| matches!(
        e,
        Event::LadderCleared {
            reason: CancelReason::Evicted,
            ..
        }
    )));
    assert_eq!(h.position(5), 0, "the clamped stop closed account 5");

    let mut failures: BTreeMap<String, usize> = BTreeMap::new();
    let mut checked: BTreeMap<String, usize> = BTreeMap::new();
    for x in &batches {
        let label = format!("{:?}", x.slots[0].kind);
        *checked.entry(label.clone()).or_default() += 1;
        if !check(x) {
            *failures.entry(label).or_default() += 1;
        }
    }
    println!("checked: {checked:?}");
    assert!(failures.is_empty(), "unsatisfied: {failures:?}");
    for k in ["Transfer", "PosMove", "SysBegin", "Remove", "LadderClear", "FillLadder"] {
        assert!(checked.contains_key(k), "no {k} slot");
    }
}
