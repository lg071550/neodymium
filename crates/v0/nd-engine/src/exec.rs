use std::collections::{BTreeMap, BTreeSet};

use nd_types::*;

use crate::state::{Account, Market, MmpState, RestingOrder, State};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchError {
    TimestampWentBackwards { last: Timestamp, got: Timestamp },
}

impl std::fmt::Display for BatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BatchError::TimestampWentBackwards { last, got } => {
                write!(
                    f,
                    "batch timestamp {got} is earlier than previous batch timestamp {last}"
                )
            }
        }
    }
}

impl std::error::Error for BatchError {}

pub fn apply_batch(state: &mut State, timestamp: Timestamp, txs: &[Tx]) -> Result<Vec<EventRecord>, BatchError> {
    if timestamp < state.last_timestamp {
        return Err(BatchError::TimestampWentBackwards {
            last: state.last_timestamp,
            got: timestamp,
        });
    }
    state.last_timestamp = timestamp;

    let mut ex = Exec {
        s: state,
        ts: timestamp,
        events: Vec::new(),
        tx_index: NO_TX,
        action_index: NO_ACTION,
    };
    ex.fire_dead_man_switches();

    let mut accepted: Vec<(u32, &Tx, bool)> = Vec::with_capacity(txs.len());
    for (i, tx) in txs.iter().enumerate() {
        ex.at(i as u32, NO_ACTION);
        match ex.authenticate(tx) {
            Ok(retail) => accepted.push((i as u32, tx, retail)),
            Err(reason) => ex.emit(Event::TxRejected { reason }),
        }
    }

    for phase in PHASES {
        for &(i, tx, retail) in &accepted {
            match tx {
                Tx::System(stx) => {
                    if phase == Phase::Protective {
                        ex.at(i, 0);
                        if let Err(reason) = ex.apply_system(&stx.body.action) {
                            ex.emit(Event::ActionRejected { reason });
                        }
                    }
                }
                Tx::User(utx) => {
                    for (ai, action) in utx.body.actions.iter().enumerate() {
                        if action.phase() != phase {
                            continue;
                        }
                        ex.at(i, ai as u16);
                        if let Err(reason) = ex.apply_action(utx.body.account, action, retail) {
                            ex.emit(Event::ActionRejected { reason });
                        }
                    }
                }
            }
        }
    }
    Ok(ex.events)
}

struct Exec<'a> {
    s: &'a mut State,
    ts: Timestamp,
    events: Vec<EventRecord>,
    tx_index: u32,
    action_index: u16,
}

#[derive(Default)]
struct Plan {
    steps: Vec<Step>,
    filled: Qty,
    stp_cancel_taker: bool,
}

enum Step {
    Fill {
        maker_order: OrderId,
        price: Price,
        qty: Qty,
        rpi: bool,
    },
    StpCancelMaker {
        maker_order: OrderId,
    },
}

type Res = Result<(), RejectReason>;

impl Exec<'_> {
    fn at(&mut self, tx_index: u32, action_index: u16) {
        self.tx_index = tx_index;
        self.action_index = action_index;
    }

    fn emit(&mut self, event: Event) {
        self.events.push(EventRecord {
            tx_index: self.tx_index,
            action_index: self.action_index,
            event,
        });
    }

    fn authenticate(&mut self, tx: &Tx) -> Result<bool, RejectReason> {
        match tx {
            Tx::System(stx) => {
                let bytes = nd_crypto::encode(&stx.body);
                if !nd_crypto::verify(&self.s.operator, domain::SYSTEM_TX, &bytes, &stx.signature) {
                    return Err(RejectReason::BadSignature);
                }
                if stx.body.nonce <= self.s.operator_nonce {
                    return Err(RejectReason::StaleNonce);
                }
                self.s.operator_nonce = stx.body.nonce;
                Ok(false)
            }
            Tx::User(utx) => {
                let body = &utx.body;
                if body.actions.is_empty() || body.actions.len() > MAX_ACTIONS_PER_TX {
                    return Err(RejectReason::BadActionCount);
                }
                let (pubkey, last_nonce) = match self.s.accounts.get(&body.account) {
                    Some(a) => (a.pubkey, a.last_nonce),
                    None => return Err(RejectReason::UnknownAccount),
                };
                let bytes = nd_crypto::encode(body);
                if !nd_crypto::verify(&pubkey, domain::USER_TX, &bytes, &utx.signature) {
                    return Err(RejectReason::BadSignature);
                }
                if body.nonce <= last_nonce {
                    return Err(RejectReason::StaleNonce);
                }
                let retail = match &utx.retail_attestation {
                    None => false,
                    Some(att) => {
                        let ok = self.s.retail_gateways.contains(&att.gateway)
                            && nd_crypto::verify(&att.gateway, domain::RETAIL_ATTESTATION, &bytes, &att.signature);
                        if !ok {
                            return Err(RejectReason::BadRetailAttestation);
                        }
                        true
                    }
                };
                self.s
                    .accounts
                    .get_mut(&body.account)
                    .expect("checked above")
                    .last_nonce = body.nonce;
                Ok(retail)
            }
        }
    }

    fn apply_system(&mut self, action: &SystemAction) -> Res {
        match action {
            SystemAction::RegisterAccount { account, pubkey } => {
                if self.s.accounts.contains_key(account) {
                    return Err(RejectReason::DuplicateAccount);
                }
                self.s.accounts.insert(*account, Account::new(*pubkey));
                self.emit(Event::AccountRegistered {
                    account: *account,
                    pubkey: *pubkey,
                });
            }
            SystemAction::RegisterRetailGateway { pubkey } => {
                self.s.retail_gateways.insert(*pubkey);
                self.emit(Event::RetailGatewayRegistered { pubkey: *pubkey });
            }
            SystemAction::Deposit { account, amount } => {
                let acct = self.s.accounts.get_mut(account).ok_or(RejectReason::UnknownAccount)?;
                acct.collateral += *amount as i128;
                self.emit(Event::Deposited {
                    account: *account,
                    amount: *amount,
                });
            }
            SystemAction::CreateMarket(cfg) => {
                if self.s.markets.contains_key(&cfg.id) {
                    return Err(RejectReason::DuplicateMarket);
                }
                self.s.markets.insert(
                    cfg.id,
                    Market {
                        config: cfg.clone(),
                        book: Default::default(),
                    },
                );
                self.emit(Event::MarketCreated { market: cfg.id });
            }
        }
        Ok(())
    }

    fn apply_action(&mut self, account: AccountId, action: &Action, retail: bool) -> Res {
        match action {
            Action::Place(o) => self.place(account, o, retail),
            Action::Cancel { market, order_id } => {
                self.check_owned(account, *market, *order_id)?;
                self.cancel_order(*order_id, CancelReason::User);
                Ok(())
            }
            Action::CancelByClientId { market, client_id } => {
                let id = *self
                    .s
                    .client_ids
                    .get(&(account, *client_id))
                    .ok_or(RejectReason::UnknownOrder)?;
                self.check_owned(account, *market, id)?;
                self.cancel_order(id, CancelReason::User);
                Ok(())
            }
            Action::CancelAll { market } => {
                if let Some(m) = market {
                    self.check_market(*m)?;
                }
                self.cancel_all(account, *market, CancelReason::MassCancel);
                Ok(())
            }
            Action::Modify {
                market,
                order_id,
                price,
                qty,
            } => self.modify(account, *market, *order_id, *price, *qty),
            Action::SetMmp { market, config } => {
                self.check_market(*market)?;
                if let Some(c) = config
                    && (c.window_us == 0 || c.freeze_us == 0 || (c.qty_limit == 0 && c.fill_limit == 0))
                {
                    return Err(RejectReason::InvalidMmpConfig);
                }
                let st = self.s.mmp.entry((account, *market)).or_default();
                st.config = *config;
                st.recent_fills.clear();
                self.emit(Event::MmpConfigured {
                    account,
                    market: *market,
                    enabled: config.is_some(),
                });
                Ok(())
            }
            Action::ResetMmp { market } => {
                self.check_market(*market)?;
                if let Some(st) = self.s.mmp.get_mut(&(account, *market)) {
                    st.frozen_until = 0;
                    st.recent_fills.clear();
                }
                self.emit(Event::MmpReset {
                    account,
                    market: *market,
                });
                Ok(())
            }
            Action::ScheduleCancelAll { timeout_us } => {
                let deadline = timeout_us.map(|t| self.ts.saturating_add(t));
                let acct = self.s.accounts.get_mut(&account).expect("authenticated account exists");
                if let Some(old) = acct.dead_man_deadline.take() {
                    self.s.dead_man_queue.remove(&(old, account));
                }
                acct.dead_man_deadline = deadline;
                if let Some(d) = deadline {
                    self.s.dead_man_queue.insert((d, account));
                }
                self.emit(Event::DeadManArmed { account, deadline });
                Ok(())
            }
        }
    }

    fn check_market(&self, market: MarketId) -> Res {
        if self.s.markets.contains_key(&market) {
            Ok(())
        } else {
            Err(RejectReason::UnknownMarket)
        }
    }

    fn check_owned(&self, account: AccountId, market: MarketId, order_id: OrderId) -> Res {
        let o = self.s.orders.get(&order_id).ok_or(RejectReason::UnknownOrder)?;
        if o.account != account {
            return Err(RejectReason::NotOwner);
        }
        if o.market != market {
            return Err(RejectReason::UnknownOrder);
        }
        Ok(())
    }

    fn mmp_frozen(&self, account: AccountId, market: MarketId) -> bool {
        self.s
            .mmp
            .get(&(account, market))
            .is_some_and(|st| st.is_frozen(self.ts))
    }

    fn post_only_crosses(&self, market: MarketId, side: Side, price: Price, rpi: bool) -> bool {
        let book = &self.s.markets[&market].book;
        let opp = side.opposite();
        let crosses = |best: Option<Price>| {
            best.is_some_and(|b| match side {
                Side::Bid => price >= b,
                Side::Ask => price <= b,
            })
        };
        crosses(book.half(opp, false).best()) || (rpi && crosses(book.half(opp, true).best()))
    }

    fn place(&mut self, account: AccountId, o: &NewOrder, retail: bool) -> Res {
        self.check_market(o.market)?;
        if o.qty == 0 {
            return Err(RejectReason::ZeroQty);
        }
        if o.price == 0 {
            return Err(RejectReason::ZeroPrice);
        }
        let is_rpi = o.order_type == OrderType::Rpi;
        if is_rpi && o.tif != TimeInForce::PostOnly {
            return Err(RejectReason::RpiMustBePostOnly);
        }
        if o.client_id != 0 && self.s.client_ids.contains_key(&(account, o.client_id)) {
            return Err(RejectReason::DuplicateClientId);
        }
        let can_rest = matches!(o.tif, TimeInForce::Gtc | TimeInForce::PostOnly);
        if can_rest && self.mmp_frozen(account, o.market) {
            return Err(RejectReason::MmpFrozen);
        }

        let id = self.s.next_order_id;
        self.s.next_order_id += 1;
        self.emit(Event::OrderAccepted {
            order_id: id,
            account,
            market: o.market,
            side: o.side,
            price: o.price,
            qty: o.qty,
            tif: o.tif,
            order_type: o.order_type,
            client_id: o.client_id,
            retail,
        });

        if o.tif == TimeInForce::PostOnly {
            if self.post_only_crosses(o.market, o.side, o.price, is_rpi) {
                self.emit_cancel(id, account, o.market, o.qty, CancelReason::PostOnlyWouldCross);
            } else {
                self.rest(id, account, o, o.qty);
            }
            return Ok(());
        }

        let plan = self.plan_taker(account, o, retail);
        if o.tif == TimeInForce::Fok && plan.filled < o.qty {
            self.emit_cancel(id, account, o.market, o.qty, CancelReason::FokUnfilled);
            return Ok(());
        }
        for step in &plan.steps {
            match *step {
                Step::StpCancelMaker { maker_order } => {
                    self.cancel_order(maker_order, CancelReason::SelfTradePrevention)
                }
                Step::Fill {
                    maker_order,
                    price,
                    qty,
                    rpi,
                } => self.fill(id, account, o.side, o.market, maker_order, price, qty, rpi),
            }
        }

        let remaining = o.qty - plan.filled;
        if remaining > 0 {
            if plan.stp_cancel_taker {
                self.emit_cancel(id, account, o.market, remaining, CancelReason::SelfTradePrevention);
            } else if o.tif == TimeInForce::Gtc {
                self.rest(id, account, o, remaining);
            } else {
                self.emit_cancel(id, account, o.market, remaining, CancelReason::IocRemainder);
            }
        }
        Ok(())
    }

    fn plan_taker(&self, account: AccountId, o: &NewOrder, retail: bool) -> Plan {
        let market = &self.s.markets[&o.market];
        let maker_side = o.side.opposite();
        let within_limit = |p: Price| match o.side {
            Side::Bid => p <= o.price,
            Side::Ask => p >= o.price,
        };
        let mut lit = market.book.half(maker_side, false).iter_priority().peekable();
        let mut rpi = retail.then(|| market.book.half(maker_side, true).iter_priority().peekable());
        let mut tripped: BTreeSet<AccountId> = BTreeSet::new();
        let mut usage: BTreeMap<AccountId, (u128, u32)> = BTreeMap::new();
        let mut plan = Plan::default();
        let mut remaining = o.qty;

        while remaining > 0 {
            while let Some(&(_, id)) = lit.peek() {
                if !tripped.contains(&self.s.orders[&id].account) {
                    break;
                }
                lit.next();
            }
            if let Some(it) = rpi.as_mut() {
                while let Some(&(_, id)) = it.peek() {
                    if !tripped.contains(&self.s.orders[&id].account) {
                        break;
                    }
                    it.next();
                }
            }

            let l = lit.peek().copied();
            let r = rpi.as_mut().and_then(|it| it.peek().copied());
            let ((price, maker_order), is_rpi) = match (l, r) {
                (None, None) => break,
                (Some(l), None) => (l, false),
                (None, Some(r)) => (r, true),
                (Some(l), Some(r)) => {
                    if rpi_wins(market, o.side, l.0, r.0) {
                        (r, true)
                    } else {
                        (l, false)
                    }
                }
            };
            if !within_limit(price) {
                break;
            }
            if is_rpi {
                rpi.as_mut().expect("rpi candidate implies iterator").next();
            } else {
                lit.next();
            }

            let maker = &self.s.orders[&maker_order];
            if maker.account == account {
                match o.stp {
                    StpMode::CancelMaker => {
                        plan.steps.push(Step::StpCancelMaker { maker_order });
                        continue;
                    }
                    StpMode::CancelTaker => {
                        plan.stp_cancel_taker = true;
                        break;
                    }
                    StpMode::CancelBoth => {
                        plan.steps.push(Step::StpCancelMaker { maker_order });
                        plan.stp_cancel_taker = true;
                        break;
                    }
                }
            }

            let qty = remaining.min(maker.remaining);
            plan.steps.push(Step::Fill {
                maker_order,
                price,
                qty,
                rpi: is_rpi,
            });
            plan.filled += qty;
            remaining -= qty;

            if let Some(st) = self.s.mmp.get(&(maker.account, o.market))
                && let Some(cfg) = st.config
            {
                let u = usage.entry(maker.account).or_insert_with(|| st.window_totals(self.ts));
                u.0 += qty as u128;
                u.1 += 1;
                if MmpState::would_trip(&cfg, u.0, u.1) {
                    tripped.insert(maker.account);
                }
            }
        }
        plan
    }

    #[allow(clippy::too_many_arguments)]
    fn fill(
        &mut self,
        taker_order: OrderId,
        taker_account: AccountId,
        taker_side: Side,
        market: MarketId,
        maker_order: OrderId,
        price: Price,
        qty: Qty,
        rpi: bool,
    ) {
        let (maker_account, maker_done) = {
            let mo = self
                .s
                .orders
                .get_mut(&maker_order)
                .expect("plan only references live orders");
            mo.remaining -= qty;
            (mo.account, mo.remaining == 0)
        };
        if maker_done {
            self.remove_order(maker_order);
        }

        let cfg = &self.s.markets[&market].config;
        let notional = price as i128 * qty as i128;
        let maker_fee = notional * cfg.maker_fee_bps as i128 / 10_000;
        let taker_fee = notional * cfg.taker_fee_bps as i128 / 10_000;
        let q = qty as i128;
        let (taker_delta, maker_delta) = match taker_side {
            Side::Bid => (q, -q),
            Side::Ask => (-q, q),
        };
        self.settle(taker_account, market, taker_delta, price, taker_fee);
        self.settle(maker_account, market, maker_delta, price, maker_fee);
        self.emit(Event::Fill {
            market,
            maker_order,
            taker_order,
            maker_account,
            taker_account,
            taker_side,
            price,
            qty,
            maker_fee,
            taker_fee,
            rpi,
        });
        self.record_mmp(maker_account, market, qty);
    }

    fn settle(&mut self, account: AccountId, market: MarketId, delta: i128, price: Price, fee: i128) {
        let acct = self.s.accounts.get_mut(&account).expect("order owner exists");
        let pos = acct.positions.entry(market).or_insert(0);
        *pos += delta;
        if *pos == 0 {
            acct.positions.remove(&market);
        }
        acct.collateral -= delta * price as i128 + fee;
        self.s.fee_pool += fee;
    }

    fn record_mmp(&mut self, account: AccountId, market: MarketId, qty: Qty) {
        let ts = self.ts;
        let Some(st) = self.s.mmp.get_mut(&(account, market)) else {
            return;
        };
        let Some(cfg) = st.config else { return };
        let cutoff = ts.saturating_sub(cfg.window_us);
        while st.recent_fills.front().is_some_and(|&(t, _)| t < cutoff) {
            st.recent_fills.pop_front();
        }
        st.recent_fills.push_back((ts, qty));
        let (q, c) = st.window_totals(ts);
        if !MmpState::would_trip(&cfg, q, c) {
            return;
        }
        let frozen_until = ts.saturating_add(cfg.freeze_us);
        st.frozen_until = frozen_until;
        st.recent_fills.clear();
        self.emit(Event::MmpTriggered {
            account,
            market,
            frozen_until,
        });
        self.cancel_all(account, Some(market), CancelReason::MmpTriggered);
    }

    fn modify(&mut self, account: AccountId, market: MarketId, order_id: OrderId, price: Price, qty: Qty) -> Res {
        self.check_owned(account, market, order_id)?;
        if qty == 0 {
            return Err(RejectReason::ZeroQty);
        }
        if price == 0 {
            return Err(RejectReason::ZeroPrice);
        }
        let o = self.s.orders[&order_id].clone();
        if price == o.price && qty <= o.remaining {
            self.s.orders.get_mut(&order_id).expect("checked").remaining = qty;
            self.emit(Event::OrderModified {
                order_id,
                price,
                qty,
                kept_priority: true,
            });
            return Ok(());
        }
        if self.mmp_frozen(account, market) {
            return Err(RejectReason::MmpFrozen);
        }
        let is_rpi = o.order_type == OrderType::Rpi;
        if price != o.price && self.post_only_crosses(market, o.side, price, is_rpi) {
            return Err(RejectReason::PostOnlyWouldCross);
        }
        let seq = self.s.next_seq;
        self.s.next_seq += 1;
        let half = self
            .s
            .markets
            .get_mut(&market)
            .expect("checked")
            .book
            .half_mut(o.side, is_rpi);
        half.remove(o.price, o.seq);
        half.insert(price, seq, order_id);
        let ro = self.s.orders.get_mut(&order_id).expect("checked");
        ro.price = price;
        ro.remaining = qty;
        ro.seq = seq;
        self.emit(Event::OrderModified {
            order_id,
            price,
            qty,
            kept_priority: false,
        });
        Ok(())
    }

    fn rest(&mut self, id: OrderId, account: AccountId, o: &NewOrder, remaining: Qty) {
        let seq = self.s.next_seq;
        self.s.next_seq += 1;
        let is_rpi = o.order_type == OrderType::Rpi;
        self.s
            .markets
            .get_mut(&o.market)
            .expect("checked")
            .book
            .half_mut(o.side, is_rpi)
            .insert(o.price, seq, id);
        self.s.orders.insert(
            id,
            RestingOrder {
                id,
                account,
                market: o.market,
                side: o.side,
                price: o.price,
                remaining,
                order_type: o.order_type,
                client_id: o.client_id,
                seq,
            },
        );
        self.s
            .accounts
            .get_mut(&account)
            .expect("authenticated")
            .open_orders
            .insert(id);
        if o.client_id != 0 {
            self.s.client_ids.insert((account, o.client_id), id);
        }
        self.emit(Event::OrderRested {
            order_id: id,
            remaining,
        });
    }

    fn remove_order(&mut self, id: OrderId) -> RestingOrder {
        let o = self.s.orders.remove(&id).expect("removing a live order");
        self.s
            .markets
            .get_mut(&o.market)
            .expect("order market exists")
            .book
            .half_mut(o.side, o.order_type == OrderType::Rpi)
            .remove(o.price, o.seq);
        if let Some(acct) = self.s.accounts.get_mut(&o.account) {
            acct.open_orders.remove(&id);
        }
        if o.client_id != 0 {
            self.s.client_ids.remove(&(o.account, o.client_id));
        }
        o
    }

    fn cancel_order(&mut self, id: OrderId, reason: CancelReason) {
        let o = self.remove_order(id);
        self.emit_cancel(id, o.account, o.market, o.remaining, reason);
    }

    fn emit_cancel(
        &mut self,
        order_id: OrderId,
        account: AccountId,
        market: MarketId,
        remaining: Qty,
        reason: CancelReason,
    ) {
        self.emit(Event::OrderCancelled {
            order_id,
            account,
            market,
            remaining,
            reason,
        });
    }

    fn cancel_all(&mut self, account: AccountId, market: Option<MarketId>, reason: CancelReason) {
        let Some(acct) = self.s.accounts.get(&account) else {
            return;
        };
        let ids: Vec<OrderId> = acct
            .open_orders
            .iter()
            .copied()
            .filter(|id| market.is_none_or(|m| self.s.orders[id].market == m))
            .collect();
        for id in ids {
            self.cancel_order(id, reason);
        }
    }

    fn fire_dead_man_switches(&mut self) {
        while let Some(&(deadline, account)) = self.s.dead_man_queue.first() {
            if deadline > self.ts {
                break;
            }
            self.s.dead_man_queue.pop_first();
            if let Some(acct) = self.s.accounts.get_mut(&account) {
                acct.dead_man_deadline = None;
            }
            self.emit(Event::DeadManTriggered { account });
            self.cancel_all(account, None, CancelReason::DeadMan);
        }
    }
}

fn rpi_wins(market: &Market, taker_side: Side, lit_price: Price, rpi_price: Price) -> bool {
    let improvement = match taker_side {
        Side::Bid => lit_price as i128 - rpi_price as i128,
        Side::Ask => rpi_price as i128 - lit_price as i128,
    };
    improvement >= market.config.rpi_min_improvement_ticks as i128
}
