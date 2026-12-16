use crate::{
    f, key_leaf,
    model::{Effect, Kind, SlotWitness},
    prove::{KernelKey, Keys},
};
use ark_bn254::Bn254;
use ark_groth16::Proof;
use ark_r1cs_std::{alloc::AllocVar, boolean::Boolean, eq::EqGadget, fields::FieldVar, select::CondSelectGadget};
use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem, OptimizationGoal, SynthesisMode};
use nd_zk::{
    Cs, F, FpVar, SynthesisError,
    eddsa::{self, PublicKey, Signature, SignatureVar},
    poseidon,
};
use rayon::prelude::*;
use std::path::Path;
use std::sync::OnceLock;

type V = FpVar<F>;
type R<T> = Result<T, SynthesisError>;

fn input(cs: &Cs, v: F) -> R<V> {
    V::new_input(cs.clone(), || Ok(v))
}
fn witness(cs: &Cs, v: F) -> R<V> {
    V::new_witness(cs.clone(), || Ok(v))
}
fn bits(cs: &Cs, v: &V, n: usize) -> R<()> {
    use ark_ff::{BigInteger, PrimeField};
    use ark_r1cs_std::GR1CSVar;
    let raw = v.value().unwrap_or_default().into_bigint();
    let b = (0..n)
        .map(|i| Boolean::new_witness(cs.clone(), || Ok(raw.get_bit(i))))
        .collect::<R<Vec<_>>>()?;
    Boolean::le_bits_to_fp(&b)?.enforce_equal(v)
}

#[derive(Clone, Copy)]
struct Authorization {
    public: [F; 7],
    pk: PublicKey,
    sig: Signature,
    nonce: [u64; 2],
}

impl Authorization {
    fn padding() -> Self {
        static DUMMY: OnceLock<Authorization> = OnceLock::new();
        *DUMMY.get_or_init(|| {
            let sk = eddsa::SecretKey::from_seed(b"padding");
            Self {
                pk: sk.public(),
                sig: sk.sign(f(0)),
                nonce: [0, 1],
                public: [f(0); 7],
            }
        })
    }

    fn from_slot(w: &SlotWitness) -> Self {
        let prefix = poseidon::hash(&[f(w.account), f(w.key_slot), f(w.nonce_new), f(w.n_actions)]);
        let leaf = |nonce| key_leaf(w.pk.0.x, w.pk.0.y, nonce);
        Self {
            public: [
                f(w.account),
                f(w.key_slot),
                f(w.n_actions),
                prefix,
                w.msg,
                leaf(w.nonce_old),
                leaf(w.nonce_new),
            ],
            pk: w.pk,
            sig: w.sig,
            nonce: [w.nonce_old, w.nonce_new],
        }
    }

    fn constrain(&self, cs: &Cs) -> R<()> {
        let [a, k, n, h, msg, before, after] = self.public.map(|x| input(cs, x));
        let (a, k, n, h, msg, before, after) = (a?, k?, n?, h?, msg?, before?, after?);
        let enabled = !n.is_zero()?;
        let oracle = n.is_eq(&V::constant(f(129)))?;
        let signed = &enabled & &!&oracle;
        let pk = eddsa::public_key_var(cs, &self.pk)?;
        let sig = SignatureVar::new_witness(cs, &self.sig)?;
        let old = witness(cs, f(self.nonce[0]))?;
        let new = witness(cs, f(self.nonce[1]))?;
        bits(cs, &a, 15)?;
        bits(cs, &k, 2)?;
        bits(cs, &(n.clone() - V::from(enabled.clone()) - V::from(oracle.clone())), 7)?;
        bits(cs, &old, 64)?;
        bits(cs, &new, 64)?;
        bits(cs, &(&new - &old - V::one()), 64)?;
        pk.x.is_zero()?.enforce_equal(&Boolean::FALSE)?;
        eddsa::enforce_verify_if(cs, &pk, &msg, &sig, &enabled)?;
        pk.x.conditional_enforce_equal(&before, &oracle)?;
        pk.y.conditional_enforce_equal(&after, &oracle)?;
        poseidon::hash_var(cs, &[a, k, new.clone(), n])?.conditional_enforce_equal(&h, &signed)?;
        for (nonce, leaf) in [(old, before), (new, after)] {
            poseidon::hash_var(cs, &[pk.x.clone(), pk.y.clone(), nonce])?.conditional_enforce_equal(&leaf, &signed)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Absorb {
    public: [F; 11],
    data: [F; 8],
}
impl Absorb {
    fn new(prev: F, data: [F; 8], mode: u64) -> Self {
        let mut words = [f(0); 9];
        words[0] = prev;
        words[1..].copy_from_slice(&data);
        let mut public = [f(0); 11];
        public[0] = f(mode);
        public[1] = prev;
        public[2] = poseidon::hash(&words);
        if mode >= 2 {
            public[3..10].copy_from_slice(&data[..7]);
        }
        if mode == 3 {
            public[10] = data[7];
        }
        Self { public, data }
    }
    fn padding() -> Self {
        Self {
            public: [f(0); 11],
            data: [f(0); 8],
        }
    }
    fn constrain(&self, cs: &Cs) -> R<()> {
        let xs = self.public.iter().map(|&x| input(cs, x)).collect::<R<Vec<_>>>()?;
        let full = xs[0].is_eq(&V::constant(f(3)))?;
        let visible = &full | &xs[0].is_eq(&V::constant(f(2)))?;
        let mut message = vec![xs[1].clone()];
        for (i, &word) in self.data.iter().enumerate() {
            let w = witness(cs, word)?;
            w.conditional_enforce_equal(&xs[i + 3], if i < 7 { &visible } else { &full })?;
            message.push(w);
        }
        let hash = poseidon::hash_var(cs, &message)?;
        hash.conditional_enforce_equal(&xs[2], &!xs[0].is_zero()?)
    }
}

#[derive(Clone, Copy)]
struct Balance {
    public: [F; 7],
    account: [F; 3],
    position: F,
}
impl Balance {
    fn padding() -> Self {
        Self {
            public: [f(0); 7],
            account: [f(0); 3],
            position: f(0),
        }
    }
    fn from_slot(w: &SlotWitness) -> Option<Self> {
        let r = w.regs_before;
        let (a, p, dc, dp, reduce) = match w.kind {
            Kind::TakerEnd => (3, 0, r.tk_dcoll, r.tk_dpos, r.tk_reduce == 1),
            Kind::FillBook | Kind::FillLadder => {
                let (a, p) = if w.kind == Kind::FillBook { (2, 3) } else { (3, 1) };
                (
                    a,
                    p,
                    r.tk_dcoll - w.regs_after.tk_dcoll,
                    r.tk_dpos - w.regs_after.tk_dpos,
                    false,
                )
            }
            _ => return None,
        };
        let (a, p) = (&w.leaves[a], &w.leaves[p]);
        Some(Self {
            public: [
                f(if reduce { 2 } else { 1 }),
                crate::fi(dc),
                crate::fi(dp),
                a.old,
                a.new,
                p.old,
                p.new,
            ],
            account: w.acc_old.fields(),
            position: crate::fi(w.pos_old),
        })
    }
    fn constrain(&self, cs: &Cs) -> R<()> {
        let [kind, dc, dp, a, b, p, q] = self.public.map(|x| input(cs, x));
        let (kind, dc, dp, a, b, p, q) = (kind?, dc?, dp?, a?, b?, p?, q?);
        let active = !kind.is_zero()?;
        let reduce = kind.is_eq(&V::constant(f(2)))?;
        let acc = self.account.iter().map(|&x| witness(cs, x)).collect::<R<Vec<_>>>()?;
        let pos = witness(cs, self.position)?;
        let new_pos = &pos + &dp;
        let cash = &acc[0] + &dc;
        let pos_leaf = |x: &V| -> R<V> {
            V::conditionally_select(
                &x.is_zero()?,
                &V::zero(),
                &poseidon::hash_var(cs, std::slice::from_ref(x))?,
            )
        };
        let next = [
            cash.clone(),
            acc[1].clone(),
            &acc[2] + V::from(pos.is_zero()?) - V::from(new_pos.is_zero()?),
        ];
        poseidon::hash_var(cs, &acc)?.conditional_enforce_equal(&a, &active)?;
        poseidon::hash_var(cs, &next)?.conditional_enforce_equal(&b, &active)?;
        pos_leaf(&pos)?.conditional_enforce_equal(&p, &active)?;
        pos_leaf(&new_pos)?.conditional_enforce_equal(&q, &active)?;
        let offset = V::constant(f(1 << 63));
        bits(cs, &(&new_pos + &offset), 64)?;
        bits(cs, &(&cash + V::constant(F::from(1u128 << 127))), 128)?;
        bits(cs, &next[2], 6)?;
        use ark_ff::{BigInteger, PrimeField};
        let neg = Boolean::new_witness(cs.clone(), || {
            Ok(!(self.position + f(1 << 63)).into_bigint().get_bit(63))
        })?;
        let sign = V::one() - V::from(neg) * V::constant(f(2));
        for z in [new_pos, V::zero() - dp] {
            let signed = V::conditionally_select(&reduce, &(&sign * z), &V::zero())?;
            bits(cs, &signed, 63)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub signatures: usize,
    pub actions: usize,
    pub balances: usize,
    pub slots: usize,
}
impl Shape {
    pub fn inputs(self) -> usize {
        self.signatures * 7 + self.actions * 11 + self.balances * 7 + 2 + self.slots * 2
    }
}
pub const LOCAL: Shape = Shape {
    signatures: 8,
    actions: 48,
    balances: 10,
    slots: 70,
};
#[derive(Clone, Copy, Default, Debug)]
pub struct Budget {
    slots: usize,
    actions: usize,
    signatures: usize,
    balances: usize,
    external: usize,
}
impl Budget {
    fn including(mut self, w: &SlotWitness) -> Self {
        self.slots += 1;
        self.actions += usize::from(w.kind == Kind::Action) + usize::from(w.absorb2);
        self.signatures += usize::from(w.auth || w.kind == Kind::OracleEnd);
        self.balances += usize::from(matches!(w.kind, Kind::TakerEnd | Kind::FillBook | Kind::FillLadder));
        self.external += match w.kind {
            Kind::RegAccount => 1,
            Kind::RegKey => 3,
            Kind::Credit => 2,
            Kind::OraclePrice => 1 + usize::from(w.o_first),
            Kind::Transfer => 4,
            Kind::PosMove => 8,
            Kind::Inbox => 8,
            Kind::Debit => 5,
            Kind::DebitCheck => 1 + usize::from(w.two),
            _ => 0,
        };
        self
    }
    fn within(self, shape: Shape) -> bool {
        self.slots <= shape.slots
            && self.actions <= shape.actions
            && self.signatures <= shape.signatures
            && self.balances <= shape.balances
            && self.external <= 22
    }
    pub fn prefix<'a>(queue: impl Iterator<Item = &'a SlotWitness>, shape: Shape, flush: bool) -> Option<usize> {
        let mut budget = Self::default();
        for w in queue {
            let next = budget.including(w);
            if !next.within(shape) {
                return Some(budget.slots);
            }
            budget = next;
            if budget.slots == shape.slots {
                return Some(budget.slots);
            }
        }
        (flush && budget.slots != 0).then_some(budget.slots)
    }
}
#[derive(Clone)]
pub struct Trace {
    budget: Budget,
    shape: Shape,
    auth: Vec<Authorization>,
    actions: Vec<Absorb>,
    balances: Vec<Balance>,
    ops: Vec<[F; 2]>,
    bounds: [F; 2],
}
impl Trace {
    pub fn empty(shape: Shape) -> Self {
        Self {
            shape,
            budget: Budget::default(),
            auth: vec![],
            actions: vec![],
            balances: vec![],
            ops: vec![],
            bounds: [f(0); 2],
        }
    }
    pub fn fits(&self, w: &SlotWitness) -> bool {
        self.budget.including(w).within(self.shape)
    }
    pub fn counts(&self) -> (usize, usize) {
        (self.auth.len(), self.actions.len())
    }
    pub fn push(&mut self, w: &SlotWitness) -> Result<(), String> {
        if !self.fits(w) || w.kind == Kind::Noop || w.leaves.len() != crate::UPDATES {
            return Err("invalid transition or exceeded proof capacity".into());
        }
        if !self.ops.is_empty() && self.bounds[1] != w.regs_before.ops {
            return Err("unlinked operation history".into());
        }
        if w.kind != Kind::Action && (w.auth || w.absorb2) {
            return Err("unexpected authorization on a non-action".into());
        }
        let last = &w.leaves[crate::UPDATES - 1];
        if last.path.len() != crate::LEVELS || last.index >= 1 << crate::DEPTH {
            return Err("invalid operation root".into());
        }
        let code = f(w.kind as u64 * 8 + w.effect as u64);
        let root = path_root(last, true);
        if w.kind == Kind::Action {
            self.push_action(w)?;
        }
        self.budget = self.budget.including(w);
        if self.ops.is_empty() {
            self.bounds[0] = w.regs_before.ops;
        }
        self.ops.push([code, root]);
        self.bounds[1] = w.regs_after.ops;
        if let Some(balance) = Balance::from_slot(w) {
            self.balances.push(balance)
        }
        if w.kind == Kind::OracleEnd {
            self.auth.push(Authorization {
                public: [
                    f(0),
                    f(0),
                    f(129),
                    f(0),
                    w.msg,
                    w.regs_before.oracle_x,
                    w.regs_before.oracle_y,
                ],
                pk: w.pk,
                sig: w.sig,
                nonce: [0, 1],
            });
        }
        Ok(())
    }
    fn push_action(&mut self, w: &SlotWitness) -> Result<(), String> {
        let auth = w.auth.then(|| Authorization::from_slot(w));
        let mut head = w.regs_before.tx_h;
        if let Some(a) = auth {
            let key = &w.leaves[3];
            if !(1..=128).contains(&w.n_actions)
                || w.account >= 1 << 15
                || w.key_slot >= 4
                || key.index != crate::key_index(w.account, w.key_slot)
                || key.old != a.public[5]
                || key.new != a.public[6]
            {
                return Err("authorization does not match the key transition".into());
            }
            head = a.public[3];
        }
        let mode = match w.effect {
            Effect::None => 1,
            Effect::LadderSet => 3,
            _ => 2,
        };
        let row = Absorb::new(head, w.action.map(f), mode);
        let second = w.absorb2.then(|| Absorb::new(row.public[2], w.action2, 1));
        let h = second.as_ref().unwrap_or(&row).public[2];
        if h != w.regs_after.tx_h || (w.regs_after.tx_left == 0 && h != w.regs_after.tx_msg) {
            return Err("inconsistent action transcript".into());
        }
        self.auth.extend(auth);
        self.actions.push(row);
        self.actions.extend(second);
        Ok(())
    }
    fn pad(&mut self) {
        self.auth.resize(self.shape.signatures, Authorization::padding());
        self.actions.resize(self.shape.actions, Absorb::padding());
        self.balances.resize(self.shape.balances, Balance::padding());
        self.ops.resize(self.shape.slots, [f(0); 2]);
    }
    fn constrain_history(&self, cs: &Cs) -> R<()> {
        let mut h = input(cs, self.bounds[0])?;
        let out = input(cs, self.bounds[1])?;
        for &[code, root] in &self.ops {
            let code = input(cs, code)?;
            let root = input(cs, root)?;
            let folded = poseidon::hash_var(cs, &[h.clone(), code.clone(), root])?;
            h = V::conditionally_select(&code.is_zero()?, &h, &folded)?;
        }
        h.enforce_equal(&out)
    }
    fn constrain_row(&self, i: usize, cs: &Cs) -> R<()> {
        if i < self.auth.len() {
            return self.auth[i].constrain(cs);
        }
        let i = i - self.auth.len();
        if i < self.actions.len() {
            return self.actions[i].constrain(cs);
        }
        let i = i - self.actions.len();
        if i < self.balances.len() {
            return self.balances[i].constrain(cs);
        }
        self.constrain_history(cs)
    }
    fn rows(&self) -> usize {
        self.auth.len() + self.actions.len() + self.balances.len() + 1
    }
    pub fn assignment(mut self) -> Result<Vec<F>, SynthesisError> {
        self.pad();
        let pairs = (0..self.rows())
            .into_par_iter()
            .map(|i| {
                let cs = ConstraintSystem::<F>::new_ref();
                cs.set_optimization_goal(OptimizationGoal::Constraints);
                cs.set_mode(SynthesisMode::Prove {
                    construct_matrices: false,
                    generate_lc_assignments: false,
                });
                self.constrain_row(i, &cs)?;
                let mem = cs.borrow().unwrap();
                Ok((
                    mem.instance_assignment().unwrap()[1..].to_vec(),
                    mem.witness_assignment().unwrap().to_vec(),
                ))
            })
            .collect::<R<Vec<_>>>()?;
        let mut result = Vec::with_capacity(1 + self.shape.inputs() + pairs.iter().map(|p| p.1.len()).sum::<usize>());
        result.push(f(1));
        for (p, _) in &pairs {
            result.extend_from_slice(p)
        }
        for (_, w) in pairs {
            result.extend_from_slice(&w)
        }
        Ok(result)
    }
}
impl ConstraintSynthesizer<F> for Trace {
    fn generate_constraints(mut self, cs: Cs) -> R<()> {
        self.pad();
        for i in 0..self.rows() {
            self.constrain_row(i, &cs)?
        }
        Ok(())
    }
}

pub struct Authorizer {
    key: KernelKey,
    shape: Shape,
}
impl Authorizer {
    pub fn local(dir: &Path, shape: Shape, create: bool) -> Result<Self, String> {
        if shape.signatures == 0
            || shape.actions == 0
            || shape.signatures > 128
            || shape.actions > 1024
            || shape.balances > 128
            || shape.slots > 1024
            || shape.slots == 0
        {
            return Err("invalid authorization capacity".into());
        }
        if create {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let path = dir.join(format!(
            "stream-v16-{}-{}-{}-{}.pk",
            shape.signatures, shape.actions, shape.balances, shape.slots
        ));
        let key = KernelKey::local(Trace::empty(shape), &path, create, shape.inputs())?;
        Ok(Self { key, shape })
    }
    pub fn keys(&self) -> &Keys {
        self.key.keys()
    }
    pub fn dimensions(&self) -> (usize, usize, bool) {
        let p = self.key.prepared();
        (p.num_constraints, p.domain_size, p.gpu.is_some())
    }
    pub fn prove(&self, assignment: &[F]) -> Proof<Bn254> {
        self.key.prove(assignment)
    }
    pub fn verify(&self, public: &[F], proof: &Proof<Bn254>) -> bool {
        public.len() == self.shape.inputs() && self.key.verify(public, proof)
    }
}

pub fn digest(words: &[F]) -> F {
    use ark_ff::PrimeField;
    use sha3::{Digest, Keccak256};
    let mut h = Keccak256::new();
    for word in words {
        for limb in word.into_bigint().0.iter().rev() {
            h.update(limb.to_be_bytes());
        }
    }
    F::from_be_bytes_mod_order(&h.finalize())
}
pub fn branch(words: &[F]) -> F {
    if words.iter().all(|w| *w == f(0)) {
        f(0)
    } else {
        digest(words)
    }
}
pub fn tree() -> nd_zk::smt::Smt {
    nd_zk::smt::Smt::with_branch(crate::LEVELS, branch)
}
pub fn path_root(w: &crate::model::LeafW, new: bool) -> F {
    nd_zk::smt::root_from_path_with(if new { w.new } else { w.old }, w.index, &w.path, branch)
}
pub mod wire;
pub fn table(entries: &[Option<crate::LadderLeaf>; 4]) -> F {
    if entries.iter().all(Option::is_none) {
        return f(0);
    }
    digest(&entries.map(|l| l.map_or(f(0), |l| digest(&l.fields()))))
}

pub fn commitment(r: &crate::model::Regs) -> F {
    digest(&r.fields())
}

pub fn genesis_commitment(g: &nd_engine::records::Genesis) -> (F, F) {
    let model = crate::model::Settlement::stream_genesis(g);
    (model.root(), commitment(&model.regs))
}
