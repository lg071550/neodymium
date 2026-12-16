use std::collections::VecDeque;
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use ark_bn254::{Bn254, G1Affine, G1Projective, G2Affine, G2Projective};
use ark_ec::{AffineRepr, CurveGroup, VariableBaseMSM};
use ark_ff::{BigInt, FftField, Field, One, PrimeField, UniformRand, Zero};
use ark_groth16::{Groth16, PreparedVerifyingKey, Proof, ProvingKey};
use ark_poly::{EvaluationDomain, GeneralEvaluationDomain};
use ark_relations::gr1cs::{
    ConstraintSynthesizer, ConstraintSystem, OptimizationGoal, R1CS_PREDICATE_LABEL, SynthesisMode,
};
use ark_relations::utils::matrix::Matrix;
use ark_serialize::{CanonicalDeserialize, CanonicalSerialize};
use ark_snark::SNARK;
use ark_std::rand::SeedableRng;
use ark_std::rand::rngs::StdRng;
use nd_engine::records::{Genesis, MarketConfig, Params};
use nd_zk::F;
use rayon::prelude::*;

use crate::circuit::BatchCircuit;
use crate::cuda::{self, GpuKey};
use crate::model::{Regs, Settlement, SlotWitness};

pub struct Batcher {
    stream: bool,
    pub k: usize,
    pub dev: bool,
    queue: VecDeque<SlotWitness>,
    root: F,
    regs: Regs,
}

impl Batcher {
    pub fn new(k: usize, s: &Settlement) -> Self {
        assert!(k > 0, "a batch must contain at least one slot");
        Self {
            k,
            dev: false,
            stream: s.is_stream(),
            queue: VecDeque::new(),
            root: s.root(),
            regs: s.regs,
        }
    }

    pub fn stream_at(root: F, regs: Regs) -> Self {
        Self {
            stream: true,
            dev: true,
            k: crate::stream::LOCAL.slots,
            queue: VecDeque::new(),
            root,
            regs,
        }
    }

    pub fn resume(k: usize, s: &Settlement) -> Self {
        Self::new(k, s)
    }

    pub fn dev(mut self, dev: bool) -> Self {
        self.dev = dev;
        self
    }

    pub fn push(&mut self, ops: Vec<SlotWitness>) {
        self.queue.extend(ops);
    }

    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    fn cut(&mut self, slots: Vec<SlotWitness>) -> BatchCircuit {
        let root_out = slots
            .last()
            .map(|w| {
                if self.stream {
                    crate::stream::path_root(w.leaves.last().expect("path"), true)
                } else {
                    crate::model::root_after(w)
                }
            })
            .unwrap_or(self.root);
        let regs_out = slots.last().map(|w| w.regs_after).unwrap_or(self.regs);
        let quote = !self.stream && slots.iter().all(crate::circuit::quote_op);
        let b = BatchCircuit {
            root_in: self.root,
            regs_in: self.regs,
            slots,
            root_out,
            regs_out,
            quote,
            dev: self.dev,
        };
        self.root = root_out;
        self.regs = regs_out;
        b
    }

    fn stream_batch(&mut self, flush: bool) -> Option<BatchCircuit> {
        let n = crate::stream::Budget::prefix(self.queue.iter(), crate::stream::LOCAL, flush)?;
        assert!(n > 0);
        let slots = self.queue.drain(..n).collect();
        Some(self.cut(slots))
    }

    pub fn next_full(&mut self) -> Option<BatchCircuit> {
        if self.stream {
            return self.stream_batch(false);
        }
        (self.queue.len() >= self.k).then(|| {
            let slots: Vec<_> = self.queue.drain(..self.k).collect();
            self.cut(slots)
        })
    }

    pub fn flush(&mut self, s: &mut Settlement) -> Option<BatchCircuit> {
        if self.queue.is_empty() {
            return None;
        }
        if self.stream {
            return self.stream_batch(true);
        }
        while self.queue.len() < self.k {
            let n = s.noop();
            self.queue.push_back(n);
        }
        self.next_full()
    }
}

pub const CIRCUIT_VERSION: u32 = 15;

const PUBLIC_INPUTS: usize = 8;

pub struct CsrMatrix {
    pub num_rows: usize,
    pub row_ptr: Vec<u32>,
    pub col_idx: Vec<u32>,
    pub coeffs: Vec<F>,
}

impl CsrMatrix {
    fn from_ark(mat: &Matrix<F>) -> Self {
        let num_rows = mat.len();
        let nnz: usize = mat.iter().map(Vec::len).sum();
        let mut row_ptr = Vec::with_capacity(num_rows + 1);
        let mut col_idx = Vec::with_capacity(nnz);
        let mut coeffs = Vec::with_capacity(nnz);
        row_ptr.push(0u32);
        for row in mat {
            for &(coeff, col) in row {
                coeffs.push(coeff);
                col_idx.push(col as u32);
            }
            row_ptr.push(col_idx.len() as u32);
        }
        Self {
            num_rows,
            row_ptr,
            col_idx,
            coeffs,
        }
    }

    fn eval_into(&self, z: &[F], out: &mut [F]) {
        let rp = &self.row_ptr;
        let ci = &self.col_idx;
        let cf = &self.coeffs;
        out[..self.num_rows].par_iter_mut().enumerate().for_each(|(row, dst)| {
            let start = rp[row] as usize;
            let end = rp[row + 1] as usize;
            let mut acc = F::zero();
            for k in start..end {
                let c = cf[k];
                let v = z[ci[k] as usize];
                if c.is_one() {
                    acc += v;
                } else {
                    acc += c * v;
                }
            }
            *dst = acc;
        });
    }
}

pub struct CompactQuery<G> {
    pub bases: Vec<G>,

    pub indices: Vec<u32>,
}

impl<G: AffineRepr> CompactQuery<G> {
    fn from_slice(points: &[G], base_offset: usize) -> Self {
        let mut bases = Vec::with_capacity(points.len());
        let mut indices = Vec::with_capacity(points.len());
        for (i, &p) in points.iter().enumerate() {
            if !p.is_zero() {
                bases.push(p);
                indices.push((base_offset + i) as u32);
            }
        }
        Self { bases, indices }
    }
}

pub struct PreparedKey {
    shape: (usize, bool, bool),
    gpu_fallbacks: AtomicU64,
    pub num_inputs: usize,
    pub num_vars: usize,
    pub num_constraints: usize,
    pub domain_size: usize,
    pub a_csr: CsrMatrix,
    pub b_csr: CsrMatrix,
    pub c_csr: CsrMatrix,
    pub a_query: CompactQuery<G1Affine>,
    pub b_g1_query: CompactQuery<G1Affine>,
    pub b_g2_query: CompactQuery<G2Affine>,
    pub l_query: CompactQuery<G1Affine>,
    pub h_query: CompactQuery<G1Affine>,
    pub gpu: Option<GpuKey>,
}

impl PreparedKey {
    fn build(pk: &ProvingKey<Bn254>, k: usize, quote: bool, dev: bool) -> Result<Self, String> {
        Self::compile(pk, shape(k, quote, dev), (k, quote, dev))
    }

    fn compile(
        pk: &ProvingKey<Bn254>,
        circuit: impl ConstraintSynthesizer<F>,
        (k, quote, dev): (usize, bool, bool),
    ) -> Result<Self, String> {
        let cs = ConstraintSystem::<F>::new_ref();
        cs.set_optimization_goal(OptimizationGoal::Constraints);
        cs.set_mode(SynthesisMode::Prove {
            construct_matrices: true,
            generate_lc_assignments: false,
        });
        circuit
            .generate_constraints(cs.clone())
            .map_err(|e| format!("circuit preparation: {e}"))?;
        cs.finalize();
        let matrices = cs
            .to_matrices()
            .expect("r1cs matrices")
            .remove(R1CS_PREDICATE_LABEL)
            .expect("r1cs label");
        let num_inputs = cs.num_instance_variables();
        let num_vars = num_inputs + cs.num_witness_variables();
        let num_constraints = cs.num_constraints();
        let domain = GeneralEvaluationDomain::<F>::new(num_constraints + num_inputs).expect("qap domain");
        let domain_size = domain.size();

        let kind = if quote {
            "quote"
        } else if dev {
            "full-dev"
        } else {
            "full"
        };
        for (name, got, expected) in [
            ("public", pk.vk.gamma_abc_g1.len(), num_inputs),
            ("a", pk.a_query.len(), num_vars),
            ("b_g1", pk.b_g1_query.len(), num_vars),
            ("b_g2", pk.b_g2_query.len(), num_vars),
            ("l", pk.l_query.len(), num_vars - num_inputs),
            ("h", pk.h_query.len(), domain_size - 1),
        ] {
            if got != expected {
                return Err(format!(
                    "v{CIRCUIT_VERSION} {kind} k={k}: {name} query has {got} terms, expected {expected}"
                ));
            }
        }

        let a_csr = CsrMatrix::from_ark(&matrices[0]);
        let b_csr = CsrMatrix::from_ark(&matrices[1]);
        let c_csr = CsrMatrix::from_ark(&matrices[2]);

        let a_query = CompactQuery::from_slice(&pk.a_query[1..], 1);
        let b_g1_query = CompactQuery::from_slice(&pk.b_g1_query[1..], 1);
        let b_g2_query = CompactQuery::from_slice(&pk.b_g2_query[1..], 1);
        let l_query = CompactQuery::from_slice(&pk.l_query, num_inputs);
        let h_query = CompactQuery::from_slice(&pk.h_query, 0);

        let gpu = cuda::upload_key(
            num_inputs,
            num_vars,
            num_constraints,
            domain_size,
            &a_csr,
            &b_csr,
            &c_csr,
            &a_query,
            &b_g1_query,
            &b_g2_query,
            &l_query,
            &h_query,
        );
        if gpu.is_none() && require_gpu() {
            return Err(format!(
                "CUDA required for {kind} but unavailable. Check nvcc, ND_CUDA_ARCH, ND_NO_GPU, VRAM and ND_CUDA_DEVICES (unique CUDA ordinals, e.g. 0,1)."
            ));
        }

        Ok(Self {
            shape: (k, quote, dev),
            gpu_fallbacks: AtomicU64::new(0),
            num_inputs,
            num_vars,
            num_constraints,
            domain_size,
            a_csr,
            b_csr,
            c_csr,
            a_query,
            b_g1_query,
            b_g2_query,
            l_query,
            h_query,
            gpu,
        })
    }

    fn witness_map_cpu(&self, full_assignment: &[F]) -> Vec<F> {
        let domain = GeneralEvaluationDomain::<F>::new(self.domain_size).expect("qap domain");
        let coset_domain = domain.get_coset(F::GENERATOR).expect("coset domain");
        let inv_zh = domain
            .evaluate_vanishing_polynomial(F::GENERATOR)
            .inverse()
            .expect("inv zh");

        let mut a = vec![F::zero(); self.domain_size];
        let mut b = vec![F::zero(); self.domain_size];
        let mut c = vec![F::zero(); self.domain_size];

        self.a_csr.eval_into(full_assignment, &mut a);
        a[self.num_constraints..self.num_constraints + self.num_inputs]
            .copy_from_slice(&full_assignment[..self.num_inputs]);
        self.b_csr.eval_into(full_assignment, &mut b);
        self.c_csr.eval_into(full_assignment, &mut c);

        domain.ifft_in_place(&mut a);
        coset_domain.fft_in_place(&mut a);
        domain.ifft_in_place(&mut b);
        coset_domain.fft_in_place(&mut b);
        domain.ifft_in_place(&mut c);
        coset_domain.fft_in_place(&mut c);

        a.par_iter_mut()
            .zip(b.par_iter())
            .zip(c.par_iter())
            .for_each(|((ai, bi), ci)| {
                *ai = (*ai * *bi - *ci) * inv_zh;
            });
        drop(b);
        drop(c);

        coset_domain.ifft_in_place(&mut a);
        a
    }
}

fn neg_one_bigint() -> BigInt<4> {
    static NEG1: OnceLock<BigInt<4>> = OnceLock::new();
    *NEG1.get_or_init(|| (-F::one()).into_bigint())
}

fn msm_compact_g1(q: &CompactQuery<G1Affine>, scalars: &[BigInt<4>]) -> G1Projective {
    if q.bases.is_empty() {
        return G1Projective::zero();
    }
    let one = BigInt([1, 0, 0, 0]);
    let neg_one = neg_one_bigint();
    let chunk_size = 8192usize;
    let parts: Vec<(G1Projective, G1Projective, Vec<G1Affine>, Vec<BigInt<4>>)> = q
        .bases
        .par_chunks(chunk_size)
        .zip(q.indices.par_chunks(chunk_size))
        .map(|(bs, idxs)| {
            let mut pos1 = G1Projective::zero();
            let mut neg1 = G1Projective::zero();
            let mut rem_b = Vec::with_capacity(bs.len() / 2);
            let mut rem_s = Vec::with_capacity(bs.len() / 2);
            for (&base, &idx) in bs.iter().zip(idxs.iter()) {
                let s = scalars[idx as usize];
                if s.0 == [0, 0, 0, 0] {
                    continue;
                } else if s == one {
                    pos1 += base;
                } else if s == neg_one {
                    neg1 += base;
                } else {
                    rem_b.push(base);
                    rem_s.push(s);
                }
            }
            (pos1, neg1, rem_b, rem_s)
        })
        .collect();

    let mut acc = G1Projective::zero();
    let total_rem: usize = parts.iter().map(|p| p.2.len()).sum();
    let mut rem_b = Vec::with_capacity(total_rem);
    let mut rem_s = Vec::with_capacity(total_rem);
    for (pos1, neg1, rb, rs) in parts {
        acc += pos1;
        acc -= neg1;
        rem_b.extend(rb);
        rem_s.extend(rs);
    }
    if !rem_b.is_empty() {
        acc += G1Projective::msm_bigint(&rem_b, &rem_s);
    }
    acc
}

fn msm_compact_g2(q: &CompactQuery<G2Affine>, scalars: &[BigInt<4>]) -> G2Projective {
    if q.bases.is_empty() {
        return G2Projective::zero();
    }
    let one = BigInt([1, 0, 0, 0]);
    let neg_one = neg_one_bigint();
    let chunk_size = 8192usize;
    let parts: Vec<(G2Projective, G2Projective, Vec<G2Affine>, Vec<BigInt<4>>)> = q
        .bases
        .par_chunks(chunk_size)
        .zip(q.indices.par_chunks(chunk_size))
        .map(|(bs, idxs)| {
            let mut pos1 = G2Projective::zero();
            let mut neg1 = G2Projective::zero();
            let mut rem_b = Vec::with_capacity(bs.len() / 2);
            let mut rem_s = Vec::with_capacity(bs.len() / 2);
            for (&base, &idx) in bs.iter().zip(idxs.iter()) {
                let s = scalars[idx as usize];
                if s.0 == [0, 0, 0, 0] {
                    continue;
                } else if s == one {
                    pos1 += base;
                } else if s == neg_one {
                    neg1 += base;
                } else {
                    rem_b.push(base);
                    rem_s.push(s);
                }
            }
            (pos1, neg1, rem_b, rem_s)
        })
        .collect();

    let mut acc = G2Projective::zero();
    let total_rem: usize = parts.iter().map(|p| p.2.len()).sum();
    let mut rem_b = Vec::with_capacity(total_rem);
    let mut rem_s = Vec::with_capacity(total_rem);
    for (pos1, neg1, rb, rs) in parts {
        acc += pos1;
        acc -= neg1;
        rem_b.extend(rb);
        rem_s.extend(rs);
    }
    if !rem_b.is_empty() {
        acc += G2Projective::msm_bigint(&rem_b, &rem_s);
    }
    acc
}

fn setup_rng() -> StdRng {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).expect("OS randomness for the setup");
    StdRng::from_seed(seed)
}

fn shape(k: usize, quote: bool, dev: bool) -> BatchCircuit {
    let key = nd_zk::eddsa::SecretKey::from_seed(b"setup").pubkey();
    let g = Genesis {
        params: Params::default(),
        markets: vec![MarketConfig::new(1, "SETUP")],
        frontend_keys: vec![],
        pool_owner: [0; 20],
        pool_key: key,
        pool_seed: 0,
        oracle_key: [0; 32],
        rules: nd_engine::records::RULES_CURRENT,
    };
    let mut s = Settlement::genesis(&g);
    let mut b = Batcher::new(k, &s).dev(dev);
    let pad: Vec<_> = (0..k).map(|_| s.noop()).collect();
    b.push(pad);
    let mut c = b.next_full().expect("k noops");
    c.quote = quote;
    c
}

fn require_gpu() -> bool {
    std::env::var_os("ND_REQUIRE_GPU").is_some_and(|v| v == "1") || std::env::var_os("ND_CUDA_DEVICES").is_some()
}

pub struct Keys {
    pub pk: ProvingKey<Bn254>,
    pub pvk: PreparedVerifyingKey<Bn254>,

    pub insecure: bool,
    prepared: OnceLock<Result<Arc<PreparedKey>, String>>,
}

impl Keys {
    fn from_pk(pk: ProvingKey<Bn254>, insecure: bool) -> Self {
        let pvk = Groth16::<Bn254>::process_vk(&pk.vk).expect("vk");
        Self {
            pk,
            pvk,
            insecure,
            prepared: OnceLock::new(),
        }
    }

    fn setup(k: usize, quote: bool, dev: bool) -> Self {
        let mut rng = setup_rng();
        let (pk, vk) = Groth16::<Bn254>::circuit_specific_setup(shape(k, quote, dev), &mut rng).expect("setup");
        let pvk = Groth16::<Bn254>::process_vk(&vk).expect("vk");
        Self {
            pk,
            pvk,
            insecure: true,
            prepared: OnceLock::new(),
        }
    }

    pub fn load(file: &Path, insecure: bool) -> std::io::Result<Self> {
        Self::read(file, insecure, ark_serialize::Validate::Yes)
    }

    fn read(file: &Path, insecure: bool, validate: ark_serialize::Validate) -> io::Result<Self> {
        Self::read_with_inputs(file, insecure, validate, PUBLIC_INPUTS)
    }
    fn read_with_inputs(
        file: &Path,
        insecure: bool,
        validate: ark_serialize::Validate,
        inputs: usize,
    ) -> io::Result<Self> {
        let bytes = std::fs::read(file)?;
        let mut input = &bytes[..];
        let pk = ProvingKey::<Bn254>::deserialize_with_mode(&mut input, ark_serialize::Compress::No, validate)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("proving key: {e}")))?;
        if !input.is_empty() || pk.vk.gamma_abc_g1.len() != inputs + 1 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "unexpected key length or public input count",
            ));
        }
        Ok(Self::from_pk(pk, insecure))
    }

    fn cached(dir: &Path, k: usize, quote: bool, dev: bool, create: bool) -> io::Result<Self> {
        let name = match (quote, dev) {
            (true, _) => "quote",
            (false, false) => "full",
            (false, true) => "full-dev",
        };
        let file = dir.join(format!("settle-v{CIRCUIT_VERSION}-{name}-k{k}.pk"));

        match Self::read(&file, true, ark_serialize::Validate::No) {
            Ok(keys) => return Ok(keys),
            Err(e) if create && e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", file.display()))),
        }
        let keys = Self::setup(k, quote, dev);
        std::fs::create_dir_all(dir)?;
        let mut out = io::BufWriter::new(std::fs::File::create_new(&file)?);
        keys.pk.serialize_uncompressed(&mut out).map_err(io::Error::other)?;
        out.flush()?;
        out.get_ref().sync_all()?;
        Ok(keys)
    }

    fn try_prepared(&self, k: usize, quote: bool, dev: bool) -> Result<&Arc<PreparedKey>, String> {
        let prepared = self
            .prepared
            .get_or_init(|| PreparedKey::build(&self.pk, k, quote, dev).map(Arc::new))
            .as_ref()
            .map_err(Clone::clone)?;
        if prepared.shape != (k, quote, dev) {
            return Err("key already prepared for a different settlement circuit".to_owned());
        }
        Ok(prepared)
    }

    pub fn prepared(&self, k: usize, quote: bool, dev: bool) -> &Arc<PreparedKey> {
        self.try_prepared(k, quote, dev).expect("settlement key compatibility")
    }
}

pub struct Prover {
    pub k: usize,
    pub dev: bool,
    pub full: Keys,
    pub quote: Keys,
}

impl Prover {
    pub fn setup(k: usize, dev: bool) -> Self {
        Self {
            k,
            dev,
            full: Keys::setup(k, false, dev),
            quote: Keys::setup(k, true, false),
        }
    }

    pub fn load_or_setup(dir: &Path, k: usize, dev: bool) -> Self {
        Self::local(dir, k, dev, true).expect("local proving keys")
    }

    pub fn local(dir: &Path, k: usize, dev: bool, create: bool) -> io::Result<Self> {
        if k == 0 {
            return Err(io::Error::new(ErrorKind::InvalidInput, "empty settlement batch"));
        }
        Ok(Self {
            k,
            dev,
            full: Keys::cached(dir, k, false, dev, create)?,
            quote: Keys::cached(dir, k, true, false, create)?,
        })
    }

    pub fn warm_up(&self) {
        self.try_warm_up().expect("prepare settlement keys");
    }

    pub fn try_warm_up(&self) -> Result<(), String> {
        self.full.try_prepared(self.k, false, self.dev)?;
        self.quote.try_prepared(self.k, true, false)?;
        Ok(())
    }

    pub fn backend(&self, quote: bool) -> &'static str {
        let key = if quote { &self.quote } else { &self.full };
        if key.prepared(self.k, quote, !quote && self.dev).gpu.is_some() {
            "CUDA"
        } else {
            "CPU"
        }
    }

    pub fn gpu_active(&self) -> bool {
        self.gpu_count() != 0
    }

    pub fn gpu_count(&self) -> usize {
        self.full
            .prepared(self.k, false, self.dev)
            .gpu
            .as_ref()
            .or_else(|| self.quote.prepared(self.k, true, false).gpu.as_ref())
            .map_or(0, GpuKey::device_count)
    }

    pub fn prove(&self, c: BatchCircuit) -> Proof<Bn254> {
        let mut rng = setup_rng();
        self.prove_with_rng(&c, &mut rng)
    }

    pub fn synthesize(&self, c: &BatchCircuit) -> Vec<F> {
        assert_eq!(c.slots.len(), self.k);
        assert!(
            c.quote || c.dev == self.dev,
            "a batch cut for the other build of the circuit"
        );
        c.synthesize_assignment().expect("witness synthesis")
    }

    pub fn prove_assignment(&self, quote: bool, full_assignment: &[F]) -> Proof<Bn254> {
        let mut rng = setup_rng();
        self.prove_assignment_with_rng(quote, full_assignment, &mut rng)
    }

    pub fn prove_with_rng(&self, c: &BatchCircuit, rng: &mut impl ark_std::rand::Rng) -> Proof<Bn254> {
        let full_assignment = self.synthesize(c);
        self.prove_assignment_with_rng(c.quote, &full_assignment, rng)
    }

    pub fn prove_assignment_with_rng(
        &self,
        quote: bool,
        full_assignment: &[F],
        rng: &mut impl ark_std::rand::Rng,
    ) -> Proof<Bn254> {
        let keys = if quote { &self.quote } else { &self.full };
        let prep = keys.prepared(self.k, quote, if quote { false } else { self.dev });
        prove_prepared(&keys.pk, prep, full_assignment, rng)
    }

    pub fn verify_kind(&self, quote: bool, public: &[F], proof: &Proof<Bn254>) -> bool {
        let keys = if quote { &self.quote } else { &self.full };
        public.len() == PUBLIC_INPUTS
            && Groth16::<Bn254>::verify_with_processed_vk(&keys.pvk, public, proof).unwrap_or(false)
    }

    pub fn verify(&self, public: &[F], proof: &Proof<Bn254>) -> bool {
        self.verify_kind(false, public, proof) || self.verify_kind(true, public, proof)
    }
}

fn prove_prepared(
    pk: &ProvingKey<Bn254>,
    prep: &PreparedKey,
    full_assignment: &[F],
    rng: &mut impl ark_std::rand::Rng,
) -> Proof<Bn254> {
    assert_eq!(
        full_assignment.len(),
        prep.num_vars,
        "witness length does not match prepared circuit (proving key out of date?)"
    );

    let r = F::rand(rng);
    let s = F::rand(rng);

    let accelerated = prep
        .gpu
        .as_ref()
        .and_then(|gpu| cuda::prove_on_gpu(gpu, full_assignment));
    let (a_acc, b1_acc, b2_acc, l_acc, h_acc) = if let Some(res) = accelerated {
        (res.a_acc, res.b1_acc, res.b2_acc, res.l_acc, res.h_acc)
    } else {
        if prep.gpu.is_some() {
            let failures = prep.gpu_fallbacks.fetch_add(1, Ordering::Relaxed) + 1;
            let kind = if prep.shape.1 { "quote" } else { "full" };
            assert!(!require_gpu(), "CUDA required but {kind} proving failed");
            eprintln!("CUDA failed for {kind}, using CPU (fallback count {failures})");
        }
        let scalars: Vec<BigInt<4>> = full_assignment.par_iter().map(|x| x.into_bigint()).collect();
        let ((h_acc, b2_acc), (l_acc, (a_acc, b1_acc))) = rayon::join(
            || {
                rayon::join(
                    || {
                        let h = prep.witness_map_cpu(full_assignment);
                        let h_scalars: Vec<BigInt<4>> = h.par_iter().map(|x| x.into_bigint()).collect();
                        msm_compact_g1(&prep.h_query, &h_scalars)
                    },
                    || msm_compact_g2(&prep.b_g2_query, &scalars),
                )
            },
            || {
                rayon::join(
                    || msm_compact_g1(&prep.l_query, &scalars),
                    || {
                        rayon::join(
                            || msm_compact_g1(&prep.a_query, &scalars),
                            || {
                                if !r.is_zero() {
                                    msm_compact_g1(&prep.b_g1_query, &scalars)
                                } else {
                                    G1Projective::zero()
                                }
                            },
                        )
                    },
                )
            },
        );
        (a_acc, b1_acc, b2_acc, l_acc, h_acc)
    };

    let mut g_a = pk.delta_g1 * r;
    g_a += a_acc;
    g_a += pk.a_query[0];
    g_a += pk.vk.alpha_g1;

    let g1_b = if !r.is_zero() {
        let mut gb = pk.delta_g1 * s;
        gb += b1_acc;
        gb += pk.b_g1_query[0];
        gb += pk.beta_g1;
        gb
    } else {
        G1Projective::zero()
    };

    let mut g2_b = pk.vk.delta_g2 * s;
    g2_b += b2_acc;
    g2_b += pk.b_g2_query[0];
    g2_b += pk.vk.beta_g2;

    let r_s_delta_g1 = pk.delta_g1 * (r * s);
    let mut g_c = g_a * s;
    g_c += g1_b * r;
    g_c -= r_s_delta_g1;
    g_c += l_acc;
    g_c += h_acc;

    Proof {
        a: g_a.into_affine(),
        b: g2_b.into_affine(),
        c: g_c.into_affine(),
    }
}

pub(crate) struct KernelKey {
    keys: Keys,
    prep: PreparedKey,
}

impl KernelKey {
    pub(crate) fn local<C: ConstraintSynthesizer<F> + Clone>(
        circuit: C,
        path: &Path,
        create: bool,
        inputs: usize,
    ) -> Result<Self, String> {
        let keys = match Keys::read_with_inputs(path, true, ark_serialize::Validate::No, inputs) {
            Ok(k) => k,
            Err(e) if create && e.kind() == ErrorKind::NotFound => {
                let (pk, _) = Groth16::<Bn254>::circuit_specific_setup(circuit.clone(), &mut setup_rng())
                    .map_err(|e| e.to_string())?;
                if pk.vk.gamma_abc_g1.len() != inputs + 1 {
                    return Err("unexpected kernel input count".into());
                }
                let mut out = io::BufWriter::new(std::fs::File::create_new(path).map_err(|e| e.to_string())?);
                pk.serialize_uncompressed(&mut out).map_err(|e| e.to_string())?;
                out.flush()
                    .and_then(|_| out.get_ref().sync_all())
                    .map_err(|e| e.to_string())?;
                Keys::from_pk(pk, true)
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let prep = PreparedKey::compile(&keys.pk, circuit, (0, false, false))?;
        Ok(Self { keys, prep })
    }

    pub(crate) fn keys(&self) -> &Keys {
        &self.keys
    }
    pub(crate) fn prepared(&self) -> &PreparedKey {
        &self.prep
    }
    pub(crate) fn prove(&self, z: &[F]) -> Proof<Bn254> {
        prove_prepared(&self.keys.pk, &self.prep, z, &mut setup_rng())
    }
    pub(crate) fn verify(&self, public: &[F], proof: &Proof<Bn254>) -> bool {
        let bases = &self.keys.pvk.vk.gamma_abc_g1;
        if public.len() + 1 != self.prep.num_inputs || bases.len() != self.prep.num_inputs {
            return false;
        }
        let Ok(linear) = G1Projective::msm(&bases[1..], public) else {
            return false;
        };
        let inputs = linear + bases[0];
        Groth16::<Bn254>::verify_proof_with_prepared_inputs(&self.keys.pvk, proof, &inputs).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_deployments_never_generate_or_replace_missing_or_broken_keys() {
        let mut id = [0; 8];
        getrandom::fill(&mut id).unwrap();
        let dir = std::env::temp_dir().join(format!("nd-cache-{}", hex::encode(id)));
        assert_eq!(
            Prover::local(&dir, 1, false, false).err().unwrap().kind(),
            ErrorKind::NotFound
        );
        assert!(!dir.exists());
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join(format!("settle-v{CIRCUIT_VERSION}-full-k1.pk"));
        std::fs::write(&file, [1, 2]).unwrap();
        assert_eq!(
            Prover::local(&dir, 1, false, true).err().unwrap().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(std::fs::read(&file).unwrap(), [1, 2]);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn incomplete_key_is_refused_before_query_slicing() {
        let mut keys = Keys::setup(1, true, false);
        keys.pk.a_query.clear();
        let err = keys.try_prepared(1, true, false).err().expect("shape mismatch");
        assert!(err.contains("a query has 0 terms"), "{err}");
    }

    #[test]
    fn eight_slot_order_batches_fit_the_smaller_evaluation_domain() {
        let rows = |k| {
            let cs = ConstraintSystem::<F>::new_ref();
            cs.set_mode(SynthesisMode::Setup);
            shape(k, true, false).generate_constraints(cs.clone()).unwrap();
            cs.num_constraints() + cs.num_instance_variables()
        };
        let first = rows(1);
        let next = rows(2) - first;
        assert!(first + 7 * next <= (1 << 18));
    }

    #[test]
    fn parallel_witness_and_fast_prover_match_ark_groth16_bit_for_bit() {
        let k = 2;
        let prover = Prover::setup(k, false);
        for quote in [false, true] {
            let batch = shape(k, quote, false);
            let par_assign = batch.synthesize_assignment().unwrap();

            let cs = ConstraintSystem::<F>::new_ref();
            cs.set_optimization_goal(OptimizationGoal::Constraints);
            cs.set_mode(SynthesisMode::Prove {
                construct_matrices: false,
                generate_lc_assignments: false,
            });
            batch.clone().generate_constraints(cs.clone()).unwrap();
            let p = cs.borrow().unwrap();
            let mut seq_assign = p.instance_assignment().unwrap().to_vec();
            seq_assign.extend_from_slice(p.witness_assignment().unwrap());
            drop(p);
            assert_eq!(
                par_assign, seq_assign,
                "parallel witness synthesis must match sequential bit-for-bit (quote={quote})"
            );

            let mut rng_fast = StdRng::seed_from_u64(0x1234_5678);
            let fast_proof = prover.prove_with_rng(&batch, &mut rng_fast);
            let public = batch.public_inputs();
            assert!(
                prover.verify_kind(quote, &public, &fast_proof),
                "fast proof must verify (quote={quote})"
            );

            let mut rng_ref = StdRng::seed_from_u64(0x1234_5678);
            let keys = if quote { &prover.quote } else { &prover.full };
            let ref_proof = Groth16::<Bn254>::prove(&keys.pk, batch, &mut rng_ref).unwrap();
            assert_eq!(
                fast_proof, ref_proof,
                "fast proof (GPU or CPU) must match reference ark-groth16 bit-for-bit (quote={quote})"
            );
        }
    }
}
