use ark_relations::gr1cs::{ConstraintSynthesizer, ConstraintSystem};
use nd_settle::model::Settlement;
use nd_settle::prove::Batcher;
use nd_zk::F;

fn count(k: usize, quote: bool) -> usize {
    let key = nd_zk::eddsa::SecretKey::from_seed(b"p").pubkey();
    let g = nd_engine::records::Genesis {
        params: Default::default(),
        markets: vec![nd_engine::records::MarketConfig::new(1, "P")],
        frontend_keys: vec![],
        pool_owner: [0; 20],
        pool_key: key,
        pool_seed: 5,
        oracle_key: [0; 32],
        rules: nd_engine::records::RULES_CURRENT,
    };
    let mut s = Settlement::genesis(&g);
    let mut b = Batcher::new(k, &s);
    let pad: Vec<_> = (0..k).map(|_| s.noop()).collect();
    b.push(pad);
    let mut batch = b.next_full().unwrap();
    batch.quote = quote;
    let cs = ConstraintSystem::<F>::new_ref();
    batch.generate_constraints(cs.clone()).unwrap();
    cs.num_constraints()
}

fn main() {
    for (name, quote) in [("full", false), ("quote", true)] {
        let (a, b) = (count(1, quote), count(2, quote));
        println!("{name}: {} constraints per slot ({} fixed per batch)", b - a, 2 * a - b);
    }
}
