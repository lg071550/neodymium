use std::collections::BTreeMap;
use std::path::PathBuf;

use nd_engine::records::Genesis;
use nd_server::setup::{self, Chain, GenesisKeys, KeyStore, Profile};
use nd_types::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LegacyAccount {
    pub id: AccountId,
    pub owner: Option<Address>,
    pub collateral: i64,
    #[serde(default)]
    pub shares: u64,
    #[serde(default)]
    pub pool_unlock: Tick,
    #[serde(default)]
    pub positions: Vec<(MarketId, i64, i128)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LegacySnapshot {
    pub snapshot_seq: Seq,
    pub vault_total: u64,
    pub funding_pots_total: i64,
    pub marks: BTreeMap<MarketId, u64>,
    pub qptl: BTreeMap<MarketId, u64>,
    pub next_account: AccountId,
    pub protocol_shares: u64,
    pub accounts: Vec<LegacyAccount>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortfallPolicy {
    Halt,
    CoverWithInsuranceDeposit,
    ProRataHaircut,
}

#[derive(Clone, Debug)]
pub struct MigrationReport {
    pub shortfall_d: i128,
    pub insurance_credit: u64,
    pub haircut_bps: u64,
    pub migrated_accounts: usize,
    pub total_shares: u64,
    pub migrated_tranches: Vec<(AccountId, u64, Tick)>,
    pub genesis: Genesis,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MigrateError {
    ReservedRangeCollision { next_account: AccountId },
    PhantomCreditShortfall { deficit: i128 },
    NonZeroNetPositions { market: MarketId, net_size: i64 },

    NotProduction(&'static str),
}

pub fn migrate_snapshot(
    snap: &LegacySnapshot,
    policy: ShortfallPolicy,
    base: Genesis,
) -> Result<MigrationReport, MigrateError> {
    if base.params.dev_mode {
        return Err(MigrateError::NotProduction("the base genesis has dev mode on"));
    }
    if !nd_engine::valid_key(&base.oracle_key) {
        return Err(MigrateError::NotProduction("the base genesis has no valid oracle key"));
    }
    if snap.next_account >= RESERVED_ACCOUNT_START {
        return Err(MigrateError::ReservedRangeCollision {
            next_account: snap.next_account,
        });
    }

    let mut net_pos: BTreeMap<MarketId, i64> = BTreeMap::new();
    for a in &snap.accounts {
        for &(m, sz, _) in &a.positions {
            *net_pos.entry(m).or_default() += sz;
        }
    }
    for (m, net) in net_pos {
        if net != 0 {
            return Err(MigrateError::NonZeroNetPositions {
                market: m,
                net_size: net,
            });
        }
    }

    let mut equity_sum: i128 = 0;
    for a in &snap.accounts {
        let mut eq = a.collateral as i128;
        for &(m, sz, entry) in &a.positions {
            let mark = *snap.marks.get(&m).unwrap_or(&0) as i128;
            let q = *snap.qptl.get(&m).unwrap_or(&1) as i128;
            eq += (sz as i128) * mark * q - entry;
        }
        equity_sum += eq;
    }
    let backing_target = snap.vault_total as i128 - snap.funding_pots_total as i128;
    let d = equity_sum - backing_target;

    let mut insurance_credit: u64 = 0;
    let mut haircut_bps: u64 = 0;
    let mut pool_seed: u64 = 0;

    if d > 0 {
        match policy {
            ShortfallPolicy::Halt => return Err(MigrateError::PhantomCreditShortfall { deficit: d }),
            ShortfallPolicy::CoverWithInsuranceDeposit => {
                insurance_credit = d as u64;
            }
            ShortfallPolicy::ProRataHaircut => {
                let positive_total: i128 = snap.accounts.iter().map(|a| (a.collateral as i128).max(0)).sum();
                if positive_total > 0 {
                    haircut_bps = ((d * 10_000 + positive_total - 1) / positive_total).min(10_000) as u64;
                }
            }
        }
    } else if d < 0 {
        insurance_credit = (-d) as u64;
    }

    let mut tranches = Vec::new();
    let mut total_shares = snap.protocol_shares;
    for a in &snap.accounts {
        if a.id == POOL_ACCOUNT {
            pool_seed = a.collateral.max(0) as u64;
            if haircut_bps > 0 {
                pool_seed = pool_seed.saturating_sub(pool_seed.saturating_mul(haircut_bps) / 10_000);
            }
        }
        if a.shares > 0 {
            tranches.push((a.id, a.shares, a.pool_unlock));
            total_shares = total_shares.saturating_add(a.shares);
        }
    }

    let genesis = Genesis { pool_seed, ..base };

    Ok(MigrationReport {
        shortfall_d: d,
        insurance_credit,
        haircut_bps,
        migrated_accounts: snap.accounts.len(),
        total_shares,
        migrated_tranches: tranches,
        genesis,
    })
}

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

const USAGE: &str = "\
nd-migrate --from SNAPSHOT.json [options]
  --out FILE          genesis to write (default genesis-v1.bin)
  --data DIR          exchange directory whose l1.json names the chain, Vault and pool
                      owner (default data/node)
  --keys DIR          key directory with oracle, frontend and pool .pub or .seed files
                      (default DATA/keys; never generated)
  --oracle-key HEX    the oracle's public key (instead of the key directory's)
  --pool-owner 0x..   L1 owner of the pool and insurance accounts (default: l1.json)
  --cover-shortfall | --haircut   shortfall policy (default: halt)";

fn base_genesis() -> Result<Genesis, String> {
    let data = PathBuf::from(arg("--data").unwrap_or_else(|| "data/node".into()));
    let keys = KeyStore::new(KeyStore::dir_for(&data, arg("--keys")), false);
    let chain = Chain::load(&data, Profile::Prod, arg("--pool-owner").as_deref())?;
    let oracle = match arg("--oracle-key") {
        Some(h) => hex::decode(h.trim().trim_start_matches("0x"))
            .ok()
            .and_then(|b| PubKey::try_from(b).ok())
            .filter(nd_engine::valid_key)
            .ok_or(format!("--oracle-key {h}: not a 32-byte hex public key"))?,
        None => keys
            .public("oracle")
            .map_err(|e| format!("{e}; or pass --oracle-key HEX (a migrated exchange needs its real oracle key)"))?,
    };
    let gkeys = GenesisKeys {
        frontend: keys.public("frontend").map_err(|e| e.to_string())?,
        pool: keys.public("pool").map_err(|e| e.to_string())?,
        oracle,
    };
    Ok(setup::genesis(Profile::Prod, &gkeys, &chain))
}

fn main() {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    let Some(from) = arg("--from").map(PathBuf::from) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let out = PathBuf::from(arg("--out").unwrap_or_else(|| "genesis-v1.bin".into()));
    let base = base_genesis().unwrap_or_else(|e| {
        eprintln!("nd-migrate: {e}");
        std::process::exit(2);
    });
    let policy = if std::env::args().any(|a| a == "--cover-shortfall") {
        ShortfallPolicy::CoverWithInsuranceDeposit
    } else if std::env::args().any(|a| a == "--haircut") {
        ShortfallPolicy::ProRataHaircut
    } else {
        ShortfallPolicy::Halt
    };

    let raw = std::fs::read_to_string(&from).expect("read legacy snapshot");
    let snap: LegacySnapshot = serde_json::from_str(&raw).expect("parse legacy snapshot JSON");
    match migrate_snapshot(&snap, policy, base) {
        Ok(rep) => {
            println!(
                "Production genesis: dev mode off, {} markets, oracle key {}, pool owner 0x{}, pool seed {}",
                rep.genesis.markets.len(),
                hex::encode(rep.genesis.oracle_key),
                hex::encode(rep.genesis.pool_owner),
                rep.genesis.pool_seed
            );
            let bytes = borsh::to_vec(&rep.genesis).expect("serialize genesis");
            if let Some(parent) = out.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&out, bytes).expect("write genesis");
            println!(
                "Migrated {} accounts (seq {}), shortfall D={}, insurance_credit={}, haircut_bps={}, shares={} -> {}",
                rep.migrated_accounts,
                snap.snapshot_seq,
                rep.shortfall_d,
                rep.insurance_credit,
                rep.haircut_bps,
                rep.total_shares,
                out.display()
            );
        }
        Err(e) => {
            eprintln!("MIGRATION HALTED: {e:?}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Genesis {
        let key = |s: &[u8]| nd_zk::eddsa::SecretKey::from_seed(s).pubkey();
        setup::genesis(
            Profile::Prod,
            &GenesisKeys {
                frontend: key(b"f"),
                pool: key(b"p"),
                oracle: key(b"o"),
            },
            &Chain {
                owner_domain: [7; 32],
                pool_owner: [9; 20],
            },
        )
    }

    #[test]
    fn the_genesis_is_a_production_one_with_the_given_keys() {
        let rep = migrate_snapshot(&sample_snapshot(4_000_000, 10), ShortfallPolicy::Halt, base()).unwrap();
        let g = &rep.genesis;
        assert!(!g.params.dev_mode);
        assert_eq!(g.oracle_key, base().oracle_key);
        assert_eq!(g.pool_owner, [9; 20]);
        assert_eq!(g.pool_seed, 3_000_000, "the pool's migrated collateral");
        assert_eq!(g.markets.len(), setup::MARKETS.len());
        let mut dev = base();
        dev.params.dev_mode = true;
        assert!(matches!(
            migrate_snapshot(&sample_snapshot(4_000_000, 10), ShortfallPolicy::Halt, dev),
            Err(MigrateError::NotProduction(_))
        ));
        let mut keyless = base();
        keyless.oracle_key = [0; 32];
        assert!(matches!(
            migrate_snapshot(&sample_snapshot(4_000_000, 10), ShortfallPolicy::Halt, keyless),
            Err(MigrateError::NotProduction(_))
        ));
    }

    fn sample_snapshot(vault_total: u64, next_account: AccountId) -> LegacySnapshot {
        LegacySnapshot {
            snapshot_seq: 42_000,
            vault_total,
            funding_pots_total: 0,
            marks: BTreeMap::from([(1, 100)]),
            qptl: BTreeMap::from([(1, 1)]),
            next_account,
            protocol_shares: 1_000_000,
            accounts: vec![
                LegacyAccount {
                    id: POOL_ACCOUNT,
                    owner: None,
                    collateral: 3_000_000,
                    shares: 0,
                    pool_unlock: 0,
                    positions: vec![(1, -100, -10_000)],
                },
                LegacyAccount {
                    id: 1,
                    owner: Some([0x11; 20]),
                    collateral: 1_000_000,
                    shares: 500_000,
                    pool_unlock: 99_999,
                    positions: vec![(1, 100, 10_000)],
                },
            ],
        }
    }

    #[test]
    fn phantom_credit_shortfall_halts_unless_covered_or_haircut() {
        let snap = sample_snapshot(3_500_000, 10);
        assert_eq!(
            migrate_snapshot(&snap, ShortfallPolicy::Halt, base()).unwrap_err(),
            MigrateError::PhantomCreditShortfall { deficit: 500_000 }
        );
        let covered = migrate_snapshot(&snap, ShortfallPolicy::CoverWithInsuranceDeposit, base()).unwrap();
        assert_eq!(covered.insurance_credit, 500_000);
        assert_eq!(covered.migrated_tranches, vec![(1, 500_000, 99_999)]);
        assert_eq!(covered.total_shares, 1_500_000);

        let cut = migrate_snapshot(&snap, ShortfallPolicy::ProRataHaircut, base()).unwrap();
        assert_eq!(cut.haircut_bps, 1250);
    }

    #[test]
    fn surplus_credits_insurance_and_reserved_collision_aborts() {
        let snap = sample_snapshot(4_200_000, 10);
        let rep = migrate_snapshot(&snap, ShortfallPolicy::Halt, base()).unwrap();
        assert_eq!(rep.shortfall_d, -200_000);
        assert_eq!(rep.insurance_credit, 200_000);

        let bad_id = sample_snapshot(4_000_000, RESERVED_ACCOUNT_START);
        assert_eq!(
            migrate_snapshot(&bad_id, ShortfallPolicy::Halt, base()).unwrap_err(),
            MigrateError::ReservedRangeCollision {
                next_account: RESERVED_ACCOUNT_START
            }
        );
    }
}
