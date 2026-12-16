pragma solidity ^0.8.20;

import {StreamRecords} from "../src/StreamRecords.sol";
import {PoseidonHasher} from "../src/Vault.sol";

contract StreamRecordsTest {
    PoseidonHasher hasher;

    function setUp() public {
        hasher = new PoseidonHasher();
    }

    function check(bytes calldata data, uint256 count, uint256[] memory writes) external view {
        StreamRecords.check(data, count, writes, hasher);
    }

    function reject(bytes memory data, uint256 count, uint256[] memory writes) private view {
        try this.check(data, count, writes) {
            revert("malformed records accepted");
        } catch {}
    }

    function test_repeated_writes_and_restored_leaves() public view {
        uint256[] memory w = new uint256[](12);
        w[0] = 0;
        w[1] = 1;
        w[2] = 2;
        w[3] = 9;
        w[4] = 0;
        w[5] = 4;
        w[6] = 0;
        w[7] = 2;
        w[8] = 3;
        w[9] = 9;
        w[10] = 4;
        w[11] = 0;
        bytes memory record = abi.encodePacked(hex"000000000000", uint256(3));
        this.check(record, 1, w);
        reject("", 0, w);
        reject(hex"000900000001", 1, w);
        reject(bytes.concat(record, hex"00"), 1, w);
        reject(abi.encodePacked(hex"000000000000", uint256(2)), 1, w);
        w[7] = 1;
        reject(record, 1, w);
    }

    function test_clears_are_sorted_and_unique() public view {
        uint256[] memory w = new uint256[](6);
        w[0] = (1 << 19) - 1;
        w[1] = 9;
        w[3] = 1 << 19;
        w[4] = 2;
        bytes memory a = hex"00ffff070001";
        bytes memory b = hex"010000000001";
        this.check(bytes.concat(a, b), 2, w);
        reject(bytes.concat(b, a), 2, w);
        reject(bytes.concat(a, a), 2, w);
        reject(bytes.concat(a, hex"000000080001"), 2, w);
        reject(bytes.concat(a, hex"010000000003"), 2, w);
        reject(abi.encodePacked(a, hex"010000000000", uint256(0)), 2, w);
    }

    function test_position_preimage_is_canonical() public view {
        uint256[] memory w = new uint256[](3);
        w[0] = 7 << 19;
        uint256[] memory x = new uint256[](1);
        x[0] = 42;
        w[2] = hasher.hash(x);
        bytes memory prefix = abi.encodePacked(hex"070000000002", w[2], hex"01");
        this.check(abi.encodePacked(prefix, x[0]), 1, w);
        reject(abi.encodePacked(prefix, x[0] + 1), 1, w);
        reject(abi.encodePacked(prefix, x[0] + StreamRecords.R), 1, w);
        reject(abi.encodePacked(hex"070000000000", w[2]), 1, w);
        reject(prefix, 1, w);
    }
}
