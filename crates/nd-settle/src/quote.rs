use ark_r1cs_std::alloc::AllocVar;
use ark_r1cs_std::boolean::Boolean;
use ark_r1cs_std::eq::EqGadget;
use ark_r1cs_std::fields::FieldVar;
use ark_r1cs_std::fields::fp::FpVar;
use ark_r1cs_std::select::CondSelectGadget;
use ark_relations::gr1cs::SynthesisError;
use nd_zk::eddsa::{self, SignatureVar};
use nd_zk::{Cs, F, poseidon, smt};

use crate::circuit::{
    L_ACCOUNT, L_ASK_LEVEL, L_ASK_TOP, L_ASK_USED, L_BID_LEVEL, L_BID_TOP, L_BID_USED, L_ID, L_LEVELS, L_PRIORITY,
    L_RPI_ASK, L_RPI_ASK_LEFT, L_RPI_BID, L_RPI_BID_LEFT, L_SIZE, L_SLOT, L_STEP, LinkCheck, OrderLinks,
};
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
    use ark_ff::{BigInteger, PrimeField};
    use ark_r1cs_std::GR1CSVar;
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
fn hash(cs: &Cs, xs: &[FV]) -> R<FV> {
    poseidon::hash_var(cs, xs)
}
fn index_of(ns: u64, local: &FV) -> FV {
    local + FV::constant(f(ns << NS_SHIFT))
}

fn absorb(mut state: [FV; 5], fields: &[FV]) -> [FV; 5] {
    for (word, field) in state[1..].iter_mut().zip(fields) {
        *word += field;
    }
    state
}

fn start(length: usize) -> [FV; 5] {
    [c(length as u64), FV::zero(), FV::zero(), FV::zero(), FV::zero()]
}

struct SharedHashes {
    ladders: [FV; LADDERS + 1],
    orders: [FV; 4],
    read_index: FV,
    read_value: FV,
}

fn shared_hashes(
    cs: &Cs,
    order: &B,
    ladders: [&[FV]; LADDERS + 1],
    orders: [Vec<FV>; 4],
    read: &LeafW,
    root: &FV,
) -> R<SharedHashes> {
    const LADDER_BLOCKS: usize = LADDER_FIELDS.div_ceil(4);
    const ORDER_BLOCKS: usize = 2;
    const ORDER_END: usize = 4 * ORDER_BLOCKS;
    const _: () = assert!((LADDERS + 1) * LADDER_BLOCKS >= ORDER_END + LEVELS);

    let bits = (0..DEPTH)
        .map(|i| bit(cs, read.index >> i & 1 == 1))
        .collect::<R<Vec<_>>>()?;
    let read_index = B::le_bits_to_fp(&bits)?;
    let read_value = wit(cs, read.old)?;
    let mut node = read_value.clone();
    let mut state = start(0);
    let mut ladder_out = std::array::from_fn(|_| FV::zero());
    let mut order_out = std::array::from_fn(|_| FV::zero());

    for (j, entry) in ladders.iter().enumerate() {
        for (k, chunk) in entry.chunks(4).enumerate() {
            let step = j * LADDER_BLOCKS + k;
            let ladder_in = absorb(if k == 0 { start(LADDER_FIELDS) } else { state.clone() }, chunk);
            let order_in = if step < ORDER_END {
                let fields = &orders[step / ORDER_BLOCKS];
                if step.is_multiple_of(ORDER_BLOCKS) {
                    absorb(start(7), &fields[..4])
                } else {
                    absorb(state.clone(), &fields[4..])
                }
            } else if step < ORDER_END + LEVELS {
                let h = step - ORDER_END;
                let path = &read.path[h];
                let siblings = [wit(cs, path[0])?, wit(cs, path[1])?, wit(cs, path[2])?];
                let children = smt::path_children_var(&node, &bits[2 * h], &bits[2 * h + 1], &siblings);
                absorb(start(4), &children)
            } else {
                start(0)
            };
            for i in 0..5 {
                state[i] = sel(order, &order_in[i], &ladder_in[i])?;
            }
            poseidon::permute_var(cs, &mut state)?;
            if step < ORDER_END && (step + 1).is_multiple_of(ORDER_BLOCKS) {
                order_out[step / ORDER_BLOCKS] = state[1].clone();
            } else if (ORDER_END..ORDER_END + LEVELS).contains(&step) {
                node = state[1].clone();
            }
        }
        ladder_out[j] = state[1].clone();
    }
    on(order, &node, root)?;
    Ok(SharedHashes {
        ladders: ladder_out,
        orders: order_out,
        read_index,
        read_value,
    })
}

pub(crate) fn quote_slot(cs: &Cs, regs: &[FV], root_in: &FV, w: &SlotWitness) -> R<(Vec<FV>, FV)> {
    const COUNTER: usize = 0;
    const TX_ACC: usize = 1;
    const TX_H: usize = 2;
    const TX_MSG: usize = 3;
    const TX_LEFT: usize = 4;
    const TK_ACTIVE: usize = 8;
    const PENDING_REST: usize = 20;
    const OPS: usize = 21;
    const OR_ACTIVE: usize = 24;

    if !crate::circuit::quote_op(w) {
        return Err(SynthesisError::Unsatisfiable);
    }
    let is_action = bit(cs, w.kind == Kind::Action)?;
    let is_noop = bit(cs, w.kind == Kind::Noop)?;
    let clear = bit(cs, w.kind == Kind::LadderClear)?;
    let remove = bit(cs, w.kind == Kind::Remove)?;
    (fb(&is_action) + fb(&is_noop) + fb(&clear) + fb(&remove)).enforce_equal(&FV::one())?;
    let set = bit(cs, w.effect == Effect::LadderSet)?;
    let post = bit(cs, w.effect == Effect::Post)?;
    let none = bit(cs, w.effect == Effect::None)?;
    (fb(&set) + fb(&post) + fb(&none)).enforce_equal(&FV::one())?;
    need(&!&is_action, &none)?;
    let auth = &bit(cs, w.auth)? & &is_action;
    let absorb2 = &bit(cs, w.absorb2)? & &is_action;
    let order = &post | &remove;
    let ladder = &set | &clear;
    need(&order, &!&auth)?;
    need(&!&is_noop, &regs[OR_ACTIVE].is_zero()?)?;
    let second = if matches!(w.kind, Kind::Remove) || w.effect == Effect::Post {
        1
    } else {
        UPDATES - 2
    };
    let mut root = root_in.clone();
    let mut idx = Vec::new();
    let mut old = Vec::new();
    let mut new = Vec::new();
    for u in [0usize, second] {
        let lw = &w.leaves[u];
        let bits = (0..DEPTH)
            .map(|h| bit(cs, (lw.index >> h) & 1 == 1))
            .collect::<R<Vec<_>>>()?;
        let sibs = lw
            .path
            .iter()
            .map(|s| Ok([wit(cs, s[0])?, wit(cs, s[1])?, wit(cs, s[2])?]))
            .collect::<R<Vec<_>>>()?;
        let o = wit(cs, lw.old)?;
        let n = wit(cs, lw.new)?;
        root = smt::update_var(cs, &root, &bits, &sibs, &o, &n)?;
        idx.push(B::le_bits_to_fp(&bits)?);
        old.push(o);
        new.push(n);
    }
    let (i0, i3) = (0usize, 1usize);
    on(&!(&order | &auth), &old[i3], &new[i3])?;
    on(&!(&order | &ladder), &old[i0], &new[i0])?;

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
    let order_id = witu(cs, w.order_id)?;
    bits_of(cs, &order_id, 64)?;
    let book = witu(cs, w.book)?;
    let bb = bits_of(cs, &book, BOOK_BITS)?;
    let market = B::le_bits_to_fp(&bb[2..])?;
    let mk = [
        witu(cs, w.mk.qptl)?,
        witu(cs, w.mk.clamp_bps)?,
        witu(cs, w.mk.index)?,
        witu(cs, w.mk.mark)?,
        witu(cs, w.mk.mark_time)?,
    ];
    let levels = witu(cs, w.levels)?;
    let lslot = witu(cs, w.arg)?;

    let key_old_h = hash(cs, &[pk.x.clone(), pk.y.clone(), nonce_old.clone()])?;
    let key_new_h = hash(cs, &[pk.x.clone(), pk.y.clone(), nonce_new.clone()])?;
    let h0 = hash(
        cs,
        &[account.clone(), key_slot.clone(), nonce_new.clone(), n_actions.clone()],
    )?;
    eddsa::enforce_verify_if(cs, &pk, &msg, &sig, &auth)?;
    let tx_base = sel(&auth, &h0, &regs[TX_H])?;
    let left_base = sel(&auth, &n_actions, &regs[TX_LEFT])?;
    let tx_msg = sel(&auth, &msg, &regs[TX_MSG])?;
    let tx_acc = sel(&auth, &account, &regs[TX_ACC])?;
    let mut abs1 = vec![tx_base.clone()];
    abs1.extend(a.iter().cloned());
    let h1 = hash(cs, &abs1)?;
    let mut abs2 = vec![h1.clone()];
    abs2.extend(a2.iter().cloned());
    let h2 = sel(&absorb2, &hash(cs, &abs2)?, &h1)?;
    let left1 = &left_base - FV::one();
    let left2 = &left1 - fb(&absorb2);
    let action_done = left2.is_zero()?;
    {
        let s = &is_action;
        on(s, &account, &tx_acc)?;
        need(&auth, &regs[TX_LEFT].is_zero()?)?;
        need(&auth, &regs[TK_ACTIVE].is_zero()?)?;
        need(&auth, &regs[PENDING_REST].is_zero()?)?;
        need(&(s & &!&auth), &!regs[TX_LEFT].is_zero()?)?;
        need(&absorb2, &!left1.is_zero()?)?;
        range_if(cs, &(&nonce_new - &nonce_old - FV::one()), 64, &auth)?;

        need(&auth, &!pk.x.is_zero()?)?;
        range_if(cs, &(&n_actions - FV::one()), 7, &auth)?;
        on(&auth, &idx[i3], &index_of(NS_KEY, &(&account * c(4) + &key_slot)))?;
        on(&auth, &old[i3], &key_old_h)?;
        on(&auth, &new[i3], &key_new_h)?;
        on(&(s & &action_done), &h2, &tx_msg)?;
    }
    let links = OrderLinks::alloc(cs, w)?;
    {
        let s = &set;
        let lads: Vec<(B, Vec<FV>)> = w
            .ladders
            .iter()
            .map(|l| {
                let present = bit(cs, l.is_some())?;
                let fields = l.unwrap_or_default().fields();
                Ok((present, fields.iter().map(|x| wit(cs, *x)).collect::<R<Vec<_>>>()?))
            })
            .collect::<R<_>>()?;
        let lad_j: Vec<B> = (0..LADDERS).map(|j| bit(cs, w.lad_j == j)).collect::<R<_>>()?;
        lad_j
            .iter()
            .map(fb)
            .fold(FV::zero(), |x, y| x + y)
            .enforce_equal(&FV::one())?;
        let n: Vec<FV> = w
            .lad_new
            .unwrap_or_default()
            .fields()
            .iter()
            .map(|x| wit(cs, *x))
            .collect::<R<_>>()?;
        let mut entries: [&[FV]; LADDERS + 1] = std::array::from_fn(|_| n.as_slice());
        for (v, (_, fields)) in entries.iter_mut().zip(&lads) {
            *v = fields.as_slice();
        }
        let shared = shared_hashes(cs, &order, entries, links.preimages(&post)?, &w.leaves[2], &root)?;
        idx.push(shared.read_index);
        old.push(shared.read_value);
        links.enforce(
            cs,
            LinkCheck {
                inserting: &post,
                post: &post,
                remove: &remove,
                counter: &regs[COUNTER],
                book: &book,
                side: [&bb[0], &bb[1]],
                market: &market,
                action: &a,
                order_id: &order_id,
                signer: &tx_acc,
                hashes: shared.orders.each_ref(),
                index: &idx,
                old: &old,
                new: &new,
            },
        )?;
        let entry_h: Vec<FV> = lads.iter().zip(&shared.ladders).map(|((p, _), h)| fb(p) * h).collect();
        let any = B::kary_or(&lads.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>())?;
        let table_old = sel(&any, &hash(cs, &entry_h)?, &FV::zero())?;
        let lsel: Vec<FV> = (0..LADDER_FIELDS)
            .map(|i| {
                lads.iter()
                    .zip(&lad_j)
                    .fold(FV::zero(), |acc, ((_, f), s)| acc + &f[i] * fb(s))
            })
            .collect();
        let lsel_present = lads
            .iter()
            .zip(&lad_j)
            .fold(FV::zero(), |acc, ((p, _), s)| acc + fb(p) * fb(s));
        range_if(cs, &lslot, 2, s)?;
        let tag = c(9) + &market * c(256) + &levels * c(1 << 24) + &lslot * c(1 << 32);
        on(s, &a[0], &tag)?;
        range_if(cs, &levels, 7, s)?;
        need(s, &!levels.is_zero()?)?;
        range_if(cs, &(c(64) - &levels), 7, s)?;
        on(s, &n[L_ID], &order_id)?;
        on(s, &n[L_ACCOUNT], &tx_acc)?;
        on(s, &n[L_BID_TOP], &a[1])?;
        on(s, &n[L_ASK_TOP], &a[2])?;
        on(s, &n[L_STEP], &a[3])?;
        on(s, &n[L_LEVELS], &levels)?;
        on(s, &n[L_SIZE], &a[4])?;
        on(s, &n[L_RPI_BID], &a[5])?;
        on(s, &n[L_RPI_ASK], &a[6])?;
        on(s, &n[L_PRIORITY], &(&regs[COUNTER] + FV::one()))?;
        for i in [L_BID_LEVEL, L_BID_USED, L_ASK_LEVEL, L_ASK_USED] {
            on(s, &n[i], &FV::zero())?;
        }
        on(s, &n[L_RPI_BID_LEFT], &sel(&a[5].is_zero()?, &FV::zero(), &a[7])?)?;
        on(s, &n[L_RPI_ASK_LEFT], &sel(&a[6].is_zero()?, &FV::zero(), &a[7])?)?;
        on(s, &n[L_SLOT], &lslot)?;
        on(s, &(&lsel_present * (&lsel[L_SLOT] - &lslot)), &FV::zero())?;
        for ((p, fs), j) in lads.iter().zip(&lad_j) {
            let other = &(&(s & &!j) & p) & &fs[L_ACCOUNT].is_eq(&tx_acc)?;
            need(&other, &!fs[L_SLOT].is_eq(&lslot)?)?;
        }
        let span = (&levels - FV::one()) * &a[3];
        for (x, bits) in [
            (&a[1], PRICE_BITS),
            (&a[2], PRICE_BITS),
            (&a[3], PRICE_BITS),
            (&a[4], 64),
            (&a[5], PRICE_BITS),
            (&a[6], PRICE_BITS),
            (&a[7], 64),
        ] {
            range_if(cs, x, bits, s)?;
        }
        range_if(cs, &(&a[1] - &span), PRICE_BITS, &(s & &!a[1].is_zero()?))?;
        range_if(cs, &(&a[2] + &span), PRICE_BITS, s)?;
        on(s, &(&lsel_present * (&lsel[L_ACCOUNT] - &tx_acc)), &FV::zero())?;
        on(&clear, &lsel_present, &FV::one())?;
        let h_set = sel(&set, &shared.ladders[LADDERS], &FV::zero())?;
        let entry_new: Vec<FV> = entry_h
            .iter()
            .zip(&lad_j)
            .map(|(h, j)| sel(j, &h_set, h))
            .collect::<R<_>>()?;
        let all_zero = entry_new.iter().map(|h| h.is_zero()).collect::<R<Vec<_>>>()?;
        let table_new = sel(&B::kary_and(&all_zero)?, &FV::zero(), &hash(cs, &entry_new)?)?;
        on(&ladder, &idx[i0], &index_of(NS_MARKET, &market))?;
        let mk_prefix =
            poseidon::HashPrefixVar::new(cs, 6, &[mk[0].clone(), mk[1].clone(), mk[2].clone(), mk[3].clone()])?;
        on(&ladder, &old[i0], &mk_prefix.finish(cs, &[mk[4].clone(), table_old])?)?;
        on(&ladder, &new[i0], &mk_prefix.finish(cs, &[mk[4].clone(), table_new])?)?;
    }

    let mut nr = regs.to_vec();
    nr[COUNTER] = &regs[COUNTER] + fb(&set) + fb(&post);
    for (i, field) in links.removed().into_iter().enumerate() {
        nr[5 + i] = sel(&remove, field, &regs[5 + i])?;
    }
    let reset = &clear | &remove;
    for i in 31..35 {
        nr[i] = sel(&reset, &FV::zero(), &regs[i])?;
    }
    nr[TX_ACC] = sel(&is_action, &tx_acc, &regs[TX_ACC])?;
    nr[TX_H] = sel(&is_action, &h2, &regs[TX_H])?;
    nr[TX_MSG] = sel(&is_action, &tx_msg, &regs[TX_MSG])?;
    nr[TX_LEFT] = sel(&is_action, &left2, &regs[TX_LEFT])?;
    let code = fb(&is_action) * c(Kind::Action as u64 * 8)
        + fb(&set) * c(Effect::LadderSet as u64)
        + fb(&post) * c(Effect::Post as u64)
        + fb(&clear) * c(Kind::LadderClear as u64 * 8)
        + fb(&remove) * c(Kind::Remove as u64 * 8);
    nr[OPS] = hash(cs, &[regs[OPS].clone(), code, root.clone()])?;
    Ok((nr, root))
}
