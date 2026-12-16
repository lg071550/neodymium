pragma solidity ^0.8.20;
import {StreamMatch} from "./StreamMatch.sol";
import {StreamLayout} from "./StreamProof.sol";

interface IStreamPoseidon {
    function hash(uint256[] calldata xs) external pure returns (uint256);
}

abstract contract StreamAdmin is StreamMatch {
    IStreamPoseidon immutable hasher;

    constructor(address poseidon) {
        require(block.chainid == 31337 && poseidon.code.length != 0);
        hasher = IStreamPoseidon(poseidon);
    }

    function hash3(uint256 x, uint256 y, uint256 z) private view returns (uint256) {
        uint256[] memory v = new uint256[](3);
        v[0] = x;
        v[1] = y;
        v[2] = z;
        return hasher.hash(v);
    }

    function positionHash(uint256 p) private view returns (uint256) {
        if (p == 0) return 0;
        uint256[] memory v = new uint256[](1);
        v[0] = p;
        return hasher.hash(v);
    }

    function readAccount(State memory s) private pure returns (uint256[] memory v) {
        v = new uint256[](3);
        for (uint256 i; i < 3; i++) {
            v[i] = field(s);
        }
    }

    function signed(uint256 x, uint256 bits) private pure returns (bool) {
        return addmod(x, 1 << (bits - 1), R) < 1 << bits;
    }

    function change(
        State memory s,
        uint256 id,
        uint256[] memory v,
        uint256 dc,
        uint256 beforePos,
        uint256 afterPos,
        bool fresh
    ) private view {
        uint256 old = fresh ? 0 : hasher.hash(v);
        v[0] = addmod(v[0], dc, R);
        if (beforePos != 0) v[2]--;
        if (afterPos != 0) v[2]++;
        require(signed(v[0], 128) && v[2] <= 32, "account range");
        mark(s, ACCOUNT + id, old, hasher.hash(v));
    }

    function validKey(uint256 x, uint256 y) private pure {
        uint256 d = 9706598848417545097372247223557719406784115219466060233080913168975159366771;
        uint256 n = 2736030358979909402780800718157159386076813972158567259200215660948447373041;
        uint256 xx = mulmod(x, x, R);
        uint256 yy = mulmod(y, y, R);
        require(x != 0 && addmod(xx, yy, R) == addmod(1, mulmod(d, mulmod(xx, yy, R), R), R), "key curve");
        uint256 a;
        uint256 b = 1;
        uint256 c = 1;
        for (uint256 i = 1 << 250; i != 0; i >>= 1) {
            uint256 aa = mulmod(a, a, R);
            uint256 bb = mulmod(b, b, R);
            uint256 sum = addmod(aa, bb, R);
            uint256 diff = addmod(sum, R - mulmod(2, mulmod(c, c, R), R), R);
            a = mulmod(mulmod(2, mulmod(a, b, R), R), diff, R);
            b = mulmod(sum, addmod(aa, R - bb, R), R);
            c = mulmod(sum, diff, R);
            if (i & n != 0) {
                uint256 k = mulmod(d, mulmod(mulmod(a, x, R), mulmod(b, y, R), R), R);
                uint256 plus = addmod(mulmod(c, c, R), k, R);
                uint256 minus = addmod(mulmod(c, c, R), R - k, R);
                uint256 u = addmod(mulmod(a, y, R), mulmod(b, x, R), R);
                uint256 v = addmod(mulmod(b, y, R), R - mulmod(a, x, R), R);
                a = mulmod(mulmod(u, c, R), minus, R);
                b = mulmod(mulmod(v, c, R), plus, R);
                c = mulmod(plus, minus, R);
            }
        }
        require(a == 0 && b == c && c != 0, "key subgroup");
    }

    function system(uint256 id) private pure returns (bool) {
        return id == 0 || id >= 32763;
    }

    function simple(State memory s, uint256 code) private view {
        uint256 who = account(s);
        if (code == 16) {
            mark(s, ACCOUNT + who, 0, hash3(0, field(s), 0));
        } else if (code == 24) {
            uint256 slot = take(s, 1);
            uint256 x = field(s);
            uint256 y = field(s);
            require(slot < 4);
            validKey(x, y);
            mark(s, who * 4 + slot, 0, hash3(x, y, 0));
        } else {
            uint256 amount = take(s, 8);
            uint256[] memory v = readAccount(s);
            if (code == 8) {
                s.r[22] += amount;
                require(s.r[22] < 1 << 64);
                change(s, who, v, amount, 0, 0, false);
            } else {
                require(!system(who) && v[1] != 0 && s.r[8] == 0 && s.r[20] == 0 && s.r[4] == 0);
                require(v[2] == 0 || s.r[31] == who && s.r[32] == v[2], "positions");
                uint256 total = addmod(v[0], v[2] == 0 ? 0 : s.r[34], R);
                require(addmod(total, R - amount, R) < 1 << 160, "equity");
                s.outbox = hash3(s.outbox, v[1], amount);
                change(s, who, v, R - amount, 0, 0, false);
            }
        }
    }

    function inbox(State memory s) private view {
        uint256[] memory m = new uint256[](8);
        m[0] = s.inbox;
        m[1] = take(s, 1);
        m[2] = field(s);
        for (uint256 i = 3; i < 6; i++) {
            m[i] = take(s, 8);
        }
        m[6] = field(s);
        m[7] = field(s);
        s.inbox = hasher.hash(m);
        uint256 flags = take(s, 1);
        uint256 id = account(s);
        uint256[] memory acc = readAccount(s);
        uint256 slot = take(s, 1);
        uint256 nonce = take(s, 8);
        uint256 x = field(s);
        uint256 y = field(s);
        if (m[1] == 1) {
            if (flags == 16) {
                require(m[2] != 0);
                if (m[4] != 0) s.outbox = hash3(s.outbox, m[2], m[4]);
                return;
            }
            require(flags & ~uint256(11) == 0 && acc[1] == m[2]);
            bool fresh = flags & 1 != 0;
            if (fresh) require(acc[0] == 0 && acc[2] == 0);
            change(s, id, acc, m[4], 0, 0, fresh);
            if (flags & 2 != 0) {
                require(slot < 4 && m[6] < 1 << 128 && m[7] < 1 << 128);
                validKey(x, y);
                uint256 raw = (m[6] << 128) | m[7];
                uint256 enc;
                for (uint256 i; i < 32; i++) {
                    enc = (enc << 8) | (raw & 255);
                    raw >>= 8;
                }
                require(y == enc & ((1 << 255) - 1) && (x > R / 2) == (enc >> 255 != 0), "key encoding");
                bool rekey = flags & 8 != 0;
                require(rekey || nonce == 0);
                mark(s, id * 4 + slot, rekey ? hash3(0, 0, nonce) : 0, hash3(x, y, nonce));
            } else {
                require(flags & 8 == 0);
            }
        } else if (m[1] == 7 && flags == 4) {
            require(slot < 4 && slot == m[5] && acc[1] == m[2] && x != 0);
            uint256 h = hasher.hash(acc);
            mark(s, ACCOUNT + id, h, h);
            mark(s, id * 4 + slot, hash3(x, y, nonce), hash3(0, 0, nonce));
        } else {
            require(flags == 0);
        }
    }

    function checkDebit(State memory s) private view {
        uint256[35] memory r = s.r;
        uint256 id = account(s);
        uint256 n = take(s, 1);
        require(n >= 1 && n <= 2 && r[8] == 0 && r[20] == 0 && r[4] == 0);
        if (id != r[31] || r[32] == 0) {
            r[31] = id;
            r[32] = 0;
            r[33] = 0;
            r[34] = 0;
        }
        uint256[2] memory mids;
        uint256[2] memory positions;
        uint256[2] memory markets;
        for (uint256 i; i < n; i++) {
            uint256 m = take(s, 1);
            uint256 pos = field(s);
            uint256[] memory mk = readWords(s, 5);
            require(pos != 0 && mk[3] != 0 && m >= r[33] && m < 32);
            mids[i] = m;
            positions[i] = positionHash(pos);
            markets[i] = marketHash(mk, field(s));
            r[32]++;
            r[33] = m + 1;
            r[34] = addmod(r[34], mulmod(pos, mk[3] * mk[0], R), R);
        }
        for (uint256 i; i < n; i++) {
            mark(s, POSITION + id * 32 + mids[i], positions[i], positions[i]);
            mark(s, MARKET + mids[i], markets[i], markets[i]);
        }
    }

    function shrinks(uint256 p, uint256 q) private pure returns (bool) {
        if (p > R / 2) return addmod(0, R - q, R) < 1 << 63 && addmod(q, R - p, R) < 1 << 63;
        return q < 1 << 63 && addmod(p, R - q, R) < 1 << 63;
    }

    function pair(State memory s, bool move) private view {
        uint256 a = account(s);
        uint256 b = account(s);
        uint256 amount = field(s);
        require(signed(amount, 64));
        uint256[] memory va = readAccount(s);
        uint256[] memory vb = readAccount(s);
        if (!move) {
            require(system(a) || system(b));
            change(s, a, va, amount, 0, 0, false);
            change(s, b, vb, R - amount, 0, 0, false);
            return;
        }
        uint256 m = take(s, 1);
        uint256 price = take(s, 8);
        uint256 pa = field(s);
        uint256 pb = field(s);
        uint256[] memory mk = readWords(s, 5);
        uint256 h = marketHash(mk, field(s));
        require(m < 32 && price < PRICE_BOUND && !system(a) && mk[3] != 0);
        uint256 qa = addmod(pa, R - amount, R);
        uint256 qb = addmod(pb, amount, R);
        require(shrinks(pa, qa) && signed(qb, 64));
        if (system(b)) {
            require(b == 32765 && price == mk[3]);
        } else {
            require(shrinks(pb, qb));
            uint256 dist = pa > R / 2 ? mk[3] - price : price - mk[3];
            require(dist * 10000 <= mk[3] * 2000);
        }
        uint256 cash = mulmod(amount, price * mk[0], R);
        change(s, a, va, cash, pa, qa, false);
        change(s, b, vb, R - cash, pb, qb, false);
        mark(s, POSITION + a * 32 + m, positionHash(pa), positionHash(qa));
        mark(s, POSITION + b * 32 + m, positionHash(pb), positionHash(qb));
        mark(s, MARKET + m, h, h);
    }

    function oracle(State memory s, bool close) private view {
        uint256[35] memory r = s.r;
        if (close) {
            require(r[24] == 1 && r[25] == 0 && s.auth < StreamLayout.SIGS);
            uint256 i = 7 * s.auth++;
            s.inputs[i + 2] = 129;
            s.inputs[i + 4] = r[26];
            s.inputs[i + 5] = r[28];
            s.inputs[i + 6] = r[29];
            r[24] = 0;
            r[26] = 0;
            r[27] = 0;
            return;
        }
        uint256 m = take(s, 1);
        uint256 flags = take(s, 1);
        uint256 price = take(s, 8);
        uint256 ts = take(s, 8);
        uint256 n = take(s, 1);
        uint256 mid = take(s, 8);
        uint256[] memory mk = readWords(s, 5);
        uint256 table = field(s);
        uint256 old = marketHash(mk, table);
        require(flags < 4 && m < 32 && price != 0 && price < PRICE_BOUND);
        if (flags & 1 != 0) {
            require(r[24] == 0 && r[25] == 0);
            r[24] = 1;
            r[25] = n;
            r[26] = hash3(0x4e444f5241434c45, ts, n);
            r[27] = ts;
        }
        require(r[24] == 1 && r[25] != 0 && ts == r[27]);
        r[25]--;
        r[26] = hash3(r[26], m, price);
        if (flags & 2 != 0) {
            uint256 band = price * mk[1] / 10000;
            require(
                band < 1 << 48 && mid > 0 && mid < PRICE_BOUND && mid <= price + band && price <= mid + band
                    && ts > mk[4]
            );
            mk[2] = price;
            mk[3] = mid;
            mk[4] = ts;
        }
        mark(s, MARKET + m, old, marketHash(mk, table));
    }

    function admin(State memory s, uint256 code) internal view {
        if (code == 8 || code == 16 || code == 24 || code == 104) simple(s, code);
        else if (code == 96) inbox(s);
        else if (code == 112 || code == 120) pair(s, code == 120);
        else if (code == 136 || code == 144) oracle(s, code == 144);
        else if (code == 152) checkDebit(s);
        else revert("operation");
    }
}
