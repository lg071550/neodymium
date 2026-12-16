use std::sync::OnceLock;

use ark_crypto_primitives::sponge::poseidon::find_poseidon_ark_and_mds;
use ark_ff::{Field, PrimeField, Zero};
use ark_r1cs_std::{
    GR1CSVar,
    fields::{FieldVar, fp::AllocatedFp},
};

use crate::{Cs, F, FpVar, SynthesisError};

const T: usize = 5;
const RATE: usize = 4;
const FULL: usize = 8;
const PARTIAL: usize = 60;

struct SparseMds {
    w: [F; T],
    v: [F; T - 1],
}

struct Params {
    ark: Vec<[F; T]>,
    mds: [[F; T]; T],
    m_init: [[F; T]; T],
    opt_partial_ark: [F; PARTIAL],
    opt_post_ark: [F; T],
    sparse: Vec<SparseMds>,
}

fn mat_mul(a: &[[F; T]; T], b: &[[F; T]; T]) -> [[F; T]; T] {
    let mut out = [[F::zero(); T]; T];
    for i in 0..T {
        for j in 0..T {
            let mut sum = F::zero();
            for k in 0..T {
                sum += a[i][k] * b[k][j];
            }
            out[i][j] = sum;
        }
    }
    out
}

fn mat_vec(m: &[[F; T]; T], v: &[F; T]) -> [F; T] {
    let mut out = [F::zero(); T];
    for i in 0..T {
        let mut sum = F::zero();
        for j in 0..T {
            sum += m[i][j] * v[j];
        }
        out[i] = sum;
    }
    out
}

fn invert_sub(mut a: [[F; T - 1]; T - 1]) -> [[F; T - 1]; T - 1] {
    const N: usize = T - 1;
    let mut inv = [[F::zero(); N]; N];
    for (i, row) in inv.iter_mut().enumerate() {
        row[i] = F::from(1u64);
    }
    for col in 0..N {
        let pivot = (col..N)
            .find(|&r| !a[r][col].is_zero())
            .expect("MDS submatrix is invertible");
        if pivot != col {
            a.swap(col, pivot);
            inv.swap(col, pivot);
        }
        let inv_p = a[col][col].inverse().expect("non-zero pivot");
        for j in 0..N {
            a[col][j] *= inv_p;
            inv[col][j] *= inv_p;
        }
        for r in 0..N {
            if r != col && !a[r][col].is_zero() {
                let factor = a[r][col];
                for j in 0..N {
                    let av = a[col][j];
                    let iv = inv[col][j];
                    a[r][j] -= factor * av;
                    inv[r][j] -= factor * iv;
                }
            }
        }
    }
    inv
}

fn factor_sparse(a: &[[F; T]; T]) -> ([[F; T]; T], SparseMds) {
    const N: usize = T - 1;
    let mut a_hat = [[F::zero(); N]; N];
    for i in 0..N {
        for j in 0..N {
            a_hat[i][j] = a[i + 1][j + 1];
        }
    }
    let a_hat_inv = invert_sub(a_hat);
    let mut w = [F::zero(); T];
    w[0] = a[0][0];
    for j in 0..N {
        let mut sum = F::zero();
        for k in 0..N {
            sum += a[0][k + 1] * a_hat_inv[k][j];
        }
        w[j + 1] = sum;
    }
    let mut v = [F::zero(); N];
    for i in 0..N {
        v[i] = a[i + 1][0];
    }
    let mut m_prime = [[F::zero(); T]; T];
    m_prime[0][0] = F::from(1u64);
    for i in 0..N {
        for j in 0..N {
            m_prime[i + 1][j + 1] = a_hat[i][j];
        }
    }
    (m_prime, SparseMds { w, v })
}

fn params() -> &'static Params {
    static P: OnceLock<Params> = OnceLock::new();
    P.get_or_init(|| {
        let (ark, mds) =
            find_poseidon_ark_and_mds::<F>(F::MODULUS_BIT_SIZE as u64, RATE, FULL as u64, PARTIAL as u64, 0);
        let ark: Vec<[F; T]> = ark
            .into_iter()
            .map(|r| <[F; T]>::try_from(r).expect("width 5"))
            .collect();
        let rows: Vec<[F; T]> = mds
            .into_iter()
            .map(|r| <[F; T]>::try_from(r).expect("width 5"))
            .collect();
        let mds = <[[F; T]; T]>::try_from(rows).expect("5 rows");

        let half = FULL / 2;
        let mut opt_partial_ark = [F::zero(); PARTIAL];
        let mut carry = [F::zero(); T];
        for k in 0..PARTIAL {
            let mut eff = ark[half + k];
            for i in 0..T {
                eff[i] += carry[i];
            }
            opt_partial_ark[k] = eff[0];
            let mut tail = [F::zero(); T];
            tail[1..].copy_from_slice(&eff[1..]);
            carry = mat_vec(&mds, &tail);
        }
        let mut opt_post_ark = ark[half + PARTIAL];
        for i in 0..T {
            opt_post_ark[i] += carry[i];
        }

        let mut sparse_rev = Vec::with_capacity(PARTIAL);
        let mut m_curr = mds;
        for _ in 0..PARTIAL {
            let (m_prime, s) = factor_sparse(&m_curr);
            sparse_rev.push(s);
            m_curr = mat_mul(&m_prime, &mds);
        }
        sparse_rev.reverse();
        Params {
            ark,
            mds,
            m_init: m_curr,
            opt_partial_ark,
            opt_post_ark,
            sparse: sparse_rev,
        }
    })
}

pub fn constants() -> (Vec<[F; T]>, [[F; T]; T], usize, usize) {
    let p = params();
    (p.ark.clone(), p.mds, FULL, PARTIAL)
}

#[inline(always)]
fn sbox(x: &mut F) {
    let x2 = x.square();
    *x *= x2.square();
}

#[inline(always)]
fn apply_dense(st: &mut [F; T], m: &[[F; T]; T]) {
    let [s0, s1, s2, s3, s4] = *st;
    st[0] = m[0][0] * s0 + m[0][1] * s1 + m[0][2] * s2 + m[0][3] * s3 + m[0][4] * s4;
    st[1] = m[1][0] * s0 + m[1][1] * s1 + m[1][2] * s2 + m[1][3] * s3 + m[1][4] * s4;
    st[2] = m[2][0] * s0 + m[2][1] * s1 + m[2][2] * s2 + m[2][3] * s3 + m[2][4] * s4;
    st[3] = m[3][0] * s0 + m[3][1] * s1 + m[3][2] * s2 + m[3][3] * s3 + m[3][4] * s4;
    st[4] = m[4][0] * s0 + m[4][1] * s1 + m[4][2] * s2 + m[4][3] * s3 + m[4][4] * s4;
}

fn permute(st: &mut [F; T]) {
    permute_with(st, sbox)
}

fn permute_with(st: &mut [F; T], mut sbox: impl FnMut(&mut F)) {
    let p = params();
    let half = FULL / 2;
    for r in 0..half - 1 {
        let ark = &p.ark[r];
        for i in 0..T {
            st[i] += ark[i];
            sbox(&mut st[i]);
        }
        apply_dense(st, &p.mds);
    }
    {
        let ark = &p.ark[half - 1];
        for i in 0..T {
            st[i] += ark[i];
            sbox(&mut st[i]);
        }
        apply_dense(st, &p.m_init);
    }
    for k in 0..PARTIAL {
        st[0] += p.opt_partial_ark[k];
        sbox(&mut st[0]);
        let s = &p.sparse[k];
        let s0 = st[0];
        st[0] = s.w[0] * s0 + s.w[1] * st[1] + s.w[2] * st[2] + s.w[3] * st[3] + s.w[4] * st[4];
        st[1] += s.v[0] * s0;
        st[2] += s.v[1] * s0;
        st[3] += s.v[2] * s0;
        st[4] += s.v[3] * s0;
    }
    {
        for (s, c) in st.iter_mut().zip(&p.opt_post_ark) {
            *s += *c;
            sbox(s);
        }
        apply_dense(st, &p.mds);
    }
    for r in half + PARTIAL + 1..FULL + PARTIAL {
        let ark = &p.ark[r];
        for i in 0..T {
            st[i] += ark[i];
            sbox(&mut st[i]);
        }
        apply_dense(st, &p.mds);
    }
}

pub fn hash(inputs: &[F]) -> F {
    let mut st = [F::zero(); T];
    st[0] = F::from(inputs.len() as u64);
    if inputs.is_empty() {
        permute(&mut st);
    }
    for chunk in inputs.chunks(RATE) {
        for (i, x) in chunk.iter().enumerate() {
            st[1 + i] += x;
        }
        permute(&mut st);
    }
    st[1]
}

pub fn hash2(a: F, b: F) -> F {
    hash(&[a, b])
}

#[inline(always)]
fn sbox_var(x: &mut FpVar<F>) -> Result<(), SynthesisError> {
    let x2 = x.square()?;
    let x4 = x2.square()?;
    *x = &x4 * &*x;
    Ok(())
}

#[inline(always)]
fn apply_dense_var(st: &mut [FpVar<F>; T], m: &[[F; T]; T]) {
    let prev = st.clone();
    for i in 0..T {
        let row = &m[i];
        st[i] = &prev[0] * FpVar::constant(row[0])
            + &prev[1] * FpVar::constant(row[1])
            + &prev[2] * FpVar::constant(row[2])
            + &prev[3] * FpVar::constant(row[3])
            + &prev[4] * FpVar::constant(row[4]);
    }
}

fn permute_assignment(cs: &Cs, st: &mut [FpVar<F>; T]) -> Result<(), SynthesisError> {
    let mut raw = [F::zero(); T];
    for (x, v) in raw.iter_mut().zip(st.iter()) {
        *x = v.value()?;
    }
    let mut step = 0;
    let mut last = [None; T];
    {
        let mut builder = cs.borrow_mut().ok_or(SynthesisError::MissingCS)?;
        permute_with(&mut raw, |x| {
            let x2 = x.square();
            let x4 = x2.square();
            *x *= x4;
            if step >= T || !matches!(st[step], FpVar::Constant(_)) {
                let mut alloc = |v| builder.new_witness_variable(|| Ok(v)).expect("known field value");
                let _ = alloc(x2);
                let _ = alloc(x4);
                let var = alloc(*x);
                if step >= (FULL - 1) * T + PARTIAL {
                    last[step - ((FULL - 1) * T + PARTIAL)] = Some((*x, var));
                }
            }
            step += 1;
        });
    }
    for (v, item) in st.iter_mut().zip(last) {
        let (x, var) = item.ok_or(SynthesisError::AssignmentMissing)?;
        *v = FpVar::Var(AllocatedFp::new(Some(x), var, cs.clone()));
    }
    apply_dense_var(st, &params().mds);
    Ok(())
}

pub fn permute_var(cs: &Cs, st: &mut [FpVar<F>; T]) -> Result<(), SynthesisError> {
    if cs
        .borrow()
        .is_some_and(|s| !s.should_construct_matrices() && !s.should_generate_lc_assignments())
        && st.iter().any(|x| !x.is_constant())
    {
        return permute_assignment(cs, st);
    }
    let p = params();
    let half = FULL / 2;
    for r in 0..half - 1 {
        let ark = &p.ark[r];
        for i in 0..T {
            st[i] = &st[i] + FpVar::constant(ark[i]);
            sbox_var(&mut st[i])?;
        }
        apply_dense_var(st, &p.mds);
    }
    {
        let ark = &p.ark[half - 1];
        for i in 0..T {
            st[i] = &st[i] + FpVar::constant(ark[i]);
            sbox_var(&mut st[i])?;
        }
        apply_dense_var(st, &p.m_init);
    }
    for k in 0..PARTIAL {
        st[0] = &st[0] + FpVar::constant(p.opt_partial_ark[k]);
        sbox_var(&mut st[0])?;
        let s = &p.sparse[k];
        let s0 = st[0].clone();
        st[0] = &s0 * FpVar::constant(s.w[0])
            + &st[1] * FpVar::constant(s.w[1])
            + &st[2] * FpVar::constant(s.w[2])
            + &st[3] * FpVar::constant(s.w[3])
            + &st[4] * FpVar::constant(s.w[4]);
        st[1] = &st[1] + &s0 * FpVar::constant(s.v[0]);
        st[2] = &st[2] + &s0 * FpVar::constant(s.v[1]);
        st[3] = &st[3] + &s0 * FpVar::constant(s.v[2]);
        st[4] = &st[4] + &s0 * FpVar::constant(s.v[3]);
    }
    {
        for (word, offset) in st.iter_mut().zip(p.opt_post_ark) {
            *word = &*word + FpVar::constant(offset);
            sbox_var(word)?;
        }
        apply_dense_var(st, &p.mds);
    }
    for r in half + PARTIAL + 1..FULL + PARTIAL {
        let ark = &p.ark[r];
        for i in 0..T {
            st[i] = &st[i] + FpVar::constant(ark[i]);
            sbox_var(&mut st[i])?;
        }
        apply_dense_var(st, &p.mds);
    }
    Ok(())
}

#[derive(Clone)]
pub struct HashPrefixVar {
    pub state: [FpVar<F>; T],
}

impl HashPrefixVar {
    pub fn new(cs: &Cs, total_len: usize, prefix: &[FpVar<F>]) -> Result<Self, SynthesisError> {
        debug_assert!(!prefix.is_empty() && prefix.len().is_multiple_of(RATE));
        let mut st: [FpVar<F>; T] = std::array::from_fn(|_| FpVar::zero());
        st[0] = FpVar::constant(F::from(total_len as u64));
        for chunk in prefix.chunks(RATE) {
            for (i, x) in chunk.iter().enumerate() {
                st[1 + i] = &st[1 + i] + x;
            }
            permute_var(cs, &mut st)?;
        }
        Ok(Self { state: st })
    }

    pub fn finish(&self, cs: &Cs, suffix: &[FpVar<F>]) -> Result<FpVar<F>, SynthesisError> {
        let mut st = self.state.clone();
        for chunk in suffix.chunks(RATE) {
            for (i, x) in chunk.iter().enumerate() {
                st[1 + i] = &st[1 + i] + x;
            }
            permute_var(cs, &mut st)?;
        }
        Ok(st[1].clone())
    }
}

pub fn hash_var(cs: &Cs, inputs: &[FpVar<F>]) -> Result<FpVar<F>, SynthesisError> {
    let mut st: [FpVar<F>; T] = std::array::from_fn(|_| FpVar::zero());
    st[0] = FpVar::constant(F::from(inputs.len() as u64));
    if inputs.is_empty() {
        permute_var(cs, &mut st)?;
    }
    for chunk in inputs.chunks(RATE) {
        for (i, x) in chunk.iter().enumerate() {
            st[1 + i] = &st[1 + i] + x;
        }
        permute_var(cs, &mut st)?;
    }
    Ok(st[1].clone())
}

pub fn hash2_var(cs: &Cs, a: &FpVar<F>, b: &FpVar<F>) -> Result<FpVar<F>, SynthesisError> {
    hash_var(cs, &[a.clone(), b.clone()])
}

#[cfg(test)]
mod tests {
    use ark_r1cs_std::GR1CSVar;
    use ark_r1cs_std::alloc::AllocVar;
    use ark_relations::gr1cs::ConstraintSystem;

    use super::*;

    #[test]
    fn assignment_only_permutation_matches_all_constrained_intermediates() {
        use ark_relations::gr1cs::SynthesisMode;
        let run = |matrices| {
            let cs = ConstraintSystem::<F>::new_ref();
            cs.set_mode(SynthesisMode::Prove {
                construct_matrices: matrices,
                generate_lc_assignments: matrices,
            });
            for mask in 0..32 {
                let mut state = std::array::from_fn(|i| {
                    let x = F::from((i * mask) as u64);
                    if mask & (1 << i) == 0 {
                        FpVar::constant(x)
                    } else {
                        FpVar::new_witness(cs.clone(), || Ok(x)).unwrap()
                    }
                });
                let mut raw = state.clone().map(|x| x.value().unwrap());
                for _ in 0..2 {
                    permute_var(&cs, &mut state).unwrap();
                    permute(&mut raw);
                    assert_eq!(state.clone().map(|x| x.value().unwrap()), raw);
                }
            }
            if matrices {
                assert!(cs.is_satisfied().unwrap());
            }
            cs.borrow().unwrap().witness_assignment().unwrap().to_vec()
        };
        assert_eq!(run(false), run(true));
    }

    #[test]
    fn native_and_circuit_agree() {
        let cs = ConstraintSystem::<F>::new_ref();
        for n in 0..10u64 {
            let xs: Vec<F> = (0..n).map(|i| F::from(i * 7 + 3)).collect();
            let vars: Vec<FpVar<F>> = xs
                .iter()
                .map(|x| FpVar::new_witness(cs.clone(), || Ok(*x)).unwrap())
                .collect();
            assert_eq!(hash_var(&cs, &vars).unwrap().value().unwrap(), hash(&xs), "{n} inputs");
        }
        assert!(cs.is_satisfied().unwrap());
        assert_ne!(
            hash(&[F::from(1u64), F::from(2u64)]),
            hash(&[F::from(2u64), F::from(1u64)])
        );
        assert_ne!(
            hash(&[F::from(1u64)]),
            hash(&[F::from(1u64), F::from(0u64)]),
            "length is part of the hash"
        );
        let cs = ConstraintSystem::<F>::new_ref();
        let v: Vec<FpVar<F>> = (0..4)
            .map(|i| FpVar::new_witness(cs.clone(), || Ok(F::from(i as u64))).unwrap())
            .collect();
        let _ = hash_var(&cs, &v).unwrap();
        println!("one permutation: {} constraints", cs.num_constraints());
    }
}
