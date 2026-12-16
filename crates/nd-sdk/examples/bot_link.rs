mod common;
use common::{Result, funded};
use nd_sdk::{Node, accepted_seq};
use nd_types::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Order {
    Quote {
        bid: u64,
        ask: u64,
        size: u64,
        #[serde(default)]
        levels: Option<u16>,
        #[serde(default)]
        step: Option<u64>,
        #[serde(default)]
        slot: u8,
        #[serde(default)]
        rpi_bid: u64,
        #[serde(default)]
        rpi_ask: u64,
        #[serde(default)]
        rpi_size: u64,
    },
    Limit {
        side: String,
        price: u64,
        qty: u64,
        tif: String,
        #[serde(default)]
        client_id: u64,
        #[serde(default)]
        reduce_only: bool,
        #[serde(default)]
        rpi: bool,
    },
    Amend {
        order_id: u64,
        price: u64,
        qty: u64,
    },
    Cancel {
        order_id: u64,
    },
    CancelClient {
        client_id: u64,
    },
    Clear,
    CancelAll,
    Heartbeat {
        ms: u32,
    },
}
impl Order {
    fn action(self, market: MarketId) -> Result<Action> {
        Ok(match self {
            Self::Quote {
                bid,
                ask,
                size,
                levels,
                step,
                slot,
                rpi_bid,
                rpi_ask,
                rpi_size,
            } => Action::SetLadder(LadderSpec {
                market,
                bid_top: bid,
                ask_top: ask,
                step: step.unwrap_or(1),
                levels: levels.unwrap_or(1),
                size,
                slot,
                rpi_bid,
                rpi_ask,
                rpi_size,
            }),
            Self::Limit {
                side,
                price,
                qty,
                tif,
                client_id,
                reduce_only,
                rpi,
            } => Action::Place(NewOrder {
                market,
                price,
                qty,
                client_id,
                reduce_only,
                stp: StpMode::CancelTaker,
                side: match side.as_str() {
                    "buy" => Side::Bid,
                    "sell" => Side::Ask,
                    _ => return Err("invalid side".into()),
                },
                tif: match tif.as_str() {
                    "ioc" => TimeInForce::Ioc,
                    "post" => TimeInForce::PostOnly,
                    "gtc" => TimeInForce::Gtc,
                    "fok" => TimeInForce::Fok,
                    _ => return Err("invalid tif".into()),
                },
                kind: if rpi { OrderKind::Rpi } else { OrderKind::Limit },
            }),
            Self::Cancel { order_id } => Action::Cancel { market, order_id },
            Self::CancelClient { client_id } => Action::CancelByClientId { market, client_id },
            Self::Amend { order_id, price, qty } => Action::Amend {
                market,
                order_id,
                price,
                qty,
            },
            Self::Clear => Action::ClearLadder { market },
            Self::CancelAll => Action::CancelAll { market: Some(market) },
            Self::Heartbeat { ms } => Action::DeadMan { timeout_ms: Some(ms) },
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Send {
        actions: Vec<Order>,
        #[serde(default)]
        retail: bool,
    },
    Account,
    History,
    Book,
    Receipt {
        seq: u64,
    },
}

fn main() -> Result<()> {
    let port: u16 = std::env::args().nth(1).ok_or("expected loopback port")?.parse()?;
    let market: MarketId = std::env::args().nth(2).unwrap_or_else(|| "1".into()).parse()?;
    let timeout = Duration::from_secs(5);
    let node = Node::new(&format!("http://127.0.0.1:{port}")).with_timeout(timeout);
    let mut trader = funded(&node)?;
    let mut socket = node.fast_orders(timeout)?;
    let mut books = node.fast_book(market, timeout)?;
    let latest = std::sync::Arc::new(std::sync::Mutex::new(None));
    let out = latest.clone();
    std::thread::spawn(move || {
        while let Ok(book) = books.recv() {
            *out.lock().unwrap() = Some((Instant::now(), book));
        }
        *out.lock().unwrap() = None;
    });
    println!("{}", json!({"account":trader.account,"market":market}));
    std::io::stdout().flush()?;
    for (id, request) in std::io::stdin().lock().lines().enumerate() {
        let request = request?;
        let mut execute = || -> Result<Value> {
            Ok(match serde_json::from_str(&request)? {
                Command::Account => node.account(trader.account)?,
                Command::History => node.history(trader.account, 500)?,
                Command::Receipt { seq } => node.receipt(seq)?,
                Command::Book => {
                    let book = latest.lock().unwrap();
                    let (at, b) = book.as_ref().ok_or("book unavailable")?;
                    json!({"seq":b.seq,"tick":b.tick,"age_ms":at.elapsed().as_millis(),
                        "mark":b.mark,"index":b.index,"bids":b.bids,"asks":b.asks})
                }
                Command::Send { actions, retail } => {
                    let actions = actions
                        .into_iter()
                        .map(|a| a.action(market))
                        .collect::<Result<Vec<_>>>()?;
                    if actions.is_empty() || actions.len() > MAX_ACTIONS_PER_TX {
                        return Err("invalid action count".into());
                    }
                    let mut tx = trader.sign(actions);
                    if retail {
                        tx.frontend = Some(node.cosign(&tx)?);
                    }
                    let start = Instant::now();
                    socket.send(id as u64, &tx)?;
                    let ack = socket.recv()?;
                    let mut body = ack.body;
                    if ack.status != 200 {
                        return Err(format!("{}: {}", ack.status, body).into());
                    }
                    body["ack_us"] = json!(start.elapsed().as_micros());
                    body["accepted"] = json!(accepted_seq(&body).is_ok());
                    body
                }
            })
        };
        let response = match execute() {
            Ok(value) => value,
            Err(e) => json!({"error":e.to_string()}),
        };
        println!("{response}");
        std::io::stdout().flush()?;
        if socket.pending() != 0 {
            return Err("unconfirmed order, reconcile before resuming".into());
        }
    }
    Ok(())
}
