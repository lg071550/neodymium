pragma solidity ^0.8.20;

import {PoseidonHasher} from "./Vault.sol";
import {StreamLayout} from "./StreamProof.sol";

library StreamRecords {
    uint256 constant R = 21888242871839275222246405745257275088548364400416034343698204186575808495617;

    struct Changes {
        uint256[] table;
        uint256[] writes;
        PoseidonHasher hasher;
        uint256 nextKey;
    }

    function find(uint256[] memory table, uint256[] memory writes, uint256 key) private pure returns (uint256 b) {
        b = uint256(keccak256(abi.encode(key))) & 1023;
        while (table[b] != 0 && writes[table[b] - 1] != key) {
            b = (b + 1) & 1023;
        }
    }

    function fold(uint256[] memory table, uint256[] memory writes) private pure returns (uint256 dirty) {
        require(writes.length % 3 == 0 && writes.length <= 15 * StreamLayout.SLOTS && writes.length < 3 * table.length);
        for (uint256 i; i < writes.length; i += 3) {
            uint256 b = find(table, writes, writes[i]);
            uint256 old = table[b];
            if (old == 0) {
                table[b] = i + 1;
                old = i + 1;
            } else {
                require(writes[old + 1] == writes[i + 1], "disconnected writes");
                if (writes[old] != writes[old + 1]) --dirty;
                writes[old + 1] = writes[i + 2];
            }
            if (writes[old] != writes[old + 1]) ++dirty;
        }
    }

    function checkValue(bytes calldata data, uint256 ns, uint256 value, PoseidonHasher hasher)
        private
        pure
        returns (uint256)
    {
        if (value == 0) {
            require(data[0] == 0x01, "expected clear");
            return 1;
        }
        uint256 n = ns == 1 ? 3 : ns == 4 ? 6 : ns >= 6 ? 1 : 0;
        require(uint8(data[0]) == (n == 0 ? 0 : 2), "record flags");
        require(value < R && uint256(bytes32(data[1:33])) == value, "record value");
        if (n == 0) return 33;
        require(uint8(data[33]) == n, "preimage length");
        uint256 end = 34 + 32 * n;
        uint256[] memory words = new uint256[](n);
        for (uint256 i; i < n; ++i) {
            words[i] = uint256(bytes32(data[34 + 32 * i:66 + 32 * i]));
            require(words[i] < R, "preimage field");
        }
        uint256 h = ns == 4 ? uint256(keccak256(data[34:end])) % R : hasher.hash(words);
        require(h == value, "record preimage");
        return end;
    }

    function consume(Changes memory changes, bytes calldata data) private pure returns (uint256) {
        uint256 ns = uint8(data[0]);
        uint256 local;
        for (uint256 j = 4; j != 0; --j) local = (local << 8) | uint8(data[j]);
        require(ns < 8 && local < 1 << 19, "record index");
        uint256 key = (ns << 19) | local;
        require(key >= changes.nextKey, "record order");
        changes.nextKey = key + 1;
        uint256 old = changes.table[find(changes.table, changes.writes, key)];
        require(old != 0 && changes.writes[old] != changes.writes[old + 1], "unexpected record");
        return 5 + checkValue(data[5:], ns, changes.writes[old + 1], changes.hasher);
    }

    function check(bytes calldata records, uint256 count, uint256[] memory writes, PoseidonHasher hasher)
        internal
        pure
    {
        Changes memory changes = Changes(new uint256[](1024), writes, hasher, 0);
        require(fold(changes.table, writes) == count, "record count");
        uint256 pos;
        for (uint256 i; i < count; ++i) {
            pos += consume(changes, records[pos:]);
        }
        require(pos == records.length, "trailing records");
    }
}
