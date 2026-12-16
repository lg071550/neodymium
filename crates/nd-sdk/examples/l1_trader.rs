use std::process::Command;
use std::time::{Duration, Instant};

use nd_sdk::{Node, SecretKey, Trader, limit};
use nd_types::*;

#[allow(dead_code)]
mod common;

fn session_key() -> SecretKey {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).expect("session entropy");
    SecretKey::from_seed(&seed)
}

fn best_price(node: &Node, market: MarketId, side: &str) -> common::Result<u64> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snap = node.markets()?;
        let book = snap["markets"]
            .as_array()
            .ok_or("missing markets")?
            .iter()
            .find(|m| m["id"] == market)
            .ok_or("unknown market")?;
        if let Some(price) = book[side][0][0].as_u64().filter(|price| *price > 0) {
            return Ok(price);
        }
        if Instant::now() >= deadline {
            return Err(format!("No {side} on market {market} after 20s. Check the local maker and oracle.").into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn cast(args: &[&str]) -> String {
    let out = Command::new(std::env::var("ND_CAST").unwrap_or_else(|_| "cast".into()))
        .args(args)
        .output()
        .expect("cast");
    assert!(out.status.success(), "cast {} failed", args[0]);
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn usdc_units(s: &str) -> u64 {
    s.split_whitespace().next().unwrap_or("0").parse().unwrap_or(0)
}

fn main() -> common::Result<()> {
    let data = std::env::args().nth(1).unwrap_or_else(|| "data/node".into());
    let base = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "http://127.0.0.1:8080".into());
    let node = Node::new(&base);
    let l1: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{data}/l1.json")).expect("l1.json")).expect("json");
    let (rpc, usdc, vault) = (
        l1["rpc"].as_str().unwrap(),
        l1["usdc"].as_str().unwrap(),
        l1["vault"].as_str().unwrap(),
    );
    let address: std::net::SocketAddr = rpc
        .trim_end_matches('/')
        .strip_prefix("http://")
        .expect("local Anvil RPC")
        .parse()
        .expect("expected an IP and port");
    assert!(
        address.ip().is_loopback() && cast(&["chain-id", "--rpc-url", rpc]) == "31337",
        "local Anvil only"
    );
    let mut eth_key = [0u8; 32];
    getrandom::fill(&mut eth_key).unwrap();
    let user_key = &format!("0x{}", hex::encode(eth_key));
    let user = cast(&["wallet", "address", "--private-key", user_key]);
    let user = user.as_str();
    cast(&["rpc", "--rpc-url", rpc, "anvil_setBalance", user, "0x8ac7230489e80000"]);
    let send = |to: &str, sig: &str, args: &[&str]| {
        let mut a = vec!["send", "--rpc-url", rpc, "--private-key", user_key, to, sig];
        a.extend_from_slice(args);
        cast(&a);
    };
    let balance = || {
        usdc_units(&cast(&[
            "call",
            "--rpc-url",
            rpc,
            usdc,
            "balanceOf(address)(uint256)",
            user,
        ]))
    };

    let key = session_key();
    let amount = 1_000_000_000u64;
    send(usdc, "mint(address,uint256)", &[user, &amount.to_string()]);
    send(usdc, "approve(address,uint256)", &[vault, &amount.to_string()]);
    let start = balance();
    send(
        vault,
        "deposit(uint256,uint8,bytes32)",
        &[&amount.to_string(), "0", &format!("0x{}", hex::encode(key.pubkey()))],
    );
    println!(
        "1. deposited $1,000 test USDC into the Vault on L1 (wallet balance {} -> {})",
        start,
        balance()
    );

    let t = Instant::now();
    let account = loop {
        let v: serde_json::Value = ureq::get(&format!("{base}/v1/owner/{}", user.trim_start_matches("0x")))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        if let Some(a) = v["account"].as_u64() {
            let acct = node.account(a as AccountId).unwrap();
            if acct["collateral"].as_i64().unwrap_or(0) > 0 {
                break a as AccountId;
            }
        }
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "the bridge did not credit the deposit"
        );
        std::thread::sleep(Duration::from_millis(300));
    };
    println!(
        "2. the bridge credited it: account {account}, after {:.1?}",
        t.elapsed()
    );

    let keys = node.account(account).unwrap()["keys"].clone();
    let slot = keys
        .as_array()
        .unwrap()
        .iter()
        .position(|k| k == &serde_json::json!(hex::encode(key.pubkey())))
        .expect("key registered") as u8;
    let mut me = Trader::new(&node, account, key, slot).expect("trader");
    let ask = best_price(&node, 1, "asks")?;
    let r = me.send(
        vec![limit(1, Side::Bid, ask.saturating_add(50), 10, TimeInForce::Ioc)],
        false,
    )?;
    common::wait_position(&me, 1, 10)?;
    let bid = best_price(&node, 1, "bids")?;
    me.send(
        vec![limit(1, Side::Ask, bid.saturating_sub(50).max(1), 10, TimeInForce::Ioc)],
        false,
    )?;
    common::wait_position(&me, 1, 0)?;
    let a = node.account(account).unwrap();
    println!(
        "3. bought and sold 0.01 BTC ({}): collateral now {} micro-USDC",
        nd_sdk::event_types(&r).join(","),
        a["collateral"]
    );

    let vault_addr: Address = hex::decode(vault.trim_start_matches("0x"))?
        .try_into()
        .map_err(|_| "invalid vault")?;
    let domain = nd_engine::owner::domain_separator(31337, &vault_addr);
    let withdrawal = nd_sdk::sign_owner(
        &eth_key,
        &domain,
        account,
        1,
        OwnerAction::Withdraw { amount: 500_000_000 },
    );
    let w = node.submit_owner(&withdrawal)?;
    if !nd_sdk::event_types(&w).iter().any(|e| e == "Withdrawal") {
        return Err(format!("owner withdrawal rejected: {w}").into());
    }
    println!("4. withdrew $500 on the exchange: {:?}", nd_sdk::event_types(&w));
    let t = Instant::now();
    loop {
        let c = usdc_units(&cast(&[
            "call",
            "--rpc-url",
            rpc,
            vault,
            "claimable(address)(uint256)",
            user,
        ]));
        if c > 0 {
            println!(
                "5. proven and credited by the Rollup after {:.1?}: claimable {c}",
                t.elapsed()
            );
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(300), "the withdrawal was not proven");
        std::thread::sleep(Duration::from_millis(500));
    }
    let before = balance();
    send(vault, "claim()", &[]);
    let after = balance();
    assert_eq!(after, before + 500_000_000);
    println!("6. claimed on L1: wallet balance {before} -> {after}");

    send(vault, "forcedWithdraw(uint8,uint256)", &["0", "100000000"]);
    let t = Instant::now();
    loop {
        let c = usdc_units(&cast(&[
            "call",
            "--rpc-url",
            rpc,
            vault,
            "claimable(address)(uint256)",
            user,
        ]));
        if c > 0 {
            println!(
                "7. forced withdrawal of $100 sent on L1, processed and proven after {:.1?}",
                t.elapsed()
            );
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(300),
            "the forced withdrawal was not proven"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    let before = balance();
    send(vault, "claim()", &[]);
    let after = balance();
    assert_eq!(after, before + 100_000_000);
    println!("8. claimed: wallet balance {before} -> {after}");

    let typed = serde_json::json!({
        "types": {
            "EIP712Domain": [{"name":"name","type":"string"},{"name":"version","type":"string"},{"name":"chainId","type":"uint256"},{"name":"verifyingContract","type":"address"}],
            "Withdraw": [{"name":"account","type":"uint32"},{"name":"nonce","type":"uint64"},{"name":"amount","type":"uint64"}]
        },
        "primaryType": "Withdraw",
        "domain": {"name":"Neodymium","version":"1","chainId":31337,"verifyingContract": vault},
        "message": {"account": account, "nonce": 2, "amount": 50_000_000u64}
    });
    let sig_hex = cast(&[
        "wallet",
        "sign",
        "--private-key",
        user_key,
        "--data",
        &typed.to_string(),
    ]);
    let sig: [u8; 65] = hex::decode(sig_hex.trim_start_matches("0x"))
        .unwrap()
        .try_into()
        .unwrap();
    let tx = OwnerTx {
        account,
        nonce: 2,
        action: OwnerAction::Withdraw { amount: 50_000_000 },
        sig,
    };
    let r = node.submit_owner(&tx).unwrap();
    assert!(
        nd_sdk::event_types(&r).contains(&"Withdrawal".to_string()),
        "wallet-signed withdrawal accepted: {r}"
    );
    println!("9. withdrawal signed by the owner wallet (EIP-712, via cast): accepted");
    let new_key = session_key();
    let tx = nd_sdk::sign_owner(
        &eth_key,
        &domain,
        account,
        3,
        OwnerAction::RegisterKey {
            key: new_key.pubkey(),
            scope: KeyScope::Trade,
            expiry: None,
        },
    );
    let r = node.submit_owner(&tx).unwrap();
    assert!(
        nd_sdk::event_types(&r).contains(&"KeyAdded".to_string()),
        "key registered: {r}"
    );
    let replay = node.submit_owner(&tx).unwrap();
    assert!(
        replay.to_string().contains("StaleNonce"),
        "a replayed owner tx is refused"
    );
    println!("10. new session key registered by the owner wallet (EIP-712, via the SDK); a replay is refused");
    Ok(())
}
