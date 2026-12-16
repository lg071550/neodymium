pragma solidity ^0.8.20;
import {StreamAdmin} from "./StreamAdmin.sol";
import {StreamLayout} from "./StreamProof.sol";

contract StreamMachine is StreamAdmin {
    constructor(address poseidon) StreamAdmin(poseidon) {}

    function vkHash() external view returns (bytes32) {
        return address(this).codehash;
    }

    function insecureSetup() external pure returns (bool) {
        return true;
    }

    function poseidonAddress() external view returns (address) {
        return address(hasher);
    }

    function evaluate(bytes calldata wire, uint256[4] calldata old, uint256[4] calldata target)
        external
        view
        returns (uint256[] memory inputs, uint256[] memory writes)
    {
        (State memory s, uint256 count) = begin(wire, old);
        uint256[35] memory r = s.r;
        for (uint256 i; i < count; i++) {
            uint256 code = take(s, 1);
            require(r[24] == 0 || code == 136 || code == 144, "oracle incomplete");
            if (code >= 32 && code <= 37) {
                action(s, code - 32);
            } else {
                if (code == 40) {
                    removeOrder(s);
                } else if (code == 48) {
                    clearLadder(s);
                } else if (code == 56 || code == 128) {
                    startTaker(s, code == 128);
                } else if (code == 64 || code == 72 || code == 80) {
                    trade(s, code);
                } else if (code == 88) {
                    require(r[20] == 1);
                    insert(s, r[9], r[10], 4 * r[11] + r[12], r[13], r[14]);
                    r[20] = 0;
                } else {
                    admin(s, code);
                }
                if (code != 152 && r[32] != 0) {
                    r[31] = 0;
                    r[32] = 0;
                    r[33] = 0;
                    r[34] = 0;
                }
            }
            uint256 h = StreamLayout.HISTORY_BASE + 2 + 2 * i;
            s.inputs[h] = code;
            s.inputs[h + 1] = s.root;
        }
        finish(s, target);
        inputs = s.inputs;
        writes = s.writes;
        uint256 used = s.used;
        assembly ("memory-safe") { mstore(writes, used) }
    }
}
