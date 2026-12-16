use nd_engine::ledger::check_invariants;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

fn withdraw(h: &mut H, account: AccountId, amount: u64) -> Vec<EventRecord> {
    h.apply(1, EntryBody::Dev(DevAction::Withdraw { account, amount }))
}

fn paid(ev: &[EventRecord]) -> Vec<(AccountId, u64)> {
    ev.iter()
        .filter_map(|e| match e.event {
            Event::Withdrawal { account, amount, .. } => Some((account, amount)),
            _ => None,
        })
        .collect()
}

#[test]
fn losers_money_pays_winners_and_vault_reconciles_to_zero() {
    let mut h = H::funded(2, 100);
    h.tx(2, vec![post(Side::Ask, 100, 10)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 10)]);
    h.tx(2, vec![post(Side::Bid, 91, 10)]);
    h.tx(1, vec![ioc(Side::Ask, 91, 10)]);
    assert_eq!(paid(&withdraw(&mut h, 2, 1_000)), vec![(2, 190)]);
    assert_eq!(paid(&withdraw(&mut h, 1, 1_000)), vec![(1, 10)]);
    assert_eq!(
        h.engine.store.globals().vault_total,
        0,
        "the vault is empty and owed nothing"
    );
    check_invariants(&mut h.engine.store).unwrap();
    assert!(withdraw(&mut h, 1, 1).iter().any(|e| matches!(
        e.event,
        Event::WithdrawalRejected {
            reason: RejectReason::NothingWithdrawable,
            ..
        }
    )));
    assert!(
        withdraw(&mut h, POOL_ACCOUNT, 1)
            .iter()
            .any(|e| matches!(e.event, Event::WithdrawalRejected { .. })),
        "the pool cannot withdraw"
    );
    assert!(
        withdraw(&mut h, INSURANCE_ACCOUNT, 1)
            .iter()
            .any(|e| matches!(e.event, Event::WithdrawalRejected { .. })),
        "insurance cannot withdraw"
    );
}

#[test]
fn realized_profit_is_immediately_withdrawable_even_against_open_unrealized_losses() {
    let mut h = H::funded(3, 1_000);
    h.tx(2, vec![post(Side::Ask, 100, 10)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 10)]);
    h.tx(3, vec![post(Side::Bid, 109, 10)]);
    h.tx(1, vec![ioc(Side::Ask, 109, 10)]);
    let ev = withdraw(&mut h, 1, 1_090);
    assert_eq!(
        paid(&ev),
        vec![(1, 1_090)],
        "full realized profit paid immediately without any claim queue"
    );
    assert_eq!(h.engine.store.ledger(1).unwrap().collateral, 0);
    check_invariants(&mut h.engine.store).unwrap();
    h.tx(3, vec![post(Side::Ask, 100, 10)]);
    h.tx(2, vec![ioc(Side::Bid, 100, 10)]);
    assert_eq!(paid(&withdraw(&mut h, 2, 10_000)), vec![(2, 1_000)]);
    assert_eq!(paid(&withdraw(&mut h, 3, 10_000)), vec![(3, 910)]);
    assert_eq!(h.engine.store.globals().vault_total, 0);
    check_invariants(&mut h.engine.store).unwrap();
}

#[test]
fn unrealized_gains_and_locked_margin_are_not_withdrawable() {
    let mut h = H::funded(2, 1_000);
    h.oracle_update(1, &[(MARKET, 100)]);
    h.tx(2, vec![post(Side::Ask, 100, 10)]);
    h.tx(1, vec![ioc(Side::Bid, 100, 10)]);
    h.oracle_update(1, &[(MARKET, 150)]);
    assert_eq!(h.engine.withdrawable(1), 925);
    assert_eq!(paid(&withdraw(&mut h, 1, 1_500)), vec![(1, 925)]);
    check_invariants(&mut h.engine.store).unwrap();
}
