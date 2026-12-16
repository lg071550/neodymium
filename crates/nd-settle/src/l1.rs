use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha3::{Digest, Keccak256};

use crate::model::Kind;
use crate::solidity;

pub const SUBMIT_BATCH_WITH_DA: &str = "submitBatchWithDA(bool,uint256[2],uint256[2][2],uint256[2],(uint256,uint256,uint256,uint256,uint256),(address,uint256)[],bytes)";

pub fn word(decimal: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    for d in decimal.bytes() {
        assert!(d.is_ascii_digit(), "a decimal number");
        let mut carry = (d - b'0') as u32;
        for b in out.iter_mut().rev() {
            let v = *b as u32 * 10 + carry;
            *b = v as u8;
            carry = v >> 8;
        }
        assert_eq!(carry, 0, "fits in 256 bits");
    }
    out
}

fn word_u64(x: u64) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[24..].copy_from_slice(&x.to_be_bytes());
    out
}

pub fn selector(signature: &str) -> [u8; 4] {
    let h = Keccak256::digest(signature.as_bytes());
    [h[0], h[1], h[2], h[3]]
}

pub struct BatchCalldata<'a> {
    pub quote: bool,
    pub proof: &'a ark_groth16::Proof<ark_bn254::Bn254>,
    pub root_out: &'a str,
    pub regs_out: &'a str,
    pub inbox_out: &'a str,
    pub inbox_index: u64,
    pub outbox_out: &'a str,
    pub ws: &'a [([u8; 20], u64)],
}

pub fn submit_batch_with_da_calldata(b: &BatchCalldata<'_>, da_payload: &[u8]) -> Vec<u8> {
    let (a, b_pt, c) = solidity::proof_calldata(b.proof);
    let mut out = selector(SUBMIT_BATCH_WITH_DA).to_vec();
    out.extend(word_u64(b.quote as u64));
    for x in [
        &a[0],
        &a[1],
        &b_pt[0][0],
        &b_pt[0][1],
        &b_pt[1][0],
        &b_pt[1][1],
        &c[0],
        &c[1],
    ] {
        out.extend(word(x));
    }
    out.extend(word(b.root_out));
    out.extend(word(b.regs_out));
    out.extend(word(b.inbox_out));
    out.extend(word_u64(b.inbox_index));
    out.extend(word(b.outbox_out));
    let ws_offset: u64 = 16 * 32;
    let ws_byte_len: u64 = 32 + (b.ws.len() as u64) * 64;
    let da_offset: u64 = ws_offset + ws_byte_len;
    out.extend(word_u64(ws_offset));
    out.extend(word_u64(da_offset));
    out.extend(word_u64(b.ws.len() as u64));
    for (owner, amount) in b.ws {
        let mut w = [0u8; 32];
        w[12..].copy_from_slice(owner);
        out.extend(w);
        out.extend(word_u64(*amount));
    }
    out.extend(word_u64(da_payload.len() as u64));
    out.extend_from_slice(da_payload);
    let rem = da_payload.len() % 32;
    if rem != 0 {
        out.extend(std::iter::repeat_n(0u8, 32 - rem));
    }
    out
}

pub fn withdrawals(slots: &[crate::model::SlotWitness]) -> Vec<([u8; 20], u64)> {
    slots
        .iter()
        .filter_map(|w| {
            let owner_field = match w.kind {
                Kind::Debit => w.acc_old.owner,
                Kind::Inbox if w.refund && w.amount > 0 => w.owner,
                _ => return None,
            };
            let mut owner = [0u8; 20];
            owner.copy_from_slice(&solidity::fr_bytes(&owner_field)[12..]);
            Some((owner, w.amount))
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct Rpc {
    pub url: String,
    agent: ureq::Agent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub message: String,
    pub node: bool,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl RpcError {
    pub fn reverts(&self) -> bool {
        self.node && self.message.to_ascii_lowercase().contains("revert")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxState {
    Pending,
    Mined { gas_used: u64 },

    Reverted,
}

pub fn tx_state(receipt: &Value) -> Result<TxState, String> {
    if receipt.is_null() {
        return Ok(TxState::Pending);
    }
    match receipt.get("status").and_then(Value::as_str) {
        Some("0x1") => Ok(TxState::Mined {
            gas_used: receipt.get("gasUsed").and_then(hex_u64).unwrap_or(0),
        }),
        Some("0x0") => Ok(TxState::Reverted),
        other => Err(format!("receipt with unexpected status {other:?}")),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendError {
    NotSent { reason: String, reverts: bool },

    Reverted { hash: String },

    Unknown { hash: Option<String>, reason: String },
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::NotSent { reason, .. } => write!(f, "not sent: {reason}"),
            SendError::Reverted { hash } => write!(f, "transaction {hash} reverted"),
            SendError::Unknown { hash: Some(h), reason } => write!(f, "transaction {h}: outcome unknown ({reason})"),
            SendError::Unknown { hash: None, reason } => write!(f, "outcome unknown ({reason})"),
        }
    }
}

fn hex_u64(v: &Value) -> Option<u64> {
    v.as_str()
        .and_then(|g| u64::from_str_radix(g.trim_start_matches("0x"), 16).ok())
}

pub fn word_of(result: &str) -> Result<[u8; 32], String> {
    let h = result.trim_start_matches("0x");
    let h = h.get(..64).unwrap_or(h);
    let bytes = hex::decode(format!("{h:0>64}")).map_err(|e| format!("not a word: {result}: {e}"))?;
    bytes.try_into().map_err(|_| format!("not a word: {result}"))
}

pub fn word_u64_of(w: &[u8; 32]) -> Result<u64, String> {
    if w[..24].iter().any(|&b| b != 0) {
        return Err(format!("0x{} does not fit in 64 bits", hex::encode(w)));
    }
    Ok(u64::from_be_bytes(w[24..].try_into().expect("8 bytes")))
}

impl Rpc {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.to_string(),
            agent: ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build(),
        }
    }

    pub fn call_detail(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let transport = |e: String| RpcError {
            message: format!("{method}: {e}"),
            node: false,
        };
        let resp: Value = self
            .agent
            .post(&self.url)
            .send_json(body)
            .map_err(|e| transport(e.to_string()))?
            .into_json()
            .map_err(|e| transport(e.to_string()))?;
        if let Some(err) = resp.get("error") {
            return Err(RpcError {
                message: format!(
                    "{method}: {}",
                    err.get("message").and_then(Value::as_str).unwrap_or("error")
                ),
                node: true,
            });
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.call_detail(method, params).map_err(|e| e.message)
    }

    pub fn eth_call(&self, to: &str, data: &[u8]) -> Result<String, String> {
        let r = self.call(
            "eth_call",
            json!([{ "to": to, "data": format!("0x{}", hex::encode(data)) }, "latest"]),
        )?;
        r.as_str()
            .map(str::to_string)
            .ok_or_else(|| "eth_call: no result".into())
    }

    pub fn view_word(&self, to: &str, signature: &str) -> Result<[u8; 32], String> {
        let r = self
            .eth_call(to, &selector(signature))
            .map_err(|e| format!("{signature}: {e}"))?;
        word_of(&r).map_err(|e| format!("{signature}: {e}"))
    }

    pub fn check_verifiers(&self, rollup: &str, prover: &crate::prove::Prover) -> Result<(), String> {
        for (getter, keys) in [
            ("verifierVkHash()", &prover.full),
            ("quoteVerifierVkHash()", &prover.quote),
        ] {
            let pinned = self.view_word(rollup, getter)?;
            let local = solidity::vk_hash(&keys.pk.vk);
            if pinned != local {
                return Err(format!(
                    "Rollup {getter} is 0x{}, local key is 0x{}. Check the deployment and the original proving keys.",
                    hex::encode(pinned),
                    hex::encode(local)
                ));
            }
        }
        Ok(())
    }

    pub fn view_u64(&self, to: &str, signature: &str) -> Result<u64, String> {
        word_u64_of(&self.view_word(to, signature)?).map_err(|e| format!("{signature}: {e}"))
    }

    pub fn block_number(&self) -> Result<u64, String> {
        hex_u64(&self.call("eth_blockNumber", json!([]))?).ok_or_else(|| "eth_blockNumber: no result".into())
    }

    pub fn logs(&self, address: &str, topics: &[Option<String>], from: u64, to: u64) -> Result<Vec<Value>, RpcError> {
        let r = self.call_detail(
            "eth_getLogs",
            json!([{
                "address": address,
                "topics": topics,
                "fromBlock": format!("0x{from:x}"),
                "toBlock": format!("0x{to:x}"),
            }]),
        )?;
        r.as_array().cloned().ok_or_else(|| RpcError {
            message: "eth_getLogs: no result".into(),
            node: false,
        })
    }

    pub fn tx_input(&self, hash: &str) -> Result<Option<Vec<u8>>, String> {
        let t = self.call("eth_getTransactionByHash", json!([hash]))?;
        if t.is_null() {
            return Ok(None);
        }
        let input = t
            .get("input")
            .and_then(Value::as_str)
            .ok_or("eth_getTransactionByHash: no input")?;
        hex::decode(input.trim_start_matches("0x"))
            .map(Some)
            .map_err(|e| format!("eth_getTransactionByHash: {e}"))
    }

    pub fn tx_known(&self, hash: &str) -> Result<bool, String> {
        Ok(!self.call("eth_getTransactionByHash", json!([hash]))?.is_null())
    }

    pub fn receipt(&self, hash: &str) -> Result<TxState, String> {
        tx_state(&self.call("eth_getTransactionReceipt", json!([hash]))?)
    }

    pub fn wait_mined(&self, hash: &str, timeout: Duration) -> Result<u64, SendError> {
        let started = Instant::now();
        loop {
            let last_err = match self.receipt(hash) {
                Ok(TxState::Mined { gas_used }) => return Ok(gas_used),
                Ok(TxState::Reverted) => return Err(SendError::Reverted { hash: hash.into() }),
                Ok(TxState::Pending) => None,
                Err(e) => Some(e),
            };
            if started.elapsed() > timeout {
                let reason = match (last_err, self.tx_known(hash)) {
                    (Some(e), _) => format!("no receipt within {timeout:?}: {e}"),
                    (None, Ok(false)) => "the node no longer knows it (dropped)".to_string(),
                    (None, _) => format!("not mined within {timeout:?}"),
                };
                return Err(SendError::Unknown {
                    hash: Some(hash.into()),
                    reason,
                });
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn send_and_wait(&self, from: &str, to: &str, data: &[u8], timeout: Duration) -> Result<String, SendError> {
        let hash = self.send_unlocked_nowait(from, to, data, None)?;
        self.wait_mined(&hash, timeout).map(|_| hash)
    }

    pub fn send_unlocked(&self, from: &str, to: &str, data: &[u8], timeout: Duration) -> Result<String, String> {
        self.send_and_wait(from, to, data, timeout).map_err(|e| e.to_string())
    }

    pub fn send_unlocked_nowait(
        &self,
        from: &str,
        to: &str,
        data: &[u8],
        gas: Option<u64>,
    ) -> Result<String, SendError> {
        let not_sent = |e: RpcError| SendError::NotSent {
            reverts: e.reverts(),
            reason: e.message,
        };
        let data = format!("0x{}", hex::encode(data));
        let limit = match gas {
            Some(g) => g,
            None => {
                let est = self
                    .call_detail("eth_estimateGas", json!([{ "from": from, "to": to, "data": data }]))
                    .map_err(not_sent)?;
                let est = hex_u64(&est).ok_or_else(|| SendError::NotSent {
                    reason: "eth_estimateGas: no result".into(),
                    reverts: false,
                })?;
                est + est / 5
            }
        };
        let tx = json!({ "from": from, "to": to, "data": data, "gas": format!("0x{limit:x}") });
        let hash = self.call_detail("eth_sendTransaction", json!([tx])).map_err(not_sent)?;
        hash.as_str().map(str::to_string).ok_or_else(|| SendError::Unknown {
            hash: None,
            reason: "eth_sendTransaction: no hash".into(),
        })
    }
}

#[derive(Debug)]
pub struct Done {
    pub tag: u64,
    pub data: Vec<u8>,
    pub result: Result<(), SendError>,
}

struct InFlight {
    tag: u64,
    data: Vec<u8>,
    hash: String,
}

pub struct Sender {
    pub rpc: Rpc,
    pub from: String,
    pub to: String,
    pub depth: usize,

    pub wait: Duration,
    gas_seen: u64,
    gas_limit: Option<u64>,
    inflight: std::collections::VecDeque<InFlight>,
}

impl Sender {
    pub fn new(rpc: Rpc, from: &str, to: &str, depth: usize) -> Self {
        Self {
            rpc,
            from: from.into(),
            to: to.into(),
            depth: depth.max(1),
            wait: Duration::from_secs(600),
            gas_seen: 0,
            gas_limit: None,
            inflight: Default::default(),
        }
    }

    pub fn local_stream(mut self) -> Self {
        self.gas_limit = Some(16_700_000);
        self
    }

    pub fn inflight(&self) -> usize {
        self.inflight.len()
    }

    pub fn send(&mut self, tag: u64, data: Vec<u8>, extra_gas: u64) -> Vec<Done> {
        let mut done = Vec::new();
        while self.inflight.len() >= self.depth || (self.gas_seen == 0 && !self.inflight.is_empty()) {
            self.finish_oldest(&mut done, true);
        }
        let gas = if self.gas_limit.is_some() {
            self.gas_limit
        } else if self.inflight.is_empty() {
            None
        } else {
            Some(self.gas_seen + self.gas_seen / 2 + extra_gas)
        };
        match self.rpc.send_unlocked_nowait(&self.from, &self.to, &data, gas) {
            Ok(hash) => self.inflight.push_back(InFlight { tag, data, hash }),
            Err(e) => {
                done.extend(self.drain());
                done.push(Done {
                    tag,
                    data,
                    result: Err(e),
                });
            }
        }
        done
    }

    pub fn poll(&mut self) -> Vec<Done> {
        let mut done = Vec::new();
        while !self.inflight.is_empty() {
            let before = done.len();
            self.finish_oldest(&mut done, false);
            if done.len() == before {
                break;
            }
        }
        done
    }

    pub fn drain(&mut self) -> Vec<Done> {
        let mut done = Vec::new();
        while !self.inflight.is_empty() {
            self.finish_oldest(&mut done, true);
        }
        done
    }

    fn finish_oldest(&mut self, done: &mut Vec<Done>, wait: bool) {
        let Some(front) = self.inflight.front() else { return };
        let result = if wait {
            self.rpc.wait_mined(&front.hash, self.wait)
        } else {
            match self.rpc.receipt(&front.hash) {
                Ok(TxState::Mined { gas_used }) => Ok(gas_used),
                Ok(TxState::Reverted) => Err(SendError::Reverted {
                    hash: front.hash.clone(),
                }),
                Ok(TxState::Pending) | Err(_) => return,
            }
        };
        if let Ok(used) = result {
            self.gas_seen = self.gas_seen.max(used);
        }
        let f = self.inflight.pop_front().expect("front");
        let failed = result.is_err();
        done.push(Done {
            tag: f.tag,
            data: f.data,
            result: result.map(|_| ()),
        });
        if failed {
            for g in self.inflight.drain(..) {
                done.push(Done {
                    tag: g.tag,
                    data: g.data,
                    result: Err(SendError::Unknown {
                        hash: Some(g.hash),
                        reason: "an earlier batch in the pipeline failed".into(),
                    }),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_tell_reverted_from_unknown() {
        assert_eq!(tx_state(&Value::Null), Ok(TxState::Pending));
        assert_eq!(
            tx_state(&json!({ "status": "0x1", "gasUsed": "0x5208" })),
            Ok(TxState::Mined { gas_used: 21_000 })
        );
        assert_eq!(tx_state(&json!({ "status": "0x0" })), Ok(TxState::Reverted));
        assert!(tx_state(&json!({ "root": "0x00" })).is_err(), "no status: unknown");
        assert!(tx_state(&json!({ "status": "0x2" })).is_err());
    }

    #[test]
    fn only_node_errors_that_say_revert_are_reverts() {
        let e = |message: &str, node| RpcError {
            message: message.into(),
            node,
        };
        assert!(e("eth_estimateGas: execution reverted: DA proof_seq mismatch", true).reverts());
        assert!(!e("eth_estimateGas: execution reverted", false).reverts(), "transport");
        assert!(!e("eth_estimateGas: nonce too low", true).reverts());
    }

    #[test]
    fn words_parse_and_bound() {
        assert_eq!(word_u64_of(&word_of("0x2a").unwrap()), Ok(42));
        let full = format!("0x{}07", "00".repeat(31));
        assert_eq!(word_u64_of(&word_of(&full).unwrap()), Ok(7));
        assert!(word_u64_of(&word_of(&format!("0x01{}", "00".repeat(31))).unwrap()).is_err());
        assert!(word_of("0xzz").is_err());
    }

    #[test]
    fn a_refused_send_settles_the_pipeline_in_order() {
        let mut s = Sender::new(Rpc::new("http://127.0.0.1:9"), "0x00", "0x00", 2);
        let done = s.send(1, vec![1], 0);
        assert_eq!(done.len(), 1);
        assert!(matches!(done[0].result, Err(SendError::NotSent { reverts: false, .. })));
        assert_eq!(s.inflight(), 0);
    }
}
