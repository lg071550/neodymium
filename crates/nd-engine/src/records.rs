use borsh::{BorshDeserialize, BorshSerialize};
use nd_types::*;

pub use crate::ladder::LadderState;
use crate::window::BucketWindow;

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MarketConfig {
    pub id: MarketId,
    pub symbol: String,
    pub quote_per_tick_lot: u64,
    pub min_qty: Qty,
    pub max_qty: Qty,
    pub max_price: Price,
    pub standard_delay_ms: u32,
    pub retail_delay_ms: u32,
    pub rpi_min_improvement_ticks: u64,
    pub mark_clamp_bps: u32,
    pub basis_window: u32,
    pub margin_tiers: Vec<MarginTier>,
    pub funding_period_hours: u32,
    pub funding_cap_ppm_hour: u32,
    pub price_band_bps: u32,
    pub max_open_interest: u64,
    pub max_position_notional: u64,
    pub session: Session,
    pub offhours: OffHours,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Session {
    Always,
    UsEquity,
    Futures,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct OffHours {
    pub im_pct: u32,
    pub price_band_bps: u32,
    pub index_band_bps: u32,
}

impl OffHours {
    pub const NONE: OffHours = OffHours {
        im_pct: 100,
        price_band_bps: 500,
        index_band_bps: 10_000,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MarginTier {
    pub max_notional: u64,
    pub im_bps: u32,
    pub mm_bps: u32,
}

pub fn default_margin_tiers() -> Vec<MarginTier> {
    vec![
        MarginTier {
            max_notional: 1_000_000_000_000,
            im_bps: 500,
            mm_bps: 250,
        },
        MarginTier {
            max_notional: 5_000_000_000_000,
            im_bps: 1_000,
            mm_bps: 500,
        },
        MarginTier {
            max_notional: u64::MAX,
            im_bps: 2_000,
            mm_bps: 1_000,
        },
    ]
}

impl MarketConfig {
    pub fn new(id: MarketId, symbol: &str) -> Self {
        Self {
            id,
            symbol: symbol.into(),
            quote_per_tick_lot: 1,
            min_qty: 1,
            max_qty: 1_000_000_000,
            max_price: 1_000_000_000,
            standard_delay_ms: 100,
            retail_delay_ms: 200,
            rpi_min_improvement_ticks: 1,
            mark_clamp_bps: 50,
            basis_window: 300,
            margin_tiers: default_margin_tiers(),
            funding_period_hours: 8,
            funding_cap_ppm_hour: 1_000,
            price_band_bps: 500,
            max_open_interest: 0,
            max_position_notional: 0,
            session: Session::Always,
            offhours: OffHours::NONE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Params {
    pub dev_mode: bool,
    pub max_open_orders: u16,
    pub max_fills_per_taker: u16,
    pub max_gap_ticks: u64,
    pub retail_limits: [u32; 4],
    pub max_ladders_per_market: u8,
    pub oracle_max_age_ms: u64,
    pub oracle_max_ahead_ms: u64,
    pub require_mark: bool,
    pub owner_domain: Hash,
    pub max_triggers_per_account: u16,
    pub max_triggers_per_market: u16,
    pub max_triggers_fired: u16,
    pub liquidation_penalty_bps: u32,
    pub pool_market_cap_x: u32,
    pub pool_inventory_cap_x: u32,
    pub pool_brake_loss: u64,
    pub pool_lockup_ms: u64,
    pub insurance_penalty_share_bps: u32,
    pub insurance_target_bps_of_oi: u32,
    pub liq_backstop_mm_num: u32,
    pub liq_backstop_mm_den: u32,
    pub redeem_epoch_ms: u64,
    pub liquidity_reserve_bps: u32,
    pub unwind_exit_bps: u32,
    pub unwind_min_cap_bps: u32,
    pub instant_exit_fee_bps: u32,
    pub redeem_min_shares: u64,
    pub v_shares: u64,
    pub v_assets: u64,
    pub max_tranches: u16,
    pub max_vault_perf_fee_bps: u16,
    pub min_operator_share_bps: u16,
    pub adl_max_ops: u16,
    pub closed_days: Vec<u32>,
}

pub const RETAIL_WINDOWS_MS: [u64; 4] = [1_000, 60_000, 3_600_000, 86_400_000];

impl Default for Params {
    fn default() -> Self {
        Self {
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
}

pub const RULES_V0: u32 = 0;

pub const RULES_V1: u32 = 1;

pub const RULES_V2: u32 = 2;

pub const RULES_V3: u32 = 3;

pub const RULES_V4: u32 = 4;

pub const RULES_V5: u32 = 5;
pub const RULES_CURRENT: u32 = RULES_V5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Genesis {
    pub params: Params,
    pub markets: Vec<MarketConfig>,
    pub frontend_keys: Vec<PubKey>,
    pub pool_owner: Address,
    pub pool_key: PubKey,
    pub pool_seed: u64,
    pub oracle_key: PubKey,

    pub rules: u32,
}

impl BorshSerialize for Genesis {
    fn serialize<W: std::io::Write>(&self, w: &mut W) -> std::io::Result<()> {
        self.params.serialize(w)?;
        self.markets.serialize(w)?;
        self.frontend_keys.serialize(w)?;
        self.pool_owner.serialize(w)?;
        self.pool_key.serialize(w)?;
        self.pool_seed.serialize(w)?;
        self.oracle_key.serialize(w)?;
        if self.rules != RULES_V0 {
            self.rules.serialize(w)?;
        }
        Ok(())
    }
}

impl BorshDeserialize for Genesis {
    fn deserialize_reader<R: std::io::Read>(r: &mut R) -> std::io::Result<Self> {
        let params = Params::deserialize_reader(r)?;
        let markets = Vec::<MarketConfig>::deserialize_reader(r)?;
        let frontend_keys = Vec::<PubKey>::deserialize_reader(r)?;
        let pool_owner = Address::deserialize_reader(r)?;
        let pool_key = PubKey::deserialize_reader(r)?;
        let pool_seed = u64::deserialize_reader(r)?;
        let oracle_key = PubKey::deserialize_reader(r)?;

        let mut first = [0u8; 1];
        let rules = if r.read(&mut first)? == 0 {
            RULES_V0
        } else {
            let mut rest = [0u8; 3];
            r.read_exact(&mut rest)?;
            u32::from_le_bytes([first[0], rest[0], rest[1], rest[2]])
        };
        Ok(Self {
            params,
            markets,
            frontend_keys,
            pool_owner,
            pool_key,
            pool_seed,
            oracle_key,
            rules,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Globals {
    pub params: Params,
    pub last_seq: Seq,
    pub last_tick: Tick,
    pub priority: u64,
    pub next_account: AccountId,
    pub next_vault: VaultId,
    pub frontend_keys: Vec<PubKey>,
    pub vault_total: i64,
    pub oracle_key: PubKey,
    pub oracle_ms: u64,
    pub markets: Vec<MarketId>,
    pub funding_tick: Tick,
    pub redeem_epoch_tick: Tick,
    pub inbox_count: u64,
    pub inbox_hash: Hash,
    pub owners: Vec<((Address, u8), AccountId)>,
    pub vault_accounts: Vec<(AccountId, VaultId)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct LockupTranche {
    pub shares: u64,
    pub unlock_at: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct RedeemRequest {
    pub id: u64,
    pub account: AccountId,
    pub shares: u64,
    pub requested_at: Tick,
    pub eligible_at: Tick,
    pub restored_unlock: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct VaultRecord {
    pub id: VaultId,
    pub operator: AccountId,
    pub strategy_accounts: Vec<AccountId>,
    pub params: VaultParams,
    pub total_shares: u64,
    pub protocol_shares: u64,
    pub pending_redeem_shares: u64,
    pub unwind: bool,
    pub unwind_u_bps: u32,
    pub unwind_new_deposits: i64,
    pub next_request_id: u64,
    pub queue: Vec<RedeemRequest>,
    pub peak_equity: i64,
    pub is_protocol: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct HolderRecord {
    pub vault: VaultId,
    pub account: AccountId,
    pub tranches: Vec<LockupTranche>,
    pub hwm_nav_per_share: u128,
    pub queued_shares: u64,
}

impl HolderRecord {
    pub fn new(vault: VaultId, account: AccountId) -> Self {
        Self {
            vault,
            account,
            tranches: Vec::new(),
            hwm_nav_per_share: 0,
            queued_shares: 0,
        }
    }

    pub fn total_shares(&self) -> u64 {
        self.tranches
            .iter()
            .map(|t| t.shares)
            .sum::<u64>()
            .saturating_add(self.queued_shares)
    }

    pub fn unlocked_shares(&self, now: Tick) -> u64 {
        self.tranches
            .iter()
            .filter(|t| now >= t.unlock_at)
            .map(|t| t.shares)
            .sum()
    }

    pub fn next_unlock(&self, now: Tick) -> Option<Tick> {
        self.tranches
            .iter()
            .filter(|t| now < t.unlock_at && t.shares > 0)
            .map(|t| t.unlock_at)
            .min()
    }

    pub fn max_unlock(&self, now: Tick) -> Tick {
        self.tranches
            .iter()
            .filter(|t| now < t.unlock_at && t.shares > 0)
            .map(|t| t.unlock_at)
            .max()
            .unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, BorshSerialize, BorshDeserialize)]
pub struct AdlKey {
    pub market: MarketId,
    pub is_long: bool,
    pub rank_price: u64,
    pub account: AccountId,
}

impl AdlKey {
    pub fn of(market: MarketId, account: AccountId, size: i64, entry_notional: i64) -> Self {
        let abs_size = size.unsigned_abs() as u128;
        if size > 0 {
            let cost = entry_notional.max(0) as u128;
            let key = cost.div_ceil(abs_size.max(1)).min(u64::MAX as u128) as u64;
            Self {
                market,
                is_long: true,
                rank_price: key,
                account,
            }
        } else {
            let proceeds = (-entry_notional as i128).max(0) as u128;
            let key = (proceeds / abs_size.max(1)).min(u64::MAX as u128) as u64;
            Self {
                market,
                is_long: false,
                rank_price: u64::MAX - key,
                account,
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct AdlEntry {
    pub size: i64,
    pub entry_notional: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Market {
    pub config: MarketConfig,
    pub ladders: Vec<LadderState>,
    pub index: Price,
    pub mark: Price,
    pub oracle_tick: Tick,
    pub basis_milli: i64,
    pub funding_index: i128,
    pub funding_pot: i64,
    pub triggers: Vec<TriggerState>,
    pub open_interest: u64,
    pub session_open: bool,
    pub anchor: Price,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct TriggerState {
    pub id: OrderId,
    pub account: AccountId,
    pub order: NewOrder,
    pub trigger_price: Price,
    pub above: bool,
    pub class: OrderClass,
}

impl Market {
    pub fn new(config: MarketConfig) -> Self {
        let session_open = config.session == Session::Always;
        Self {
            config,
            ladders: Vec::new(),
            index: 0,
            mark: 0,
            oracle_tick: 0,
            basis_milli: 0,
            funding_index: 0,
            funding_pot: 0,
            triggers: Vec::new(),
            open_interest: 0,
            session_open,
            anchor: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Position {
    pub market: MarketId,
    pub size: i64,
    pub entry_notional: i64,
    pub funding_snap: i128,
}

impl Position {
    pub fn new(market: MarketId, funding_index: i128) -> Self {
        Self {
            market,
            size: 0,
            entry_notional: 0,
            funding_snap: funding_index,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Ledger {
    pub owner: Address,
    pub collateral: i64,
    pub positions: Vec<Position>,
}

impl Ledger {
    pub fn new(owner: Address) -> Self {
        Self {
            owner,
            collateral: 0,
            positions: Vec::new(),
        }
    }

    pub fn position(&self, market: MarketId) -> i64 {
        self.positions.iter().find(|p| p.market == market).map_or(0, |p| p.size)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SessionKey {
    pub pubkey: PubKey,
    pub nonce: u64,
    pub scope: KeyScope,
    pub expiry: Option<Tick>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct OpenOrder {
    pub id: OrderId,
    pub client_id: u64,
    pub key: BookKey,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MmpState {
    pub market: MarketId,
    pub config: Option<MmpConfig>,
    pub window: BucketWindow,
    pub frozen_until: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Activity {
    pub keys: Vec<SessionKey>,
    pub open_orders: Vec<OpenOrder>,
    pub mmp: Vec<MmpState>,
    pub dead_man_deadline: Option<Tick>,
    pub dead_man_timeout: Option<u32>,
    pub owner_nonce: u64,
    pub mass_cancel_seq: Seq,
    pub retail_windows: [BucketWindow; 4],
    pub ladder_markets: Vec<MarketId>,
    pub liquidating: bool,
    pub margin_settings: Vec<MarketMargin>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MarketMargin {
    pub market: MarketId,
    pub leverage: u16,
    pub isolated: bool,
    pub margin: i64,
}

impl Activity {
    pub fn new(key: PubKey) -> Self {
        Self {
            keys: vec![SessionKey {
                pubkey: key,
                nonce: 0,
                scope: KeyScope::Trade,
                expiry: None,
            }],
            open_orders: Vec::new(),
            mmp: Vec::new(),
            dead_man_deadline: None,
            dead_man_timeout: None,
            owner_nonce: 0,
            mass_cancel_seq: 0,
            retail_windows: RETAIL_WINDOWS_MS.map(BucketWindow::new),
            ladder_markets: Vec::new(),
            liquidating: false,
            margin_settings: Vec::new(),
        }
    }

    pub fn margin_setting(&self, market: MarketId) -> Option<&MarketMargin> {
        self.margin_settings.iter().find(|m| m.market == market)
    }

    pub fn isolated(&self, market: MarketId) -> bool {
        self.margin_setting(market).is_some_and(|m| m.isolated)
    }

    pub fn mmp(&self, market: MarketId) -> Option<&MmpState> {
        self.mmp.iter().find(|m| m.market == market)
    }

    pub fn mmp_mut(&mut self, market: MarketId) -> Option<&mut MmpState> {
        self.mmp.iter_mut().find(|m| m.market == market)
    }

    pub fn find_order(&self, id: OrderId) -> Option<&OpenOrder> {
        self.open_orders.iter().find(|o| o.id == id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, BorshSerialize, BorshDeserialize)]
pub enum BookSide {
    LitBid,
    LitAsk,
    RpiBid,
    RpiAsk,
}

impl BookSide {
    pub fn of(side: Side, rpi: bool) -> Self {
        match (side, rpi) {
            (Side::Bid, false) => BookSide::LitBid,
            (Side::Ask, false) => BookSide::LitAsk,
            (Side::Bid, true) => BookSide::RpiBid,
            (Side::Ask, true) => BookSide::RpiAsk,
        }
    }

    pub fn side(self) -> Side {
        match self {
            BookSide::LitBid | BookSide::RpiBid => Side::Bid,
            BookSide::LitAsk | BookSide::RpiAsk => Side::Ask,
        }
    }

    pub fn is_rpi(self) -> bool {
        matches!(self, BookSide::RpiBid | BookSide::RpiAsk)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, BorshSerialize, BorshDeserialize)]
pub struct BookKey {
    pub market: MarketId,
    pub book: BookSide,
    pub price_key: u64,
    pub priority: u64,
}

impl BookKey {
    pub fn new(market: MarketId, book: BookSide, price: Price, priority: u64) -> Self {
        let price_key = match book.side() {
            Side::Ask => price,
            Side::Bid => u64::MAX - price,
        };
        Self {
            market,
            book,
            price_key,
            priority,
        }
    }

    pub fn price(&self) -> Price {
        match self.book.side() {
            Side::Ask => self.price_key,
            Side::Bid => u64::MAX - self.price_key,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct RestingOrder {
    pub id: OrderId,
    pub account: AccountId,
    pub remaining: Qty,
    pub client_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, BorshSerialize, BorshDeserialize)]
pub struct SchedKey {
    pub due: Tick,
    pub phase: u8,
    pub id: u64,
}

pub const PHASE_TIMER: u8 = 0;
pub const PHASE_PARKED: u8 = 1;
pub const PHASE_TRIGGERED: u8 = 2;

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct ParkedTaker {
    pub seq: Seq,
    pub account: AccountId,
    pub class: OrderClass,
    pub orders: Vec<(u16, NewOrder)>,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Scheduled {
    DeadMan {
        account: AccountId,
    },
    Parked(ParkedTaker),
    Liquidation {
        account: AccountId,
        id: OrderId,
        order: NewOrder,
        start: Vec<(MarketId, i64)>,
    },
}
