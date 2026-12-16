pragma solidity ^0.8.20;

import {PoseidonT5} from "../src/PoseidonT5.sol";

interface Vm {
    function readFile(string calldata) external view returns (string memory);
    function parseUint(string calldata) external pure returns (uint256);
}

contract PoseidonTest {
    Vm constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));

    function test_matches_the_circuit_hash() public view {
        bytes memory b = bytes(vm.readFile("test/poseidon.txt"));
        uint256 n = 0;
        uint256 start = 0;
        for (uint256 i = 0; i < b.length; i++) {
            if (b[i] != 0x0a) continue;
            bytes memory part = new bytes(i - start);
            for (uint256 j = start; j < i; j++) part[j - start] = b[j];
            uint256 expect = vm.parseUint(string(part));
            uint256[] memory xs = new uint256[](n);
            for (uint256 k = 0; k < n; k++) xs[k] = k * 7 + 3;
            require(PoseidonT5.hash(xs) == expect, "hash differs from the circuit's");
            n++;
            start = i + 1;
        }
        require(n == 10, "ten vectors");
    }
}

contract PoseidonGas {
    function test_gas_of_one_4_ary_node() public view {
        uint256[] memory xs = new uint256[](4);
        xs[0] = 1; xs[1] = 2; xs[2] = 3; xs[3] = 4;
        uint256 g = gasleft();
        PoseidonT5.hash(xs);
        uint256 used = g - gasleft();
        require(used < 200_000, "a node hash should be cheap");
    }
}
