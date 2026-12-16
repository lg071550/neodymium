use nd_engine::ledger::check_invariants;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn leveraged() -> H {
    let mut h = H::funded(2, 1_000);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 2,
            amount: 10_000_000,
        }),
    );
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: POOL_ACCOUNT,
            amount: 100_000,
        }),
    );
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 200)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 200)]);
    assert_eq!(h.position(1), 200);
    h
}

fn ended(ev: &[EventRecord]) -> Option<(i64, i64, i64)> {
    ev.iter().find_map(|e| match e.event {
        Event::LiquidationEnded {
            closed_notional,
            penalty,
            bad_debt,
            ..
        } => Some((closed_notional, penalty, bad_debt)),
        _ => None,
    })
}

fn refused(ev: &[EventRecord]) -> Option<RejectReason> {
    ev.iter().find_map(|e| match e.event {
        Event::LiquidationRejected { reason, .. } => Some(reason),
        _ => None,
    })
}

fn stages(ev: &[EventRecord]) -> Vec<u8> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::LiquidationStage { stage, .. } => Some(stage),
            _ => None,
        })
        .collect()
}

#[test]
fn a_healthy_account_cannot_be_liquidated() {
    let mut h = leveraged();
    assert_eq!(refused(&h.liquidate(1, 1)), Some(RejectReason::NotLiquidatable));
    assert_eq!(
        refused(&h.liquidate(1, POOL_ACCOUNT)),
        Some(RejectReason::UnknownAccount)
    );
    assert_eq!(
        refused(&h.liquidate(1, INSURANCE_ACCOUNT)),
        Some(RejectReason::UnknownAccount)
    );
    h.tick_to(h.tick + 3_000);
    assert_eq!(refused(&h.liquidate(1, 1)), Some(RejectReason::MarketStale));
}

#[test]
fn stage1_book_ioc_splits_penalty_between_insurance_and_nlpv() {
    let mut h = leveraged();
    h.tx(2, vec![post(Side::Bid, 97, 300)]);
    h.oracle_update(1, &[(MARKET, 97)]);
    let m = h.engine.margin(1).unwrap();
    assert!(m.equity < m.maintenance as i128 && m.equity * 3 >= m.maintenance as i128 * 2);
    let ev = h.liquidate(1, 1);
    assert_eq!(stages(&ev), vec![1]);
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::LiquidationOrderParked {
            price: 95,
            qty: 200,
            side: Side::Ask,
            ..
        }
    )));
    assert_eq!(refused(&h.liquidate(1, 1)), Some(RejectReason::AlreadyLiquidating));
    assert_eq!(
        rejections(&h.tx(1, vec![post(Side::Bid, 90, 1)])),
        vec![RejectReason::Liquidating]
    );
    let ev = h.tick_to(h.tick + 101);
    assert_eq!(
        fills(&ev).iter().map(|f| (f.1, f.2)).collect::<Vec<_>>(),
        vec![(97, 200)]
    );
    assert_eq!(ended(&ev), Some((19_400, 194, 0)), "1% of 19,400 closed");
    assert_eq!(h.position(1), 0);
    assert_eq!(h.engine.store.ledger(1).unwrap().collateral, 1_000 - 600 - 194);
    assert_eq!(h.engine.insurance_balance(), 97);
    assert_eq!(h.engine.store.ledger(POOL_ACCOUNT).unwrap().collateral, 100_000 + 97);
    check_invariants(&mut h.engine.store).unwrap();
    assert!(
        rejections(&h.tx(1, vec![post(Side::Bid, 90, 1)])).is_empty(),
        "trading again afterwards"
    );
}

#[test]
fn stage2_fast_track_when_below_two_thirds_mm_and_stage3_insurance_first_bad_debt() {
    let mut h = leveraged();
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: INSURANCE_ACCOUNT,
            amount: 150,
        }),
    );
    h.oracle_update(1, &[(MARKET, 94)]);
    let ev = h.liquidate(1, 1);
    assert_eq!(stages(&ev), vec![2, 3, 4]);
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::PoolTakeover {
            size: 200,
            price: 94,
            ..
        }
    )));
    assert!(ev.iter().any(|e| matches!(
        e.event,
        Event::InsuranceDraw {
            account: 1,
            amount: 150
        }
    )));
    assert_eq!(ended(&ev), Some((18_800, 0, 200)));
    assert_eq!(h.position(1), 0);
    assert_eq!(
        h.position(NLPV_LIQUIDATOR_ACCOUNT),
        200,
        "NLPV Liquidator sub-account holds the position"
    );
    assert_eq!(h.engine.store.ledger(1).unwrap().collateral, 0);
    assert_eq!(h.engine.insurance_balance(), 0, "insurance absorbed first 150");
    assert_eq!(
        h.engine.store.ledger(POOL_ACCOUNT).unwrap().collateral,
        100_000 - 50,
        "NLPV parent absorbed remaining 50"
    );
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn stage1_falling_through_to_stage2_gives_remaining_margin_to_insurance_and_nlpv() {
    let mut h = leveraged();
    h.oracle_update(1, &[(MARKET, 97)]);
    let ev1 = h.liquidate(1, 1);
    assert_eq!(stages(&ev1), vec![1]);
    let ev2 = h.tick_to(h.tick + 101);
    assert_eq!(stages(&ev2), vec![2]);
    assert!(ev2.iter().any(|e| matches!(
        e.event,
        Event::PoolTakeover {
            size: 200,
            price: 97,
            ..
        }
    )));
    assert_eq!(ended(&ev2), Some((19_400, 400, 0)));
    assert_eq!(h.engine.store.ledger(1).unwrap().collateral, 0);
    assert_eq!(h.engine.insurance_balance(), 200);
    assert_eq!(h.engine.store.ledger(POOL_ACCOUNT).unwrap().collateral, 100_000 + 200);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn liquidation_price_is_where_equity_meets_maintenance() {
    let mut h = leveraged();
    let p = h.engine.position_margins(1);
    assert_eq!(p.len(), 1);
    assert_eq!(
        (p[0].size, p[0].mark, p[0].unrealized, p[0].maintenance, p[0].mm_bps),
        (200, 100, 0, 500, 250)
    );
    assert_eq!(p[0].liquidation_price, Some(97));
    let q = h.engine.position_margins(2);
    assert_eq!(q[0].size, -200);
    let x = q[0].liquidation_price.unwrap();
    assert!(x > 48_000, "{x}");
    assert_eq!(h.engine.funding_rate_ppm_hour(MARKET), 0);
}
