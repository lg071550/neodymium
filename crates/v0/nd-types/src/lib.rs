use borsh::{BorshDeserialize, BorshSerialize};

pub type AccountId = u64;
pub type MarketId = u32;
pub type OrderId = u64;
pub type Price = u64;
pub type Qty = u64;
pub type Timestamp = u64;
pub type Hash = [u8; 32];
pub type PubKey = [u8; 32];
pub type Sig = [u8; 64];

pub const MAX_ACTIONS_PER_TX: usize = 64;
pub const NO_TX: u32 = u32::MAX;
pub const NO_ACTION: u16 = u16::MAX;

pub mod domain {
    pub const USER_TX: &[u8] = b"neodymium/v1/user-tx";
    pub const RETAIL_ATTESTATION: &[u8] = b"neodymium/v1/retail-attestation";
    pub const SYSTEM_TX: &[u8] = b"neodymium/v1/system-tx";
    pub const BATCH_HEADER: &[u8] = b"neodymium/v1/batch-header";
    pub const STATE: &[u8] = b"neodymium/v1/state";
    pub const TX_LEAF: &[u8] = b"neodymium/v1/tx-leaf";
    pub const EVENT_LEAF: &[u8] = b"neodymium/v1/event-leaf";
    pub const MERKLE_NODE: &[u8] = b"neodymium/v1/merkle-node";
    pub const MERKLE_EMPTY: &[u8] = b"neodymium/v1/merkle-empty";
    pub const DEV_KEY_SEED: &[u8] = b"neodymium/v1/dev-key-seed";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, BorshSerialize, BorshDeserialize)]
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
pub enum OrderType {
    Limit,
    Rpi,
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
    pub order_type: OrderType,
    pub stp: StpMode,
    pub client_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MmpConfig {
    pub window_us: u64,
    pub qty_limit: Qty,
    pub fill_limit: u32,
    pub freeze_us: u64,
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
    Modify {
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
    ScheduleCancelAll {
        timeout_us: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    Protective,
    Maker,
    Taker,
}

pub const PHASES: [Phase; 3] = [Phase::Protective, Phase::Maker, Phase::Taker];

impl Action {
    pub fn phase(&self) -> Phase {
        match self {
            Action::Place(o) if o.tif == TimeInForce::PostOnly => Phase::Maker,
            Action::Place(_) => Phase::Taker,
            Action::Modify { .. } => Phase::Maker,
            Action::Cancel { .. }
            | Action::CancelByClientId { .. }
            | Action::CancelAll { .. }
            | Action::SetMmp { .. }
            | Action::ResetMmp { .. }
            | Action::ScheduleCancelAll { .. } => Phase::Protective,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MarketConfig {
    pub id: MarketId,
    pub symbol: String,
    pub maker_fee_bps: i32,
    pub taker_fee_bps: i32,
    pub rpi_min_improvement_ticks: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum SystemAction {
    RegisterAccount { account: AccountId, pubkey: PubKey },
    RegisterRetailGateway { pubkey: PubKey },
    Deposit { account: AccountId, amount: u64 },
    CreateMarket(MarketConfig),
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct UserTxBody {
    pub account: AccountId,
    pub nonce: u64,
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct RetailAttestation {
    pub gateway: PubKey,
    pub signature: Sig,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct UserTx {
    pub body: UserTxBody,
    pub signature: Sig,
    pub retail_attestation: Option<RetailAttestation>,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SystemTxBody {
    pub nonce: u64,
    pub action: SystemAction,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SystemTx {
    pub body: SystemTxBody,
    pub signature: Sig,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Tx {
    User(UserTx),
    System(SystemTx),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum RejectReason {
    BadSignature,
    StaleNonce,
    UnknownAccount,
    BadActionCount,
    BadRetailAttestation,
    UnknownMarket,
    UnknownOrder,
    NotOwner,
    ZeroQty,
    ZeroPrice,
    DuplicateClientId,
    RpiMustBePostOnly,
    PostOnlyWouldCross,
    MmpFrozen,
    InvalidMmpConfig,
    DuplicateAccount,
    DuplicateMarket,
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
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Event {
    TxRejected {
        reason: RejectReason,
    },
    ActionRejected {
        reason: RejectReason,
    },
    AccountRegistered {
        account: AccountId,
        pubkey: PubKey,
    },
    RetailGatewayRegistered {
        pubkey: PubKey,
    },
    Deposited {
        account: AccountId,
        amount: u64,
    },
    MarketCreated {
        market: MarketId,
    },
    OrderAccepted {
        order_id: OrderId,
        account: AccountId,
        market: MarketId,
        side: Side,
        price: Price,
        qty: Qty,
        tif: TimeInForce,
        order_type: OrderType,
        client_id: u64,
        retail: bool,
    },
    OrderRested {
        order_id: OrderId,
        remaining: Qty,
    },
    OrderModified {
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
        maker_fee: i128,
        taker_fee: i128,
        rpi: bool,
    },
    MmpConfigured {
        account: AccountId,
        market: MarketId,
        enabled: bool,
    },
    MmpTriggered {
        account: AccountId,
        market: MarketId,
        frozen_until: Timestamp,
    },
    MmpReset {
        account: AccountId,
        market: MarketId,
    },
    DeadManArmed {
        account: AccountId,
        deadline: Option<Timestamp>,
    },
    DeadManTriggered {
        account: AccountId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct EventRecord {
    pub tx_index: u32,
    pub action_index: u16,
    pub event: Event,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct BatchHeader {
    pub version: u16,
    pub height: u64,
    pub timestamp: Timestamp,
    pub prev_header_hash: Hash,
    pub prev_state_root: Hash,
    pub state_root: Hash,
    pub tx_root: Hash,
    pub event_root: Hash,
    pub tx_count: u32,
    pub event_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SignedBatchHeader {
    pub header: BatchHeader,
    pub operator_signature: Sig,
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct BatchRecord {
    pub header: SignedBatchHeader,
    pub txs: Vec<Tx>,
    pub events: Vec<EventRecord>,
}
