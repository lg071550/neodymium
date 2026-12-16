pragma solidity ^0.8.20;

library StreamLayout {
    uint256 internal constant SIGS = 8;
    uint256 internal constant ACTIONS = 48;
    uint256 internal constant BALANCES = 10;
    uint256 internal constant SLOTS = 70;
    uint256 internal constant ACTION_BASE = SIGS * 7;
    uint256 internal constant BALANCE_BASE = ACTION_BASE + ACTIONS * 11;
    uint256 internal constant HISTORY_BASE = BALANCE_BASE + BALANCES * 7;
    uint256 internal constant INPUTS = HISTORY_BASE + 2 + SLOTS * 2;
}

contract StreamKeyPart {
    constructor(bytes memory part) {
        bytes memory code = bytes.concat(hex"00", part);
        assembly ("memory-safe") { return(add(code, 32), mload(code)) }
    }
}

contract StreamProof {
    uint256 constant P = 21888242871839275222246405745257275088696311157297823662689037894645226208583;
    uint256 constant R = 21888242871839275222246405745257275088548364400416034343698204186575808495617;
    uint256 constant SIZE = (16 + 2 * StreamLayout.INPUTS) * 32;
    address[] private fragments;
    bytes32 public immutable vkHash;

    constructor(address[] memory parts, bytes32 expected) {
        require(block.chainid == 31337 && parts.length > 0 && parts.length <= 16, "local key");
        fragments = parts;
        require(expected != 0 && keccak256(_load()) == expected, "incorrect key");
        vkHash = expected;
    }

    function insecureSetup() external pure returns (bool) {
        return true;
    }

    function _load() private view returns (bytes memory key) {
        key = new bytes(SIZE);
        uint256 pos;
        for (uint256 i; i < fragments.length; i++) {
            address a = fragments[i];
            uint256 length = a.code.length - 1;
            require(length != 0 && pos + length <= SIZE, "key length");
            assembly ("memory-safe") { extcodecopy(a, add(add(key, 32), pos), 1, length) }
            pos += length;
        }
        require(pos == SIZE, "incomplete key");
    }

    function verify(uint256[8] calldata proof, uint256[] calldata inputs) external view returns (bool ok) {
        if (inputs.length != StreamLayout.INPUTS) return false;
        for (uint256 i; i < 8; i++) {
            if (proof[i] >= P) return false;
        }
        bytes memory key = _load();
        require(keccak256(key) == vkHash, "modified key");
        assembly ("memory-safe") {
            let buf := mload(0x40)
            let acc := add(buf, 128)
            let ic := add(key, 480)
            mstore(acc, mload(ic))
            mstore(add(acc, 32), mload(add(ic, 32)))
            for { let i := 0 } lt(i, inputs.length) { i := add(i, 1) } {
                let x := calldataload(add(inputs.offset, shl(5, i)))
                if iszero(lt(x, R)) { revert(0, 0) }
                ic := add(ic, 64)
                if x {
                    mstore(buf, mload(ic))
                    mstore(add(buf, 32), mload(add(ic, 32)))
                    mstore(add(buf, 64), x)
                    if iszero(staticcall(gas(), 7, buf, 96, buf, 64)) { revert(0, 0) }
                    mstore(add(buf, 64), mload(acc))
                    mstore(add(buf, 96), mload(add(acc, 32)))
                    if iszero(staticcall(gas(), 6, buf, 128, acc, 64)) { revert(0, 0) }
                }
            }

            mstore(add(buf, 384), mload(acc))
            mstore(add(buf, 416), mload(add(acc, 32)))
            calldatacopy(buf, proof, 192)
            mstore(add(buf, 32), mod(sub(P, mload(add(buf, 32))), P))
            calldatacopy(add(buf, 576), add(proof, 192), 64)
            for { let i := 0 } lt(i, 192) { i := add(i, 32) } {
                mstore(add(add(buf, 192), i), mload(add(add(key, 32), i)))
            }
            for { let i := 0 } lt(i, 128) { i := add(i, 32) } {
                mstore(add(add(buf, 448), i), mload(add(add(key, 224), i)))
                mstore(add(add(buf, 640), i), mload(add(add(key, 352), i)))
            }
            let success := staticcall(gas(), 8, buf, 768, buf, 32)
            ok := and(success, eq(mload(buf), 1))
        }
    }
}
