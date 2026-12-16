use nd_engine::ledger::check_invariants;
use nd_engine::records::*;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn credit(h: &mut H, account: AccountId, amount: u64) {
    h.apply(0, EntryBody::Dev(DevAction::Credit { account, amount }));
}

fn inbox(h: &mut H, kind: InboxKind, owner: Address, sub: u8, key: PubKey, amount: u64, arg: u32) -> Vec<EventRecord> {
    let index = h.engine.store.globals().inbox_count + 1;
    h.apply(
        1,
        EntryBody::Inbox(InboxMsg {
            index,
            kind,
            owner,
            sub,
            key,
            amount,
            arg,
        }),
    )
}

fn admin(h: &mut H, param: u32, value: u64) -> bool {
    let ev = inbox(h, InboxKind::Admin, [0; 20], 0, [0; 32], value, param);
    ev.iter().any(|e| matches!(e.event, Event::ParamChanged { .. }))
}

fn collateral(h: &mut H, a: AccountId) -> i64 {
    h.engine.store.ledger(a).unwrap().collateral
}

fn has(ev: &[EventRecord], f: impl Fn(&Event) -> bool) -> bool {
    ev.iter().any(|e| f(&e.event))
}

fn register_owner(h: &mut H, a: AccountId) {
    let g = h.engine.store.globals_mut();
    g.owners.push((([a as u8; 20], 0), a));
    g.owners.sort_unstable();
}

fn lev(market: MarketId, leverage: u16, isolated: bool) -> Action {
    Action::SetLeverage {
        market,
        leverage,
        isolated,
    }
}

fn in_market(m: MarketId, a: Action) -> Action {
    match a {
        Action::Place(o) => Action::Place(NewOrder { market: m, ..o }),
        other => other,
    }
}

fn test_market() -> MarketConfig {
    MarketConfig::new(MARKET, "TEST-PERP")
}

fn vault_params(brake_bps: u16) -> VaultParams {
    let mut name = [0u8; 32];
    name[..4].copy_from_slice(b"TEST");
    VaultParams {
        name,
        lockup_ms: 0,
        perf_fee_bps: 2_000,
        min_operator_share_bps: 500,
        max_tvl: 0,
        allowed_markets: MarketSet::All,
        max_leverage: 10,
        drawdown_brake_bps: brake_bps,
    }
}

fn create_vault(h: &mut H, operator: AccountId, brake_bps: u16) -> (VaultId, AccountId) {
    let ev = h.tx(
        operator,
        vec![Action::VaultCreate {
            params: vault_params(brake_bps),
        }],
    );
    ev.iter()
        .find_map(|e| match e.event {
            Event::VaultCreated {
                vault, trading_account, ..
            } => Some((vault, trading_account)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("vault created: {ev:?}"))
}

fn vault_tx(h: &mut H, operator: AccountId, va: AccountId, nonce: u64, actions: Vec<Action>) -> Vec<EventRecord> {
    let tx = sign_tx(
        &h.keys[operator as usize].clone(),
        TxBody {
            account: va,
            key_slot: 0,
            nonce,
            actions,
        },
        None,
    );
    let ev = h.apply(1, EntryBody::Tx(tx));
    match parked_until(&ev) {
        Some(t) => {
            let mut ev = ev;
            ev.extend(h.tick_to(t + 1));
            ev
        }
        None => ev,
    }
}

#[test]
fn c5_set_leverage_funds_an_isolated_bucket_only_from_free_cross_money() {
    let market = MarketConfig {
        margin_tiers: vec![MarginTier {
            max_notional: u64::MAX,
            im_bps: 100,
            mm_bps: 50,
        }],
        ..test_market()
    };
    for rules in [RULES_V0, RULES_CURRENT] {
        let mut h = H::build_rules(2, vec![market.clone()], Params::default(), 3_000, rules);
        credit(&mut h, 2, 10_000_000);
        h.oracle_update(1, &[(MARKET, 100)]);
        h.tx(2, vec![post(Side::Ask, 100, 2_500)]);
        h.tx(1, vec![lev(MARKET, 100, true)]);
        h.tx(1, vec![ioc(Side::Bid, 100, 2_500)]);
        assert_eq!(h.position(1), 2_500);
        assert_eq!(h.engine.isolated_total(1), 2_500, "100x of 250,000");
        let ev = h.tx(1, vec![lev(MARKET, 1, true)]);
        if rules == RULES_V0 {
            assert!(rejections(&ev).is_empty());
            assert_eq!(
                h.engine.isolated_total(1),
                250_000,
                "the review's scenario: a 250,000 bucket out of 3,000"
            );
        } else {
            assert_eq!(rejections(&ev), vec![RejectReason::InsufficientMargin]);
            assert_eq!(h.engine.isolated_total(1), 2_500, "nothing moved");
            assert!(
                rejections(&h.tx(1, vec![lev(MARKET, 90, true)])).is_empty(),
                "500 spare covers 90x"
            );
            check_invariants(&mut h.engine.store).unwrap();
        }
    }
}

#[test]
fn c4_dev_mode_cannot_be_switched_on_and_insurance_takes_l1_deposits() {
    let mut off = H::new(1);
    assert!(admin(&mut off, 7, 0), "dev mode can be switched off");
    assert!(!admin(&mut off, 7, 1), "and never back on");
    let mut h = H::new(1);
    assert!(!admin(&mut h, 7, 1), "dev mode cannot be switched on");
    assert_eq!(
        h.engine.account_of(&[0; 20], nd_engine::INSURANCE_SUB),
        Some(INSURANCE_ACCOUNT)
    );
    let key = h.keys[1].pubkey();
    let ev = inbox(
        &mut h,
        InboxKind::Deposit,
        [0; 20],
        nd_engine::INSURANCE_SUB,
        key,
        5_000,
        0,
    );
    assert!(has(&ev, |e| matches!(
        e,
        Event::Credited {
            account: INSURANCE_ACCOUNT,
            amount: 5_000
        }
    )));
    assert!(!has(&ev, |e| matches!(e, Event::KeyAdded { .. })), "no key on the fund");
    assert!(h.engine.store.activity(INSURANCE_ACCOUNT).unwrap().keys.is_empty());
    assert_eq!(h.engine.insurance_balance(), 5_000);
    let ev = inbox(
        &mut h,
        InboxKind::ForcedWithdraw,
        [0; 20],
        nd_engine::INSURANCE_SUB,
        [0; 32],
        5_000,
        0,
    );
    assert!(has(&ev, |e| matches!(e, Event::WithdrawalRejected { .. })));
    assert_eq!(h.engine.insurance_balance(), 5_000);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn c4_a_production_genesis_runs_the_pool_on_deposits_alone() {
    let params = Params {
        dev_mode: false,
        pool_lockup_ms: 0,
        ..Params::default()
    };
    let mut h = H::build_rules(0, vec![test_market()], params, 0, RULES_CURRENT);
    assert_eq!(h.engine.pool_nav(), 0);
    assert_eq!(h.engine.share_value(1_000_000), None, "no shares yet");
    assert!(has(
        &h.apply(1, EntryBody::Dev(DevAction::Credit { account: 1, amount: 1 })),
        |e| matches!(
            e,
            Event::TxRejected {
                reason: RejectReason::DevDisabled
            }
        )
    ));

    let key = h.keys[0].pubkey();
    inbox(&mut h, InboxKind::Deposit, [0xaa; 20], 0, key, 10_000_000_000, 0);
    let treasury = h.engine.account_of(&[0xaa; 20], 0).unwrap();
    h.oracle_update(1, &[(MARKET, 100)]);
    let send = |h: &mut H, nonce: u64, action: Action| {
        let tx = sign_tx(
            &h.keys[0].clone(),
            TxBody {
                account: treasury,
                key_slot: 0,
                nonce,
                actions: vec![action],
            },
            None,
        );
        h.apply(1, EntryBody::Tx(tx))
    };
    let ev = send(&mut h, 1, Action::PoolDeposit { amount: 4_000_000_000 });
    assert!(has(&ev, |e| matches!(
        e,
        Event::PoolDeposited {
            shares: 4_000_000_000,
            total_shares: 0,
            ..
        }
    )));
    assert_eq!(h.engine.pool_nav(), 4_000_000_000);
    let ev = send(&mut h, 2, Action::PoolRedeem { shares: 2_000_000_000 });
    let paid = ev
        .iter()
        .find_map(|e| match e.event {
            Event::PoolRedeemed { amount, .. } => Some(amount),
            _ => None,
        })
        .expect("paid at once");
    assert!(paid > 1_990_000_000 && paid < 2_000_000_000, "{paid}");
    assert_eq!(collateral(&mut h, treasury), 6_000_000_000 + paid as i64);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn h6_every_admin_parameter_is_bounded() {
    let mut h = H::new(1);
    for (p, v) in [
        (1, 501),
        (5, 99),
        (5, 10_001),
        (6, 2),
        (7, 1),
        (8, 0),
        (15, 0),
        (16, 10_001),
        (17, 0),
        (99, 1),
    ] {
        assert!(!admin(&mut h, p, v), "param {p} = {v} must be rejected");
    }
    for (p, v) in [(1, 500), (5, 10_000), (8, 1), (6, 1)] {
        assert!(admin(&mut h, p, v), "param {p} = {v} is in bounds");
    }
    let p = h.engine.store.globals().params.clone();
    assert_eq!((p.liquidation_penalty_bps, p.oracle_max_age_ms), (500, 10_000));

    let tiers = |h: &mut H| h.engine.store.market(MARKET).unwrap().config.margin_tiers.clone();
    assert_eq!(nd_engine::margin::max_leverage(&tiers(&mut h)), 20);
    assert!(!admin(&mut h, 15, 9), "20x to 9x more than halves it");
    assert!(admin(&mut h, 15, 10));
    let t = tiers(&mut h);
    assert_eq!(nd_engine::margin::max_leverage(&t), 10);
    assert_eq!((t[0].im_bps, t[0].mm_bps), (1_000, 250), "maintenance is kept");
    assert!(!admin(&mut h, 15, 4));
    assert!(admin(&mut h, 15, 5));
}

#[test]
fn h6_a_leverage_cap_stops_new_risk_without_liquidating() {
    let mut h = H::funded(2, 1_000);
    credit(&mut h, 2, 10_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 300)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 200)]);
    assert_eq!(h.position(1), 200, "20x");
    assert!(admin(&mut h, 15, 10));
    assert_eq!(h.engine.liquidatable(1), None);
    assert_eq!(h.engine.margin(1).unwrap().maintenance, 500);
    assert_eq!(
        rejections(&h.tx(1, vec![ioc(Side::Bid, 100, 1)])),
        vec![RejectReason::InsufficientMargin]
    );
}

#[test]
fn h6_the_pool_brake_keeps_its_high_water_mark() {
    let mut h = H::new(1);
    credit(&mut h, POOL_ACCOUNT, 1_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    let peak = |h: &mut H| h.engine.store.vault(NLPV_VAULT_ID).unwrap().peak_equity;
    assert!(admin(&mut h, 16, 2_000));
    assert_eq!(peak(&mut h), 1_000_000, "armed at the current equity");
    h.engine.store.vault_mut(NLPV_VAULT_ID).unwrap().peak_equity = 2_000_000;
    assert!(admin(&mut h, 16, 1_000));
    assert_eq!(peak(&mut h), 2_000_000, "kept: no quiet reset of a drawdown");
    assert!(admin(&mut h, 16, 0));
    assert!(admin(&mut h, 16, 2_000));
    assert_eq!(peak(&mut h), 1_000_000, "off and on again re-arms it");
}

#[test]
fn h8_a_deposit_with_no_account_id_left_is_refunded_and_the_inbox_moves_on() {
    let mut h = H::new(0);
    h.engine.store.globals_mut().next_account = RESERVED_ACCOUNT_START;
    let total = h.engine.store.globals().vault_total;
    let msg = InboxMsg {
        index: 1,
        kind: InboxKind::Deposit,
        owner: [0xdd; 20],
        sub: 0,
        key: h.keys[0].pubkey(),
        amount: 1_000_000,
        arg: 0,
    };
    let ev = h.apply(1, EntryBody::Inbox(msg.clone()));
    assert!(has(&ev, |e| matches!(
        e,
        Event::InboxApplied {
            index: 1,
            kind: InboxKind::Deposit
        }
    )));
    assert!(has(&ev, |e| matches!(
        e,
        Event::DepositRefunded {
            owner: [0xdd, ..],
            amount: 1_000_000
        }
    )));
    assert!(!has(&ev, |e| matches!(
        e,
        Event::Credited { .. } | Event::AccountCreated { .. } | Event::InboxRejected { .. }
    )));
    let g = h.engine.store.globals();
    assert_eq!(g.inbox_count, 1);
    assert_eq!(g.inbox_hash, nd_engine::inbox_fold(&[0; 32], &msg));
    assert_eq!(g.vault_total, total, "nothing was credited");
    assert!(admin(&mut h, 1, 100), "the next message goes through");
}

#[test]
fn h8_a_vault_costs_a_locked_deposit_and_vaults_are_bounded() {
    let mut h = H::funded(3, 10_000_000_000);
    h.apply(
        1,
        EntryBody::Dev(DevAction::Withdraw {
            account: 3,
            amount: 9_500_000_000,
        }),
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    for i in 0..4 {
        let (vid, _) = create_vault(&mut h, 1, 0);
        assert_eq!(h.engine.store.holder(vid, 1).unwrap().total_shares(), 1_000_000_000);
        assert_eq!(collateral(&mut h, 1), 10_000_000_000 - (i + 1) * 1_000_000_000);
    }
    let params = vault_params(0);
    assert_eq!(
        rejections(&h.tx(1, vec![Action::VaultCreate { params: params.clone() }])),
        vec![RejectReason::TooManyVaults]
    );
    assert_eq!(
        rejections(&h.tx(3, vec![Action::VaultCreate { params: params.clone() }])),
        vec![RejectReason::InsufficientMargin],
        "500 USDC is not enough"
    );
    check_invariants(&mut h.engine.store).unwrap();
    h.engine.store.globals_mut().next_account = RESERVED_ACCOUNT_START - 1_000;
    assert_eq!(
        rejections(&h.tx(2, vec![Action::VaultCreate { params }])),
        vec![RejectReason::ReservedAccount],
        "the last 1,024 ids are for users"
    );
}

#[test]
fn h9_ladder_slots_go_to_ladders_near_the_mark() {
    let mut h = H::build_rules(
        5,
        vec![MarketConfig::new(MARKET, "TEST-PERP")],
        Params::default(),
        1_000_000_000_000,
        RULES_V2,
    );
    credit(&mut h, POOL_ACCOUNT, 10_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    let at = |bid: Price, ask: Price, slot: u8| {
        Action::SetLadder(LadderSpec {
            slot,
            ..ladder(bid, ask, 1, 2, 1)
        })
    };
    assert!(rejections(&h.tx(1, vec![at(90, 110, 0)])).is_empty());
    assert_eq!(
        rejections(&h.tx(1, vec![at(89, 111, 1)])),
        vec![RejectReason::TooManyLadders],
        "one ladder per user and market"
    );
    assert!(
        rejections(&h.tx(1, vec![at(91, 109, 0)])).is_empty(),
        "its own slot is replaced"
    );
    for a in 2..=4 {
        assert!(rejections(&h.tx(a, vec![at(80, 120, 0)])).is_empty());
    }
    assert_eq!(
        rejections(&h.tx(5, vec![at(80, 120, 0)])),
        vec![RejectReason::TooManyLadders],
        "not strictly closer than the farthest"
    );
    let ev = h.tx(5, vec![at(85, 115, 0)]);
    let cleared = ev.iter().position(|e| {
        matches!(
            e.event,
            Event::LadderCleared {
                account: 4,
                reason: CancelReason::Evicted,
                ..
            }
        )
    });
    let set = ev
        .iter()
        .position(|e| matches!(e.event, Event::LadderSet { account: 5, .. }));
    assert!(
        cleared.is_some() && cleared < set,
        "the farthest (newest of a tie) goes first: {ev:?}"
    );
    assert!(h.engine.store.activity(4).unwrap().ladder_markets.is_empty());

    let ev = h.tx(0, vec![Action::SetLadder(ladder(99, 101, 1, 2, 1))]);
    assert!(has(&ev, |e| matches!(
        e,
        Event::LadderCleared {
            account: 3,
            reason: CancelReason::Evicted,
            ..
        }
    )));
    let mut owners: Vec<AccountId> = h
        .engine
        .store
        .market(MARKET)
        .unwrap()
        .ladders
        .iter()
        .map(|l| l.account)
        .collect();
    owners.sort_unstable();
    assert_eq!(owners, vec![0, 1, 2, 5]);
}

#[test]
fn h10_a_taker_cannot_cross_its_margin_away_at_the_band() {
    for rules in [RULES_V0, RULES_CURRENT] {
        let mut h = H::build_rules(2, vec![test_market()], Params::default(), 1_000, rules);
        credit(&mut h, 2, 10_000_000);
        h.oracle_update(1, &[(MARKET, 100)]);
        h.tx(2, vec![post(Side::Ask, 105, 200), post(Side::Bid, 95, 200)]);
        let ev = h.tx(1, vec![ioc(Side::Bid, 105, 200), ioc(Side::Ask, 95, 200)]);
        assert_eq!(h.position(1), 0);
        if rules == RULES_V0 {
            assert_eq!(collateral(&mut h, 1), -1_000, "the review's scenario");
            continue;
        }
        assert_eq!(cancels(&ev, CancelReason::MarginLimit).len(), 2, "{ev:?}");
        assert_eq!(
            fills(&ev).iter().map(|f| (f.1, f.2)).collect::<Vec<_>>(),
            vec![(105, 100), (95, 100)],
            "buys only what 1,000 margins at 105"
        );
        assert_eq!(collateral(&mut h, 1), 0, "it can lose its own money, nothing more");
        check_invariants(&mut h.engine.store).unwrap();
    }
}

#[test]
fn h10_an_account_under_initial_margin_can_still_reduce() {
    let mut h = H::funded(2, 1_000);
    credit(&mut h, 2, 10_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 200)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 200)]);
    h.oracle_update(1, &[(MARKET, 99)]);
    let m = h.engine.margin(1).unwrap();
    assert!(m.equity < m.initial as i128 && m.equity > m.maintenance as i128);
    h.tx(2, vec![post(Side::Bid, 98, 100)]);
    let ev = h.tx(1, vec![ioc(Side::Ask, 98, 100)]);
    assert!(cancels(&ev, CancelReason::MarginLimit).is_empty());
    assert_eq!(h.position(1), 100);
}

#[test]
fn h10_a_maker_cannot_rest_through_the_mark_beyond_its_equity() {
    let market = MarketConfig {
        margin_tiers: vec![MarginTier {
            max_notional: u64::MAX,
            im_bps: 100,
            mm_bps: 50,
        }],
        ..MarketConfig::new(MARKET, "TEST-PERP")
    };
    let mut h = H::build(2, market, Params::default(), 1_000_000_000);
    h.apply(
        1,
        EntryBody::Dev(DevAction::Withdraw {
            account: 1,
            amount: 1_000_000_000 - 150,
        }),
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    let through = h.tx(1, vec![post(Side::Bid, 105, 100)]);
    assert_eq!(rejections(&through), vec![RejectReason::InsufficientMargin]);
    assert!(
        rejections(&h.tx(1, vec![post(Side::Bid, 100, 100)])).is_empty(),
        "at the mark"
    );
    assert!(
        rejections(&h.tx(2, vec![post(Side::Bid, 105, 100)])).is_empty(),
        "a funded maker"
    );
}

#[test]
fn h11_an_account_left_flat_below_zero_is_socialized_at_once() {
    let mut h = H::funded(3, 1_000_000_000);
    h.apply(
        1,
        EntryBody::Dev(DevAction::Withdraw {
            account: 1,
            amount: 1_000_000_000 - 550,
        }),
    );
    credit(&mut h, INSURANCE_ACCOUNT, 1_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Bid, 100, 100)]);
    h.tx(1, vec![ioc(Side::Ask, 100, 100)]);
    assert_eq!(h.position(1), -100);

    h.oracle_update(1, &[(MARKET, 109)]);
    assert!(rejections(&h.tx(3, vec![post(Side::Ask, 109, 100)])).is_empty());
    let ev = h.tx(1, vec![ioc(Side::Bid, 109, 100)]);
    assert_eq!(h.position(1), 0);
    assert!(has(&ev, |e| matches!(
        e,
        Event::InsuranceDraw {
            account: 1,
            amount: 350
        }
    )));
    assert!(has(&ev, |e| matches!(
        e,
        Event::LiquidationEnded {
            account: 1,
            bad_debt: 350,
            penalty: 0,
            ..
        }
    )));
    assert_eq!(collateral(&mut h, 1), 0);
    assert_eq!(h.engine.insurance_balance(), 650);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn h12_one_open_request_per_holder_and_l1_is_never_turned_away() {
    let params = Params {
        pool_lockup_ms: 0,
        liquidity_reserve_bps: 10_000,
        ..Params::default()
    };
    let mut h = H::build(2, test_market(), params, 10_000_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(1, vec![Action::PoolDeposit { amount: 1_000_000_000 }]);
    h.tx(2, vec![Action::PoolDeposit { amount: 1_000_000_000 }]);
    let requested = |ev: &[EventRecord]| {
        ev.iter().find_map(|e| match e.event {
            Event::VaultRedeemRequested { request, shares, .. } => Some((request, shares)),
            _ => None,
        })
    };
    let ev = h.tx(1, vec![Action::PoolRedeem { shares: 100_000_000 }]);
    assert_eq!(
        requested(&ev),
        Some((1, 100_000_000)),
        "all cash is reserve, so it queues"
    );
    let ev = h.tx(1, vec![Action::PoolRedeem { shares: 200_000_000 }]);
    assert_eq!(requested(&ev), Some((1, 300_000_000)), "merged into the open request");
    let queue = h.engine.store.vault(NLPV_VAULT_ID).unwrap().queue.clone();
    assert_eq!(queue.len(), 1);
    assert_eq!(
        h.engine.store.holder(NLPV_VAULT_ID, 1).unwrap().queued_shares,
        300_000_000
    );
    check_invariants(&mut h.engine.store).unwrap();

    {
        let v = h.engine.store.vault_mut(NLPV_VAULT_ID).unwrap();
        let mut id = 1_000;
        while v.queue.len() < MAX_VAULT_QUEUE {
            id += 1;
            v.queue.push(RedeemRequest {
                id,
                account: 9_999,
                shares: 1,
                requested_at: 0,
                eligible_at: u64::MAX,
                restored_unlock: 0,
            });
        }
    }
    assert_eq!(
        rejections(&h.tx(2, vec![Action::PoolRedeem { shares: 100_000_000 }])),
        vec![RejectReason::VaultQueueFull]
    );
    register_owner(&mut h, 2);
    let ev = inbox(
        &mut h,
        InboxKind::ForcedVaultRedeem,
        [2; 20],
        0,
        [0; 32],
        100_000_000,
        NLPV_VAULT_ID,
    );
    assert!(has(&ev, |e| matches!(
        e,
        Event::VaultRedeemRequested { account: 2, .. }
    )));
    assert_eq!(
        h.engine.store.vault(NLPV_VAULT_ID).unwrap().queue.len(),
        MAX_VAULT_QUEUE + 1
    );
}

#[test]
fn h13_a_vault_does_not_trade_with_its_operators_accounts() {
    let mut h = H::funded(2, 10_000_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    let (_, va) = create_vault(&mut h, 1, 0);
    assert!(rejections(&vault_tx(&mut h, 1, va, 1, vec![post(Side::Ask, 100, 10)])).is_empty());
    let ev = h.tx(1, vec![ioc(Side::Bid, 100, 10)]);
    assert!(fills(&ev).is_empty(), "the operator's own account");
    assert_eq!(cancels(&ev, CancelReason::SelfTradePrevention).len(), 1);
    assert_eq!(h.position(1), 0);
    vault_tx(&mut h, 1, va, 2, vec![post(Side::Ask, 100, 10)]);
    let ev = h.tx(2, vec![ioc(Side::Bid, 100, 10)]);
    assert_eq!(fills(&ev).len(), 1, "anyone else trades with it");
    assert_eq!(h.engine.store.ledger(va).unwrap().position(MARKET), -10);
}

#[test]
fn m1_the_basis_is_an_ema_in_time_not_in_oracle_batches() {
    fn basis(batches: u64, every: u64, two_sided: bool) -> i64 {
        let mut h = H::new(1);
        let mut quotes = vec![post(Side::Bid, 100, 1)];
        if two_sided {
            quotes.push(post(Side::Ask, 102, 1));
        }
        h.tx(1, quotes);
        h.oracle_update(1, &[(MARKET, 100)]);
        for _ in 0..batches {
            h.oracle_update(every, &[(MARKET, 100)]);
        }
        h.engine.store.market(MARKET).unwrap().basis_milli
    }
    let fast = basis(10, 100, true);
    let slow = basis(1, 1_000, true);
    assert!(slow > 0);
    assert!(
        fast.abs_diff(slow) * 100 <= slow as u64,
        "ten batches in a second move it like one: {fast} vs {slow}"
    );
    assert_eq!(basis(10, 100, false), 0, "a one-sided book holds the basis");
}

#[test]
fn m2_tier_rates_apply_to_the_notional_inside_each_tier() {
    use nd_engine::margin::{requirement, requirement_marginal};
    let t = default_margin_tiers();
    let edge = 1_000_000_000_000u128;
    assert_eq!(requirement_marginal(&t, edge, true), requirement(&t, edge, true));
    assert_eq!(
        requirement(&t, edge + 1, true),
        (edge + 1) * 500 / 10_000,
        "V0: a cliff"
    );
    assert_eq!(
        requirement_marginal(&t, edge + 10_000, true),
        edge * 250 / 10_000 + 500,
        "V1: only the 10,000 past the edge pays 5%"
    );

    let mut h = H::new(2);
    h.oracle_update(1, &[(MARKET, 100_000)]);
    h.tx(2, vec![post(Side::Ask, 100_000, 20_000_000)]);
    h.tx(1, vec![ioc(Side::Bid, 100_000, 20_000_000)]);
    let m = h.engine.margin(1).unwrap();
    assert_eq!(
        m.maintenance,
        25_000_000_000 + 50_000_000_000,
        "2.5% of 1e12 + 5% of 1e12"
    );
    assert_eq!(m.initial, 50_000_000_000 + 100_000_000_000);
}

#[test]
fn m3_bad_debt_the_backstops_cannot_bear_goes_to_the_other_side_at_the_bankruptcy_price() {
    let mut h = H::funded(2, 1_000);
    credit(&mut h, 2, 10_000_000);
    credit(&mut h, POOL_ACCOUNT, 100);
    credit(&mut h, INSURANCE_ACCOUNT, 100);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 200)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 200)]);
    h.oracle_update(1, &[(MARKET, 91)]);
    assert_eq!(h.engine.margin(1).unwrap().equity, -800);
    let ev = h.liquidate(1, 1);

    assert!(has(&ev, |e| matches!(
        e,
        Event::AutoDeleveraged {
            account: 1,
            counterparty: 2,
            qty: 200,
            price: 94,
            ..
        }
    )));
    assert!(!has(&ev, |e| matches!(e, Event::PoolTakeover { .. })));
    assert!(has(&ev, |e| matches!(e, Event::LiquidationEnded { bad_debt: 200, .. })));
    assert_eq!(h.engine.insurance_balance(), 0);
    assert_eq!(h.engine.pool_equity(), 0, "the pool pays down to zero, not below");
    assert_eq!(collateral(&mut h, 1), 0);
    assert_eq!(h.position(2), 0);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn m4_a_stale_market_does_not_shield_the_rest_of_the_account() {
    let markets = vec![MarketConfig::new(1, "A-PERP"), MarketConfig::new(2, "B-PERP")];
    for rules in [RULES_V0, RULES_CURRENT] {
        let mut h = H::build_rules(2, markets.clone(), Params::default(), 2_000, rules);
        credit(&mut h, 2, 10_000_000);
        credit(&mut h, POOL_ACCOUNT, 10_000_000);
        h.oracle_update(1, &[(1, 100), (2, 100)]);
        h.tx(
            2,
            vec![post(Side::Ask, 100, 100), in_market(2, post(Side::Ask, 100, 100))],
        );
        h.tx(1, vec![ioc(Side::Bid, 100, 100)]);
        h.tx(1, vec![in_market(2, ioc(Side::Bid, 100, 100))]);
        h.oracle_update(2_500, &[(1, 100)]);
        h.oracle_update(1, &[(1, 82)]);
        assert!(h.engine.is_stale(2) && !h.engine.is_stale(1));
        let ev = h.liquidate(1, 1);
        let ledger = h.engine.store.ledger(1).unwrap().clone();
        if rules == RULES_V0 {
            assert!(has(&ev, |e| matches!(
                e,
                Event::LiquidationRejected {
                    reason: RejectReason::MarketStale,
                    ..
                }
            )));
            continue;
        }
        assert!(has(&ev, |e| matches!(
            e,
            Event::PoolTakeover {
                market: 1,
                size: 100,
                ..
            }
        )));
        assert_eq!(
            (ledger.position(1), ledger.position(2)),
            (0, 100),
            "the stale position stays"
        );
        check_invariants(&mut h.engine.store).unwrap();
    }
}

#[test]
fn m4_withdrawals_value_a_stale_position_as_if_it_moved_the_band() {
    let mut h = H::funded(2, 10_000);
    credit(&mut h, 2, 10_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 100)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 100)]);
    assert_eq!(h.engine.withdrawable(1), 10_000 - 500);
    h.tick_to(h.tick + 3_000);
    assert!(h.engine.is_stale(MARKET));
    assert_eq!(h.engine.withdrawable(1), 10_000 - 500 - 500, "5% of 10,000 held back");
}

#[test]
fn m5_stops_and_forced_closes_survive_a_gap_but_user_takers_expire() {
    let mut h = H::funded(3, 1_000_000_000);
    h.oracle_update(1, &[(MARKET, 10_000)]);
    h.tx(2, vec![post(Side::Ask, 10_000, 20), post(Side::Bid, 9_900, 100)]);
    h.tx(1, vec![ioc(Side::Bid, 10_000, 10)]);
    h.tx(3, vec![ioc(Side::Bid, 10_000, 10)]);
    let stop = NewOrder {
        reduce_only: true,
        kind: OrderKind::Market,
        ..order(Side::Ask, 200, 10, TimeInForce::Ioc)
    };
    h.tx(
        1,
        vec![Action::PlaceTrigger {
            order: stop,
            trigger_price: 9_950,
            above: false,
        }],
    );
    let ev = h.oracle_update(1, &[(MARKET, 9_940)]);
    assert!(has(&ev, |e| matches!(e, Event::TriggerFired { account: 1, .. })));
    register_owner(&mut h, 3);
    let ev = inbox(&mut h, InboxKind::ForcedClose, [3; 20], 0, [0; 32], 0, MARKET as u32);
    assert!(has(&ev, |e| matches!(e, Event::TxParked { account: 3, .. })));
    h.submit(2, vec![ioc(Side::Bid, 9_000, 1)], false);

    let ev = h.tick_to(h.tick + 1_500);
    assert_eq!(
        cancels(&ev, CancelReason::Expired).len(),
        1,
        "only the user's taker: {ev:?}"
    );
    assert!(fills(&ev).is_empty());
    let ev = h.tick_to(h.tick + 101);
    assert_eq!(fills(&ev).len(), 2, "{ev:?}");
    assert_eq!((h.position(1), h.position(3)), (0, 0));
}

#[test]
fn m6_trigger_slots_cost_a_position_or_margin() {
    let mut h = H::funded(2, 10_000);
    credit(&mut h, 2, 100_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    let trigger = |side: Side, qty: Qty, reduce_only: bool| Action::PlaceTrigger {
        order: NewOrder {
            reduce_only,
            ..order(side, 100, qty, TimeInForce::Ioc)
        },
        trigger_price: 95,
        above: false,
    };
    assert_eq!(
        rejections(&h.tx(1, vec![trigger(Side::Ask, 1, true)])),
        vec![RejectReason::ReduceOnlyWouldIncrease],
        "no position to reduce"
    );
    h.tx(2, vec![post(Side::Ask, 100, 10)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 10)]);
    assert_eq!(
        rejections(&h.tx(1, vec![trigger(Side::Ask, 11, true)])),
        vec![RejectReason::ReduceOnlyWouldIncrease]
    );
    assert!(rejections(&h.tx(1, vec![trigger(Side::Ask, 10, true)])).is_empty());
    assert_eq!(h.engine.margin(1).unwrap().initial, 50);
    assert!(rejections(&h.tx(1, vec![trigger(Side::Bid, 20, false)])).is_empty());
    assert_eq!(
        h.engine.margin(1).unwrap().initial,
        150,
        "counted like an open bid of 20"
    );
    assert_eq!(
        rejections(&h.tx(1, vec![trigger(Side::Bid, 5_000, false)])),
        vec![RejectReason::InsufficientMargin]
    );

    h.tx(2, vec![post(Side::Bid, 100, 10)]);
    let ev = h.tx(1, vec![ioc(Side::Ask, 100, 10)]);
    assert_eq!(h.position(1), 0);
    assert!(has(&ev, |e| matches!(e, Event::TriggerCancelled { account: 1, .. })));
    let left: Vec<bool> = h
        .engine
        .store
        .market(MARKET)
        .unwrap()
        .triggers
        .iter()
        .map(|t| t.order.reduce_only)
        .collect();
    assert_eq!(left, vec![false], "the reduce-only stop went with the position");
}

fn vault_with_gain(brake_bps: u16, profit_per_lot: u64) -> (H, VaultId, AccountId) {
    let params = Params {
        liquidity_reserve_bps: 0,
        instant_exit_fee_bps: 0,
        ..Params::default()
    };
    let mut h = H::build(3, test_market(), params, 100_000_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    let (vid, va) = create_vault(&mut h, 1, brake_bps);
    h.tx(
        2,
        vec![Action::VaultDeposit {
            vault: vid,
            amount: 1_000_000_000,
        }],
    );
    if profit_per_lot > 0 {
        let exit = 100 + profit_per_lot;
        h.tx(3, vec![post(Side::Ask, 100, 100_000)]);
        vault_tx(&mut h, 1, va, 1, vec![ioc(Side::Bid, 100, 100_000)]);
        h.oracle_update(1, &[(MARKET, exit)]);
        h.tx(3, vec![post(Side::Bid, exit, 100_000)]);
        vault_tx(&mut h, 1, va, 2, vec![ioc(Side::Ask, exit, 100_000)]);
        assert_eq!(h.engine.store.ledger(va).unwrap().position(MARKET), 0);
    }
    (h, vid, va)
}

#[test]
fn m7_a_partial_redemption_does_not_lift_the_high_water_mark_of_the_rest() {
    let (mut h, vid, _) = vault_with_gain(0, 4);
    let hwm = h.engine.store.holder(vid, 2).unwrap().hwm_nav_per_share;
    h.tx(2, vec![Action::VaultRequestRedeem { vault: vid, shares: 1 }]);
    assert_eq!(h.engine.store.holder(vid, 2).unwrap().hwm_nav_per_share, hwm);
    let rest = h.engine.store.holder(vid, 2).unwrap().total_shares();
    let ev = h.tx(
        2,
        vec![Action::VaultRequestRedeem {
            vault: vid,
            shares: rest,
        }],
    );
    assert!(
        has(
            &ev,
            |e| matches!(e, Event::VaultFeeCrystallized { operator: 1, fee_shares, .. } if *fee_shares > 0)
        ),
        "the rest still pays its fee: {ev:?}"
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn m8_a_redemption_lowers_the_peak_pro_rata_and_the_operator_can_rearm() {
    let (mut h, vid, va) = vault_with_gain(2_000, 0);
    let eq = h.engine.vault_conservative_equity(vid);
    assert_eq!(eq, 2_000_000_000);
    h.engine.store.vault_mut(vid).unwrap().peak_equity = 3_000_000_000;
    let shares = h.engine.store.holder(vid, 2).unwrap().total_shares() / 2;
    h.tx(2, vec![Action::VaultRequestRedeem { vault: vid, shares }]);
    let eq = h.engine.vault_conservative_equity(vid);
    let peak = h.engine.store.vault(vid).unwrap().peak_equity as i128;
    assert!((1_499_000_000..1_501_000_000).contains(&eq), "{eq}");
    assert_eq!(
        peak,
        3_000_000_000 * eq / 2_000_000_000,
        "the drawdown ratio is unchanged"
    );
    assert!(eq < peak * 8_000 / 10_000, "still braked");
    assert!(
        rejections(&h.tx(
            1,
            vec![Action::VaultSetParams {
                vault: vid,
                max_tvl: None,
                drawdown_brake_bps: Some(2_000),
            }]
        ))
        .is_empty()
    );
    assert_eq!(h.engine.store.vault(vid).unwrap().peak_equity as i128, eq, "re-armed");
    assert!(
        rejections(&vault_tx(&mut h, 1, va, 1, vec![post(Side::Bid, 99, 1)])).is_empty(),
        "it can add risk again"
    );
}

#[test]
fn m9_vault_prices_take_the_worse_of_mark_and_index_per_position() {
    let markets = vec![MarketConfig::new(1, "A-PERP"), MarketConfig::new(2, "B-PERP")];
    let mut h = H::build_markets(3, markets, Params::default(), 100_000_000_000);
    h.oracle_update(1, &[(1, 100), (2, 100)]);
    let (vid, va) = create_vault(&mut h, 1, 0);
    h.tx(3, vec![post(Side::Ask, 100, 10)]);
    h.tx(3, vec![in_market(2, post(Side::Bid, 100, 10))]);
    vault_tx(&mut h, 1, va, 1, vec![ioc(Side::Bid, 100, 10)]);
    vault_tx(&mut h, 1, va, 2, vec![in_market(2, ioc(Side::Ask, 100, 10))]);
    for m in [1, 2] {
        let mk = h.engine.store.market_mut(m).unwrap();
        (mk.index, mk.mark) = (100, 101);
    }
    let cash = collateral(&mut h, va) as i128;
    assert_eq!(
        h.engine.vault_nav_redeem(vid),
        cash - 10,
        "long at index, short at mark"
    );
    assert_eq!(
        h.engine.vault_nav_deposit(vid),
        cash + 10,
        "long at mark, short at index"
    );
}

#[test]
fn low_a_dead_man_that_fires_before_an_entry_does_not_stop_its_taker_resting() {
    let mut h = H::funded(1, 1_000_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(1, vec![Action::DeadMan { timeout_ms: Some(50) }]);
    let tx = h.signed(1, vec![gtc(Side::Bid, 99, 5)], false);
    let ev = h.apply(60, EntryBody::Tx(tx));
    assert!(has(&ev, |e| matches!(e, Event::DeadManTriggered { account: 1 })));
    let ev = h.tick_to(h.tick + 101);
    assert!(has(&ev, |e| matches!(e, Event::OrderRested { .. })), "{ev:?}");
}

#[test]
fn low_mass_cancels_take_triggers_and_a_fired_stop_limit_can_rest() {
    let markets = vec![MarketConfig::new(1, "A-PERP"), MarketConfig::new(2, "B-PERP")];
    let mut h = H::build_markets(1, markets, Params::default(), 1_000_000_000);
    h.oracle_update(1, &[(1, 100), (2, 100)]);
    let stop_limit = |m: MarketId| Action::PlaceTrigger {
        order: NewOrder {
            market: m,
            ..order(Side::Bid, 99, 5, TimeInForce::Gtc)
        },
        trigger_price: 99,
        above: false,
    };
    h.tx(1, vec![stop_limit(1), stop_limit(2)]);
    let ev = h.tx(1, vec![Action::CancelAll { market: Some(2) }]);
    assert!(has(&ev, |e| matches!(e, Event::TriggerCancelled { market: 2, .. })));
    let ev = h.oracle_update(1, &[(1, 98)]);
    assert!(has(&ev, |e| matches!(e, Event::TriggerFired { market: 1, .. })));
    let ev = h.tick_to(h.tick + 101);
    assert!(
        has(&ev, |e| matches!(e, Event::OrderRested { .. })),
        "a mass cancel before it fired does not stop it resting: {ev:?}"
    );

    h.tx(1, vec![stop_limit(1)]);
    h.tx(1, vec![Action::DeadMan { timeout_ms: Some(50) }]);
    let ev = h.tick_to(h.tick + 60);
    assert!(has(&ev, |e| matches!(e, Event::TriggerCancelled { market: 1, .. })));
    assert!(h.engine.store.market(1).unwrap().triggers.is_empty());
}

#[test]
fn low_rpi_ladder_levels_stay_in_the_band() {
    for rules in [RULES_V0, RULES_CURRENT] {
        let mut h = H::build_rules(1, vec![test_market()], Params::default(), 1_000_000_000, rules);
        h.oracle_update(1, &[(MARKET, 100)]);
        let spec = LadderSpec {
            rpi_bid: 107,
            rpi_size: 1,
            ..ladder(0, 110, 1, 1, 1)
        };
        let r = rejections(&h.tx(1, vec![Action::SetLadder(spec)]));
        if rules == RULES_V0 {
            assert!(r.is_empty(), "the old hole");
        } else {
            assert_eq!(r, vec![RejectReason::OutsidePriceBand]);
        }
    }
}

#[test]
fn low_amend_enforces_min_qty() {
    let market = MarketConfig {
        min_qty: 5,
        ..test_market()
    };
    let mut h = H::build(1, market, Params::default(), 1_000_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    let ev = h.tx(1, vec![post(Side::Bid, 99, 10)]);
    let id = accepted(&ev)[0];
    let amend = |qty| Action::Amend {
        market: MARKET,
        order_id: id,
        price: 99,
        qty,
    };
    assert_eq!(rejections(&h.tx(1, vec![amend(3)])), vec![RejectReason::OutOfRange]);
    assert!(rejections(&h.tx(1, vec![amend(5)])).is_empty());
}

#[test]
fn low_rpi_improving_on_a_lit_quote_beyond_the_limit_still_trades() {
    let market = MarketConfig {
        rpi_min_improvement_ticks: 2,
        ..test_market()
    };
    let mut h = H::build(2, market, Params::default(), 1_000_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 101, 5), rpi(Side::Ask, 100, 5)]);
    let ev = h.retail(1, vec![ioc(Side::Bid, 100, 5)]);
    assert_eq!(
        fills(&ev).iter().map(|f| (f.1, f.2, f.3)).collect::<Vec<_>>(),
        vec![(100, 5, true)]
    );
}

#[test]
fn low_a_cancel_only_key_cannot_weaken_protections() {
    let mut h = H::funded(1, 1_000_000_000);
    let key = SecretKey::from_seed(b"cancel-only");
    h.apply(
        0,
        EntryBody::Dev(DevAction::AddKey {
            account: 1,
            key: key.pubkey(),
            scope: KeyScope::CancelOnly,
            expiry: None,
        }),
    );
    let mmp = MmpConfig {
        window_ms: 100,
        qty_limit: 10,
        fill_limit: 0,
        freeze_ms: 50,
        notional_limit: 0,
        delta_limit: 0,
    };
    h.tx(
        1,
        vec![
            Action::DeadMan {
                timeout_ms: Some(1_000),
            },
            Action::SetMmp {
                market: MARKET,
                config: Some(mmp),
            },
        ],
    );
    let mut nonce = 0;
    let mut send = |h: &mut H, action: Action| {
        nonce += 1;
        let tx = sign_tx(
            &key,
            TxBody {
                account: 1,
                key_slot: 1,
                nonce,
                actions: vec![action],
            },
            None,
        );
        rejections(&h.apply(1, EntryBody::Tx(tx)))
    };
    let denied = vec![RejectReason::KeyScopeDenied];
    assert_eq!(send(&mut h, Action::DeadMan { timeout_ms: None }), denied);
    assert_eq!(
        send(
            &mut h,
            Action::DeadMan {
                timeout_ms: Some(5_000)
            }
        ),
        denied
    );
    assert_eq!(
        send(
            &mut h,
            Action::SetMmp {
                market: MARKET,
                config: None
            }
        ),
        denied
    );
    assert_eq!(
        send(
            &mut h,
            Action::SetMmp {
                market: MARKET,
                config: Some(mmp)
            }
        ),
        denied
    );
    assert_eq!(send(&mut h, Action::ResetMmp { market: MARKET }), denied);
    assert!(
        send(&mut h, Action::DeadMan { timeout_ms: Some(500) }).is_empty(),
        "tighter is fine"
    );
    assert!(send(&mut h, Action::CancelAll { market: None }).is_empty());
}

#[test]
fn low_genesis_parameters_are_validated() {
    let h = H::new(0);
    let ok = h.genesis.clone();
    assert!(nd_engine::validate_genesis(&ok).is_ok());
    let with = |f: &dyn Fn(&mut Genesis)| {
        let mut g = ok.clone();
        f(&mut g);
        nd_engine::validate_genesis(&g)
    };
    assert!(with(&|g| g.params.v_shares = 0).is_err());
    assert!(with(&|g| g.params.instant_exit_fee_bps = 10_001).is_err());
    assert!(with(&|g| g.params.redeem_epoch_ms = 0).is_err());
    assert!(with(&|g| g.params.liq_backstop_mm_den = 0).is_err());
    assert!(with(&|g| g.params.max_ladders_per_market = 5).is_err());
    assert!(with(&|g| g.markets[0].margin_tiers.clear()).is_err());
    assert!(with(&|g| g.markets[0].margin_tiers.swap(0, 1)).is_err());
    assert!(with(&|g| g.markets[0].rpi_min_improvement_ticks = 0).is_err());
    assert!(with(&|g| g.markets.push(g.markets[0].clone())).is_err());
    assert!(
        with(&|g| {
            g.rules = RULES_V0;
            g.params.v_shares = 0;
        })
        .is_ok(),
        "a V0 genesis is taken as it always was"
    );
}

#[test]
fn low_no_deposits_into_a_vault_under_liquidation() {
    let mut h = H::funded(2, 10_000_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    let (vid, va) = create_vault(&mut h, 1, 0);
    h.engine.store.activity_mut(va).unwrap().liquidating = true;
    assert_eq!(
        rejections(&h.tx(
            2,
            vec![Action::VaultDeposit {
                vault: vid,
                amount: 1_000_000
            }]
        )),
        vec![RejectReason::Liquidating]
    );
}

#[test]
fn system_takers_never_fill_beyond_the_system_band() {
    assert_eq!(nd_engine::SYS_FILL_BAND_BPS, 2_000);
    for rules in [RULES_V0, RULES_CURRENT] {
        let mut h = H::build_rules(2, vec![test_market()], Params::default(), 2_150, rules);
        credit(&mut h, 2, 10_000_000);
        credit(&mut h, POOL_ACCOUNT, 10_000_000);
        h.oracle_update(1, &[(MARKET, 100)]);
        h.tx(2, vec![post(Side::Ask, 100, 100)]);
        h.tx(1, vec![ioc(Side::Bid, 100, 100)]);
        assert_eq!(h.position(1), 100);
        h.tx(2, vec![post(Side::Bid, 100, 50)]);
        h.oracle_update(1, &[(MARKET, 80)]);
        let ev = h.liquidate(1, 1);
        assert!(
            has(&ev, |e| matches!(e, Event::LiquidationOrderParked { .. })),
            "{ev:?}"
        );
        let ev = h.tick_to(h.tick + 101);
        let traded = fills(&ev);
        if rules == RULES_V0 {
            assert_eq!(
                traded.iter().map(|f| f.1).collect::<Vec<_>>(),
                vec![100],
                "25% above the mark"
            );
        } else {
            assert!(traded.is_empty(), "the stale bid is 25% from the mark: {ev:?}");
            assert!(has(&ev, |e| matches!(e, Event::PoolTakeover { size: 100, .. })));
        }
    }
}
