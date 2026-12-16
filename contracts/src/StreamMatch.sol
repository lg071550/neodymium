pragma solidity ^0.8.20;
import {StreamBook} from "./StreamBook.sol";
import {StreamLayout} from "./StreamProof.sol";

abstract contract StreamMatch is StreamBook {
    function startTaker(State memory s, bool sys) internal pure {
        uint256[35] memory r = s.r;
        require(r[8] == 0 && r[20] == 0 && r[4] == 0);
        r[8] = 1;
        r[17] = 0;
        r[18] = 0;
        r[19] = 0;
        if (sys) {
            r[9] = take(s, 8);
            r[10] = account(s);
            uint256 book = take(s, 1);
            require(book < 128 && book & 2 == 0);
            r[11] = book >> 2;
            r[12] = book & 1;
            r[13] = take(s, 8);
            r[14] = take(s, 8);
            require(r[13] < PRICE_BOUND && r[14] > 0);
            r[15] = 1;
            r[16] = 0;
            r[23] = 1;
            r[30] = 1;
        } else {
            uint256[] memory parked = readWords(s, 8);
            uint256 limit = take(s, 8);
            uint256 qty = take(s, 8);
            mark(s, PARKED + (parked[0] & ((1 << 19) - 1)), hashWords(parked), 0);
            for (uint256 i; i < 6; i++) {
                r[9 + i] = parked[i];
            }
            uint256 flags = parked[6];
            r[15] = flags & 3;
            r[16] = parked[7];
            r[23] = flags >> 3;
            r[30] = 0;
            if (flags & 4 != 0) {
                require(limit < PRICE_BOUND);
                r[13] = limit;
            }
            if (r[23] != 0) {
                require(qty != 0 && qty <= r[14]);
                r[14] = qty;
            }
        }
    }

    function top(uint256[] memory l, uint256 book) private pure returns (bool, uint256, uint256) {
        if (l.length == 0) return (false, 0, 0);
        uint256 ask = book & 1;
        if (book & 2 != 0) {
            uint256 px = l[7 + ask];
            uint256 left = l[14 + ask];
            return (px > 0 && left > 0, px, left);
        }
        uint256 level = l[10 + ask * 2];
        uint256 p = l[2 + ask];
        if (level >= l[5] || p == 0) return (false, 0, 0);
        return (true, ask != 0 ? p + level * l[4] : p - level * l[4], l[6] - l[11 + ask * 2]);
    }

    struct Best {
        uint256 owner;
        uint256 price;
        uint256 avail;
        uint256 priority;
        uint256 which;
        bool crosses;
        bool own;
    }

    function consider(
        State memory s,
        Best memory best,
        uint256 book,
        uint256 mid,
        uint256 who,
        uint256 price,
        uint256 qty,
        uint256 priority,
        uint256 j
    ) private pure {
        uint256 score = rank(book, price, priority);
        if (score <= best.priority) {
            require(score != best.priority, "priority");
            best.owner = who;
            best.price = price;
            best.avail = qty;
            best.priority = score;
            best.which = j;
        }
        if (s.r[12] == 0 ? price > s.r[13] : price < s.r[13]) return;
        if (s.r[30] != 0) {
            uint256 diff = price < mid ? mid - price : price - mid;
            if (diff * 10000 > mid * 2000) return;
        }
        best.crosses = true;
        if (who == s.r[10]) best.own = true;
    }

    function balanceRow(State memory s, uint256 dc, uint256 dp, bool reduce) private pure returns (uint256 i) {
        require(s.balance < StreamLayout.BALANCES);
        i = StreamLayout.BALANCE_BASE + 7 * s.balance++;
        s.inputs[i] = reduce ? 2 : 1;
        s.inputs[i + 1] = dc;
        s.inputs[i + 2] = dp;
        for (uint256 j = 3; j < 7; j++) {
            s.inputs[i + j] = field(s);
        }
    }

    function endTaker(State memory s, Best memory best) private pure returns (uint256 i) {
        uint256[35] memory r = s.r;
        uint256 flag = take(s, 1);
        uint256 rest = take(s, 1);
        require(flag <= 5 && rest < 2);
        if (flag == 0) require(r[14] == 0 || !best.crosses, "crossing");
        if (flag == 1) require(best.own);
        if (flag == 2) require(r[15] == 2);
        if (r[15] == 2) require(r[14] == 0 || r[17] == 0);
        if (flag == 2 || flag == 3) require(r[17] == 0);
        if (flag == 4) require(r[17] == 256);
        if (rest == 1) require(r[15] == 0 && r[14] != 0 && flag == 0);
        i = balanceRow(s, r[18], r[19], r[23] != 0);
        r[8] = 0;
        r[18] = 0;
        r[19] = 0;
        r[20] = rest;
        r[23] = 0;
        r[30] = 0;
    }

    function fill(State memory s, Best memory best, uint256 qty, uint256[] memory mk) private pure returns (uint256) {
        uint256[35] memory r = s.r;
        require(best.priority < type(uint256).max && qty > 0 && qty <= best.avail && qty <= r[14], "fill qty");
        uint256 p = best.price;
        bool buy = r[12] == 0;
        require(buy ? p <= r[13] : p >= r[13], "limit");
        if (r[30] != 0) {
            uint256 dist = p < mk[3] ? mk[3] - p : p - mk[3];
            require(mk[3] != 0 && dist * 10000 <= mk[3] * 2000, "band");
        }
        uint256 cash = p * qty * mk[0];
        uint256 dc = buy ? cash : addmod(0, R - cash, R);
        uint256 dp = buy ? R - qty : qty;
        r[14] -= qty;
        r[17]++;
        r[18] = addmod(r[18], R - dc, R);
        r[19] = addmod(r[19], R - dp, R);
        return balanceRow(s, dc, dp, false);
    }

    function consume(Table memory t, uint256 j, uint256 book, uint256 qty) private pure {
        uint256[] memory l = t.rows[j];
        uint256 side = book & 1;
        if (book & 2 != 0) {
            l[14 + side] -= qty;
        } else {
            uint256 used = 11 + side * 2;
            l[used] += qty;
            if (l[used] == l[6]) {
                l[used] = 0;
                l[used - 1]++;
            }
        }
        t.hashes[j] = hashWords(l);
    }

    function trade(State memory s, uint256 code) internal pure {
        uint256 book = take(s, 1);
        uint256 head = ptr(s);
        uint256[] memory order;
        uint256 market = book >> 2;
        require(s.r[8] == 1 && market == s.r[11] && (book & 1) != s.r[12]);
        if (book & 2 != 0) require(code != 80 && s.r[16] == 1, "rpi");
        if (head != 0) {
            order = readWords(s, 7);
            require(order[2] == book);
        }
        Table memory t = readTable(s);
        Best memory best;
        best.priority = type(uint256).max;
        if (head != 0) consider(s, best, book, t.mk[3], order[1], order[3], order[5], order[4], 4);
        for (uint256 j; j < 4; j++) {
            uint256[] memory l = t.rows[j];
            (bool active, uint256 p, uint256 left) = top(l, book);
            if (active) consider(s, best, book, t.mk[3], l[1], p, left, l[9], j);
        }
        uint256 qty;
        uint256 i;
        uint256 owner;
        if (code == 80) {
            i = endTaker(s, best);
            owner = s.r[10];
        } else {
            qty = take(s, 8);
            uint256 which = code == 64 ? 4 : take(s, 1);
            require(which == best.which && (which < 4 || code == 64), "best price");
            i = fill(s, best, qty, t.mk);
            owner = best.owner;
        }
        require(owner < 32768);
        uint256 pos = POSITION + owner * 32 + market;
        uint256[] memory v = s.inputs;
        if (code == 64) {
            uint256 h = hashWords(order);
            order[5] -= qty;
            mark(s, ORDER + head, h, order[5] == 0 ? 0 : hashWords(order));
            mark(s, HEAD + book, head, order[5] == 0 ? order[6] : head);
            mark(s, ACCOUNT + owner, v[i + 3], v[i + 4]);
            mark(s, pos, v[i + 5], v[i + 6]);
            mark(s, MARKET + market, t.prior, t.prior);
        } else {
            if (code == 72) {
                consume(t, best.which, book, qty);
                mark(s, MARKET + market, t.prior, marketHash(t));
            }
            mark(s, pos, v[i + 5], v[i + 6]);
            if (head != 0) {
                uint256 h = hashWords(order);
                mark(s, ORDER + head, h, h);
            }
            if (code == 80) mark(s, MARKET + market, t.prior, t.prior);
            mark(s, ACCOUNT + owner, v[i + 3], v[i + 4]);
            mark(s, HEAD + book, head, head);
        }
    }
}
