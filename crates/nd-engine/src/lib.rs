pub mod adl_index;
mod inbox;
mod ladder;
pub use inbox::fold as inbox_fold;
pub mod funding;
pub mod insurance;
pub mod ledger;
mod leverage;
mod liquidation;
pub mod log;
pub mod margin;
mod matching;
mod oracle;
pub mod owner;
mod pool;
pub mod records;
pub mod session;
pub mod shares;
pub mod store;
#[cfg(feature = "testkit")]
pub mod testkit;
mod triggers;
pub mod vault;
pub mod window;
mod withdraw;

use nd_types::*;

use records::*;
use store::Store;

pub use store::mem::MemStore;
pub use store::recording::Recording;
pub use store::tree::TreeStore;

pub trait SigPolicy {
    fn verify_tx(&self, key: &PubKey, tx: &SignedTx) -> bool;
    fn verify_frontend(&self, key: &PubKey, tx: &SignedTx, sig: &Sig) -> bool;
    fn verify_oracle(&self, key: &PubKey, b: &SignedPriceBatch) -> bool;
}

pub struct VerifyAll;

impl SigPolicy for VerifyAll {
    fn verify_tx(&self, key: &PubKey, tx: &SignedTx) -> bool {
        nd_zk::eddsa::verify_bytes(key, nd_zk::txhash::tx_hash(&tx.body), &tx.sig)
    }

    fn verify_frontend(&self, key: &PubKey, tx: &SignedTx, sig: &Sig) -> bool {
        let msg = nd_zk::txhash::frontend_message(nd_zk::txhash::tx_hash(&tx.body));
        nd_zk::eddsa::verify_bytes(key, msg, sig)
    }

    fn verify_oracle(&self, key: &PubKey, b: &SignedPriceBatch) -> bool {
        nd_zk::eddsa::verify_bytes(key, nd_zk::txhash::price_batch_hash(&b.batch), &b.sig)
    }
}

pub fn valid_key(key: &PubKey) -> bool {
    nd_zk::eddsa::PublicKey::from_bytes(key).is_some()
}

pub struct PreVerified;

impl SigPolicy for PreVerified {
    fn verify_tx(&self, _: &PubKey, _: &SignedTx) -> bool {
        true
    }

    fn verify_frontend(&self, _: &PubKey, _: &SignedTx, _: &Sig) -> bool {
        true
    }

    fn verify_oracle(&self, _: &PubKey, _: &SignedPriceBatch) -> bool {
        true
    }
}

pub trait EventSink {
    fn emit(&mut self, rec: EventRecord);
}

impl EventSink for Vec<EventRecord> {
    fn emit(&mut self, rec: EventRecord) {
        self.push(rec);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fatal {
    SeqGap { expected: Seq, got: Seq },
    TickBackwards { last: Tick, got: Tick },
}

impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Fatal {}

pub struct Engine<S: Store, V: SigPolicy = VerifyAll> {
    pub store: S,
    sigs: V,
    now: Tick,
    seq: Seq,
    index: u16,
    events: Vec<EventRecord>,

    rules: u32,

    fired: u64,
}

type Res = Result<(), RejectReason>;

pub const EXT_RULES: u16 = 0;

pub const EXT_TRIGGER_MARKETS: u16 = 0x8000;

pub const EXT_VAULT_REARM: u16 = 0x4000;

pub const SYS_FILL_BAND_BPS: u64 = 2_000;

pub const SYSTEM_CLIENT_ID: u64 = u64::MAX;

pub const INSURANCE_SUB: u8 = 255;

const FIRED_SEQ_SHIFT: u32 = 20;

const FIRED_V1_FLAG: u64 = 1 << 63;

pub fn validate_genesis(g: &Genesis) -> Result<(), &'static str> {
    if !g.params.dev_mode && g.pool_seed > 0 {
        return Err("unbacked pool_seed is forbidden outside dev_mode");
    }
    if g.rules >= RULES_V1 {
        validate_params_v1(&g.params)?;
        let mut ids: Vec<MarketId> = g.markets.iter().map(|m| m.id).collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.len() != g.markets.len() {
            return Err("duplicate market id");
        }
        for m in &g.markets {
            validate_market_v1(m)?;
            if g.rules >= RULES_V2 {
                validate_market_v2(m)?;
            }
        }
    }
    Ok(())
}

fn validate_params_v1(p: &Params) -> Result<(), &'static str> {
    let bps = |x: u32| x <= 10_000;
    let checks: [(bool, &'static str); 6] = [
        (p.v_shares > 0 && p.v_assets > 0, "v_shares and v_assets must be > 0"),
        (p.redeem_epoch_ms > 0, "redeem_epoch_ms must be > 0"),
        (
            p.liq_backstop_mm_den > 0 && p.liq_backstop_mm_num <= p.liq_backstop_mm_den,
            "liq_backstop_mm_num / liq_backstop_mm_den must be a fraction <= 1",
        ),
        (
            bps(p.instant_exit_fee_bps)
                && bps(p.liquidation_penalty_bps)
                && bps(p.insurance_penalty_share_bps)
                && bps(p.liquidity_reserve_bps)
                && bps(p.unwind_exit_bps)
                && bps(p.unwind_min_cap_bps)
                && p.max_vault_perf_fee_bps <= 10_000
                && p.min_operator_share_bps <= 10_000,
            "a bps parameter is above 10_000",
        ),
        (
            p.max_ladders_per_market <= 4,
            "max_ladders_per_market must be <= 4 (the circuit's ladder table)",
        ),
        (
            p.oracle_max_age_ms >= inbox::MIN_ORACLE_AGE_MS,
            "oracle_max_age_ms must be >= 100",
        ),
    ];
    match checks.iter().find(|(ok, _)| !ok) {
        Some((_, why)) => Err(why),
        None => Ok(()),
    }
}

fn validate_market_v1(m: &MarketConfig) -> Result<(), &'static str> {
    let t = &m.margin_tiers;
    let tiers_ok = !t.is_empty()
        && t.windows(2)
            .all(|w| w[0].max_notional < w[1].max_notional && w[0].im_bps <= w[1].im_bps && w[0].mm_bps <= w[1].mm_bps)
        && t.iter()
            .all(|x| x.mm_bps > 0 && x.mm_bps <= x.im_bps && x.im_bps <= 10_000);
    let checks: [(bool, &'static str); 4] = [
        (
            tiers_ok,
            "margin tiers must be non-empty, increasing, with 0 < mm <= im <= 10_000",
        ),
        (
            m.rpi_min_improvement_ticks >= 1,
            "rpi_min_improvement_ticks must be >= 1",
        ),
        (
            m.quote_per_tick_lot > 0 && m.min_qty > 0 && m.min_qty <= m.max_qty && m.max_price > 0,
            "market sizes must be positive",
        ),
        (
            m.mark_clamp_bps <= 10_000
                && m.price_band_bps <= 10_000
                && m.offhours.price_band_bps <= 10_000
                && m.offhours.index_band_bps <= 10_000,
            "a market band is above 10_000 bps",
        ),
    ];
    match checks.iter().find(|(ok, _)| !ok) {
        Some((_, why)) => Err(why),
        None => Ok(()),
    }
}

fn validate_market_v2(m: &MarketConfig) -> Result<(), &'static str> {
    const MAX_PRICE: u64 = 1 << 60;
    const MAX_QTY: u64 = 1 << 60;
    const MAX_NOTIONAL: u128 = 1 << 96;
    if m.max_price > MAX_PRICE || m.max_qty > MAX_QTY {
        return Err("max_price and max_qty must be at most 2^60");
    }
    if m.max_price as u128 * m.max_qty as u128 * m.quote_per_tick_lot as u128 > MAX_NOTIONAL {
        return Err("max_price x max_qty x quote_per_tick_lot must be at most 2^96");
    }
    Ok(())
}

fn system_parked(key: &SchedKey, p: &ParkedTaker) -> bool {
    key.phase == PHASE_TRIGGERED || p.orders.iter().any(|(_, o)| o.client_id == SYSTEM_CLIENT_ID)
}

fn stored_rules<S: Store>(store: &mut S) -> u32 {
    store
        .ext(EXT_RULES)
        .and_then(|b| b.try_into().ok())
        .map_or(RULES_V0, u32::from_le_bytes)
}

impl<S: Store, V: SigPolicy> Engine<S, V> {
    pub fn genesis(g: &Genesis, sigs: V) -> Self {
        validate_genesis(g).expect("valid genesis");
        let mut store = S::empty();
        let seed = i64::try_from(g.pool_seed).unwrap_or(i64::MAX);
        {
            let gl = store.globals_mut();
            gl.params = g.params.clone();
            gl.frontend_keys = g.frontend_keys.clone();
            gl.oracle_key = g.oracle_key;
            gl.next_account = POOL_ACCOUNT + 1;
            gl.next_vault = NLPV_VAULT_ID + 1;
            gl.vault_total = seed;
            gl.params.closed_days.sort_unstable();
            gl.params.closed_days.dedup();
            gl.vault_accounts = vec![
                (POOL_ACCOUNT, NLPV_VAULT_ID),
                (NLPV_CRYPTO_ACCOUNT, NLPV_VAULT_ID),
                (NLPV_TRADFI_ACCOUNT, NLPV_VAULT_ID),
                (NLPV_LIQUIDATOR_ACCOUNT, NLPV_VAULT_ID),
            ];
            gl.vault_accounts.sort_unstable_by_key(|x| x.0);
            if g.rules >= RULES_V1 {
                gl.owners = vec![((g.pool_owner, INSURANCE_SUB), INSURANCE_ACCOUNT)];
            }
        }
        for m in &g.markets {
            store.put_market(m.id, Market::new(m.clone()));
            store.globals_mut().markets.push(m.id);
        }
        let mut pool = Ledger::new(g.pool_owner);
        pool.collateral = seed;
        store.create_account(POOL_ACCOUNT, pool, Activity::new(g.pool_key));
        for sub in [NLPV_CRYPTO_ACCOUNT, NLPV_TRADFI_ACCOUNT, NLPV_LIQUIDATOR_ACCOUNT] {
            store.create_account(sub, Ledger::new(g.pool_owner), Activity::new(g.pool_key));
        }
        let mut ins_act = Activity::new([0; 32]);
        ins_act.keys.clear();
        store.create_account(INSURANCE_ACCOUNT, Ledger::new(g.pool_owner), ins_act);

        let mut name = [0u8; 32];
        name[..4].copy_from_slice(b"NLPV");
        store.put_vault(
            NLPV_VAULT_ID,
            VaultRecord {
                id: NLPV_VAULT_ID,
                operator: POOL_ACCOUNT,
                strategy_accounts: vec![
                    POOL_ACCOUNT,
                    NLPV_CRYPTO_ACCOUNT,
                    NLPV_TRADFI_ACCOUNT,
                    NLPV_LIQUIDATOR_ACCOUNT,
                ],
                params: VaultParams {
                    name,
                    lockup_ms: g.params.pool_lockup_ms,
                    perf_fee_bps: 0,
                    min_operator_share_bps: 0,
                    max_tvl: 0,
                    allowed_markets: MarketSet::All,
                    max_leverage: 0,
                    drawdown_brake_bps: 0,
                },
                total_shares: seed as u64,
                protocol_shares: seed as u64,
                pending_redeem_shares: 0,
                unwind: false,
                unwind_u_bps: 0,
                unwind_new_deposits: 0,
                next_request_id: 1,
                queue: Vec::new(),
                peak_equity: seed,
                is_protocol: true,
            },
        );
        if g.rules != RULES_V0 {
            store.put_ext(EXT_RULES, g.rules.to_le_bytes().to_vec());
        }
        let rules = stored_rules(&mut store);
        Self {
            store,
            sigs,
            now: 0,
            seq: 0,
            index: TX_INDEX,
            events: Vec::new(),
            rules,
            fired: 0,
        }
    }

    pub fn rules(&mut self) -> u32 {
        self.rules
    }

    pub fn v1(&mut self) -> bool {
        self.rules >= RULES_V1
    }

    pub fn v2(&mut self) -> bool {
        self.rules >= RULES_V2
    }

    pub fn v3(&mut self) -> bool {
        self.rules >= RULES_V3
    }

    pub fn v4(&self) -> bool {
        self.rules >= RULES_V4
    }

    pub fn v5(&self) -> bool {
        self.rules >= RULES_V5
    }

    pub(crate) fn set_rules(&mut self, rules: u32) {
        self.store.put_ext(EXT_RULES, rules.to_le_bytes().to_vec());
        self.rules = rules;
    }

    pub(crate) fn ext_get<T: borsh::BorshDeserialize>(&mut self, k: u16) -> Option<T> {
        self.store
            .ext(k)
            .map(|b| borsh::from_slice(&b).expect("extension record decodes"))
    }

    pub(crate) fn ext_put<T: borsh::BorshSerialize>(&mut self, k: u16, v: &T) {
        self.store.put_ext(k, nd_crypto::encode(v));
    }

    pub fn resume(mut store: S, sigs: V) -> Self {
        let (seq, now) = {
            let g = store.globals();
            (g.last_seq, g.last_tick)
        };
        let rules = stored_rules(&mut store);
        Self {
            store,
            sigs,
            now,
            seq,
            index: TX_INDEX,
            events: Vec::new(),
            rules,
            fired: 0,
        }
    }

    pub fn into_store(self) -> S {
        self.store
    }

    pub fn sigs(&self) -> &V {
        &self.sigs
    }

    pub fn now(&self) -> Tick {
        self.now
    }

    pub fn next_due(&mut self) -> Option<Tick> {
        self.store.sched_first().map(|(k, _)| k.due)
    }

    pub fn apply(&mut self, e: &IngestEntry, out: &mut impl EventSink) -> Result<(), Fatal> {
        let (last_seq, last_tick) = {
            let g = self.store.globals();
            (g.last_seq, g.last_tick)
        };
        if e.seq != last_seq + 1 {
            return Err(Fatal::SeqGap {
                expected: last_seq + 1,
                got: e.seq,
            });
        }
        if e.tick < last_tick {
            return Err(Fatal::TickBackwards {
                last: last_tick,
                got: e.tick,
            });
        }
        self.seq = e.seq;
        self.fired = 0;
        let gap = e.tick - last_tick > self.store.globals().params.max_gap_ticks;
        self.close_ticks(e.tick, gap);
        self.now = e.tick;
        self.index = SYSTEM_INDEX;
        self.accrue_funding();
        self.settle_vault_epochs();
        {
            let g = self.store.globals_mut();
            g.last_seq = e.seq;
            g.last_tick = e.tick;
        }
        self.now = e.tick;
        self.index = TX_INDEX;
        match &e.body {
            EntryBody::Tick => {}
            EntryBody::Tx(tx) => self.apply_tx(tx),
            EntryBody::Dev(d) => self.apply_dev(d),
            EntryBody::Oracle(b) => self.apply_oracle(b),
            EntryBody::Liquidate { account } => self.apply_liquidate(*account),
            EntryBody::Inbox(m) => self.apply_inbox(m),
            EntryBody::Owner(tx) => self.apply_owner_tx(tx),
        }
        for rec in self.events.drain(..) {
            out.emit(rec);
        }
        Ok(())
    }

    fn emit(&mut self, event: Event) {
        self.events.push(EventRecord {
            seq: self.seq,
            index: self.index,
            event,
        });
    }

    fn close_ticks(&mut self, to: Tick, gap: bool) {
        let v1 = self.v1();
        while let Some((key, item)) = self.store.sched_first() {
            if key.due >= to {
                break;
            }
            self.store.sched_remove(&key);
            self.now = key.due;
            self.index = SYSTEM_INDEX;
            match item {
                Scheduled::DeadMan { account } => self.fire_dead_man(account),

                Scheduled::Parked(p) if gap && v1 && system_parked(&key, &p) => {
                    let delay = p
                        .orders
                        .first()
                        .and_then(|(_, o)| self.store.market(o.market))
                        .map_or(0, |m| m.config.standard_delay_ms as Tick);
                    self.store
                        .sched_put(SchedKey { due: to + delay, ..key }, Scheduled::Parked(p));
                }
                Scheduled::Parked(p) if gap => self.expire_parked(&p),
                Scheduled::Parked(p) => self.execute_parked(&key, &p, v1),
                Scheduled::Liquidation {
                    account,
                    id,
                    order,
                    start,
                } => self.continue_liquidation(account, id, &order, &start, gap),
            }
        }
    }

    fn park(&mut self, tx: &SignedTx, class: OrderClass) {
        let orders: Vec<(u16, NewOrder)> = tx
            .body
            .actions
            .iter()
            .enumerate()
            .filter_map(|(i, a)| match a {
                Action::Place(o) => Some((i as u16, o.clone())),
                _ => None,
            })
            .collect();
        let delay = match self.store.market(orders[0].1.market) {
            Some(m) => match class {
                OrderClass::Standard => m.config.standard_delay_ms,
                OrderClass::Retail => m.config.retail_delay_ms,
            },
            None => {
                return self.emit(Event::TxRejected {
                    reason: RejectReason::UnknownMarket,
                });
            }
        };
        let account = tx.body.account;
        let effective_tick = self.now + delay as Tick;
        self.store.sched_put(
            SchedKey {
                due: effective_tick,
                phase: PHASE_PARKED,
                id: self.seq,
            },
            Scheduled::Parked(ParkedTaker {
                seq: self.seq,
                account,
                class,
                orders,
            }),
        );
        self.emit(Event::TxParked {
            account,
            order_class: class,
            effective_tick,
        });
    }

    fn execute_parked(&mut self, key: &SchedKey, p: &ParkedTaker, v1: bool) {
        let since = if v1 && key.phase == PHASE_TRIGGERED && key.id & FIRED_V1_FLAG != 0 {
            (key.id & !FIRED_V1_FLAG) >> FIRED_SEQ_SHIFT
        } else {
            p.seq
        };
        let may_rest = self
            .store
            .activity(p.account)
            .is_some_and(|a| a.mass_cancel_seq < since);
        let taker = if v1 && system_parked(key, p) {
            matching::Taker::System
        } else {
            matching::Taker::User
        };
        for (ai, o) in &p.orders {
            let id = order_id(p.seq, *ai);
            if let Err(reason) = self.place(p.account, id, o, p.class, may_rest, taker) {
                self.emit(Event::OrderRejected {
                    order_id: id,
                    account: p.account,
                    reason,
                });
            }
        }
    }

    fn expire_parked(&mut self, p: &ParkedTaker) {
        for (ai, o) in &p.orders {
            let id = order_id(p.seq, *ai);
            self.emit(Event::OrderCancelled {
                order_id: id,
                account: p.account,
                market: o.market,
                remaining: o.qty,
                reason: CancelReason::Expired,
            });
        }
    }

    fn apply_tx(&mut self, tx: &SignedTx) {
        let account = tx.body.account;
        let (class, order_class) = match self.authenticate(tx) {
            Ok(c) => c,
            Err(reason) => return self.emit(Event::TxRejected { reason }),
        };
        self.emit(Event::TxAccepted {
            account,
            class,
            order_class,
        });
        if !tx.body.actions.iter().any(|a| matches!(a, Action::DeadMan { .. })) {
            self.refresh_dead_man(account);
        }
        if class == TxClass::Taker {
            return self.park(tx, order_class);
        }
        for (i, action) in tx.body.actions.iter().enumerate() {
            self.index = i as u16;
            if let Err(reason) = self.apply_action(account, i as u16, action, order_class) {
                self.emit(Event::ActionRejected { reason });
            }
        }
    }

    fn authenticate(&mut self, tx: &SignedTx) -> Result<(TxClass, OrderClass), RejectReason> {
        let body = &tx.body;
        let class = classify(&body.actions)?;

        if self.v3()
            && body
                .actions
                .iter()
                .any(|a| matches!(a, Action::SetLadder(l) if l.levels > MAX_LADDER_LEVELS))
        {
            return Err(RejectReason::InvalidLadder);
        }
        let key = {
            let act = self.store.activity(body.account).ok_or(RejectReason::UnknownAccount)?;
            *act.keys.get(body.key_slot as usize).ok_or(RejectReason::UnknownKey)?
        };

        if key.scope == KeyScope::Revoked {
            return Err(RejectReason::KeyRevoked);
        }
        if !self.sigs.verify_tx(&key.pubkey, tx) {
            return Err(RejectReason::BadSignature);
        }
        if body.nonce <= key.nonce {
            return Err(RejectReason::StaleNonce);
        }
        if key.expiry.is_some_and(|e| self.now > e) {
            return Err(RejectReason::KeyExpired);
        }
        if !body.actions.iter().all(|a| key.scope.allows(a)) {
            return Err(RejectReason::KeyScopeDenied);
        }
        if self.v1() {
            if key.scope == KeyScope::CancelOnly && !self.cancel_only_ok(body.account, &body.actions) {
                return Err(RejectReason::KeyScopeDenied);
            }
            let reserved = body.actions.iter().any(|a| match a {
                Action::Place(o) | Action::PlaceTrigger { order: o, .. } => o.client_id == SYSTEM_CLIENT_ID,
                _ => false,
            });
            if reserved {
                return Err(RejectReason::OutOfRange);
            }
        }
        let frontend_ok = match (&tx.frontend, class) {
            (Some(fe), TxClass::Taker) => {
                let registered = self.store.globals().frontend_keys.contains(&fe.key);
                if !registered || !self.sigs.verify_frontend(&fe.key, tx, &fe.sig) {
                    return Err(RejectReason::BadFrontendSignature);
                }
                true
            }
            _ => false,
        };
        let limits = self.store.globals().params.retail_limits;
        let now = self.now;
        let orders = body.actions.len() as u64;
        let act = self.store.activity_mut(body.account).expect("checked above");
        act.keys[body.key_slot as usize].nonce = body.nonce;
        let under_limits = act
            .retail_windows
            .iter()
            .zip(limits)
            .all(|(w, limit)| w.totals(now).0.saturating_add(orders) <= limit as u64);
        let order_class = if frontend_ok && under_limits {
            for w in act.retail_windows.iter_mut() {
                w.add(now, orders);
            }
            OrderClass::Retail
        } else {
            OrderClass::Standard
        };
        Ok((class, order_class))
    }

    fn cancel_only_ok(&mut self, account: AccountId, actions: &[Action]) -> bool {
        if self.v2() {
            let protective = actions.iter().any(|a| match a {
                Action::CancelTrigger { market, order_id } => self.store.market(*market).is_some_and(|m| {
                    m.triggers
                        .iter()
                        .any(|t| t.id == *order_id && t.account == account && t.order.reduce_only)
                }),
                _ => false,
            });
            if protective {
                return false;
            }
        }
        let Some(act) = self.store.activity(account) else {
            return true;
        };
        actions.iter().all(|a| match a {
            Action::DeadMan { timeout_ms: None } => act.dead_man_timeout.is_none(),
            Action::DeadMan { timeout_ms: Some(t) } => act.dead_man_timeout.is_none_or(|cur| *t <= cur),
            Action::SetMmp { config: None, .. } | Action::ResetMmp { .. } => false,
            Action::SetMmp {
                market,
                config: Some(_),
            } => act.mmp(*market).is_none_or(|m| m.config.is_none()),
            _ => true,
        })
    }

    fn apply_action(&mut self, account: AccountId, ai: u16, action: &Action, class: OrderClass) -> Res {
        match action {
            Action::Place(o) => self.place(account, order_id(self.seq, ai), o, class, true, matching::Taker::User),
            Action::Cancel { market, order_id } => self.cancel_by_id(account, *market, *order_id),
            Action::CancelByClientId { market, client_id } => self.cancel_by_client_id(account, *market, *client_id),
            Action::CancelAll { market } => {
                if let Some(m) = market {
                    self.check_market(*m)?;
                }
                self.cancel_all(account, *market, CancelReason::MassCancel);
                if self.v1() {
                    self.cancel_triggers(account, *market);
                }
                self.mark_mass_cancel(account);
                Ok(())
            }
            Action::Amend {
                market,
                order_id,
                price,
                qty,
            } => self.amend(account, *market, *order_id, *price, *qty),
            Action::SetMmp { market, config } => self.set_mmp(account, *market, *config),
            Action::ResetMmp { market } => self.reset_mmp(account, *market),
            Action::DeadMan { timeout_ms } => {
                self.arm_dead_man(account, *timeout_ms);
                Ok(())
            }
            Action::SetLadder(spec) => self.set_ladder(account, order_id(self.seq, ai), spec),
            Action::ClearLadder { market } => {
                self.check_market(*market)?;
                self.clear_ladder(account, *market, CancelReason::User);
                Ok(())
            }
            Action::PlaceTrigger {
                order,
                trigger_price,
                above,
            } => self.place_trigger(account, order_id(self.seq, ai), order, *trigger_price, *above, class),
            Action::CancelTrigger { market, order_id } => self.cancel_trigger(account, *market, *order_id),
            Action::SetLeverage {
                market,
                leverage,
                isolated,
            } => self.set_leverage(account, *market, *leverage, *isolated),
            Action::PoolDeposit { amount } => self.pool_deposit(account, *amount),
            Action::PoolRedeem { shares } => self.pool_redeem(account, *shares),
            Action::VaultCreate { params } => self.vault_create(account, params),
            Action::VaultDeposit { vault, amount } => self.vault_deposit(*vault, account, *amount),
            Action::VaultRequestRedeem { vault, shares } => {
                self.vault_request_redeem(*vault, account, *shares, true, false)
            }
            Action::VaultCancelRedeem { vault, request } => self.vault_cancel_redeem(*vault, account, *request),
            Action::VaultSetParams {
                vault,
                max_tvl,
                drawdown_brake_bps,
            } => self.vault_set_params(account, *vault, *max_tvl, *drawdown_brake_bps),
            Action::VaultRebalance {
                vault,
                from,
                to,
                amount,
            } => self.vault_rebalance(account, *vault, *from, *to, *amount),
        }
    }

    fn check_market(&mut self, m: MarketId) -> Res {
        self.store.market(m).map(|_| ()).ok_or(RejectReason::UnknownMarket)
    }

    fn apply_dev(&mut self, d: &DevAction) {
        if !self.store.globals().params.dev_mode {
            return self.emit(Event::TxRejected {
                reason: RejectReason::DevDisabled,
            });
        }
        self.index = 0;
        match d {
            DevAction::CreateAccount { owner, key } => {
                if !valid_key(key) {
                    return self.emit(Event::ActionRejected {
                        reason: RejectReason::InvalidKey,
                    });
                }
                let account = {
                    let g = self.store.globals_mut();
                    if g.next_account >= RESERVED_ACCOUNT_START {
                        return self.emit(Event::ActionRejected {
                            reason: RejectReason::ReservedAccount,
                        });
                    }
                    let a = g.next_account;
                    g.next_account += 1;
                    a
                };
                self.store
                    .create_account(account, Ledger::new(*owner), Activity::new(*key));
                self.emit(Event::AccountCreated {
                    account,
                    owner: *owner,
                    key: *key,
                });
            }
            DevAction::AddKey {
                account,
                key,
                scope,
                expiry,
            } => {
                if !valid_key(key) || *scope == KeyScope::Revoked {
                    return self.emit(Event::ActionRejected {
                        reason: RejectReason::InvalidKey,
                    });
                }
                if self.vault_of_account(*account).is_some() && !is_nlpv_account(*account) {
                    return self.emit(Event::ActionRejected {
                        reason: RejectReason::VaultOperatorForbidden,
                    });
                }
                let Some(act) = self.store.activity_mut(*account) else {
                    return self.emit(Event::ActionRejected {
                        reason: RejectReason::UnknownAccount,
                    });
                };
                if act.keys.len() >= MAX_KEYS_PER_ACCOUNT {
                    return self.emit(Event::ActionRejected {
                        reason: RejectReason::TooManyKeys,
                    });
                }
                act.keys.push(SessionKey {
                    pubkey: *key,
                    nonce: 0,
                    scope: *scope,
                    expiry: *expiry,
                });
                let slot = (act.keys.len() - 1) as u8;
                self.emit(Event::KeyAdded {
                    account: *account,
                    slot,
                    key: *key,
                    scope: *scope,
                    expiry: *expiry,
                });
            }
            DevAction::Credit { account, amount } => {
                let Some(l) = self.store.ledger_mut(*account) else {
                    return self.emit(Event::ActionRejected {
                        reason: RejectReason::UnknownAccount,
                    });
                };
                let amt = i64::try_from(*amount).unwrap_or(i64::MAX);
                ledger::deposit(l, amt);
                let g = self.store.globals_mut();
                g.vault_total = g.vault_total.saturating_add(amt);
                self.emit(Event::Credited {
                    account: *account,
                    amount: *amount,
                });
            }
            DevAction::Withdraw { account, amount } => self.withdraw(*account, *amount),
        }
    }
}
