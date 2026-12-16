pragma solidity ^0.8.20;
import {Rollup} from "./Rollup.sol";
import {Vault} from "./Vault.sol";
import {SettlementVerifier} from "./SettlementVerifier.sol";
import {QuoteVerifier} from "./QuoteVerifier.sol";
import {StreamProof} from "./StreamProof.sol";
import {StreamMachine} from "./StreamMachine.sol";
import {StreamRecords} from "./StreamRecords.sol";

contract StreamRollup is Rollup {
    uint256 public operations;

    constructor(
        StreamProof proof,
        StreamMachine machine,
        Vault store,
        uint256 genesisRoot,
        uint256 genesisRegs,
        bytes32 expectedKey,
        bytes32 expectedMachine
    )
        Rollup(
            SettlementVerifier(address(proof)),
            QuoteVerifier(address(machine)),
            store,
            genesisRoot,
            genesisRegs,
            0,
            0,
            0,
            expectedKey,
            expectedMachine
        )
    {
        require(block.chainid == 31337 && machine.poseidonAddress() == address(store.poseidon()), "local settlement");
    }

    function DA_VERSION() public pure override returns (uint8) {
        return 3;
    }

    function _verifyBatch(
        bool quote,
        uint256[2] calldata a,
        uint256[2][2] calldata b,
        uint256[2] calldata c,
        BatchHeader calldata hdr,
        bytes calldata da
    ) internal view override {
        require(!quote && block.chainid == 31337, "stream verifier");
        require(
            address(verifier).codehash == verifierCodehash && address(quoteVerifier).codehash == quoteVerifierCodehash,
            "code hash"
        );
        uint256 end = 101 + _le(da, 97, 4);
        uint256 recordEnd = da.length - 28 * _le(da, 25, 2);
        require(end > 101 && end <= recordEnd, "witness length");
        (uint256[] memory inputs, uint256[] memory writes) = StreamMachine(address(quoteVerifier))
            .evaluate(
                da[101:end], [root, regsHash, inbox, outbox], [hdr.rootOut, hdr.regsOut, hdr.inboxOut, hdr.outboxOut]
            );
        StreamRecords.check(da[end:recordEnd], _le(da, 21, 4), writes, poseidon);
        uint256[8] memory proof = [a[0], a[1], b[0][0], b[0][1], b[1][0], b[1][1], c[0], c[1]];
        require(StreamProof(address(verifier)).verify(proof, inputs), "invalid stream proof");
    }

    function _recordOperations(bytes calldata da) internal override {
        operations += uint8(da[101]);
    }

    function _adoptExtension(address previous) internal override {
        operations = StreamRollup(previous).operations();
    }
}
