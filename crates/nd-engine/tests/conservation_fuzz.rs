use nd_engine::ledger::check_invariants;
use nd_engine::records::{AdlKey, MarketConfig, Params};
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;

type H = Harness;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            return lo;
        }
        lo + (self.next() % (hi - lo))
    }
}

fn verify_adl_index_matches_bruteforce(h: &mut H, markets: &[MarketId]) {
    let next_acct = h.engine.store.globals().next_account;
    for &m in markets {
        for &is_long in &[true, false] {
            let mut indexed_accts = Vec::new();
            let mut cur = h.engine.store.adl_first(m, is_long);
            while let Some((k, _)) = cur {
                indexed_accts.push(k.account);
                if indexed_accts.len() >= 256 {
                    break;
                }
                cur = h.engine.store.adl_next(&k);
            }

            let mut brute: Vec<AdlKey> = Vec::new();
            for acc in 1..next_acct {
                if is_reserved_account(acc) {
                    continue;
                }
                let Some(l) = h.engine.store.ledger(acc) else { continue };
                let Some(p) = l.positions.iter().find(|p| p.market == m) else {
                    continue;
                };
                if (is_long && p.size > 0) || (!is_long && p.size < 0) {
                    brute.push(AdlKey::of(m, acc, p.size, p.entry_notional));
                }
            }
            brute.sort();
            let brute_accts: Vec<AccountId> = brute.into_iter().take(256).map(|k| k.account).collect();
            assert_eq!(
                indexed_accts, brute_accts,
                "adl_index diverged from brute force on market={m} is_long={is_long}"
            );
        }
    }
}

fn run_conservation_fuzz(steps: usize, seed: u64) {
    let params = Params {
        pool_lockup_ms: 60_000,
        redeem_epoch_ms: 30_000,
        liquidity_reserve_bps: 500,
        ..Params::default()
    };
    let m_ids = [1u16, 2, 3];
    let markets = vec![
        MarketConfig::new(1, "BTC-PERP"),
        MarketConfig::new(2, "ETH-PERP"),
        MarketConfig::new(3, "SOL-PERP"),
    ];
    let mut h = H::build_markets(8, markets, params, 2_000_000);
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: POOL_ACCOUNT,
            amount: 5_000_000,
        }),
    );
    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: INSURANCE_ACCOUNT,
            amount: 1_000_000,
        }),
    );
    let mut prices = [1_000u64, 500, 200];
    h.oracle_update(1, &[(1, prices[0]), (2, prices[1]), (3, prices[2])]);

    let mut name = [0u8; 32];
    name[..8].copy_from_slice(b"FuzzPool");
    let vp = VaultParams {
        name,
        lockup_ms: 30_000,
        perf_fee_bps: 1_000,
        min_operator_share_bps: 500,
        max_tvl: 0,
        allowed_markets: MarketSet::All,
        max_leverage: 10,
        drawdown_brake_bps: 3_000,
    };

    h.apply(
        0,
        EntryBody::Dev(DevAction::Credit {
            account: 1,
            amount: 1_000_000_000,
        }),
    );
    let ev = h.tx(1, vec![Action::VaultCreate { params: vp }]);
    assert!(
        ev.iter()
            .any(|e| matches!(e.event, Event::VaultCreated { vault: 1, .. }))
    );
    h.tx(
        1,
        vec![Action::VaultDeposit {
            vault: 1,
            amount: 500_000,
        }],
    );

    let mut rng = Rng(seed);
    let mut socialized = false;

    for step in 0..steps {
        let dt = rng.range(20, 400);
        let op = rng.range(0, 106);
        let acct = rng.range(1, 9) as AccountId;
        let mi = rng.range(0, 3) as usize;
        let m = m_ids[mi];
        let px = prices[mi];
        let mut ev: Vec<EventRecord> = Vec::new();

        match op {
            0..=34 => {
                let is_bid = rng.range(0, 2) == 0;
                let offset = rng.range(1, 25);
                let p = if is_bid {
                    px.saturating_sub(offset).max(10)
                } else {
                    px + offset
                };
                let qty = rng.range(1, 400);
                let ord = NewOrder {
                    market: m,
                    ..order(
                        if is_bid { Side::Bid } else { Side::Ask },
                        p,
                        qty,
                        TimeInForce::PostOnly,
                    )
                };
                ev = h.submit(acct, vec![Action::Place(ord)], false);
            }
            35..=54 => {
                let is_bid = rng.range(0, 2) == 0;
                let p = if is_bid { px + 40 } else { px.saturating_sub(40).max(10) };
                let qty = rng.range(1, 300);
                let ord = NewOrder {
                    market: m,
                    ..order(if is_bid { Side::Bid } else { Side::Ask }, p, qty, TimeInForce::Ioc)
                };
                ev = h.tx(acct, vec![Action::Place(ord)]);
            }
            55..=69 => {
                let big = rng.range(0, 10) == 0;
                let max_pct = if big { 22 } else { 3 };
                let delta = (px * rng.range(1, max_pct + 1) / 100).max(1);
                if rng.range(0, 2) == 0 {
                    prices[mi] = (px + delta).min(50_000);
                } else {
                    prices[mi] = px.saturating_sub(delta).max(30);
                }
                ev = h.oracle_update(dt, &[(1, prices[0]), (2, prices[1]), (3, prices[2])]);
                for a in 1..9 {
                    ev.extend(h.liquidate(1, a));
                }
            }
            70..=76 => {
                let vid = rng.range(0, 2) as VaultId;
                let amt = rng.range(50_000, 300_000);
                ev = h.submit(
                    acct,
                    vec![Action::VaultDeposit {
                        vault: vid,
                        amount: amt,
                    }],
                    false,
                );
            }
            77..=82 => {
                let vid = rng.range(0, 2) as VaultId;
                let sh = h.engine.store.holder(vid, acct).map_or(0, |hl| hl.total_shares() / 2);
                if sh > 0 {
                    ev = h.submit(acct, vec![Action::VaultRequestRedeem { vault: vid, shares: sh }], false);
                }
            }
            83..=86 => {
                ev = h.submit(acct, vec![Action::CancelAll { market: None }], false);
            }
            87..=91 => {
                let amt = rng.range(100_000, 1_000_000);
                ev = h.apply(
                    dt,
                    EntryBody::Dev(DevAction::Credit {
                        account: acct,
                        amount: amt,
                    }),
                );
            }
            92..=95 => {
                let amt = rng.range(10_000, 200_000);
                ev = h.apply(
                    dt,
                    EntryBody::Dev(DevAction::Withdraw {
                        account: acct,
                        amount: amt,
                    }),
                );
            }
            96..=97 => {
                let sub = [NLPV_CRYPTO_ACCOUNT, NLPV_TRADFI_ACCOUNT, NLPV_LIQUIDATOR_ACCOUNT][rng.range(0, 3) as usize];
                let (from, to) = if rng.range(0, 2) == 0 {
                    (POOL_ACCOUNT, sub)
                } else {
                    (sub, POOL_ACCOUNT)
                };
                ev = h.submit(
                    POOL_ACCOUNT,
                    vec![Action::VaultRebalance {
                        vault: NLPV_VAULT_ID,
                        from,
                        to,
                        amount: 50_000,
                    }],
                    false,
                );
            }
            98..=99 => {
                ev = h.oracle_update(35_000, &[(1, prices[0]), (2, prices[1]), (3, prices[2])]);
                ev.extend(h.apply(1, EntryBody::Tick));
            }
            _ => {
                ev = h.tx(
                    acct,
                    vec![Action::SetLeverage {
                        market: m,
                        leverage: rng.range(1, 21) as u16,
                        isolated: rng.range(0, 2) == 0,
                    }],
                );
            }
        }

        socialized |= ev.iter().any(|e| {
            matches!(
                e.event,
                Event::LiquidationEnded { bad_debt: 1.., .. } | Event::LiquidationStage { stage: 5, .. }
            )
        });
        no_flat_account_below_zero(&mut h, step);
        let pool = h.engine.pool_equity();
        assert!(
            pool >= 0 || socialized,
            "step {step}: pool equity {pool} below zero without a socialization event"
        );

        if step % 200 == 0 || step + 1 == steps {
            check_invariants(&mut h.engine.store).unwrap_or_else(|e| panic!("invariant failed at step {step}: {e}"));
            verify_adl_index_matches_bruteforce(&mut h, &m_ids);
        }
    }
}

fn no_flat_account_below_zero(h: &mut H, step: usize) {
    let next = h.engine.store.globals().next_account;
    for a in 1..next {
        if is_reserved_account(a) || h.engine.store.activity(a).is_some_and(|x| x.liquidating) {
            continue;
        }
        if let Some(l) = h.engine.store.ledger(a)
            && l.positions.is_empty()
        {
            assert!(l.collateral >= 0, "step {step}: flat account {a} at {}", l.collateral);
        }
    }
}

#[test]
fn random_flow_conservation_and_adl_index_equivalence() {
    run_conservation_fuzz(2_500, 0x4e44_5631_0000_0001);
}

#[test]
#[ignore = "Run with `cargo test --release -p nd-engine --test conservation_fuzz -- --ignored` for the full 1M-step §3.5 soak"]
fn million_step_conservation_soak() {
    run_conservation_fuzz(1_000_000, 0x4e44_5631_0010_0000);
}
