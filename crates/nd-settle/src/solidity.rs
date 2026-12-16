use ark_bn254::{Bn254, Fq, Fr, G1Affine, G2Affine};
use ark_ff::{BigInteger, PrimeField};
use ark_groth16::{Proof, VerifyingKey};
use nd_zk::F;

fn fq(x: &Fq) -> String {
    x.into_bigint().to_string()
}

fn g1(p: &G1Affine) -> [String; 2] {
    [fq(&p.x), fq(&p.y)]
}

fn g2(p: &G2Affine) -> [String; 4] {
    [fq(&p.x.c1), fq(&p.x.c0), fq(&p.y.c1), fq(&p.y.c0)]
}

pub fn proof_calldata(p: &Proof<Bn254>) -> ([String; 2], [[String; 2]; 2], [String; 2]) {
    let b = g2(&p.b);
    (
        g1(&p.a),
        [[b[0].clone(), b[1].clone()], [b[2].clone(), b[3].clone()]],
        g1(&p.c),
    )
}

pub fn fr(x: &Fr) -> String {
    x.into_bigint().to_string()
}

pub fn fr_bytes(x: &Fr) -> [u8; 32] {
    let mut b = x.into_bigint().to_bytes_be();
    while b.len() < 32 {
        b.insert(0, 0);
    }
    b.try_into().expect("32 bytes")
}

fn fq_bytes(x: &Fq) -> [u8; 32] {
    let mut b = x.into_bigint().to_bytes_be();
    while b.len() < 32 {
        b.insert(0, 0);
    }
    b.try_into().expect("32 bytes")
}

pub fn vk_hash(vk: &VerifyingKey<Bn254>) -> [u8; 32] {
    use sha3::{Digest, Keccak256};
    Keccak256::digest(vk_bytes(vk)).into()
}

pub fn vk_bytes(vk: &VerifyingKey<Bn254>) -> Vec<u8> {
    let mut h = Vec::new();
    h.extend(fq_bytes(&vk.alpha_g1.x));
    h.extend(fq_bytes(&vk.alpha_g1.y));
    for q in [&vk.beta_g2, &vk.gamma_g2, &vk.delta_g2] {
        for c in [&q.x.c1, &q.x.c0, &q.y.c1, &q.y.c0] {
            h.extend(fq_bytes(c));
        }
    }
    for p in &vk.gamma_abc_g1 {
        h.extend(fq_bytes(&p.x));
        h.extend(fq_bytes(&p.y));
    }
    h
}

pub fn verifier_contract(vk: &VerifyingKey<Bn254>, name: &str, insecure: bool) -> String {
    let n = vk.gamma_abc_g1.len() - 1;
    let vk_hash: String = vk_hash(vk).iter().map(|b| format!("{b:02x}")).collect();
    let p = Fq::MODULUS.to_string();
    let r = Fr::MODULUS.to_string();
    let [ax, ay] = g1(&vk.alpha_g1);
    let pt2 = |name: &str, q: &G2Affine| {
        let [a, b, c, d] = g2(q);
        format!(
            "    uint256 constant {name}_X1 = {a};\n    uint256 constant {name}_X0 = {b};\n    uint256 constant {name}_Y1 = {c};\n    uint256 constant {name}_Y0 = {d};\n"
        )
    };
    let mut ic = String::new();
    for (i, q) in vk.gamma_abc_g1.iter().enumerate() {
        let [x, y] = g1(q);
        ic += &format!("    uint256 constant IC{i}_X = {x};\n    uint256 constant IC{i}_Y = {y};\n");
    }
    let mut acc = String::new();
    for i in 0..n {
        acc += &format!(
            "        (x, y) = _add(x, y, IC{}_X, IC{}_Y, input[{i}]);\n",
            i + 1,
            i + 1
        );
    }
    format!(
        r#"

pragma solidity ^0.8.20;

contract {name} {{
    uint256 constant P = {p};
    uint256 constant R = {r};

    bytes32 public constant VK_HASH = 0x{vk_hash};

    bool public constant INSECURE_SETUP = {insecure};

    function vkHash() external pure returns (bytes32) {{
        return VK_HASH;
    }}

    function insecureSetup() external pure returns (bool) {{
        return INSECURE_SETUP;
    }}

    uint256 constant ALPHA_X = {ax};
    uint256 constant ALPHA_Y = {ay};
{beta}{gamma}{delta}{ic}

    function _add(uint256 x, uint256 y, uint256 qx, uint256 qy, uint256 s) internal view returns (uint256, uint256) {{
        uint256[3] memory mulIn = [qx, qy, s];
        uint256[2] memory m;
        bool ok;
        assembly {{ ok := staticcall(gas(), 0x07, mulIn, 0x60, m, 0x40) }}
        require(ok, "ecmul");
        uint256[4] memory addIn = [x, y, m[0], m[1]];
        uint256[2] memory out;
        assembly {{ ok := staticcall(gas(), 0x06, addIn, 0x80, out, 0x40) }}
        require(ok, "ecadd");
        return (out[0], out[1]);
    }}

    function verifyProof(
        uint256[2] calldata a,
        uint256[2][2] calldata b,
        uint256[2] calldata c,
        uint256[{n}] calldata input
    ) public view returns (bool) {{
        for (uint256 i = 0; i < {n}; i++) require(input[i] < R, "input not in field");
        if (
            a[0] >= P || a[1] >= P ||
            b[0][0] >= P || b[0][1] >= P || b[1][0] >= P || b[1][1] >= P ||
            c[0] >= P || c[1] >= P
        ) return false;
        uint256 x = IC0_X;
        uint256 y = IC0_Y;
{acc}
        uint256[24] memory w = [
            a[0], a[1] == 0 ? 0 : P - a[1], b[0][0], b[0][1], b[1][0], b[1][1],
            ALPHA_X, ALPHA_Y, BETA_X1, BETA_X0, BETA_Y1, BETA_Y0,
            x, y, GAMMA_X1, GAMMA_X0, GAMMA_Y1, GAMMA_Y0,
            c[0], c[1], DELTA_X1, DELTA_X0, DELTA_Y1, DELTA_Y0
        ];
        uint256[1] memory out;
        bool ok;
        assembly {{ ok := staticcall(gas(), 0x08, w, 0x300, out, 0x20) }}
        return ok && out[0] == 1;
    }}
}}
"#,
        beta = pt2("BETA", &vk.beta_g2),
        gamma = pt2("GAMMA", &vk.gamma_g2),
        delta = pt2("DELTA", &vk.delta_g2),
    )
}

pub fn poseidon_contract() -> String {
    let (ark, mds, full, partial) = nd_zk::poseidon::constants();
    let r = Fr::MODULUS.to_string();
    let ark_hex: String = ark.iter().flat_map(|row| row.iter()).map(hex32).collect();
    let rounds = full + partial;
    let half = full / 2;
    let mut mix = String::new();
    for (i, row) in mds.iter().enumerate() {
        let terms: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(j, m)| format!("mulmod({}, s{j}, {r})", fr(m)))
            .collect();
        let mut e = terms[0].clone();
        for t in &terms[1..] {
            e = format!("addmod({e}, {t}, {r})");
        }
        mix += &format!(
            "                mstore(add(tmp, {}), {e})
",
            i * 32
        );
    }
    for i in 0..5 {
        mix += &format!(
            "                s{i} := mload(add(tmp, {}))
",
            i * 32
        );
    }
    format!(
        r#"

pragma solidity ^0.8.20;

library PoseidonT5 {{
    uint256 internal constant R = {r};

    bytes internal constant ARK = hex"{ark_hex}";

    function permute(uint256[5] memory st) internal pure returns (uint256[5] memory) {{
        bytes memory ark = ARK;
        uint256[5] memory tmp;

        assembly {{
            let s0 := mload(st)
            let s1 := mload(add(st, 0x20))
            let s2 := mload(add(st, 0x40))
            let s3 := mload(add(st, 0x60))
            let s4 := mload(add(st, 0x80))
            for {{ let r := 0 }} lt(r, {rounds}) {{ r := add(r, 1) }} {{
                let row := add(add(ark, 0x20), mul(r, 0xa0))
                s0 := addmod(s0, mload(row), {r})
                s1 := addmod(s1, mload(add(row, 0x20)), {r})
                s2 := addmod(s2, mload(add(row, 0x40)), {r})
                s3 := addmod(s3, mload(add(row, 0x60)), {r})
                s4 := addmod(s4, mload(add(row, 0x80)), {r})
                s0 := mulmod(mulmod(mulmod(s0, s0, {r}), mulmod(s0, s0, {r}), {r}), s0, {r})
                if or(lt(r, {half}), iszero(lt(r, add({half}, {partial})))) {{
                    s1 := mulmod(mulmod(mulmod(s1, s1, {r}), mulmod(s1, s1, {r}), {r}), s1, {r})
                    s2 := mulmod(mulmod(mulmod(s2, s2, {r}), mulmod(s2, s2, {r}), {r}), s2, {r})
                    s3 := mulmod(mulmod(mulmod(s3, s3, {r}), mulmod(s3, s3, {r}), {r}), s3, {r})
                    s4 := mulmod(mulmod(mulmod(s4, s4, {r}), mulmod(s4, s4, {r}), {r}), s4, {r})
                }}
{mix}            }}
            mstore(st, s0)
            mstore(add(st, 0x20), s1)
            mstore(add(st, 0x40), s2)
            mstore(add(st, 0x60), s3)
            mstore(add(st, 0x80), s4)
        }}
        return st;
    }}

    function hash(uint256[] memory xs) internal pure returns (uint256) {{
        uint256[5] memory st;
        st[0] = xs.length;
        if (xs.length == 0) return permute(st)[1];
        for (uint256 k = 0; k < xs.length; k += 4) {{
            for (uint256 i = 0; i < 4 && k + i < xs.length; i++) {{
                uint256 v = xs[k + i];
                require(v < R, "field overflow");
                st[1 + i] = addmod(st[1 + i], v, R);
            }}
            st = permute(st);
        }}
        return st[1];
    }}

    function hash2(uint256 a, uint256 b) internal pure returns (uint256) {{
        uint256[] memory xs = new uint256[](2);
        xs[0] = a;
        xs[1] = b;
        return hash(xs);
    }}
}}
"#
    )
}

fn hex32(x: &F) -> String {
    fr_bytes(x).iter().map(|b| format!("{b:02x}")).collect()
}
