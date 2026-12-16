pragma solidity ^0.8.20;
import {StreamState} from "./StreamState.sol";
import {StreamLayout} from "./StreamProof.sol";

abstract contract StreamBook is StreamState {
    uint256 constant PRICE_BOUND = 1 << 40;

    struct Table {
        uint256[] mk;
        uint256[][4] rows;
        uint256[4] hashes;
        uint256 prior;
    }

    function marketHash(uint256[] memory mk, uint256 table) internal pure returns (uint256) {
        return uint256(keccak256(abi.encode(mk[0], mk[1], mk[2], mk[3], mk[4], table))) % R;
    }

    function marketHash(Table memory t) internal pure returns (uint256) {
        uint256[4] memory h = t.hashes;
        return marketHash(t.mk, h[0] | h[1] | h[2] | h[3] == 0 ? 0 : uint256(keccak256(abi.encode(h))) % R);
    }

    function readTable(State memory s) internal pure returns (Table memory t) {
        t.mk = readWords(s, 5);
        uint256 map = take(s, 1);
        require(map < 16);
        for (uint256 i; i < 4; i++) {
            if (map & (1 << i) != 0) {
                t.rows[i] = readWords(s, 17);
                t.hashes[i] = hashWords(t.rows[i]);
            }
        }
        t.prior = marketHash(t);
    }

    function rank(uint256 book, uint256 price, uint256 priority) internal pure returns (uint256) {
        return ((book & 1 != 0 ? price : PRICE_BOUND - price) << 64) + priority;
    }

    function orderRank(uint256[] memory order) internal pure returns (uint256) {
        return rank(order[2], order[3], order[4]);
    }

    function insert(State memory s, uint256 id, uint256 owner, uint256 book, uint256 price, uint256 qty) internal pure {
        uint256 a = ptr(s);
        uint256 b = ptr(s);
        uint256 next = ptr(s);
        uint256[] memory pred;
        uint256[] memory succ;
        if (b != 0) pred = readWords(s, 7);
        if (next != 0) succ = readWords(s, 7);
        require(a != 0 && book < 128 && price != 0 && price < PRICE_BOUND && qty != 0, "order");
        uint256 priority = ++s.r[0];
        require(priority < 1 << 64);
        uint256 value = rank(book, price, priority);
        mark(s, ORDER + a, 0, uint256(keccak256(abi.encode(id, owner, book, price, priority, qty, next))) % R);
        if (b == 0) {
            mark(s, HEAD + book, next, a);
        } else {
            require(pred[2] == book && pred[6] == next && orderRank(pred) < value, "predecessor");
            uint256 beforeHash = hashWords(pred);
            pred[6] = a;
            mark(s, ORDER + b, beforeHash, hashWords(pred));
        }
        if (next != 0) {
            require(succ[2] == book && value < orderRank(succ), "successor");
            uint256 h = hashWords(succ);
            mark(s, ORDER + next, h, h);
        }
    }

    function removeOrder(State memory s) internal pure {
        uint256 a = ptr(s);
        uint256 b = ptr(s);
        uint256[] memory leaf = readWords(s, 7);
        uint256[] memory pred;
        if (b != 0) pred = readWords(s, 7);
        require(a != 0 && leaf[2] < 128);
        mark(s, ORDER + a, hashWords(leaf), 0);
        if (b == 0) {
            mark(s, HEAD + leaf[2], a, leaf[6]);
        } else {
            require(pred[2] == leaf[2] && pred[6] == a, "unlink");
            uint256 prior = hashWords(pred);
            pred[6] = leaf[6];
            mark(s, ORDER + b, prior, hashWords(pred));
        }
        s.r[5] = leaf[0];
        s.r[6] = leaf[1];
        s.r[7] = leaf[2];
    }

    function setLadder(State memory s, uint256[] memory a) private pure {
        uint256 id = take(s, 8);
        uint256 j = take(s, 1);
        Table memory t = readTable(s);
        uint256 market = a[0] >> 8 & 31;
        uint256 levels = a[0] >> 24 & 255;
        uint256 slot = a[0] >> 32 & 3;
        require(
            a[0] == 9 + (market << 8) + (levels << 24) + (slot << 32) && levels > 0 && levels <= 64 && j < 4, "ladder"
        );
        for (uint256 i; i < 4; i++) {
            if (t.rows[i].length != 0) {
                bool same = t.rows[i][1] == s.r[1] && t.rows[i][16] == slot;
                require(same == (i == j), "ladder owner");
            }
        }
        uint256 span = (levels - 1) * a[3];
        require(
            a[1] < PRICE_BOUND && (a[1] == 0 || a[1] >= span) && a[2] + span < PRICE_BOUND && a[3] < PRICE_BOUND
                && a[5] < PRICE_BOUND && a[6] < PRICE_BOUND
        );
        uint256 priority = ++s.r[0];
        require(priority < 1 << 64);
        uint256[17] memory leaf =
            [
            id,
            s.r[1],
            a[1],
            a[2],
            a[3],
            levels,
            a[4],
            a[5],
            a[6],
            priority,
            0,
            0,
            0,
            0,
            a[5] == 0 ? 0 : a[7],
            a[6] == 0 ? 0 : a[7],
            slot
        ];
        t.hashes[j] = uint256(keccak256(abi.encode(leaf))) % R;
        mark(s, MARKET + market, t.prior, marketHash(t));
    }

    function clearLadder(State memory s) internal pure {
        uint256 market = take(s, 1);
        uint256 j = take(s, 1);
        Table memory t = readTable(s);
        require(market < 32 && j < 4 && t.rows[j].length != 0);
        t.hashes[j] = 0;
        mark(s, MARKET + market, t.prior, marketHash(t));
    }

    function effect(State memory s, uint256 kind, uint256[] memory a) private pure {
        uint256[35] memory r = s.r;
        if (kind == 1 || kind == 3) {
            uint256 id = take(s, 8);
            uint256 book = take(s, 1);
            require(a[1] == book >> 2);
            if (kind == 1) {
                require(a[0] == 1 && a[2] == book & 1 && a[5] == 3 && a[6] >> 2 == (book >> 1 & 1), "post");
            } else {
                require(a[0] == 5 && a[2] == id && id == r[5] && r[6] == r[1] && r[7] == book, "amend");
            }
            insert(s, id, r[1], book, a[3], a[4]);
        } else if (kind == 2) {
            uint256 p = ptr(s);
            uint256[] memory old = readWords(s, 7);
            require(
                p != 0 && a[0] == 5 && a[1] == old[2] >> 2 && a[2] == old[0] && old[1] == r[1] && a[3] == old[3]
                    && a[4] != 0 && a[4] <= old[5],
                "reduce"
            );
            uint256 h = hashWords(old);
            old[5] = a[4];
            mark(s, ORDER + p, h, hashWords(old));
        } else if (kind == 4) {
            setLadder(s, a);
        } else if (kind == 5) {
            uint256 id = take(s, 8);
            uint256 retail = take(s, 1);
            require(
                a[0] == 1 && a[1] < 32 && a[2] < 2 && a[3] < PRICE_BOUND && a[5] < 3 && a[6] < 32 && a[6] & 4 == 0
                    && retail < 2,
                "park"
            );
            uint256 flags = a[5] + ((a[6] & 24) >> 1);
            mark(
                s,
                PARKED + (id & ((1 << 19) - 1)),
                0,
                uint256(keccak256(abi.encode(id, r[1], a[1], a[2], a[3], a[4], flags, retail))) % R
            );
        } else {
            require(kind == 0);
        }
    }

    function authorize(State memory s) private pure returns (uint256 row) {
        uint256[35] memory r = s.r;
        require(r[4] == 0 && r[8] == 0 && r[20] == 0 && s.auth < StreamLayout.SIGS, "pending");
        row = s.auth++ * 7;
        r[1] = account(s);
        s.inputs[row] = r[1];
        s.inputs[row + 1] = take(s, 1);
        r[4] = take(s, 1);
        require(s.inputs[row + 1] < 4 && r[4] > 0 && r[4] <= 128, "signature");
        s.inputs[row + 2] = r[4];
        for (uint256 i = 3; i < 7; i++) {
            s.inputs[row + i] = field(s);
        }
        r[2] = s.inputs[row + 3];
        r[3] = s.inputs[row + 4];
    }

    function absorb(State memory s, uint256 n) private pure returns (uint256[] memory a) {
        require(s.action < StreamLayout.ACTIONS && s.r[4] != 0, "actions");
        uint256 row = StreamLayout.ACTION_BASE + 11 * s.action++;
        a = readWords(s, n);
        s.inputs[row] = n == 0 ? 1 : n == 7 ? 2 : 3;
        s.inputs[row + 1] = s.r[2];
        s.r[2] = field(s);
        s.inputs[row + 2] = s.r[2];
        for (uint256 i; i < n; i++) {
            s.inputs[row + 3 + i] = a[i];
        }
        if (--s.r[4] == 0) require(s.r[2] == s.r[3], "transcript");
    }

    function action(State memory s, uint256 kind) internal pure {
        uint256 flags = take(s, 1);
        require(flags < 4);
        uint256 row;
        if (flags & 1 != 0) row = authorize(s);
        uint256[] memory a = absorb(s, kind == 0 ? 0 : kind == 4 ? 8 : 7);
        if (flags & 2 != 0) absorb(s, 0);
        effect(s, kind, a);
        if (flags & 1 != 0) mark(s, s.r[1] * 4 + s.inputs[row + 1], s.inputs[row + 5], s.inputs[row + 6]);
    }
}
