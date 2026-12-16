use nd_crypto::{Keypair, sign_system_tx, sign_user_tx};
use nd_types::*;
use nd_v0_engine::{Replayer, State, apply_batch, commit};

const M: MarketId = 1;

struct H {
    state: State,
    op: Keypair,
    op_nonce: u64,
    gateway: Keypair,
    keys: Vec<Keypair>,
    nonces: Vec<u64>,
    ts: Timestamp,
}

impl H {
    fn new() -> Self {
        Self::with_min_improvement(1)
    }

    fn with_min_improvement(min: u64) -> Self {
        let op = Keypair::from_seed(b"op");
        let mut h = H {
            state: State::new(op.pubkey()),
            op,
            op_nonce: 0,
            gateway: Keypair::from_seed(b"gw"),
            keys: (0..=5)
                .map(|i| Keypair::from_seed(format!("acct-{i}").as_bytes()))
                .collect(),
            nonces: vec![0; 6],
            ts: 0,
        };
        let mut txs = vec![
            h.sys(SystemAction::RegisterRetailGateway {
                pubkey: h.gateway.pubkey(),
            }),
            h.sys(SystemAction::CreateMarket(MarketConfig {
                id: M,
                symbol: "TEST".into(),
                maker_fee_bps: -1,
                taker_fee_bps: 5,
                rpi_min_improvement_ticks: min,
            })),
        ];
        for a in 1..=5u64 {
            let pubkey = h.keys[a as usize].pubkey();
            txs.push(h.sys(SystemAction::RegisterAccount { account: a, pubkey }));
            txs.push(h.sys(SystemAction::Deposit {
                account: a,
                amount: 1_000_000_000,
            }));
        }
        let ev = h.run(txs);
        assert!(
            !ev.iter()
                .any(|e| matches!(e.event, Event::TxRejected { .. } | Event::ActionRejected { .. }))
        );
        h
    }

    fn sys(&mut self, action: SystemAction) -> Tx {
        self.op_nonce += 1;
        Tx::System(sign_system_tx(
            &self.op,
            SystemTxBody {
                nonce: self.op_nonce,
                action,
            },
        ))
    }

    fn tx(&mut self, account: AccountId, actions: Vec<Action>) -> Tx {
        self.tx_with(account, actions, false)
    }

    fn retail(&mut self, account: AccountId, actions: Vec<Action>) -> Tx {
        self.tx_with(account, actions, true)
    }

    fn tx_with(&mut self, account: AccountId, actions: Vec<Action>, retail: bool) -> Tx {
        self.nonces[account as usize] += 1;
        let body = UserTxBody {
            account,
            nonce: self.nonces[account as usize],
            actions,
        };
        let gw = retail.then_some(&self.gateway);
        Tx::User(sign_user_tx(&self.keys[account as usize], body, gw))
    }

    fn run(&mut self, txs: Vec<Tx>) -> Vec<EventRecord> {
        self.ts += 1_000;
        apply_batch(&mut self.state, self.ts, &txs).unwrap()
    }

    fn run_at(&mut self, ts: Timestamp, txs: Vec<Tx>) -> Vec<EventRecord> {
        self.ts = ts;
        apply_batch(&mut self.state, ts, &txs).unwrap()
    }
}

fn place(side: Side, price: Price, qty: Qty, tif: TimeInForce) -> Action {
    Action::Place(NewOrder {
        market: M,
        side,
        price,
        qty,
        tif,
        order_type: OrderType::Limit,
        stp: StpMode::CancelMaker,
        client_id: 0,
    })
}

fn rpi(side: Side, price: Price, qty: Qty) -> Action {
    Action::Place(NewOrder {
        market: M,
        side,
        price,
        qty,
        tif: TimeInForce::PostOnly,
        order_type: OrderType::Rpi,
        stp: StpMode::CancelMaker,
        client_id: 0,
    })
}

fn post(side: Side, price: Price, qty: Qty) -> Action {
    place(side, price, qty, TimeInForce::PostOnly)
}

fn ioc(side: Side, price: Price, qty: Qty) -> Action {
    place(side, price, qty, TimeInForce::Ioc)
}

fn fills(ev: &[EventRecord]) -> Vec<(OrderId, Price, Qty, bool)> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::Fill {
                maker_order,
                price,
                qty,
                rpi,
                ..
            } => Some((maker_order, price, qty, rpi)),
            _ => None,
        })
        .collect()
}

fn accepted(ev: &[EventRecord]) -> Vec<OrderId> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::OrderAccepted { order_id, .. } => Some(order_id),
            _ => None,
        })
        .collect()
}

fn rejections(ev: &[EventRecord]) -> Vec<RejectReason> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::TxRejected { reason } | Event::ActionRejected { reason } => Some(reason),
            _ => None,
        })
        .collect()
}

fn cancels(ev: &[EventRecord], reason: CancelReason) -> Vec<OrderId> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::OrderCancelled {
                order_id, reason: r, ..
            } if r == reason => Some(order_id),
            _ => None,
        })
        .collect()
}

#[test]
fn price_time_priority() {
    let mut h = H::new();
    let t = vec![
        h.tx(1, vec![post(Side::Ask, 101, 10)]),
        h.tx(2, vec![post(Side::Ask, 100, 10)]),
        h.tx(3, vec![post(Side::Ask, 100, 10)]),
    ];
    let ids = accepted(&h.run(t));
    let t = vec![h.tx(4, vec![ioc(Side::Bid, 101, 25)])];
    let f = fills(&h.run(t));
    assert_eq!(
        f,
        vec![
            (ids[1], 100, 10, false),
            (ids[2], 100, 10, false),
            (ids[0], 101, 5, false)
        ]
    );
    assert_eq!(h.state.position(4, M), 25);
    assert_eq!(h.state.position(2, M), -10);
}

#[test]
fn cancel_in_same_batch_beats_earlier_arriving_taker() {
    let mut h = H::new();
    let t = vec![h.tx(1, vec![post(Side::Ask, 100, 10)])];
    let id = accepted(&h.run(t))[0];
    let t = vec![
        h.tx(2, vec![ioc(Side::Bid, 100, 10)]),
        h.tx(
            1,
            vec![Action::Cancel {
                market: M,
                order_id: id,
            }],
        ),
    ];
    let ev = h.run(t);
    assert!(fills(&ev).is_empty(), "maker cancel must be applied before the taker");
    assert_eq!(cancels(&ev, CancelReason::User), vec![id]);
}

#[test]
fn requote_in_same_batch_is_not_picked_off() {
    let mut h = H::new();
    let t = vec![h.tx(1, vec![post(Side::Ask, 100, 10)])];
    h.run(t);
    let t = vec![
        h.tx(2, vec![ioc(Side::Bid, 100, 10)]),
        h.tx(1, vec![Action::CancelAll { market: Some(M) }, post(Side::Ask, 105, 10)]),
    ];
    let ev = h.run(t);
    assert!(fills(&ev).is_empty());
    assert_eq!(h.state.best_lit(M, Side::Ask), Some(105));
}

#[test]
fn rpi_is_invisible_to_api_takers_and_improves_retail() {
    let mut h = H::new();
    let t = vec![
        h.tx(1, vec![post(Side::Ask, 102, 10)]),
        h.tx(2, vec![rpi(Side::Ask, 101, 10)]),
    ];
    let ids = accepted(&h.run(t));
    assert_eq!(
        h.state.best_lit(M, Side::Ask),
        Some(102),
        "RPI must not show in the public BBO"
    );

    let t = vec![h.tx(3, vec![ioc(Side::Bid, 102, 5)])];
    assert_eq!(
        fills(&h.run(t)),
        vec![(ids[0], 102, 5, false)],
        "API taker only sees lit"
    );

    let t = vec![h.retail(4, vec![ioc(Side::Bid, 102, 5)])];
    assert_eq!(
        fills(&h.run(t)),
        vec![(ids[1], 101, 5, true)],
        "retail gets the improved price"
    );
}

#[test]
fn lit_keeps_priority_unless_rpi_improves_enough() {
    let mut h = H::with_min_improvement(2);
    let t = vec![
        h.tx(1, vec![post(Side::Ask, 102, 10)]),
        h.tx(2, vec![rpi(Side::Ask, 101, 10)]),
    ];
    let ids = accepted(&h.run(t));
    let t = vec![h.retail(4, vec![ioc(Side::Bid, 105, 15)])];
    assert_eq!(fills(&h.run(t)), vec![(ids[0], 102, 10, false), (ids[1], 101, 5, true)]);
}

#[test]
fn forged_retail_attestation_is_rejected() {
    let mut h = H::new();
    h.nonces[4] += 1;
    let body = UserTxBody {
        account: 4,
        nonce: h.nonces[4],
        actions: vec![ioc(Side::Bid, 102, 5)],
    };
    let fake_gateway = Keypair::from_seed(b"not-a-registered-gateway");
    let tx = Tx::User(sign_user_tx(&h.keys[4], body, Some(&fake_gateway)));
    assert_eq!(rejections(&h.run(vec![tx])), vec![RejectReason::BadRetailAttestation]);
}

#[test]
fn rpi_must_be_post_only_and_cannot_cross() {
    let mut h = H::new();
    let t = vec![h.tx(1, vec![post(Side::Bid, 100, 10)])];
    h.run(t);
    let bad = Action::Place(NewOrder {
        market: M,
        side: Side::Ask,
        price: 105,
        qty: 1,
        tif: TimeInForce::Gtc,
        order_type: OrderType::Rpi,
        stp: StpMode::CancelMaker,
        client_id: 0,
    });
    let t = vec![h.tx(2, vec![bad, rpi(Side::Ask, 100, 5)])];
    let ev = h.run(t);
    assert_eq!(rejections(&ev), vec![RejectReason::RpiMustBePostOnly]);
    assert_eq!(cancels(&ev, CancelReason::PostOnlyWouldCross).len(), 1);
}

#[test]
fn mmp_trips_mid_sweep_and_freezes_maker() {
    let mut h = H::new();
    let cfg = MmpConfig {
        window_us: 10_000,
        qty_limit: 15,
        fill_limit: 0,
        freeze_us: 5_000,
    };
    let t = vec![
        h.tx(
            1,
            vec![
                Action::SetMmp {
                    market: M,
                    config: Some(cfg),
                },
                post(Side::Ask, 100, 10),
                post(Side::Ask, 101, 10),
                post(Side::Ask, 102, 10),
            ],
        ),
        h.tx(2, vec![post(Side::Ask, 103, 10)]),
    ];
    let ids = accepted(&h.run(t));
    let t = vec![h.tx(3, vec![ioc(Side::Bid, 110, 40)])];
    let ev = h.run(t);
    assert_eq!(
        fills(&ev),
        vec![
            (ids[0], 100, 10, false),
            (ids[1], 101, 10, false),
            (ids[3], 103, 10, false)
        ]
    );
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::MmpTriggered { account: 1, .. }))
    );
    assert_eq!(cancels(&ev, CancelReason::MmpTriggered), vec![ids[2]]);

    let t = vec![h.tx(1, vec![post(Side::Ask, 100, 1)])];
    assert_eq!(rejections(&h.run(t)), vec![RejectReason::MmpFrozen]);
    let t = vec![h.tx(1, vec![Action::ResetMmp { market: M }, post(Side::Ask, 100, 1)])];
    assert!(
        rejections(&h.run(t)).is_empty(),
        "reset unfreezes; protective phase runs first"
    );
}

#[test]
fn fok_is_all_or_nothing_even_when_mmp_pulls_liquidity() {
    let mut h = H::new();
    let cfg = MmpConfig {
        window_us: 10_000,
        qty_limit: 10,
        fill_limit: 0,
        freeze_us: 5_000,
    };
    let t = vec![h.tx(
        1,
        vec![
            Action::SetMmp {
                market: M,
                config: Some(cfg),
            },
            post(Side::Ask, 100, 10),
            post(Side::Ask, 101, 10),
        ],
    )];
    h.run(t);
    let t = vec![h.tx(2, vec![place(Side::Bid, 101, 20, TimeInForce::Fok)])];
    let ev = h.run(t);
    assert!(fills(&ev).is_empty());
    assert_eq!(cancels(&ev, CancelReason::FokUnfilled).len(), 1);
    assert_eq!(h.state.depth(M, Side::Ask, false, 5), vec![(100, 10), (101, 10)]);
}

#[test]
fn dead_man_switch_cancels_when_heartbeat_stops() {
    let mut h = H::new();
    let t = vec![h.tx(
        1,
        vec![
            Action::ScheduleCancelAll {
                timeout_us: Some(5_000),
            },
            post(Side::Bid, 99, 10),
        ],
    )];
    let start = h.ts + 1_000;
    h.run_at(start, t);
    let t = vec![h.tx(
        1,
        vec![Action::ScheduleCancelAll {
            timeout_us: Some(5_000),
        }],
    )];
    let ev = h.run_at(start + 4_000, t);
    assert!(cancels(&ev, CancelReason::DeadMan).is_empty());
    let ev = h.run_at(start + 8_000, vec![]);
    assert!(cancels(&ev, CancelReason::DeadMan).is_empty());
    let ev = h.run_at(start + 9_000, vec![]);
    assert_eq!(cancels(&ev, CancelReason::DeadMan).len(), 1);
    assert_eq!(h.state.best_lit(M, Side::Bid), None);
}

#[test]
fn self_trade_prevention_modes() {
    let mut h = H::new();
    let t = vec![
        h.tx(1, vec![post(Side::Ask, 100, 10)]),
        h.tx(2, vec![post(Side::Ask, 101, 10)]),
    ];
    let ids = accepted(&h.run(t));
    let t = vec![h.tx(1, vec![ioc(Side::Bid, 101, 5)])];
    let ev = h.run(t);
    assert_eq!(cancels(&ev, CancelReason::SelfTradePrevention), vec![ids[0]]);
    assert_eq!(fills(&ev), vec![(ids[1], 101, 5, false)]);
    let t = vec![h.tx(
        2,
        vec![Action::Place(NewOrder {
            market: M,
            side: Side::Bid,
            price: 101,
            qty: 5,
            tif: TimeInForce::Ioc,
            order_type: OrderType::Limit,
            stp: StpMode::CancelTaker,
            client_id: 0,
        })],
    )];
    let ev = h.run(t);
    assert!(fills(&ev).is_empty());
    assert_eq!(h.state.depth(M, Side::Ask, false, 1), vec![(101, 5)]);
}

#[test]
fn modify_keeps_priority_only_when_reducing() {
    let mut h = H::new();
    let t = vec![
        h.tx(1, vec![post(Side::Ask, 100, 10)]),
        h.tx(2, vec![post(Side::Ask, 100, 10)]),
    ];
    let ids = accepted(&h.run(t));
    let t = vec![h.tx(
        1,
        vec![Action::Modify {
            market: M,
            order_id: ids[0],
            price: 100,
            qty: 5,
        }],
    )];
    h.run(t);
    let t = vec![h.tx(3, vec![ioc(Side::Bid, 100, 1)])];
    assert_eq!(fills(&h.run(t))[0].0, ids[0], "reduced order keeps its place");
    let t = vec![h.tx(
        1,
        vec![Action::Modify {
            market: M,
            order_id: ids[0],
            price: 100,
            qty: 20,
        }],
    )];
    h.run(t);
    let t = vec![h.tx(3, vec![ioc(Side::Bid, 100, 1)])];
    assert_eq!(fills(&h.run(t))[0].0, ids[1], "size-up goes to the back of the queue");
}

#[test]
fn replay_protection_and_bad_signatures() {
    let mut h = H::new();
    let tx = h.tx(1, vec![post(Side::Bid, 90, 1)]);
    assert!(rejections(&h.run(vec![tx.clone()])).is_empty());
    assert_eq!(rejections(&h.run(vec![tx])), vec![RejectReason::StaleNonce]);
    let mut forged = h.tx(1, vec![post(Side::Bid, 90, 1)]);
    if let Tx::User(u) = &mut forged {
        u.body.account = 2;
    }
    assert_eq!(rejections(&h.run(vec![forged])), vec![RejectReason::BadSignature]);
}

#[test]
fn collateral_is_conserved() {
    let mut h = H::new();
    let total = |s: &State| s.accounts.values().map(|a| a.collateral).sum::<i128>() + s.fee_pool;
    let before = total(&h.state);
    let t = vec![h.tx(1, vec![post(Side::Ask, 1000, 7), post(Side::Bid, 990, 9)])];
    h.run(t);
    let t = vec![
        h.tx(2, vec![ioc(Side::Bid, 1000, 7)]),
        h.retail(3, vec![ioc(Side::Ask, 990, 9)]),
    ];
    h.run(t);
    assert_eq!(total(&h.state), before);
    assert!(h.state.fee_pool > 0);
}

#[test]
fn replay_matches_and_detects_tampering() {
    let mut h = H::new();
    let op = h.op.pubkey();
    let mut records = Vec::new();
    let mut shadow = State::new(op);
    let mut prev_hash = [0u8; 32];
    let mut prev_root = shadow.root();
    let genesis_ts = 10_000_000;
    let mut batches: Vec<Vec<Tx>> = Vec::new();
    let mut g = vec![h.sys(SystemAction::CreateMarket(MarketConfig {
        id: 9,
        symbol: "X".into(),
        maker_fee_bps: 0,
        taker_fee_bps: 0,
        rpi_min_improvement_ticks: 1,
    }))];
    g.push(h.sys(SystemAction::RegisterAccount {
        account: 1,
        pubkey: h.keys[1].pubkey(),
    }));
    batches.push(g);
    for (height, txs) in batches.into_iter().enumerate() {
        let ts = genesis_ts + height as u64;
        let events = apply_batch(&mut shadow, ts, &txs).unwrap();
        let root = shadow.root();
        let header = BatchHeader {
            version: 1,
            height: height as u64,
            timestamp: ts,
            prev_header_hash: prev_hash,
            prev_state_root: prev_root,
            state_root: root,
            tx_root: commit::tx_root(&txs),
            event_root: commit::event_root(&events),
            tx_count: txs.len() as u32,
            event_count: events.len() as u32,
        };
        prev_hash = nd_crypto::header_hash(&header);
        prev_root = root;
        records.push(BatchRecord {
            header: nd_crypto::sign_header(&h.op, header),
            txs,
            events,
        });
    }
    let mut r = Replayer::new(op);
    for rec in &records {
        r.apply(rec).unwrap();
    }
    assert_eq!(r.state_root, prev_root);

    let mut bad = records.clone();
    bad[0].txs.pop();
    assert!(Replayer::new(op).apply(&bad[0]).is_err());
    let mut bad = records.clone();
    bad[0].header.header.state_root[0] ^= 1;
    assert!(
        Replayer::new(op).apply(&bad[0]).is_err(),
        "header edit breaks the operator signature"
    );
}
