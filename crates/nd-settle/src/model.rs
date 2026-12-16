use std::collections::BTreeMap;

use nd_engine::records::Genesis;
use nd_types::*;
use nd_zk::eddsa::{PublicKey, Signature};
use nd_zk::smt::Smt;
use nd_zk::txhash;
use nd_zk::{F, poseidon};

use crate::*;

pub type PositionProof = (
    u64,
    i128,
    Vec<nd_zk::smt::Siblings>,
    MarketLeaf,
    Vec<nd_zk::smt::Siblings>,
);
pub type DesertProof = (AccountLeaf, Vec<nd_zk::smt::Siblings>, Vec<PositionProof>);

pub struct ExitView {
    tree: Smt,
    account: u64,
    preimages: BTreeMap<u64, Vec<F>>,
}
impl ExitView {
    pub fn new(s: &Settlement, account: u64) -> Self {
        let mut preimages = BTreeMap::new();
        let indices = (0..MAX_MARKETS)
            .flat_map(|m| [position_index(account, m), market_index(m)])
            .chain([account_index(account)]);
        for idx in indices {
            let fields = s.preimage(idx);
            if !fields.is_empty() {
                preimages.insert(idx, fields);
            }
        }
        Self {
            tree: s.tree.clone(),
            account,
            preimages,
        }
    }
    pub fn apply(&mut self, w: &SlotWitness) {
        for leaf in &w.leaves {
            if leaf.old != leaf.new {
                self.tree.update(leaf.index, leaf.new);
                if leaf.pre.is_empty() {
                    self.preimages.remove(&leaf.index);
                } else {
                    self.preimages.insert(leaf.index, leaf.pre.clone());
                }
            }
        }
    }
    pub fn root(&self) -> F {
        self.tree.root()
    }
    pub fn ladder_hash(&self, m: u64) -> Option<F> {
        self.preimages.get(&market_index(m))?.get(5).copied()
    }
    pub fn proof(&self) -> Option<DesertProof> {
        use ark_ff::PrimeField;
        fn number(x: F) -> Option<i128> {
            let v = (x + F::from(1u128 << 127)).into_bigint().0;
            if v[2] != 0 || v[3] != 0 {
                return None;
            }
            Some(((v[0] as u128 | ((v[1] as u128) << 64)) ^ (1u128 << 127)) as i128)
        }
        let idx = account_index(self.account);
        let a = self.preimages.get(&idx)?;
        let acc = AccountLeaf {
            collateral: number(a[0])?,
            owner: a[1],
            open: number(a[2])?.try_into().ok()?,
        };
        if self.tree.get(idx) != acc.hash() {
            return None;
        }
        let mut positions = vec![];
        for m in 0..MAX_MARKETS {
            let p = position_index(self.account, m);
            let Some(pos) = self.preimages.get(&p) else { continue };
            let size = number(pos[0])?;
            if self.tree.get(p) != position_hash(size) {
                return None;
            }
            let mkidx = market_index(m);
            let mk = self.preimages.get(&mkidx)?;
            let word = |i: usize| number(mk[i])?.try_into().ok();
            let market = MarketLeaf {
                qptl: word(0)?,
                clamp_bps: word(1)?,
                index: word(2)?,
                mark: word(3)?,
                mark_time: word(4)?,
            };
            positions.push((m, size, self.tree.path(p), market, self.tree.path(mkidx)));
        }
        if positions.len() != acc.open as usize {
            return None;
        }
        Some((acc, self.tree.path(idx), positions))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Noop,
    Credit,
    RegAccount,
    RegKey,
    Action,
    Remove,
    LadderClear,
    TakerBegin,
    FillBook,
    FillLadder,
    TakerEnd,
    InsertRem,
    Inbox,
    Debit,
    Transfer,
    PosMove,
    SysBegin,
    OraclePrice,
    OracleEnd,

    DebitCheck,
}
pub const KINDS: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effect {
    None,
    Post,
    AmendKeep,
    AmendMove,
    LadderSet,
    Park,
}
pub const EFFECTS: usize = 6;

pub const END_NORMAL: u64 = 0;
pub const END_STP: u64 = 1;
pub const END_FOK: u64 = 2;
pub const END_VOID: u64 = 3;
pub const END_FILL_LIMIT: u64 = 4;

pub const END_LIMITED: u64 = 5;
pub const FILL_LIMIT: u64 = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafW {
    pub index: u64,
    pub old: F,
    pub new: F,
    pub path: Vec<nd_zk::smt::Siblings>,

    pub pre: Vec<F>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Regs {
    pub counter: u64,
    pub tx_acc: u64,
    pub tx_h: F,
    pub tx_msg: F,
    pub tx_left: u64,
    pub rm_id: u64,
    pub rm_acc: u64,
    pub rm_book: u64,
    pub tk_active: u64,
    pub tk_id: u64,
    pub tk_acc: u64,
    pub tk_market: u64,
    pub tk_side: u64,
    pub tk_limit: u64,
    pub tk_rem: u64,
    pub tk_tif: u64,
    pub tk_retail: u64,
    pub tk_fills: u64,
    pub tk_dcoll: i128,
    pub tk_dpos: i128,
    pub pending_rest: u64,
    pub ops: F,
    pub minted: u64,
    pub tk_reduce: u64,
    pub or_active: u64,
    pub or_left: u64,
    pub or_h: F,
    pub or_ts: u64,
    pub oracle_x: F,
    pub oracle_y: F,

    pub tk_sys: u64,

    pub dc_acc: u64,
    pub dc_n: u64,
    pub dc_next: u64,
    pub dc_sum: i128,
    pub inbox: F,
    pub outbox: F,
}

pub const REG_FIELDS: usize = 35;

impl Regs {
    pub fn fields(&self) -> [F; REG_FIELDS] {
        [
            f(self.counter),
            f(self.tx_acc),
            self.tx_h,
            self.tx_msg,
            f(self.tx_left),
            f(self.rm_id),
            f(self.rm_acc),
            f(self.rm_book),
            f(self.tk_active),
            f(self.tk_id),
            f(self.tk_acc),
            f(self.tk_market),
            f(self.tk_side),
            f(self.tk_limit),
            f(self.tk_rem),
            f(self.tk_tif),
            f(self.tk_retail),
            f(self.tk_fills),
            fi(self.tk_dcoll),
            fi(self.tk_dpos),
            f(self.pending_rest),
            self.ops,
            f(self.minted),
            f(self.tk_reduce),
            f(self.or_active),
            f(self.or_left),
            self.or_h,
            f(self.or_ts),
            self.oracle_x,
            self.oracle_y,
            f(self.tk_sys),
            f(self.dc_acc),
            f(self.dc_n),
            f(self.dc_next),
            fi(self.dc_sum),
        ]
    }
    pub fn hash(&self) -> F {
        poseidon::hash(&self.fields())
    }
}

#[derive(Clone, Debug)]
pub struct SlotWitness {
    pub kind: Kind,
    pub effect: Effect,
    pub auth: bool,
    pub absorb2: bool,
    pub leaves: Vec<LeafW>,
    pub regs_before: Regs,
    pub regs_after: Regs,
    pub key_slot: u64,
    pub pk: PublicKey,
    pub nonce_old: u64,
    pub nonce_new: u64,
    pub n_actions: u64,
    pub msg: F,
    pub sig: Signature,
    pub action: [u64; 8],
    pub action2: [F; 8],
    pub account: u64,
    pub amount: u64,
    pub acc_old: AccountLeaf,
    pub oa: OrderLeaf,
    pub ob: OrderLeaf,
    pub oc: OrderLeaf,
    pub slot_a: u64,
    pub slot_b: u64,
    pub next_slot: u64,
    pub at_head: bool,
    pub has_next: bool,
    pub book: u64,
    pub qty: u64,
    pub order_id: u64,
    pub ladders: [Option<LadderLeaf>; LADDERS],
    pub lad_j: usize,
    pub lad_new: Option<LadderLeaf>,
    pub parked: ParkedLeaf,
    pub end_flag: u64,
    pub rest: bool,
    pub head: u64,
    pub retail: u64,
    pub market: u64,
    pub levels: u64,
    pub owner: F,
    pub msg_kind: u64,
    pub sub: u64,
    pub arg: u64,
    pub account2: u64,
    pub acc2_old: AccountLeaf,
    pub pos_old: i128,
    pub pos2_old: i128,
    pub mk: MarketLeaf,
    pub amount_s: i128,
    pub price: u64,
    pub key_hi: F,
    pub key_lo: F,
    pub create: bool,
    pub addkey: bool,

    pub revoke: bool,

    pub rekey: bool,
    pub refund: bool,
    pub two: bool,
    pub market2: u64,
    pub mk2: MarketLeaf,
    pub tbl2: F,
    pub exec_limit: u64,
    pub o_first: bool,
    pub o_apply: bool,
    pub o_n: u64,
    pub o_ts: u64,
    pub o_mark: u64,
    pub o_band: u64,
}

impl SlotWitness {
    fn new(kind: Kind, regs: Regs) -> Self {
        static PADDING: std::sync::OnceLock<(PublicKey, Signature)> = std::sync::OnceLock::new();
        let &(pk, sig) = PADDING.get_or_init(|| {
            let dummy = nd_zk::eddsa::SecretKey::from_seed(b"dummy");
            (dummy.public(), dummy.sign(F::from(0u64)))
        });
        Self {
            kind,
            effect: Effect::None,
            auth: false,
            absorb2: false,
            leaves: Vec::with_capacity(UPDATES),
            regs_before: regs,
            regs_after: regs,
            key_slot: 0,
            pk,
            nonce_old: 0,
            nonce_new: 0,
            n_actions: 0,
            msg: F::from(0u64),
            sig,
            action: [0; 8],
            action2: [F::from(0u64); 8],
            account: 0,
            amount: 0,
            acc_old: AccountLeaf::default(),
            oa: OrderLeaf::default(),
            ob: OrderLeaf::default(),
            oc: OrderLeaf::default(),
            slot_a: 0,
            slot_b: 0,
            next_slot: 0,
            at_head: false,
            has_next: false,
            book: 0,
            qty: 0,
            order_id: 0,
            ladders: [None; LADDERS],
            lad_j: 0,
            lad_new: None,
            parked: ParkedLeaf::default(),
            end_flag: 0,
            rest: false,
            head: 0,
            retail: 0,
            market: 0,
            levels: 0,
            owner: F::from(0u64),
            msg_kind: 0,
            sub: 0,
            arg: 0,
            account2: 0,
            acc2_old: AccountLeaf::default(),
            pos_old: 0,
            pos2_old: 0,
            mk: MarketLeaf::default(),
            amount_s: 0,
            price: 0,
            key_hi: F::from(0u64),
            key_lo: F::from(0u64),
            create: false,
            addkey: false,
            revoke: false,
            rekey: false,
            refund: false,
            two: false,
            market2: 0,
            mk2: MarketLeaf::default(),
            tbl2: F::from(0u64),
            exec_limit: 0,
            o_first: false,
            o_apply: false,
            o_n: 0,
            o_ts: 0,
            o_mark: 0,
            o_band: 0,
        }
    }
}

pub fn root_after(w: &SlotWitness) -> F {
    let l = w.leaves.last().expect("slots have leaf updates");
    nd_zk::smt::root_from_path(l.new, l.index, &l.path)
}

#[doc(hidden)]
#[derive(Clone, Debug)]
pub enum Forge {
    Transfer {
        to: u64,
        from: u64,
        amount: i128,
    },
    PosMove {
        from: u64,
        to: u64,
        market: u64,
        qty: i128,
        price: u64,
    },
    Credit {
        account: u64,
        amount: u64,
    },
    Debit {
        account: u64,
        amount: u64,
    },
    RegAccount {
        account: u64,
        owner: F,
    },
    RegKey {
        account: u64,
        slot: u64,
        key: PubKey,
    },
    Inbox {
        msg: InboxMsg,
        dep: InboxDeposit,
        pk: Option<PublicKey>,
    },
    Oracle {
        signed: SignedPriceBatch,
        marks: Vec<(u64, u64, u64)>,
        force: bool,
        close: bool,
    },

    SysTake {
        id: u64,
        account: u64,
        market: u64,
        side: u64,
        limit: u64,
        qty: u64,
    },

    Refund {
        msg: InboxMsg,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct InboxDeposit {
    pub account: u64,
    pub create: bool,
    pub key_slot: Option<u64>,
}

#[derive(Clone, Debug)]
struct OracleBatch {
    signed: SignedPriceBatch,
    marks: BTreeMap<u64, (u64, u64)>,
}

pub struct AccUpdate {
    pub acc_old: AccountLeaf,
    pub acc_new: F,
    pub pos_old: i128,
    pub pos_new: F,
}

#[derive(Default)]
struct LadderTable {
    entries: [Option<LadderLeaf>; LADDERS],
    hashes: [F; LADDERS],
    root: F,
}

impl LadderTable {
    fn replace(&mut self, entries: [Option<LadderLeaf>; LADDERS], stream: bool) {
        for ((prev, hash), next) in self.entries.iter_mut().zip(&mut self.hashes).zip(entries) {
            if *prev != next {
                *hash = next.map_or(f(0), |l| book_hash(stream, &l.fields()));
                *prev = next;
            }
        }
        self.root = if entries.iter().all(Option::is_none) {
            f(0)
        } else {
            book_hash(stream, &self.hashes)
        };
        debug_assert!(stream || self.root == ladder_table_hash(&entries));
    }
}

fn book_hash(stream: bool, fields: &[F]) -> F {
    if stream {
        crate::stream::digest(fields)
    } else {
        poseidon::hash(fields)
    }
}
pub struct Settlement {
    stream: bool,
    pub tree: Smt,
    pub regs: Regs,
    keys: BTreeMap<(u64, u64), (PublicKey, u64)>,

    revoked: BTreeMap<(u64, u64), u64>,
    accounts: BTreeMap<u64, AccountLeaf>,
    positions: BTreeMap<(u64, u64), i128>,
    markets: BTreeMap<u64, MarketLeaf>,
    oracle_pk: Option<PublicKey>,
    batches: Vec<OracleBatch>,
    mark_src: BTreeMap<u64, usize>,
    orders: BTreeMap<u64, OrderLeaf>,
    slot_of: BTreeMap<u64, u64>,
    free: Vec<u64>,
    next_free: u64,
    heads: BTreeMap<u64, u64>,
    ladders: BTreeMap<u64, LadderTable>,
    parked: BTreeMap<u64, ParkedLeaf>,
    pending: Vec<SlotWitness>,
    ins_funded: u64,
    ins_drawn: u64,

    #[doc(hidden)]
    pub force_ladder_entry: Option<usize>,

    #[doc(hidden)]
    pub skip_debit_checks: bool,

    #[doc(hidden)]
    pub debit_check_plan: Option<Vec<Vec<u64>>>,
}

fn model_reacts(e: &Event) -> bool {
    !matches!(
        e,
        Event::ActionRejected { .. }
            | Event::MmpConfigured { .. }
            | Event::MmpReset { .. }
            | Event::DeadManArmed { .. }
            | Event::TriggerPlaced { .. }
            | Event::TriggerCancelled { .. }
            | Event::ParamChanged { .. }
    )
}

fn side_code(s: Side) -> u64 {
    match s {
        Side::Bid => 0,
        Side::Ask => 1,
    }
}

fn tif_code(t: TimeInForce) -> u64 {
    match t {
        TimeInForce::Gtc => 0,
        TimeInForce::Ioc => 1,
        TimeInForce::Fok => 2,
        TimeInForce::PostOnly => 3,
    }
}

fn fields_u64(a: &Action) -> [u64; 8] {
    let fs = txhash::action_fields(a);
    let mut out = [0u64; 8];
    for (o, x) in out.iter_mut().zip(fs.iter()) {
        let limbs = ark_ff::PrimeField::into_bigint(*x).0;
        debug_assert!(limbs[1..].iter().all(|l| *l == 0));
        *o = limbs[0];
    }
    out
}

impl Settlement {
    pub fn genesis(g: &Genesis) -> Self {
        Self::with_scheme(g, false)
    }

    pub fn is_stream(&self) -> bool {
        self.stream
    }

    pub fn stream_genesis(g: &Genesis) -> Self {
        Self::with_scheme(g, true)
    }

    fn with_scheme(g: &Genesis, stream: bool) -> Self {
        let mut s = Self {
            stream,
            tree: if stream {
                crate::stream::tree()
            } else {
                Smt::new(LEVELS)
            },
            regs: Regs::default(),
            keys: BTreeMap::new(),
            revoked: BTreeMap::new(),
            accounts: BTreeMap::new(),
            positions: BTreeMap::new(),
            markets: BTreeMap::new(),
            oracle_pk: None,
            batches: Vec::new(),
            mark_src: BTreeMap::new(),
            orders: BTreeMap::new(),
            slot_of: BTreeMap::new(),
            free: Vec::new(),
            next_free: 1,
            heads: BTreeMap::new(),
            ladders: BTreeMap::new(),
            parked: BTreeMap::new(),
            pending: Vec::new(),
            ins_funded: 0,
            ins_drawn: 0,
            force_ladder_entry: None,
            skip_debit_checks: false,
            debit_check_plan: None,
        };
        assert!(g.params.max_ladders_per_market as usize <= LADDERS);
        for m in &g.markets {
            assert!(
                (m.id as u64) < MAX_MARKETS,
                "market ids are below {MAX_MARKETS} (the circuit's market bits)"
            );
            assert!(m.quote_per_tick_lot >= 1, "a market needs a quote_per_tick_lot");
            let leaf = MarketLeaf {
                qptl: m.quote_per_tick_lot,
                clamp_bps: m.mark_clamp_bps as u64,
                index: 0,
                mark: 0,
                mark_time: 0,
            };
            assert!(s.markets.insert(m.id as u64, leaf).is_none(), "duplicate market");
            let h = s.market_leaf_hash(m.id as u64);
            s.tree.update(market_index(m.id as u64), h);
        }
        s.oracle_pk = PublicKey::from_bytes(&g.oracle_key);
        if let Some(pk) = &s.oracle_pk {
            s.regs.oracle_x = pk.0.x;
            s.regs.oracle_y = pk.0.y;
        }
        s.reg_account(POT_ACCOUNT, F::from(0u64));
        s.reg_account(POOL_ACCOUNT as u64, address_field(&g.pool_owner));
        s.reg_key(POOL_ACCOUNT as u64, 0, &g.pool_key);
        for sub in [NLPV_CRYPTO_ACCOUNT, NLPV_TRADFI_ACCOUNT, NLPV_LIQUIDATOR_ACCOUNT] {
            s.reg_account(sub as u64, address_field(&g.pool_owner));
            s.reg_key(sub as u64, 0, &g.pool_key);
        }
        s.reg_account(INSURANCE_ACCOUNT as u64, address_field(&g.pool_owner));
        if g.pool_seed > 0 {
            s.credit(POOL_ACCOUNT as u64, g.pool_seed);
        }
        s.pending.clear();
        s
    }

    #[doc(hidden)]
    pub fn forge(&mut self, op: Forge) -> Vec<SlotWitness> {
        match op {
            Forge::Transfer { to, from, amount } => self.transfer(to, from, amount),
            Forge::PosMove {
                from,
                to,
                market,
                qty,
                price,
            } => self.pos_move(from, to, market, qty, price),
            Forge::Credit { account, amount } => self.credit(account, amount),
            Forge::Debit { account, amount } => self.debit(account, amount),
            Forge::RegAccount { account, owner } => self.reg_account(account, owner),
            Forge::RegKey { account, slot, key } => self.reg_key(account, slot, &key),
            Forge::Inbox { msg, dep, pk } => self.inbox_msg_with(&msg, Some(dep), pk),
            Forge::Refund { msg } => self.inbox_refund(&msg),
            Forge::SysTake {
                id,
                account,
                market,
                side,
                limit,
                qty,
            } => {
                self.sys_begin(id, account, market, side, limit, qty);
                let book = market * 4 + (1 - side);
                while self.regs.tk_rem > 0 {
                    let head = self.heads.get(&book).copied().unwrap_or(0);
                    let Some(o) = self.orders.get(&head).copied() else {
                        break;
                    };
                    let crosses = if side == 0 { o.price <= limit } else { o.price >= limit };
                    if !crosses {
                        break;
                    }
                    let q = o.remaining.min(self.regs.tk_rem);
                    self.fill_book(o.id, o.price, q, false);
                }
                self.taker_end(END_NORMAL, false);
            }
            Forge::Oracle {
                signed,
                marks,
                force,
                close,
            } => {
                let i = self.batches.len();
                let m: BTreeMap<u64, (u64, u64)> = marks.iter().map(|&(m, index, mark)| (m, (index, mark))).collect();
                for k in m.keys() {
                    self.mark_src.insert(*k, i);
                }
                self.batches.push(OracleBatch { signed, marks: m });
                self.commit_batch(i, force, close);
            }
        }
        std::mem::take(&mut self.pending)
    }

    #[doc(hidden)]
    pub fn account(&self, account: u64) -> Option<AccountLeaf> {
        self.accounts.get(&account).copied()
    }

    #[doc(hidden)]
    pub fn position(&self, account: u64, market: u64) -> i128 {
        self.positions.get(&(account, market)).copied().unwrap_or(0)
    }

    pub fn genesis_commitment(g: &Genesis) -> (F, F) {
        let s = Self::genesis(g);
        (s.root(), s.regs.hash())
    }

    pub fn root(&self) -> F {
        self.tree.root()
    }

    pub fn account_proof(&self, account: u64) -> Option<(AccountLeaf, Vec<nd_zk::smt::Siblings>)> {
        let leaf = *self.accounts.get(&account)?;
        Some((leaf, self.tree.path(account_index(account))))
    }

    pub fn desert_proof(&self, account: u64) -> Option<DesertProof> {
        let (acc, acc_path) = self.account_proof(account)?;
        let mut pos_proofs = Vec::new();
        for (&(a, m), &sz) in self.positions.range((account, 0)..=(account, u64::MAX)) {
            if a == account && sz != 0 {
                let p_path = self.tree.path(position_index(account, m));
                let mk = self.markets.get(&m).copied().unwrap_or_default();
                let m_path = self.tree.path(market_index(m));
                pos_proofs.push((m, sz, p_path, mk, m_path));
            }
        }
        Some((acc, acc_path, pos_proofs))
    }

    pub fn noop(&mut self) -> SlotWitness {
        let mut w = SlotWitness::new(Kind::Noop, self.regs);
        self.touch(&mut w, &[]);
        self.finish(w);
        self.pending.pop().expect("just pushed")
    }

    fn preimage(&self, idx: u64) -> Vec<F> {
        if idx >> (DEPTH - 2) == 3 {
            let account = (idx >> MARKET_BITS) & ((1 << ACCOUNT_BITS) - 1);
            let size = self.position(account, idx & (MAX_MARKETS - 1));
            return if size == 0 { Vec::new() } else { vec![fi(size)] };
        }
        let local = idx & LOCAL_MASK;
        match idx >> NS_SHIFT {
            NS_ACCOUNT => self.accounts.get(&local).map_or_else(Vec::new, |a| a.fields().to_vec()),
            NS_MARKET => self
                .markets
                .get(&local)
                .map_or_else(Vec::new, |m| m.fields(self.ladder_root(local)).to_vec()),
            _ => Vec::new(),
        }
    }

    fn touch(&mut self, w: &mut SlotWitness, updates: &[(u64, Option<F>)]) {
        for (idx, new) in updates {
            let old = self.tree.get(*idx);
            let path = self.tree.path(*idx);
            let changed = new.is_some_and(|n| n != old);
            let new = new.unwrap_or(old);
            if changed {
                self.tree.update(*idx, new);
            }
            let pre = if changed { self.preimage(*idx) } else { Vec::new() };
            debug_assert!(
                pre.is_empty() || book_hash(self.stream && *idx >> NS_SHIFT == NS_MARKET, &pre) == new,
                "leaf {idx:#x} preimage"
            );
            w.leaves.push(LeafW {
                index: *idx,
                old,
                new,
                path,
                pre,
            });
        }
        if w.leaves.len() < UPDATES {
            let old = self.tree.get(0);
            w.leaves.resize(
                UPDATES,
                LeafW {
                    index: 0,
                    old,
                    new: old,
                    path: self.tree.path(0),
                    pre: Vec::new(),
                },
            );
        }
        debug_assert_eq!(
            w.leaves[UPDATES - 1].old,
            w.leaves[UPDATES - 1].new,
            "last leaf slot is read-only"
        );
    }

    fn finish(&mut self, mut w: SlotWitness) {
        assert_eq!(w.leaves.len(), UPDATES, "{:?} used too many leaves", w.kind);
        if !matches!(w.kind, Kind::Noop | Kind::Action | Kind::DebitCheck) {
            let r = &mut self.regs;
            (r.dc_acc, r.dc_n, r.dc_next, r.dc_sum) = (0, 0, 0, 0);
        }
        let code = (w.kind as u64) * 8 + w.effect as u64;
        self.regs.ops = poseidon::hash(&[self.regs.ops, f(code), self.tree.root()]);
        w.regs_after = self.regs;
        self.pending.push(w);
    }

    fn order_slot(&mut self) -> u64 {
        if let Some(s) = self.free.pop() {
            return s;
        }
        let s = self.next_free;
        self.next_free += 1;
        assert!(s <= LOCAL_MASK, "order slots exhausted");
        s
    }

    fn list(&self, book: u64) -> Vec<(u64, OrderLeaf)> {
        let mut out = Vec::new();
        let mut cur = self.heads.get(&book).copied().unwrap_or(0);
        while cur != 0 {
            let o = self.orders[&cur];
            out.push((cur, o));
            cur = o.next;
        }
        out
    }

    fn ladder_root(&self, market: u64) -> F {
        self.ladders.get(&market).map_or(f(0), |t| t.root)
    }

    fn market_leaf_hash(&self, market: u64) -> F {
        book_hash(self.stream, &self.markets[&market].fields(self.ladder_root(market)))
    }

    fn qptl_of(&self, market: u64) -> i128 {
        self.markets[&market].qptl as i128
    }

    fn ladder_table(&self, market: u64) -> [Option<LadderLeaf>; LADDERS] {
        self.ladders.get(&market).map_or([None; LADDERS], |t| t.entries)
    }

    fn reg_account(&mut self, account: u64, owner: F) {
        let mut w = SlotWitness::new(Kind::RegAccount, self.regs);
        w.account = account;
        w.owner = owner;
        let leaf = AccountLeaf {
            owner,
            ..AccountLeaf::default()
        };
        self.accounts.insert(account, leaf);
        self.touch(&mut w, &[(account_index(account), Some(leaf.hash()))]);
        self.finish(w);
    }

    fn reg_key(&mut self, account: u64, slot: u64, key: &PubKey) {
        let Some(pk) = PublicKey::from_bytes(key) else { return };
        let mut w = SlotWitness::new(Kind::RegKey, self.regs);
        w.account = account;
        w.key_slot = slot;
        w.pk = pk;
        self.keys.insert((account, slot), (pk, 0));
        self.touch(&mut w, &[(key_index(account, slot), Some(key_leaf(pk.0.x, pk.0.y, 0)))]);
        self.finish(w);
    }

    fn credit(&mut self, account: u64, amount: u64) {
        let mut w = SlotWitness::new(Kind::Credit, self.regs);
        w.account = account;
        w.amount = amount;
        let a = self.accounts.get_mut(&account).expect("credited account exists");
        w.acc_old = *a;
        a.collateral += amount as i128;
        let new = a.hash();
        self.regs.minted += amount;
        self.touch(&mut w, &[(account_index(account), Some(new))]);
        self.finish(w);
    }

    fn inbox_msg(&mut self, m: &InboxMsg, dep: Option<InboxDeposit>) {
        self.inbox_msg_with(m, dep, None)
    }

    fn inbox_msg_with(&mut self, m: &InboxMsg, dep: Option<InboxDeposit>, forged: Option<PublicKey>) {
        let mut w = SlotWitness::new(Kind::Inbox, self.regs);
        w.msg_kind = m.kind as u64;
        w.owner = address_field(&m.owner);
        w.sub = m.sub as u64;
        w.amount = m.amount;
        w.arg = m.arg as u64;
        (w.key_hi, w.key_lo) = key_limbs(&m.key);
        self.regs.inbox = poseidon::hash(&[
            self.regs.inbox,
            f(w.msg_kind),
            w.owner,
            f(w.sub),
            f(w.amount),
            f(w.arg),
            w.key_hi,
            w.key_lo,
        ]);
        let mut ups = Vec::new();
        if m.kind == InboxKind::Deposit {
            let dep = dep.expect("a deposit credits an account");
            let account = dep.account;
            w.account = account;
            if dep.create {
                assert!(!self.accounts.contains_key(&account), "a created account is new");
                self.accounts.insert(
                    account,
                    AccountLeaf {
                        owner: w.owner,
                        ..AccountLeaf::default()
                    },
                );
                w.create = true;
            }
            let a = self.accounts.get_mut(&account).expect("deposit account exists");
            assert_eq!(a.owner, w.owner, "a deposit credits an account of its depositor");
            w.acc_old = *a;
            a.collateral += m.amount as i128;
            ups.push((account_index(account), Some(a.hash())));
            if let Some(slot) = dep.key_slot
                && let Some(pk) = forged.or_else(|| PublicKey::from_bytes(&m.key))
            {
                w.addkey = true;
                w.key_slot = slot;
                w.pk = pk;

                let nonce = match self.revoked.remove(&(account, slot)) {
                    Some(n) => {
                        w.rekey = true;
                        w.nonce_old = n;
                        n
                    }
                    None => 0,
                };
                w.nonce_new = nonce;
                self.keys.insert((account, slot), (pk, nonce));
                ups.push((key_index(account, slot), Some(key_leaf(pk.0.x, pk.0.y, nonce))));
            }
        }
        self.touch(&mut w, &ups);
        self.finish(w);
    }

    fn inbox_revoke(&mut self, m: &InboxMsg, target: Option<(u64, u64)>) {
        let Some((account, slot)) = target else {
            return self.inbox_msg(m, None);
        };
        let mut w = SlotWitness::new(Kind::Inbox, self.regs);
        w.msg_kind = m.kind as u64;
        w.owner = address_field(&m.owner);
        w.sub = m.sub as u64;
        w.amount = m.amount;
        w.arg = m.arg as u64;
        (w.key_hi, w.key_lo) = key_limbs(&m.key);
        self.regs.inbox = poseidon::hash(&[
            self.regs.inbox,
            f(w.msg_kind),
            w.owner,
            f(w.sub),
            f(w.amount),
            f(w.arg),
            w.key_hi,
            w.key_lo,
        ]);
        let (pk, nonce) = self.keys.remove(&(account, slot)).expect("a revoked key was live");
        let a = *self.accounts.get(&account).expect("a revoked key's account exists");
        assert_eq!(a.owner, w.owner, "only the account's owner revokes its keys");
        w.revoke = true;
        w.account = account;
        w.acc_old = a;
        w.key_slot = slot;
        w.pk = pk;
        w.nonce_old = nonce;
        self.revoked.insert((account, slot), nonce);
        let ups = [
            (account_index(account), None),
            (
                key_index(account, slot),
                Some(key_leaf(F::from(0u64), F::from(0u64), nonce)),
            ),
        ];
        self.touch(&mut w, &ups);
        self.finish(w);
    }

    fn inbox_refund(&mut self, m: &InboxMsg) {
        let mut w = SlotWitness::new(Kind::Inbox, self.regs);
        w.msg_kind = m.kind as u64;
        w.owner = address_field(&m.owner);
        w.sub = m.sub as u64;
        w.amount = m.amount;
        w.arg = m.arg as u64;
        (w.key_hi, w.key_lo) = key_limbs(&m.key);
        w.refund = true;
        self.regs.inbox = poseidon::hash(&[
            self.regs.inbox,
            f(w.msg_kind),
            w.owner,
            f(w.sub),
            f(w.amount),
            f(w.arg),
            w.key_hi,
            w.key_lo,
        ]);
        if m.amount > 0 {
            self.regs.outbox = poseidon::hash(&[self.regs.outbox, w.owner, f(m.amount)]);
        }
        self.touch(&mut w, &[]);
        self.finish(w);
    }

    fn debit_check(&mut self, account: u64, markets: &[u64]) {
        let mut w = SlotWitness::new(Kind::DebitCheck, self.regs);
        let m1 = markets[0];
        w.account = account;
        w.market = m1;
        w.book = m1 * 4;
        w.pos_old = self.position(account, m1);
        w.mk = self.markets[&m1];
        w.ladders = self.ladder_table(m1);
        let mut ups = vec![(0, None), (position_index(account, m1), None), (market_index(m1), None)];
        let value = |s: &Self, m: u64| s.position(account, m) * s.markets[&m].mark as i128 * s.qptl_of(m);
        let mut add = value(self, m1);
        if let Some(&m2) = markets.get(1) {
            w.two = true;
            w.market2 = m2;
            w.pos2_old = self.position(account, m2);
            w.mk2 = self.markets[&m2];
            w.tbl2 = self.ladder_root(m2);
            ups.push((position_index(account, m2), None));
            ups.push((market_index(m2), None));
            add += value(self, m2);
        }
        let r = &mut self.regs;
        let cont = r.dc_acc == account && r.dc_n != 0;
        let (n, sum) = if cont { (r.dc_n, r.dc_sum) } else { (0, 0) };
        r.dc_acc = account;
        r.dc_n = n + markets.len() as u64;
        r.dc_next = markets[markets.len() - 1] + 1;
        r.dc_sum = sum + add;
        self.touch(&mut w, &ups);
        self.finish(w);
    }

    fn debit(&mut self, account: u64, amount: u64) {
        let open: Vec<u64> = self
            .positions
            .range((account, 0)..=(account, u64::MAX))
            .filter(|(_, sz)| **sz != 0)
            .map(|((_, m), _)| *m)
            .collect();
        if !self.skip_debit_checks {
            for m in &open {
                if self.mark_src.contains_key(m) {
                    self.ensure_marks(*m);
                }
            }
            let plan = self
                .debit_check_plan
                .take()
                .unwrap_or_else(|| open.chunks(2).map(|c| c.to_vec()).collect());
            for markets in plan {
                self.debit_check(account, &markets);
            }
        }
        let mut w = SlotWitness::new(Kind::Debit, self.regs);
        w.account = account;
        w.amount = amount;
        let a = self.accounts.get_mut(&account).expect("debited account exists");
        w.acc_old = *a;
        a.collateral -= amount as i128;
        self.regs.outbox = poseidon::hash(&[self.regs.outbox, a.owner, f(amount)]);
        let new = a.hash();
        self.touch(&mut w, &[(account_index(account), Some(new))]);
        self.finish(w);
    }

    fn transfer(&mut self, to: u64, from: u64, x: i128) {
        if x == 0 {
            return;
        }
        let mut w = SlotWitness::new(Kind::Transfer, self.regs);
        w.account = to;
        w.account2 = from;
        w.amount_s = x;
        let a = self.accounts.get_mut(&to).expect("account exists");
        w.acc_old = *a;
        a.collateral += x;
        let na = a.hash();
        let b = self.accounts.get_mut(&from).expect("account exists");
        w.acc2_old = *b;
        b.collateral -= x;
        let nb = b.hash();
        self.touch(
            &mut w,
            &[(account_index(to), Some(na)), (account_index(from), Some(nb))],
        );
        self.finish(w);
    }

    fn pos_move(&mut self, from: u64, to: u64, market: u64, q: i128, price: u64) {
        if q == 0 {
            return;
        }
        self.ensure_marks(market);
        let mut w = SlotWitness::new(Kind::PosMove, self.regs);
        w.account = from;
        w.account2 = to;
        w.amount_s = q;
        w.price = price;
        w.market = market;
        w.book = market * 4;
        let cash = q * price as i128 * self.qptl_of(market);
        let ua = self.update_account(from, market, cash, -q);
        let ub = self.update_account(to, market, -cash, q);
        w.acc_old = ua.acc_old;
        w.pos_old = ua.pos_old;
        w.acc2_old = ub.acc_old;
        w.tbl2 = self.ladder_root(market);
        w.pos2_old = ub.pos_old;
        w.mk = self.markets[&market];
        let ups = [
            (account_index(from), Some(ua.acc_new)),
            (account_index(to), Some(ub.acc_new)),
            (position_index(from, market), Some(ua.pos_new)),
            (position_index(to, market), Some(ub.pos_new)),
            (market_index(market), None),
        ];
        self.touch(&mut w, &ups);
        self.finish(w);
    }

    fn assert_mark(&mut self, market: u64, price: u64) {
        self.ensure_marks(market);
        assert_eq!(
            self.markets[&market].mark, price,
            "market {market}: the proven mark is not the engine's mark (a market in an off-hours session is not modelled)"
        );
    }

    fn money_event(&mut self, ev: &Event) -> bool {
        let pool = POOL_ACCOUNT as u64;
        let ins = INSURANCE_ACCOUNT as u64;
        let liq = NLPV_LIQUIDATOR_ACCOUNT as u64;
        match *ev {
            Event::Withdrawal { account, amount, .. } => self.debit(account as u64, amount),
            Event::FundingSettled { account, amount, .. } => self.transfer(account as u64, POT_ACCOUNT, amount as i128),
            Event::VaultDeposited {
                vault: 0,
                account,
                amount,
                ..
            } => self.transfer(pool, account as u64, amount as i128),
            Event::VaultRedeemSettled {
                vault: 0,
                account,
                amount,
                ..
            } => self.transfer(account as u64, pool, amount as i128),
            Event::VaultRebalanced { from, to, amount, .. } => self.transfer(to as u64, from as u64, amount as i128),
            Event::InsuranceFunded { amount, .. } => {
                self.ins_funded = self.ins_funded.saturating_add(amount);
                return false;
            }
            Event::InsuranceDraw { account, amount } => {
                self.ins_drawn = self.ins_drawn.saturating_add(amount);
                self.transfer(account as u64, ins, amount as i128);
            }

            Event::LossSocialized { account, amount } => self.transfer(pool, account as u64, amount as i128),
            Event::LiquidationEnded {
                account,
                penalty,
                bad_debt,
                ..
            } => {
                let ins_p = self.ins_funded.min(penalty.max(0) as u64);
                self.ins_funded = 0;
                if ins_p > 0 {
                    self.transfer(ins, account as u64, ins_p as i128);
                }
                let pool_p = penalty - ins_p as i64;
                if pool_p > 0 {
                    self.transfer(pool, account as u64, pool_p as i128);
                }
                let ins_d = self.ins_drawn.min(bad_debt.max(0) as u64);
                self.ins_drawn = 0;
                let pool_d = bad_debt - ins_d as i64;
                if pool_d > 0 {
                    self.transfer(account as u64, pool, pool_d as i128);
                }
            }
            Event::PoolTakeover {
                account,
                market,
                size,
                price,
            } => {
                self.assert_mark(market as u64, price);
                self.pos_move(account as u64, liq, market as u64, size as i128, price)
            }
            Event::AutoDeleveraged {
                account,
                counterparty,
                market,
                qty,
                price,
            } => {
                let held = self.position(account as u64, market as u64);
                let q = if held > 0 { qty as i128 } else { -(qty as i128) };

                self.ensure_marks(market as u64);
                self.pos_move(account as u64, counterparty as u64, market as u64, q, price);
            }
            _ => return false,
        }
        true
    }

    fn sys_begin(&mut self, id: u64, account: u64, market: u64, side: u64, price: u64, qty: u64) {
        if self.mark_src.contains_key(&market) {
            self.ensure_marks(market);
        }
        let mut w = SlotWitness::new(Kind::SysBegin, self.regs);
        w.order_id = id;
        w.account = account;
        w.book = market * 4 + side;
        w.market = market;
        w.price = price;
        w.qty = qty;
        let r = &mut self.regs;
        r.tk_active = 1;
        r.tk_id = id;
        r.tk_acc = account;
        r.tk_market = market;
        r.tk_side = side;
        r.tk_limit = price;
        r.tk_rem = qty;
        r.tk_tif = 1;
        r.tk_retail = 0;
        r.tk_fills = 0;
        r.tk_dcoll = 0;
        r.tk_dpos = 0;
        r.tk_reduce = 1;
        r.tk_sys = 1;
        self.touch(&mut w, &[]);
        self.finish(w);
    }

    pub fn update_account(&mut self, account: u64, market: u64, dcoll: i128, dpos: i128) -> AccUpdate {
        let pos_old = self.position(account, market);
        let pos_new = pos_old + dpos;
        let a = self.accounts.get_mut(&account).expect("account exists");
        let acc_old = *a;
        a.collateral += dcoll;
        a.open = a.open + (pos_new != 0) as u64 - (pos_old != 0) as u64;
        let acc_new = a.hash();
        if pos_new == 0 {
            self.positions.remove(&(account, market));
        } else {
            self.positions.insert((account, market), pos_new);
        }
        AccUpdate {
            acc_old,
            acc_new,
            pos_old,
            pos_new: position_hash(pos_new),
        }
    }

    fn record_oracle(&mut self, b: &SignedPriceBatch, events: &[EventRecord]) {
        let marks: BTreeMap<u64, (u64, u64)> = events
            .iter()
            .filter_map(|e| match e.event {
                Event::MarkUpdated { market, index, mark } => Some((market as u64, (index, mark))),
                _ => None,
            })
            .collect();
        if marks.is_empty() {
            return;
        }
        let i = self.batches.len();
        for m in marks.keys() {
            self.mark_src.insert(*m, i);
        }
        self.batches.push(OracleBatch {
            signed: b.clone(),
            marks,
        });
    }

    fn ensure_marks(&mut self, market: u64) {
        let Some(&i) = self.mark_src.get(&market) else {
            panic!("market {market} has no oracle price")
        };
        if self.markets[&market].mark_time < self.batches[i].signed.batch.timestamp_ms {
            self.commit_batch(i, false, true);
        }
    }

    fn commit_batch(&mut self, i: usize, force: bool, close: bool) {
        let OracleBatch { signed, marks } = self.batches[i].clone();
        let ts = signed.batch.timestamp_ms;
        let n = signed.batch.prices.len() as u64;
        for (j, p) in signed.batch.prices.iter().enumerate() {
            let m = p.market as u64;
            let old = self.markets[&m];
            let (index, mark) = marks[&m];
            let apply = force || (ts > old.mark_time && index == p.price);
            let mut w = SlotWitness::new(Kind::OraclePrice, self.regs);
            w.market = m;
            w.book = m * 4;
            w.price = p.price;
            w.mk = old;
            w.ladders = self.ladder_table(m);
            w.o_first = j == 0;
            w.o_apply = apply;
            w.o_n = n;
            w.o_ts = ts;
            w.o_mark = if apply { mark } else { old.mark };
            w.o_band = (p.price as u128 * old.clamp_bps as u128 / 10_000) as u64;
            let r = &mut self.regs;
            if j == 0 {
                r.or_h = poseidon::hash(&[F::from(txhash::ORACLE_TAG), f(ts), f(n)]);
                r.or_left = n;
            }
            r.or_h = poseidon::hash(&[r.or_h, f(m), f(p.price)]);
            r.or_left -= 1;
            r.or_active = 1;
            r.or_ts = ts;
            if apply {
                self.markets.insert(
                    m,
                    MarketLeaf {
                        index: p.price,
                        mark,
                        mark_time: ts,
                        ..old
                    },
                );
            }
            let leaf = self.market_leaf_hash(m);
            self.touch(&mut w, &[(market_index(m), Some(leaf))]);
            self.finish(w);
        }
        if !close {
            return;
        }
        let mut w = SlotWitness::new(Kind::OracleEnd, self.regs);
        w.pk = self.oracle_pk.expect("an accepted oracle batch has a valid oracle key");
        w.msg = txhash::price_batch_hash(&signed.batch);
        w.sig = Signature::from_bytes(&signed.sig).expect("an accepted oracle batch has a valid signature");
        let r = &mut self.regs;
        r.or_active = 0;
        r.or_h = F::from(0u64);
        r.or_ts = 0;
        self.touch(&mut w, &[]);
        self.finish(w);
    }

    fn insert(&mut self, w: &mut SlotWitness, mut o: OrderLeaf) -> Vec<(u64, Option<F>)> {
        let ask = o.book & 1 == 1;
        let r = rank(ask, o.price, o.priority);
        let list = self.list(o.book);
        let pos = list
            .iter()
            .position(|(_, x)| rank(ask, x.price, x.priority) > r)
            .unwrap_or(list.len());
        let slot = self.order_slot();
        let next = list.get(pos).map(|(s, _)| *s).unwrap_or(0);
        o.next = next;
        w.slot_a = slot;
        w.next_slot = next;
        w.has_next = next != 0;
        w.oa = o;
        w.book = o.book;
        let mut ups = vec![(order_index(slot), Some(book_hash(self.stream, &o.fields())))];
        if pos == 0 {
            w.at_head = true;
            w.head = next;
            self.heads.insert(o.book, slot);
            ups.push((head_index(o.book), Some(f(slot))));
        } else {
            let (ps, mut p) = list[pos - 1];
            w.slot_b = ps;
            w.ob = p;
            p.next = slot;
            self.orders.insert(ps, p);
            ups.push((order_index(ps), Some(book_hash(self.stream, &p.fields()))));
        }
        if next != 0 {
            w.oc = self.orders[&next];
            ups.push((order_index(next), None));
        }
        self.orders.insert(slot, o);
        self.slot_of.insert(o.id, slot);
        ups
    }

    fn remove(&mut self, id: u64) {
        let mut w = SlotWitness::new(Kind::Remove, self.regs);
        let slot = self.slot_of.remove(&id).expect("removed order is resting");
        let o = self.orders.remove(&slot).expect("slot holds the order");
        w.slot_a = slot;
        w.oa = o;
        w.book = o.book;
        let list = self.list_with(o.book, slot, o);
        let pos = list.iter().position(|(s, _)| *s == slot).expect("order is in its list");
        let mut ups = vec![(order_index(slot), Some(F::from(0u64)))];
        if pos == 0 {
            w.at_head = true;
            self.heads.insert(o.book, o.next);
            ups.push((head_index(o.book), Some(f(o.next))));
        } else {
            let (ps, mut p) = list[pos - 1];
            w.slot_b = ps;
            w.ob = p;
            p.next = o.next;
            self.orders.insert(ps, p);
            ups.push((order_index(ps), Some(book_hash(self.stream, &p.fields()))));
        }
        self.free.push(slot);
        self.regs.rm_id = o.id;
        self.regs.rm_acc = o.account;
        self.regs.rm_book = o.book;
        self.touch(&mut w, &ups);
        self.finish(w);
    }

    fn list_with(&self, book: u64, slot: u64, o: OrderLeaf) -> Vec<(u64, OrderLeaf)> {
        let mut out = Vec::new();
        let mut cur = self.heads.get(&book).copied().unwrap_or(0);
        while cur != 0 {
            let x = if cur == slot { o } else { self.orders[&cur] };
            out.push((cur, x));
            cur = x.next;
        }
        out
    }

    pub fn ingest(&mut self, entry: &IngestEntry, events: &[EventRecord]) -> Vec<SlotWitness> {
        match &entry.body {
            EntryBody::Dev(_) | EntryBody::Inbox(_) | EntryBody::Owner(_) => {
                let split = events
                    .iter()
                    .position(|e| e.index != SYSTEM_INDEX)
                    .unwrap_or(events.len());
                self.system(entry, &events[..split]);
                let inbox = match &entry.body {
                    EntryBody::Inbox(m) => Some(m),
                    _ => None,
                };
                let deposit = inbox.filter(|m| m.kind == InboxKind::Deposit);
                let revoked = events[split..].iter().find_map(|e| match e.event {
                    Event::KeyRevoked { account, slot } => Some((account as u64, slot as u64)),
                    _ => None,
                });
                let mut dep = InboxDeposit::default();
                for e in &events[split..] {
                    match e.event {
                        Event::AccountCreated { account, .. } if deposit.is_some() => {
                            dep.create = true;
                            dep.key_slot = Some(0);
                            dep.account = account as u64;
                        }
                        Event::KeyAdded { slot, .. } if deposit.is_some() => dep.key_slot = Some(slot as u64),
                        Event::AccountCreated { account, owner, key } => {
                            self.reg_account(account as u64, address_field(&owner));
                            self.reg_key(account as u64, 0, &key);
                        }
                        Event::KeyAdded { account, slot, key, .. } => self.reg_key(account as u64, slot as u64, &key),
                        Event::Credited { account, .. } if deposit.is_some() => {
                            dep.account = account as u64;
                            self.inbox_msg(deposit.expect("deposit"), Some(dep))
                        }
                        Event::Credited { account, amount } => self.credit(account as u64, amount),
                        Event::DepositRefunded { .. } if deposit.is_some() => {
                            self.inbox_refund(deposit.expect("deposit"))
                        }
                        Event::InboxApplied {
                            kind: InboxKind::RevokeKey,
                            ..
                        } => self.inbox_revoke(inbox.expect("inbox entry"), revoked),
                        Event::KeyRevoked { .. } => {}
                        Event::InboxApplied { kind, .. } if kind != InboxKind::Deposit => {
                            self.inbox_msg(inbox.expect("inbox entry"), None)
                        }
                        ref other => self.system_event(other),
                    }
                }
            }
            EntryBody::Oracle(b) => {
                self.system(entry, events);
                self.record_oracle(b, events);
            }
            EntryBody::Tick | EntryBody::Liquidate { .. } => self.system(entry, events),
            EntryBody::Tx(tx) => {
                let split = events
                    .iter()
                    .position(|e| e.index != SYSTEM_INDEX)
                    .unwrap_or(events.len());
                self.system(entry, &events[..split]);
                self.transaction(entry, tx, &events[split..]);
            }
        }
        std::mem::take(&mut self.pending)
    }

    fn system(&mut self, _entry: &IngestEntry, events: &[EventRecord]) {
        for e in events {
            self.system_event(&e.event);
        }
    }

    fn system_event(&mut self, ev: &Event) {
        if self.money_event(ev) {
            return;
        }
        match *ev {
            Event::OrderAccepted {
                order_id, price, qty, ..
            } if self.parked.contains_key(&order_id) => self.taker_begin(order_id, price, qty),
            Event::OrderAccepted {
                order_id,
                account,
                market,
                side,
                price,
                qty,
                ..
            } => self.sys_begin(order_id, account as u64, market as u64, side_code(side), price, qty),
            Event::OrderRejected { order_id, .. } if self.parked.contains_key(&order_id) => {
                let p = self.parked[&order_id];
                self.taker_begin(order_id, p.price, p.qty);
                self.taker_end(END_VOID, false);
            }
            Event::OrderCancelled {
                order_id,
                reason: CancelReason::Expired,
                ..
            } if self.parked.contains_key(&order_id) => {
                let p = self.parked[&order_id];
                self.taker_begin(order_id, p.price, p.qty);
                self.taker_end(END_VOID, false);
            }
            Event::Fill {
                maker_order,
                price,
                qty,
                rpi,
                taker_order,
                ..
            } if self.regs.tk_active == 1 && taker_order == self.regs.tk_id => {
                if self.slot_of.contains_key(&maker_order) {
                    self.fill_book(maker_order, price, qty, rpi);
                } else {
                    self.fill_ladder(maker_order, price, qty, rpi);
                }
                if self.regs.tk_rem == 0 {
                    self.taker_end(END_NORMAL, false);
                }
            }
            Event::OrderCancelled { order_id, reason, .. }
                if self.regs.tk_active == 1 && order_id == self.regs.tk_id =>
            {
                let flag = match reason {
                    CancelReason::SelfTradePrevention if self.own_crossing() => END_STP,
                    CancelReason::SelfTradePrevention | CancelReason::MarginLimit => END_LIMITED,
                    CancelReason::FokUnfilled => END_FOK,
                    CancelReason::FillLimit => END_FILL_LIMIT,
                    _ => END_NORMAL,
                };
                self.taker_end(flag, false);
            }
            Event::OrderRested { order_id, .. } if self.regs.tk_active == 1 && order_id == self.regs.tk_id => {
                self.taker_end(END_NORMAL, true);
                self.insert_remainder();
            }
            Event::OrderCancelled { order_id, .. } if self.slot_of.contains_key(&order_id) => self.remove(order_id),
            Event::LadderCleared { ladder_id, market, .. } => self.ladder_clear(market as u64, ladder_id),
            _ => {}
        }
    }

    fn transaction(&mut self, entry: &IngestEntry, tx: &SignedTx, events: &[EventRecord]) {
        let Some(first) = events.first() else { return };
        let order_class = match first.event {
            Event::TxAccepted { order_class, .. } => order_class,
            _ => return,
        };
        let parked = events.iter().any(|e| matches!(e.event, Event::TxParked { .. }));
        let body = &tx.body;
        let account = body.account as u64;
        let (pk, nonce_old) = self.keys[&(account, body.key_slot as u64)];
        let msg = txhash::tx_hash(body);
        let sig = Signature::from_bytes(&tx.sig).expect("accepted transactions carry a valid signature");

        let mut plans: Vec<(Effect, Vec<&Event>)> = Vec::new();
        for (i, a) in body.actions.iter().enumerate() {
            let evs: Vec<&Event> = events
                .iter()
                .filter(|e| e.index == i as u16)
                .map(|e| &e.event)
                .collect();
            let effect = if parked {
                Effect::Park
            } else {
                match a {
                    Action::Place(_) if evs.iter().any(|e| matches!(e, Event::OrderRested { .. })) => Effect::Post,
                    Action::Amend { .. } => match evs.iter().find_map(|e| match e {
                        Event::OrderAmended { kept_priority, .. } => Some(*kept_priority),
                        _ => None,
                    }) {
                        Some(true) => Effect::AmendKeep,
                        Some(false) => Effect::AmendMove,
                        None => Effect::None,
                    },
                    Action::SetLadder(_) if evs.iter().any(|e| matches!(e, Event::LadderSet { .. })) => {
                        Effect::LadderSet
                    }
                    _ => Effect::None,
                }
            };
            plans.push((effect, evs));
        }

        let mut i = 0;
        let mut first_slot = true;
        while i < body.actions.len() {
            let (effect, evs) = &plans[i];
            let a = &body.actions[i];
            let absorb2 = i + 1 < body.actions.len()
                && plans[i + 1].0 == Effect::None
                && !plans[i + 1].1.iter().any(|e| model_reacts(e));
            if *effect == Effect::AmendMove
                && let Action::Amend { order_id, .. } = a
            {
                self.remove(*order_id);
            }

            let set_at = evs.iter().position(|e| matches!(e, Event::LadderSet { .. }));
            if *effect == Effect::LadderSet
                && let Some(at) = set_at
            {
                for e in &evs[..at] {
                    if let Event::LadderCleared { ladder_id, market, .. } = **e {
                        self.ladder_clear(market as u64, ladder_id);
                    }
                }
            }
            let mut w = SlotWitness::new(Kind::Action, self.regs);
            w.effect = *effect;
            w.absorb2 = absorb2;
            w.action = fields_u64(a);
            if absorb2 {
                w.action2 = txhash::action_fields(&body.actions[i + 1]);
            }
            let mut ups: Vec<(u64, Option<F>)> = Vec::new();
            if first_slot {
                w.auth = true;
                w.key_slot = body.key_slot as u64;
                w.pk = pk;
                w.nonce_old = nonce_old;
                w.nonce_new = body.nonce;
                w.n_actions = body.actions.len() as u64;
                w.msg = msg;
                w.sig = sig;
                self.keys.insert((account, body.key_slot as u64), (pk, body.nonce));
                self.regs.tx_acc = account;
                self.regs.tx_h = poseidon::hash(&[
                    f(account),
                    f(body.key_slot as u64),
                    f(body.nonce),
                    f(body.actions.len() as u64),
                ]);
                self.regs.tx_msg = msg;
                self.regs.tx_left = body.actions.len() as u64;
            }
            w.account = account;
            let absorb = |regs: &mut Regs, fields: [F; 8]| {
                let mut input = vec![regs.tx_h];
                input.extend_from_slice(&fields);
                regs.tx_h = poseidon::hash(&input);
                regs.tx_left -= 1;
            };
            absorb(&mut self.regs, txhash::action_fields(a));
            if absorb2 {
                absorb(&mut self.regs, txhash::action_fields(&body.actions[i + 1]));
            }
            match (effect, a) {
                (Effect::Post, Action::Place(o)) => {
                    let id = order_id(entry.seq, i as u16);
                    let book = o.market as u64 * 4 + side_code(o.side) + if o.kind == OrderKind::Rpi { 2 } else { 0 };
                    self.regs.counter += 1;
                    let leaf = OrderLeaf {
                        id,
                        account,
                        book,
                        price: o.price,
                        priority: self.regs.counter,
                        remaining: o.qty,
                        next: 0,
                    };
                    w.order_id = id;
                    ups = self.insert(&mut w, leaf);
                }
                (
                    Effect::AmendMove,
                    Action::Amend {
                        order_id: oid,
                        price,
                        qty,
                        ..
                    },
                ) => {
                    self.regs.counter += 1;
                    let leaf = OrderLeaf {
                        id: *oid,
                        account,
                        book: self.regs.rm_book,
                        price: *price,
                        priority: self.regs.counter,
                        remaining: *qty,
                        next: 0,
                    };
                    w.order_id = *oid;
                    ups = self.insert(&mut w, leaf);
                }
                (Effect::AmendKeep, Action::Amend { order_id: oid, qty, .. }) => {
                    let slot = self.slot_of[oid];
                    let mut o = self.orders[&slot];
                    w.slot_a = slot;
                    w.oa = o;
                    w.book = o.book;
                    w.qty = *qty;
                    o.remaining = *qty;
                    self.orders.insert(slot, o);
                    ups = vec![(order_index(slot), Some(book_hash(self.stream, &o.fields())))];
                }
                (Effect::LadderSet, Action::SetLadder(spec)) => {
                    let id = order_id(entry.seq, i as u16);
                    let market = spec.market as u64;
                    let mut table = self.ladder_table(market);
                    let replaced = evs.iter().find_map(|e| match e {
                        Event::LadderSet { replaced, .. } => Some(*replaced),
                        _ => None,
                    });
                    let j = self
                        .force_ladder_entry
                        .take()
                        .or_else(|| {
                            table
                                .iter()
                                .position(|l| l.is_some_and(|l| replaced.is_some_and(|r| r != 0 && l.id == r)))
                        })
                        .or_else(|| table.iter().position(|l| l.is_none()))
                        .expect("at most 4 ladders");
                    w.arg = spec.slot as u64;
                    self.regs.counter += 1;
                    let new = LadderLeaf {
                        id,
                        account,
                        bid_top: spec.bid_top,
                        ask_top: spec.ask_top,
                        step: spec.step,
                        levels: spec.levels as u64,
                        size: spec.size,
                        rpi_bid: spec.rpi_bid,
                        rpi_ask: spec.rpi_ask,
                        priority: self.regs.counter,
                        bid_level: 0,
                        bid_used: 0,
                        ask_level: 0,
                        ask_used: 0,
                        rpi_bid_left: if spec.rpi_bid > 0 { spec.rpi_size } else { 0 },
                        rpi_ask_left: if spec.rpi_ask > 0 { spec.rpi_size } else { 0 },
                        slot: spec.slot as u64,
                    };
                    w.ladders = table;
                    w.lad_j = j;
                    w.lad_new = Some(new);
                    w.market = market;
                    w.mk = self.markets[&market];
                    w.book = market * 4;
                    w.levels = spec.levels as u64;
                    w.order_id = id;
                    table[j] = Some(new);
                    self.ladders.entry(market).or_default().replace(table, self.stream);
                    ups = vec![(market_index(market), Some(self.market_leaf_hash(market)))];
                }
                (Effect::Park, Action::Place(o)) => {
                    let id = order_id(entry.seq, i as u16);
                    let p = ParkedLeaf {
                        id,
                        account,
                        market: o.market as u64,
                        side: side_code(o.side),
                        price: o.price,
                        qty: o.qty,
                        tif: tif_code(o.tif) + 4 * (o.kind == OrderKind::Market) as u64 + 8 * o.reduce_only as u64,
                        retail: (order_class == OrderClass::Retail) as u64,
                    };
                    assert!(
                        !self.parked.contains_key(&id) && self.tree.get(parked_index(id)) == F::from(0u64),
                        "parked slot collision"
                    );
                    w.parked = p;
                    w.retail = p.retail;
                    w.book = p.market * 4;
                    w.order_id = id;
                    self.parked.insert(id, p);
                    ups = vec![(parked_index(id), Some(book_hash(self.stream, &p.fields())))];
                }
                _ => {}
            }
            if w.auth {
                ups.resize(UPDATES - 2, (0, None));
                ups.push((
                    key_index(account, body.key_slot as u64),
                    Some(key_leaf(pk.0.x, pk.0.y, body.nonce)),
                ));
            }
            self.touch(&mut w, &ups);
            self.finish(w);
            first_slot = false;
            let skip = match (*effect, set_at) {
                (Effect::LadderSet, Some(at)) => at,
                _ => 0,
            };
            for e in evs[skip..].iter() {
                match **e {
                    Event::OrderCancelled { order_id, .. } if self.slot_of.contains_key(&order_id) => {
                        self.remove(order_id)
                    }
                    Event::LadderCleared { ladder_id, market, .. } => self.ladder_clear(market as u64, ladder_id),
                    ref other => {
                        self.money_event(other);
                    }
                }
            }
            i += if absorb2 { 2 } else { 1 };
        }
        assert_eq!(self.regs.tx_left, 0, "every action of the transaction was absorbed");
    }

    fn ladder_clear(&mut self, market: u64, ladder_id: u64) {
        let mut table = self.ladder_table(market);
        let Some(j) = table.iter().position(|l| l.is_some_and(|l| l.id == ladder_id)) else {
            return;
        };
        let mut w = SlotWitness::new(Kind::LadderClear, self.regs);
        w.ladders = table;
        w.lad_j = j;
        w.market = market;
        w.mk = self.markets[&market];
        w.book = market * 4;
        table[j] = None;
        self.ladders.entry(market).or_default().replace(table, self.stream);
        let leaf = self.market_leaf_hash(market);
        self.touch(&mut w, &[(market_index(market), Some(leaf))]);
        self.finish(w);
    }

    fn taker_begin(&mut self, id: u64, exec_price: u64, exec_qty: u64) {
        let p = self.parked.remove(&id).expect("parked");
        let (market_order, reduce) = (p.tif & 4 != 0, p.tif & 8 != 0);
        let mut w = SlotWitness::new(Kind::TakerBegin, self.regs);
        w.parked = p;
        w.book = p.market * 4;
        w.order_id = id;
        w.exec_limit = exec_price;
        w.qty = if reduce { exec_qty } else { p.qty };
        let r = &mut self.regs;
        r.tk_active = 1;
        r.tk_id = p.id;
        r.tk_acc = p.account;
        r.tk_market = p.market;
        r.tk_side = p.side;
        r.tk_limit = if market_order { exec_price } else { p.price };
        r.tk_rem = if reduce { exec_qty } else { p.qty };
        r.tk_reduce = reduce as u64;
        r.tk_tif = p.tif & 3;
        r.tk_retail = p.retail;
        r.tk_fills = 0;
        r.tk_dcoll = 0;
        r.tk_dpos = 0;
        r.tk_sys = 0;
        self.touch(&mut w, &[(parked_index(id), Some(F::from(0u64)))]);
        self.finish(w);
    }

    fn maker_book(&self, rpi: bool) -> u64 {
        self.regs.tk_market * 4 + (1 - self.regs.tk_side) + if rpi { 2 } else { 0 }
    }

    fn apply_taker_fill(&mut self, price: u64, qty: u64) -> (i128, i128) {
        let s: i128 = if self.regs.tk_side == 0 { 1 } else { -1 };
        let pq = price as i128 * qty as i128 * self.qptl_of(self.regs.tk_market);
        self.regs.tk_dcoll -= s * pq;
        self.regs.tk_dpos += s * qty as i128;
        self.regs.tk_rem -= qty;
        self.regs.tk_fills += 1;
        (s * pq, -s * qty as i128)
    }

    fn fill_book(&mut self, maker_id: u64, price: u64, qty: u64, rpi: bool) {
        let book = self.maker_book(rpi);
        let slot = self.slot_of[&maker_id];
        assert_eq!(self.heads.get(&book).copied(), Some(slot), "a book fill takes the head");
        let mut w = SlotWitness::new(Kind::FillBook, self.regs);
        let o = self.orders[&slot];
        assert_eq!(o.price, price);
        w.oa = o;
        w.slot_a = slot;
        w.book = book;
        w.qty = qty;
        w.head = slot;
        w.market = self.regs.tk_market;
        w.mk = self.markets[&self.regs.tk_market];
        w.ladders = self.ladder_table(self.regs.tk_market);
        let (dc, dp) = self.apply_taker_fill(price, qty);
        let mut ups = Vec::new();
        if qty == o.remaining {
            self.orders.remove(&slot);
            self.slot_of.remove(&maker_id);
            self.free.push(slot);
            self.heads.insert(book, o.next);
            ups.push((order_index(slot), Some(F::from(0u64))));
            ups.push((head_index(book), Some(f(o.next))));
        } else {
            let mut n = o;
            n.remaining -= qty;
            self.orders.insert(slot, n);
            ups.push((order_index(slot), Some(book_hash(self.stream, &n.fields()))));
            ups.push((head_index(book), None));
        }
        let u = self.update_account(o.account, self.regs.tk_market, dc, dp);
        w.acc_old = u.acc_old;
        w.pos_old = u.pos_old;
        w.account = o.account;
        ups.push((account_index(o.account), Some(u.acc_new)));
        ups.push((position_index(o.account, self.regs.tk_market), Some(u.pos_new)));
        ups.push((market_index(self.regs.tk_market), None));
        self.touch(&mut w, &ups);
        self.finish(w);
    }

    fn fill_ladder(&mut self, ladder_id: u64, price: u64, qty: u64, rpi: bool) {
        let market = self.regs.tk_market;
        let book = self.maker_book(rpi);
        let mut table = self.ladder_table(market);
        let j = table
            .iter()
            .position(|l| l.is_some_and(|l| l.id == ladder_id))
            .expect("ladder exists");
        let mut w = SlotWitness::new(Kind::FillLadder, self.regs);
        w.ladders = table;
        w.lad_j = j;
        w.market = market;
        w.mk = self.markets[&market];
        w.book = book;
        w.qty = qty;
        let maker_ask = self.regs.tk_side == 0;
        let mut l = table[j].expect("entry");
        assert_eq!(l.top(maker_ask, rpi).map(|(p, _)| p), Some(price));
        l.consume(maker_ask, rpi, qty);
        table[j] = Some(l);
        self.ladders.entry(market).or_default().replace(table, self.stream);
        let head = self.heads.get(&book).copied().unwrap_or(0);
        w.head = head;
        let (dc, dp) = self.apply_taker_fill(price, qty);
        let leaf = self.market_leaf_hash(market);
        let u = self.update_account(l.account, market, dc, dp);
        w.acc_old = u.acc_old;
        w.pos_old = u.pos_old;
        w.account = l.account;
        let mut ups = vec![
            (market_index(market), Some(leaf)),
            (position_index(l.account, market), Some(u.pos_new)),
        ];
        if head != 0 {
            w.oc = self.orders[&head];
            ups.push((order_index(head), None));
        } else {
            ups.push((0, None));
        }
        ups.push((account_index(l.account), Some(u.acc_new)));
        ups.push((head_index(book), None));
        self.touch(&mut w, &ups);
        self.finish(w);
    }

    fn own_crossing(&self) -> bool {
        let r = &self.regs;
        let crosses = |p: u64| {
            if r.tk_side == 0 {
                p <= r.tk_limit
            } else {
                p >= r.tk_limit
            }
        };
        let book = self.maker_book(false);
        let head = self.heads.get(&book).copied().unwrap_or(0);
        let own_head = self
            .orders
            .get(&head)
            .is_some_and(|o| o.account == r.tk_acc && crosses(o.price));
        let maker_ask = r.tk_side == 0;
        own_head
            || self
                .ladder_table(r.tk_market)
                .iter()
                .flatten()
                .any(|l| l.account == r.tk_acc && l.top(maker_ask, false).is_some_and(|(p, _)| crosses(p)))
    }

    fn taker_end(&mut self, flag: u64, rest: bool) {
        let mut w = SlotWitness::new(Kind::TakerEnd, self.regs);
        let book = self.maker_book(false);
        let head = self.heads.get(&book).copied().unwrap_or(0);
        w.end_flag = flag;
        w.rest = rest;
        w.book = book;
        w.head = head;
        w.market = self.regs.tk_market;
        w.mk = self.markets[&self.regs.tk_market];
        w.ladders = self.ladder_table(self.regs.tk_market);
        let acc = self.regs.tk_acc;
        let u = self.update_account(acc, self.regs.tk_market, self.regs.tk_dcoll, self.regs.tk_dpos);
        if self.regs.tk_reduce == 1 {
            let (b, a) = (u.pos_old, self.position(acc, self.regs.tk_market));
            assert!(
                a * b >= 0 && a.abs() <= b.abs(),
                "an operator-placed or reduce-only taker increased the position (unmodelled)"
            );
        }
        w.acc_old = u.acc_old;
        w.pos_old = u.pos_old;
        w.account = acc;
        let mut ups = vec![(position_index(acc, self.regs.tk_market), Some(u.pos_new))];
        if head != 0 {
            w.oc = self.orders[&head];
            ups.push((order_index(head), None));
        } else {
            ups.push((0, None));
        }
        ups.push((market_index(self.regs.tk_market), None));
        ups.push((account_index(acc), Some(u.acc_new)));
        ups.push((head_index(book), None));
        self.regs.tk_active = 0;
        self.regs.tk_reduce = 0;
        self.regs.tk_sys = 0;
        self.regs.tk_dcoll = 0;
        self.regs.tk_dpos = 0;
        self.regs.pending_rest = rest as u64;
        self.touch(&mut w, &ups);
        self.finish(w);
    }

    fn insert_remainder(&mut self) {
        let mut w = SlotWitness::new(Kind::InsertRem, self.regs);
        let r = self.regs;
        self.regs.counter += 1;
        self.regs.pending_rest = 0;
        let leaf = OrderLeaf {
            id: r.tk_id,
            account: r.tk_acc,
            book: r.tk_market * 4 + r.tk_side,
            price: r.tk_limit,
            priority: self.regs.counter,
            remaining: r.tk_rem,
            next: 0,
        };
        w.order_id = r.tk_id;
        let ups = self.insert(&mut w, leaf);
        self.touch(&mut w, &ups);
        self.finish(w);
    }

    pub fn check_against<S: nd_engine::store::Store, V: nd_engine::SigPolicy>(
        &self,
        e: &mut nd_engine::Engine<S, V>,
        markets: &[MarketId],
        accounts: &[AccountId],
    ) -> Result<(), String> {
        use nd_engine::records::BookSide;
        for &m in markets {
            for (bs, side) in [BookSide::LitBid, BookSide::LitAsk, BookSide::RpiBid, BookSide::RpiAsk]
                .into_iter()
                .enumerate()
            {
                let mut eng = Vec::new();
                let mut cur = e.store.book_first(m, side);
                while let Some((k, o)) = cur {
                    eng.push((o.id, k.price(), k.priority, o.remaining));
                    cur = e.store.book_next(&k);
                }
                let mine: Vec<_> = self
                    .list(m as u64 * 4 + bs as u64)
                    .into_iter()
                    .map(|(_, o)| (o.id, o.price, o.priority, o.remaining))
                    .collect();
                if eng != mine {
                    return Err(format!("market {m} {side:?}: engine {eng:?} vs model {mine:?}"));
                }
            }
            let eng_l: Vec<(u64, u64)> = e
                .store
                .market(m)
                .map(|mk| mk.ladders.iter().map(|l| (l.id, l.priority)).collect())
                .unwrap_or_default();
            let mut mine_l: Vec<(u64, u64)> = self
                .ladder_table(m as u64)
                .iter()
                .flatten()
                .map(|l| (l.id, l.priority))
                .collect();
            let mut eng_sorted = eng_l.clone();
            eng_sorted.sort();
            mine_l.sort();
            if eng_sorted != mine_l {
                return Err(format!("market {m} ladders: engine {eng_l:?} vs model {mine_l:?}"));
            }
        }
        for &a in accounts {
            let Some(l) = e.store.ledger(a) else { continue };
            let mine = self.accounts.get(&(a as u64)).copied().unwrap_or_default();
            let open = self.positions.range((a as u64, 0)..=(a as u64, u64::MAX)).count() as u64;
            if mine.open != open {
                return Err(format!(
                    "account {a} open positions: leaf {} vs positions {open}",
                    mine.open
                ));
            }
            if mine.collateral != l.cash() {
                return Err(format!(
                    "account {a} cash: engine {} vs model {}",
                    l.cash(),
                    mine.collateral
                ));
            }
            for &m in markets {
                if self.position(a as u64, m as u64) != l.position(m) as i128 {
                    return Err(format!(
                        "account {a} position in {m}: engine {} vs model {}",
                        l.position(m),
                        self.position(a as u64, m as u64)
                    ));
                }
            }
        }
        Ok(())
    }
}
