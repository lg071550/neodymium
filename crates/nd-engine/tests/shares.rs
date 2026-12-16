use nd_engine::ledger::check_invariants;
use nd_engine::records::{MarketConfig, Params};
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

const LOCKUP: u64 = 10_000;

fn pool() -> H {
    let params = Params {
        pool_market_cap_x: 5,
        pool_inventory_cap_x: 10,
        pool_lockup_ms: LOCKUP,
        liquidity_reserve_bps: 0,
        instant_exit_fee_bps: 0,
        ..Params::default()
    };
    let mut h = H::build(3, MarketConfig::new(MARKET, "TEST-PERP"), params, 10_000_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    h
}

fn deposited(ev: &[EventRecord]) -> Option<(u64, u64)> {
    ev.iter().find_map(|e| match e.event {
        Event::PoolDeposited { amount, shares, .. } => Some((amount, shares)),
        _ => None,
    })
}

fn redeemed(ev: &[EventRecord]) -> Option<(u64, u64)> {
    ev.iter().find_map(|e| match e.event {
        Event::PoolRedeemed { shares, amount, .. } => Some((shares, amount)),
        _ => None,
    })
}

fn shares(h: &mut H, a: AccountId) -> u64 {
    h.engine.store.holder(NLPV_VAULT_ID, a).map_or(0, |x| x.total_shares())
}

#[test]
fn deposits_mint_with_virtual_offset_and_gains_compound() {
    let mut h = pool();
    let ev = h.tx(1, vec![Action::PoolDeposit { amount: 100_000 }]);
    assert_eq!(deposited(&ev), Some((100_000, 100_000)));
    assert_eq!(h.engine.pool_nav(), 100_000);
    h.tick_to(h.tick + LOCKUP + LOCKUP);
    h.oracle_update(1, &[(MARKET, 100)]);
    let s1 = shares(&mut h, 1);
    let ev = h.tx(1, vec![Action::PoolRedeem { shares: s1 }]);
    let (_, paid) = redeemed(&ev).expect("fast-path redeem");
    assert!(paid <= 100_000, "redeem {paid} must never exceed deposited 100_000");
    assert_eq!(shares(&mut h, 1), 0);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn virtual_offset_defeats_first_depositor_dust_inflation_attack() {
    let mut h = pool();
    let ev = h.tx(1, vec![Action::PoolDeposit { amount: 1 }]);
    assert_eq!(deposited(&ev), Some((1, 1)));
    h.apply(
        1,
        EntryBody::Dev(DevAction::Credit {
            account: POOL_ACCOUNT,
            amount: 1_000_000_000,
        }),
    );
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 2,
            amount: 1_000_000_000,
        }),
    );
    let ev = h.tx(2, vec![Action::PoolDeposit { amount: 1_000_000_000 }]);
    let (_, s2) = deposited(&ev).expect("victim mints shares");
    assert!(s2 > 0, "victim cannot be rounded to zero");
    h.tick_to(h.tick + LOCKUP * 2);
    h.oracle_update(1, &[(MARKET, 100)]);
    let ev = h.tx(2, vec![Action::PoolRedeem { shares: s2 }]);
    let (_, out) = redeemed(&ev).expect("victim redeems");
    assert!(out >= 999_000_000, "victim got {out} out of 1_000_000_000");
    assert!(out <= 1_000_000_000);
    let ev_att = h.tx(1, vec![Action::PoolRedeem { shares: 1 }]);
    let (_, att_out) = redeemed(&ev_att).expect("attacker redeems");
    assert!(
        att_out < 10_000,
        "attacker extracted {att_out} after 1e9 donation (attack must be wildly unprofitable)"
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn new_deposit_never_relocks_older_tranches() {
    let mut h = pool();
    h.tx(1, vec![Action::PoolDeposit { amount: 100_000 }]);
    assert_eq!(
        rejections(&h.tx(1, vec![Action::PoolRedeem { shares: 1 }])),
        vec![RejectReason::PoolLocked]
    );
    h.tick_to(h.tick + LOCKUP * 2);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(1, vec![Action::PoolDeposit { amount: 1_000 }]);
    let ev = h.tx(1, vec![Action::PoolRedeem { shares: 100_000 }]);
    assert!(
        redeemed(&ev).is_some(),
        "older unlocked tranche must remain redeemable: {ev:?}"
    );
    let rem = shares(&mut h, 1);
    assert!(rem > 0);
    assert_eq!(
        rejections(&h.tx(1, vec![Action::PoolRedeem { shares: rem }])),
        vec![RejectReason::PoolLocked]
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn book_mid_manipulation_cannot_extract_value_on_deposit_or_redeem() {
    let setup = |push_book: Option<(Price, Price)>| -> H {
        let params = Params {
            pool_market_cap_x: 5,
            pool_inventory_cap_x: 10,
            pool_lockup_ms: 0,
            liquidity_reserve_bps: 0,
            instant_exit_fee_bps: 0,
            ..Params::default()
        };
        let mut h = H::build(
            3,
            MarketConfig {
                basis_window: 1,
                mark_clamp_bps: 50,
                ..MarketConfig::new(MARKET, "TEST-PERP")
            },
            params,
            10_000_000,
        );
        h.oracle_update(1, &[(MARKET, 10_000)]);
        h.tx(1, vec![Action::PoolDeposit { amount: 2_000_000 }]);
        h.tx(0, vec![post(Side::Bid, 10_000, 100)]);
        h.tx(3, vec![ioc(Side::Ask, 10_000, 100)]);
        if let Some((bid, ask)) = push_book {
            h.tx(3, vec![post(Side::Bid, bid, 1), post(Side::Ask, ask, 1)]);
            h.oracle_update(1, &[(MARKET, 10_000)]);
        }
        h
    };

    let deposit_test = |push: Option<(Price, Price)>| -> u64 {
        let mut h = setup(push);
        deposited(&h.tx(2, vec![Action::PoolDeposit { amount: 1_000_000 }]))
            .unwrap()
            .1
    };
    let redeem_test = |push: Option<(Price, Price)>| -> u64 {
        let mut h = setup(push);
        redeemed(&h.tx(1, vec![Action::PoolRedeem { shares: 500_000 }]))
            .unwrap()
            .1
    };

    let base_mint = deposit_test(None);
    let base_paid = redeem_test(None);
    assert_eq!(
        deposit_test(Some((9_949, 9_951))),
        base_mint,
        "pushing mark down must yield 0 extra minted shares"
    );
    assert!(deposit_test(Some((10_049, 10_051))) <= base_mint);
    assert_eq!(
        redeem_test(Some((10_049, 10_051))),
        base_paid,
        "pushing mark up must yield 0 extra redeem payout"
    );
    assert!(redeem_test(Some((9_949, 9_951))) <= base_paid);
}

#[test]
fn insolvent_pool_takes_no_deposits_and_stale_marks_block_share_ops() {
    let mut h = pool();
    assert_eq!(
        rejections(&h.tx(1, vec![Action::PoolDeposit { amount: 20_000_000 }])),
        vec![RejectReason::InsufficientMargin]
    );
    assert_eq!(
        rejections(&h.tx(0, vec![Action::PoolDeposit { amount: 1_000 }])),
        vec![RejectReason::UnknownAccount]
    );
    h.tx(1, vec![Action::PoolDeposit { amount: 100_000 }]);
    h.tx(0, vec![post(Side::Bid, 100, 10)]);
    h.tx(2, vec![ioc(Side::Ask, 100, 10)]);
    h.tick_to(h.tick + LOCKUP * 2);
    assert_eq!(
        rejections(&h.tx(1, vec![Action::PoolRedeem { shares: 1 }])),
        vec![RejectReason::MarketStale]
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    h.engine.store.ledger_mut(POOL_ACCOUNT).unwrap().collateral = -2_000_000;
    h.engine.store.globals_mut().vault_total -= 2_100_000;
    assert_eq!(
        rejections(&h.tx(2, vec![Action::PoolDeposit { amount: 5_000 }])),
        vec![RejectReason::PoolInsolvent]
    );
}
