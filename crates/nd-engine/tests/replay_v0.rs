use nd_engine::records::*;
use nd_engine::store::Store;
use nd_engine::testkit::*;
use nd_types::*;
use sha2::{Digest, Sha256};

const ACCOUNTS: u32 = 8;
const STEPS: usize = 2_500;
const EVERY: usize = 50;

fn v0_params() -> Params {
    Params {
        dev_mode: true,
        max_open_orders: 256,
        max_fills_per_taker: 256,
        max_gap_ticks: 1_000,
        retail_limits: [5, 60, 600, 3_000],
        max_ladders_per_market: 4,
        oracle_max_age_ms: 2_000,
        oracle_max_ahead_ms: 500,
        require_mark: false,
        owner_domain: [0; 32],
        max_triggers_per_account: 16,
        max_triggers_per_market: 1_024,
        max_triggers_fired: 64,
        liquidation_penalty_bps: 100,
        pool_market_cap_x: 5,
        pool_inventory_cap_x: 10,
        pool_brake_loss: 5_000_000_000,
        pool_lockup_ms: 4 * 86_400_000,
        insurance_penalty_share_bps: 5_000,
        insurance_target_bps_of_oi: 200,
        liq_backstop_mm_num: 2,
        liq_backstop_mm_den: 3,
        redeem_epoch_ms: 60_000,
        liquidity_reserve_bps: 500,
        unwind_exit_bps: 8_000,
        unwind_min_cap_bps: 0,
        instant_exit_fee_bps: 10,
        redeem_min_shares: 1_000_000,
        v_shares: V_SHARES,
        v_assets: V_ASSETS,
        max_tranches: MAX_VAULT_TRANCHES as u16,
        max_vault_perf_fee_bps: 2_000,
        min_operator_share_bps: 500,
        adl_max_ops: 256,
        closed_days: Vec::new(),
    }
}

fn v0_market() -> MarketConfig {
    MarketConfig {
        id: MARKET,
        symbol: "TEST-PERP".into(),
        quote_per_tick_lot: 1,
        min_qty: 1,
        max_qty: 1_000_000_000,
        max_price: 1_000_000_000,
        standard_delay_ms: 100,
        retail_delay_ms: 200,
        rpi_min_improvement_ticks: 1,
        mark_clamp_bps: 50,
        basis_window: 300,
        margin_tiers: vec![
            MarginTier {
                max_notional: 1_000,
                im_bps: 500,
                mm_bps: 250,
            },
            MarginTier {
                max_notional: 5_000,
                im_bps: 1_000,
                mm_bps: 500,
            },
            MarginTier {
                max_notional: u64::MAX,
                im_bps: 2_000,
                mm_bps: 1_000,
            },
        ],
        funding_period_hours: 8,
        funding_cap_ppm_hour: 1_000,
        price_band_bps: 500,
        max_open_interest: 0,
        max_position_notional: 0,
        session: Session::Always,
        offhours: OffHours::NONE,
    }
}

fn vault_params(r: &mut Rng) -> VaultParams {
    let mut name = [0u8; 32];
    name[..2].copy_from_slice(b"VX");
    VaultParams {
        name,
        lockup_ms: r.below(3) * 1_000,
        perf_fee_bps: (r.below(3) * 500) as u16,
        min_operator_share_bps: 500,
        max_tvl: 0,
        allowed_markets: MarketSet::All,
        max_leverage: 10,
        drawdown_brake_bps: (r.below(2) * 2_000) as u16,
    }
}

fn scenario(seed: u64) -> Vec<String> {
    let mut h = Harness::<nd_engine::MemStore>::build_rules(ACCOUNTS, vec![v0_market()], v0_params(), 20_000, RULES_V0);
    let mut r = Rng::new(seed);
    let mut price: u64 = 100;
    let mut events = Sha256::new();
    let mut out = Vec::new();
    let mut owners: u8 = 100;
    for step in 1..=STEPS {
        let acct = 1 + r.below(ACCOUNTS as u64) as u32;
        let ev = match r.below(20) {
            0..=8 => random_flow(&mut h, &mut r, 3, ACCOUNTS),
            9..=10 => {
                let up = r.below(2) == 0;
                let d = 1 + r.below(4);
                price = if up {
                    (price + d).min(109)
                } else {
                    price.saturating_sub(d).max(91)
                };
                h.oracle_update(20 + r.below(400), &[(MARKET, price)])
            }
            11 => h.tx(
                acct,
                vec![Action::SetLeverage {
                    market: MARKET,
                    leverage: 1 + r.below(20) as u16,
                    isolated: r.below(2) == 0,
                }],
            ),
            12 => {
                let side = if r.below(2) == 0 { Side::Bid } else { Side::Ask };
                let mut o = order(side, 90 + r.below(20), 1 + r.below(5), TimeInForce::Ioc);
                o.reduce_only = r.below(2) == 0;
                h.tx(
                    acct,
                    vec![Action::PlaceTrigger {
                        order: o,
                        trigger_price: price - 5 + r.below(10),
                        above: r.below(2) == 0,
                    }],
                )
            }
            13 => {
                if r.below(2) == 0 {
                    h.tx(
                        acct,
                        vec![Action::PoolDeposit {
                            amount: 1_000 + r.below(5_000),
                        }],
                    )
                } else {
                    let shares = h
                        .engine
                        .store
                        .holder(NLPV_VAULT_ID, acct)
                        .map_or(0, |x| x.total_shares());
                    h.tx(
                        acct,
                        vec![Action::PoolRedeem {
                            shares: shares / (1 + r.below(3)),
                        }],
                    )
                }
            }
            14 => h.liquidate(1 + r.below(50), acct),
            15 => {
                let index = h.engine.store.globals().inbox_count + 1;
                let existing = [acct as u8; 20];
                let (kind, owner, amount, arg) = match r.below(7) {
                    0 => (InboxKind::Deposit, existing, 1_000 + r.below(10_000), 0),
                    1 => {
                        owners = owners.wrapping_add(1);
                        (InboxKind::Deposit, [owners; 20], 5_000 + r.below(10_000), 0)
                    }
                    2 => (InboxKind::ForcedWithdraw, existing, r.below(5_000), 0),
                    3 => (InboxKind::ForcedClose, existing, 0, MARKET as u32),
                    4 => (InboxKind::ForcedCancelAll, existing, 0, 0),
                    5 => (InboxKind::ForcedVaultRedeem, existing, r.below(2_000), NLPV_VAULT_ID),
                    _ => {
                        let (param, value) = match r.below(4) {
                            0 => (1, 50 + r.below(200)),
                            1 => (15, 5 + r.below(50)),
                            2 => (16, r.below(3_000)),
                            _ => (13, r.below(1_000)),
                        };
                        (InboxKind::Admin, [0; 20], value, param)
                    }
                };
                h.apply(
                    1 + r.below(20),
                    EntryBody::Inbox(InboxMsg {
                        index,
                        kind,
                        owner,
                        sub: 0,
                        key: h.keys[(acct as usize) % h.keys.len()].pubkey(),
                        amount,
                        arg,
                    }),
                )
            }
            16 => {
                let next = h.engine.store.globals().next_vault;
                match r.below(3) {
                    0 => h.tx(
                        acct,
                        vec![Action::VaultCreate {
                            params: vault_params(&mut r),
                        }],
                    ),
                    1 => h.tx(
                        acct,
                        vec![Action::VaultDeposit {
                            vault: 1 + r.below(next.max(2) as u64) as VaultId,
                            amount: 500 + r.below(3_000),
                        }],
                    ),
                    _ => h.tx(
                        acct,
                        vec![Action::VaultRequestRedeem {
                            vault: r.below(next.max(1) as u64) as VaultId,
                            shares: 1 + r.below(2_000_000),
                        }],
                    ),
                }
            }
            17 => {
                let t = h.tick + 1 + r.below(2_500);
                h.tick_to(t)
            }
            18 => h.apply(
                1,
                EntryBody::Dev(DevAction::Withdraw {
                    account: acct,
                    amount: r.below(3_000),
                }),
            ),
            _ => h.apply(
                1,
                EntryBody::Dev(DevAction::Credit {
                    account: acct,
                    amount: r.below(3_000),
                }),
            ),
        };
        events.update(nd_crypto::encode(&ev));
        if step % EVERY == 0 {
            let ev_hash: [u8; 32] = events.clone().finalize().into();
            out.push(format!(
                "{seed} {step} {} {} {}",
                h.engine.now(),
                hex(&h.engine.store.state_root()),
                hex(&ev_hash)
            ));
        }
    }
    out
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn rules_v0_logs_replay_unchanged() {
    let lines: Vec<String> = (1..=4).flat_map(scenario).collect();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replay_v0.txt");
    if std::env::var_os("ND_WRITE_REPLAY_FIXTURE").is_some() {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("fixture dir");
        std::fs::write(&path, lines.join("\n") + "\n").expect("write fixture");
        return;
    }
    let want = std::fs::read_to_string(&path).expect("fixture exists");
    let want: Vec<&str> = want.lines().collect();
    assert_eq!(want.len(), lines.len(), "fixture length");
    for (w, g) in want.iter().zip(&lines) {
        assert_eq!(*w, g, "RULES_V0 replay diverged (seed step tick state_root events)");
    }
}
