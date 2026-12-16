use nd_sdk::{Node, SecretKey, Trader};
use nd_types::MarketId;
use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn funded(node: &Node) -> Result<Trader> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| format!("random seed: {e}"))?;
    let trader = Trader::register(node, SecretKey::from_seed(&seed))?;
    node.credit(trader.account, 50_000_000_000)?;
    Ok(trader)
}

#[allow(dead_code)]
pub fn wait_position(trader: &Trader, market: MarketId, expected: i64) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let a = trader.node.account(trader.account)?;
        let positions = a["positions"].as_array().ok_or("missing positions")?;
        let actual = match positions.iter().find(|p| p["market"] == market) {
            Some(p) => p["size"].as_i64().ok_or("missing position size")?,
            None => 0,
        };
        if actual == expected {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "account {} expected {expected} lots, got {actual}. Inspect fills before retrying.",
                trader.account
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
