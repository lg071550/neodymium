use std::collections::BTreeMap;

use nd_engine::MemStore;
use nd_engine::records::{BookSide, MarketConfig, Params};
use nd_engine::store::Store;
use nd_engine::testkit::{Harness, MARKET};

#[derive(Clone, Debug)]
pub enum Op {
    Post {
        acct: u32,
        bid: bool,
        price: u64,
        qty: u64,
        rpi: bool,
    },
    Take {
        acct: u32,
        bid: bool,
        price: u64,
        qty: u64,
        tif: Tif,
        retail: bool,
    },
    Cancel {
        acct: u32,
        pick: u64,
    },
    Amend {
        acct: u32,
        pick: u64,
        price: u64,
        qty: u64,
    },
    CancelAll {
        acct: u32,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum Tif {
    Gtc,
    Ioc,
    Fok,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Norm {
    Accepted(u64),
    Rejected,
    Fill {
        maker: u64,
        price: u64,
        qty: u64,
        rpi: bool,
    },
    Rested {
        order: u64,
        remaining: u64,
    },
    Cancelled {
        order: u64,
        remaining: u64,
        reason: String,
    },
    Amended {
        order: u64,
        price: u64,
        qty: u64,
        kept: bool,
    },
    Skipped,
}

pub const ACCOUNTS: u32 = 4;

pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
}

pub fn random_ops(seed: u64, n: usize) -> Vec<Op> {
    let mut r = Rng(seed | 1);
    (0..n)
        .map(|_| {
            let acct = 1 + r.below(ACCOUNTS as u64) as u32;
            let bid = r.below(2) == 0;
            let price = 990 + r.below(21);
            let qty = 1 + r.below(30);
            match r.below(20) {
                0..=7 => Op::Post {
                    acct,
                    bid,
                    price,
                    qty,
                    rpi: r.below(4) == 0,
                },
                8..=12 => {
                    let tif = [Tif::Ioc, Tif::Ioc, Tif::Gtc, Tif::Fok][r.below(4) as usize];
                    Op::Take {
                        acct,
                        bid,
                        price,
                        qty,
                        tif,
                        retail: r.below(2) == 0,
                    }
                }
                13..=15 => Op::Cancel {
                    acct,
                    pick: r.next_u64(),
                },
                16..=18 => Op::Amend {
                    acct,
                    pick: r.next_u64(),
                    price,
                    qty,
                },
                _ => Op::CancelAll { acct },
            }
        })
        .collect()
}

#[derive(Default)]
struct Numbering {
    by_id: BTreeMap<u64, u64>,
    next: u64,
}

impl Numbering {
    fn assign(&mut self, id: u64) -> u64 {
        let n = self.next;
        self.next += 1;
        self.by_id.insert(id, n);
        n
    }
    fn of(&self, id: u64) -> u64 {
        *self.by_id.get(&id).unwrap_or(&u64::MAX)
    }
    fn id_of(&self, n: u64) -> u64 {
        *self.by_id.iter().find(|(_, v)| **v == n).expect("known order").0
    }
}

pub trait Driver {
    fn run(&mut self, op: &Op) -> Vec<Norm>;
    fn books(&mut self) -> [Vec<(u64, u64)>; 4];
}

pub struct NewDriver {
    pub h: Harness<MemStore>,
    num: Numbering,
}

impl Default for NewDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl NewDriver {
    pub fn new() -> Self {
        let params = Params {
            retail_limits: [u32::MAX; 4],
            ..Params::default()
        };
        Self {
            h: Harness::with_config(ACCOUNTS, MarketConfig::new(MARKET, "DIFF"), params),
            num: Numbering::default(),
        }
    }

    fn open_numbers(&mut self, acct: u32) -> Vec<u64> {
        let ids: Vec<u64> = self
            .h
            .engine
            .store
            .activity(acct)
            .unwrap()
            .open_orders
            .iter()
            .map(|o| o.id)
            .collect();
        let mut v: Vec<u64> = ids.iter().map(|id| self.num.of(*id)).collect();
        v.sort();
        v
    }
}

fn side(bid: bool) -> nd_types::Side {
    if bid { nd_types::Side::Bid } else { nd_types::Side::Ask }
}

impl Driver for NewDriver {
    fn run(&mut self, op: &Op) -> Vec<Norm> {
        use nd_types::*;
        let place = |bid: bool, price, qty, tif, kind| {
            Action::Place(NewOrder {
                market: MARKET,
                side: side(bid),
                price,
                qty,
                tif,
                kind,
                stp: StpMode::CancelMaker,
                client_id: 0,
                reduce_only: false,
            })
        };
        let (acct, action, retail) = match *op {
            Op::Post {
                acct,
                bid,
                price,
                qty,
                rpi,
            } => {
                let kind = if rpi { OrderKind::Rpi } else { OrderKind::Limit };
                (acct, place(bid, price, qty, TimeInForce::PostOnly, kind), false)
            }
            Op::Take {
                acct,
                bid,
                price,
                qty,
                tif,
                retail,
            } => {
                let tif = match tif {
                    Tif::Gtc => TimeInForce::Gtc,
                    Tif::Ioc => TimeInForce::Ioc,
                    Tif::Fok => TimeInForce::Fok,
                };
                (acct, place(bid, price, qty, tif, OrderKind::Limit), retail)
            }
            Op::Cancel { acct, pick } => {
                let open = self.open_numbers(acct);
                if open.is_empty() {
                    return vec![Norm::Skipped];
                }
                let id = self.num.id_of(open[(pick % open.len() as u64) as usize]);
                (
                    acct,
                    Action::Cancel {
                        market: MARKET,
                        order_id: id,
                    },
                    false,
                )
            }
            Op::Amend { acct, pick, price, qty } => {
                let open = self.open_numbers(acct);
                if open.is_empty() {
                    return vec![Norm::Skipped];
                }
                let id = self.num.id_of(open[(pick % open.len() as u64) as usize]);
                (
                    acct,
                    Action::Amend {
                        market: MARKET,
                        order_id: id,
                        price,
                        qty,
                    },
                    false,
                )
            }
            Op::CancelAll { acct } => (acct, Action::CancelAll { market: Some(MARKET) }, false),
        };
        let ev = if retail {
            self.h.retail(acct, vec![action])
        } else {
            self.h.tx(acct, vec![action])
        };
        let mut out = Vec::new();
        for e in ev {
            match e.event {
                Event::OrderAccepted { order_id, .. } => out.push(Norm::Accepted(self.num.assign(order_id))),
                Event::TxRejected { .. } | Event::ActionRejected { .. } => out.push(Norm::Rejected),
                Event::Fill {
                    maker_order,
                    price,
                    qty,
                    rpi,
                    ..
                } => out.push(Norm::Fill {
                    maker: self.num.of(maker_order),
                    price,
                    qty,
                    rpi,
                }),
                Event::OrderRested { order_id, remaining } => out.push(Norm::Rested {
                    order: self.num.of(order_id),
                    remaining,
                }),
                Event::OrderCancelled {
                    order_id,
                    remaining,
                    reason,
                    ..
                } => out.push(Norm::Cancelled {
                    order: self.num.of(order_id),
                    remaining,
                    reason: format!("{reason:?}"),
                }),
                Event::OrderAmended {
                    order_id,
                    price,
                    qty,
                    kept_priority,
                } => out.push(Norm::Amended {
                    order: self.num.of(order_id),
                    price,
                    qty,
                    kept: kept_priority,
                }),
                _ => {}
            }
        }
        out
    }

    fn books(&mut self) -> [Vec<(u64, u64)>; 4] {
        [
            self.h.depth(BookSide::LitBid, usize::MAX),
            self.h.depth(BookSide::LitAsk, usize::MAX),
            self.h.depth(BookSide::RpiBid, usize::MAX),
            self.h.depth(BookSide::RpiAsk, usize::MAX),
        ]
    }
}

pub struct V0Driver {
    pub state: v0_engine::State,
    keys: Vec<Keypair0>,
    nonces: Vec<u64>,
    gateway: Keypair0,
    ts: u64,
    num: Numbering,
}

type Keypair0 = v0_crypto::Keypair;

impl Default for V0Driver {
    fn default() -> Self {
        Self::new()
    }
}

impl V0Driver {
    pub fn new() -> Self {
        use v0_types::*;
        let op = Keypair0::from_seed(b"v0-operator");
        let gateway = Keypair0::from_seed(b"v0-gateway");
        let keys: Vec<Keypair0> = (0..=ACCOUNTS)
            .map(|i| Keypair0::from_seed(format!("v0-{i}").as_bytes()))
            .collect();
        let mut state = v0_engine::State::new(op.pubkey());
        let mut nonce = 0;
        let mut sys = |action| {
            nonce += 1;
            Tx::System(v0_crypto::sign_system_tx(&op, SystemTxBody { nonce, action }))
        };
        let mut txs = vec![
            sys(SystemAction::RegisterRetailGateway {
                pubkey: gateway.pubkey(),
            }),
            sys(SystemAction::CreateMarket(MarketConfig {
                id: MARKET as u32,
                symbol: "DIFF".into(),
                maker_fee_bps: 0,
                taker_fee_bps: 0,
                rpi_min_improvement_ticks: 1,
            })),
        ];
        for a in 1..=ACCOUNTS {
            txs.push(sys(SystemAction::RegisterAccount {
                account: a as u64,
                pubkey: keys[a as usize].pubkey(),
            }));
        }
        v0_engine::apply_batch(&mut state, 1, &txs).unwrap();
        Self {
            state,
            keys,
            nonces: vec![0; ACCOUNTS as usize + 1],
            gateway,
            ts: 1,
            num: Numbering::default(),
        }
    }

    fn open_numbers(&self, acct: u32) -> Vec<u64> {
        let mut v: Vec<u64> = self.state.accounts[&(acct as u64)]
            .open_orders
            .iter()
            .map(|id| self.num.of(*id))
            .collect();
        v.sort();
        v
    }
}

impl Driver for V0Driver {
    fn run(&mut self, op: &Op) -> Vec<Norm> {
        use v0_types::*;
        let place = |bid: bool, price, qty, tif, order_type| {
            Action::Place(NewOrder {
                market: MARKET as u32,
                side: if bid { Side::Bid } else { Side::Ask },
                price,
                qty,
                tif,
                order_type,
                stp: StpMode::CancelMaker,
                client_id: 0,
            })
        };
        let (acct, action, retail) = match *op {
            Op::Post {
                acct,
                bid,
                price,
                qty,
                rpi,
            } => {
                let t = if rpi { OrderType::Rpi } else { OrderType::Limit };
                (acct, place(bid, price, qty, TimeInForce::PostOnly, t), false)
            }
            Op::Take {
                acct,
                bid,
                price,
                qty,
                tif,
                retail,
            } => {
                let tif = match tif {
                    Tif::Gtc => TimeInForce::Gtc,
                    Tif::Ioc => TimeInForce::Ioc,
                    Tif::Fok => TimeInForce::Fok,
                };
                (acct, place(bid, price, qty, tif, OrderType::Limit), retail)
            }
            Op::Cancel { acct, pick } => {
                let open = self.open_numbers(acct);
                if open.is_empty() {
                    return vec![Norm::Skipped];
                }
                let id = self.num.id_of(open[(pick % open.len() as u64) as usize]);
                (
                    acct,
                    Action::Cancel {
                        market: MARKET as u32,
                        order_id: id,
                    },
                    false,
                )
            }
            Op::Amend { acct, pick, price, qty } => {
                let open = self.open_numbers(acct);
                if open.is_empty() {
                    return vec![Norm::Skipped];
                }
                let id = self.num.id_of(open[(pick % open.len() as u64) as usize]);
                (
                    acct,
                    Action::Modify {
                        market: MARKET as u32,
                        order_id: id,
                        price,
                        qty,
                    },
                    false,
                )
            }
            Op::CancelAll { acct } => (
                acct,
                Action::CancelAll {
                    market: Some(MARKET as u32),
                },
                false,
            ),
        };
        self.nonces[acct as usize] += 1;
        let body = UserTxBody {
            account: acct as u64,
            nonce: self.nonces[acct as usize],
            actions: vec![action],
        };
        let tx = v0_crypto::sign_user_tx(&self.keys[acct as usize], body, retail.then_some(&self.gateway));
        self.ts += 1_000;
        let ev = v0_engine::apply_batch(&mut self.state, self.ts, &[Tx::User(tx)]).unwrap();
        let mut out = Vec::new();
        for e in ev {
            match e.event {
                Event::OrderAccepted { order_id, .. } => out.push(Norm::Accepted(self.num.assign(order_id))),
                Event::TxRejected { .. } | Event::ActionRejected { .. } => out.push(Norm::Rejected),
                Event::Fill {
                    maker_order,
                    price,
                    qty,
                    rpi,
                    ..
                } => out.push(Norm::Fill {
                    maker: self.num.of(maker_order),
                    price,
                    qty,
                    rpi,
                }),
                Event::OrderRested { order_id, remaining } => out.push(Norm::Rested {
                    order: self.num.of(order_id),
                    remaining,
                }),
                Event::OrderCancelled {
                    order_id,
                    remaining,
                    reason,
                    ..
                } => out.push(Norm::Cancelled {
                    order: self.num.of(order_id),
                    remaining,
                    reason: format!("{reason:?}"),
                }),
                Event::OrderModified {
                    order_id,
                    price,
                    qty,
                    kept_priority,
                } => out.push(Norm::Amended {
                    order: self.num.of(order_id),
                    price,
                    qty,
                    kept: kept_priority,
                }),
                _ => {}
            }
        }
        out
    }

    fn books(&mut self) -> [Vec<(u64, u64)>; 4] {
        use v0_types::Side;
        let d = |s: &v0_engine::State, side, rpi| s.depth(MARKET as u32, side, rpi, usize::MAX);
        [
            d(&self.state, Side::Bid, false),
            d(&self.state, Side::Ask, false),
            d(&self.state, Side::Bid, true),
            d(&self.state, Side::Ask, true),
        ]
    }
}
