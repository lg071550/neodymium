use nd_engine::ledger::check_invariants;
use nd_engine::records::{MarketConfig, Params};
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn vault_params(name: &str, perf_fee_bps: u16, lockup_ms: u64, allowed_markets: MarketSet) -> VaultParams {
    let mut n = [0u8; 32];
    let b = name.as_bytes();
    n[..b.len().min(32)].copy_from_slice(&b[..b.len().min(32)]);
    VaultParams {
        name: n,
        lockup_ms,
        perf_fee_bps,
        min_operator_share_bps: 500,
        max_tvl: 0,
        allowed_markets,
        max_leverage: 10,
        drawdown_brake_bps: 2_000,
    }
}

fn created(ev: &[EventRecord]) -> Option<(VaultId, AccountId)> {
    ev.iter().find_map(|e| match e.event {
        Event::VaultCreated {
            vault, trading_account, ..
        } => Some((vault, trading_account)),
        _ => None,
    })
}

#[test]
fn public_vault_creation_guardrails_and_hwm_performance_fees() {
    let params = Params {
        liquidity_reserve_bps: 0,
        instant_exit_fee_bps: 0,
        ..Params::default()
    };
    let markets = vec![MarketConfig::new(1, "BTC-PERP"), MarketConfig::new(2, "ETH-PERP")];
    let mut h = H::build_markets(3, markets, params, 10_000_000_000);
    h.oracle_update(1, &[(1, 100), (2, 100)]);

    let bad = vault_params("Greedy", 2_500, 0, MarketSet::Only(vec![1]));
    assert_eq!(
        rejections(&h.tx(1, vec![Action::VaultCreate { params: bad }])),
        vec![RejectReason::VaultFeeTooHigh]
    );

    let good = vault_params("AlphaBTC", 1_000, 0, MarketSet::Only(vec![1]));
    let ev = h.tx(1, vec![Action::VaultCreate { params: good }]);
    let (vid, va) = created(&ev).expect("vault created");
    assert_eq!(vid, 1);

    assert!(
        rejections(&h.tx(
            1,
            vec![Action::VaultDeposit {
                vault: vid,
                amount: 1_000_000
            }]
        ))
        .is_empty()
    );
    assert!(
        rejections(&h.tx(
            2,
            vec![Action::VaultDeposit {
                vault: vid,
                amount: 1_000_000
            }]
        ))
        .is_empty()
    );

    let ev_w = h.apply(
        1,
        EntryBody::Dev(DevAction::Withdraw {
            account: va,
            amount: 100,
        }),
    );
    assert!(ev_w.iter().any(|e| matches!(
        e.event,
        Event::WithdrawalRejected {
            reason: RejectReason::VaultOperatorForbidden,
            ..
        }
    )));

    h.tick_to(h.tick + nd_engine::vault::VAULT_CREATE_LOCK_MS);
    h.oracle_update(1, &[(1, 100), (2, 100)]);
    let op_shares = h.engine.store.holder(vid, 1).unwrap().total_shares();
    assert_eq!(
        rejections(&h.tx(
            1,
            vec![Action::VaultRequestRedeem {
                vault: vid,
                shares: op_shares
            }]
        )),
        vec![RejectReason::VaultOperatorFloor]
    );

    let bad_market_order = Action::Place(NewOrder {
        market: 2,
        ..order(Side::Bid, 99, 1, TimeInForce::PostOnly)
    });
    let tx_bad = sign_tx(
        &h.keys[1],
        TxBody {
            account: va,
            key_slot: 0,
            nonce: 1,
            actions: vec![bad_market_order],
        },
        None,
    );
    let ev_bad = h.apply(1, EntryBody::Tx(tx_bad));
    assert_eq!(rejections(&ev_bad), vec![RejectReason::VaultMarketNotAllowed]);

    let tx_lev = sign_tx(
        &h.keys[1],
        TxBody {
            account: va,
            key_slot: 0,
            nonce: 2,
            actions: vec![Action::SetLeverage {
                market: 1,
                leverage: 15,
                isolated: false,
            }],
        },
        None,
    );
    assert_eq!(
        rejections(&h.apply(1, EntryBody::Tx(tx_lev))),
        vec![RejectReason::InvalidLeverage]
    );

    h.tx(3, vec![post(Side::Ask, 100, 10_000)]);
    let tx_buy = sign_tx(
        &h.keys[1],
        TxBody {
            account: va,
            key_slot: 0,
            nonce: 3,
            actions: vec![ioc(Side::Bid, 100, 10_000)],
        },
        None,
    );
    let ev_buy = h.apply(1, EntryBody::Tx(tx_buy));
    if let Some(t) = parked_until(&ev_buy) {
        h.tick_to(t + 1);
    }
    h.oracle_update(1, &[(1, 120), (2, 100)]);
    h.tx(3, vec![post(Side::Bid, 120, 10_000)]);
    let tx_sell = sign_tx(
        &h.keys[1],
        TxBody {
            account: va,
            key_slot: 0,
            nonce: 4,
            actions: vec![ioc(Side::Ask, 120, 10_000)],
        },
        None,
    );
    let ev_sell = h.apply(1, EntryBody::Tx(tx_sell));
    if let Some(t) = parked_until(&ev_sell) {
        h.tick_to(t + 1);
    }

    assert_eq!(h.engine.vault_mark_nav(vid), 1_000_000_000 + 2_200_000);

    let s2 = h.engine.store.holder(vid, 2).unwrap().total_shares();
    let op_before = h.engine.store.holder(vid, 1).unwrap().total_shares();
    let ev_red = h.tx(2, vec![Action::VaultRequestRedeem { vault: vid, shares: s2 }]);
    assert!(ev_red.iter().any(|e| matches!(e.event, Event::VaultFeeCrystallized { vault, operator: 1, fee_shares } if vault == vid && fee_shares > 0)));
    let op_after = h.engine.store.holder(vid, 1).unwrap().total_shares();
    assert!(op_after > op_before, "operator received HWM performance fee shares");
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn queued_redemptions_fifo_partial_fills_epoch_pricing_and_target_unwind() {
    let params = Params {
        pool_market_cap_x: 5,
        pool_inventory_cap_x: 10,
        pool_lockup_ms: 0,
        redeem_epoch_ms: 60_000,
        liquidity_reserve_bps: 0,
        instant_exit_fee_bps: 0,
        unwind_exit_bps: 8_000,
        redeem_min_shares: 1,
        ..Params::default()
    };
    let mut h = H::build(3, MarketConfig::new(MARKET, "TEST-PERP"), params, 10_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);

    h.tx(
        1,
        vec![Action::VaultDeposit {
            vault: 0,
            amount: 1_000_000,
        }],
    );
    h.tx(
        2,
        vec![Action::VaultDeposit {
            vault: 0,
            amount: 1_000_000,
        }],
    );

    assert!(rejections(&h.tx(0, vec![post(Side::Bid, 100, 90_000)])).is_empty());
    h.tx(3, vec![ioc(Side::Ask, 100, 90_000)]);
    assert_eq!(h.engine.pool_required_equity(), 1_800_000);
    assert_eq!(h.engine.vault_free_cash(0), 200_000);

    let ev1 = h.tx(
        1,
        vec![Action::VaultRequestRedeem {
            vault: 0,
            shares: 1_000_000,
        }],
    );
    assert!(ev1.iter().any(|e| matches!(
        e.event,
        Event::VaultRedeemRequested {
            vault: 0,
            account: 1,
            shares: 1_000_000,
            ..
        }
    )));
    assert!(
        ev1.iter()
            .any(|e| matches!(e.event, Event::VaultUnwind { vault: 0, on: true, .. }))
    );
    assert!(h.engine.store.vault(0).unwrap().unwind);

    assert_eq!(
        rejections(&h.tx(0, vec![post(Side::Bid, 100, 10)])),
        vec![RejectReason::VaultUnwinding]
    );

    h.tx(
        3,
        vec![Action::VaultDeposit {
            vault: 0,
            amount: 500_000,
        }],
    );
    assert_eq!(
        h.engine.vault_free_cash(0),
        200_000,
        "unwind_new_deposits excluded from free_cash"
    );

    let ev2 = h.tx(
        2,
        vec![Action::VaultRequestRedeem {
            vault: 0,
            shares: 500_000,
        }],
    );
    let req2 = ev2
        .iter()
        .find_map(|e| match e.event {
            Event::VaultRedeemRequested { request, .. } => Some(request),
            _ => None,
        })
        .unwrap();

    h.oracle_update(119_500 - h.tick, &[(MARKET, 100)]);
    let ev_ep = h.tick_to(120_000);
    assert!(
        ev_ep.iter().any(
            |e| matches!(e.event, Event::VaultRedeemSettled { account: 1, partial: true, amount, .. } if amount > 0)
        )
    );
    assert!(
        !ev_ep
            .iter()
            .any(|e| matches!(e.event, Event::VaultRedeemSettled { account: 2, .. })),
        "FIFO: never skips head"
    );

    let ev_c = h.tx(
        2,
        vec![Action::VaultCancelRedeem {
            vault: 0,
            request: req2,
        }],
    );
    assert!(ev_c.iter().any(|e| matches!(
        e.event,
        Event::VaultRedeemCancelled {
            account: 2,
            shares: 500_000,
            ..
        }
    )));
    assert_eq!(h.engine.store.holder(0, 2).unwrap().queued_shares, 0);

    h.tx(0, vec![post(Side::Ask, 100, 90_000)]);
    h.tx(3, vec![ioc(Side::Bid, 100, 90_000)]);
    h.oracle_update(179_500 - h.tick, &[(MARKET, 100)]);
    let ev_done = h.tick_to(180_000);
    assert!(ev_done.iter().any(|e| matches!(
        e.event,
        Event::VaultRedeemSettled {
            account: 1,
            partial: false,
            ..
        }
    )));
    assert!(
        !h.engine.store.vault(0).unwrap().unwind,
        "Target-Unwind exited once queue cleared"
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn nlpv_rebalance_moves_free_collateral_between_parent_and_sub_accounts() {
    let mut h = H::new(1);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: POOL_ACCOUNT,
            amount: 1_000_000,
        }),
    );
    let ev = h.tx(
        POOL_ACCOUNT,
        vec![Action::VaultRebalance {
            vault: NLPV_VAULT_ID,
            from: POOL_ACCOUNT,
            to: NLPV_CRYPTO_ACCOUNT,
            amount: 400_000,
        }],
    );
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::VaultRebalanced {
            from: POOL_ACCOUNT,
            to: NLPV_CRYPTO_ACCOUNT,
            amount: 400_000,
            ..
        }
    )));
    assert_eq!(h.engine.store.ledger(POOL_ACCOUNT).unwrap().collateral, 600_000);
    assert_eq!(h.engine.store.ledger(NLPV_CRYPTO_ACCOUNT).unwrap().collateral, 400_000);
    assert_eq!(
        rejections(&h.tx(
            1,
            vec![Action::VaultRebalance {
                vault: NLPV_VAULT_ID,
                from: NLPV_CRYPTO_ACCOUNT,
                to: POOL_ACCOUNT,
                amount: 100
            }]
        )),
        vec![RejectReason::VaultOperatorForbidden]
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn same_epoch_multiple_redemptions_do_not_inflate_nav() {
    let params = Params {
        pool_market_cap_x: 5,
        pool_inventory_cap_x: 10,
        pool_lockup_ms: 0,
        redeem_epoch_ms: 60_000,
        liquidity_reserve_bps: 0,
        instant_exit_fee_bps: 0,
        unwind_exit_bps: 8_000,
        redeem_min_shares: 1,
        ..Params::default()
    };
    let mut h = H::build(3, MarketConfig::new(MARKET, "TEST-PERP"), params, 10_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);

    h.tx(
        1,
        vec![Action::VaultDeposit {
            vault: 0,
            amount: 1_000_000,
        }],
    );
    h.tx(
        2,
        vec![Action::VaultDeposit {
            vault: 0,
            amount: 1_000_000,
        }],
    );

    assert!(rejections(&h.tx(0, vec![post(Side::Bid, 100, 90_000)])).is_empty());
    h.tx(3, vec![ioc(Side::Ask, 100, 90_000)]);

    let s1 = h.engine.store.holder(0, 1).unwrap().total_shares();
    let s2 = h.engine.store.holder(0, 2).unwrap().total_shares();
    assert_eq!(s1, s2);
    assert!(rejections(&h.tx(1, vec![Action::VaultRequestRedeem { vault: 0, shares: s1 }])).is_empty());
    assert!(rejections(&h.tx(2, vec![Action::VaultRequestRedeem { vault: 0, shares: s2 }])).is_empty());

    h.tx(0, vec![post(Side::Ask, 100, 90_000)]);
    h.tx(3, vec![ioc(Side::Bid, 100, 90_000)]);
    h.oracle_update(119_500 - h.tick, &[(MARKET, 100)]);
    let ev_ep = h.tick_to(120_000);

    let payouts: Vec<(AccountId, u64)> = ev_ep
        .iter()
        .filter_map(|e| match e.event {
            Event::VaultRedeemSettled {
                vault: 0,
                account,
                amount,
                partial: false,
                ..
            } => Some((account, amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        payouts.len(),
        2,
        "both queued redemptions should settle in the same epoch"
    );
    assert!(payouts[0].1 <= 1_000_000 && payouts[1].1 <= 1_000_000);
    assert!(
        payouts[0].1.abs_diff(payouts[1].1) <= 1,
        "payouts must match pro-rata share value without NAV inflation: {:?}",
        payouts
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn operator_cannot_bypass_min_share_floor_with_split_queued_redemptions() {
    let params = Params {
        liquidity_reserve_bps: 0,
        instant_exit_fee_bps: 0,
        redeem_epoch_ms: 60_000,
        redeem_min_shares: 1,
        ..Params::default()
    };
    let markets = vec![MarketConfig::new(1, "BTC-PERP")];
    let mut h = H::build_markets(3, markets, params, 100_000_000_000);
    h.oracle_update(1, &[(1, 100)]);

    let good = vault_params("FloorVault", 1_000, 0, MarketSet::Only(vec![1]));
    let ev = h.tx(1, vec![Action::VaultCreate { params: good }]);
    let (vid, va) = created(&ev).expect("vault created");

    assert!(
        rejections(&h.tx(
            2,
            vec![Action::VaultDeposit {
                vault: vid,
                amount: 9_000_000_000
            }]
        ))
        .is_empty()
    );

    assert!(rejections(&h.tx(3, vec![post(Side::Ask, 100, 990_000_000)])).is_empty());
    let tx_buy = sign_tx(
        &h.keys[1],
        TxBody {
            account: va,
            key_slot: 0,
            nonce: 1,
            actions: vec![ioc(Side::Bid, 100, 990_000_000)],
        },
        None,
    );
    let ev_buy = h.apply(1, EntryBody::Tx(tx_buy));
    if let Some(t) = parked_until(&ev_buy) {
        h.tick_to(t + 1);
    }
    assert_eq!(h.engine.store.ledger(va).unwrap().position(1), 990_000_000);

    h.tick_to(h.tick + nd_engine::vault::VAULT_CREATE_LOCK_MS);
    h.oracle_update(1, &[(MARKET, 100)]);
    let op_shares = h.engine.store.holder(vid, 1).unwrap().total_shares();
    let first_leg = op_shares * 4 / 10;
    assert!(
        rejections(&h.tx(
            1,
            vec![Action::VaultRequestRedeem {
                vault: vid,
                shares: first_leg
            }]
        ))
        .is_empty()
    );
    assert_eq!(
        h.engine.store.holder(vid, 1).unwrap().queued_shares,
        first_leg,
        "first redemption must enter the queue rather than fast-pathing"
    );
    assert_eq!(
        rejections(&h.tx(
            1,
            vec![Action::VaultRequestRedeem {
                vault: vid,
                shares: first_leg
            }]
        )),
        vec![RejectReason::VaultOperatorFloor]
    );
    check_invariants(&mut h.engine.store).unwrap();
}
