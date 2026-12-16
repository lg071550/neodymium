use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use nd_engine::records::{Genesis, MarginTier, MarketConfig, OffHours, Params, Session};
use nd_types::*;
use nd_zk::eddsa::SecretKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetClass {
    Crypto,
    Equity,
    Commodity,
}

impl AssetClass {
    pub fn name(self) -> &'static str {
        match self {
            AssetClass::Crypto => "crypto",
            AssetClass::Equity => "equity",
            AssetClass::Commodity => "commodity",
        }
    }

    pub fn session(self) -> Session {
        match self {
            AssetClass::Crypto => Session::Always,
            AssetClass::Equity => Session::UsEquity,
            AssetClass::Commodity => Session::Futures,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Listing {
    pub id: MarketId,
    pub symbol: &'static str,
    pub name: &'static str,
    pub class: AssetClass,
    pub tick_usd: f64,
    pub lot: f64,
    pub start: u64,
    pub binance: Option<&'static str>,
    pub hyperliquid: Option<&'static str>,
    pub lighter: Option<(u32, &'static str)>,
}

impl Listing {
    pub fn base(&self) -> &'static str {
        self.symbol.split('-').next().unwrap_or(self.symbol)
    }
}

pub const BTC: MarketId = 1;
pub const ETH: MarketId = 2;
pub const SOL: MarketId = 3;

#[allow(clippy::too_many_arguments)]
const fn l(
    id: MarketId,
    symbol: &'static str,
    name: &'static str,
    class: AssetClass,
    tick_usd: f64,
    lot: f64,
    start: u64,
    binance: Option<&'static str>,
    hyperliquid: Option<&'static str>,
    lighter: Option<(u32, &'static str)>,
) -> Listing {
    Listing {
        id,
        symbol,
        name,
        class,
        tick_usd,
        lot,
        start,
        binance,
        hyperliquid,
        lighter,
    }
}

use AssetClass::{Commodity, Crypto, Equity};

pub const MARKETS: &[Listing] = &[
    l(
        BTC,
        "BTC-PERP",
        "Bitcoin",
        Crypto,
        0.1,
        0.001,
        600_000,
        Some("BTCUSDT"),
        Some("BTC"),
        Some((1, "BTC")),
    ),
    l(
        ETH,
        "ETH-PERP",
        "Ether",
        Crypto,
        0.01,
        0.01,
        170_000,
        Some("ETHUSDT"),
        Some("ETH"),
        Some((0, "ETH")),
    ),
    l(
        SOL,
        "SOL-PERP",
        "Solana",
        Crypto,
        0.001,
        0.1,
        71_700,
        Some("SOLUSDT"),
        Some("SOL"),
        Some((2, "SOL")),
    ),
    l(
        4,
        "BNB-PERP",
        "BNB",
        Crypto,
        0.01,
        0.01,
        55_350,
        Some("BNBUSDT"),
        Some("BNB"),
        Some((25, "BNB")),
    ),
    l(
        5,
        "XRP-PERP",
        "XRP",
        Crypto,
        0.00001,
        10.0,
        95_265,
        Some("XRPUSDT"),
        Some("XRP"),
        Some((7, "XRP")),
    ),
    l(
        6,
        "DOGE-PERP",
        "Dogecoin",
        Crypto,
        0.000001,
        100.0,
        56_575,
        Some("DOGEUSDT"),
        Some("DOGE"),
        Some((3, "DOGE")),
    ),
    l(
        7,
        "AVAX-PERP",
        "Avalanche",
        Crypto,
        0.0001,
        1.0,
        67_885,
        Some("AVAXUSDT"),
        Some("AVAX"),
        Some((9, "AVAX")),
    ),
    l(
        8,
        "LINK-PERP",
        "Chainlink",
        Crypto,
        0.0001,
        1.0,
        91_115,
        Some("LINKUSDT"),
        Some("LINK"),
        Some((8, "LINK")),
    ),
    l(
        9,
        "SUI-PERP",
        "Sui",
        Crypto,
        0.00001,
        10.0,
        67_615,
        Some("SUIUSDT"),
        Some("SUI"),
        Some((16, "SUI")),
    ),
    l(
        10,
        "HYPE-PERP",
        "Hyperliquid",
        Crypto,
        0.001,
        0.1,
        64_200,
        Some("HYPEUSDT"),
        Some("HYPE"),
        Some((24, "HYPE")),
    ),
    l(
        11,
        "AAPL-PERP",
        "Apple",
        Equity,
        0.01,
        0.01,
        35_140,
        Some("AAPLUSDT"),
        Some("xyz:AAPL"),
        Some((113, "AAPL")),
    ),
    l(
        12,
        "NVDA-PERP",
        "NVIDIA",
        Equity,
        0.01,
        0.01,
        16_320,
        Some("NVDAUSDT"),
        Some("xyz:NVDA"),
        Some((110, "NVDA")),
    ),
    l(
        13,
        "TSLA-PERP",
        "Tesla",
        Equity,
        0.01,
        0.01,
        38_715,
        Some("TSLAUSDT"),
        Some("xyz:TSLA"),
        Some((112, "TSLA")),
    ),
    l(
        14,
        "MSFT-PERP",
        "Microsoft",
        Equity,
        0.01,
        0.01,
        49_615,
        Some("MSFTUSDT"),
        Some("xyz:MSFT"),
        Some((115, "MSFT")),
    ),
    l(
        15,
        "AMZN-PERP",
        "Amazon",
        Equity,
        0.01,
        0.01,
        25_738,
        Some("AMZNUSDT"),
        Some("xyz:AMZN"),
        Some((114, "AMZN")),
    ),
    l(
        16,
        "GOOGL-PERP",
        "Alphabet",
        Equity,
        0.01,
        0.01,
        28_560,
        Some("GOOGLUSDT"),
        Some("xyz:GOOGL"),
        Some((116, "GOOGL")),
    ),
    l(
        17,
        "META-PERP",
        "Meta Platforms",
        Equity,
        0.01,
        0.01,
        60_305,
        Some("METAUSDT"),
        Some("xyz:META"),
        Some((117, "META")),
    ),
    l(
        18,
        "COIN-PERP",
        "Coinbase",
        Equity,
        0.01,
        0.01,
        10_752,
        Some("COINUSDT"),
        Some("xyz:COIN"),
        Some((109, "COIN")),
    ),
    l(
        19,
        "SPY-PERP",
        "S&P 500 ETF",
        Equity,
        0.01,
        0.01,
        72_498,
        Some("SPYUSDT"),
        None,
        Some((128, "SPY")),
    ),
    l(
        20,
        "QQQ-PERP",
        "Nasdaq-100 ETF",
        Equity,
        0.01,
        0.01,
        65_268,
        Some("QQQUSDT"),
        None,
        Some((129, "QQQ")),
    ),
    l(
        21,
        "XAU-PERP",
        "Gold",
        Commodity,
        0.01,
        0.01,
        363_360,
        Some("XAUUSDT"),
        Some("xyz:GOLD"),
        Some((92, "XAU")),
    ),
    l(
        22,
        "XAG-PERP",
        "Silver",
        Commodity,
        0.001,
        0.1,
        42_415,
        Some("XAGUSDT"),
        Some("xyz:SILVER"),
        Some((93, "XAG")),
    ),
    l(
        23,
        "WTI-PERP",
        "WTI crude oil",
        Commodity,
        0.001,
        0.1,
        79_785,
        Some("CLUSDT"),
        Some("xyz:CL"),
        Some((145, "WTI")),
    ),
    l(
        24,
        "BRENT-PERP",
        "Brent crude oil",
        Commodity,
        0.001,
        0.1,
        86_335,
        Some("BZUSDT"),
        Some("xyz:BRENTOIL"),
        Some((159, "BRENTOIL")),
    ),
    l(
        25,
        "NATGAS-PERP",
        "Natural gas",
        Commodity,
        0.0001,
        1.0,
        35_475,
        Some("NATGASUSDT"),
        Some("xyz:NATGAS"),
        Some((158, "NATGAS")),
    ),
    l(
        26,
        "COPPER-PERP",
        "Copper",
        Commodity,
        0.0001,
        1.0,
        55_915,
        Some("COPPERUSDT"),
        Some("xyz:COPPER"),
        Some((136, "XCU")),
    ),
    l(
        27,
        "XPT-PERP",
        "Platinum",
        Commodity,
        0.01,
        0.01,
        129_762,
        Some("XPTUSDT"),
        Some("xyz:PLATINUM"),
        Some((147, "XPT")),
    ),
];

pub fn listing(market: MarketId) -> Option<&'static Listing> {
    MARKETS.iter().find(|l| l.id == market)
}

pub fn lot_size(market: MarketId) -> f64 {
    listing(market).map_or(1.0, |l| l.lot)
}

pub fn tick_usd(market: MarketId) -> f64 {
    listing(market).map_or(0.0, |l| l.tick_usd)
}

pub const DEV_BUILD: bool = cfg!(feature = "dev");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Dev,

    Prod,
}

impl Profile {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "dev" => Ok(Profile::Dev),
            "prod" => Ok(Profile::Prod),
            other => Err(format!("--profile {other}: use dev or prod")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Profile::Dev => "dev",
            Profile::Prod => "prod",
        }
    }

    pub fn of(genesis: &Genesis) -> Self {
        if genesis.params.dev_mode {
            Profile::Dev
        } else {
            Profile::Prod
        }
    }

    pub fn select(stored: Option<&Genesis>, requested: Option<Profile>) -> Result<Self, String> {
        let profile = match (stored, requested) {
            (None, None) => {
                return Err(
                    "no exchange here yet: choose --profile dev (local demo: dev mode, seeded pool, \
                            faucet) or --profile prod"
                        .into(),
                );
            }
            (None, Some(p)) => p,
            (Some(g), None) => Profile::of(g),
            (Some(g), Some(p)) if Profile::of(g) == p => p,
            (Some(g), Some(p)) => {
                return Err(format!(
                    "--profile {} does not match the existing genesis, which was created as {} (dev_mode {})",
                    p.name(),
                    Profile::of(g).name(),
                    g.params.dev_mode
                ));
            }
        };
        if profile == Profile::Dev && !DEV_BUILD {
            return Err("this build has no dev support (built without the `dev` feature)".into());
        }
        Ok(profile)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OracleMode {
    Live,

    Sim,

    External,

    None,
}

impl OracleMode {
    pub fn select(profile: Profile, requested: Option<&str>) -> Result<Self, String> {
        let mode = match requested {
            None => match profile {
                Profile::Dev => OracleMode::Live,
                Profile::Prod => OracleMode::External,
            },
            Some("live") => OracleMode::Live,
            Some("sim") => OracleMode::Sim,
            Some("external") => OracleMode::External,
            Some("none") => OracleMode::None,
            Some(other) => return Err(format!("--oracle {other}: use live, sim, external or none")),
        };
        if profile == Profile::Prod && mode.needs_key() {
            return Err(
                "--profile prod keeps the oracle key out of the node: use --oracle external and run nd-oracle".into(),
            );
        }
        Ok(mode)
    }

    pub fn name(self) -> &'static str {
        match self {
            OracleMode::Live => "live",
            OracleMode::Sim => "sim",
            OracleMode::External => "external",
            OracleMode::None => "none",
        }
    }

    pub fn needs_key(self) -> bool {
        matches!(self, OracleMode::Live | OracleMode::Sim)
    }
}

pub trait Signer: Send + Sync {
    fn pubkey(&self) -> PubKey;
    fn sign(&self, msg: nd_zk::F) -> Sig;
}

impl Signer for SecretKey {
    fn pubkey(&self) -> PubKey {
        SecretKey::pubkey(self)
    }

    fn sign(&self, msg: nd_zk::F) -> Sig {
        SecretKey::sign(self, msg).to_bytes()
    }
}

pub struct KeyStore {
    pub dir: PathBuf,
    pub generate: bool,
}

impl KeyStore {
    pub fn new(dir: impl Into<PathBuf>, generate: bool) -> Self {
        Self {
            dir: dir.into(),
            generate,
        }
    }

    pub fn dir_for(data: &Path, flag: Option<String>) -> PathBuf {
        flag.map(PathBuf::from).unwrap_or_else(|| data.join("keys"))
    }

    pub fn seed_path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.seed"))
    }

    pub fn pub_path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.pub"))
    }

    fn missing(&self, name: &str, what: &str) -> io::Error {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "key {name}: {what} not found in {} (keys are generated only when a dev exchange is \
                 created; an existing exchange needs the keys it was created with and production keys \
                 are provisioned: point --keys at the directory that holds them)",
                self.dir.display()
            ),
        )
    }

    pub fn seed(&self, name: &str) -> io::Result<Vec<u8>> {
        let path = self.seed_path(name);
        match fs::read_to_string(&path) {
            Ok(s) => {
                warn_if_shared(&path);
                return hex::decode(s.trim())
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display())));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        }
        if !self.generate {
            return Err(self.missing(name, &format!("{name}.seed")));
        }
        create_private_dir(&self.dir)?;
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| io::Error::other(format!("os rng: {e}")))?;
        write_private(&path, hex::encode(bytes).as_bytes())?;
        Ok(bytes.to_vec())
    }

    pub fn secret(&self, name: &str) -> io::Result<SecretKey> {
        Ok(SecretKey::from_seed(&self.seed(name)?))
    }

    pub fn operator(&self) -> io::Result<nd_crypto::Keypair> {
        Ok(nd_crypto::Keypair::from_seed(&self.seed("operator")?))
    }

    pub fn public(&self, name: &str) -> io::Result<PubKey> {
        let path = self.pub_path(name);
        match fs::read_to_string(&path) {
            Ok(s) => {
                return hex::decode(s.trim().trim_start_matches("0x"))
                    .ok()
                    .and_then(|b| PubKey::try_from(b).ok())
                    .filter(nd_engine::valid_key)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("{}: not a 32-byte hex public key", path.display()),
                        )
                    });
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        }
        if !self.generate && !self.seed_path(name).exists() {
            return Err(self.missing(name, &format!("{name}.pub or {name}.seed")));
        }
        Ok(self.secret(name)?.pubkey())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GenesisKeys {
    pub frontend: PubKey,
    pub pool: PubKey,
    pub oracle: PubKey,
}

impl GenesisKeys {
    pub fn load(keys: &KeyStore) -> io::Result<Self> {
        Ok(Self {
            frontend: keys.public("frontend")?,
            pool: keys.public("pool")?,
            oracle: keys.public("oracle")?,
        })
    }
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    if dir.exists() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(contents)?;
    f.sync_all()?;
    drop(f);
    restrict_to_owner(path);
    Ok(())
}

#[cfg(windows)]
fn restrict_to_owner(path: &Path) {
    let Ok(user) = std::env::var("USERNAME") else {
        return;
    };
    let who = match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{d}\\{user}"),
        _ => user,
    };
    let ok = std::process::Command::new("icacls")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &format!("{who}:F")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!(
            "warning: could not restrict {} to the current user (icacls)",
            path.display()
        );
    }
}

#[cfg(not(windows))]
fn restrict_to_owner(_: &Path) {}

#[cfg(unix)]
fn warn_if_shared(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(m) = fs::metadata(path)
        && m.permissions().mode() & 0o077 != 0
    {
        eprintln!(
            "warning: {} is readable by other users (mode {:o}); chmod 600 it",
            path.display(),
            m.permissions().mode() & 0o777
        );
    }
}

#[cfg(not(unix))]
fn warn_if_shared(_: &Path) {}

pub const DEV_CHAIN_ID: u64 = 31337;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chain {
    pub owner_domain: Hash,

    pub pool_owner: Address,
}

fn address(v: &serde_json::Value) -> Option<Address> {
    hex::decode(v.as_str()?.trim().trim_start_matches("0x"))
        .ok()?
        .try_into()
        .ok()
}

fn chain_id(v: &serde_json::Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        let s = v.as_str()?.trim();
        match s.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        }
    })
}

impl Chain {
    pub fn load(data: &Path, profile: Profile, pool_owner_flag: Option<&str>) -> Result<Self, String> {
        let path = data.join("l1.json");
        let v: serde_json::Value = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(_) if profile == Profile::Dev => serde_json::Value::Null,
            Err(e) => {
                return Err(format!(
                    "{}: {e} (prod needs the L1 deployment: run tools/l1/deploy.sh first)",
                    path.display()
                ));
            }
        };
        let flag = match pool_owner_flag {
            Some(s) => Some(
                address(&serde_json::Value::String(s.into()))
                    .ok_or_else(|| format!("--pool-owner {s}: not a 20-byte hex address"))?,
            ),
            None => None,
        };
        match profile {
            Profile::Dev => {
                let owner_domain = match address(&v["vault"]) {
                    Some(vault) => {
                        nd_engine::owner::domain_separator(chain_id(&v["chain_id"]).unwrap_or(DEV_CHAIN_ID), &vault)
                    }
                    None => [0; 32],
                };
                Ok(Self {
                    owner_domain,
                    pool_owner: flag.unwrap_or([0; 20]),
                })
            }
            Profile::Prod => {
                let vault = address(&v["vault"]).ok_or_else(|| format!("{}: no vault address", path.display()))?;
                let id = chain_id(&v["chain_id"]).ok_or_else(|| {
                    format!(
                        "{}: no chain_id; the EIP-712 domain of owner transactions must name the chain \
                         (prod does not fall back to {DEV_CHAIN_ID})",
                        path.display()
                    )
                })?;
                let pool_owner = flag
                    .or_else(|| address(&v["pool_owner"]))
                    .or_else(|| address(&v["governance"]))
                    .filter(|a| *a != [0; 20])
                    .ok_or_else(|| {
                        format!(
                            "no pool owner: pass --pool-owner 0x... or set pool_owner (or governance) in {}",
                            path.display()
                        )
                    })?;
                Ok(Self {
                    owner_domain: nd_engine::owner::domain_separator(id, &vault),
                    pool_owner,
                })
            }
        }
    }
}

const USD: u64 = 1_000_000;

const fn tier(max_usd: u64, im_bps: u32, mm_bps: u32) -> MarginTier {
    MarginTier {
        max_notional: if max_usd == u64::MAX { u64::MAX } else { max_usd * USD },
        im_bps,
        mm_bps,
    }
}

pub const MAX_LEVERAGE: u16 = 100;

pub fn margin_tiers(l: &Listing) -> Vec<MarginTier> {
    match (l.class, l.id) {
        (Crypto, BTC | ETH | SOL) => vec![
            tier(250_000, 100, 50),
            tier(1_000_000, 500, 250),
            tier(5_000_000, 1_000, 500),
            tier(u64::MAX, 2_000, 1_000),
        ],
        (Crypto, _) => vec![
            tier(100_000, 200, 100),
            tier(1_000_000, 500, 250),
            tier(5_000_000, 1_000, 500),
            tier(u64::MAX, 2_000, 1_000),
        ],
        (Equity, _) => vec![
            tier(250_000, 500, 250),
            tier(1_000_000, 1_000, 500),
            tier(u64::MAX, 2_000, 1_000),
        ],
        (Commodity, _) => vec![
            tier(250_000, 400, 200),
            tier(1_000_000, 1_000, 500),
            tier(u64::MAX, 2_000, 1_000),
        ],
    }
}

pub fn offhours(class: AssetClass) -> OffHours {
    match class {
        AssetClass::Crypto => OffHours::NONE,
        AssetClass::Equity => OffHours {
            im_pct: 200,
            price_band_bps: 200,
            index_band_bps: 1_000,
        },
        AssetClass::Commodity => OffHours {
            im_pct: 150,
            price_band_bps: 200,
            index_band_bps: 500,
        },
    }
}

pub fn market_config(l: &Listing) -> MarketConfig {
    MarketConfig {
        quote_per_tick_lot: 100,
        margin_tiers: margin_tiers(l),
        session: l.class.session(),
        offhours: offhours(l.class),
        ..MarketConfig::new(l.id, l.symbol)
    }
}

pub const DEV_POOL_SEED: u64 = 3_000_000_000_000;

pub fn genesis(profile: Profile, keys: &GenesisKeys, chain: &Chain) -> Genesis {
    let dev = profile == Profile::Dev;
    Genesis {
        params: Params {
            dev_mode: dev,
            require_mark: true,
            pool_inventory_cap_x: 25,

            pool_brake_loss: 600_000_000_000,
            closed_days: nd_engine::session::us_holidays_2026_2027(),
            owner_domain: chain.owner_domain,
            ..Params::default()
        },
        markets: MARKETS.iter().map(market_config).collect(),
        frontend_keys: vec![keys.frontend],
        pool_owner: chain.pool_owner,
        pool_key: keys.pool,
        pool_seed: if dev { DEV_POOL_SEED } else { 0 },
        oracle_key: keys.oracle,
        rules: nd_engine::records::RULES_CURRENT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let mut r = [0u8; 8];
            getrandom::fill(&mut r).unwrap();
            let p = std::env::temp_dir().join(format!("nd-setup-{tag}-{}", hex::encode(r)));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const VAULT: &str = "0x5FbDB2315678afecb367f032d93F642f64180aa3";
    const GOV: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";

    fn write_l1(dir: &Path, v: serde_json::Value) {
        fs::write(dir.join("l1.json"), v.to_string()).unwrap();
    }

    fn some_keys() -> GenesisKeys {
        GenesisKeys {
            frontend: SecretKey::from_seed(b"f").pubkey(),
            pool: SecretKey::from_seed(b"p").pubkey(),
            oracle: SecretKey::from_seed(b"o").pubkey(),
        }
    }

    #[test]
    fn prod_genesis_has_dev_mode_off_no_pool_seed_and_the_configured_pool_owner() {
        let d = TempDir::new("prod");
        write_l1(
            &d.0,
            serde_json::json!({ "vault": VAULT, "chain_id": 11155111, "governance": GOV }),
        );
        let chain = Chain::load(&d.0, Profile::Prod, None).unwrap();
        let g = genesis(Profile::Prod, &some_keys(), &chain);
        assert!(!g.params.dev_mode);
        assert_eq!(g.pool_seed, 0);
        assert_eq!(hex::encode(g.pool_owner), GOV.trim_start_matches("0x").to_lowercase());
        assert_eq!(g.rules, nd_engine::records::RULES_CURRENT);
        let vault: Address = hex::decode(&VAULT[2..]).unwrap().try_into().unwrap();
        assert_eq!(
            g.params.owner_domain,
            nd_engine::owner::domain_separator(11155111, &vault)
        );
        assert_eq!(Profile::of(&g), Profile::Prod);

        let flag = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";
        let chain = Chain::load(&d.0, Profile::Prod, Some(flag)).unwrap();
        assert_eq!(hex::encode(chain.pool_owner), flag[2..].to_lowercase());
    }

    #[test]
    fn dev_genesis_keeps_the_local_demo() {
        let d = TempDir::new("dev");
        let g = genesis(
            Profile::Dev,
            &some_keys(),
            &Chain::load(&d.0, Profile::Dev, None).unwrap(),
        );
        assert!(g.params.dev_mode);
        assert_eq!(g.pool_seed, DEV_POOL_SEED);
        assert_eq!(g.pool_owner, [0; 20]);
        assert_eq!(g.params.owner_domain, [0; 32], "no l1.json, no owner domain");
        assert_eq!(Profile::of(&g), Profile::Dev);
    }

    #[test]
    fn prod_refuses_an_l1_deployment_without_chain_id_and_dev_falls_back_to_anvil() {
        let d = TempDir::new("chainid");
        let err = Chain::load(&d.0, Profile::Prod, None).unwrap_err();
        assert!(err.contains("deploy.sh"), "{err}");
        write_l1(&d.0, serde_json::json!({ "vault": VAULT, "governance": GOV }));
        let err = Chain::load(&d.0, Profile::Prod, None).unwrap_err();
        assert!(err.contains("chain_id"), "{err}");
        let dev = Chain::load(&d.0, Profile::Dev, None).unwrap();
        let vault: Address = hex::decode(&VAULT[2..]).unwrap().try_into().unwrap();
        assert_eq!(
            dev.owner_domain,
            nd_engine::owner::domain_separator(DEV_CHAIN_ID, &vault)
        );

        write_l1(
            &d.0,
            serde_json::json!({ "vault": VAULT, "chain_id": "0x4268", "governance": GOV }),
        );
        let c = Chain::load(&d.0, Profile::Prod, None).unwrap();
        assert_eq!(c.owner_domain, nd_engine::owner::domain_separator(0x4268, &vault));

        write_l1(&d.0, serde_json::json!({ "vault": VAULT, "chain_id": 1 }));
        let err = Chain::load(&d.0, Profile::Prod, None).unwrap_err();
        assert!(err.contains("pool owner"), "{err}");
    }

    #[test]
    fn a_new_exchange_needs_an_explicit_profile_and_an_old_one_keeps_its_own() {
        assert!(Profile::select(None, None).is_err());
        assert_eq!(Profile::select(None, Some(Profile::Prod)), Ok(Profile::Prod));
        assert_eq!(Profile::select(None, Some(Profile::Dev)), Ok(Profile::Dev));
        let d = TempDir::new("select");
        let dev = genesis(
            Profile::Dev,
            &some_keys(),
            &Chain::load(&d.0, Profile::Dev, None).unwrap(),
        );
        assert_eq!(Profile::select(Some(&dev), None), Ok(Profile::Dev));
        assert_eq!(Profile::select(Some(&dev), Some(Profile::Dev)), Ok(Profile::Dev));
        assert!(Profile::select(Some(&dev), Some(Profile::Prod)).is_err());
        let mut prod = dev.clone();
        prod.params.dev_mode = false;
        assert_eq!(Profile::select(Some(&prod), None), Ok(Profile::Prod));
        assert!(Profile::select(Some(&prod), Some(Profile::Dev)).is_err());
    }

    #[test]
    fn prod_runs_the_oracle_out_of_process() {
        assert_eq!(OracleMode::select(Profile::Prod, None), Ok(OracleMode::External));
        assert!(OracleMode::select(Profile::Prod, Some("live")).is_err());
        assert!(OracleMode::select(Profile::Prod, Some("sim")).is_err());
        assert_eq!(
            OracleMode::select(Profile::Prod, Some("external")),
            Ok(OracleMode::External)
        );
        assert_eq!(OracleMode::select(Profile::Dev, None), Ok(OracleMode::Live));
        assert_eq!(OracleMode::select(Profile::Dev, Some("sim")), Ok(OracleMode::Sim));
        assert!(OracleMode::select(Profile::Dev, Some("bogus")).is_err());
    }

    #[test]
    fn prod_keys_are_provisioned_never_generated() {
        let d = TempDir::new("keys");
        let prod = KeyStore::new(d.0.join("keys"), false);
        let err = prod.operator().err().expect("refused");
        assert!(err.to_string().contains("operator.seed"), "{err}");
        assert!(prod.public("oracle").is_err());
        assert!(!d.0.join("keys").exists(), "nothing was created");

        fs::create_dir_all(d.0.join("keys")).unwrap();
        fs::write(prod.seed_path("operator"), hex::encode([7u8; 32])).unwrap();
        let oracle = SecretKey::from_seed(b"oracle elsewhere").pubkey();
        fs::write(prod.pub_path("oracle"), hex::encode(oracle)).unwrap();
        assert!(prod.operator().is_ok());
        assert_eq!(prod.public("oracle").unwrap(), oracle);
        assert!(prod.secret("oracle").is_err(), "the node never needs the oracle secret");
        fs::write(prod.pub_path("pool"), "not hex").unwrap();
        assert!(prod.public("pool").is_err());
    }

    #[test]
    fn dev_generates_keys_once_and_owner_only() {
        let d = TempDir::new("devkeys");
        let dev = KeyStore::new(d.0.join("keys"), true);
        let a = dev.public("frontend").unwrap();
        assert_eq!(dev.public("frontend").unwrap(), a, "generated once, then read");
        assert_eq!(dev.secret("frontend").unwrap().pubkey(), a);
        assert!(
            write_private(&dev.seed_path("frontend"), b"x").is_err(),
            "never overwrites"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dev.seed_path("frontend")).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "mode {mode:o}");
        }
    }

    #[test]
    fn every_listing_has_one_common_tick_lot_value_and_a_source() {
        let mut ids: Vec<MarketId> = MARKETS.iter().map(|l| l.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), MARKETS.len(), "unique ids");
        for l in MARKETS {
            let v = l.tick_usd * l.lot;
            assert!((v - 0.0001).abs() < 1e-12, "{}: tick x lot = {v}", l.symbol);
            assert!(
                l.binance.is_some() || l.hyperliquid.is_some() || l.lighter.is_some(),
                "{}",
                l.symbol
            );
            assert!(l.start > 1_000 && l.start < 1_000_000_000, "{}", l.symbol);
            let tiers = margin_tiers(l);
            assert!(
                tiers
                    .windows(2)
                    .all(|w| w[0].max_notional < w[1].max_notional && w[0].im_bps <= w[1].im_bps)
            );
            assert!(
                nd_engine::margin::max_leverage(&tiers) <= MAX_LEVERAGE,
                "{}: {}x",
                l.symbol,
                nd_engine::margin::max_leverage(&tiers)
            );
            assert!(tiers.iter().all(|t| t.mm_bps * 2 <= t.im_bps), "{}", l.symbol);
        }
    }

    #[test]
    fn the_settlement_model_accepts_the_local_exchange_genesis() {
        let d = TempDir::new("genesis");
        let k = GenesisKeys::load(&KeyStore::new(d.0.join("keys"), true)).expect("keys");
        let g = genesis(Profile::Dev, &k, &Chain::load(&d.0, Profile::Dev, None).unwrap());
        assert_eq!(g.markets.len(), 27);
        let (root, regs) = nd_settle::model::Settlement::genesis_commitment(&g);
        let (root2, _) = nd_settle::model::Settlement::genesis_commitment(&g);
        assert_eq!(root, root2, "deterministic");
        for m in 0..g.markets.len() {
            let mut fewer = g.clone();
            fewer.markets.remove(m);
            assert_ne!(
                nd_settle::model::Settlement::genesis_commitment(&fewer).0,
                root,
                "market {} is part of the genesis root",
                g.markets[m].id
            );
        }
        assert_ne!(regs, nd_zk::F::from(0u64));
    }
}
