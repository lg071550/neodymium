use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem};
use nd_engine::MemStore;
use nd_engine::records::{MarketConfig, Params};
use nd_engine::testkit::*;
use nd_settle::model::{Forge, InboxDeposit, Settlement};
use nd_settle::prove::Batcher;
use nd_settle::{POT_ACCOUNT, address_field};
use nd_types::*;
use nd_zk::F;
use nd_zk::eddsa::SecretKey;

const POOL: u64 = POOL_ACCOUNT as u64;

fn market() -> Settlement {
    let mut h = Harness::<MemStore>::new(4);
    h.oracle_update(1, &[(MARKET, 1_000)]);
    h.submit(2, vec![post(Side::Ask, 1_000, 5)], false);
    h.submit(3, vec![ioc(Side::Bid, 1_000, 5)], false);
    h.tick_to(h.tick + 500);
    let mut s = Settlement::genesis(&h.genesis);
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
    for e in &h.log {
        let mut ev = Vec::new();
        replay.apply(e, &mut ev).unwrap();
        s.ingest(e, &ev);
    }
    let m = MARKET as u64;
    assert!(s.position(2, m) < 0 && s.position(3, m) > 0, "the trade happened");
    assert_eq!(s.position(4, m), 0);
    s
}

fn proves(s: &mut Settlement, dev: bool, op: Forge) -> bool {
    let mut b = Batcher::new(1, s).dev(dev);
    b.push(s.forge(op));
    let mut checked = false;
    while let Some(c) = b.next_full() {
        checked = true;
        let cs = ConstraintSystem::<F>::new_ref();
        c.generate_constraints(cs.clone()).unwrap();
        if !cs.is_satisfied().unwrap() {
            return false;
        }
    }
    checked
}

#[test]
fn cash_never_moves_between_two_users() {
    for dev in [false, true] {
        let mut s = market();
        assert!(
            !proves(
                &mut s,
                dev,
                Forge::Transfer {
                    to: 3,
                    from: 2,
                    amount: 1_000
                }
            ),
            "user to user (dev = {dev})"
        );
    }
    let mut s = market();
    assert!(proves(
        &mut s,
        false,
        Forge::Transfer {
            to: POOL,
            from: 2,
            amount: 1_000
        }
    ));
    assert!(proves(
        &mut s,
        false,
        Forge::Transfer {
            to: 2,
            from: POOL,
            amount: 1_000
        }
    ));
    assert!(proves(
        &mut s,
        false,
        Forge::Transfer {
            to: 3,
            from: POT_ACCOUNT,
            amount: -7
        }
    ));
    assert!(
        proves(
            &mut s,
            false,
            Forge::Transfer {
                to: POOL,
                from: POT_ACCOUNT,
                amount: -1
            }
        ),
        "the pool's own funding"
    );
}

#[test]
fn a_position_moves_only_to_the_liquidator_or_by_shrinking_both_sides() {
    let m = MARKET as u64;
    let liq = NLPV_LIQUIDATOR_ACCOUNT as u64;
    let mv = |from: u64, to: u64, qty: i128| Forge::PosMove {
        from,
        to,
        market: m,
        qty,
        price: 1_000,
    };
    assert!(proves(&mut market(), false, mv(3, 2, 2)), "ADL shrinks both");
    assert!(
        proves(&mut market(), false, mv(3, liq, 5)),
        "takeover by the liquidator"
    );
    assert!(proves(&mut market(), false, mv(2, liq, -5)), "takeover of a short");
    assert!(!proves(&mut market(), false, mv(3, 4, 2)), "opens a position");
    assert!(!proves(&mut market(), false, mv(3, 2, -2)), "grows both positions");
    assert!(!proves(&mut market(), false, mv(3, 2, 6)), "flips a position");
    assert!(!proves(&mut market(), false, mv(POOL, 4, 1)), "pool to user");

    assert!(!proves(&mut market(), false, mv(3, POOL, 5)), "to the pool account");
    assert!(
        !proves(&mut market(), false, mv(3, INSURANCE_ACCOUNT as u64, 5)),
        "to the insurance account"
    );
    assert!(!proves(&mut market(), false, mv(3, liq, -2)), "grows the user's long");
    assert!(
        !proves(&mut market(), false, mv(4, liq, 3)),
        "gives a flat user a position"
    );
    assert!(
        !proves(&mut market(), false, mv(3, liq, 6)),
        "flips the user's position"
    );

    let at = |from: u64, to: u64, qty: i128, price: u64| Forge::PosMove {
        from,
        to,
        market: m,
        qty,
        price,
    };
    assert!(
        proves(&mut market(), false, at(3, 2, 2, 1_150)),
        "long deleveraged above the mark"
    );
    assert!(
        proves(&mut market(), false, at(2, 3, -2, 850)),
        "short deleveraged below the mark"
    );
    assert!(
        !proves(&mut market(), false, at(3, 2, 2, 900)),
        "in the deleveraged account's favour"
    );
    assert!(!proves(&mut market(), false, at(3, 2, 2, 1_300)), "beyond the band");
    assert!(
        !proves(&mut market(), false, at(3, liq, 2, 1_010)),
        "a takeover off the mark"
    );
}

#[test]
fn no_account_key_or_money_without_an_l1_message_in_production() {
    let attacker = SecretKey::from_seed(b"attacker").pubkey();
    let forged = [
        Forge::RegKey {
            account: 2,
            slot: 3,
            key: attacker,
        },
        Forge::RegAccount {
            account: 500,
            owner: address_field(&[0xee; 20]),
        },
        Forge::Credit {
            account: 2,
            amount: 1_000_000,
        },
    ];
    for op in forged {
        let label = format!("{op:?}");
        let mut s = market();
        let again = op.clone();
        assert!(!proves(&mut s, false, op), "production circuit accepted {label}");
        let mut s = market();
        assert!(proves(&mut s, true, again), "the dev circuit still accepts {label}");
    }
}

#[test]
fn a_deposit_creates_its_account_and_registers_exactly_its_own_key() {
    let user = SecretKey::from_seed(b"l1-user");
    let msg = InboxMsg {
        index: 1,
        kind: InboxKind::Deposit,
        owner: [0xb7; 20],
        sub: 0,
        key: user.pubkey(),
        amount: 9_000,
        arg: 0,
    };
    let dep = InboxDeposit {
        account: 300,
        create: true,
        key_slot: Some(0),
    };
    let mut s = market();
    assert!(
        proves(
            &mut s,
            false,
            Forge::Inbox {
                msg: msg.clone(),
                dep,
                pk: None
            }
        ),
        "an honest deposit"
    );
    let attacker = nd_zk::eddsa::PublicKey::from_bytes(&SecretKey::from_seed(b"attacker").pubkey()).unwrap();
    let mut s = market();
    assert!(
        !proves(
            &mut s,
            false,
            Forge::Inbox {
                msg: msg.clone(),
                dep,
                pk: Some(attacker)
            }
        ),
        "a key the message does not carry"
    );
    let mut s = market();
    s.forge(Forge::Inbox {
        msg: msg.clone(),
        dep,
        pk: None,
    });
    let second = SecretKey::from_seed(b"l1-user-phone");
    let msg2 = InboxMsg {
        index: 2,
        key: second.pubkey(),
        amount: 0,
        ..msg
    };
    assert!(proves(
        &mut s,
        false,
        Forge::Inbox {
            msg: msg2,
            dep: InboxDeposit {
                account: 300,
                create: false,
                key_slot: Some(1)
            },
            pk: None
        }
    ));
}

#[test]
fn key_encoding_matches_the_vault() {
    let mut key = [0u8; 32];
    key[15] = 5;
    key[31] = 9;
    let (hi, lo) = nd_settle::key_limbs(&key);
    assert_eq!((hi, lo), (F::from(5u64), F::from(9u64)));
}

#[test]
fn flat_account_cannot_debit_below_zero() {
    let mut s = market();
    let bal = s.account(4).unwrap().collateral;
    assert!(bal >= 0);
    assert!(
        proves(
            &mut s,
            false,
            Forge::Debit {
                account: 4,
                amount: bal as u64,
            }
        ),
        "flat account can withdraw up to its collateral"
    );

    let mut s = market();
    assert!(
        !proves(
            &mut s,
            false,
            Forge::Debit {
                account: 4,
                amount: bal as u64 + 1,
            }
        ),
        "flat account cannot debit below zero"
    );
}

#[test]
fn no_withdrawal_takes_equity_below_zero_or_leaves_a_system_account() {
    let equity = market().account(3).unwrap().collateral as u64 + 5_000;
    let debit = |account: u64, amount: u64| Forge::Debit { account, amount };
    assert!(proves(&mut market(), false, debit(3, equity)), "up to its equity");
    assert!(!proves(&mut market(), false, debit(3, equity + 1)), "one unit more");
    assert!(!proves(&mut market(), false, debit(3, 1 << 62)), "the C1 drain");
    let mut s = market();
    s.skip_debit_checks = true;
    assert!(!proves(&mut s, false, debit(3, 1)), "without showing its open position");
    let mut s = market();
    s.forge(Forge::Transfer {
        to: POOL,
        from: 4,
        amount: 1_000,
    });
    assert!(!proves(&mut s, false, debit(POOL, 1)), "from the pool");
    let mut s = market();
    s.forge(Forge::Transfer {
        to: POT_ACCOUNT,
        from: 4,
        amount: 1_000,
    });
    assert!(
        !proves(&mut s, false, debit(POT_ACCOUNT, 1)),
        "from the funding pot (owner 0)"
    );
}

fn market_with_bid(bid: u64, index: u64) -> Settlement {
    let mut h = Harness::<MemStore>::new(4);
    h.oracle_update(1, &[(MARKET, 1_000)]);
    h.submit(2, vec![post(Side::Ask, 1_000, 5)], false);
    h.submit(3, vec![ioc(Side::Bid, 1_000, 5)], false);
    h.submit(4, vec![post(Side::Bid, bid, 2)], false);
    h.tick_to(h.tick + 500);
    h.oracle_update(1, &[(MARKET, index)]);
    let s = replayed(&h);
    assert_eq!(s.position(3, MARKET as u64), 5);
    s
}

fn replayed(h: &Harness<MemStore>) -> Settlement {
    let mut s = Settlement::genesis(&h.genesis);
    let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
    for e in &h.log {
        let mut ev = Vec::new();
        replay.apply(e, &mut ev).unwrap();
        s.ingest(e, &ev);
    }
    s
}

fn sys_sell(limit: u64) -> Forge {
    Forge::SysTake {
        id: 1 << 40,
        account: 3,
        market: MARKET as u64,
        side: 1,
        limit,
        qty: 1,
    }
}

#[test]
fn an_engine_placed_taker_fills_only_near_the_mark() {
    assert!(
        proves(&mut market_with_bid(990, 1_000), false, sys_sell(1)),
        "1% from the mark"
    );
    assert!(
        proves(&mut market_with_bid(960, 1_150), false, sys_sell(1)),
        "16.5% from the mark, inside the band"
    );
    assert!(
        !proves(&mut market_with_bid(960, 1_300), false, sys_sell(1)),
        "26% under the mark"
    );
}

#[test]
fn a_requote_replaces_only_the_signers_ladder_in_the_same_slot() {
    let build = || {
        let mut h = Harness::<MemStore>::build_rules(
            3,
            vec![MarketConfig::new(MARKET, "TEST-PERP")],
            Params {
                dev_mode: true,
                ..Params::default()
            },
            1_000_000_000_000,
            nd_engine::records::RULES_V0,
        );
        h.oracle_update(1, &[(MARKET, 1_000)]);
        let mut slot1 = ladder(990, 1_010, 1, 3, 2);
        slot1.slot = 1;
        h.submit(2, vec![Action::SetLadder(ladder(995, 1_005, 1, 3, 2))], false);
        h.submit(2, vec![Action::SetLadder(slot1)], false);
        h
    };
    let requote = |force: Option<usize>| -> bool {
        let mut h = build();
        let before = h.log.len();
        h.submit(2, vec![Action::SetLadder(ladder(996, 1_004, 1, 3, 2))], false);
        let mut s = Settlement::genesis(&h.genesis);
        let mut replay = nd_engine::Engine::<MemStore, nd_engine::VerifyAll>::genesis(&h.genesis, nd_engine::VerifyAll);
        let mut cut = Vec::new();
        for (i, e) in h.log.iter().enumerate() {
            let mut ev = Vec::new();
            replay.apply(e, &mut ev).unwrap();
            if i == before {
                s.force_ladder_entry = force;
                let mut b = Batcher::new(1, &s);
                b.push(s.ingest(e, &ev));
                while let Some(c) = b.next_full() {
                    cut.push(c);
                }
            } else {
                s.ingest(e, &ev);
            }
        }
        assert!(!cut.is_empty(), "the requote produced ops");
        cut.into_iter().all(|c| {
            let cs = ConstraintSystem::<F>::new_ref();
            c.generate_constraints(cs.clone()).unwrap();
            cs.is_satisfied().unwrap()
        })
    };
    assert!(requote(None), "the honest requote replaces the slot-0 ladder");
    assert!(!requote(Some(1)), "overwrites the signer's slot-1 ladder instead");
    assert!(!requote(Some(2)), "writes next to the stale slot-0 ladder");
}

#[test]
fn a_refused_deposit_goes_back_to_its_l1_owner() {
    let msg = InboxMsg {
        index: 1,
        kind: InboxKind::Deposit,
        owner: [0xc4; 20],
        sub: 0,
        key: SecretKey::from_seed(b"late-user").pubkey(),
        amount: 12_345,
        arg: 0,
    };
    let mut s = market();
    let ops = s.forge(Forge::Refund { msg: msg.clone() });
    assert_eq!(nd_settle::l1::withdrawals(&ops), vec![([0xc4; 20], 12_345)]);
    assert!(
        proves(&mut market(), false, Forge::Refund { msg: msg.clone() }),
        "a refund"
    );
    assert!(
        !proves(
            &mut market(),
            false,
            Forge::Refund {
                msg: InboxMsg { owner: [0; 20], ..msg }
            }
        ),
        "a refund to address 0"
    );
}

#[test]
fn a_withdrawal_shows_every_open_position_once() {
    let markets: Vec<MarketConfig> = (1..=3).map(|m| MarketConfig::new(m, "M")).collect();
    let build = || {
        let mut h = Harness::<MemStore>::build_markets(
            4,
            markets.clone(),
            Params {
                dev_mode: true,
                ..Params::default()
            },
            1_000_000_000,
        );
        h.oracle_update(1, &[(1, 1_000), (2, 1_000), (3, 1_000)]);
        for m in 1..=3u16 {
            let (maker, taker) = if m == 3 {
                (Side::Bid, Side::Ask)
            } else {
                (Side::Ask, Side::Bid)
            };
            let qty = if m == 3 { 6 } else { 4 };
            h.submit(
                2,
                vec![Action::Place(NewOrder {
                    market: m,
                    ..order(maker, 1_000, qty, TimeInForce::PostOnly)
                })],
                false,
            );
            h.submit(
                3,
                vec![Action::Place(NewOrder {
                    market: m,
                    ..order(taker, 1_000, qty, TimeInForce::Ioc)
                })],
                false,
            );
        }
        h.tick_to(h.tick + 500);
        replayed(&h)
    };
    let s = build();
    assert_eq!((s.position(3, 1), s.position(3, 2), s.position(3, 3)), (4, 4, -6));

    let equity = (s.account(3).unwrap().collateral + 2_000) as u64;
    let debit = |amount| Forge::Debit { account: 3, amount };
    assert!(
        proves(&mut build(), false, debit(equity)),
        "all three shown: pair, then single"
    );
    assert!(!proves(&mut build(), false, debit(equity + 1)), "beyond its equity");
    let planned = |plan: Vec<Vec<u64>>, amount| {
        let mut s = build();
        s.debit_check_plan = Some(plan);
        proves(&mut s, false, debit(amount))
    };
    assert!(planned(vec![vec![1], vec![2, 3]], equity), "any split in market order");
    assert!(!planned(vec![vec![1, 2]], equity + 6_000), "hides the short");
    assert!(
        !planned(vec![vec![1, 2], vec![2]], equity + 4_000),
        "counts a long twice"
    );
    assert!(!planned(vec![vec![3], vec![1, 2]], equity), "out of market order");
}
