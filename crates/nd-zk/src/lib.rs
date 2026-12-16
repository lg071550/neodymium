pub mod eddsa;
pub mod poseidon;
pub mod smt;
pub mod txhash;

pub use ark_bn254::Fr as F;
pub use ark_r1cs_std::fields::fp::FpVar;

pub type Cs = ark_relations::gr1cs::ConstraintSystemRef<F>;
pub use ark_relations::gr1cs::SynthesisError;
