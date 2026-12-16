use std::cell::RefCell;
use std::sync::OnceLock;

use ark_ec::twisted_edwards::TECurveConfig;
use ark_ec::{AffineRepr, CurveGroup};
use ark_ed_on_bn254::constraints::EdwardsVar;
use ark_ed_on_bn254::{EdwardsAffine as Point, EdwardsConfig, EdwardsProjective, Fr as Scalar};
use ark_ff::{BigInteger, Field, PrimeField, Zero};
use ark_r1cs_std::GR1CSVar;
use ark_r1cs_std::alloc::AllocVar;
use ark_r1cs_std::boolean::Boolean;
use ark_r1cs_std::convert::ToBitsGadget;
use ark_r1cs_std::eq::EqGadget;
use ark_r1cs_std::fields::FieldVar;
use ark_serialize::{CanonicalDeserialize, CanonicalSerialize};
use sha2::{Digest, Sha256};

use crate::{Cs, F, FpVar, SynthesisError, poseidon};

#[derive(Clone)]
pub struct SecretKey(Scalar);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicKey(pub Point);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signature {
    pub r: Point,
    pub s: Scalar,
}

fn generator() -> Point {
    Point::generator()
}

fn gen_table() -> &'static [[Point; 16]; 64] {
    static TABLE: OnceLock<[[Point; 16]; 64]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut proj = Vec::with_capacity(64 * 16);
        let mut base = generator().into_group();
        for _ in 0..64 {
            let mut acc = EdwardsProjective::zero();
            for _ in 0..16 {
                proj.push(acc);
                acc += base;
            }
            for _ in 0..4 {
                base = base + base;
            }
        }
        let aff = EdwardsProjective::normalize_batch(&proj);
        let mut out = [[Point::zero(); 16]; 64];
        for w in 0..64 {
            out[w].copy_from_slice(&aff[w * 16..(w + 1) * 16]);
        }
        out
    })
}

fn mul_generator(s: Scalar) -> EdwardsProjective {
    let table = gen_table();
    let bytes = s.into_bigint().to_bytes_le();
    let mut acc = EdwardsProjective::zero();
    for (i, &b) in bytes.iter().enumerate() {
        let lo = (b & 0x0f) as usize;
        if lo != 0 {
            acc += table[2 * i][lo];
        }
        let hi = (b >> 4) as usize;
        if hi != 0 {
            acc += table[2 * i + 1][hi];
        }
    }
    acc
}

fn point_window(p: Point) -> [Point; 16] {
    let mut proj = [EdwardsProjective::zero(); 16];
    let p_proj = p.into_group();
    for i in 1..16 {
        proj[i] = proj[i - 1] + p_proj;
    }
    let aff = EdwardsProjective::normalize_batch(&proj);
    let mut out = [Point::zero(); 16];
    out.copy_from_slice(&aff);
    out
}

fn mul_window(table: &[Point; 16], s: Scalar) -> EdwardsProjective {
    let bytes = s.into_bigint().to_bytes_le();
    let mut acc = EdwardsProjective::zero();
    let mut started = false;
    for &b in bytes.iter().rev() {
        for nib in [(b >> 4) as usize, (b & 0x0f) as usize] {
            if started {
                acc = acc + acc;
                acc = acc + acc;
                acc = acc + acc;
                acc = acc + acc;
            }
            if nib != 0 {
                if started {
                    acc += table[nib];
                } else {
                    acc = table[nib].into_group();
                    started = true;
                }
            }
        }
    }
    acc
}

struct CachedKey {
    raw: [u8; 32],
    pk: PublicKey,
    window: [Point; 16],
}

const PK_CACHE_SIZE: usize = 64;

thread_local! {
    static PK_CACHE: RefCell<Vec<Option<CachedKey>>> = RefCell::new(vec![None; PK_CACHE_SIZE]);
}

impl Clone for CachedKey {
    fn clone(&self) -> Self {
        Self {
            raw: self.raw,
            pk: self.pk,
            window: self.window,
        }
    }
}

fn challenge(r: &Point, a: &Point, msg: F) -> F {
    poseidon::hash(&[r.x, r.y, a.x, a.y, msg])
}

fn to_scalar(c: F) -> Scalar {
    Scalar::from_le_bytes_mod_order(&c.into_bigint().to_bytes_le())
}

impl SecretKey {
    pub fn from_seed(seed: &[u8]) -> Self {
        let mut h = Sha256::new();
        h.update(b"nd/zk/eddsa-seed");
        h.update(seed);
        Self(Scalar::from_le_bytes_mod_order(&h.finalize()))
    }

    pub fn public(&self) -> PublicKey {
        PublicKey(mul_generator(self.0).into_affine())
    }

    pub fn pubkey(&self) -> [u8; 32] {
        self.public().to_bytes()
    }

    pub fn sign(&self, msg: F) -> Signature {
        let a = self.public().0;
        let mut h = Sha256::new();
        h.update(b"nd/zk/eddsa-nonce");
        h.update(self.0.into_bigint().to_bytes_le());
        h.update(msg.into_bigint().to_bytes_le());
        let r = Scalar::from_le_bytes_mod_order(&h.finalize());
        let rp = mul_generator(r).into_affine();
        let s = r + to_scalar(challenge(&rp, &a, msg)) * self.0;
        Signature { r: rp, s }
    }
}

impl PublicKey {
    pub fn to_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        self.0
            .serialize_compressed(&mut out[..])
            .expect("a point compresses to 32 bytes");
        out
    }

    pub fn from_bytes(b: &[u8; 32]) -> Option<Self> {
        let p = Point::deserialize_compressed(&b[..]).ok()?;
        let pk = PublicKey(p);
        pk.is_valid().then_some(pk)
    }

    pub fn is_valid(&self) -> bool {
        self.0.is_on_curve() && self.0.is_in_correct_subgroup_assuming_on_curve() && !self.0.is_zero()
    }

    pub fn verify(&self, msg: F, sig: &Signature) -> bool {
        if !sig.r.is_on_curve() {
            return false;
        }
        let c = to_scalar(challenge(&sig.r, &self.0, msg));
        let w = point_window(self.0);
        mul_generator(sig.s) == sig.r.into_group() + mul_window(&w, c)
    }

    fn verify_with_window(&self, window: &[Point; 16], msg: F, sig: &Signature) -> bool {
        if !sig.r.is_on_curve() {
            return false;
        }
        let c = to_scalar(challenge(&sig.r, &self.0, msg));
        mul_generator(sig.s) == sig.r.into_group() + mul_window(window, c)
    }
}

impl Signature {
    pub fn to_bytes(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        self.r.serialize_compressed(&mut out[..32]).expect("32 bytes");
        self.s.serialize_compressed(&mut out[32..]).expect("32 bytes");
        out
    }

    pub fn from_bytes(b: &[u8; 64]) -> Option<Self> {
        let r = Point::deserialize_compressed(&b[..32]).ok()?;
        let s = Scalar::deserialize_compressed(&b[32..]).ok()?;
        Some(Self { r, s })
    }
}

pub fn verify_bytes(pk: &[u8; 32], msg: F, sig: &[u8; 64]) -> bool {
    let Some(sig) = Signature::from_bytes(sig) else {
        return false;
    };
    let slot = ((pk[0] as usize) ^ (pk[1] as usize) ^ (pk[31] as usize)) & (PK_CACHE_SIZE - 1);
    PK_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(entry) = &cache[slot]
            && &entry.raw == pk
        {
            return entry.pk.verify_with_window(&entry.window, msg, &sig);
        }
        let Some(decoded) = PublicKey::from_bytes(pk) else {
            return false;
        };
        let window = point_window(decoded.0);
        let ok = decoded.verify_with_window(&window, msg, &sig);
        cache[slot] = Some(CachedKey {
            raw: *pk,
            pk: decoded,
            window,
        });
        ok
    })
}

pub struct SignatureVar {
    pub r: EdwardsVar,
    pub s_bits: Vec<Boolean<F>>,
}

impl SignatureVar {
    pub fn new_witness(cs: &Cs, sig: &Signature) -> Result<Self, SynthesisError> {
        let r = EdwardsVar::new_witness(cs.clone(), || Ok(EdwardsProjective::from(sig.r)))?;
        let bits = sig.s.into_bigint().to_bits_le();
        let s_bits = bits[..Scalar::MODULUS_BIT_SIZE as usize]
            .iter()
            .map(|b| Boolean::new_witness(cs.clone(), || Ok(*b)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { r, s_bits })
    }
}

pub fn public_key_var(cs: &Cs, pk: &PublicKey) -> Result<EdwardsVar, SynthesisError> {
    EdwardsVar::new_witness(cs.clone(), || Ok(EdwardsProjective::from(pk.0)))
}

pub fn enforce_verify(cs: &Cs, pk: &EdwardsVar, msg: &FpVar<F>, sig: &SignatureVar) -> Result<(), SynthesisError> {
    enforce_verify_if(cs, pk, msg, sig, &Boolean::TRUE)
}

const FIXED_WIN_COUNT: usize = (Scalar::MODULUS_BIT_SIZE as usize).div_ceil(3);

fn gen_table_3bit() -> &'static [[Point; 8]; FIXED_WIN_COUNT] {
    static TABLE: OnceLock<[[Point; 8]; FIXED_WIN_COUNT]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut proj = Vec::with_capacity(FIXED_WIN_COUNT * 8);
        let mut base = generator().into_group();
        for _ in 0..FIXED_WIN_COUNT {
            let mut acc = EdwardsProjective::zero();
            for _ in 0..8 {
                proj.push(acc);
                acc += base;
            }
            for _ in 0..3 {
                base = base + base;
            }
        }
        let aff = EdwardsProjective::normalize_batch(&proj);
        let mut out = [[Point::zero(); 8]; FIXED_WIN_COUNT];
        for w in 0..FIXED_WIN_COUNT {
            out[w].copy_from_slice(&aff[w * 8..(w + 1) * 8]);
        }
        out
    })
}

fn ed_add(
    cs: &Cs,
    p1: &(FpVar<F>, FpVar<F>),
    p2: &(FpVar<F>, FpVar<F>),
) -> Result<(FpVar<F>, FpVar<F>), SynthesisError> {
    let a = <EdwardsConfig as TECurveConfig>::COEFF_A;
    let d = <EdwardsConfig as TECurveConfig>::COEFF_D;
    let (x1, y1) = p1;
    let (x2, y2) = p2;
    let x1y2 = x1 * y2;
    let y1x2 = y1 * x2;
    let delta = (y1 - x1 * FpVar::constant(a)) * (x2 + y2);
    let tau = &x1y2 * &y1x2;
    let num_x = &x1y2 + &y1x2;
    let num_y = &delta - &y1x2 + &x1y2 * FpVar::constant(a);
    let d_tau = &tau * FpVar::constant(d);
    let den_x = FpVar::one() + &d_tau;
    let den_y = FpVar::one() - &d_tau;
    let x3 = FpVar::new_witness(cs.clone(), || {
        let n = num_x.value()?;
        let dm = den_x.value()?.inverse().unwrap_or(F::zero());
        Ok(n * dm)
    })?;
    let y3 = FpVar::new_witness(cs.clone(), || {
        let n = num_y.value()?;
        let dm = den_y.value()?.inverse().unwrap_or(F::zero());
        Ok(n * dm)
    })?;
    den_x.mul_equals(&x3, &num_x)?;
    den_y.mul_equals(&y3, &num_y)?;
    Ok((x3, y3))
}

fn ed_double(cs: &Cs, p: &(FpVar<F>, FpVar<F>)) -> Result<(FpVar<F>, FpVar<F>), SynthesisError> {
    let a = <EdwardsConfig as TECurveConfig>::COEFF_A;
    let (x, y) = p;
    let xx = x.square()?;
    let yy = y.square()?;
    let xy = x * y;
    let ax2 = &xx * FpVar::constant(a);
    let den_x = &ax2 + &yy;
    let den_y = FpVar::constant(F::from(2u64)) - &den_x;
    let num_x = xy.double()?;
    let num_y = &yy - &ax2;
    let x2 = FpVar::new_witness(cs.clone(), || {
        let n = num_x.value()?;
        let dm = den_x.value()?.inverse().unwrap_or(F::zero());
        Ok(n * dm)
    })?;
    let y2 = FpVar::new_witness(cs.clone(), || {
        let n = num_y.value()?;
        let dm = den_y.value()?.inverse().unwrap_or(F::zero());
        Ok(n * dm)
    })?;
    den_x.mul_equals(&x2, &num_x)?;
    den_y.mul_equals(&y2, &num_y)?;
    Ok((x2, y2))
}

fn fixed_base_mul_var(cs: &Cs, bits: &[Boolean<F>]) -> Result<(FpVar<F>, FpVar<F>), SynthesisError> {
    let table = gen_table_3bit();
    let mut acc: Option<(FpVar<F>, FpVar<F>)> = None;
    for (w, chunk) in bits.chunks(3).enumerate() {
        let pts = &table[w];
        let pt = match chunk.len() {
            3 => {
                let b0 = FpVar::from(chunk[0].clone());
                let b1 = FpVar::from(chunk[1].clone());
                let b2 = FpVar::from(chunk[2].clone());
                let b01 = &b0 * &b1;
                let b02 = &b0 * &b2;
                let b12 = &b1 * &b2;
                let b012 = &b01 * &b2;
                let ind = [
                    FpVar::one() - &b0 - &b1 - &b2 + &b01 + &b02 + &b12 - &b012,
                    &b0 - &b01 - &b02 + &b012,
                    &b1 - &b01 - &b12 + &b012,
                    &b01 - &b012,
                    &b2 - &b02 - &b12 + &b012,
                    &b02 - &b012,
                    &b12 - &b012,
                    b012,
                ];
                let mut px = FpVar::zero();
                let mut py = FpVar::zero();
                for k in 0..8 {
                    px += &ind[k] * FpVar::constant(pts[k].x);
                    py += &ind[k] * FpVar::constant(pts[k].y);
                }
                (px, py)
            }
            2 => {
                let b0 = FpVar::from(chunk[0].clone());
                let b1 = FpVar::from(chunk[1].clone());
                let b01 = &b0 * &b1;
                let ind = [FpVar::one() - &b0 - &b1 + &b01, &b0 - &b01, &b1 - &b01, b01];
                let mut px = FpVar::zero();
                let mut py = FpVar::zero();
                for k in 0..4 {
                    px += &ind[k] * FpVar::constant(pts[k].x);
                    py += &ind[k] * FpVar::constant(pts[k].y);
                }
                (px, py)
            }
            _ => {
                let b0 = FpVar::from(chunk[0].clone());
                let px = FpVar::constant(pts[0].x) + &b0 * FpVar::constant(pts[1].x - pts[0].x);
                let py = FpVar::constant(pts[0].y) + &b0 * FpVar::constant(pts[1].y - pts[0].y);
                (px, py)
            }
        };
        acc = Some(match acc {
            None => pt,
            Some(a) => ed_add(cs, &a, &pt)?,
        });
    }
    Ok(acc.unwrap_or((FpVar::zero(), FpVar::one())))
}

fn var_base_mul_var(
    cs: &Cs,
    base: &(FpVar<F>, FpVar<F>),
    bits_le: &[Boolean<F>],
) -> Result<(FpVar<F>, FpVar<F>), SynthesisError> {
    let p1 = base.clone();
    let p2 = ed_double(cs, &p1)?;
    let p3 = ed_add(cs, &p2, &p1)?;
    let mut acc: Option<(FpVar<F>, FpVar<F>)> = None;
    let chunks: Vec<&[Boolean<F>]> = bits_le.chunks(2).collect();
    for chunk in chunks.into_iter().rev() {
        if let Some(a) = acc {
            let d1 = ed_double(cs, &a)?;
            acc = Some(if chunk.len() == 2 { ed_double(cs, &d1)? } else { d1 });
        }
        let q = if chunk.len() == 2 {
            let b0 = FpVar::from(chunk[0].clone());
            let b1 = FpVar::from(chunk[1].clone());
            let qx_lo = &b0 * &p1.0;
            let qx_hi = &p2.0 + &b0 * (&p3.0 - &p2.0);
            let qx = &qx_lo + &b1 * (&qx_hi - &qx_lo);
            let qy_lo = FpVar::one() + &b0 * (&p1.1 - FpVar::one());
            let qy_hi = &p2.1 + &b0 * (&p3.1 - &p2.1);
            let qy = &qy_lo + &b1 * (&qy_hi - &qy_lo);
            (qx, qy)
        } else {
            let b0 = FpVar::from(chunk[0].clone());
            let qx = &b0 * &p1.0;
            let qy = FpVar::one() + &b0 * (&p1.1 - FpVar::one());
            (qx, qy)
        };
        acc = Some(match acc {
            None => q,
            Some(a) => ed_add(cs, &a, &q)?,
        });
    }
    Ok(acc.unwrap_or((FpVar::zero(), FpVar::one())))
}

pub fn enforce_verify_if(
    cs: &Cs,
    pk: &EdwardsVar,
    msg: &FpVar<F>,
    sig: &SignatureVar,
    cond: &Boolean<F>,
) -> Result<(), SynthesisError> {
    let c = poseidon::hash_var(
        cs,
        &[
            sig.r.x.clone(),
            sig.r.y.clone(),
            pk.x.clone(),
            pk.y.clone(),
            msg.clone(),
        ],
    )?;
    let c_bits = c.to_bits_le()?;
    let lhs = fixed_base_mul_var(cs, &sig.s_bits)?;
    let c_pk = var_base_mul_var(cs, &(pk.x.clone(), pk.y.clone()), &c_bits)?;
    let rhs = ed_add(cs, &(sig.r.x.clone(), sig.r.y.clone()), &c_pk)?;
    lhs.0.conditional_enforce_equal(&rhs.0, cond)?;
    lhs.1.conditional_enforce_equal(&rhs.1, cond)
}

#[cfg(test)]
mod tests {
    use ark_relations::gr1cs::ConstraintSystem;

    use super::*;

    #[test]
    fn wire_encodings_round_trip() {
        let k = SecretKey::from_seed(b"carol");
        let sig = k.sign(F::from(5u64));
        assert_eq!(PublicKey::from_bytes(&k.pubkey()), Some(k.public()));
        assert_eq!(Signature::from_bytes(&sig.to_bytes()), Some(sig));
        assert!(verify_bytes(&k.pubkey(), F::from(5u64), &sig.to_bytes()));
        assert!(
            PublicKey::from_bytes(&[7u8; 32]).is_none(),
            "arbitrary bytes are not a valid key"
        );
    }

    #[test]
    fn native_sign_and_verify() {
        let k = SecretKey::from_seed(b"alice");
        let pk = k.public();
        assert!(pk.is_valid());
        let sig = k.sign(F::from(42u64));
        assert!(pk.verify(F::from(42u64), &sig));
        assert!(!pk.verify(F::from(43u64), &sig));
        assert!(!SecretKey::from_seed(b"bob").public().verify(F::from(42u64), &sig));
    }

    fn circuit_accepts(pk: &PublicKey, msg: F, sig: &Signature) -> (bool, usize) {
        let cs = ConstraintSystem::<F>::new_ref();
        let pkv = public_key_var(&cs, pk).unwrap();
        let m = FpVar::new_witness(cs.clone(), || Ok(msg)).unwrap();
        let sv = SignatureVar::new_witness(&cs, sig).unwrap();
        enforce_verify(&cs, &pkv, &m, &sv).unwrap();
        (cs.is_satisfied().unwrap(), cs.num_constraints())
    }

    #[test]
    fn circuit_accepts_valid_and_rejects_forged_signatures() {
        let k = SecretKey::from_seed(b"alice");
        let sig = k.sign(F::from(7u64));
        let (ok, n) = circuit_accepts(&k.public(), F::from(7u64), &sig);
        assert!(ok);
        println!("EdDSA verification: {n} constraints");
        assert!(!circuit_accepts(&k.public(), F::from(8u64), &sig).0, "wrong message");
        assert!(
            !circuit_accepts(&SecretKey::from_seed(b"eve").public(), F::from(7u64), &sig).0,
            "wrong key"
        );
        let mut bad = sig;
        bad.s += Scalar::from(1u64);
        assert!(!circuit_accepts(&k.public(), F::from(7u64), &bad).0, "tampered s");
    }
}
