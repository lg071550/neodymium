use nd_types::*;
pub use nd_zk::eddsa::SecretKey;

use crate::records::*;
use crate::store::Store;
use crate::{Engine, Fatal, MemStore, VerifyAll};

pub const MARKET: MarketId = 1;

pub fn sign_tx(key: &SecretKey, body: TxBody, frontend: Option<&SecretKey>) -> SignedTx {
    let h = nd_zk::txhash::tx_hash(&body);
    let sig = key.sign(h).to_bytes();
    let frontend = frontend.map(|f| FrontendSig {
        key: f.pubkey(),
        sig: f.sign(nd_zk::txhash::frontend_message(h)).to_bytes(),
    });
    SignedTx { body, sig, frontend }
}

pub fn sign_prices(key: &SecretKey, batch: PriceBatch) -> SignedPriceBatch {
    let sig = key.sign(nd_zk::txhash::price_batch_hash(&batch)).to_bytes();
    SignedPriceBatch { batch, sig }
}

pub fn order(side: Side, price: Price, qty: Qty, tif: TimeInForce) -> NewOrder {
    NewOrder {
        market: MARKET,
        side,
        price,
        qty,
        tif,
        kind: OrderKind::Limit,
        stp: StpMode::CancelMaker,
        client_id: 0,
        reduce_only: false,
    }
}

pub fn post(side: Side, price: Price, qty: Qty) -> Action {
    Action::Place(order(side, price, qty, TimeInForce::PostOnly))
}

pub fn ioc(side: Side, price: Price, qty: Qty) -> Action {
    Action::Place(order(side, price, qty, TimeInForce::Ioc))
}

pub fn gtc(side: Side, price: Price, qty: Qty) -> Action {
    Action::Place(order(side, price, qty, TimeInForce::Gtc))
}

pub fn fok(side: Side, price: Price, qty: Qty) -> Action {
    Action::Place(order(side, price, qty, TimeInForce::Fok))
}

pub fn rpi(side: Side, price: Price, qty: Qty) -> Action {
    Action::Place(NewOrder {
        kind: OrderKind::Rpi,
        ..order(side, price, qty, TimeInForce::PostOnly)
    })
}

pub struct Harness<S: Store = MemStore> {
    pub engine: Engine<S, VerifyAll>,
    pub genesis: Genesis,
    pub log: Vec<IngestEntry>,
    pub log_hash: Hash,
    pub keys: Vec<SecretKey>,
    nonces: Vec<u64>,
    pub frontend: SecretKey,
    pub oracle: SecretKey,
    pub seq: Seq,
    pub tick: Tick,
}

impl<S: Store> Harness<S> {
    pub fn new(n: u32) -> Self {
        Self::with_market(n, MarketConfig::new(MARKET, "TEST-PERP"))
    }

    pub fn with_market(n: u32, market: MarketConfig) -> Self {
        Self::with_config(n, market, Params::default())
    }

    pub fn with_config(n: u32, market: MarketConfig, params: Params) -> Self {
        Self::build(n, market, params, 1_000_000_000_000)
    }

    pub fn funded(n: u32, deposit: u64) -> Self {
        Self::build(n, MarketConfig::new(MARKET, "TEST-PERP"), Params::default(), deposit)
    }

    pub fn build(n: u32, market: MarketConfig, params: Params, deposit: u64) -> Self {
        Self::build_markets(n, vec![market], params, deposit)
    }

    pub fn build_markets(n: u32, markets: Vec<MarketConfig>, params: Params, deposit: u64) -> Self {
        Self::build_rules(n, markets, params, deposit, crate::records::RULES_CURRENT)
    }

    pub fn build_rules(n: u32, markets: Vec<MarketConfig>, params: Params, deposit: u64, rules: u32) -> Self {
        let frontend = SecretKey::from_seed(b"frontend");
        let oracle = SecretKey::from_seed(b"oracle");
        let keys: Vec<SecretKey> = (0..=n)
            .map(|i| SecretKey::from_seed(format!("acct-{i}").as_bytes()))
            .collect();
        let genesis = Genesis {
            params,
            markets,
            frontend_keys: vec![frontend.pubkey()],
            pool_owner: [0; 20],
            pool_key: keys[0].pubkey(),
            pool_seed: 0,
            oracle_key: oracle.pubkey(),
            rules,
        };
        let mut h = Self {
            engine: Engine::genesis(&genesis, VerifyAll),
            genesis: genesis.clone(),
            log: Vec::new(),
            log_hash: crate::log::genesis_log_hash(&genesis),
            nonces: vec![0; keys.len()],
            keys,
            frontend,
            oracle,
            seq: 0,
            tick: 1_000,
        };
        for i in 1..=n {
            let key = h.keys[i as usize].pubkey();
            let ev = h.apply(
                0,
                EntryBody::Dev(DevAction::CreateAccount {
                    owner: [i as u8; 20],
                    key,
                }),
            );
            assert!(matches!(ev[0].event, Event::AccountCreated { account, .. } if account == i));
            h.apply(
                0,
                EntryBody::Dev(DevAction::Credit {
                    account: i,
                    amount: deposit,
                }),
            );
        }
        h
    }

    pub fn oracle_update(&mut self, dt: Tick, prices: &[(MarketId, Price)]) -> Vec<EventRecord> {
        let batch = PriceBatch {
            timestamp_ms: self.tick + dt,
            prices: prices
                .iter()
                .map(|&(market, price)| OraclePrice { market, price })
                .collect(),
        };
        self.apply(dt, EntryBody::Oracle(sign_prices(&self.oracle, batch)))
    }

    pub fn liquidate(&mut self, dt: Tick, account: AccountId) -> Vec<EventRecord> {
        self.apply(dt, EntryBody::Liquidate { account })
    }

    pub fn apply(&mut self, dt: Tick, body: EntryBody) -> Vec<EventRecord> {
        self.try_apply(dt, body).expect("well-formed log")
    }

    pub fn try_apply(&mut self, dt: Tick, body: EntryBody) -> Result<Vec<EventRecord>, Fatal> {
        self.seq += 1;
        self.tick += dt;
        let mut out = Vec::new();
        let entry = IngestEntry {
            seq: self.seq,
            tick: self.tick,
            body,
        };
        self.engine.apply(&entry, &mut out)?;
        self.log_hash = crate::log::next_log_hash(&self.log_hash, &entry);
        self.log.push(entry);
        Ok(out)
    }

    pub fn signed(&mut self, account: AccountId, actions: Vec<Action>, retail: bool) -> SignedTx {
        self.nonces[account as usize] += 1;
        let body = TxBody {
            account,
            key_slot: 0,
            nonce: self.nonces[account as usize],
            actions,
        };
        sign_tx(&self.keys[account as usize], body, retail.then_some(&self.frontend))
    }

    pub fn submit(&mut self, account: AccountId, actions: Vec<Action>, retail: bool) -> Vec<EventRecord> {
        let tx = self.signed(account, actions, retail);
        self.apply(1, EntryBody::Tx(tx))
    }

    pub fn tx(&mut self, account: AccountId, actions: Vec<Action>) -> Vec<EventRecord> {
        let ev = self.submit(account, actions, false);
        self.settle_parked(ev)
    }

    pub fn retail(&mut self, account: AccountId, actions: Vec<Action>) -> Vec<EventRecord> {
        let ev = self.submit(account, actions, true);
        self.settle_parked(ev)
    }

    fn settle_parked(&mut self, mut ev: Vec<EventRecord>) -> Vec<EventRecord> {
        if let Some(t) = parked_until(&ev) {
            let more = self.tick_to(t + 1);
            ev.extend(more);
        }
        ev
    }

    pub fn tick_to(&mut self, tick: Tick) -> Vec<EventRecord> {
        let dt = tick.saturating_sub(self.tick);
        self.apply(dt, EntryBody::Tick)
    }

    pub fn position(&mut self, account: AccountId) -> i64 {
        self.engine.store.ledger(account).map_or(0, |l| l.position(MARKET))
    }

    pub fn best(&mut self, book: BookSide) -> Option<Price> {
        self.engine.best_price(MARKET, book.side(), book.is_rpi())
    }

    pub fn depth(&mut self, book: BookSide, levels: usize) -> Vec<(Price, Qty)> {
        self.engine.depth(MARKET, book.side(), book.is_rpi(), levels)
    }
}

pub fn ladder(bid_top: Price, ask_top: Price, step: u64, levels: u16, size: Qty) -> LadderSpec {
    LadderSpec {
        market: MARKET,
        bid_top,
        ask_top,
        step,
        levels,
        size,
        rpi_bid: 0,
        rpi_ask: 0,
        rpi_size: 0,
        slot: 0,
    }
}

pub fn parked_until(ev: &[EventRecord]) -> Option<Tick> {
    ev.iter().find_map(|e| match e.event {
        Event::TxParked { effective_tick, .. } => Some(effective_tick),
        _ => None,
    })
}

pub fn fills(ev: &[EventRecord]) -> Vec<(OrderId, Price, Qty, bool)> {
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

pub fn accepted(ev: &[EventRecord]) -> Vec<OrderId> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::OrderAccepted { order_id, .. } => Some(order_id),
            _ => None,
        })
        .collect()
}

pub fn rejections(ev: &[EventRecord]) -> Vec<RejectReason> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::TxRejected { reason } | Event::ActionRejected { reason } | Event::OrderRejected { reason, .. } => {
                Some(reason)
            }
            _ => None,
        })
        .collect()
}

pub fn cancels(ev: &[EventRecord], reason: CancelReason) -> Vec<OrderId> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::OrderCancelled {
                order_id, reason: r, ..
            } if r == reason => Some(order_id),
            _ => None,
        })
        .collect()
}

pub fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)) | 1
}

pub struct Rng(pub u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(mix(seed))
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0 | 1;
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

pub fn random_flow<S: Store>(h: &mut Harness<S>, r: &mut Rng, n: usize, accounts: u32) -> Vec<EventRecord> {
    let mut all = Vec::new();
    for _ in 0..n {
        let acct = 1 + r.below(accounts as u64) as u32;
        let side = if r.below(2) == 0 { Side::Bid } else { Side::Ask };
        let price = 95 + r.below(11);
        let qty = 1 + r.below(20);
        let pick = |h: &mut Harness<S>, r: &mut Rng| -> Option<OrderId> {
            let open = &h.engine.store.activity(acct)?.open_orders;
            (!open.is_empty()).then(|| open[r.below(open.len() as u64) as usize].id)
        };
        let action = match r.below(16) {
            0..=4 => post(side, price, qty),
            5 => rpi(side, price, qty),
            6 | 7 => ioc(side, price, qty),
            8 => gtc(side, price, qty),
            9 => fok(side, price, qty),
            10 => Action::CancelAll { market: Some(MARKET) },
            11 => Action::DeadMan {
                timeout_ms: Some(20 + r.below(50) as u32),
            },
            12 => match pick(h, r) {
                Some(order_id) => Action::Cancel {
                    market: MARKET,
                    order_id,
                },
                None => post(side, price, qty),
            },
            13 => match pick(h, r) {
                Some(order_id) => Action::Amend {
                    market: MARKET,
                    order_id,
                    price,
                    qty,
                },
                None => post(side, price, qty),
            },
            14 if r.below(2) == 0 => {
                let bb = h.engine.best_price(MARKET, Side::Bid, false).unwrap_or(99);
                let ba = h.engine.best_price(MARKET, Side::Ask, false).unwrap_or(101);
                let ask_top = bb + 1 + r.below(2);
                let bid_top = ba.saturating_sub(1 + r.below(2)).min(ask_top - 1).max(10);
                let mut spec = ladder(bid_top, ask_top, 1 + r.below(2), 1 + r.below(4) as u16, 1 + r.below(8));
                if ask_top - bid_top >= 3 && r.below(2) == 0 {
                    spec.rpi_bid = bid_top + 1;
                    spec.rpi_ask = ask_top - 1;
                    spec.rpi_size = 3;
                }
                if r.below(5) == 0 {
                    Action::ClearLadder { market: MARKET }
                } else {
                    Action::SetLadder(spec)
                }
            }
            14 => Action::SetMmp {
                market: MARKET,
                config: Some(MmpConfig {
                    window_ms: 100,
                    qty_limit: 10 + r.below(30),
                    fill_limit: 0,
                    freeze_ms: 50,
                    notional_limit: 0,
                    delta_limit: 0,
                }),
            },
            _ => Action::ResetMmp { market: MARKET },
        };
        let ev = h.submit(acct, vec![action], r.below(3) == 0);
        all.extend(ev);
        if r.below(8) == 0 {
            let t = h.tick + r.below(120);
            all.extend(h.tick_to(t));
        }
    }
    all
}
