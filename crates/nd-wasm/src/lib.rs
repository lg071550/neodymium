use nd_types::*;
use nd_zk::eddsa::SecretKey;
use serde_json::Value;
use wasm_bindgen::prelude::*;

fn err(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

#[wasm_bindgen]
pub fn pubkey(seed: &[u8]) -> Vec<u8> {
    SecretKey::from_seed(seed).pubkey().to_vec()
}

fn u(v: &Value, k: &str) -> Result<u64, String> {
    v[k].as_u64().ok_or(format!("{k}: expected a number"))
}

fn n<T: TryFrom<u64>>(v: &Value, k: &str) -> Result<T, String> {
    T::try_from(u(v, k)?).map_err(|_| format!("{k}: out of range"))
}

fn opt_n<T: TryFrom<u64>>(v: &Value, k: &str) -> Result<Option<T>, String> {
    match &v[k] {
        Value::Null => Ok(None),
        x => {
            let x = x.as_u64().ok_or(format!("{k}: expected a number"))?;
            T::try_from(x).map(Some).map_err(|_| format!("{k}: out of range"))
        }
    }
}

fn opt_bool(v: &Value, k: &str) -> Result<Option<bool>, String> {
    match &v[k] {
        Value::Null => Ok(None),
        x => x.as_bool().map(Some).ok_or(format!("{k}: expected true or false")),
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Result<&'a str, String> {
    match &v[k] {
        Value::Null => Ok(""),
        x => x.as_str().ok_or(format!("{k}: expected a string")),
    }
}

fn order(v: &Value) -> Result<NewOrder, String> {
    let side = match s(v, "side")? {
        "buy" => Side::Bid,
        "sell" => Side::Ask,
        x => return Err(format!("side: {x}")),
    };
    let tif = match s(v, "tif")? {
        "gtc" => TimeInForce::Gtc,
        "ioc" | "" => TimeInForce::Ioc,
        "fok" => TimeInForce::Fok,
        "post" => TimeInForce::PostOnly,
        x => return Err(format!("tif: {x}")),
    };
    let kind = match s(v, "kind")? {
        "limit" | "" => OrderKind::Limit,
        "market" => OrderKind::Market,
        "rpi" => OrderKind::Rpi,
        x => return Err(format!("kind: {x}")),
    };
    Ok(NewOrder {
        market: n(v, "market")?,
        side,
        price: u(v, "price")?,
        qty: u(v, "qty")?,
        tif,
        kind,
        stp: StpMode::CancelTaker,
        client_id: opt_n(v, "client_id")?.unwrap_or(0),
        reduce_only: opt_bool(v, "reduce_only")?.unwrap_or(false),
    })
}

fn action(v: &Value) -> Result<Action, String> {
    Ok(match s(v, "type")? {
        "place" => Action::Place(order(v)?),
        "cancel" => Action::Cancel {
            market: n(v, "market")?,
            order_id: u(v, "order_id")?,
        },
        "cancel_all" => Action::CancelAll {
            market: opt_n(v, "market")?,
        },
        "trigger" => Action::PlaceTrigger {
            order: order(v)?,
            trigger_price: u(v, "trigger_price")?,
            above: opt_bool(v, "above")?.unwrap_or(false),
        },
        "cancel_trigger" => Action::CancelTrigger {
            market: n(v, "market")?,
            order_id: u(v, "order_id")?,
        },
        "set_leverage" => Action::SetLeverage {
            market: n(v, "market")?,
            leverage: n(v, "leverage")?,
            isolated: opt_bool(v, "isolated")?.unwrap_or(false),
        },
        "dead_man" => Action::DeadMan {
            timeout_ms: opt_n(v, "timeout_ms")?,
        },
        "pool_deposit" => Action::PoolDeposit {
            amount: u(v, "amount")?,
        },
        "pool_redeem" => Action::PoolRedeem {
            shares: u(v, "shares")?,
        },
        "vault_deposit" => Action::VaultDeposit {
            vault: n(v, "vault")?,
            amount: u(v, "amount")?,
        },
        "vault_request_redeem" => Action::VaultRequestRedeem {
            vault: n(v, "vault")?,
            shares: u(v, "shares")?,
        },
        "vault_cancel_redeem" => Action::VaultCancelRedeem {
            vault: n(v, "vault")?,
            request: u(v, "request")?,
        },
        "vault_set_params" => Action::VaultSetParams {
            vault: n(v, "vault")?,
            max_tvl: opt_n(v, "max_tvl")?,
            drawdown_brake_bps: opt_n(v, "drawdown_brake_bps")?,
        },
        "vault_rebalance" => Action::VaultRebalance {
            vault: n(v, "vault")?,
            from: n(v, "from")?,
            to: n(v, "to")?,
            amount: u(v, "amount")?,
        },
        "vault_create" => {
            let nb = s(v, "name")?.as_bytes();
            if nb.len() > 32 {
                return Err("name: at most 32 bytes".into());
            }
            let mut name = [0u8; 32];
            name[..nb.len()].copy_from_slice(nb);
            let allowed_markets = match &v["allowed_markets"] {
                Value::Null => MarketSet::All,
                Value::Array(arr) => MarketSet::Only(
                    arr.iter()
                        .map(|x| {
                            x.as_u64()
                                .and_then(|m| MarketId::try_from(m).ok())
                                .ok_or_else(|| format!("allowed_markets: {x} is not a market id"))
                        })
                        .collect::<Result<_, _>>()?,
                ),
                _ => return Err("allowed_markets: expected a list of market ids".into()),
            };
            Action::VaultCreate {
                params: VaultParams {
                    name,
                    lockup_ms: opt_n(v, "lockup_ms")?.unwrap_or(0),
                    perf_fee_bps: opt_n(v, "perf_fee_bps")?.unwrap_or(0),
                    min_operator_share_bps: opt_n(v, "min_operator_share_bps")?.unwrap_or(500),
                    max_tvl: opt_n(v, "max_tvl")?.unwrap_or(0),
                    allowed_markets,
                    max_leverage: opt_n(v, "max_leverage")?.unwrap_or(10),
                    drawdown_brake_bps: opt_n(v, "drawdown_brake_bps")?.unwrap_or(0),
                },
            }
        }
        x => return Err(format!("unknown action type {x:?}")),
    })
}

#[wasm_bindgen]
pub fn sign_tx(seed: &[u8], account: u32, key_slot: u8, nonce: u64, actions_json: &str) -> Result<Vec<u8>, JsError> {
    let v: Value = serde_json::from_str(actions_json).map_err(err)?;
    let actions = v
        .as_array()
        .ok_or_else(|| err("actions must be a list"))?
        .iter()
        .map(action)
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let body = TxBody {
        account,
        key_slot,
        nonce,
        actions,
    };
    let key = SecretKey::from_seed(seed);
    let sig = key.sign(nd_zk::txhash::tx_hash(&body)).to_bytes();
    borsh::to_vec(&SignedTx {
        body,
        sig,
        frontend: None,
    })
    .map_err(err)
}

#[wasm_bindgen]
pub fn with_frontend(tx: &[u8], key_hex: &str, sig_hex: &str) -> Result<Vec<u8>, JsError> {
    let mut t: SignedTx = borsh::from_slice(tx).map_err(err)?;
    let key = hex::decode(key_hex)
        .map_err(err)?
        .try_into()
        .map_err(|_| err("key: 32 bytes"))?;
    let sig = hex::decode(sig_hex)
        .map_err(err)?
        .try_into()
        .map_err(|_| err("sig: 64 bytes"))?;
    t.frontend = Some(FrontendSig { key, sig });
    borsh::to_vec(&t).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_what_the_engine_verifies() {
        let seed = b"browser";
        let bytes = sign_tx(seed, 7, 0, 1, r#"[{"type":"place","market":1,"side":"buy","price":100,"qty":2,"tif":"post"},{"type":"cancel_all","market":1}]"#).unwrap();
        let tx: SignedTx = borsh::from_slice(&bytes).unwrap();
        let pk: PubKey = pubkey(seed).try_into().unwrap();
        assert!(nd_zk::eddsa::verify_bytes(
            &pk,
            nd_zk::txhash::tx_hash(&tx.body),
            &tx.sig
        ));
        assert_eq!(tx.body.actions.len(), 2);
    }

    #[test]
    fn parses_set_leverage() {
        let bytes = sign_tx(
            b"x",
            7,
            0,
            1,
            r#"[{"type":"set_leverage","market":1,"leverage":5,"isolated":true}]"#,
        )
        .unwrap();
        let tx: SignedTx = borsh::from_slice(&bytes).unwrap();
        assert_eq!(
            tx.body.actions,
            vec![Action::SetLeverage {
                market: 1,
                leverage: 5,
                isolated: true
            }]
        );
    }

    #[test]
    fn parses_pool_actions() {
        let bytes = sign_tx(
            b"x",
            7,
            0,
            1,
            r#"[{"type":"pool_deposit","amount":2500000},{"type":"pool_redeem","shares":1000}]"#,
        )
        .unwrap();
        let tx: SignedTx = borsh::from_slice(&bytes).unwrap();
        assert_eq!(
            tx.body.actions,
            vec![
                Action::PoolDeposit { amount: 2_500_000 },
                Action::PoolRedeem { shares: 1_000 }
            ]
        );
    }

    #[test]
    fn parses_vault_actions() {
        let bytes = sign_tx(
            b"x",
            7,
            0,
            1,
            r#"[{"type":"vault_deposit","vault":1,"amount":500000},{"type":"vault_request_redeem","vault":1,"shares":250000},{"type":"vault_cancel_redeem","vault":1,"request":3}]"#,
        )
        .unwrap();
        let tx: SignedTx = borsh::from_slice(&bytes).unwrap();
        assert_eq!(
            tx.body.actions,
            vec![
                Action::VaultDeposit {
                    vault: 1,
                    amount: 500_000
                },
                Action::VaultRequestRedeem {
                    vault: 1,
                    shares: 250_000
                },
                Action::VaultCancelRedeem { vault: 1, request: 3 },
            ]
        );
    }

    fn parse(actions: &str) -> Result<Vec<Action>, String> {
        let v: Value = serde_json::from_str(actions).unwrap();
        v.as_array().unwrap().iter().map(action).collect()
    }

    #[test]
    fn out_of_range_numbers_and_wrong_types_are_refused_not_truncated() {
        let bad = [
            r#"[{"type":"cancel","market":65536,"order_id":1}]"#,
            r#"[{"type":"cancel_all","market":70000}]"#,
            r#"[{"type":"cancel_all","market":"1"}]"#,
            r#"[{"type":"dead_man","timeout_ms":4294967296}]"#,
            r#"[{"type":"vault_deposit","vault":4294967296,"amount":1}]"#,
            r#"[{"type":"vault_set_params","vault":1,"drawdown_brake_bps":65536}]"#,
            r#"[{"type":"vault_set_params","vault":1,"max_tvl":"big"}]"#,
            r#"[{"type":"vault_rebalance","vault":1,"from":4294967296,"to":2,"amount":1}]"#,
            r#"[{"type":"vault_create","name":"x","max_leverage":256}]"#,
            r#"[{"type":"vault_create","name":"x","perf_fee_bps":-1}]"#,
            r#"[{"type":"vault_create","name":"x","allowed_markets":[1,"2"]}]"#,
            r#"[{"type":"vault_create","name":"x","allowed_markets":1}]"#,
            r#"[{"type":"vault_create","name":"0123456789abcdef0123456789abcdefX"}]"#,
            r#"[{"type":"vault_create","name":7}]"#,
            r#"[{"type":"place","market":1,"side":"buy","price":1,"qty":1,"reduce_only":"yes"}]"#,
            r#"[{"type":"place","market":1,"side":"buy","price":1,"qty":1,"client_id":1.5}]"#,
            r#"[{"type":"place","market":1,"side":"buy","price":1,"qty":1,"tif":3}]"#,
            r#"[{"type":"trigger","market":1,"side":"buy","price":1,"qty":1,"trigger_price":2,"above":1}]"#,
            r#"[{"type":7}]"#,
        ];
        for a in bad {
            assert!(parse(a).is_err(), "accepted {a}");
        }
        assert_eq!(
            parse(
                r#"[{"type":"dead_man"},{"type":"cancel_all"},{"type":"vault_set_params","vault":2,"max_tvl":null,"drawdown_brake_bps":300}]"#
            ),
            Ok(vec![
                Action::DeadMan { timeout_ms: None },
                Action::CancelAll { market: None },
                Action::VaultSetParams {
                    vault: 2,
                    max_tvl: None,
                    drawdown_brake_bps: Some(300)
                },
            ])
        );
        let created = parse(r#"[{"type":"vault_create","name":"alpha","allowed_markets":[1,2]}]"#).unwrap();
        let [Action::VaultCreate { params }] = created.as_slice() else {
            panic!("{created:?}")
        };
        assert_eq!(&params.name[..5], b"alpha");
        assert_eq!(params.allowed_markets, MarketSet::Only(vec![1, 2]));
        assert_eq!((params.min_operator_share_bps, params.max_leverage), (500, 10));
    }
}
