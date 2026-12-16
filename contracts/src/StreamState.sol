pragma solidity ^0.8.20;
import {StreamLayout} from "./StreamProof.sol";

abstract contract StreamState {
    uint256 constant R = 21888242871839275222246405745257275088548364400416034343698204186575808495617;
    uint256 constant ACCOUNT = 1 << 19;
    uint256 constant ORDER = 2 << 19;
    uint256 constant HEAD = 3 << 19;
    uint256 constant MARKET = 4 << 19;
    uint256 constant PARKED = 5 << 19;
    uint256 constant POSITION = 6 << 19;

    struct State {
        uint256 root;
        uint256 cursor;
        uint256 end;
        uint256 dict;
        uint256 size;
        uint256 auth;
        uint256 action;
        uint256 balance;
        uint256 inbox;
        uint256 outbox;
        uint256[35] r;
        uint256[] inputs;
        uint256[] writes;
        uint256 used;
    }

    function take(State memory s, uint256 len) internal pure returns (uint256 v) {
        uint256 pos = s.cursor;
        s.cursor = pos + len;
        require(s.cursor <= s.end, "short witness");
        assembly ("memory-safe") { v := shr(mul(sub(32, len), 8), calldataload(pos)) }
    }

    function field(State memory s) internal pure returns (uint256 v) {
        v = take(s, 32);
        require(v < R, "field");
    }

    function readWords(State memory s, uint256 n) internal pure returns (uint256[] memory w) {
        w = new uint256[](n);
        uint256 pos = s.cursor;
        s.cursor = pos + n * 8;
        require(s.cursor <= s.end, "words");
        assembly ("memory-safe") {
            for { let i := 0 } lt(i, n) { i := add(i, 1) } {
                mstore(add(add(w, 32), mul(i, 32)), shr(192, calldataload(add(pos, mul(i, 8)))))
            }
        }
    }

    function hashWords(uint256[] memory xs) internal pure returns (uint256 h) {
        assembly ("memory-safe") { h := mod(keccak256(add(xs, 32), shl(5, mload(xs))), R) }
    }

    function account(State memory s) internal pure returns (uint256 a) {
        a = take(s, 3);
        require(a < 32768, "account");
    }

    function ptr(State memory s) internal pure returns (uint256 i) {
        i = take(s, 3);
        require(i < 1 << 19, "pointer");
    }

    function mark(State memory s, uint256 index, uint256 beforeValue, uint256 afterValue) internal pure {
        uint256 pos = s.cursor;
        s.cursor = pos + 66;
        require(index < 1 << 22 && s.cursor <= s.end, "path");
        if (beforeValue != afterValue) {
            uint256 i = s.used;
            s.writes[i] = index;
            s.writes[i + 1] = beforeValue;
            s.writes[i + 2] = afterValue;
            s.used = i + 3;
        }
        uint256 base = s.dict;
        uint256 size = s.size;
        assembly ("memory-safe") {
            function node(p) -> val {
                if or(or(mload(p), mload(add(p, 32))), or(mload(add(p, 64)), mload(add(p, 96)))) {
                    val := mod(keccak256(p, 128), R)
                }
            }
            function open(dict, n, k) -> val {
                if gt(k, n) { revert(0, 0) }
                if k { val := calldataload(add(dict, shl(5, sub(k, 1)))) }
            }
            let p := mload(0x40)
            let end := add(pos, 66)
            for {} lt(pos, end) { pos := add(pos, 6) } {
                let at := shl(5, and(index, 3))
                index := shr(2, index)
                let ids := calldataload(pos)
                mstore(add(p, shl(5, iszero(at))), open(base, size, shr(240, ids)))
                mstore(add(add(p, 32), shl(5, lt(at, 64))), open(base, size, and(65535, shr(224, ids))))
                mstore(add(add(p, 64), shl(5, lt(at, 96))), open(base, size, and(65535, shr(208, ids))))
                mstore(add(p, at), beforeValue)
                let prev := node(p)
                switch eq(beforeValue, afterValue)
                case 1 { afterValue := prev }
                default {
                    mstore(add(p, at), afterValue)
                    afterValue := node(p)
                }
                beforeValue := prev
            }
        }
        require(beforeValue == s.root, "state opening");
        s.root = afterValue;
    }

    function begin(bytes calldata wire, uint256[4] calldata old) internal pure returns (State memory s, uint256 count) {
        uint256 pos;
        assembly ("memory-safe") { pos := wire.offset }
        s.cursor = pos;
        s.end = pos + wire.length;
        count = take(s, 1);
        require(count != 0 && count <= StreamLayout.SLOTS, "length");
        s.size = take(s, 2);
        s.dict = s.cursor;
        s.cursor += s.size * 32;
        s.root = old[0];
        s.inbox = old[2];
        s.outbox = old[3];
        for (uint256 i; i < 35; i++) {
            s.r[i] = field(s);
        }
        require(uint256(keccak256(abi.encode(s.r))) % R == old[1], "registers");
        s.inputs = new uint256[](StreamLayout.INPUTS);
        s.writes = new uint256[](count * 5 * 3);
        s.inputs[StreamLayout.HISTORY_BASE] = s.r[21];
        s.inputs[StreamLayout.HISTORY_BASE + 1] = field(s);
        s.r[21] = s.inputs[StreamLayout.HISTORY_BASE + 1];
    }

    function finish(State memory s, uint256[4] calldata target) internal pure {
        require(s.cursor == s.end, "trailing witness");
        require(s.root == target[0] && uint256(keccak256(abi.encode(s.r))) % R == target[1], "result");
        require(s.inbox == target[2] && s.outbox == target[3], "messages");
    }
}
