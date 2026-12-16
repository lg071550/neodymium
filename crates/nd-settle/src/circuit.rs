use ark_ff::{BigInteger, Field, PrimeField};
use ark_r1cs_std::GR1CSVar;
use ark_r1cs_std::alloc::AllocVar;
use ark_r1cs_std::boolean::Boolean;
use ark_r1cs_std::eq::EqGadget;
use ark_r1cs_std::fields::FieldVar;
use ark_r1cs_std::fields::fp::FpVar;
use ark_r1cs_std::select::CondSelectGadget;
use ark_relations::gr1cs::{ConstraintSynthesizer, SynthesisError};
use nd_zk::eddsa::{self, SignatureVar};
use nd_zk::{Cs, F, poseidon, smt};

use crate::model::*;
use crate::*;

type FV = FpVar<F>;
type B = Boolean<F>;
type R<T> = Result<T, SynthesisError>;

fn wit(cs: &Cs, v: F) -> R<FV> {
    FV::new_witness(cs.clone(), || Ok(v))
}

fn witu(cs: &Cs, v: u64) -> R<FV> {
    wit(cs, f(v))
}

fn bit(cs: &Cs, b: bool) -> R<B> {
    B::new_witness(cs.clone(), || Ok(b))
}

fn c(x: u64) -> FV {
    FV::constant(f(x))
}

fn fb(b: &B) -> FV {
    FV::from(b.clone())
}

fn sel(cond: &B, a: &FV, b: &FV) -> R<FV> {
    FV::conditionally_select(cond, a, b)
}

fn on(cond: &B, a: &FV, b: &FV) -> R<()> {
    a.conditional_enforce_equal(b, cond)
}

fn need(cond: &B, x: &B) -> R<()> {
    x.conditional_enforce_equal(&B::TRUE, cond)
}

fn bits_of(cs: &Cs, x: &FV, n: usize) -> R<Vec<B>> {
    let v = x.value().unwrap_or_default();
    let raw = v.into_bigint().to_bits_le();
    let bits = (0..n)
        .map(|i| bit(cs, raw.get(i).copied().unwrap_or(false)))
        .collect::<R<Vec<_>>>()?;
    B::le_bits_to_fp(&bits)?.enforce_equal(x)?;
    Ok(bits)
}

fn range_if(cs: &Cs, x: &FV, n: usize, cond: &B) -> R<()> {
    let masked = sel(cond, x, &FV::zero())?;
    bits_of(cs, &masked, n).map(|_| ())
}

fn lt(cs: &Cs, a: &FV, b: &FV, n: usize) -> R<B> {
    let d = b - a + FV::constant(F::from(2u64).pow([n as u64]) - F::ONE);
    Ok(bits_of(cs, &d, n + 1)?[n].clone())
}

fn lt_if(cs: &Cs, a: &FV, b: &FV, n: usize, cond: &B) -> R<B> {
    lt(cs, &sel(cond, a, &FV::zero())?, &sel(cond, b, &FV::zero())?, n)
}

fn hash(cs: &Cs, xs: &[FV]) -> R<FV> {
    poseidon::hash_var(cs, xs)
}

fn index_of(ns: u64, local: &FV) -> FV {
    local + FV::constant(f(ns << NS_SHIFT))
}

fn rank_var(ask: &B, price: &FV, priority: &FV) -> R<FV> {
    let key = sel(ask, price, &(FV::constant(f(1u64 << PRICE_BITS)) - price))?;
    Ok(key * FV::constant(F::from(1u128 << 64)) + priority)
}

const RANK_BITS: usize = 105;

#[derive(Clone)]
struct RegsVar {
    counter: FV,
    tx_acc: FV,
    tx_h: FV,
    tx_msg: FV,
    tx_left: FV,
    rm_id: FV,
    rm_acc: FV,
    rm_book: FV,
    tk_active: FV,
    tk_id: FV,
    tk_acc: FV,
    tk_market: FV,
    tk_side: FV,
    tk_limit: FV,
    tk_rem: FV,
    tk_tif: FV,
    tk_retail: FV,
    tk_fills: FV,
    tk_dcoll: FV,
    tk_dpos: FV,
    pending_rest: FV,
    ops: FV,
    minted: FV,
    tk_reduce: FV,
    or_active: FV,
    or_left: FV,
    or_h: FV,
    or_ts: FV,
    oracle_x: FV,
    oracle_y: FV,
    tk_sys: FV,
    dc_acc: FV,
    dc_n: FV,
    dc_next: FV,
    dc_sum: FV,
    inbox: FV,
    outbox: FV,
}

impl RegsVar {
    fn alloc(cs: &Cs, r: &Regs) -> R<Self> {
        Self::alloc_with(cs, r, false)
    }

    fn alloc_as_input(cs: &Cs, r: &Regs) -> R<Self> {
        Self::alloc_with(cs, r, true)
    }

    fn alloc_with(cs: &Cs, r: &Regs, as_input: bool) -> R<Self> {
        let x = r.fields();
        let alloc = |v: F| {
            if as_input {
                FV::new_input(cs.clone(), || Ok(v))
            } else {
                FV::new_witness(cs.clone(), || Ok(v))
            }
        };
        let w = |i: usize| alloc(x[i]);
        Ok(Self {
            counter: w(0)?,
            tx_acc: w(1)?,
            tx_h: w(2)?,
            tx_msg: w(3)?,
            tx_left: w(4)?,
            rm_id: w(5)?,
            rm_acc: w(6)?,
            rm_book: w(7)?,
            tk_active: w(8)?,
            tk_id: w(9)?,
            tk_acc: w(10)?,
            tk_market: w(11)?,
            tk_side: w(12)?,
            tk_limit: w(13)?,
            tk_rem: w(14)?,
            tk_tif: w(15)?,
            tk_retail: w(16)?,
            tk_fills: w(17)?,
            tk_dcoll: w(18)?,
            tk_dpos: w(19)?,
            pending_rest: w(20)?,
            ops: w(21)?,
            minted: w(22)?,
            tk_reduce: w(23)?,
            or_active: w(24)?,
            or_left: w(25)?,
            or_h: w(26)?,
            or_ts: w(27)?,
            oracle_x: w(28)?,
            oracle_y: w(29)?,
            tk_sys: w(30)?,
            dc_acc: w(31)?,
            dc_n: w(32)?,
            dc_next: w(33)?,
            dc_sum: w(34)?,
            inbox: alloc(r.inbox)?,
            outbox: alloc(r.outbox)?,
        })
    }

    fn list(&self) -> Vec<FV> {
        vec![
            self.counter.clone(),
            self.tx_acc.clone(),
            self.tx_h.clone(),
            self.tx_msg.clone(),
            self.tx_left.clone(),
            self.rm_id.clone(),
            self.rm_acc.clone(),
            self.rm_book.clone(),
            self.tk_active.clone(),
            self.tk_id.clone(),
            self.tk_acc.clone(),
            self.tk_market.clone(),
            self.tk_side.clone(),
            self.tk_limit.clone(),
            self.tk_rem.clone(),
            self.tk_tif.clone(),
            self.tk_retail.clone(),
            self.tk_fills.clone(),
            self.tk_dcoll.clone(),
            self.tk_dpos.clone(),
            self.pending_rest.clone(),
            self.ops.clone(),
            self.minted.clone(),
            self.tk_reduce.clone(),
            self.or_active.clone(),
            self.or_left.clone(),
            self.or_h.clone(),
            self.or_ts.clone(),
            self.oracle_x.clone(),
            self.oracle_y.clone(),
            self.tk_sys.clone(),
            self.dc_acc.clone(),
            self.dc_n.clone(),
            self.dc_next.clone(),
            self.dc_sum.clone(),
        ]
    }

    fn hash(&self, cs: &Cs) -> R<FV> {
        hash(cs, &self.list())
    }

    fn set_list(&mut self, l: &[FV]) {
        let mut it = l.iter().cloned();
        let mut next = || it.next().expect("register");
        self.counter = next();
        self.tx_acc = next();
        self.tx_h = next();
        self.tx_msg = next();
        self.tx_left = next();
        self.rm_id = next();
        self.rm_acc = next();
        self.rm_book = next();
        self.tk_active = next();
        self.tk_id = next();
        self.tk_acc = next();
        self.tk_market = next();
        self.tk_side = next();
        self.tk_limit = next();
        self.tk_rem = next();
        self.tk_tif = next();
        self.tk_retail = next();
        self.tk_fills = next();
        self.tk_dcoll = next();
        self.tk_dpos = next();
        self.pending_rest = next();
        self.ops = next();
        self.minted = next();
        self.tk_reduce = next();
        self.or_active = next();
        self.or_left = next();
        self.or_h = next();
        self.or_ts = next();
        self.oracle_x = next();
        self.oracle_y = next();
        self.tk_sys = next();
        self.dc_acc = next();
        self.dc_n = next();
        self.dc_next = next();
        self.dc_sum = next();
    }
}

#[derive(Clone)]
struct OrderVar {
    id: FV,
    account: FV,
    book: FV,
    price: FV,
    priority: FV,
    remaining: FV,
    next: FV,
}

impl OrderVar {
    fn alloc(cs: &Cs, o: &OrderLeaf) -> R<Self> {
        Ok(Self {
            id: witu(cs, o.id)?,
            account: witu(cs, o.account)?,
            book: witu(cs, o.book)?,
            price: witu(cs, o.price)?,
            priority: witu(cs, o.priority)?,
            remaining: witu(cs, o.remaining)?,
            next: witu(cs, o.next)?,
        })
    }
    fn fields(&self) -> Vec<FV> {
        vec![
            self.id.clone(),
            self.account.clone(),
            self.book.clone(),
            self.price.clone(),
            self.priority.clone(),
            self.remaining.clone(),
            self.next.clone(),
        ]
    }
    fn hash(&self, cs: &Cs) -> R<FV> {
        hash(cs, &self.fields())
    }
}

#[derive(Clone)]
pub(crate) struct OrderLinks {
    oa: OrderVar,
    ob: OrderVar,
    oc: OrderVar,
    slot_a: FV,
    slot_b: FV,
    next_slot: FV,
    at_head: B,
    has_next: B,
}

pub(crate) struct LinkCheck<'a> {
    pub inserting: &'a B,
    pub post: &'a B,
    pub remove: &'a B,
    pub counter: &'a FV,
    pub book: &'a FV,
    pub side: [&'a B; 2],
    pub market: &'a FV,
    pub action: &'a [FV],
    pub order_id: &'a FV,
    pub signer: &'a FV,
    pub hashes: [&'a FV; 4],
    pub index: &'a [FV],
    pub old: &'a [FV],
    pub new: &'a [FV],
}

impl OrderLinks {
    pub(crate) fn alloc(cs: &Cs, w: &SlotWitness) -> R<Self> {
        let oa = OrderVar::alloc(cs, &w.oa)?;
        let ob = OrderVar::alloc(cs, &w.ob)?;
        let oc = OrderVar::alloc(cs, &w.oc)?;
        let slot_a = witu(cs, w.slot_a)?;
        let slot_b = witu(cs, w.slot_b)?;
        let next_slot = witu(cs, w.next_slot)?;
        let at_head = bit(cs, w.at_head)?;
        let has_next = bit(cs, w.has_next)?;

        Ok(Self {
            oa,
            ob,
            oc,
            slot_a,
            slot_b,
            next_slot,
            at_head,
            has_next,
        })
    }

    pub(crate) fn preimages(&self, inserting: &B) -> R<[Vec<FV>; 4]> {
        let mut changed = self.ob.fields();
        changed[6] = sel(inserting, &self.slot_a, &self.oa.next)?;
        Ok([self.oa.fields(), self.ob.fields(), self.oc.fields(), changed])
    }

    pub(crate) fn removed(&self) -> [&FV; 3] {
        [&self.oa.id, &self.oa.account, &self.oa.book]
    }

    pub(crate) fn enforce(&self, cs: &Cs, checks: LinkCheck<'_>) -> R<()> {
        let Self {
            oa,
            ob,
            oc,
            slot_a,
            slot_b,
            next_slot,
            at_head,
            has_next,
        } = self.clone();
        let LinkCheck {
            inserting,
            post,
            remove,
            counter,
            book,
            side: [ask, rpi],
            market,
            action: a,
            order_id,
            signer: tx_acc,
            hashes: [oa_h, ob_h, oc_h, o_upd_h],
            index,
            old,
            new,
        } = checks;
        let at = |u: usize, cond: &B, target: &FV| on(cond, &index[u], target);
        let link = inserting | remove;
        let predecessor = &link & &!&at_head;
        let successor = inserting & &has_next;
        range_if(cs, &slot_a, NS_SHIFT as usize, remove)?;
        range_if(cs, &slot_b, NS_SHIFT as usize, &predecessor)?;
        range_if(cs, &next_slot, NS_SHIFT as usize, &successor)?;
        need(&predecessor, &!slot_b.is_zero()?)?;
        need(&successor, &!next_slot.is_zero()?)?;
        {
            let s = inserting;
            let next_val = sel(&has_next, &next_slot, &FV::zero())?;
            need(s, &!slot_a.is_zero()?)?;
            range_if(cs, &slot_a, NS_SHIFT as usize, s)?;
            on(s, &oa.book, book)?;
            on(s, &oa.next, &next_val)?;
            at(0, s, &index_of(NS_ORDER, &slot_a))?;
            on(s, &old[0], &FV::zero())?;
            on(s, &new[0], oa_h)?;
            range_if(cs, &oa.price, PRICE_BITS, s)?;
            need(s, &!oa.price.is_zero()?)?;
            range_if(cs, &oa.remaining, 64, s)?;
            need(s, &!oa.remaining.is_zero()?)?;
            let r_new = rank_var(ask, &oa.price, &oa.priority)?;
            let sh = s & &at_head;
            at(1, &sh, &index_of(NS_HEAD, book))?;
            on(&sh, &old[1], &next_val)?;
            on(&sh, &new[1], &slot_a)?;
            let sp = s & &!&at_head;
            at(1, &sp, &index_of(NS_ORDER, &slot_b))?;
            on(&sp, &old[1], ob_h)?;
            on(&sp, &new[1], o_upd_h)?;
            on(&sp, &ob.book, book)?;
            on(&sp, &ob.next, &next_val)?;
            need(
                &sp,
                &lt_if(cs, &rank_var(ask, &ob.price, &ob.priority)?, &r_new, RANK_BITS, &sp)?,
            )?;
            let sn = s & &has_next;
            at(2, &sn, &index_of(NS_ORDER, &next_slot))?;
            on(&sn, &old[2], oc_h)?;
            on(&sn, &oc.book, book)?;
            need(
                &sn,
                &lt_if(cs, &r_new, &rank_var(ask, &oc.price, &oc.priority)?, RANK_BITS, &sn)?,
            )?;
            on(s, &oa.priority, &(counter + FV::one()))?;
        }

        {
            let s = post.clone();
            on(&s, &a[0], &c(1))?;
            on(&s, &a[1], market)?;
            on(&s, &a[2], &fb(ask))?;
            on(&s, &a[3], &oa.price)?;
            on(&s, &a[4], &oa.remaining)?;
            on(&s, &a[5], &c(3))?;
            let stp = &a[6] - fb(rpi) * c(4);
            range_if(cs, &stp, 2, &s)?;
            on(&s, &oa.id, order_id)?;
            on(&s, &oa.account, tx_acc)?;
        }

        {
            let s = remove.clone();
            need(&s, &!slot_a.is_zero()?)?;
            on(&s, &oa.book, book)?;
            at(0, &s, &index_of(NS_ORDER, &slot_a))?;
            on(&s, &old[0], oa_h)?;
            on(&s, &new[0], &FV::zero())?;
            let sh = &s & &at_head;
            at(1, &sh, &index_of(NS_HEAD, book))?;
            on(&sh, &old[1], &slot_a)?;
            on(&sh, &new[1], &oa.next)?;
            let sp = &s & &!&at_head;
            at(1, &sp, &index_of(NS_ORDER, &slot_b))?;
            on(&sp, &old[1], ob_h)?;
            on(&sp, &ob.next, &slot_a)?;
            on(&sp, &ob.book, book)?;
            on(&sp, &new[1], o_upd_h)?;
        }

        Ok(())
    }
}

#[derive(Clone)]
struct LadderVar {
    present: B,
    f: Vec<FV>,
}

pub(crate) const L_ID: usize = 0;
pub(crate) const L_ACCOUNT: usize = 1;
pub(crate) const L_BID_TOP: usize = 2;
pub(crate) const L_ASK_TOP: usize = 3;
pub(crate) const L_STEP: usize = 4;
pub(crate) const L_LEVELS: usize = 5;
pub(crate) const L_SIZE: usize = 6;
pub(crate) const L_RPI_BID: usize = 7;
pub(crate) const L_RPI_ASK: usize = 8;
pub(crate) const L_PRIORITY: usize = 9;
pub(crate) const L_BID_LEVEL: usize = 10;
pub(crate) const L_BID_USED: usize = 11;
pub(crate) const L_ASK_LEVEL: usize = 12;
pub(crate) const L_ASK_USED: usize = 13;
pub(crate) const L_RPI_BID_LEFT: usize = 14;
pub(crate) const L_RPI_ASK_LEFT: usize = 15;
pub(crate) const L_SLOT: usize = 16;

impl LadderVar {
    fn alloc(cs: &Cs, l: &Option<LadderLeaf>) -> R<Self> {
        let leaf = l.unwrap_or_default();
        Ok(Self {
            present: bit(cs, l.is_some())?,
            f: leaf.fields().iter().map(|x| wit(cs, *x)).collect::<R<_>>()?,
        })
    }
    fn entry_hash(&self, cs: &Cs) -> R<FV> {
        Ok(hash(cs, &self.f)? * fb(&self.present))
    }
}

struct Top {
    exists: B,
    price: FV,
    avail: FV,
    rank: FV,
}

fn ladder_top(cs: &Cs, l: &LadderVar, ask: &B, rpi: &B) -> R<Top> {
    let g = |i: usize| l.f[i].clone();
    let top = sel(ask, &g(L_ASK_TOP), &g(L_BID_TOP))?;
    let level = sel(ask, &g(L_ASK_LEVEL), &g(L_BID_LEVEL))?;
    let used = sel(ask, &g(L_ASK_USED), &g(L_BID_USED))?;
    let lit_price = sel(
        ask,
        &(&g(L_ASK_TOP) + &level * &g(L_STEP)),
        &(&g(L_BID_TOP) - &level * &g(L_STEP)),
    )?;
    let lit_exists = &(!top.is_zero()?) & &lt(cs, &level, &g(L_LEVELS), 8)?;
    let rp = sel(ask, &g(L_RPI_ASK), &g(L_RPI_BID))?;
    let left = sel(ask, &g(L_RPI_ASK_LEFT), &g(L_RPI_BID_LEFT))?;
    let rpi_exists = &(!rp.is_zero()?) & &(!left.is_zero()?);
    let price = sel(rpi, &rp, &lit_price)?;
    let avail = sel(rpi, &left, &(&g(L_SIZE) - &used))?;
    let exists = &l.present & &B::conditionally_select(rpi, &rpi_exists, &lit_exists)?;
    let price = sel(&exists, &price, &FV::zero())?;
    let rank = sel(&exists, &rank_var(ask, &price, &g(L_PRIORITY))?, &FV::zero())?;
    Ok(Top {
        exists,
        price,
        avail,
        rank,
    })
}

fn signed_range_if(cs: &Cs, x: &FV, cond: &B) -> R<()> {
    range_if(cs, &(x + FV::constant(f(1u64 << 63))), 64, cond)
}

const KEY_U: usize = UPDATES - 2;

fn within_band(cs: &Cs, p: &FV, mark: &FV, cond: &B) -> R<B> {
    let below = lt_if(cs, p, mark, PRICE_BITS, cond)?;
    let dist = sel(&below, &(mark - p), &(p - mark))?;
    let beyond = lt_if(
        cs,
        &(mark * c(SYS_FILL_BAND_BPS)),
        &(dist * c(10_000)),
        PRICE_BITS + 16,
        cond,
    )?;
    Ok(!beyond)
}

fn is_sys(acc: &FV) -> R<B> {
    let mut s = acc.is_eq(&c(nd_types::POOL_ACCOUNT as u64))?;
    for id in [
        nd_types::NLPV_CRYPTO_ACCOUNT as u64,
        nd_types::NLPV_TRADFI_ACCOUNT as u64,
        nd_types::NLPV_LIQUIDATOR_ACCOUNT as u64,
        nd_types::INSURANCE_ACCOUNT as u64,
        POT_ACCOUNT,
    ] {
        s = &s | &acc.is_eq(&c(id))?;
    }
    Ok(s)
}

fn pos_index_of(account: &FV, market: &FV) -> FV {
    account * c(MAX_MARKETS) + market + FV::constant(f(3 << (DEPTH - 2)))
}

fn slot(cs: &Cs, regs: &RegsVar, root_in: &FV, w: &SlotWitness, dev: bool) -> R<(RegsVar, FV)> {
    let kind: Vec<B> = (0..KINDS).map(|k| bit(cs, w.kind as usize == k)).collect::<R<_>>()?;
    kind.iter()
        .map(fb)
        .fold(FV::zero(), |a, b| a + b)
        .enforce_equal(&FV::one())?;
    let k = |x: Kind| kind[x as usize].clone();
    let eff: Vec<B> = (0..EFFECTS)
        .map(|e| bit(cs, w.effect as usize == e))
        .collect::<R<_>>()?;
    eff.iter()
        .map(fb)
        .fold(FV::zero(), |a, b| a + b)
        .enforce_equal(&FV::one())?;
    let is_action = k(Kind::Action);
    let e = |x: Effect| -> B { &is_action & &eff[x as usize] };
    need(&!&is_action, &eff[Effect::None as usize])?;
    let auth = &bit(cs, w.auth)? & &is_action;
    let absorb2 = &bit(cs, w.absorb2)? & &is_action;
    let inserting = &(&e(Effect::Post) | &e(Effect::AmendMove)) | &k(Kind::InsertRem);

    let mut root = root_in.clone();
    let mut idx = Vec::new();
    let mut old = Vec::new();
    let mut new = Vec::new();
    for (u, lw) in w.leaves.iter().enumerate() {
        let bits = (0..DEPTH)
            .map(|h| bit(cs, (lw.index >> h) & 1 == 1))
            .collect::<R<Vec<_>>>()?;
        let sibs = lw
            .path
            .iter()
            .map(|s| Ok([wit(cs, s[0])?, wit(cs, s[1])?, wit(cs, s[2])?]))
            .collect::<R<Vec<_>>>()?;
        let o = wit(cs, lw.old)?;
        if u < UPDATES - 1 {
            let n = wit(cs, lw.new)?;
            root = smt::update_var(cs, &root, &bits, &sibs, &o, &n)?;
            new.push(n);
        } else {
            smt::read_var(cs, &root, &bits, &sibs, &o)?;
            new.push(o.clone());
        }
        idx.push(B::le_bits_to_fp(&bits)?);
        old.push(o);
    }
    let keep = |u: usize, cond: &B| -> R<()> {
        if u < UPDATES - 1 {
            on(cond, &old[u], &new[u])
        } else {
            Ok(())
        }
    };
    let at = |u: usize, cond: &B, index: &FV| on(cond, &idx[u], index);

    let account = witu(cs, w.account)?;
    bits_of(cs, &account, ACCOUNT_BITS)?;
    let key_slot = witu(cs, w.key_slot)?;
    bits_of(cs, &key_slot, 2)?;
    let pk = eddsa::public_key_var(cs, &w.pk)?;
    let nonce_old = witu(cs, w.nonce_old)?;
    let nonce_new = witu(cs, w.nonce_new)?;
    let n_actions = witu(cs, w.n_actions)?;
    let msg = wit(cs, w.msg)?;
    let sig = SignatureVar::new_witness(cs, &w.sig)?;
    let a: Vec<FV> = w.action.iter().map(|x| witu(cs, *x)).collect::<R<_>>()?;
    let a2: Vec<FV> = w.action2.iter().map(|x| wit(cs, *x)).collect::<R<_>>()?;
    let amount = witu(cs, w.amount)?;
    let acc_old: Vec<FV> = w.acc_old.fields().iter().map(|x| wit(cs, *x)).collect::<R<_>>()?;
    let links = OrderLinks::alloc(cs, w)?;
    let OrderLinks { oa, ob, oc, slot_a, .. } = links.clone();
    let book = witu(cs, w.book)?;
    let bb = bits_of(cs, &book, BOOK_BITS)?;
    let (ask, rpi) = (bb[0].clone(), bb[1].clone());
    let market = B::le_bits_to_fp(&bb[2..])?;
    let qty = witu(cs, w.qty)?;

    bits_of(cs, &qty, 64)?;
    let order_id = witu(cs, w.order_id)?;
    let oid_bits = bits_of(cs, &order_id, 64)?;
    let oid_low = B::le_bits_to_fp(&oid_bits[..NS_SHIFT as usize])?;
    let lads: Vec<LadderVar> = w.ladders.iter().map(|l| LadderVar::alloc(cs, l)).collect::<R<_>>()?;
    let lad_j: Vec<B> = (0..LADDERS).map(|j| bit(cs, w.lad_j == j)).collect::<R<_>>()?;
    lad_j
        .iter()
        .map(fb)
        .fold(FV::zero(), |a, b| a + b)
        .enforce_equal(&FV::one())?;
    let lad_new = LadderVar::alloc(cs, &w.lad_new)?;
    let parked: Vec<FV> = w.parked.fields().iter().map(|x| witu_f(cs, *x)).collect::<R<_>>()?;
    let end_flag: Vec<B> = (0..6u64).map(|x| bit(cs, w.end_flag == x)).collect::<R<_>>()?;
    end_flag
        .iter()
        .map(fb)
        .fold(FV::zero(), |a, b| a + b)
        .enforce_equal(&FV::one())?;
    let rest = bit(cs, w.rest)?;
    let head = witu(cs, w.head)?;
    let retail = bit(cs, w.retail == 1)?;
    let levels = witu(cs, w.levels)?;
    let owner = wit(cs, w.owner)?;
    let msg_kind = witu(cs, w.msg_kind)?;
    let sub = witu(cs, w.sub)?;
    let arg = witu(cs, w.arg)?;
    let account2 = witu(cs, w.account2)?;
    bits_of(cs, &account2, 15)?;
    let acc2_old: Vec<FV> = w.acc2_old.fields().iter().map(|x| wit(cs, *x)).collect::<R<_>>()?;
    let amount_s = wit(cs, fi(w.amount_s))?;
    let price_w = witu(cs, w.price)?;
    let exec_limit = witu(cs, w.exec_limit)?;
    let pos_a_old = wit(cs, fi(w.pos_old))?;
    let pos_b_old = wit(cs, fi(w.pos2_old))?;
    let mk_q = witu(cs, w.mk.qptl)?;
    let mk_clamp = witu(cs, w.mk.clamp_bps)?;
    let mk_index = witu(cs, w.mk.index)?;
    let mk_mark = witu(cs, w.mk.mark)?;
    let mk_ts = witu(cs, w.mk.mark_time)?;
    let o_first = &bit(cs, w.o_first)? & &k(Kind::OraclePrice);
    let o_apply = &bit(cs, w.o_apply)? & &k(Kind::OraclePrice);
    let o_n = witu(cs, w.o_n)?;
    let o_ts = witu(cs, w.o_ts)?;
    let o_mark = witu(cs, w.o_mark)?;
    let o_band = witu(cs, w.o_band)?;
    let key_hi = wit(cs, w.key_hi)?;
    let key_lo = wit(cs, w.key_lo)?;
    let market2 = witu(cs, w.market2)?;
    bits_of(cs, &market2, MARKET_BITS)?;
    let mk2 = [
        witu(cs, w.mk2.qptl)?,
        witu(cs, w.mk2.clamp_bps)?,
        witu(cs, w.mk2.index)?,
        witu(cs, w.mk2.mark)?,
        witu(cs, w.mk2.mark_time)?,
    ];
    let tbl2 = wit(cs, w.tbl2)?;
    let q = mk_q.clone();

    let oa_prefix = poseidon::HashPrefixVar::new(
        cs,
        7,
        &[oa.id.clone(), oa.account.clone(), oa.book.clone(), oa.price.clone()],
    )?;
    let oa_h = oa_prefix.finish(cs, &[oa.priority.clone(), oa.remaining.clone(), oa.next.clone()])?;
    let ob_prefix = poseidon::HashPrefixVar::new(
        cs,
        7,
        &[ob.id.clone(), ob.account.clone(), ob.book.clone(), ob.price.clone()],
    )?;
    let ob_h = ob_prefix.finish(cs, &[ob.priority.clone(), ob.remaining.clone(), ob.next.clone()])?;
    let oc_h = oc.hash(cs)?;
    let ob2_next = sel(&inserting, &slot_a, &oa.next)?;
    let oa2_rem = sel(&e(Effect::AmendKeep), &a[4], &(&oa.remaining - &qty))?;
    let use_oa2 = &e(Effect::AmendKeep) | &k(Kind::FillBook);
    let mut upd_st_vec = Vec::with_capacity(5);
    for i in 0..5 {
        upd_st_vec.push(sel(&use_oa2, &oa_prefix.state[i], &ob_prefix.state[i])?);
    }
    let upd_prefix = poseidon::HashPrefixVar {
        state: upd_st_vec.try_into().map_err(|_| SynthesisError::Unsatisfiable)?,
    };
    let o_upd_h = upd_prefix.finish(
        cs,
        &[
            sel(&use_oa2, &oa.priority, &ob.priority)?,
            sel(&use_oa2, &oa2_rem, &ob.remaining)?,
            sel(&use_oa2, &oa.next, &ob2_next)?,
        ],
    )?;
    let key_old_h = hash(cs, &[pk.x.clone(), pk.y.clone(), nonce_old.clone()])?;
    let key_new_h = hash(cs, &[pk.x.clone(), pk.y.clone(), nonce_new.clone()])?;
    let is_inbox = k(Kind::Inbox);
    let inbox_fields = [
        regs.inbox.clone(),
        msg_kind.clone(),
        owner.clone(),
        sub.clone(),
        amount.clone(),
        arg.clone(),
        key_hi.clone(),
        key_lo.clone(),
    ];
    let shared_h8_in: Vec<FV> = inbox_fields
        .iter()
        .zip(&parked)
        .map(|(ib, pk_f)| sel(&is_inbox, ib, pk_f))
        .collect::<R<_>>()?;
    let shared_h8 = hash(cs, &shared_h8_in)?;
    let parked_h = shared_h8.clone();
    let folded_h = shared_h8;
    let is_op = k(Kind::OraclePrice);
    let is_ra = k(Kind::RegAccount);
    let shared_h3 = hash(
        cs,
        &[
            fb(&is_op) * c(nd_zk::txhash::ORACLE_TAG),
            sel(&is_op, &o_ts, &(fb(&is_ra) * &owner))?,
            sel(&is_op, &o_n, &sel(&is_ra, &FV::zero(), &nonce_old)?)?,
        ],
    )?;
    let pos_a_old_raw_h = hash(cs, std::slice::from_ref(&pos_a_old))?;
    let pos_b_old_raw_h = hash(cs, std::slice::from_ref(&pos_b_old))?;
    let outbox_owner = sel(&k(Kind::Debit), &acc_old[1], &owner)?;
    let outbox_next = hash(cs, &[regs.outbox.clone(), outbox_owner, amount.clone()])?;
    let entry_h: Vec<FV> = lads.iter().map(|l| l.entry_hash(cs)).collect::<R<_>>()?;
    let table_old = sel(
        &B::kary_or(&lads.iter().map(|l| l.present.clone()).collect::<Vec<_>>())?,
        &hash(cs, &entry_h)?,
        &FV::zero(),
    )?;
    let lsel: Vec<FV> = (0..LADDER_FIELDS)
        .map(|i| {
            lads.iter()
                .zip(&lad_j)
                .fold(FV::zero(), |acc, (l, s)| acc + &l.f[i] * fb(s))
        })
        .collect();
    let lsel_present = lads
        .iter()
        .zip(&lad_j)
        .fold(FV::zero(), |acc, (l, s)| acc + fb(&l.present) * fb(s));

    let h0 = hash(
        cs,
        &[account.clone(), key_slot.clone(), nonce_new.clone(), n_actions.clone()],
    )?;
    eddsa::enforce_verify_if(cs, &pk, &msg, &sig, &(&auth | &k(Kind::OracleEnd)))?;
    let tx_base = sel(&auth, &h0, &regs.tx_h)?;
    let left_base = sel(&auth, &n_actions, &regs.tx_left)?;
    let tx_msg = sel(&auth, &msg, &regs.tx_msg)?;
    let tx_acc = sel(&auth, &account, &regs.tx_acc)?;
    let mut abs1 = vec![tx_base.clone()];
    abs1.extend(a.iter().cloned());
    let h1 = hash(cs, &abs1)?;
    let mut abs2 = vec![h1.clone()];
    abs2.extend(a2.iter().cloned());
    let h2_full = hash(cs, &abs2)?;
    let h2 = sel(&absorb2, &h2_full, &h1)?;
    let left1 = &left_base - FV::one();
    let left2 = &left1 - fb(&absorb2);
    let action_done = left2.is_zero()?;
    {
        let s = &is_action;
        on(s, &account, &tx_acc)?;
        need(&auth, &regs.tx_left.is_zero()?)?;
        need(&auth, &regs.tk_active.is_zero()?)?;
        need(&auth, &regs.pending_rest.is_zero()?)?;
        need(&(s & &!&auth), &!regs.tx_left.is_zero()?)?;
        need(&absorb2, &!left1.is_zero()?)?;
        range_if(cs, &(&nonce_new - &nonce_old - FV::one()), 64, &auth)?;

        need(&auth, &!pk.x.is_zero()?)?;
        range_if(cs, &(&n_actions - FV::one()), 7, &auth)?;
        at(KEY_U, &auth, &index_of(NS_KEY, &(&account * c(4) + &key_slot)))?;
        on(&auth, &old[KEY_U], &key_old_h)?;
        on(&auth, &new[KEY_U], &key_new_h)?;
        keep(KEY_U, &(s & &!&auth))?;
        on(&(s & &action_done), &h2, &tx_msg)?;
    }

    let s_sign = c(1) - &regs.tk_side * c(2);
    let fill_price = sel(&k(Kind::FillLadder), &FV::zero(), &oa.price)?;
    let mut dcoll = sel(&k(Kind::Credit), &amount, &FV::zero())?;
    let mut dpos = FV::zero();
    let mut dcoll2 = FV::zero();
    let mut dpos2 = FV::zero();

    let tops: Vec<Top> = lads.iter().map(|l| ladder_top(cs, l, &ask, &rpi)).collect::<R<_>>()?;
    let sel_top = {
        let mut exists = B::FALSE;
        let mut price = FV::zero();
        let mut avail = FV::zero();
        let mut rank = FV::zero();
        for (t, j) in tops.iter().zip(&lad_j) {
            exists = &exists | &(&t.exists & j);
            price += &t.price * fb(j);
            avail += &t.avail * fb(j);
            rank += &t.rank * fb(j);
        }
        Top {
            exists,
            price,
            avail,
            rank,
        }
    };
    let ladder_price = sel_top.price.clone();
    let price_for_fill = sel(&k(Kind::FillLadder), &ladder_price, &fill_price)?;

    let mut nr = regs.clone();
    let tx_ops = |nr: &mut RegsVar| -> R<()> {
        nr.tx_acc = sel(&is_action, &tx_acc, &nr.tx_acc)?;
        nr.tx_h = sel(&is_action, &h2, &nr.tx_h)?;
        nr.tx_msg = sel(&is_action, &tx_msg, &nr.tx_msg)?;
        nr.tx_left = sel(&is_action, &left2, &nr.tx_left)?;
        Ok(())
    };
    tx_ops(&mut nr)?;

    for u in 0..UPDATES {
        keep(u, &k(Kind::Noop))?;
    }

    {
        let s = k(Kind::Credit);
        at(0, &s, &index_of(NS_ACCOUNT, &account))?;
        for u in 1..UPDATES {
            keep(u, &s)?;
        }
        let s = k(Kind::RegAccount);
        at(0, &s, &index_of(NS_ACCOUNT, &account))?;
        on(&s, &old[0], &FV::zero())?;
        on(&s, &new[0], &shared_h3)?;
        for u in 1..UPDATES {
            keep(u, &s)?;
        }
        let s = k(Kind::RegKey);
        need(&s, &!pk.x.is_zero()?)?;
        at(0, &s, &index_of(NS_KEY, &(&account * c(4) + &key_slot)))?;
        on(&s, &old[0], &FV::zero())?;
        on(&s, &nonce_new, &FV::zero())?;
        on(&s, &new[0], &key_new_h)?;
        for u in 1..UPDATES {
            keep(u, &s)?;
        }
    }

    let remove = k(Kind::Remove);
    links.enforce(
        cs,
        LinkCheck {
            inserting: &inserting,
            post: &e(Effect::Post),
            remove: &remove,
            counter: &regs.counter,
            book: &book,
            side: [&ask, &rpi],
            market: &market,
            action: &a,
            order_id: &order_id,
            signer: &tx_acc,
            hashes: [&oa_h, &ob_h, &oc_h, &o_upd_h],
            index: &idx,
            old: &old,
            new: &new,
        },
    )?;
    keep(2, &inserting)?;
    nr.counter = sel(&inserting, &(&regs.counter + FV::one()), &nr.counter)?;

    {
        let s = e(Effect::AmendMove);
        on(&s, &a[0], &c(5))?;
        on(&s, &a[1], &market)?;
        on(&s, &a[2], &regs.rm_id)?;
        on(&s, &a[3], &oa.price)?;
        on(&s, &a[4], &oa.remaining)?;
        on(&s, &regs.rm_acc, &tx_acc)?;
        on(&s, &regs.rm_book, &book)?;
        on(&s, &oa.id, &regs.rm_id)?;
        on(&s, &oa.account, &tx_acc)?;
    }

    {
        let s = k(Kind::InsertRem);
        on(&s, &regs.pending_rest, &FV::one())?;
        on(&s, &oa.id, &regs.tk_id)?;
        on(&s, &oa.account, &regs.tk_acc)?;
        on(&s, &market, &regs.tk_market)?;
        on(&s, &fb(&ask), &regs.tk_side)?;
        need(&s, &!&rpi)?;
        on(&s, &oa.price, &regs.tk_limit)?;
        on(&s, &oa.remaining, &regs.tk_rem)?;
        keep(3, &s)?;
        nr.pending_rest = sel(&s, &FV::zero(), &nr.pending_rest)?;
    }

    {
        let s = e(Effect::AmendKeep);
        on(&s, &a[0], &c(5))?;
        on(&s, &a[1], &market)?;
        on(&s, &a[2], &oa.id)?;
        on(&s, &a[3], &oa.price)?;
        on(&s, &oa.account, &tx_acc)?;
        on(&s, &oa.book, &book)?;
        need(&s, &!a[4].is_zero()?)?;
        range_if(cs, &a[4], 64, &s)?;
        range_if(cs, &(&oa.remaining - &a[4]), 64, &s)?;
        at(0, &s, &index_of(NS_ORDER, &slot_a))?;
        on(&s, &old[0], &oa_h)?;
        on(&s, &new[0], &o_upd_h)?;
        keep(1, &s)?;
        keep(2, &s)?;
    }

    {
        let s = e(Effect::Park);
        on(&s, &a[0], &c(1))?;
        on(&s, &a[1], &parked[2])?;
        on(&s, &a[2], &parked[3])?;
        on(&s, &a[3], &parked[4])?;
        on(&s, &a[4], &parked[5])?;
        range_if(cs, &a[5], 2, &s)?;
        need(&s, &!(&a[5] - c(3)).is_zero()?)?;
        let ks = bits_of(cs, &sel(&s, &a[6], &FV::zero())?, 5)?;
        need(&s, &!&ks[2])?;
        on(&s, &parked[6], &(&a[5] + fb(&ks[3]) * c(4) + fb(&ks[4]) * c(8)))?;
        range_if(cs, &parked[3], 1, &s)?;
        range_if(cs, &parked[4], PRICE_BITS, &s)?;
        range_if(cs, &parked[5], 64, &s)?;
        on(&s, &parked[0], &order_id)?;
        on(&s, &parked[1], &tx_acc)?;
        on(&s, &parked[7], &fb(&retail))?;
        on(&s, &market, &parked[2])?;
        at(0, &s, &index_of(NS_PARKED, &oid_low))?;
        on(&s, &old[0], &FV::zero())?;
        on(&s, &new[0], &parked_h)?;
        keep(1, &s)?;
        keep(2, &s)?;
    }

    {
        let s = e(Effect::None);
        keep(0, &s)?;
        keep(1, &s)?;
        keep(2, &s)?;
    }

    let new_entry = {
        let s = e(Effect::LadderSet);
        range_if(cs, &arg, 2, &s)?;
        let tag = c(9) + &market * c(256) + &levels * c(1 << 24) + &arg * c(1 << 32);
        on(&s, &a[0], &tag)?;
        range_if(cs, &levels, 7, &s)?;
        need(&s, &!levels.is_zero()?)?;
        range_if(cs, &(c(64) - &levels), 7, &s)?;
        let n = &lad_new.f;
        on(&s, &n[L_ID], &order_id)?;
        on(&s, &n[L_ACCOUNT], &tx_acc)?;
        on(&s, &n[L_BID_TOP], &a[1])?;
        on(&s, &n[L_ASK_TOP], &a[2])?;
        on(&s, &n[L_STEP], &a[3])?;
        on(&s, &n[L_LEVELS], &levels)?;
        on(&s, &n[L_SIZE], &a[4])?;
        on(&s, &n[L_RPI_BID], &a[5])?;
        on(&s, &n[L_RPI_ASK], &a[6])?;
        on(&s, &n[L_PRIORITY], &(&regs.counter + FV::one()))?;
        for i in [L_BID_LEVEL, L_BID_USED, L_ASK_LEVEL, L_ASK_USED] {
            on(&s, &n[i], &FV::zero())?;
        }
        on(&s, &n[L_RPI_BID_LEFT], &sel(&a[5].is_zero()?, &FV::zero(), &a[7])?)?;
        on(&s, &n[L_RPI_ASK_LEFT], &sel(&a[6].is_zero()?, &FV::zero(), &a[7])?)?;
        on(&s, &n[L_SLOT], &arg)?;

        on(&s, &(&lsel_present * (&lsel[L_SLOT] - &arg)), &FV::zero())?;
        for (l, j) in lads.iter().zip(&lad_j) {
            let other = &(&(&s & &!j) & &l.present) & &l.f[L_ACCOUNT].is_eq(&tx_acc)?;
            need(&other, &!l.f[L_SLOT].is_eq(&arg)?)?;
        }
        let span = (&levels - FV::one()) * &a[3];
        range_if(cs, &a[1], PRICE_BITS, &s)?;
        range_if(cs, &a[2], PRICE_BITS, &s)?;
        range_if(cs, &a[3], PRICE_BITS, &s)?;
        range_if(cs, &a[4], 64, &s)?;
        range_if(cs, &a[5], PRICE_BITS, &s)?;
        range_if(cs, &a[6], PRICE_BITS, &s)?;
        range_if(cs, &a[7], 64, &s)?;
        range_if(cs, &(&a[1] - &span), PRICE_BITS, &(&s & &!a[1].is_zero()?))?;
        range_if(cs, &(&a[2] + &span), PRICE_BITS, &s)?;
        on(&s, &(&lsel_present * (&lsel[L_ACCOUNT] - &tx_acc)), &FV::zero())?;
        nr.counter = sel(&s, &(&regs.counter + FV::one()), &nr.counter)?;

        let lit_used = sel(&ask, &lsel[L_ASK_USED], &lsel[L_BID_USED])? + &qty;
        let level_full = (&lit_used - &lsel[L_SIZE]).is_zero()?;
        let mut cons = lsel.clone();
        let upd = |cons: &mut Vec<FV>, i: usize, v: FV, when: &B| -> R<()> {
            cons[i] = sel(when, &v, &cons[i])?;
            Ok(())
        };
        let lit_ask = &ask & &!&rpi;
        let lit_bid = &!&ask & &!&rpi;
        upd(&mut cons, L_ASK_LEVEL, &lsel[L_ASK_LEVEL] + fb(&level_full), &lit_ask)?;
        upd(
            &mut cons,
            L_ASK_USED,
            sel(&level_full, &FV::zero(), &lit_used)?,
            &lit_ask,
        )?;
        upd(&mut cons, L_BID_LEVEL, &lsel[L_BID_LEVEL] + fb(&level_full), &lit_bid)?;
        upd(
            &mut cons,
            L_BID_USED,
            sel(&level_full, &FV::zero(), &lit_used)?,
            &lit_bid,
        )?;
        upd(&mut cons, L_RPI_ASK_LEFT, &lsel[L_RPI_ASK_LEFT] - &qty, &(&ask & &rpi))?;
        upd(
            &mut cons,
            L_RPI_BID_LEFT,
            &lsel[L_RPI_BID_LEFT] - &qty,
            &(&!&ask & &rpi),
        )?;
        let is_fl = k(Kind::FillLadder);
        let lad_next_fields: Vec<FV> = cons
            .iter()
            .zip(&lad_new.f)
            .map(|(cf, sf)| sel(&is_fl, cf, sf))
            .collect::<R<_>>()?;
        let h_lad_next = hash(cs, &lad_next_fields)?;
        sel(&(&s | &is_fl), &h_lad_next, &FV::zero())?
    };
    let entry_new: Vec<FV> = entry_h
        .iter()
        .zip(&lad_j)
        .map(|(h, j)| sel(j, &new_entry, h))
        .collect::<R<_>>()?;
    let all_zero = entry_new.iter().map(|h| h.is_zero()).collect::<R<Vec<_>>>()?;
    let table_new = sel(&B::kary_and(&all_zero)?, &FV::zero(), &hash(cs, &entry_new)?)?;
    let mkt_old_h = hash(
        cs,
        &[
            mk_q.clone(),
            mk_clamp.clone(),
            mk_index.clone(),
            mk_mark.clone(),
            mk_ts.clone(),
            table_old.clone(),
        ],
    )?;
    let op = k(Kind::OraclePrice);
    let ts_used = sel(&o_first, &o_ts, &regs.or_ts)?;
    let (new_index, new_mark, new_ts) = (
        sel(&o_apply, &price_w, &mk_index)?,
        sel(&o_apply, &o_mark, &mk_mark)?,
        sel(&o_apply, &ts_used, &mk_ts)?,
    );
    let table_next = sel(&op, &table_old, &table_new)?;
    let is_dc = k(Kind::DebitCheck);
    let mkt_new_fields = [mk_q.clone(), mk_clamp.clone(), new_index, new_mark, new_ts, table_next];
    let mk2_fields = [
        mk2[0].clone(),
        mk2[1].clone(),
        mk2[2].clone(),
        mk2[3].clone(),
        mk2[4].clone(),
        tbl2.clone(),
    ];
    let shared_h6_in: Vec<FV> = mkt_new_fields
        .iter()
        .zip(&mk2_fields)
        .map(|(a, b)| sel(&is_dc, b, a))
        .collect::<R<_>>()?;
    let shared_h6 = hash(cs, &shared_h6_in)?;
    let mkt_new_h = shared_h6.clone();
    let mk2_h = shared_h6;
    {
        let s = &(&(&(&e(Effect::LadderSet) | &k(Kind::LadderClear)) | &k(Kind::FillLadder)) | &op);
        at(0, s, &index_of(NS_MARKET, &market))?;
        on(s, &old[0], &mkt_old_h)?;
        on(s, &new[0], &mkt_new_h)?;
        let lc = k(Kind::LadderClear);
        on(&lc, &lsel_present, &FV::one())?;
        for u in 1..UPDATES {
            keep(u, &lc)?;
        }
        keep(1, &e(Effect::LadderSet))?;
        keep(2, &e(Effect::LadderSet))?;
    }

    {
        let s = remove;
        keep(2, &s)?;
        keep(3, &s)?;
        nr.rm_id = sel(&s, &oa.id, &nr.rm_id)?;
        nr.rm_acc = sel(&s, &oa.account, &nr.rm_acc)?;
        nr.rm_book = sel(&s, &oa.book, &nr.rm_book)?;
    }

    {
        let s = k(Kind::TakerBegin);
        need(&s, &regs.tk_active.is_zero()?)?;
        need(&s, &regs.pending_rest.is_zero()?)?;
        need(&s, &regs.tx_left.is_zero()?)?;
        on(&s, &parked[0], &order_id)?;
        at(0, &s, &index_of(NS_PARKED, &oid_low))?;
        on(&s, &old[0], &parked_h)?;
        on(&s, &new[0], &FV::zero())?;
        for u in 1..UPDATES {
            keep(u, &s)?;
        }
        nr.tk_active = sel(&s, &FV::one(), &nr.tk_active)?;
        nr.tk_id = sel(&s, &parked[0], &nr.tk_id)?;
        nr.tk_acc = sel(&s, &parked[1], &nr.tk_acc)?;
        nr.tk_market = sel(&s, &parked[2], &nr.tk_market)?;
        nr.tk_side = sel(&s, &parked[3], &nr.tk_side)?;
        nr.tk_limit = sel(&s, &parked[4], &nr.tk_limit)?;
        nr.tk_rem = sel(&s, &parked[5], &nr.tk_rem)?;
        nr.tk_retail = sel(&s, &parked[7], &nr.tk_retail)?;
        nr.tk_fills = sel(&s, &FV::zero(), &nr.tk_fills)?;
        nr.tk_dcoll = sel(&s, &FV::zero(), &nr.tk_dcoll)?;
        nr.tk_dpos = sel(&s, &FV::zero(), &nr.tk_dpos)?;
        let tb = bits_of(cs, &sel(&s, &parked[6], &FV::zero())?, 4)?;
        let (mkt, red) = (&s & &tb[2], &s & &tb[3]);
        nr.tk_tif = sel(&s, &(fb(&tb[0]) + fb(&tb[1]) * c(2)), &nr.tk_tif)?;
        range_if(cs, &exec_limit, PRICE_BITS, &mkt)?;
        nr.tk_limit = sel(&mkt, &exec_limit, &nr.tk_limit)?;
        need(&red, &!qty.is_zero()?)?;
        range_if(cs, &(&parked[5] - &qty), 64, &red)?;
        nr.tk_rem = sel(&red, &qty, &nr.tk_rem)?;
        nr.tk_reduce = sel(&s, &fb(&tb[3]), &nr.tk_reduce)?;
        nr.tk_sys = sel(&s, &FV::zero(), &nr.tk_sys)?;
    }

    {
        let s = k(Kind::SysBegin);
        need(&s, &regs.tk_active.is_zero()?)?;
        need(&s, &regs.pending_rest.is_zero()?)?;
        need(&s, &regs.tx_left.is_zero()?)?;
        need(&s, &!&rpi)?;
        range_if(cs, &price_w, PRICE_BITS, &s)?;
        range_if(cs, &qty, 64, &s)?;
        need(&s, &!qty.is_zero()?)?;
        for u in 0..UPDATES {
            keep(u, &s)?;
        }
        nr.tk_active = sel(&s, &FV::one(), &nr.tk_active)?;
        nr.tk_id = sel(&s, &order_id, &nr.tk_id)?;
        nr.tk_acc = sel(&s, &account, &nr.tk_acc)?;
        nr.tk_market = sel(&s, &market, &nr.tk_market)?;
        nr.tk_side = sel(&s, &fb(&ask), &nr.tk_side)?;
        nr.tk_limit = sel(&s, &price_w, &nr.tk_limit)?;
        nr.tk_rem = sel(&s, &qty, &nr.tk_rem)?;
        nr.tk_tif = sel(&s, &FV::one(), &nr.tk_tif)?;
        nr.tk_retail = sel(&s, &FV::zero(), &nr.tk_retail)?;
        nr.tk_fills = sel(&s, &FV::zero(), &nr.tk_fills)?;
        nr.tk_dcoll = sel(&s, &FV::zero(), &nr.tk_dcoll)?;
        nr.tk_dpos = sel(&s, &FV::zero(), &nr.tk_dpos)?;
        nr.tk_reduce = sel(&s, &FV::one(), &nr.tk_reduce)?;
        nr.tk_sys = sel(&s, &FV::one(), &nr.tk_sys)?;
    }

    {
        let s = op.clone();
        let nf = &s & &!&o_first;
        need(&o_first, &regs.or_active.is_zero()?)?;
        on(&o_first, &regs.or_left, &FV::zero())?;
        on(&nf, &regs.or_active, &FV::one())?;
        let left0 = sel(&o_first, &o_n, &regs.or_left)?;
        need(&s, &!left0.is_zero()?)?;
        range_if(cs, &o_n, 8, &o_first)?;
        let h_base = sel(&o_first, &shared_h3, &regs.or_h)?;
        let h_new = hash(cs, &[h_base, market.clone(), price_w.clone()])?;
        range_if(cs, &price_w, PRICE_BITS, &s)?;
        need(&s, &!price_w.is_zero()?)?;
        nr.or_active = sel(&s, &FV::one(), &nr.or_active)?;
        nr.or_left = sel(&s, &(&left0 - FV::one()), &nr.or_left)?;
        nr.or_h = sel(&s, &h_new, &nr.or_h)?;
        nr.or_ts = sel(&s, &ts_used, &nr.or_ts)?;
        let ap = &o_apply;
        range_if(cs, &o_band, 48, ap)?;
        let rem = &price_w * &mk_clamp - &o_band * c(10_000);
        range_if(cs, &rem, 14, ap)?;
        range_if(cs, &(c(9_999) - &rem), 14, ap)?;
        range_if(cs, &o_mark, PRICE_BITS, ap)?;
        need(ap, &!o_mark.is_zero()?)?;
        range_if(cs, &(&price_w + &o_band - &o_mark), PRICE_BITS + 1, ap)?;
        let below = lt_if(cs, &price_w, &o_band, PRICE_BITS + 1, ap)?;
        range_if(cs, &(&o_mark + &o_band - &price_w), PRICE_BITS + 1, &(ap & &!&below))?;
        range_if(cs, &(&ts_used - &mk_ts - FV::one()), 64, ap)?;
    }
    {
        let s = k(Kind::OracleEnd);
        on(&s, &regs.or_active, &FV::one())?;
        on(&s, &regs.or_left, &FV::zero())?;
        on(&s, &pk.x, &regs.oracle_x)?;
        on(&s, &pk.y, &regs.oracle_y)?;
        on(&s, &msg, &regs.or_h)?;
        nr.or_active = sel(&s, &FV::zero(), &nr.or_active)?;
        nr.or_h = sel(&s, &FV::zero(), &nr.or_h)?;
        nr.or_ts = sel(&s, &FV::zero(), &nr.or_ts)?;
        for u in 0..UPDATES {
            keep(u, &s)?;
        }
    }
    {
        let free = &(&k(Kind::Noop) | &op) | &k(Kind::OracleEnd);
        need(&!&free, &regs.or_active.is_zero()?)?;
    }

    let fills = &k(Kind::FillBook) | &k(Kind::FillLadder);
    let taking = &fills | &k(Kind::TakerEnd);
    {
        on(&taking, &regs.tk_active, &FV::one())?;
        on(&taking, &market, &regs.tk_market)?;
        on(&taking, &fb(&ask), &(c(1) - &regs.tk_side))?;
        on(&(&fills & &rpi), &regs.tk_retail, &FV::one())?;
        need(&k(Kind::TakerEnd), &!&rpi)?;
        let maker_avail = sel(&k(Kind::FillLadder), &sel_top.avail, &oa.remaining)?;
        need(&fills, &!qty.is_zero()?)?;
        range_if(cs, &(&regs.tk_rem - &qty), 64, &fills)?;
        range_if(cs, &(&maker_avail - &qty), 64, &fills)?;

        let taker_bid = regs.tk_side.is_zero()?;
        let slack = sel(
            &taker_bid,
            &(&regs.tk_limit - &price_for_fill),
            &(&price_for_fill - &regs.tk_limit),
        )?;
        range_if(cs, &slack, PRICE_BITS, &fills)?;
        {
            let sys = &fills & &!regs.tk_sys.is_zero()?;
            need(&sys, &!mk_mark.is_zero()?)?;
            let below = lt_if(cs, &price_for_fill, &mk_mark, PRICE_BITS, &sys)?;
            let dist = sel(&below, &(&mk_mark - &price_for_fill), &(&price_for_fill - &mk_mark))?;
            let room = &mk_mark * c(SYS_FILL_BAND_BPS) - dist * c(10_000);
            range_if(cs, &room, PRICE_BITS + 16, &sys)?;
        }
        let pq = &price_for_fill * &qty * &q;
        nr.tk_rem = sel(&fills, &(&regs.tk_rem - &qty), &nr.tk_rem)?;
        nr.tk_fills = sel(&fills, &(&regs.tk_fills + FV::one()), &nr.tk_fills)?;
        nr.tk_dcoll = sel(&fills, &(&regs.tk_dcoll - &s_sign * &pq), &nr.tk_dcoll)?;
        nr.tk_dpos = sel(&fills, &(&regs.tk_dpos + &s_sign * &qty), &nr.tk_dpos)?;
        dcoll = sel(&fills, &(&s_sign * &pq), &dcoll)?;
        dpos = sel(&fills, &(FV::zero() - &s_sign * &qty), &dpos)?;
        let te = k(Kind::TakerEnd);
        dcoll = sel(&te, &regs.tk_dcoll, &dcoll)?;
        dpos = sel(&te, &regs.tk_dpos, &dpos)?;
    }

    {
        let s = k(Kind::FillBook);
        need(&s, &!slot_a.is_zero()?)?;
        at(1, &s, &index_of(NS_HEAD, &book))?;
        on(&s, &old[1], &slot_a)?;
        on(&s, &oa.book, &book)?;
        at(0, &s, &index_of(NS_ORDER, &slot_a))?;
        on(&s, &old[0], &oa_h)?;
        let full = (&oa.remaining - &qty).is_zero()?;
        on(&(&s & &full), &new[0], &FV::zero())?;
        on(&(&s & &full), &new[1], &oa.next)?;
        on(&(&s & &!&full), &new[0], &o_upd_h)?;
        keep(1, &(&s & &!&full))?;
        let r_head = rank_var(&ask, &oa.price, &oa.priority)?;
        for t in &tops {
            let cond = &s & &t.exists;
            need(&cond, &lt_if(cs, &r_head, &t.rank, RANK_BITS, &cond)?)?;
        }
        at(2, &s, &index_of(NS_ACCOUNT, &oa.account))?;
        at(3, &s, &pos_index_of(&oa.account, &market))?;
        at(4, &s, &index_of(NS_MARKET, &market))?;
        on(&s, &old[4], &mkt_old_h)?;
        keep(4, &s)?;
    }

    {
        let s = k(Kind::FillLadder);
        on(&s, &lsel_present, &FV::one())?;
        need(&s, &sel_top.exists)?;
        for (t, j) in tops.iter().zip(&lad_j) {
            let cond = &(&s & &!j) & &t.exists;
            need(&cond, &lt_if(cs, &sel_top.rank, &t.rank, RANK_BITS, &cond)?)?;
        }
        at(4, &s, &index_of(NS_HEAD, &book))?;
        on(&s, &old[4], &head)?;
        let has_head = !head.is_zero()?;
        let sh = &s & &has_head;
        at(2, &sh, &index_of(NS_ORDER, &head))?;
        on(&sh, &old[2], &oc_h)?;
        on(&sh, &oc.book, &book)?;
        need(
            &sh,
            &lt_if(
                cs,
                &sel_top.rank,
                &rank_var(&ask, &oc.price, &oc.priority)?,
                RANK_BITS,
                &sh,
            )?,
        )?;
        keep(2, &s)?;
        at(3, &s, &index_of(NS_ACCOUNT, &lsel[L_ACCOUNT]))?;
        at(1, &s, &pos_index_of(&lsel[L_ACCOUNT], &market))?;
    }

    {
        let s = k(Kind::TakerEnd);
        at(4, &s, &index_of(NS_HEAD, &book))?;
        on(&s, &old[4], &head)?;
        let has_head = !head.is_zero()?;
        let sh = &s & &has_head;
        at(1, &sh, &index_of(NS_ORDER, &head))?;
        on(&sh, &old[1], &oc_h)?;
        on(&sh, &oc.book, &book)?;
        keep(1, &s)?;
        at(2, &s, &index_of(NS_MARKET, &market))?;
        on(&s, &old[2], &mkt_old_h)?;
        keep(2, &s)?;
        at(3, &s, &index_of(NS_ACCOUNT, &regs.tk_acc))?;
        at(0, &s, &pos_index_of(&regs.tk_acc, &market))?;
        let taker_bid = regs.tk_side.is_zero()?;
        let crosses = |p: &FV| -> R<B> {
            let beyond = B::conditionally_select(
                &taker_bid,
                &lt_if(cs, &regs.tk_limit, p, PRICE_BITS, &s)?,
                &lt_if(cs, p, &regs.tk_limit, PRICE_BITS, &s)?,
            )?;
            Ok(!beyond)
        };

        let sys = &s & &!regs.tk_sys.is_zero()?;
        let head_cross = &(&has_head & &crosses(&oc.price)?) & &within_band(cs, &oc.price, &mk_mark, &sys)?;
        let lad_cross: Vec<B> = tops
            .iter()
            .map(|t| Ok(&(&t.exists & &crosses(&t.price)?) & &within_band(cs, &t.price, &mk_mark, &sys)?))
            .collect::<R<_>>()?;
        let open = &s & &!regs.tk_rem.is_zero()?;
        let normal = &open & &end_flag[END_NORMAL as usize];
        need(&normal, &!&head_cross)?;
        for x in &lad_cross {
            need(&normal, &!x)?;
        }
        let own_head = &head_cross & &oc.account.is_eq(&regs.tk_acc)?;
        let own_lad: Vec<B> = lad_cross
            .iter()
            .zip(&lads)
            .map(|(x, l)| Ok(x & &l.f[L_ACCOUNT].is_eq(&regs.tk_acc)?))
            .collect::<R<_>>()?;
        let mut any_own = own_head;
        for o in &own_lad {
            any_own = &any_own | o;
        }
        need(&(&s & &end_flag[END_STP as usize]), &any_own)?;
        on(&(&s & &end_flag[END_FOK as usize]), &regs.tk_tif, &c(2))?;

        need(
            &(&s & &(&regs.tk_tif - c(2)).is_zero()?),
            &(&regs.tk_rem.is_zero()? | &regs.tk_fills.is_zero()?),
        )?;
        on(&(&s & &end_flag[END_FOK as usize]), &regs.tk_fills, &FV::zero())?;
        on(&(&s & &end_flag[END_VOID as usize]), &regs.tk_fills, &FV::zero())?;
        on(
            &(&s & &end_flag[END_FILL_LIMIT as usize]),
            &regs.tk_fills,
            &c(FILL_LIMIT),
        )?;
        let sr = &s & &rest;
        on(&sr, &regs.tk_tif, &FV::zero())?;
        need(&sr, &!regs.tk_rem.is_zero()?)?;
        need(&sr, &end_flag[END_NORMAL as usize])?;
        {
            let cond = &s & &!regs.tk_reduce.is_zero()?;
            let before = pos_a_old.clone();
            let after = &before + &regs.tk_dpos;
            let shifted = sel(&cond, &(&before + FV::constant(f(1u64 << 63))), &FV::zero())?;
            let nonneg = bits_of(cs, &shifted, 64)?[63].clone();
            let up = &cond & &nonneg;
            let down = &cond & &!&nonneg;
            range_if(cs, &after, 63, &up)?;
            range_if(cs, &(&before - &after), 63, &up)?;
            range_if(cs, &(FV::zero() - &after), 63, &down)?;
            range_if(cs, &(&after - &before), 63, &down)?;
        }
        nr.tk_reduce = sel(&s, &FV::zero(), &nr.tk_reduce)?;
        nr.tk_sys = sel(&s, &FV::zero(), &nr.tk_sys)?;
        nr.pending_rest = sel(&s, &fb(&rest), &nr.pending_rest)?;
        nr.tk_active = sel(&s, &FV::zero(), &nr.tk_active)?;
        nr.tk_dcoll = sel(&s, &FV::zero(), &nr.tk_dcoll)?;
        nr.tk_dpos = sel(&s, &FV::zero(), &nr.tk_dpos)?;
    }

    nr.minted = sel(&k(Kind::Credit), &(&regs.minted + &amount), &nr.minted)?;
    if !dev {
        for kd in [Kind::Credit, Kind::RegAccount, Kind::RegKey] {
            k(kd).enforce_equal(&B::FALSE)?;
        }
    }

    let (deposit, create, revoke) = {
        let s = k(Kind::Inbox);
        nr.inbox = sel(&s, &folded_h, &nr.inbox)?;
        range_if(cs, &amount, 64, &s)?;
        let dep_kind = &s & &(&msg_kind - FV::one()).is_zero()?;

        let refund = &bit(cs, w.refund)? & &dep_kind;
        need(&refund, &!owner.is_zero()?)?;

        nr.outbox = sel(&(&refund & &!amount.is_zero()?), &outbox_next, &nr.outbox)?;
        let dep = &dep_kind & &!&refund;
        at(0, &dep, &index_of(NS_ACCOUNT, &account))?;
        on(&dep, &acc_old[1], &owner)?;
        dcoll = sel(&dep, &amount, &dcoll)?;
        keep(0, &(&s & &!&dep))?;
        let create = &bit(cs, w.create)? & &dep;
        on(&create, &old[0], &FV::zero())?;
        for (i, x) in acc_old.iter().enumerate() {
            if i != 1 {
                on(&create, x, &FV::zero())?;
            }
        }
        let addkey = &bit(cs, w.addkey)? & &dep;
        let hi_bits = bits_of(cs, &sel(&addkey, &key_hi, &FV::zero())?, 128)?;
        let lo_bits = bits_of(cs, &sel(&addkey, &key_lo, &FV::zero())?, 128)?;
        let mut ybits = vec![B::FALSE; 256];
        for (j, b) in lo_bits.iter().chain(hi_bits.iter()).enumerate() {
            ybits[8 * (31 - j / 8) + j % 8] = b.clone();
        }
        let x_neg = ybits[255].clone();
        on(&addkey, &B::le_bits_to_fp(&ybits[..255])?, &pk.y)?;
        let x_abs = sel(&x_neg, &(FV::zero() - &pk.x), &pk.x)?;
        sel(&addkey, &x_abs, &FV::zero())?.enforce_smaller_or_equal_than_mod_minus_one_div_two()?;
        need(&(&addkey & &x_neg), &!pk.x.is_zero()?)?;

        need(&addkey, &!pk.x.is_zero()?)?;
        at(1, &addkey, &index_of(NS_KEY, &(&account * c(4) + &key_slot)))?;

        let revoked_h = shared_h3.clone();
        let rekey = &bit(cs, w.rekey)? & &addkey;
        let fresh = &addkey & &!&rekey;
        on(&fresh, &old[1], &FV::zero())?;
        on(&fresh, &nonce_new, &FV::zero())?;
        on(&rekey, &old[1], &revoked_h)?;
        on(&rekey, &nonce_new, &nonce_old)?;
        on(&addkey, &new[1], &key_new_h)?;

        let revoke = &(&s & &(&msg_kind - c(nd_types::InboxKind::RevokeKey as u64)).is_zero()?) & &bit(cs, w.revoke)?;
        range_if(cs, &arg, 2, &revoke)?;
        on(&revoke, &key_slot, &arg)?;
        at(0, &revoke, &index_of(NS_ACCOUNT, &account))?;
        on(&revoke, &acc_old[1], &owner)?;
        at(1, &revoke, &index_of(NS_KEY, &(&account * c(4) + &key_slot)))?;
        need(&revoke, &!pk.x.is_zero()?)?;
        on(&revoke, &old[1], &key_old_h)?;
        on(&revoke, &new[1], &revoked_h)?;
        keep(1, &(&s & &!&(&addkey | &revoke)))?;
        for u in 2..UPDATES {
            keep(u, &s)?;
        }
        (dep, create, revoke)
    };

    {
        let s = k(Kind::DebitCheck);

        for (sk, r) in [(&s, &regs.tk_active), (&s, &regs.pending_rest), (&s, &regs.tx_left)] {
            need(sk, &r.is_zero()?)?;
        }
        let two = &bit(cs, w.two)? & &s;
        keep(0, &s)?;
        need(&s, &!pos_a_old.is_zero()?)?;
        need(&s, &!mk_mark.is_zero()?)?;
        at(1, &s, &pos_index_of(&account, &market))?;
        on(&s, &old[1], &pos_a_old_raw_h)?;
        at(2, &s, &index_of(NS_MARKET, &market))?;
        on(&s, &old[2], &mkt_old_h)?;
        need(&two, &!pos_b_old.is_zero()?)?;
        need(&two, &!mk2[3].is_zero()?)?;
        need(&two, &lt_if(cs, &market, &market2, MARKET_BITS, &two)?)?;
        at(3, &two, &pos_index_of(&account, &market2))?;
        on(&two, &old[3], &pos_b_old_raw_h)?;
        at(4, &two, &index_of(NS_MARKET, &market2))?;
        on(&two, &old[4], &mk2_h)?;
        for u in 0..UPDATES {
            keep(u, &s)?;
        }
        let cont = &regs.dc_acc.is_eq(&account)? & &!regs.dc_n.is_zero()?;
        let base_n = sel(&cont, &regs.dc_n, &FV::zero())?;
        let base_next = sel(&cont, &regs.dc_next, &FV::zero())?;
        let base_sum = sel(&cont, &regs.dc_sum, &FV::zero())?;
        range_if(cs, &(&market - &base_next), MARKET_BITS + 1, &s)?;
        let value = &pos_a_old * &mk_mark * &mk_q + fb(&two) * (&pos_b_old * &mk2[3] * &mk2[0]);
        nr.dc_acc = sel(&s, &account, &nr.dc_acc)?;
        nr.dc_n = sel(&s, &(base_n + FV::one() + fb(&two)), &nr.dc_n)?;
        nr.dc_next = sel(&s, &(sel(&two, &market2, &market)? + FV::one()), &nr.dc_next)?;
        nr.dc_sum = sel(&s, &(base_sum + value), &nr.dc_sum)?;
    }

    {
        let s = k(Kind::Debit);
        at(0, &s, &index_of(NS_ACCOUNT, &account))?;
        range_if(cs, &amount, 64, &s)?;
        need(&s, &!is_sys(&account)?)?;
        need(&s, &!acc_old[1].is_zero()?)?;
        for r in [&regs.tk_active, &regs.pending_rest, &regs.tx_left] {
            need(&s, &r.is_zero()?)?;
        }
        dcoll = sel(&s, &(FV::zero() - &amount), &dcoll)?;
        nr.outbox = sel(&s, &outbox_next, &nr.outbox)?;
        for u in 1..UPDATES {
            keep(u, &s)?;
        }
    }

    let pair = &k(Kind::Transfer) | &k(Kind::PosMove);
    {
        at(0, &pair, &index_of(NS_ACCOUNT, &account))?;
        at(1, &pair, &index_of(NS_ACCOUNT, &account2))?;
        signed_range_if(cs, &amount_s, &pair)?;
        let pm = k(Kind::PosMove);
        at(2, &pm, &pos_index_of(&account, &market))?;
        at(3, &pm, &pos_index_of(&account2, &market))?;
        at(4, &pm, &index_of(NS_MARKET, &market))?;
        on(&pm, &old[4], &mkt_old_h)?;
        keep(4, &pm)?;
        for u in 2..UPDATES {
            keep(u, &k(Kind::Transfer))?;
        }
        let sys_a = is_sys(&account)?;
        let sys_b = is_sys(&account2)?;
        let t = k(Kind::Transfer);
        need(&t, &(&sys_a | &sys_b))?;
        dcoll = sel(&t, &amount_s, &dcoll)?;
        dcoll2 = sel(&t, &(FV::zero() - &amount_s), &dcoll2)?;
        let p = k(Kind::PosMove);
        range_if(cs, &price_w, PRICE_BITS, &p)?;
        need(&p, &!mk_mark.is_zero()?)?;

        {
            let to_sys = &p & &sys_b;
            on(&to_sys, &price_w, &mk_mark)?;
            let adl = &p & &!&sys_b;
            let long = bits_of(
                cs,
                &sel(&adl, &(&pos_a_old + FV::constant(f(1u64 << 63))), &FV::zero())?,
                64,
            )?[63]
                .clone();
            let up = sel(&long, &(&price_w - &mk_mark), &(&mk_mark - &price_w))?;
            range_if(cs, &up, PRICE_BITS, &adl)?;
            need(&adl, &within_band(cs, &price_w, &mk_mark, &adl)?)?;
        }
        let cash = &amount_s * &price_w * &q;
        dcoll = sel(&p, &cash, &dcoll)?;
        dpos = sel(&p, &(FV::zero() - &amount_s), &dpos)?;
        dcoll2 = sel(&p, &(FV::zero() - &cash), &dcoll2)?;
        dpos2 = sel(&p, &amount_s, &dpos2)?;
        need(&p, &!&sys_a)?;

        need(
            &(&p & &sys_b),
            &account2.is_eq(&c(nd_types::NLPV_LIQUIDATOR_ACCOUNT as u64))?,
        )?;
        let adl = &p & &!&sys_b;
        for (o, d, cond) in [
            (pos_a_old.clone(), FV::zero() - &amount_s, p.clone()),
            (pos_b_old.clone(), amount_s.clone(), adl.clone()),
        ] {
            let o = sel(&cond, &o, &FV::zero())?;
            let n = &o + sel(&cond, &d, &FV::zero())?;
            let nonneg = bits_of(cs, &(&o + FV::constant(f(1u64 << 63))), 64)?[63].clone();
            let sgn = sel(&nonneg, &FV::one(), &(FV::zero() - FV::one()))?;
            bits_of(cs, &(&sgn * &n), 63)?;
            bits_of(cs, &(&sgn * (&o - &n)), 63)?;
        }
    }

    {
        let flat = |x: &FV| x.is_zero();
        let leaf_with = |x: &FV, h: &FV| -> R<FV> { sel(&flat(x)?, &FV::zero(), h) };
        let leaf = |x: &FV| -> R<FV> { leaf_with(x, &hash(cs, std::slice::from_ref(x))?) };
        let open = |before: &FV, after: &FV| -> R<FV> { Ok(fb(&!flat(after)?) - fb(&!flat(before)?)) };
        let pos_a_new = &pos_a_old + &dpos;
        let pos_b_new = &pos_b_old + &dpos2;
        let (pa_old_h, pa_new_h) = (leaf_with(&pos_a_old, &pos_a_old_raw_h)?, leaf(&pos_a_new)?);
        let (pb_old_h, pb_new_h) = (leaf_with(&pos_b_old, &pos_b_old_raw_h)?, leaf(&pos_b_new)?);
        let mut acc_new = acc_old.clone();
        acc_new[0] = &acc_old[0] + &dcoll;

        {
            let d = k(Kind::Debit);
            let flat = acc_old[2].is_zero()?;
            let shown = &regs.dc_acc.is_eq(&account)? & &regs.dc_n.is_eq(&acc_old[2])?;
            need(&d, &(&flat | &shown))?;
            let value = sel(&flat, &FV::zero(), &regs.dc_sum)?;
            range_if(cs, &(&acc_new[0] + value), 160, &d)?;
        }
        acc_new[2] = &acc_old[2] + open(&pos_a_old, &pos_a_new)?;
        let mut acc2_new = acc2_old.clone();
        acc2_new[0] = &acc2_old[0] + &dcoll2;
        acc2_new[2] = &acc2_old[2] + open(&pos_b_old, &pos_b_new)?;
        let acc_old_h = hash(cs, &acc_old)?;
        let acc_new_h = hash(cs, &acc_new)?;
        let u0 = &(&(&k(Kind::Credit) | &deposit) | &k(Kind::Debit)) | &pair;
        on(&(&u0 & &!&create), &old[0], &acc_old_h)?;

        on(&revoke, &old[0], &acc_old_h)?;
        on(&u0, &new[0], &acc_new_h)?;
        for (u, kd) in [(2, Kind::FillBook), (3, Kind::FillLadder), (3, Kind::TakerEnd)] {
            on(&k(kd), &old[u], &acc_old_h)?;
            on(&k(kd), &new[u], &acc_new_h)?;
        }
        for (u, kd) in [
            (3, Kind::FillBook),
            (1, Kind::FillLadder),
            (0, Kind::TakerEnd),
            (2, Kind::PosMove),
        ] {
            on(&k(kd), &old[u], &pa_old_h)?;
            on(&k(kd), &new[u], &pa_new_h)?;
        }
        let pm = k(Kind::PosMove);
        on(&pm, &old[3], &pb_old_h)?;
        on(&pm, &new[3], &pb_new_h)?;
        let acc2_old_h = hash(cs, &acc2_old)?;
        let acc2_new_h = hash(cs, &acc2_new)?;
        on(&pair, &old[1], &acc2_old_h)?;
        on(&pair, &new[1], &acc2_new_h)?;
    }

    {
        let or = |xs: &[&B]| -> B {
            let mut acc = B::FALSE;
            for x in xs {
                acc = &acc | *x;
            }
            acc
        };
        let (post, keepm, set, park) = (
            &e(Effect::Post) | &e(Effect::AmendMove),
            e(Effect::AmendKeep),
            e(Effect::LadderSet),
            e(Effect::Park),
        );
        let (fb_, fl, te, pm) = (
            k(Kind::FillBook),
            k(Kind::FillLadder),
            k(Kind::TakerEnd),
            k(Kind::PosMove),
        );
        let u0 = or(&[
            &op,
            &k(Kind::Credit),
            &k(Kind::RegAccount),
            &k(Kind::RegKey),
            &post,
            &keepm,
            &set,
            &park,
            &k(Kind::Remove),
            &k(Kind::LadderClear),
            &k(Kind::TakerBegin),
            &fb_,
            &fl,
            &te,
            &k(Kind::Inbox),
            &k(Kind::Debit),
            &k(Kind::Transfer),
            &pm,
            &k(Kind::InsertRem),
        ]);
        let u1 = or(&[
            &post,
            &k(Kind::Remove),
            &fb_,
            &fl,
            &k(Kind::Inbox),
            &k(Kind::Transfer),
            &pm,
            &k(Kind::InsertRem),
        ]);
        let u2 = or(&[&fb_, &pm]);
        let u3 = or(&[&fb_, &fl, &te, &pm, &auth]);
        for (u, may) in [u0, u1, u2, u3].iter().enumerate() {
            keep(u, &!may)?;
        }
    }

    {
        let hold = &(&k(Kind::Noop) | &k(Kind::Action)) | &k(Kind::DebitCheck);
        nr.dc_acc = sel(&hold, &nr.dc_acc, &FV::zero())?;
        nr.dc_n = sel(&hold, &nr.dc_n, &FV::zero())?;
        nr.dc_next = sel(&hold, &nr.dc_next, &FV::zero())?;
        nr.dc_sum = sel(&hold, &nr.dc_sum, &FV::zero())?;
    }

    let code = (0..KINDS).fold(FV::zero(), |acc, i| acc + fb(&kind[i]) * c(i as u64 * 8))
        + (0..EFFECTS).fold(FV::zero(), |acc, i| acc + fb(&eff[i]) * c(i as u64));
    nr.ops = hash(cs, &[regs.ops.clone(), code, root.clone()])?;
    Ok((nr, root))
}

fn witu_f(cs: &Cs, x: F) -> R<FV> {
    wit(cs, x)
}

#[derive(Clone)]
pub struct BatchCircuit {
    pub root_in: F,
    pub regs_in: Regs,
    pub slots: Vec<SlotWitness>,
    pub root_out: F,
    pub regs_out: Regs,
    pub quote: bool,
    pub dev: bool,
}

pub fn quote_op(w: &SlotWitness) -> bool {
    let order = matches!(
        (w.kind, w.effect),
        (Kind::Action, Effect::Post) | (Kind::Remove, Effect::None)
    );
    let supported = order
        || matches!(
            (w.kind, w.effect),
            (Kind::Noop | Kind::LadderClear, Effect::None) | (Kind::Action, Effect::None | Effect::LadderSet)
        );
    let second = if order { 1 } else { UPDATES - 2 };
    supported
        && !(order && w.auth)
        && w.leaves.len() == UPDATES
        && w.leaves
            .iter()
            .enumerate()
            .all(|(i, l)| l.path.len() == LEVELS && (i == 0 || i == second || l.old == l.new))
}

impl BatchCircuit {
    pub fn public_inputs(&self) -> Vec<F> {
        vec![
            self.root_in,
            self.regs_in.hash(),
            self.root_out,
            self.regs_out.hash(),
            self.regs_in.inbox,
            self.regs_out.inbox,
            self.regs_in.outbox,
            self.regs_out.outbox,
        ]
    }

    pub fn synthesize_assignment(&self) -> R<Vec<F>> {
        use ark_relations::gr1cs::{ConstraintSystem, OptimizationGoal, SynthesisMode};
        use rayon::prelude::*;

        let make_cs = || {
            let cs = ConstraintSystem::<F>::new_ref();
            cs.set_optimization_goal(OptimizationGoal::Constraints);
            cs.set_mode(SynthesisMode::Prove {
                construct_matrices: false,
                generate_lc_assignments: false,
            });
            cs
        };

        let chained = self.slots.len() > 1
            && self.slots[0].regs_before == self.regs_in
            && self.slots.windows(2).all(|p| p[0].regs_after == p[1].regs_before)
            && self.slots.last().is_some_and(|w| w.regs_after == self.regs_out);

        if !chained {
            let cs = make_cs();
            self.clone().generate_constraints(cs.clone())?;
            let prover = cs.borrow().unwrap();
            let inst = prover.instance_assignment().unwrap();
            let wit = prover.witness_assignment().unwrap();
            let mut full = Vec::with_capacity(inst.len() + wit.len());
            full.extend_from_slice(inst);
            full.extend_from_slice(wit);
            return Ok(full);
        }

        let prev_roots: Vec<F> = (0..self.slots.len())
            .into_par_iter()
            .map(|i| {
                if i == 0 {
                    self.root_in
                } else {
                    crate::model::root_after(&self.slots[i - 1])
                }
            })
            .collect();

        let ((head_res, tail_res), slot_res) = rayon::join(
            || {
                rayon::join(
                    || -> R<(Vec<F>, Vec<F>)> {
                        let cs = make_cs();
                        let _ = FV::new_input(cs.clone(), || Ok(self.root_in))?;
                        let _ = FV::new_input(cs.clone(), || Ok(self.regs_in.hash()))?;
                        let _ = FV::new_input(cs.clone(), || Ok(self.root_out))?;
                        let _ = FV::new_input(cs.clone(), || Ok(self.regs_out.hash()))?;
                        let _ = FV::new_input(cs.clone(), || Ok(self.regs_in.inbox))?;
                        let _ = FV::new_input(cs.clone(), || Ok(self.regs_out.inbox))?;
                        let _ = FV::new_input(cs.clone(), || Ok(self.regs_in.outbox))?;
                        let _ = FV::new_input(cs.clone(), || Ok(self.regs_out.outbox))?;
                        let regs = RegsVar::alloc(&cs, &self.regs_in)?;
                        let _ = regs.hash(&cs)?;
                        let p = cs.borrow().unwrap();
                        Ok((
                            p.instance_assignment().unwrap().to_vec(),
                            p.witness_assignment().unwrap().to_vec(),
                        ))
                    },
                    || -> R<Vec<F>> {
                        let cs = make_cs();
                        let regs = RegsVar::alloc_as_input(&cs, &self.regs_out)?;
                        let _ = regs.hash(&cs)?;
                        let p = cs.borrow().unwrap();
                        Ok(p.witness_assignment().unwrap().to_vec())
                    },
                )
            },
            || -> R<Vec<Vec<F>>> {
                self.slots
                    .par_iter()
                    .enumerate()
                    .map(|(i, w)| {
                        let cs = make_cs();
                        let root_i = FV::new_input(cs.clone(), || Ok(prev_roots[i]))?;
                        let regs_i = RegsVar::alloc_as_input(&cs, &w.regs_before)?;
                        if self.quote {
                            let list = regs_i.list();
                            let _ = crate::quote::quote_slot(&cs, &list, &root_i, w)?;
                        } else {
                            let _ = slot(&cs, &regs_i, &root_i, w, self.dev)?;
                        }
                        let p = cs.borrow().unwrap();
                        Ok(p.witness_assignment().unwrap().to_vec())
                    })
                    .collect()
            },
        );

        let (inst, head_wit) = head_res?;
        let tail_wit = tail_res?;
        let slot_wits = slot_res?;

        let total_len = inst.len() + head_wit.len() + slot_wits.iter().map(Vec::len).sum::<usize>() + tail_wit.len();
        let mut full = Vec::with_capacity(total_len);
        full.extend_from_slice(&inst);
        full.extend_from_slice(&head_wit);
        for sw in &slot_wits {
            full.extend_from_slice(sw);
        }
        full.extend_from_slice(&tail_wit);
        Ok(full)
    }
}

impl ConstraintSynthesizer<F> for BatchCircuit {
    fn generate_constraints(self, cs: Cs) -> R<()> {
        let root_in = FV::new_input(cs.clone(), || Ok(self.root_in))?;
        let regs_in_h = FV::new_input(cs.clone(), || Ok(self.regs_in.hash()))?;
        let root_out = FV::new_input(cs.clone(), || Ok(self.root_out))?;
        let regs_out_h = FV::new_input(cs.clone(), || Ok(self.regs_out.hash()))?;
        let inbox_in = FV::new_input(cs.clone(), || Ok(self.regs_in.inbox))?;
        let inbox_out = FV::new_input(cs.clone(), || Ok(self.regs_out.inbox))?;
        let outbox_in = FV::new_input(cs.clone(), || Ok(self.regs_in.outbox))?;
        let outbox_out = FV::new_input(cs.clone(), || Ok(self.regs_out.outbox))?;
        let mut regs = RegsVar::alloc(&cs, &self.regs_in)?;
        regs.hash(&cs)?.enforce_equal(&regs_in_h)?;
        regs.inbox.enforce_equal(&inbox_in)?;
        regs.outbox.enforce_equal(&outbox_in)?;
        let mut root = root_in;
        if self.quote {
            let mut list = regs.list();
            for w in &self.slots {
                let (r, n) = crate::quote::quote_slot(&cs, &list, &root, w)?;
                list = r;
                root = n;
            }
            regs.set_list(&list);
        } else {
            for w in &self.slots {
                let (r, n) = slot(&cs, &regs, &root, w, self.dev)?;
                regs = r;
                root = n;
            }
        }
        root.enforce_equal(&root_out)?;
        regs.inbox.enforce_equal(&inbox_out)?;
        regs.outbox.enforce_equal(&outbox_out)?;
        regs.hash(&cs)?.enforce_equal(&regs_out_h)
    }
}
