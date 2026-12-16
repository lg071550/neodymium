#include <stdint.h>

static constexpr uint32_t FR_P0 = 0xf0000001u;
static constexpr uint32_t FR_P1 = 0x43e1f593u;
static constexpr uint32_t FR_P2 = 0x79b97091u;
static constexpr uint32_t FR_P3 = 0x2833e848u;
static constexpr uint32_t FR_P4 = 0x8181585du;
static constexpr uint32_t FR_P5 = 0xb85045b6u;
static constexpr uint32_t FR_P6 = 0xe131a029u;
static constexpr uint32_t FR_P7 = 0x30644e72u;
static constexpr uint32_t FR_INV = 0xefffffffu;

static constexpr uint32_t FQ_P0 = 0xd87cfd47u;
static constexpr uint32_t FQ_P1 = 0x3c208c16u;
static constexpr uint32_t FQ_P2 = 0x6871ca8du;
static constexpr uint32_t FQ_P3 = 0x97816a91u;
static constexpr uint32_t FQ_P4 = 0x8181585du;
static constexpr uint32_t FQ_P5 = 0xb85045b6u;
static constexpr uint32_t FQ_P6 = 0xe131a029u;
static constexpr uint32_t FQ_P7 = 0x30644e72u;
static constexpr uint32_t FQ_INV = 0xe4866389u;

static constexpr uint32_t FQ_ONE0 = 0xc58f0d9du;
static constexpr uint32_t FQ_ONE1 = 0xd35d438du;
static constexpr uint32_t FQ_ONE2 = 0xf5c70b3du;
static constexpr uint32_t FQ_ONE3 = 0x0a78eb28u;
static constexpr uint32_t FQ_ONE4 = 0x7879462cu;
static constexpr uint32_t FQ_ONE5 = 0x666ea36fu;
static constexpr uint32_t FQ_ONE6 = 0x9a07df2fu;
static constexpr uint32_t FQ_ONE7 = 0x0e0a77c1u;

struct __align__(16) Fp256 {
    uint32_t d[8];
};

struct Fq2 {
    Fp256 c0;
    Fp256 c1;
};

struct G1Affine {
    Fp256 x;
    Fp256 y;
};

struct G1Xyzz {
    Fp256 x;
    Fp256 y;
    Fp256 zz;
    Fp256 zzz;
};

struct G2Affine {
    Fq2 x;
    Fq2 y;
};

struct G2Xyzz {
    Fq2 x;
    Fq2 y;
    Fq2 zz;
    Fq2 zzz;
};

__device__ __forceinline__ Fp256 fp_zero() {
    Fp256 r = {{0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u}};
    return r;
}

__device__ __forceinline__ bool fp_is_zero(const Fp256& a) {
    return (a.d[0] | a.d[1] | a.d[2] | a.d[3] | a.d[4] | a.d[5] | a.d[6] | a.d[7]) == 0u;
}

template <uint32_t P0, uint32_t P1, uint32_t P2, uint32_t P3,
          uint32_t P4, uint32_t P5, uint32_t P6, uint32_t P7>
__device__ __forceinline__ Fp256 fp_reduce_once(const Fp256& a) {
    uint32_t s[8], borrow;
    asm(
        "sub.cc.u32  %0, %9,  %17;\n\t"
        "subc.cc.u32 %1, %10, %18;\n\t"
        "subc.cc.u32 %2, %11, %19;\n\t"
        "subc.cc.u32 %3, %12, %20;\n\t"
        "subc.cc.u32 %4, %13, %21;\n\t"
        "subc.cc.u32 %5, %14, %22;\n\t"
        "subc.cc.u32 %6, %15, %23;\n\t"
        "subc.cc.u32 %7, %16, %24;\n\t"
        "subc.u32    %8, 0,   0;\n\t"
        : "=r"(s[0]), "=r"(s[1]), "=r"(s[2]), "=r"(s[3]),
          "=r"(s[4]), "=r"(s[5]), "=r"(s[6]), "=r"(s[7]), "=r"(borrow)
        : "r"(a.d[0]), "r"(a.d[1]), "r"(a.d[2]), "r"(a.d[3]),
          "r"(a.d[4]), "r"(a.d[5]), "r"(a.d[6]), "r"(a.d[7]),
          "r"(P0), "r"(P1), "r"(P2), "r"(P3),
          "r"(P4), "r"(P5), "r"(P6), "r"(P7)
    );
    Fp256 r;
    if (borrow == 0u) {
        #pragma unroll
        for (int i = 0; i < 8; i++) r.d[i] = s[i];
    } else {
        #pragma unroll
        for (int i = 0; i < 8; i++) r.d[i] = a.d[i];
    }
    return r;
}

template <uint32_t P0, uint32_t P1, uint32_t P2, uint32_t P3,
          uint32_t P4, uint32_t P5, uint32_t P6, uint32_t P7>
__device__ __forceinline__ Fp256 fp_add(const Fp256& a, const Fp256& b) {
    Fp256 r;
    asm(
        "add.cc.u32  %0, %8,  %16;\n\t"
        "addc.cc.u32 %1, %9,  %17;\n\t"
        "addc.cc.u32 %2, %10, %18;\n\t"
        "addc.cc.u32 %3, %11, %19;\n\t"
        "addc.cc.u32 %4, %12, %20;\n\t"
        "addc.cc.u32 %5, %13, %21;\n\t"
        "addc.cc.u32 %6, %14, %22;\n\t"
        "addc.u32    %7, %15, %23;\n\t"
        : "=r"(r.d[0]), "=r"(r.d[1]), "=r"(r.d[2]), "=r"(r.d[3]),
          "=r"(r.d[4]), "=r"(r.d[5]), "=r"(r.d[6]), "=r"(r.d[7])
        : "r"(a.d[0]), "r"(a.d[1]), "r"(a.d[2]), "r"(a.d[3]),
          "r"(a.d[4]), "r"(a.d[5]), "r"(a.d[6]), "r"(a.d[7]),
          "r"(b.d[0]), "r"(b.d[1]), "r"(b.d[2]), "r"(b.d[3]),
          "r"(b.d[4]), "r"(b.d[5]), "r"(b.d[6]), "r"(b.d[7])
    );
    return fp_reduce_once<P0, P1, P2, P3, P4, P5, P6, P7>(r);
}

template <uint32_t P0, uint32_t P1, uint32_t P2, uint32_t P3,
          uint32_t P4, uint32_t P5, uint32_t P6, uint32_t P7>
__device__ __forceinline__ Fp256 fp_sub(const Fp256& a, const Fp256& b) {
    Fp256 r;
    uint32_t borrow;
    asm(
        "sub.cc.u32  %0, %9,  %17;\n\t"
        "subc.cc.u32 %1, %10, %18;\n\t"
        "subc.cc.u32 %2, %11, %19;\n\t"
        "subc.cc.u32 %3, %12, %20;\n\t"
        "subc.cc.u32 %4, %13, %21;\n\t"
        "subc.cc.u32 %5, %14, %22;\n\t"
        "subc.cc.u32 %6, %15, %23;\n\t"
        "subc.cc.u32 %7, %16, %24;\n\t"
        "subc.u32    %8, 0,   0;\n\t"
        : "=r"(r.d[0]), "=r"(r.d[1]), "=r"(r.d[2]), "=r"(r.d[3]),
          "=r"(r.d[4]), "=r"(r.d[5]), "=r"(r.d[6]), "=r"(r.d[7]), "=r"(borrow)
        : "r"(a.d[0]), "r"(a.d[1]), "r"(a.d[2]), "r"(a.d[3]),
          "r"(a.d[4]), "r"(a.d[5]), "r"(a.d[6]), "r"(a.d[7]),
          "r"(b.d[0]), "r"(b.d[1]), "r"(b.d[2]), "r"(b.d[3]),
          "r"(b.d[4]), "r"(b.d[5]), "r"(b.d[6]), "r"(b.d[7])
    );
    if (borrow != 0u) {
        asm(
            "add.cc.u32  %0, %0, %8;\n\t"
            "addc.cc.u32 %1, %1, %9;\n\t"
            "addc.cc.u32 %2, %2, %10;\n\t"
            "addc.cc.u32 %3, %3, %11;\n\t"
            "addc.cc.u32 %4, %4, %12;\n\t"
            "addc.cc.u32 %5, %5, %13;\n\t"
            "addc.cc.u32 %6, %6, %14;\n\t"
            "addc.u32    %7, %7, %15;\n\t"
            : "+r"(r.d[0]), "+r"(r.d[1]), "+r"(r.d[2]), "+r"(r.d[3]),
              "+r"(r.d[4]), "+r"(r.d[5]), "+r"(r.d[6]), "+r"(r.d[7])
            : "r"(P0), "r"(P1), "r"(P2), "r"(P3),
              "r"(P4), "r"(P5), "r"(P6), "r"(P7)
        );
    }
    return r;
}

template <uint32_t P0, uint32_t P1, uint32_t P2, uint32_t P3,
          uint32_t P4, uint32_t P5, uint32_t P6, uint32_t P7>
__device__ __forceinline__ Fp256 fp_neg(const Fp256& a) {
    if (fp_is_zero(a)) return a;
    Fp256 r;
    asm(
        "sub.cc.u32  %0, %8,  %16;\n\t"
        "subc.cc.u32 %1, %9,  %17;\n\t"
        "subc.cc.u32 %2, %10, %18;\n\t"
        "subc.cc.u32 %3, %11, %19;\n\t"
        "subc.cc.u32 %4, %12, %20;\n\t"
        "subc.cc.u32 %5, %13, %21;\n\t"
        "subc.cc.u32 %6, %14, %22;\n\t"
        "subc.u32    %7, %15, %23;\n\t"
        : "=r"(r.d[0]), "=r"(r.d[1]), "=r"(r.d[2]), "=r"(r.d[3]),
          "=r"(r.d[4]), "=r"(r.d[5]), "=r"(r.d[6]), "=r"(r.d[7])
        : "r"(P0), "r"(P1), "r"(P2), "r"(P3),
          "r"(P4), "r"(P5), "r"(P6), "r"(P7),
          "r"(a.d[0]), "r"(a.d[1]), "r"(a.d[2]), "r"(a.d[3]),
          "r"(a.d[4]), "r"(a.d[5]), "r"(a.d[6]), "r"(a.d[7])
    );
    return r;
}

__device__ __forceinline__ void add_product(uint32_t (&t)[9], const Fp256& a, uint32_t b) {
    uint64_t x[8];
    #pragma unroll
    for (int j = 0; j < 8; ++j) {
        x[j] = (uint64_t)a.d[j] * b + t[j];
    }
    t[0] = (uint32_t)x[0];
    asm(
        "add.cc.u32  %0, %8,  %16;\n\t"
        "addc.cc.u32 %1, %9,  %17;\n\t"
        "addc.cc.u32 %2, %10, %18;\n\t"
        "addc.cc.u32 %3, %11, %19;\n\t"
        "addc.cc.u32 %4, %12, %20;\n\t"
        "addc.cc.u32 %5, %13, %21;\n\t"
        "addc.cc.u32 %6, %14, %22;\n\t"
        "addc.u32    %7, %15, %23;\n\t"
        : "=r"(t[1]), "=r"(t[2]), "=r"(t[3]), "=r"(t[4]),
          "=r"(t[5]), "=r"(t[6]), "=r"(t[7]), "=r"(t[8])
        : "r"((uint32_t)x[1]), "r"((uint32_t)x[2]), "r"((uint32_t)x[3]), "r"((uint32_t)x[4]),
          "r"((uint32_t)x[5]), "r"((uint32_t)x[6]), "r"((uint32_t)x[7]), "r"(t[8]),
          "r"((uint32_t)(x[0] >> 32)), "r"((uint32_t)(x[1] >> 32)), "r"((uint32_t)(x[2] >> 32)), "r"((uint32_t)(x[3] >> 32)),
          "r"((uint32_t)(x[4] >> 32)), "r"((uint32_t)(x[5] >> 32)), "r"((uint32_t)(x[6] >> 32)), "r"((uint32_t)(x[7] >> 32))
    );
}

template <uint32_t P0, uint32_t P1, uint32_t P2, uint32_t P3,
          uint32_t P4, uint32_t P5, uint32_t P6, uint32_t P7, uint32_t INV>
__device__ __forceinline__ Fp256 fp_mul(const Fp256& a, const Fp256& b) {
    const Fp256 modulus = {{P0, P1, P2, P3, P4, P5, P6, P7}};
    uint32_t t[9] = {};
    #pragma unroll
    for (int i = 0; i < 8; ++i) {
        add_product(t, a, b.d[i]);
        add_product(t, modulus, t[0] * INV);
        #pragma unroll
        for (int j = 0; j < 8; ++j) t[j] = t[j+1];
        t[8] = 0;
    }
    Fp256 r;
    #pragma unroll
    for (int i = 0; i < 8; i++) r.d[i] = t[i];
    return fp_reduce_once<P0, P1, P2, P3, P4, P5, P6, P7>(r);
}

__device__ __forceinline__ Fp256 fr_add(const Fp256& a, const Fp256& b) {
    return fp_add<FR_P0, FR_P1, FR_P2, FR_P3, FR_P4, FR_P5, FR_P6, FR_P7>(a, b);
}
__device__ __forceinline__ Fp256 fr_sub(const Fp256& a, const Fp256& b) {
    return fp_sub<FR_P0, FR_P1, FR_P2, FR_P3, FR_P4, FR_P5, FR_P6, FR_P7>(a, b);
}
__device__ __forceinline__ Fp256 fr_mul(const Fp256& a, const Fp256& b) {
    return fp_mul<FR_P0, FR_P1, FR_P2, FR_P3, FR_P4, FR_P5, FR_P6, FR_P7, FR_INV>(a, b);
}

__device__ __forceinline__ Fp256 fq_add(const Fp256& a, const Fp256& b) {
    return fp_add<FQ_P0, FQ_P1, FQ_P2, FQ_P3, FQ_P4, FQ_P5, FQ_P6, FQ_P7>(a, b);
}
__device__ __forceinline__ Fp256 fq_sub(const Fp256& a, const Fp256& b) {
    return fp_sub<FQ_P0, FQ_P1, FQ_P2, FQ_P3, FQ_P4, FQ_P5, FQ_P6, FQ_P7>(a, b);
}
__device__ __forceinline__ Fp256 fq_neg(const Fp256& a) {
    return fp_neg<FQ_P0, FQ_P1, FQ_P2, FQ_P3, FQ_P4, FQ_P5, FQ_P6, FQ_P7>(a);
}
__device__ __forceinline__ Fp256 fq_mul(const Fp256& a, const Fp256& b) {
    return fp_mul<FQ_P0, FQ_P1, FQ_P2, FQ_P3, FQ_P4, FQ_P5, FQ_P6, FQ_P7, FQ_INV>(a, b);
}
__device__ __forceinline__ Fp256 fq_sqr(const Fp256& a) {
    return fq_mul(a, a);
}
__device__ __forceinline__ Fp256 fq_dbl(const Fp256& a) {
    return fq_add(a, a);
}
__device__ __forceinline__ Fp256 fq_one() {
    Fp256 r = {{FQ_ONE0, FQ_ONE1, FQ_ONE2, FQ_ONE3, FQ_ONE4, FQ_ONE5, FQ_ONE6, FQ_ONE7}};
    return r;
}

__device__ __forceinline__ Fq2 fq2_zero() {
    Fq2 r; r.c0 = fp_zero(); r.c1 = fp_zero(); return r;
}
__device__ __forceinline__ Fq2 fq2_one() {
    Fq2 r; r.c0 = fq_one(); r.c1 = fp_zero(); return r;
}
__device__ __forceinline__ bool fq2_is_zero(const Fq2& a) {
    return fp_is_zero(a.c0) && fp_is_zero(a.c1);
}
__device__ __forceinline__ Fq2 fq2_add(const Fq2& a, const Fq2& b) {
    Fq2 r; r.c0 = fq_add(a.c0, b.c0); r.c1 = fq_add(a.c1, b.c1); return r;
}
__device__ __forceinline__ Fq2 fq2_sub(const Fq2& a, const Fq2& b) {
    Fq2 r; r.c0 = fq_sub(a.c0, b.c0); r.c1 = fq_sub(a.c1, b.c1); return r;
}
__device__ __forceinline__ Fq2 fq2_neg(const Fq2& a) {
    Fq2 r; r.c0 = fq_neg(a.c0); r.c1 = fq_neg(a.c1); return r;
}
__device__ __forceinline__ Fq2 fq2_dbl(const Fq2& a) {
    Fq2 r; r.c0 = fq_dbl(a.c0); r.c1 = fq_dbl(a.c1); return r;
}

__device__ __noinline__ Fq2 fq2_mul(const Fq2& a, const Fq2& b) {
    Fp256 v0 = fq_mul(a.c0, b.c0);
    Fp256 v1 = fq_mul(a.c1, b.c1);
    Fp256 s0 = fq_add(a.c0, a.c1);
    Fp256 s1 = fq_add(b.c0, b.c1);
    Fq2 r;
    r.c0 = fq_sub(v0, v1);
    r.c1 = fq_sub(fq_sub(fq_mul(s0, s1), v0), v1);
    return r;
}
__device__ __noinline__ Fq2 fq2_sqr(const Fq2& a) {
    Fp256 ab = fq_mul(a.c0, a.c1);
    Fp256 s = fq_add(a.c0, a.c1);
    Fp256 d = fq_sub(a.c0, a.c1);
    Fq2 r;
    r.c0 = fq_mul(s, d);
    r.c1 = fq_dbl(ab);
    return r;
}

__device__ __forceinline__ G1Xyzz g1_inf() {
    G1Xyzz r;
    r.x = fp_zero(); r.y = fp_zero(); r.zz = fp_zero(); r.zzz = fp_zero();
    return r;
}

__device__ __noinline__ G1Xyzz g1_dbl(const G1Xyzz& p) {
    if (fp_is_zero(p.zz) || fp_is_zero(p.y)) return g1_inf();
    Fp256 u = fq_dbl(p.y);
    Fp256 v = fq_sqr(u);
    Fp256 w = fq_mul(u, v);
    Fp256 s = fq_mul(p.x, v);
    Fp256 xx = fq_sqr(p.x);
    Fp256 m = fq_add(fq_dbl(xx), xx);
    G1Xyzz r;
    r.x = fq_sub(fq_sqr(m), fq_dbl(s));
    r.y = fq_sub(fq_mul(m, fq_sub(s, r.x)), fq_mul(w, p.y));
    r.zz = fq_mul(v, p.zz);
    r.zzz = fq_mul(w, p.zzz);
    return r;
}

__device__ __forceinline__ G1Xyzz g1_madd(const G1Xyzz& p1, const G1Affine& p2) {
    if (fp_is_zero(p1.zz)) {
        G1Xyzz r;
        r.x = p2.x; r.y = p2.y; r.zz = fq_one(); r.zzz = fq_one();
        return r;
    }
    Fp256 u2 = fq_mul(p2.x, p1.zz);
    Fp256 s2 = fq_mul(p2.y, p1.zzz);
    Fp256 p = fq_sub(u2, p1.x);
    Fp256 r_val = fq_sub(s2, p1.y);
    if (fp_is_zero(p)) {
        if (fp_is_zero(r_val)) return g1_dbl(p1);
        return g1_inf();
    }
    Fp256 pp = fq_sqr(p);
    Fp256 ppp = fq_mul(p, pp);
    Fp256 q = fq_mul(p1.x, pp);
    G1Xyzz res;
    res.x = fq_sub(fq_sub(fq_sqr(r_val), ppp), fq_dbl(q));
    res.y = fq_sub(fq_mul(r_val, fq_sub(q, res.x)), fq_mul(p1.y, ppp));
    res.zz = fq_mul(p1.zz, pp);
    res.zzz = fq_mul(p1.zzz, ppp);
    return res;
}

__device__ __forceinline__ G1Xyzz g1_add(const G1Xyzz& p1, const G1Xyzz& p2) {
    if (fp_is_zero(p1.zz)) return p2;
    if (fp_is_zero(p2.zz)) return p1;
    Fp256 u1 = fq_mul(p1.x, p2.zz);
    Fp256 u2 = fq_mul(p2.x, p1.zz);
    Fp256 s1 = fq_mul(p1.y, p2.zzz);
    Fp256 s2 = fq_mul(p2.y, p1.zzz);
    Fp256 p = fq_sub(u2, u1);
    Fp256 r_val = fq_sub(s2, s1);
    if (fp_is_zero(p)) {
        if (fp_is_zero(r_val)) return g1_dbl(p1);
        return g1_inf();
    }
    Fp256 pp = fq_sqr(p);
    Fp256 ppp = fq_mul(p, pp);
    Fp256 q = fq_mul(u1, pp);
    G1Xyzz res;
    res.x = fq_sub(fq_sub(fq_sqr(r_val), ppp), fq_dbl(q));
    res.y = fq_sub(fq_mul(r_val, fq_sub(q, res.x)), fq_mul(s1, ppp));
    res.zz = fq_mul(fq_mul(p1.zz, p2.zz), pp);
    res.zzz = fq_mul(fq_mul(p1.zzz, p2.zzz), ppp);
    return res;
}

__device__ __forceinline__ G2Xyzz g2_inf() {
    G2Xyzz r;
    r.x = fq2_zero(); r.y = fq2_zero(); r.zz = fq2_zero(); r.zzz = fq2_zero();
    return r;
}

__device__ __noinline__ G2Xyzz g2_dbl(const G2Xyzz& p) {
    if (fq2_is_zero(p.zz) || fq2_is_zero(p.y)) return g2_inf();
    Fq2 u = fq2_dbl(p.y);
    Fq2 v = fq2_sqr(u);
    Fq2 w = fq2_mul(u, v);
    Fq2 s = fq2_mul(p.x, v);
    Fq2 xx = fq2_sqr(p.x);
    Fq2 m = fq2_add(fq2_dbl(xx), xx);
    G2Xyzz r;
    r.x = fq2_sub(fq2_sqr(m), fq2_dbl(s));
    r.y = fq2_sub(fq2_mul(m, fq2_sub(s, r.x)), fq2_mul(w, p.y));
    r.zz = fq2_mul(v, p.zz);
    r.zzz = fq2_mul(w, p.zzz);
    return r;
}

__device__ __forceinline__ G2Xyzz g2_madd(const G2Xyzz& p1, const G2Affine& p2) {
    if (fq2_is_zero(p1.zz)) {
        G2Xyzz r;
        r.x = p2.x; r.y = p2.y; r.zz = fq2_one(); r.zzz = fq2_one();
        return r;
    }
    Fq2 u2 = fq2_mul(p2.x, p1.zz);
    Fq2 s2 = fq2_mul(p2.y, p1.zzz);
    Fq2 p = fq2_sub(u2, p1.x);
    Fq2 r_val = fq2_sub(s2, p1.y);
    if (fq2_is_zero(p)) {
        if (fq2_is_zero(r_val)) return g2_dbl(p1);
        return g2_inf();
    }
    Fq2 pp = fq2_sqr(p);
    Fq2 ppp = fq2_mul(p, pp);
    Fq2 q = fq2_mul(p1.x, pp);
    G2Xyzz res;
    res.x = fq2_sub(fq2_sub(fq2_sqr(r_val), ppp), fq2_dbl(q));
    res.y = fq2_sub(fq2_mul(r_val, fq2_sub(q, res.x)), fq2_mul(p1.y, ppp));
    res.zz = fq2_mul(p1.zz, pp);
    res.zzz = fq2_mul(p1.zzz, ppp);
    return res;
}

__device__ __forceinline__ G2Xyzz g2_add(const G2Xyzz& p1, const G2Xyzz& p2) {
    if (fq2_is_zero(p1.zz)) return p2;
    if (fq2_is_zero(p2.zz)) return p1;
    Fq2 u1 = fq2_mul(p1.x, p2.zz);
    Fq2 u2 = fq2_mul(p2.x, p1.zz);
    Fq2 s1 = fq2_mul(p1.y, p2.zzz);
    Fq2 s2 = fq2_mul(p2.y, p1.zzz);
    Fq2 p = fq2_sub(u2, u1);
    Fq2 r_val = fq2_sub(s2, s1);
    if (fq2_is_zero(p)) {
        if (fq2_is_zero(r_val)) return g2_dbl(p1);
        return g2_inf();
    }
    Fq2 pp = fq2_sqr(p);
    Fq2 ppp = fq2_mul(p, pp);
    Fq2 q = fq2_mul(u1, pp);
    G2Xyzz res;
    res.x = fq2_sub(fq2_sub(fq2_sqr(r_val), ppp), fq2_dbl(q));
    res.y = fq2_sub(fq2_mul(r_val, fq2_sub(q, res.x)), fq2_mul(s1, ppp));
    res.zz = fq2_mul(fq2_mul(p1.zz, p2.zz), pp);
    res.zzz = fq2_mul(fq2_mul(p1.zzz, p2.zzz), ppp);
    return res;
}

extern "C" __global__ void zero_u32(uint32_t* __restrict__ data, uint32_t n) {
    uint32_t i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i < n) data[i] = 0u;
}

extern "C" __global__ void fr_from_mont(
    const Fp256* __restrict__ src,
    Fp256* __restrict__ dst,
    uint32_t n,
    Fp256* __restrict__ previous,
    uint32_t delta
) {
    uint32_t i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i >= n) return;
    Fp256 one = {{1u, 0u, 0u, 0u, 0u, 0u, 0u, 0u}};
    Fp256 cur = src[i];
    Fp256 v = delta ? fr_sub(cur, previous[i]) : cur;
    if (previous) previous[i] = cur;
    Fp256 s = fr_mul(v, one);

    if (s.d[7] > (FR_P7 >> 1)) {
        s = fr_sub(fp_zero(), s);
        s.d[7] |= 0x80000000u;
    }
    dst[i] = s;
}

extern "C" __global__ void spmv_csr_fr(
    const uint32_t* __restrict__ row_ptr,
    const uint32_t* __restrict__ col_idx,
    const Fp256* __restrict__ coeffs,
    const Fp256* __restrict__ z,
    Fp256* __restrict__ out,
    uint32_t num_rows,
    uint32_t domain_size,
    uint32_t copy_inputs_len
) {
    uint32_t row = blockIdx.x * blockDim.x + threadIdx.x;
    if (row >= domain_size) return;
    if (row < num_rows) {
        uint32_t start = row_ptr[row];
        uint32_t end = row_ptr[row + 1u];
        Fp256 acc = fp_zero();
        for (uint32_t k = start; k < end; k++) {
            acc = fr_add(acc, fr_mul(coeffs[k], z[col_idx[k]]));
        }
        out[row] = acc;
    } else if (row < num_rows + copy_inputs_len) {
        out[row] = z[row - num_rows];
    } else {
        out[row] = fp_zero();
    }
}

extern "C" __global__ void fr_ntt_dif_stage(
    Fp256* __restrict__ data,
    const Fp256* __restrict__ twiddles,
    uint32_t log_half,
    uint32_t stride_shift,
    uint32_t num_pairs
) {
    uint32_t pair = blockIdx.x * blockDim.x + threadIdx.x;
    if (pair >= num_pairs) return;
    uint32_t half = 1u << log_half;
    uint32_t j = pair & (half - 1u);
    uint32_t grp = pair >> log_half;
    uint32_t r0 = (grp << (log_half + 1u)) + j;
    uint32_t r1 = r0 + half;
    Fp256 u = data[r0];
    Fp256 v = data[r1];
    Fp256 w = twiddles[j << stride_shift];
    data[r0] = fr_add(u, v);
    data[r1] = fr_mul(fr_sub(u, v), w);
}

extern "C" __global__ void fr_ntt_dit_stage(
    Fp256* __restrict__ data,
    const Fp256* __restrict__ twiddles,
    uint32_t log_half,
    uint32_t stride_shift,
    uint32_t num_pairs
) {
    uint32_t pair = blockIdx.x * blockDim.x + threadIdx.x;
    if (pair >= num_pairs) return;
    uint32_t half = 1u << log_half;
    uint32_t j = pair & (half - 1u);
    uint32_t grp = pair >> log_half;
    uint32_t r0 = (grp << (log_half + 1u)) + j;
    uint32_t r1 = r0 + half;
    Fp256 w = twiddles[j << stride_shift];
    Fp256 u = data[r0];
    Fp256 v = fr_mul(data[r1], w);
    data[r0] = fr_add(u, v);
    data[r1] = fr_sub(u, v);
}

template<bool INVERSE>
__device__ __forceinline__ void paired_stages(
    Fp256* __restrict__ data, const Fp256* __restrict__ twiddles,
    uint32_t shift, uint32_t stride, uint32_t groups
) {
    const uint32_t i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i >= groups) return;
    const uint32_t q = 1u << shift;
    const uint32_t j = i & (q - 1u);
    const uint32_t base = ((i >> shift) << (shift+2u)) + j;
    Fp256 a = data[base];
    Fp256 b = data[base + q];
    Fp256 c = data[base + 2u*q];
    Fp256 d = data[base + 3u*q];
    Fp256 w0 = twiddles[j << stride];
    Fp256 w1 = twiddles[(j + q) << stride];
    Fp256 w2 = twiddles[j << (stride + 1u)];
    if (INVERSE) {
        Fp256 ac = fr_add(a, c);
        Fp256 bd = fr_add(b, d);
        Fp256 x = fr_mul(fr_sub(a, c), w0);
        Fp256 y = fr_mul(fr_sub(b, d), w1);
        data[base] = fr_add(ac, bd);
        data[base + q] = fr_mul(fr_sub(ac, bd), w2);
        data[base + 2u*q] = fr_add(x, y);
        data[base + 3u*q] = fr_mul(fr_sub(x, y), w2);
    } else {
        Fp256 wb = fr_mul(b, w2);
        Fp256 wd = fr_mul(d, w2);
        Fp256 ab = fr_add(a, wb);
        Fp256 cd = fr_mul(fr_add(c, wd), w0);
        Fp256 x = fr_sub(a, wb);
        Fp256 y = fr_mul(fr_sub(c, wd), w1);
        data[base] = fr_add(ab, cd);
        data[base + q] = fr_add(x, y);
        data[base + 2u*q] = fr_sub(ab, cd);
        data[base + 3u*q] = fr_sub(x, y);
    }
}

extern "C" __global__ void fr_ntt_dif_pair(Fp256* data, const Fp256* w, uint32_t shift, uint32_t stride, uint32_t n) {
    paired_stages<true>(data, w, shift, stride, n);
}

extern "C" __global__ void fr_ntt_dit_pair(Fp256* data, const Fp256* w, uint32_t shift, uint32_t stride, uint32_t n) {
    paired_stages<false>(data, w, shift, stride, n);
}

extern "C" __global__ void fr_ntt_dif_256(
    Fp256* __restrict__ data,
    const Fp256* __restrict__ inv_twiddles,
    uint32_t log_n
) {
    __shared__ Fp256 sh[256];
    uint32_t tid = threadIdx.x;
    uint32_t base = blockIdx.x * 256u;
    sh[tid] = data[base + tid];
    sh[tid + 128u] = data[base + tid + 128u];
    __syncthreads();
    #pragma unroll
    for (int s = 7; s >= 0; s--) {
        uint32_t half = 1u << (uint32_t)s;
        uint32_t stride_shift = (log_n - 1u) - (uint32_t)s;
        uint32_t j = tid & (half - 1u);
        uint32_t grp = tid >> (uint32_t)s;
        uint32_t r0 = (grp << ((uint32_t)s + 1u)) + j;
        uint32_t r1 = r0 + half;
        Fp256 u = sh[r0];
        Fp256 v = sh[r1];
        Fp256 w = inv_twiddles[j << stride_shift];
        sh[r0] = fr_add(u, v);
        sh[r1] = fr_mul(fr_sub(u, v), w);
        __syncthreads();
    }
    data[base + tid] = sh[tid];
    data[base + tid + 128u] = sh[tid + 128u];
}

extern "C" __global__ void fr_ntt_dif_scale_dit_256(
    Fp256* __restrict__ data,
    const Fp256* __restrict__ inv_twiddles,
    const Fp256* __restrict__ fwd_twiddles,
    const Fp256* __restrict__ scales_br,
    uint32_t log_n
) {
    __shared__ Fp256 sh[256];
    uint32_t tid = threadIdx.x;
    uint32_t base = blockIdx.x * 256u;
    sh[tid] = data[base + tid];
    sh[tid + 128u] = data[base + tid + 128u];
    __syncthreads();

    #pragma unroll
    for (int s = 7; s >= 0; s--) {
        uint32_t half = 1u << (uint32_t)s;
        uint32_t stride_shift = (log_n - 1u) - (uint32_t)s;
        uint32_t j = tid & (half - 1u);
        uint32_t grp = tid >> (uint32_t)s;
        uint32_t r0 = (grp << ((uint32_t)s + 1u)) + j;
        uint32_t r1 = r0 + half;
        Fp256 u = sh[r0];
        Fp256 v = sh[r1];
        Fp256 w = inv_twiddles[j << stride_shift];
        sh[r0] = fr_add(u, v);
        sh[r1] = fr_mul(fr_sub(u, v), w);
        __syncthreads();
    }

    sh[tid] = fr_mul(sh[tid], scales_br[base + tid]);
    sh[tid + 128u] = fr_mul(sh[tid + 128u], scales_br[base + tid + 128u]);
    __syncthreads();

    #pragma unroll
    for (uint32_t s = 0u; s < 8u; s++) {
        uint32_t half = 1u << s;
        uint32_t stride_shift = (log_n - 1u) - s;
        uint32_t j = tid & (half - 1u);
        uint32_t grp = tid >> s;
        uint32_t r0 = (grp << (s + 1u)) + j;
        uint32_t r1 = r0 + half;
        Fp256 w = fwd_twiddles[j << stride_shift];
        Fp256 u = sh[r0];
        Fp256 v = fr_mul(sh[r1], w);
        sh[r0] = fr_add(u, v);
        sh[r1] = fr_sub(u, v);
        __syncthreads();
    }
    data[base + tid] = sh[tid];
    data[base + tid + 128u] = sh[tid + 128u];
}

extern "C" __global__ void fr_vec_mul(
    Fp256* __restrict__ data,
    const Fp256* __restrict__ scales,
    uint32_t n
) {
    uint32_t i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i < n) data[i] = fr_mul(data[i], scales[i]);
}

extern "C" __global__ void qap_combine_ab_c(
    Fp256* __restrict__ a,
    const Fp256* __restrict__ b,
    const Fp256* __restrict__ c,
    const Fp256* __restrict__ inv_zh_div_n,
    uint32_t n
) {
    uint32_t i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i >= n) return;
    Fp256 prod = fr_mul(a[i], b[i]);
    Fp256 diff = fr_sub(prod, c[i]);
    a[i] = fr_mul(diff, *inv_zh_div_n);
}

extern "C" __global__ void fr_bitrev_unmont_scale(
    const Fp256* __restrict__ src,
    Fp256* __restrict__ dst,
    const Fp256* __restrict__ coset_inv_std,
    uint32_t log_n,
    uint32_t out_len
) {
    uint32_t i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i >= out_len) return;
    uint32_t rev = __brev(i) >> (32u - log_n);
    dst[i] = fr_mul(src[rev], coset_inv_std[i]);
}

static constexpr uint32_t MSM_W = 13u;
static constexpr uint32_t MSM_HALF = 1u << (MSM_W - 1);
static constexpr uint32_t MSM_FULL = 1u << MSM_W;
static constexpr uint32_t MSM_MASK = MSM_FULL - 1;
static constexpr uint32_t MSM_WINS = (255u + MSM_W - 1) / MSM_W;
static constexpr uint32_t MSM_BUCKETS = MSM_WINS * MSM_HALF;
static constexpr uint32_t MSM_SCAN_BLOCKS = MSM_BUCKETS / 256u;
static constexpr uint32_t MAX_LARGE_BUCKETS = 512u;
static constexpr uint32_t SPLIT_BLOCKS = 16u;
static constexpr uint32_t LARGE_THRESH = 256u;
static constexpr uint32_t WIN_CHUNKS = 256u;
static_assert(MSM_HALF % WIN_CHUNKS == 0 && MSM_SCAN_BLOCKS <= 1024, "invalid window width");
static_assert(WIN_CHUNKS == 8u * 32u, "each lane must combine eight columns");

__device__ __forceinline__ uint32_t extract_window(const Fp256& s, uint32_t bit_pos) {
    uint32_t limb = bit_pos >> 5;
    uint32_t off = bit_pos & 31u;
    if (limb >= 8u) return 0u;
    uint32_t lo = s.d[limb] >> off;
    if (off <= 32u - MSM_W || limb == 7u) {
        return lo & MSM_MASK;
    }
    uint32_t hi = s.d[limb + 1u] << (32u - off);
    return (lo | hi) & MSM_MASK;
}

extern "C" __global__ void msm_count_buckets(
    const Fp256* __restrict__ scalars,
    const uint32_t* __restrict__ indices,
    uint32_t* __restrict__ counts,
    uint32_t n
) {
    uint32_t i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i >= n) return;
    uint32_t s_idx = indices ? indices[i] : i;
    Fp256 s = scalars[s_idx];
    s.d[7] &= 0x7fffffffu;
    if (fp_is_zero(s)) return;
    uint32_t carry = 0u;
    #pragma unroll
    for (uint32_t w = 0u; w < MSM_WINS; w++) {
        uint32_t val = extract_window(s, w * MSM_W) + carry;
        if (val == 0u) {
            carry = 0u;
            continue;
        }
        uint32_t mag;
        if (val > MSM_HALF) {
            mag = MSM_FULL - val;
            carry = 1u;
            if (mag == 0u) continue;
        } else {
            mag = val;
            carry = 0u;
        }
        uint32_t b = (w * MSM_HALF) | (mag - 1u);
        atomicAdd(&counts[b], 1u);
    }
}

extern "C" __global__ void msm_scan_blocks(
    const uint32_t* __restrict__ counts,
    uint32_t* __restrict__ offsets,
    uint32_t* __restrict__ block_sums
) {
    __shared__ uint32_t sh[256];
    uint32_t tid = threadIdx.x;
    uint32_t idx = blockIdx.x * 256u + tid;
    sh[tid] = counts[idx];
    __syncthreads();
    #pragma unroll
    for (uint32_t d = 1u; d < 256u; d <<= 1) {
        uint32_t add = (tid >= d) ? sh[tid - d] : 0u;
        __syncthreads();
        sh[tid] += add;
        __syncthreads();
    }
    if (tid == 255u) block_sums[blockIdx.x] = sh[255];
    offsets[idx] = (tid == 0u) ? 0u : sh[tid - 1u];
}

extern "C" __global__ void msm_scan_block_sums(
    const uint32_t* __restrict__ block_sums,
    uint32_t* __restrict__ block_offsets,
    uint32_t* __restrict__ offsets
) {
    __shared__ uint32_t sh[1024];
    uint32_t tid = threadIdx.x;
    sh[tid] = (tid < MSM_SCAN_BLOCKS) ? block_sums[tid] : 0u;
    __syncthreads();
    #pragma unroll
    for (uint32_t d = 1u; d < 1024u; d <<= 1) {
        uint32_t add = (tid >= d) ? sh[tid - d] : 0u;
        __syncthreads();
        sh[tid] += add;
        __syncthreads();
    }
    if (tid < MSM_SCAN_BLOCKS) {
        block_offsets[tid] = (tid == 0u) ? 0u : sh[tid - 1u];
    }
    if (tid == MSM_SCAN_BLOCKS - 1u) {
        offsets[MSM_BUCKETS] = sh[tid];
    }
}

__device__ __forceinline__ uint32_t schedule_lane(uint32_t count) {
    __shared__ uint32_t shared[256];
    const uint32_t lane = threadIdx.x;
    uint32_t key = (min(count, LARGE_THRESH + 1u) << 8) | lane;
    #pragma unroll
    for (uint32_t group = 2; group <= 256; group <<= 1) {
        #pragma unroll
        for (uint32_t gap = group >> 1; gap > 0; gap >>= 1) {
            uint32_t other;
            if (gap < 32) {
                other = __shfl_xor_sync(0xffffffffu, key, gap);
            } else {
                shared[lane] = key;
                __syncthreads();
                other = shared[lane ^ gap];
                __syncthreads();
            }
            const bool low = ((lane & group) == 0) == ((lane & gap) == 0);
            key = low ? min(key, other) : max(key, other);
        }
    }
    return blockIdx.x * 256u + (key & 255u);
}

extern "C" __global__ void msm_add_block_offsets(
    uint32_t* __restrict__ offsets,
    uint32_t* __restrict__ cursors,
    const uint32_t* __restrict__ block_offsets,
    uint32_t* __restrict__ counts
) {
    uint32_t idx = blockIdx.x * 256u + threadIdx.x;
    uint32_t off = offsets[idx] + block_offsets[blockIdx.x];
    offsets[idx] = off;
    cursors[idx] = off;
    counts[idx] = schedule_lane(counts[idx]);
}

extern "C" __global__ void msm_scatter_entries(
    const Fp256* __restrict__ scalars,
    const uint32_t* __restrict__ indices,
    uint32_t* __restrict__ cursors,
    uint32_t* __restrict__ entries,
    uint32_t n
) {
    uint32_t i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i >= n) return;
    uint32_t s_idx = indices ? indices[i] : i;
    Fp256 s = scalars[s_idx];
    uint32_t sign = s.d[7] >> 31;
    s.d[7] &= 0x7fffffffu;
    if (fp_is_zero(s)) return;
    uint32_t carry = 0u;
    #pragma unroll
    for (uint32_t w = 0u; w < MSM_WINS; w++) {
        uint32_t val = extract_window(s, w * MSM_W) + carry;
        if (val == 0u) {
            carry = 0u;
            continue;
        }
        uint32_t mag;
        uint32_t is_neg = 0u;
        if (val > MSM_HALF) {
            mag = MSM_FULL - val;
            carry = 1u;
            if (mag == 0u) continue;
            is_neg = 1u;
        } else {
            mag = val;
            carry = 0u;
        }
        uint32_t b = (w * MSM_HALF) | (mag - 1u);
        uint32_t pos = atomicAdd(&cursors[b], 1u);
        entries[pos] = (i << 1) | (is_neg ^ sign);
    }
}

extern "C" __global__ void msm_accum_buckets_g1(
    const G1Affine* __restrict__ bases,
    const uint32_t* __restrict__ offsets,
    const uint32_t* __restrict__ entries,
    G1Xyzz* __restrict__ buckets,
    uint32_t* __restrict__ large_buckets,
    uint32_t* __restrict__ num_large,
    const uint32_t* __restrict__ schedule
) {
    uint32_t slot_id = blockIdx.x * blockDim.x + threadIdx.x;
    if (slot_id >= MSM_BUCKETS) return;
    uint32_t b = schedule[slot_id];
    uint32_t start = offsets[b];
    uint32_t end = offsets[b + 1u];
    uint32_t len = end - start;
    if (len == 0u) {
        buckets[b] = g1_inf();
        return;
    }
    if (len > LARGE_THRESH) {
        uint32_t slot = atomicAdd(num_large, 1u);
        if (slot < MAX_LARGE_BUCKETS) {
            large_buckets[slot] = b;
            return;
        }
    }
    G1Xyzz acc = g1_inf();
    for (uint32_t k = start; k < end; k++) {
        uint32_t e = entries[k];
        G1Affine p = bases[e >> 1];
        if (e & 1u) p.y = fq_neg(p.y);
        acc = g1_madd(acc, p);
    }
    buckets[b] = acc;
}

extern "C" __global__ void msm_accum_large_part_g1(
    const G1Affine* __restrict__ bases,
    const uint32_t* __restrict__ offsets,
    const uint32_t* __restrict__ entries,
    G1Xyzz* __restrict__ large_partials,
    const uint32_t* __restrict__ large_buckets,
    const uint32_t* __restrict__ num_large
) {
    __shared__ G1Xyzz sh[128];
    uint32_t nl = *num_large;
    if (nl > MAX_LARGE_BUCKETS) nl = MAX_LARGE_BUCKETS;
    for (uint32_t lb = blockIdx.y; lb < nl; lb += gridDim.y) {
        uint32_t b = large_buckets[lb];
        uint32_t start = offsets[b];
        uint32_t end = offsets[b + 1u];
        G1Xyzz acc = g1_inf();
        for (uint32_t k = start + blockIdx.x * 128u + threadIdx.x; k < end; k += SPLIT_BLOCKS * 128u) {
            uint32_t e = entries[k];
            G1Affine p = bases[e >> 1];
            if (e & 1u) p.y = fq_neg(p.y);
            acc = g1_madd(acc, p);
        }
        sh[threadIdx.x] = acc;
        __syncthreads();
        for (uint32_t s = 64u; s > 0u; s >>= 1) {
            if (threadIdx.x < s) {
                sh[threadIdx.x] = g1_add(sh[threadIdx.x], sh[threadIdx.x + s]);
            }
            __syncthreads();
        }
        if (threadIdx.x == 0u) {
            large_partials[lb * SPLIT_BLOCKS + blockIdx.x] = sh[0];
        }
        __syncthreads();
    }
}

extern "C" __global__ void msm_accum_large_finish_g1(
    const G1Xyzz* __restrict__ large_partials,
    G1Xyzz* __restrict__ buckets,
    const uint32_t* __restrict__ large_buckets,
    const uint32_t* __restrict__ num_large
) {
    __shared__ G1Xyzz sh[16];
    uint32_t nl = *num_large;
    if (nl > MAX_LARGE_BUCKETS) nl = MAX_LARGE_BUCKETS;
    for (uint32_t lb = blockIdx.x; lb < nl; lb += gridDim.x) {
        sh[threadIdx.x] = large_partials[lb * SPLIT_BLOCKS + threadIdx.x];
        __syncthreads();
        for (uint32_t s = 8u; s > 0u; s >>= 1) {
            if (threadIdx.x < s) {
                sh[threadIdx.x] = g1_add(sh[threadIdx.x], sh[threadIdx.x + s]);
            }
            __syncthreads();
        }
        if (threadIdx.x == 0u) {
            buckets[large_buckets[lb]] = sh[0];
        }
        __syncthreads();
    }
}

extern "C" __global__ void msm_reduce_chunks_g1(
    const G1Xyzz* __restrict__ buckets,
    G1Xyzz* __restrict__ partials_tri,
    G1Xyzz* __restrict__ partials_run
) {
    uint32_t id = blockIdx.x * blockDim.x + threadIdx.x;
    if (id >= MSM_WINS * WIN_CHUNKS) return;
    uint32_t w = id / WIN_CHUNKS;
    uint32_t c = id % WIN_CHUNKS;

    uint32_t base = w * MSM_HALF + c;
    G1Xyzz run = g1_inf();
    G1Xyzz tri = g1_inf();
    #pragma unroll 1
    for (int j = int(MSM_HALF / WIN_CHUNKS) - 1; j >= 0; --j) {
        run = g1_add(run, buckets[base + (uint32_t)j * WIN_CHUNKS]);
        if (j != 0) tri = g1_add(tri, run);
    }
    partials_tri[id] = tri;
    partials_run[id] = run;
}

extern "C" __global__ void msm_reduce_wins_g1(
    const G1Xyzz* __restrict__ partials_tri,
    const G1Xyzz* __restrict__ partials_run,
    G1Xyzz* __restrict__ win_sums
) {

    uint32_t lane = threadIdx.x;
    uint32_t base = blockIdx.x * WIN_CHUNKS + lane;
    G1Xyzz high = g1_inf(), middle = g1_inf(), sum = g1_inf();
    #pragma unroll 1
    for (int k = 7; k >= 0; --k) {
        uint32_t idx = base + 32u * (uint32_t)k;
        high = g1_add(high, partials_tri[idx]);
        sum = g1_add(sum, partials_run[idx]);
        if (k != 0) middle = g1_add(middle, sum);
    }
    #pragma unroll 1
    for (int bit = 0; bit < 3; ++bit) high = g1_dbl(high);
    G1Xyzz acc = g1_add(high, middle);
    #pragma unroll 1
    for (int bit = 4; bit >= 0; --bit) {
        acc = g1_dbl(acc);
        if (lane & (1u << bit)) acc = g1_add(acc, sum);
    }
    __shared__ G1Xyzz sums[32];
    sums[lane] = g1_add(acc, sum);
    __syncwarp();
    #pragma unroll 1
    for (uint32_t half = 16; half; half >>= 1) {
        if (lane < half) sums[lane] = g1_add(sums[lane], sums[lane + half]);
        __syncwarp();
    }
    if (lane == 0u) win_sums[blockIdx.x] = sums[0];
}

extern "C" __global__ void msm_accum_buckets_g2(
    const G2Affine* __restrict__ bases,
    const uint32_t* __restrict__ offsets,
    const uint32_t* __restrict__ entries,
    G2Xyzz* __restrict__ buckets,
    uint32_t* __restrict__ large_buckets,
    uint32_t* __restrict__ num_large,
    const uint32_t* __restrict__ schedule
) {
    uint32_t slot_id = blockIdx.x * blockDim.x + threadIdx.x;
    if (slot_id >= MSM_BUCKETS) return;
    uint32_t b = schedule[slot_id];
    uint32_t start = offsets[b];
    uint32_t end = offsets[b + 1u];
    uint32_t len = end - start;
    if (len == 0u) {
        buckets[b] = g2_inf();
        return;
    }
    if (len > LARGE_THRESH) {
        uint32_t slot = atomicAdd(num_large, 1u);
        if (slot < MAX_LARGE_BUCKETS) {
            large_buckets[slot] = b;
            return;
        }
    }
    G2Xyzz acc = g2_inf();
    for (uint32_t k = start; k < end; k++) {
        uint32_t e = entries[k];
        G2Affine p = bases[e >> 1];
        if (e & 1u) p.y = fq2_neg(p.y);
        acc = g2_madd(acc, p);
    }
    buckets[b] = acc;
}

extern "C" __global__ void msm_accum_large_part_g2(
    const G2Affine* __restrict__ bases,
    const uint32_t* __restrict__ offsets,
    const uint32_t* __restrict__ entries,
    G2Xyzz* __restrict__ large_partials,
    const uint32_t* __restrict__ large_buckets,
    const uint32_t* __restrict__ num_large
) {
    __shared__ G2Xyzz sh[128];
    uint32_t nl = *num_large;
    if (nl > MAX_LARGE_BUCKETS) nl = MAX_LARGE_BUCKETS;
    for (uint32_t lb = blockIdx.y; lb < nl; lb += gridDim.y) {
        uint32_t b = large_buckets[lb];
        uint32_t start = offsets[b];
        uint32_t end = offsets[b + 1u];
        G2Xyzz acc = g2_inf();
        for (uint32_t k = start + blockIdx.x * 128u + threadIdx.x; k < end; k += SPLIT_BLOCKS * 128u) {
            uint32_t e = entries[k];
            G2Affine p = bases[e >> 1];
            if (e & 1u) p.y = fq2_neg(p.y);
            acc = g2_madd(acc, p);
        }
        sh[threadIdx.x] = acc;
        __syncthreads();
        for (uint32_t s = 64u; s > 0u; s >>= 1) {
            if (threadIdx.x < s) {
                sh[threadIdx.x] = g2_add(sh[threadIdx.x], sh[threadIdx.x + s]);
            }
            __syncthreads();
        }
        if (threadIdx.x == 0u) {
            large_partials[lb * SPLIT_BLOCKS + blockIdx.x] = sh[0];
        }
        __syncthreads();
    }
}

extern "C" __global__ void msm_accum_large_finish_g2(
    const G2Xyzz* __restrict__ large_partials,
    G2Xyzz* __restrict__ buckets,
    const uint32_t* __restrict__ large_buckets,
    const uint32_t* __restrict__ num_large
) {
    __shared__ G2Xyzz sh[16];
    uint32_t nl = *num_large;
    if (nl > MAX_LARGE_BUCKETS) nl = MAX_LARGE_BUCKETS;
    for (uint32_t lb = blockIdx.x; lb < nl; lb += gridDim.x) {
        sh[threadIdx.x] = large_partials[lb * SPLIT_BLOCKS + threadIdx.x];
        __syncthreads();
        for (uint32_t s = 8u; s > 0u; s >>= 1) {
            if (threadIdx.x < s) {
                sh[threadIdx.x] = g2_add(sh[threadIdx.x], sh[threadIdx.x + s]);
            }
            __syncthreads();
        }
        if (threadIdx.x == 0u) {
            buckets[large_buckets[lb]] = sh[0];
        }
        __syncthreads();
    }
}

extern "C" __global__ void msm_reduce_chunks_g2(
    const G2Xyzz* __restrict__ buckets,
    G2Xyzz* __restrict__ partials_tri,
    G2Xyzz* __restrict__ partials_run
) {
    uint32_t id = blockIdx.x * blockDim.x + threadIdx.x;
    if (id >= MSM_WINS * WIN_CHUNKS) return;
    uint32_t w = id / WIN_CHUNKS;
    uint32_t c = id % WIN_CHUNKS;

    uint32_t base = w * MSM_HALF + c;
    G2Xyzz run = g2_inf();
    G2Xyzz tri = g2_inf();
    #pragma unroll 1
    for (int j = int(MSM_HALF / WIN_CHUNKS) - 1; j >= 0; --j) {
        run = g2_add(run, buckets[base + (uint32_t)j * WIN_CHUNKS]);
        if (j != 0) tri = g2_add(tri, run);
    }
    partials_tri[id] = tri;
    partials_run[id] = run;
}

extern "C" __global__ void msm_reduce_wins_g2(
    const G2Xyzz* __restrict__ partials_tri,
    const G2Xyzz* __restrict__ partials_run,
    G2Xyzz* __restrict__ win_sums
) {

    uint32_t lane = threadIdx.x;
    uint32_t base = blockIdx.x * WIN_CHUNKS + lane;
    G2Xyzz high = g2_inf(), middle = g2_inf(), sum = g2_inf();
    #pragma unroll 1
    for (int k = 7; k >= 0; --k) {
        uint32_t idx = base + 32u * (uint32_t)k;
        high = g2_add(high, partials_tri[idx]);
        sum = g2_add(sum, partials_run[idx]);
        if (k != 0) middle = g2_add(middle, sum);
    }
    #pragma unroll 1
    for (int bit = 0; bit < 3; ++bit) high = g2_dbl(high);
    G2Xyzz acc = g2_add(high, middle);
    #pragma unroll 1
    for (int bit = 4; bit >= 0; --bit) {
        acc = g2_dbl(acc);
        if (lane & (1u << bit)) acc = g2_add(acc, sum);
    }
    __shared__ G2Xyzz sums[32];
    sums[lane] = g2_add(acc, sum);
    __syncwarp();
    #pragma unroll 1
    for (uint32_t half = 16; half; half >>= 1) {
        if (lane < half) sums[lane] = g2_add(sums[lane], sums[lane + half]);
        __syncwarp();
    }
    if (lane == 0u) win_sums[blockIdx.x] = sums[0];
}
