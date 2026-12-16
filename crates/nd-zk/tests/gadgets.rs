use ark_r1cs_std::{GR1CSVar, alloc::AllocVar, boolean::Boolean};
use ark_relations::gr1cs::ConstraintSystem;
use ark_std::{
    UniformRand,
    rand::{RngCore, SeedableRng, rngs::StdRng},
};
use nd_zk::{F, FpVar, eddsa, poseidon, smt};

#[test]
fn prefix_agrees_with_native() {
    let mut rng = StdRng::seed_from_u64(19);
    for n in 4..=24 {
        let values = (0..n).map(|_| F::rand(&mut rng)).collect::<Vec<_>>();
        let cs = ConstraintSystem::<F>::new_ref();
        let x = values
            .iter()
            .map(|v| FpVar::new_witness(cs.clone(), || Ok(*v)).unwrap())
            .collect::<Vec<_>>();
        let expected = poseidon::hash(&values);
        assert_eq!(poseidon::hash_var(&cs, &x).unwrap().value().unwrap(), expected);
        for split in (4..=n).step_by(4) {
            let mid = poseidon::HashPrefixVar::new(&cs, n, &x[..split]).unwrap();
            assert_eq!(mid.finish(&cs, &x[split..]).unwrap().value().unwrap(), expected);
        }
        assert!(cs.is_satisfied().unwrap());
    }
}

#[test]
fn signatures_match_native() {
    let mut rng = StdRng::seed_from_u64(20);
    for i in 0..64u64 {
        let sk = eddsa::SecretKey::from_seed(&i.to_le_bytes());
        let pk = sk.public();
        let msg = if i < 3 { -F::from(i) } else { F::rand(&mut rng) };
        let sig = sk.sign(msg);
        for candidate in [msg, msg + F::from(1u64)] {
            let cs = ConstraintSystem::<F>::new_ref();
            let key = eddsa::public_key_var(&cs, &pk).unwrap();
            let sv = eddsa::SignatureVar::new_witness(&cs, &sig).unwrap();
            let mv = FpVar::new_witness(cs.clone(), || Ok(candidate)).unwrap();
            eddsa::enforce_verify(&cs, &key, &mv, &sv).unwrap();
            assert_eq!(pk.verify(candidate, &sig), msg == candidate);
            assert_eq!(cs.is_satisfied().unwrap(), msg == candidate);
        }
    }
}

#[test]
fn all_merkle_positions_agree() {
    let mut rng = StdRng::seed_from_u64(21);
    let mut tree = smt::Smt::new(11);
    let indices = (0..96u64)
        .map(|i| {
            if i < 4 {
                i * 0x155555
            } else if i < 20 {
                i - 4
            } else {
                rng.next_u64() & 0x3fffff
            }
        })
        .collect::<Vec<_>>();
    for (step, idx) in indices.iter().chain(indices.iter().rev()).copied().enumerate() {
        let cs = ConstraintSystem::<F>::new_ref();
        let w = |x: F| FpVar::new_witness(cs.clone(), || Ok(x)).unwrap();
        let bits: Vec<Boolean<F>> = (0..22)
            .map(|h| Boolean::new_witness(cs.clone(), || Ok((idx >> h) & 1 == 1)).unwrap())
            .collect();
        let sibs = tree.path(idx).iter().map(|s| s.map(&w)).collect::<Vec<_>>();
        let leaf = if step >= indices.len() && step % 2 == 0 {
            F::from(0u64)
        } else {
            F::rand(&mut rng)
        };
        let old = w(tree.get(idx));
        let root = w(tree.root());
        smt::read_var(&cs, &root, &bits, &sibs, &old).unwrap();
        let actual = smt::update_var(&cs, &root, &bits, &sibs, &old, &w(leaf)).unwrap();
        tree.update(idx, leaf);
        assert_eq!(actual.value().unwrap(), tree.root());
        assert!(cs.is_satisfied().unwrap());
    }
}
