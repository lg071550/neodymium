use borsh::{BorshDeserialize, BorshSerialize};

pub type AccountId = u32;
pub type MarketId = u16;
pub type OrderId = u64;
pub type Price = u64;
pub type Qty = u64;
pub type Tick = u64;
pub type Seq = u64;
pub type Hash = [u8; 32];
pub type PubKey = [u8; 32];
pub type Sig = [u8; 64];
pub type Address = [u8; 20];

pub const POOL_ACCOUNT: AccountId = 0;
pub const RESERVED_ACCOUNT_START: AccountId = 32_752;
pub const NLPV_CRYPTO_ACCOUNT: AccountId = 32_763;
pub const NLPV_TRADFI_ACCOUNT: AccountId = 32_764;
pub const NLPV_LIQUIDATOR_ACCOUNT: AccountId = 32_765;
pub const INSURANCE_ACCOUNT: AccountId = 32_766;

pub type VaultId = u32;
pub const NLPV_VAULT_ID: VaultId = 0;
pub const MAX_VAULT_TRANCHES: usize = 16;
pub const MAX_VAULT_QUEUE: usize = 4_096;
pub const V_SHARES: u64 = 1_000_000;
pub const V_ASSETS: u64 = 1_000_000;
pub const HWM_SCALE: u128 = 1_000_000_000;

pub fn is_reserved_account(a: AccountId) -> bool {
    a == POOL_ACCOUNT || a >= RESERVED_ACCOUNT_START
}

pub fn is_nlpv_account(a: AccountId) -> bool {
    matches!(
        a,
        POOL_ACCOUNT | NLPV_CRYPTO_ACCOUNT | NLPV_TRADFI_ACCOUNT | NLPV_LIQUIDATOR_ACCOUNT
    )
}

pub const MAX_ACTIONS_PER_TX: usize = 64;
pub const MAX_KEYS_PER_ACCOUNT: usize = 4;
pub const TX_INDEX: u16 = u16::MAX;
pub const SYSTEM_INDEX: u16 = u16::MAX - 1;

pub fn order_id(seq: Seq, action_index: u16) -> OrderId {
    seq * MAX_ACTIONS_PER_TX as u64 + action_index as u64
}

pub fn split_order_id(id: OrderId) -> (Seq, u16) {
    (id / MAX_ACTIONS_PER_TX as u64, (id % MAX_ACTIONS_PER_TX as u64) as u16)
}

pub mod domain {
    pub const TX: &[u8] = b"nd/v1/tx";
    pub const FRONTEND: &[u8] = b"nd/v1/frontend";
    pub const ENTRY: &[u8] = b"nd/v1/entry";
    pub const LOG: &[u8] = b"nd/v1/log";
    pub const CHECKPOINT: &[u8] = b"nd/v1/checkpoint";
    pub const BLOCK_HEADER: &[u8] = b"nd/v1/block-header";
    pub const EVENT_LEAF: &[u8] = b"nd/v1/event-leaf";
    pub const GENESIS: &[u8] = b"nd/v1/genesis";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, BorshSerialize, BorshDeserialize)]
pub enum Side {
    Bid,
    Ask,
}

impl Side {
    pub fn opposite(self) -> Side {
        match self {
            Side::Bid => Side::Ask,
            Side::Ask => Side::Bid,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum TimeInForce {
    Gtc,
    Ioc,
    Fok,
    PostOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum OrderKind {
    Limit,
    Rpi,
    Market,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum StpMode {
    CancelMaker,
    CancelTaker,
    CancelBoth,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct NewOrder {
    pub market: MarketId,
    pub side: Side,
    pub price: Price,
    pub qty: Qty,
    pub tif: TimeInForce,
    pub kind: OrderKind,
    pub stp: StpMode,
    pub client_id: u64,
    pub reduce_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MmpConfig {
    pub window_ms: u32,
    pub qty_limit: Qty,
    pub fill_limit: u32,
    pub freeze_ms: u32,
    pub notional_limit: u64,
    pub delta_limit: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct LadderSpec {
    pub market: MarketId,
    pub bid_top: Price,
    pub ask_top: Price,
    pub step: u64,
    pub levels: u16,
    pub size: Qty,
    pub rpi_bid: Price,
    pub rpi_ask: Price,
    pub rpi_size: Qty,
    pub slot: u8,
}

pub const MAX_LADDER_LEVELS: u16 = 64;
pub const MAX_LADDER_SLOTS: u8 = 3;

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum MarketSet {
    All,
    Only(Vec<MarketId>),
}

impl MarketSet {
    pub fn allows(&self, market: MarketId) -> bool {
        match self {
            MarketSet::All => true,
            MarketSet::Only(ms) => ms.contains(&market),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct VaultParams {
    pub name: [u8; 32],
    pub lockup_ms: u64,
    pub perf_fee_bps: u16,
    pub min_operator_share_bps: u16,
    pub max_tvl: u64,
    pub allowed_markets: MarketSet,
    pub max_leverage: u8,
    pub drawdown_brake_bps: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Action {
    Place(NewOrder),
    Cancel {
        market: MarketId,
        order_id: OrderId,
    },
    CancelByClientId {
        market: MarketId,
        client_id: u64,
    },
    CancelAll {
        market: Option<MarketId>,
    },
    Amend {
        market: MarketId,
        order_id: OrderId,
        price: Price,
        qty: Qty,
    },
    SetMmp {
        market: MarketId,
        config: Option<MmpConfig>,
    },
    ResetMmp {
        market: MarketId,
    },
    DeadMan {
        timeout_ms: Option<u32>,
    },
    SetLadder(LadderSpec),
    ClearLadder {
        market: MarketId,
    },
    PlaceTrigger {
        order: NewOrder,
        trigger_price: Price,
        above: bool,
    },
    CancelTrigger {
        market: MarketId,
        order_id: OrderId,
    },
    SetLeverage {
        market: MarketId,
        leverage: u16,
        isolated: bool,
    },
    PoolDeposit {
        amount: u64,
    },
    PoolRedeem {
        shares: u64,
    },
    VaultCreate {
        params: VaultParams,
    },
    VaultDeposit {
        vault: VaultId,
        amount: u64,
    },
    VaultRequestRedeem {
        vault: VaultId,
        shares: u64,
    },
    VaultCancelRedeem {
        vault: VaultId,
        request: u64,
    },
    VaultSetParams {
        vault: VaultId,
        max_tvl: Option<u64>,
        drawdown_brake_bps: Option<u16>,
    },
    VaultRebalance {
        vault: VaultId,
        from: AccountId,
        to: AccountId,
        amount: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum TxClass {
    Maker,
    Taker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum OrderClass {
    Standard,
    Retail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum ClassifyError {
    BadActionCount,
    Mixed,
    TakerMultiMarket,
}

impl Action {
    pub fn is_taker(&self) -> bool {
        matches!(self, Action::Place(o) if o.tif != TimeInForce::PostOnly)
    }
}

pub fn classify(actions: &[Action]) -> Result<TxClass, ClassifyError> {
    if actions.is_empty() || actions.len() > MAX_ACTIONS_PER_TX {
        return Err(ClassifyError::BadActionCount);
    }
    let takers = actions.iter().filter(|a| a.is_taker()).count();
    if takers == 0 {
        return Ok(TxClass::Maker);
    }
    if takers != actions.len() {
        return Err(ClassifyError::Mixed);
    }
    let first = match &actions[0] {
        Action::Place(o) => o.market,
        _ => unreachable!("all actions are taker places"),
    };
    if actions
        .iter()
        .any(|a| matches!(a, Action::Place(o) if o.market != first))
    {
        return Err(ClassifyError::TakerMultiMarket);
    }
    Ok(TxClass::Taker)
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct TxBody {
    pub account: AccountId,
    pub key_slot: u8,
    pub nonce: u64,
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct FrontendSig {
    pub key: PubKey,
    pub sig: Sig,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SignedTx {
    pub body: TxBody,
    pub sig: Sig,
    pub frontend: Option<FrontendSig>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum KeyScope {
    Trade,
    CancelOnly,

    Revoked,
}

impl KeyScope {
    pub fn allows(self, a: &Action) -> bool {
        match self {
            KeyScope::Trade => true,
            KeyScope::CancelOnly => matches!(
                a,
                Action::Cancel { .. }
                    | Action::CancelByClientId { .. }
                    | Action::CancelAll { .. }
                    | Action::DeadMan { .. }
                    | Action::SetMmp { .. }
                    | Action::ResetMmp { .. }
                    | Action::ClearLadder { .. }
                    | Action::CancelTrigger { .. }
            ),
            KeyScope::Revoked => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum DevAction {
    CreateAccount {
        owner: Address,
        key: PubKey,
    },
    AddKey {
        account: AccountId,
        key: PubKey,
        scope: KeyScope,
        expiry: Option<Tick>,
    },
    Credit {
        account: AccountId,
        amount: u64,
    },
    Withdraw {
        account: AccountId,
        amount: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct OraclePrice {
    pub market: MarketId,
    pub price: Price,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PriceBatch {
    pub timestamp_ms: u64,
    pub prices: Vec<OraclePrice>,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SignedPriceBatch {
    pub batch: PriceBatch,
    pub sig: Sig,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum EntryBody {
    Tick,
    Tx(SignedTx),
    Dev(DevAction),
    Oracle(SignedPriceBatch),
    Liquidate { account: AccountId },
    Inbox(InboxMsg),
    Owner(OwnerTx),
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum OwnerAction {
    RegisterKey {
        key: PubKey,
        scope: KeyScope,
        expiry: Option<Tick>,
    },
    Withdraw {
        amount: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct OwnerTx {
    pub account: AccountId,
    pub nonce: u64,
    pub action: OwnerAction,
    pub sig: [u8; 65],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
#[borsh(use_discriminant = true)]
#[repr(u8)]
pub enum InboxKind {
    Deposit = 1,
    ForcedWithdraw = 2,
    ForcedCancelAll = 3,
    ForcedClose = 4,
    Admin = 5,
    ForcedVaultRedeem = 6,

    RevokeKey = 7,
}

impl InboxKind {
    pub fn from_u8(k: u8) -> Option<Self> {
        Some(match k {
            1 => Self::Deposit,
            2 => Self::ForcedWithdraw,
            3 => Self::ForcedCancelAll,
            4 => Self::ForcedClose,
            5 => Self::Admin,
            6 => Self::ForcedVaultRedeem,
            7 => Self::RevokeKey,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct InboxMsg {
    pub index: u64,
    pub kind: InboxKind,
    pub owner: Address,
    pub sub: u8,
    pub key: PubKey,
    pub amount: u64,
    pub arg: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct IngestEntry {
    pub seq: Seq,
    pub tick: Tick,
    pub body: EntryBody,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum RejectReason {
    BadActionCount,
    MixedTransaction,
    TakerMultiMarket,
    UnknownAccount,
    UnknownKey,
    InvalidKey,
    KeyExpired,
    KeyScopeDenied,
    BadSignature,
    StaleNonce,
    BadFrontendSignature,
    DevDisabled,
    UnknownMarket,
    UnknownOrder,
    ZeroQty,
    ZeroPrice,
    OutOfRange,
    DuplicateClientId,
    TooManyOpenOrders,
    TooManyKeys,
    RpiMustBePostOnly,
    PostOnlyWouldCross,
    InvalidLadder,
    TooManyLadders,
    MmpFrozen,
    InvalidMmpConfig,
    BadOracleSignature,
    OracleTimestamp,
    BadOraclePrice,
    InsufficientMargin,
    MarketStale,
    InvalidMarketOrder,
    InvalidReduceOnly,
    ReduceOnlyWouldIncrease,
    InvalidTrigger,
    TooManyTriggers,
    OutsidePriceBand,
    NotLiquidatable,
    AlreadyLiquidating,
    Liquidating,
    PoolCap,
    PoolBrake,
    PoolQuoteBand,
    NothingWithdrawable,
    OpenInterestCap,
    PositionLimit,
    InvalidLeverage,
    MarginModeLocked,
    PoolLocked,
    PoolInsolvent,
    PoolIlliquid,
    InsufficientShares,
    RegisterKeyOnL1,
    ReservedAccount,
    UnknownVault,
    VaultFull,
    VaultUnwinding,
    VaultOperatorFloor,
    VaultMarketNotAllowed,
    VaultFeeTooHigh,
    VaultQueueFull,
    BadVaultParams,
    VaultOperatorForbidden,
    UnknownRedeemRequest,

    TooManyVaults,

    PublicVaultsDisabled,

    KeyRevoked,
}

impl From<ClassifyError> for RejectReason {
    fn from(e: ClassifyError) -> Self {
        match e {
            ClassifyError::BadActionCount => RejectReason::BadActionCount,
            ClassifyError::Mixed => RejectReason::MixedTransaction,
            ClassifyError::TakerMultiMarket => RejectReason::TakerMultiMarket,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum CancelReason {
    User,
    MassCancel,
    MmpTriggered,
    DeadMan,
    SelfTradePrevention,
    IocRemainder,
    FokUnfilled,
    PostOnlyWouldCross,
    FillLimit,
    Expired,
    Liquidation,

    MarginLimit,

    Evicted,

    MakerMargin,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Event {
    TxRejected {
        reason: RejectReason,
    },
    ActionRejected {
        reason: RejectReason,
    },
    TxAccepted {
        account: AccountId,
        class: TxClass,
        order_class: OrderClass,
    },
    TxParked {
        account: AccountId,
        order_class: OrderClass,
        effective_tick: Tick,
    },
    OrderRejected {
        order_id: OrderId,
        account: AccountId,
        reason: RejectReason,
    },
    AccountCreated {
        account: AccountId,
        owner: Address,
        key: PubKey,
    },
    KeyAdded {
        account: AccountId,
        slot: u8,
        key: PubKey,
        scope: KeyScope,
        expiry: Option<Tick>,
    },
    Credited {
        account: AccountId,
        amount: u64,
    },
    OrderAccepted {
        order_id: OrderId,
        account: AccountId,
        market: MarketId,
        side: Side,
        price: Price,
        qty: Qty,
        tif: TimeInForce,
        kind: OrderKind,
        client_id: u64,
        class: OrderClass,
    },
    OrderRested {
        order_id: OrderId,
        remaining: Qty,
    },
    OrderAmended {
        order_id: OrderId,
        price: Price,
        qty: Qty,
        kept_priority: bool,
    },
    OrderCancelled {
        order_id: OrderId,
        account: AccountId,
        market: MarketId,
        remaining: Qty,
        reason: CancelReason,
    },
    Fill {
        market: MarketId,
        maker_order: OrderId,
        taker_order: OrderId,
        maker_account: AccountId,
        taker_account: AccountId,
        taker_side: Side,
        price: Price,
        qty: Qty,
        rpi: bool,
    },
    LadderSet {
        account: AccountId,
        market: MarketId,
        ladder_id: OrderId,
        priority: u64,
        replaced: OrderId,
    },
    LadderCleared {
        account: AccountId,
        market: MarketId,
        ladder_id: OrderId,
        reason: CancelReason,
    },
    MmpConfigured {
        account: AccountId,
        market: MarketId,
        enabled: bool,
    },
    MmpTriggered {
        account: AccountId,
        market: MarketId,
        frozen_until: Tick,
    },
    MmpReset {
        account: AccountId,
        market: MarketId,
    },
    DeadManArmed {
        account: AccountId,
        deadline: Option<Tick>,
    },
    DeadManTriggered {
        account: AccountId,
    },
    OracleRejected {
        reason: RejectReason,
    },
    MarkUpdated {
        market: MarketId,
        index: Price,
        mark: Price,
    },
    FundingAccrued {
        market: MarketId,
        rate_ppm_hour: i32,
        index: i128,
    },
    FundingSettled {
        account: AccountId,
        market: MarketId,
        amount: i64,
    },
    TriggerPlaced {
        order_id: OrderId,
        account: AccountId,
        market: MarketId,
        trigger_price: Price,
        above: bool,
    },
    TriggerCancelled {
        order_id: OrderId,
        account: AccountId,
        market: MarketId,
    },
    TriggerFired {
        order_id: OrderId,
        account: AccountId,
        market: MarketId,
        mark: Price,
        effective_tick: Tick,
    },
    LiquidationRejected {
        account: AccountId,
        reason: RejectReason,
    },
    LiquidationStarted {
        account: AccountId,
        equity: i64,
        maintenance: i64,
    },
    LiquidationOrderParked {
        account: AccountId,
        order_id: OrderId,
        market: MarketId,
        side: Side,
        price: Price,
        qty: Qty,
        effective_tick: Tick,
    },
    PoolTakeover {
        account: AccountId,
        market: MarketId,
        size: i64,
        price: Price,
    },
    LiquidationEnded {
        account: AccountId,
        closed_notional: i64,
        penalty: i64,
        bad_debt: i64,
    },
    AutoDeleveraged {
        account: AccountId,
        counterparty: AccountId,
        market: MarketId,
        qty: Qty,
        price: Price,
    },
    Withdrawal {
        account: AccountId,
        owner: Address,
        amount: u64,
    },
    WithdrawalRejected {
        account: AccountId,
        reason: RejectReason,
    },
    InboxRejected {
        index: u64,
        expected: u64,
    },
    InboxApplied {
        index: u64,
        kind: InboxKind,
    },
    ParamChanged {
        param: u32,
        value: u64,
    },
    ParamRejected {
        param: u32,
        value: u64,
    },
    PoolDeposited {
        account: AccountId,
        amount: u64,
        shares: u64,
        nav: i64,
        total_shares: u64,
        unlock: Tick,
    },
    PoolRedeemed {
        account: AccountId,
        shares: u64,
        amount: u64,
        nav: i64,
        total_shares: u64,
    },
    VaultCreated {
        vault: VaultId,
        operator: AccountId,
        trading_account: AccountId,
        name: [u8; 32],
    },
    VaultDeposited {
        vault: VaultId,
        account: AccountId,
        amount: u64,
        shares: u64,
        nav: i64,
        total_shares: u64,
        tranche_unlock: Tick,
    },
    VaultRedeemRequested {
        vault: VaultId,
        account: AccountId,
        request: u64,
        shares: u64,
        eligible_tick: Tick,
    },
    VaultRedeemCancelled {
        vault: VaultId,
        account: AccountId,
        request: u64,
        shares: u64,
    },
    VaultRedeemSettled {
        vault: VaultId,
        account: AccountId,
        request: u64,
        shares: u64,
        amount: u64,
        nav: i64,
        partial: bool,
    },
    VaultFeeCrystallized {
        vault: VaultId,
        operator: AccountId,
        fee_shares: u64,
    },
    VaultUnwind {
        vault: VaultId,
        on: bool,
        u_bps: u32,
    },
    VaultRebalanced {
        vault: VaultId,
        from: AccountId,
        to: AccountId,
        amount: u64,
    },
    InsuranceDraw {
        account: AccountId,
        amount: u64,
    },
    InsuranceFunded {
        amount: u64,
        balance: i64,
    },
    LiquidationStage {
        account: AccountId,
        market: MarketId,
        stage: u8,
    },
    SessionChanged {
        market: MarketId,
        open: bool,
        anchor: Price,
    },

    DepositRefunded {
        owner: Address,
        amount: u64,
    },

    LossSocialized {
        account: AccountId,
        amount: i64,
    },

    KeyRevoked {
        account: AccountId,
        slot: u8,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct EventRecord {
    pub seq: Seq,
    pub index: u16,
    pub event: Event,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum AckStatus {
    Accepted,
    Parked { class: OrderClass, effective_tick: Tick },
    Rejected { reason: RejectReason },
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Ack {
    pub seq: Seq,
    pub tick: Tick,
    pub entry_hash: Hash,
    pub status: AckStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Receipt {
    pub seq: Seq,
    pub prev_log_hash: Hash,
    pub later: Vec<Hash>,
    pub checkpoint: SignedCheckpoint,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Checkpoint {
    pub last_seq: Seq,
    pub tick: Tick,
    pub log_hash: Hash,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SignedCheckpoint {
    pub checkpoint: Checkpoint,
    pub sig: Sig,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct BlockHeader {
    pub height: u64,
    pub first_seq: Seq,
    pub last_seq: Seq,
    pub last_tick: Tick,
    pub log_hash: Hash,
    pub prev_header: Hash,
    pub state_root: Hash,
    pub event_root: Hash,
    pub event_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SignedBlockHeader {
    pub header: BlockHeader,
    pub sig: Sig,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(market: MarketId, tif: TimeInForce) -> Action {
        Action::Place(NewOrder {
            market,
            side: Side::Bid,
            price: 1,
            qty: 1,
            tif,
            kind: OrderKind::Limit,
            stp: StpMode::CancelMaker,
            client_id: 0,
            reduce_only: false,
        })
    }

    #[test]
    fn classification() {
        use TimeInForce::*;
        assert_eq!(
            classify(&[place(1, PostOnly), Action::CancelAll { market: None }]),
            Ok(TxClass::Maker)
        );
        assert_eq!(classify(&[place(1, Ioc), place(1, Gtc)]), Ok(TxClass::Taker));
        assert_eq!(
            classify(&[place(1, Ioc), Action::CancelAll { market: None }]),
            Err(ClassifyError::Mixed)
        );
        assert_eq!(
            classify(&[place(1, Ioc), place(2, Ioc)]),
            Err(ClassifyError::TakerMultiMarket)
        );
        assert_eq!(classify(&[]), Err(ClassifyError::BadActionCount));
    }

    #[test]
    fn order_ids_are_unique_per_action() {
        assert_ne!(order_id(1, 63), order_id(2, 0));
        assert_eq!(order_id(2, 0), 128);
    }
}
