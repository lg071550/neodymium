use std::time::Instant;

use ark_bn254::Bn254;
use ark_ff::UniformRand;
use ark_groth16::Groth16;
use ark_r1cs_std::alloc::AllocVar;
use ark_r1cs_std::boolean::Boolean;
use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem};
use ark_snark::SNARK;
use ark_std::rand::SeedableRng;
use ark_std::rand::rngs::StdRng;
use nd_zk::eddsa::{self, PublicKey, SecretKey, Signature, SignatureVar};
use nd_zk::smt::{self, Smt};
use nd_zk::{Cs, F, FpVar, SynthesisError};

#[derive(Clone)]
struct Update {
    index: u64,
    path: Vec<smt::Siblings>,
    old_leaf: F,
    new_leaf: F,
}

#[derive(Clone)]
struct Slot {
    pk: PublicKey,
    msg: F,
    sig: Signature,
    updates: Vec<Update>,
}

#[derive(Clone)]
struct Bench {
    depth: usize,
    first_root: F,
    last_root: F,
    slots: Vec<Slot>,
}

impl ConstraintSynthesizer<F> for Bench {
    fn generate_constraints(self, cs: Cs) -> Result<(), SynthesisError> {
        let first = FpVar::new_input(cs.clone(), || Ok(self.first_root))?;
        let last = FpVar::new_input(cs.clone(), || Ok(self.last_root))?;
        let mut root = first;
        for s in &self.slots {
            let pk = eddsa::public_key_var(&cs, &s.pk)?;
            let msg = FpVar::new_witness(cs.clone(), || Ok(s.msg))?;
            let sig = SignatureVar::new_witness(&cs, &s.sig)?;
            eddsa::enforce_verify(&cs, &pk, &msg, &sig)?;
            for u in &s.updates {
                let bits = (0..self.depth)
                    .map(|h| Boolean::new_witness(cs.clone(), || Ok((u.index >> h) & 1 == 1)))
                    .collect::<Result<Vec<_>, _>>()?;
                let sibs = u
                    .path
                    .iter()
                    .map(|x| Ok([0, 1, 2].map(|i| FpVar::new_witness(cs.clone(), || Ok(x[i])).unwrap())))
                    .collect::<Result<Vec<_>, SynthesisError>>()?;
                let old = FpVar::new_witness(cs.clone(), || Ok(u.old_leaf))?;
                let new = FpVar::new_witness(cs.clone(), || Ok(u.new_leaf))?;
                root = smt::update_var(&cs, &root, &bits, &sibs, &old, &new)?;
            }
        }
        use ark_r1cs_std::eq::EqGadget;
        root.enforce_equal(&last)
    }
}

fn build(slots: usize, updates: usize, depth: usize, rng: &mut StdRng) -> Bench {
    let mut tree = Smt::new(depth / 2);
    for i in 0..200u64 {
        tree.update(i * 7919 % (1 << depth), F::from(i + 1));
    }
    let first_root = tree.root();
    let mut out = Vec::new();
    for s in 0..slots {
        let k = SecretKey::from_seed(format!("user-{s}").as_bytes());
        let msg = F::rand(rng);
        let mut ups = Vec::new();
        for u in 0..updates {
            let index = ((s * 31 + u * 977) as u64 * 104_729) % (1 << depth);
            let (path, old_leaf) = (tree.path(index), tree.get(index));
            let new_leaf = F::rand(rng);
            tree.update(index, new_leaf);
            ups.push(Update {
                index,
                path,
                old_leaf,
                new_leaf,
            });
        }
        out.push(Slot {
            pk: k.public(),
            msg,
            sig: k.sign(msg),
            updates: ups,
        });
    }
    Bench {
        depth,
        first_root,
        last_root: tree.root(),
        slots: out,
    }
}

fn main() {
    let args: Vec<usize> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let (slots, updates, depth) = (
        args.first().copied().unwrap_or(16),
        args.get(1).copied().unwrap_or(4),
        args.get(2).copied().unwrap_or(20),
    );
    let mut rng = StdRng::seed_from_u64(1);
    let circuit = build(slots, updates, depth, &mut rng);

    let cs = ConstraintSystem::<F>::new_ref();
    circuit.clone().generate_constraints(cs.clone()).unwrap();
    assert!(cs.is_satisfied().unwrap(), "witness satisfies the circuit");
    println!(
        "{slots} slots x (1 signature + {updates} leaf updates, depth {depth}): {} constraints",
        cs.num_constraints()
    );

    let t = Instant::now();
    let (pk, vk) = Groth16::<Bn254>::circuit_specific_setup(circuit.clone(), &mut rng).unwrap();
    println!("setup:  {:.1?}", t.elapsed());
    let t = Instant::now();
    let proof = Groth16::<Bn254>::prove(&pk, circuit.clone(), &mut rng).unwrap();
    println!("prove:  {:.1?}", t.elapsed());
    let t = Instant::now();
    let ok = Groth16::<Bn254>::verify(&vk, &[circuit.first_root, circuit.last_root], &proof).unwrap();
    println!("verify: {:.1?} -> {ok}", t.elapsed());
    assert!(ok);
    let wrong = Groth16::<Bn254>::verify(&vk, &[circuit.first_root, circuit.first_root], &proof).unwrap();
    assert!(!wrong, "a proof for one root transition does not verify for another");
    println!("a different claimed final root is rejected");
}
