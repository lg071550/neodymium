use std::collections::BTreeMap;

use ark_ff::Zero;
use ark_r1cs_std::boolean::Boolean;
use ark_r1cs_std::eq::EqGadget;
use ark_r1cs_std::fields::FieldVar;

use crate::{Cs, F, FpVar, SynthesisError, poseidon};

pub const ARITY: u64 = 4;

pub type Siblings = [F; 3];

#[derive(Clone)]
pub struct Smt {
    pub levels: usize,
    branch: fn(&[F]) -> F,
    defaults: Vec<F>,
    nodes: BTreeMap<(u8, u64), F>,
}

pub fn defaults(levels: usize) -> Vec<F> {
    defaults_with(levels, poseidon::hash)
}

fn defaults_with(levels: usize, branch: fn(&[F]) -> F) -> Vec<F> {
    let mut d = vec![F::zero()];
    for h in 0..levels {
        d.push(branch(&[d[h]; 4]));
    }
    d
}

impl Smt {
    pub fn new(levels: usize) -> Self {
        Self::with_branch(levels, poseidon::hash)
    }

    pub fn with_branch(levels: usize, branch: fn(&[F]) -> F) -> Self {
        assert!(levels <= 31);
        Self {
            levels,
            branch,
            defaults: defaults_with(levels, branch),
            nodes: BTreeMap::new(),
        }
    }

    fn node(&self, h: usize, i: u64) -> F {
        self.nodes.get(&(h as u8, i)).copied().unwrap_or(self.defaults[h])
    }

    pub fn root(&self) -> F {
        self.node(self.levels, 0)
    }

    pub fn get(&self, index: u64) -> F {
        self.node(0, index)
    }

    fn children(&self, h: usize, i: u64) -> [F; 4] {
        let base = i & !3;
        [0, 1, 2, 3].map(|c| self.node(h, base + c))
    }

    pub fn path(&self, index: u64) -> Vec<Siblings> {
        (0..self.levels)
            .map(|h| {
                let i = index >> (2 * h);
                let pos = (i & 3) as usize;
                let ch = self.children(h, i);
                let mut s = [F::zero(); 3];
                let mut k = 0;
                for (c, v) in ch.iter().enumerate() {
                    if c != pos {
                        s[k] = *v;
                        k += 1;
                    }
                }
                s
            })
            .collect()
    }

    pub fn update(&mut self, index: u64, leaf: F) {
        assert!(index < 1u64 << (2 * self.levels), "index out of range");
        let mut cur = leaf;
        for h in 0..=self.levels {
            let i = index >> (2 * h);
            if cur == self.defaults[h] {
                self.nodes.remove(&(h as u8, i));
            } else {
                self.nodes.insert((h as u8, i), cur);
            }
            if h == self.levels {
                break;
            }
            cur = (self.branch)(&self.children(h, i));
        }
    }
}

pub fn root_from_path(leaf: F, index: u64, path: &[Siblings]) -> F {
    root_from_path_with(leaf, index, path, poseidon::hash)
}

pub fn root_from_path_with(leaf: F, index: u64, path: &[Siblings], branch: fn(&[F]) -> F) -> F {
    let mut cur = leaf;
    for (h, s) in path.iter().enumerate() {
        let pos = ((index >> (2 * h)) & 3) as usize;
        let mut ch = [F::zero(); 4];
        let mut k = 0;
        for (c, slot) in ch.iter_mut().enumerate() {
            if c == pos {
                *slot = cur;
            } else {
                *slot = s[k];
                k += 1;
            }
        }
        cur = branch(&ch);
    }
    cur
}

type LevelSelectors = (FpVar<F>, FpVar<F>, FpVar<F>, FpVar<F>, FpVar<F>);

#[inline(always)]
fn level_selectors(b0: &Boolean<F>, b1: &Boolean<F>, s: &[FpVar<F>; 3]) -> LevelSelectors {
    let b0f = FpVar::from(b0.clone());
    let b1f = FpVar::from(b1.clone());
    let is3 = &b0f * &b1f;
    let is1 = &b0f - &is3;
    let is0 = FpVar::one() - &b0f - &b1f + &is3;
    let t_s01 = &is0 * (&s[0] - &s[1]);
    let s_sum = &s[0] + &s[1] + &s[2];
    (is0, is1, is3, t_s01, s_sum)
}

#[inline(always)]
fn place_child(
    cur: &FpVar<F>,
    s: &[FpVar<F>; 3],
    is0: &FpVar<F>,
    is1: &FpVar<F>,
    is3: &FpVar<F>,
    t_s01: &FpVar<F>,
    s_sum: &FpVar<F>,
) -> [FpVar<F>; 4] {
    let c0 = &s[0] + is0 * (cur - &s[0]);
    let c1 = &s[1] + t_s01 + is1 * (cur - &s[1]);
    let c3 = &s[2] + is3 * (cur - &s[2]);
    let c2 = cur + s_sum - &c0 - &c1 - &c3;
    [c0, c1, c2, c3]
}

pub fn path_children_var(cur: &FpVar<F>, b0: &Boolean<F>, b1: &Boolean<F>, siblings: &[FpVar<F>; 3]) -> [FpVar<F>; 4] {
    let (is0, is1, is3, t_s01, s_sum) = level_selectors(b0, b1, siblings);
    place_child(cur, siblings, &is0, &is1, &is3, &t_s01, &s_sum)
}

pub fn root_var(
    cs: &Cs,
    leaf: &FpVar<F>,
    index_bits: &[Boolean<F>],
    siblings: &[[FpVar<F>; 3]],
) -> Result<FpVar<F>, SynthesisError> {
    let mut cur = leaf.clone();
    for (h, s) in siblings.iter().enumerate() {
        let ch = path_children_var(&cur, &index_bits[2 * h], &index_bits[2 * h + 1], s);
        cur = poseidon::hash_var(cs, &ch)?;
    }
    Ok(cur)
}

pub fn read_var(
    cs: &Cs,
    root: &FpVar<F>,
    index_bits: &[Boolean<F>],
    siblings: &[[FpVar<F>; 3]],
    leaf: &FpVar<F>,
) -> Result<(), SynthesisError> {
    root_var(cs, leaf, index_bits, siblings)?.enforce_equal(root)
}

pub fn update_var(
    cs: &Cs,
    old_root: &FpVar<F>,
    index_bits: &[Boolean<F>],
    siblings: &[[FpVar<F>; 3]],
    old_leaf: &FpVar<F>,
    new_leaf: &FpVar<F>,
) -> Result<FpVar<F>, SynthesisError> {
    let mut cur_old = old_leaf.clone();
    let mut cur_new = new_leaf.clone();
    for (h, s) in siblings.iter().enumerate() {
        let (is0, is1, is3, t_s01, s_sum) = level_selectors(&index_bits[2 * h], &index_bits[2 * h + 1], s);
        let ch_old = place_child(&cur_old, s, &is0, &is1, &is3, &t_s01, &s_sum);
        cur_old = poseidon::hash_var(cs, &ch_old)?;
        let ch_new = place_child(&cur_new, s, &is0, &is1, &is3, &t_s01, &s_sum);
        cur_new = poseidon::hash_var(cs, &ch_new)?;
    }
    cur_old.enforce_equal(old_root)?;
    Ok(cur_new)
}

#[cfg(test)]
mod tests {
    use ark_r1cs_std::GR1CSVar;
    use ark_r1cs_std::alloc::AllocVar;
    use ark_relations::gr1cs::ConstraintSystem;

    use super::*;

    #[test]
    fn sparse_updates_match_a_dense_rebuild() {
        let levels = 3;
        let mut t = Smt::new(levels);
        let mut leaves = vec![F::zero(); 1 << (2 * levels)];
        for (k, i) in [3u64, 17, 3, 63, 0, 40].iter().enumerate() {
            let v = F::from(k as u64 + 100);
            t.update(*i, v);
            leaves[*i as usize] = v;
        }
        let mut level = leaves.clone();
        while level.len() > 1 {
            level = level.chunks(4).map(poseidon::hash).collect();
        }
        assert_eq!(t.root(), level[0]);
        for i in [0u64, 3, 17, 40, 63, 5] {
            assert_eq!(root_from_path(t.get(i), i, &t.path(i)), t.root(), "path of {i}");
        }
        t.update(17, F::zero());
        t.update(17, F::from(101u64));
        assert_eq!(t.root(), level[0], "removing and restoring a leaf is canonical");
    }

    #[test]
    fn circuit_update_agrees_and_rejects_a_wrong_old_leaf() {
        let levels = 10;
        let mut t = Smt::new(levels);
        t.update(5, F::from(9u64));
        t.update(1000, F::from(10u64));
        let idx = 1000u64;
        let (old_root, path, old_leaf) = (t.root(), t.path(idx), t.get(idx));
        let new_leaf = F::from(11u64);
        t.update(idx, new_leaf);
        for (claimed_old, should_pass) in [(old_leaf, true), (F::from(12u64), false)] {
            let cs = ConstraintSystem::<F>::new_ref();
            let w = |x: F| FpVar::new_witness(cs.clone(), || Ok(x)).unwrap();
            let bits: Vec<Boolean<F>> = (0..2 * levels)
                .map(|h| Boolean::new_witness(cs.clone(), || Ok((idx >> h) & 1 == 1)).unwrap())
                .collect();
            let sibs: Vec<[FpVar<F>; 3]> = path.iter().map(|s| s.map(&w)).collect();
            let new_root = update_var(&cs, &w(old_root), &bits, &sibs, &w(claimed_old), &w(new_leaf)).unwrap();
            assert_eq!(new_root.value().unwrap(), t.root());
            assert_eq!(cs.is_satisfied().unwrap(), should_pass);
            if should_pass {
                println!(
                    "leaf update, 4-ary, {levels} levels: {} constraints",
                    cs.num_constraints()
                );
            }
        }
    }
}
