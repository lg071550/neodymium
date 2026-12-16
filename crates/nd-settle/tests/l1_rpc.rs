use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nd_engine::testkit::{Harness, MARKET, ioc, ladder};
use nd_engine::{Engine, MemStore, VerifyAll};
use nd_settle::circuit::BatchCircuit;
use nd_settle::l1::{self, Rpc, Sender};
use nd_settle::model::Settlement;
use nd_settle::prove::{Batcher, Prover};
use nd_settle::solidity;
use nd_types::{Action, Side};

fn tool(name: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok()?;
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let candidates = [PathBuf::from(&home).join(".foundry").join("bin").join(&exe)];
    if let Some(p) = candidates.into_iter().find(|p| p.exists()) {
        return Some(p);
    }
    Command::new(name)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .filter(|s| s.success())
        .map(|_| PathBuf::from(name))
}

fn root_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn trading_batches(k: usize) -> Vec<BatchCircuit> {
    let mut h = Harness::<MemStore>::new(2);
    let mut replay = Engine::<MemStore, VerifyAll>::genesis(&h.genesis, VerifyAll);
    let mut state = Settlement::genesis(&h.genesis);
    let mut cursor = 0;
    let mut replay_new = |h: &Harness<MemStore>, state: &mut Settlement| {
        let mut ops = Vec::new();
        for entry in &h.log[cursor..] {
            let mut events = Vec::new();
            replay.apply(entry, &mut events).unwrap();
            ops.extend(state.ingest(entry, &events));
            state.check_against(&mut replay, &[MARKET], &[0, 1, 2]).unwrap();
        }
        cursor = h.log.len();
        ops
    };
    replay_new(&h, &mut state);
    let mut b = Batcher::new(k, &state);
    let mut result = Vec::new();
    for (id, action) in [
        (1, Action::SetLadder(ladder(999, 1001, 2, 4, 10))),
        (2, ioc(Side::Bid, 1001, 3)),
        (1, Action::SetLadder(ladder(1000, 1002, 2, 4, 10))),
    ] {
        h.tx(id, vec![action]);
        b.push(replay_new(&h, &mut state));
        let x = b.flush(&mut state).expect("a state-changing batch");
        assert_eq!(b.pending(), 0);
        assert_ne!(x.root_in, x.root_out);
        assert_eq!(x.root_out, state.root());
        assert_eq!(x.regs_out.hash(), state.regs.hash());
        result.push(x);
    }
    assert_eq!((h.position(1), h.position(2)), (-3, 3));
    assert_eq!(result.iter().map(|b| b.quote).collect::<Vec<_>>(), [true, false, true]);
    assert!(
        result[1]
            .slots
            .iter()
            .any(|w| w.kind == nd_settle::model::Kind::FillLadder)
    );
    result
}

#[test]
fn current_rules_cut_linked_quote_fill_and_requote_batches() {
    for pair in trading_batches(8).windows(2) {
        assert_eq!(pair[0].root_out, pair[1].root_in);
        assert_eq!(pair[0].regs_out.hash(), pair[1].regs_in.hash());
    }
}

#[test]
fn the_calldata_is_what_cast_encodes() {
    let Some(cast) = tool("cast") else {
        eprintln!("skipped: cast is not installed");
        return;
    };
    use ark_ec::AffineRepr;
    let proof = ark_groth16::Proof {
        a: ark_bn254::G1Affine::generator(),
        b: ark_bn254::G2Affine::generator(),
        c: ark_bn254::G1Affine::generator(),
    };
    let ws = [([0xab; 20], 123u64), ([0x01; 20], 4_000_000u64)];
    for payload in [vec![0x4e, 0x44, 0x44, 0x41, 0x02, 0x99], vec![7u8; 64], Vec::new()] {
        let mine = l1::submit_batch_with_da_calldata(
            &l1::BatchCalldata {
                quote: true,
                proof: &proof,
                root_out: "11",
                regs_out: "22",
                inbox_out: "33",
                inbox_index: 5,
                outbox_out: "44",
                ws: &ws,
            },
            &payload,
        );
        let (a, b, c) = solidity::proof_calldata(&proof);
        let wlist = format!(
            "[(0x{},123),(0x{},4000000)]",
            hex::encode([0xab; 20]),
            hex::encode([0x01; 20])
        );
        let out = Command::new(&cast)
            .args(["calldata", l1::SUBMIT_BATCH_WITH_DA, "true"])
            .arg(format!("[{},{}]", a[0], a[1]))
            .arg(format!("[[{},{}],[{},{}]]", b[0][0], b[0][1], b[1][0], b[1][1]))
            .arg(format!("[{},{}]", c[0], c[1]))
            .arg("(11,22,33,5,44)")
            .arg(wlist)
            .arg(format!("0x{}", hex::encode(&payload)))
            .output()
            .expect("cast calldata");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let theirs = String::from_utf8_lossy(&out.stdout)
            .trim()
            .trim_start_matches("0x")
            .to_string();
        assert_eq!(hex::encode(&mine), theirs, "payload of {} bytes", payload.len());
    }
}

struct Anvil(Child);
impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("port")
        .local_addr()
        .expect("addr")
        .port()
}

struct TestContracts(PathBuf);

impl TestContracts {
    fn new(prover: &Prover) -> Self {
        use std::fs;
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).unwrap();
        let dest = std::env::temp_dir().join(format!("nd-rpc-{}", hex::encode(id)));
        fs::create_dir(&dest).unwrap();
        let project = Self(dest);
        let src = root_dir().join("contracts");
        fs::copy(src.join("foundry.toml"), project.0.join("foundry.toml")).unwrap();
        let dir = project.0.join("src");
        fs::create_dir(&dir).unwrap();
        for entry in fs::read_dir(src.join("src")).unwrap() {
            let entry = entry.unwrap();
            if entry.path().extension().is_some_and(|ext| ext == "sol") {
                fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
            }
        }
        for (name, key) in [("SettlementVerifier", &prover.full), ("QuoteVerifier", &prover.quote)] {
            fs::write(
                dir.join(format!("{name}.sol")),
                solidity::verifier_contract(&key.pk.vk, name, true),
            )
            .unwrap();
        }
        project
    }
}

impl Drop for TestContracts {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn deploy(dir: &std::path::Path, forge: &PathBuf, rpc: &str, contract: &str, args: &[String]) -> String {
    const DEPLOYER: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
    let mut cmd = Command::new(forge);
    cmd.current_dir(dir).args([
        "create",
        "--rpc-url",
        rpc,
        "--unlocked",
        "--from",
        DEPLOYER,
        "--broadcast",
        contract,
    ]);
    if !args.is_empty() {
        cmd.arg("--constructor-args").args(args);
    }
    let out = cmd.output().expect("forge create");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    text.lines()
        .find_map(|l| l.strip_prefix("Deployed to: "))
        .unwrap_or_else(|| {
            panic!(
                "forge create {contract}: {text} {}",
                String::from_utf8_lossy(&out.stderr)
            )
        })
        .trim()
        .to_string()
}

#[test]
fn pipelined_batches_land_in_order_on_anvil() {
    let (Some(anvil), Some(forge)) = (tool("anvil"), tool("forge")) else {
        eprintln!("skipped: anvil and forge are not installed");
        return;
    };
    let port = free_port();
    let url = format!("http://127.0.0.1:{port}");
    let _chain = Anvil(
        Command::new(anvil)
            .args(["--port", &port.to_string(), "--block-time", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("anvil"),
    );
    let rpc = Rpc::new(&url);
    let t = Instant::now();
    while rpc.call("eth_chainId", serde_json::json!([])).is_err() {
        assert!(t.elapsed() < Duration::from_secs(30), "anvil did not start");
        std::thread::sleep(Duration::from_millis(100));
    }

    let k = 8;
    let batches = trading_batches(k);
    let groot = solidity::fr(&batches[0].root_in);
    let gregs = solidity::fr(&batches[0].regs_in.hash());
    let mut prover = Prover::setup(k, false);

    if std::env::var_os("ND_COMPARE_PROOFS").is_some() {
        use ark_snark::SNARK;
        use ark_std::rand::{SeedableRng, rngs::StdRng};
        prover.try_warm_up().unwrap();
        for (i, batch) in batches.iter().chain(batches.iter().rev()).enumerate() {
            let keys = if batch.quote { &prover.quote } else { &prover.full };
            let mut rng = StdRng::seed_from_u64(100 + i as u64);
            let optimized = prover.prove_with_rng(batch, &mut rng);
            let mut rng = StdRng::seed_from_u64(100 + i as u64);
            let reference = ark_groth16::Groth16::<ark_bn254::Bn254>::prove(&keys.pk, batch.clone(), &mut rng).unwrap();
            assert_eq!(optimized, reference);
            assert!(prover.verify_kind(batch.quote, &batch.public_inputs(), &optimized));
            eprintln!("batch {i}: {} proof equals arkworks", prover.backend(batch.quote));
        }
    }
    let contracts = TestContracts::new(&prover);
    let deploy = |forge, rpc, contract: &str, args: &[String]| deploy(&contracts.0, forge, rpc, contract, args);
    let proofs: Vec<_> = batches
        .iter()
        .map(|x| (x.public_inputs(), prover.prove(x.clone())))
        .collect();
    for (x, (public, proof)) in batches.iter().zip(&proofs) {
        assert!(prover.verify_kind(x.quote, public, proof));
        assert!(!prover.verify_kind(!x.quote, public, proof));

        assert_eq!(public.len(), 8);
        assert!(!prover.verify_kind(x.quote, &public[..7], proof));
        for i in 0..public.len() {
            let mut different = public.clone();
            different[i] += nd_zk::F::from(1u64);
            assert!(
                !prover.verify_kind(x.quote, &different, proof),
                "changed public input {i}"
            );
        }
    }

    const OP: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
    let usdc = deploy(&forge, &url, "src/TestUSDC.sol:TestUSDC", &[]);

    let vault = deploy(
        &forge,
        &url,
        "src/Vault.sol:Vault",
        &[usdc, OP.into(), OP.into(), "300".into(), "600".into(), "0".into()],
    );
    let verifier = deploy(&forge, &url, "src/SettlementVerifier.sol:SettlementVerifier", &[]);
    let qverifier = deploy(&forge, &url, "src/QuoteVerifier.sol:QuoteVerifier", &[]);
    let vk = |addr: &str| rpc.eth_call(addr, &l1::selector("vkHash()")).expect("vkHash");
    let (vkh, qvkh) = (vk(&verifier), vk(&qverifier));
    let rollup = deploy(
        &forge,
        &url,
        "src/Rollup.sol:Rollup",
        &[
            verifier,
            qverifier,
            vault.clone(),
            groot,
            gregs,
            "0".into(),
            "0".into(),
            "0".into(),
            vkh,
            qvkh,
        ],
    );
    let addr_word = |a: &str| {
        [
            &[0u8; 12][..],
            &hex::decode(a.trim_start_matches("0x")).expect("address"),
        ]
        .concat()
    };
    let set_rollup = [&l1::selector("setRollup(address)")[..], &addr_word(&rollup)].concat();
    rpc.send_unlocked(OP, &vault, &set_rollup, Duration::from_secs(30))
        .expect("setRollup");
    let mut one = [0u8; 32];
    one[31] = 1;
    let set_prover = [&l1::selector("setProver(address,bool)")[..], &addr_word(OP), &one].concat();
    rpc.send_unlocked(OP, &rollup, &set_prover, Duration::from_secs(30))
        .expect("setProver");
    rpc.send_unlocked(OP, &vault, &l1::selector("finishSetup()"), Duration::from_secs(30))
        .expect("finishSetup");

    let calldata = |seq: u64, x: &nd_settle::circuit::BatchCircuit, proof| {
        let root_out = solidity::fr(&x.root_out);
        let regs_out = solidity::fr(&x.regs_out.hash());
        let inbox_out = solidity::fr(&x.regs_out.inbox);
        let outbox_out = solidity::fr(&x.regs_out.outbox);
        let da = nd_settle::da::encode_batch_da(&nd_settle::da::DaBatch {
            proof_seq: seq,
            inbox_from: 0,
            inbox_to: 0,
            root_prev: solidity::fr_bytes(&x.root_in),
            root_next: solidity::fr_bytes(&x.root_out),
            records: nd_settle::da::collect_dirty_leaves(&x.slots),
            outbox: Vec::new(),
        });
        l1::submit_batch_with_da_calldata(
            &l1::BatchCalldata {
                quote: x.quote,
                proof,
                root_out: &root_out,
                regs_out: &regs_out,
                inbox_out: &inbox_out,
                inbox_index: 0,
                outbox_out: &outbox_out,
                ws: &[],
            },
            &da,
        )
    };
    let mut sender = Sender::new(rpc.clone(), OP, &rollup, 3);
    let mut done = Vec::new();
    for (i, (x, (_, proof))) in batches.iter().zip(&proofs).enumerate() {
        let seq = i as u64 + 1;
        done.extend(sender.send(seq, calldata(seq, x, proof), 0));
    }
    done.extend(sender.drain());
    assert_eq!(
        done.iter().map(|d| (d.tag, d.result.is_ok())).collect::<Vec<_>>(),
        vec![(1, true), (2, true), (3, true)],
        "{done:?}"
    );
    let call = |sig: &str| rpc.eth_call(&rollup, &l1::selector(sig)).expect("call");
    assert_eq!(
        u64::from_str_radix(call("batches()").trim_start_matches("0x"), 16).unwrap(),
        3
    );
    assert_eq!(
        call("root()").trim_start_matches("0x"),
        hex::encode(solidity::fr_bytes(&batches[2].root_out))
    );

    assert_eq!(
        rpc.view_word(&rollup, "regsHash()").unwrap(),
        solidity::fr_bytes(&batches[2].regs_out.hash())
    );
    rpc.check_verifiers(&rollup, &prover).unwrap();
    std::mem::swap(&mut prover.full, &mut prover.quote);
    assert!(
        rpc.check_verifiers(&rollup, &prover)
            .unwrap_err()
            .contains("verifierVkHash")
    );

    let mut done = sender.send(9, calldata(1, &batches[0], &proofs[0].1), 0);
    done.extend(sender.drain());
    assert!(
        done.len() == 1 && done[0].result.is_err(),
        "a replayed batch is refused: {done:?}"
    );
}
