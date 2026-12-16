pub mod fast;
use nd_types::*;
pub use nd_zk::eddsa::SecretKey;
use serde_json::{Value, json};

#[derive(Debug)]
pub enum Error {
    Http(String),
    Node(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Http(e) => write!(f, "http: {e}"),
            Error::Node(e) => write!(f, "node: {e}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

fn http(e: impl std::fmt::Display) -> Error {
    Error::Http(e.to_string())
}

#[derive(Clone)]
pub struct Node {
    base: String,
    agent: ureq::Agent,
}

impl Node {
    pub fn new(base: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            agent: ureq::AgentBuilder::new().build(),
        }
    }

    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.agent = ureq::AgentBuilder::new().timeout(timeout).build();
        self
    }

    fn get(&self, path: &str) -> Result<Value> {
        self.agent
            .get(&format!("{}{path}", self.base))
            .call()
            .map_err(http)?
            .into_json()
            .map_err(http)
    }

    fn post_json(&self, path: &str, body: Value) -> Result<Value> {
        let mut req = self.agent.post(&format!("{}{path}", self.base));

        if path.starts_with("/v1/dev/")
            && let Ok(token) = std::env::var("ND_DEV_TOKEN")
        {
            req = req.set("x-nd-dev-token", token.trim());
        }
        req.send_json(body).map_err(http)?.into_json().map_err(http)
    }

    fn post_bytes(&self, path: &str, bytes: &[u8]) -> Result<Value> {
        self.agent
            .post(&format!("{}{path}", self.base))
            .set("content-type", "application/octet-stream")
            .send_bytes(bytes)
            .map_err(http)?
            .into_json()
            .map_err(http)
    }

    pub fn oracle(&self) -> Result<Value> {
        self.get("/v1/oracle")
    }

    pub fn markets(&self) -> Result<Value> {
        self.get("/v1/markets")
    }

    pub fn receipt(&self, seq: u64) -> Result<Value> {
        self.get(&format!("/v1/receipt/{seq}"))
    }

    pub fn proofs(&self) -> Result<Value> {
        self.get("/v1/proofs")
    }

    pub fn account(&self, account: AccountId) -> Result<Value> {
        self.get(&format!("/v1/account/{account}"))
    }

    pub fn history(&self, account: AccountId, limit: usize) -> Result<Value> {
        self.get(&format!("/v1/account/{account}/history?limit={limit}"))
    }

    pub fn vaults(&self) -> Result<Value> {
        self.get("/v1/vaults")
    }

    pub fn vault(&self, id: VaultId) -> Result<Value> {
        self.get(&format!("/v1/vault/{id}"))
    }

    pub fn vault_holder(&self, id: VaultId, account: AccountId) -> Result<Value> {
        self.get(&format!("/v1/vault/{id}/holders/{account}"))
    }

    pub fn vault_queue(&self, id: VaultId) -> Result<Value> {
        self.get(&format!("/v1/vault/{id}/queue"))
    }

    pub fn insurance(&self) -> Result<Value> {
        self.get("/v1/insurance")
    }

    pub fn submit(&self, tx: &SignedTx) -> Result<Value> {
        self.post_bytes("/v1/tx", &borsh::to_vec(tx).map_err(http)?)
    }

    pub fn cosign(&self, tx: &SignedTx) -> Result<FrontendSig> {
        let v = self.post_bytes("/v1/cosign", &borsh::to_vec(tx).map_err(http)?)?;
        let bytes = |name: &str| hex::decode(v[name].as_str().unwrap_or("")).map_err(http);
        Ok(FrontendSig {
            key: bytes("key")?.try_into().map_err(|_| Error::Node("bad key".into()))?,
            sig: bytes("sig")?.try_into().map_err(|_| Error::Node("bad sig".into()))?,
        })
    }

    pub fn create_account(&self, key: &PubKey) -> Result<AccountId> {
        let v = self.post_json("/v1/dev/account", json!({ "pubkey": hex::encode(key) }))?;
        v["events"]
            .as_array()
            .and_then(|es| es.iter().find(|e| e["type"] == "AccountCreated"))
            .and_then(|e| e["account"].as_u64())
            .map(|a| a as AccountId)
            .ok_or_else(|| Error::Node(format!("account not created: {v}")))
    }

    pub fn credit(&self, account: AccountId, amount: u64) -> Result<Value> {
        self.post_json("/v1/dev/credit", json!({ "account": account, "amount": amount }))
    }

    pub fn withdraw(&self, account: AccountId, amount: u64) -> Result<Value> {
        self.post_json("/v1/dev/withdraw", json!({ "account": account, "amount": amount }))
    }
}

pub struct Trader {
    pub node: Node,
    pub account: AccountId,
    pub key: SecretKey,
    pub slot: u8,
    pub nonce: u64,
    pub dead_man_ms: Option<u32>,
    last_sent: std::time::Instant,
}

impl Trader {
    pub fn new(node: &Node, account: AccountId, key: SecretKey, slot: u8) -> Result<Self> {
        let a = node.account(account)?;
        let nonce = a["nonces"]
            .get(slot as usize)
            .and_then(|n| n.as_u64())
            .ok_or_else(|| Error::Node(format!("no key slot {slot}: {a}")))?;
        Ok(Self {
            node: node.clone(),
            account,
            key,
            slot,
            nonce,
            dead_man_ms: None,
            last_sent: std::time::Instant::now(),
        })
    }

    pub fn register(node: &Node, key: SecretKey) -> Result<Self> {
        let account = node.create_account(&key.pubkey())?;
        Ok(Self {
            node: node.clone(),
            account,
            key,
            slot: 0,
            nonce: 0,
            dead_man_ms: None,
            last_sent: std::time::Instant::now(),
        })
    }

    pub fn sign(&mut self, actions: Vec<Action>) -> SignedTx {
        self.nonce += 1;
        let body = TxBody {
            account: self.account,
            key_slot: self.slot,
            nonce: self.nonce,
            actions,
        };
        let sig = self.key.sign(nd_zk::txhash::tx_hash(&body)).to_bytes();
        SignedTx {
            body,
            sig,
            frontend: None,
        }
    }

    pub fn send(&mut self, actions: Vec<Action>, retail: bool) -> Result<Value> {
        let mut tx = self.sign(actions);
        if retail {
            tx.frontend = Some(self.node.cosign(&tx)?);
        }
        self.last_sent = std::time::Instant::now();
        self.node.submit(&tx)
    }

    pub fn cancel_on_disconnect(&mut self, timeout_ms: u32) -> Result<Value> {
        self.dead_man_ms = Some(timeout_ms);
        self.send(
            vec![Action::DeadMan {
                timeout_ms: Some(timeout_ms),
            }],
            false,
        )
    }

    pub fn heartbeat(&mut self) -> Result<Option<Value>> {
        match self.dead_man_ms {
            Some(t) if self.last_sent.elapsed().as_millis() as u64 >= t as u64 / 3 => self
                .send(vec![Action::DeadMan { timeout_ms: Some(t) }], false)
                .map(Some),
            _ => Ok(None),
        }
    }
}

pub fn limit(market: MarketId, side: Side, price: Price, qty: Qty, tif: TimeInForce) -> Action {
    Action::Place(NewOrder {
        market,
        side,
        price,
        qty,
        tif,
        kind: OrderKind::Limit,
        stp: StpMode::CancelMaker,
        client_id: 0,
        reduce_only: false,
    })
}

pub fn market_order(market: MarketId, side: Side, qty: Qty, slippage_bps: u64) -> Action {
    Action::Place(NewOrder {
        market,
        side,
        price: slippage_bps,
        qty,
        tif: TimeInForce::Ioc,
        kind: OrderKind::Market,
        stp: StpMode::CancelTaker,
        client_id: 0,
        reduce_only: false,
    })
}

pub fn event_types(reply: &Value) -> Vec<String> {
    reply["events"]
        .as_array()
        .map(|es| es.iter().filter_map(|e| e["type"].as_str().map(String::from)).collect())
        .unwrap_or_default()
}

pub fn accepted_seq(reply: &Value) -> Result<u64> {
    let events = reply["events"]
        .as_array()
        .ok_or_else(|| Error::Node("missing events".into()))?;
    let parked = reply["ack"].as_str().is_some_and(|a| a.starts_with("Parked {"))
        && events.iter().any(|e| e["type"] == "TxParked");
    if (reply["ack"] != "Accepted" && !parked)
        || events.iter().any(|e| {
            e["type"].as_str().is_none_or(|kind| kind.ends_with("Rejected"))
                || (e["type"] == "OrderCancelled" && e["reason"] == "PostOnlyWouldCross")
        })
    {
        return Err(Error::Node(format!("transaction or action refused: {reply}")));
    }
    reply["seq"]
        .as_u64()
        .ok_or_else(|| Error::Node("missing sequence number".into()))
}

pub fn sign_owner(eth_key: &[u8; 32], domain: &Hash, account: AccountId, nonce: u64, action: OwnerAction) -> OwnerTx {
    let mut tx = OwnerTx {
        account,
        nonce,
        action,
        sig: [0; 65],
    };
    let digest = nd_engine::owner::digest(domain, &tx);
    let key = k256::ecdsa::SigningKey::from_slice(eth_key).expect("a valid secp256k1 key");
    let (sig, recid) = key.sign_prehash_recoverable(&digest);
    tx.sig[..64].copy_from_slice(&sig.to_bytes());
    tx.sig[64] = 27 + recid.to_byte();
    tx
}

impl Node {
    pub fn submit_owner(&self, tx: &OwnerTx) -> Result<Value> {
        self.post_bytes("/v1/owner-tx", &borsh::to_vec(tx).map_err(http)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ack_is_distinct_from_action_acceptance() {
        let mut r =
            json!({"seq": 9, "ack": "Parked { class: Standard, effective_tick: 42 }", "events": [{"type":"TxParked"}]});
        assert_eq!(accepted_seq(&r).unwrap(), 9);
        r["events"][0]["type"] = json!("TxAccepted");
        assert!(accepted_seq(&r).is_err());
        r["ack"] = json!("Accepted");
        assert_eq!(accepted_seq(&r).unwrap(), 9);
        r["events"][0]["type"] = json!("OrderRejected");
        assert!(accepted_seq(&r).is_err());
        r["events"] = json!([{"type":"OrderAccepted"},{"type":"OrderCancelled","reason":"PostOnlyWouldCross"}]);
        assert!(accepted_seq(&r).is_err());
        r["events"][1]["reason"] = json!("User");
        assert_eq!(accepted_seq(&r).unwrap(), 9);
        r["ack"] = json!("Rejected");
        r["events"] = json!([]);
        assert!(accepted_seq(&r).is_err());
    }
}
