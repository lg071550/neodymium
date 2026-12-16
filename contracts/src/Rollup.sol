pragma solidity ^0.8.20;

import {SettlementVerifier} from "./SettlementVerifier.sol";
import {QuoteVerifier} from "./QuoteVerifier.sol";
import {Vault, Timelocked, PoseidonHasher} from "./Vault.sol";

contract Rollup is Timelocked {
    uint256 public constant BN254_R = 21888242871839275222246405745257275088548364400416034343698204186575808495617;

    function DA_VERSION() public pure virtual returns (uint8) {return 2;}
    uint256 public constant DA_HEADER_LEN = 97;

    SettlementVerifier public immutable verifier;
    QuoteVerifier public immutable quoteVerifier;
    Vault public immutable vault;
    PoseidonHasher public immutable poseidon;

    bytes32 public immutable verifierVkHash;
    bytes32 public immutable quoteVerifierVkHash;

    bytes32 public immutable verifierCodehash;
    bytes32 public immutable quoteVerifierCodehash;

    bool public immutable insecureSetup;

    uint256 public root;
    uint256 public regsHash;
    uint256 public inbox;
    uint256 public outbox;
    uint256 public batches;
    mapping(uint256 => bytes32) public daHash;

    mapping(address => bool) public isProver;
    uint256 public proverCount;
    bool public permissionless;

    event VerifiersPinned(
        address verifier,
        bytes32 verifierVkHash,
        bytes32 verifierCodehash,
        address quoteVerifier,
        bytes32 quoteVerifierVkHash,
        bytes32 quoteVerifierCodehash,
        bool insecureSetup
    );
    event ProverSet(address indexed prover, bool allowed);
    event PermissionlessSet(bool on);
    event BatchProven(uint256 indexed batch, uint256 root, uint256 inboxIndex, uint256 withdrawals);
    event BatchDA(uint256 indexed batch, bytes32 daHash, uint256 daBytes);
    event RegistersAdopted(address indexed previous, uint256 root, uint256 batches);

    struct BatchHeader {
        uint256 rootOut;
        uint256 regsOut;
        uint256 inboxOut;
        uint256 inboxIndex;
        uint256 outboxOut;
    }

    constructor(
        SettlementVerifier _verifier,
        QuoteVerifier _quoteVerifier,
        Vault _vault,
        uint256 genesisRoot,
        uint256 genesisRegs,
        uint256 startInbox,
        uint256 startOutbox,
        uint256 startBatches,
        bytes32 _verifierVkHash,
        bytes32 _quoteVerifierVkHash
    ) {
        require(address(_verifier) != address(0), "zero verifier");
        require(address(_quoteVerifier) != address(0), "zero quote verifier");
        require(address(_vault) != address(0), "zero vault");
        require(
            genesisRoot < BN254_R && genesisRegs < BN254_R && startInbox < BN254_R && startOutbox < BN254_R,
            "genesis out of field"
        );
        require(_verifier.vkHash() == _verifierVkHash, "verifier vk hash mismatch");
        require(_quoteVerifier.vkHash() == _quoteVerifierVkHash, "quote verifier vk hash mismatch");
        verifier = _verifier;
        quoteVerifier = _quoteVerifier;
        vault = _vault;
        poseidon = _vault.poseidon();
        verifierVkHash = _verifierVkHash;
        quoteVerifierVkHash = _quoteVerifierVkHash;
        verifierCodehash = address(_verifier).codehash;
        quoteVerifierCodehash = address(_quoteVerifier).codehash;
        insecureSetup = _verifier.insecureSetup() || _quoteVerifier.insecureSetup();
        root = genesisRoot;
        regsHash = genesisRegs;
        inbox = startInbox;
        outbox = startOutbox;
        batches = startBatches;
        _pinned();
    }

    function _pinned() private {
        emit VerifiersPinned(
            address(verifier),
            verifierVkHash,
            verifierCodehash,
            address(quoteVerifier),
            quoteVerifierVkHash,
            quoteVerifierCodehash,
            insecureSetup
        );
    }

    function adopt(address previous) external {
        require(msg.sender == address(vault), "vault");
        Rollup p = Rollup(previous);
        root = p.root();
        regsHash = p.regsHash();
        inbox = p.inbox();
        outbox = p.outbox();
        batches = p.batches();
        _adoptExtension(previous);
        emit RegistersAdopted(previous, root, batches);
    }

    modifier onlyProver() {
        require(permissionless || isProver[msg.sender], "not a prover");
        _;
    }

    function governance() external view returns (address) {
        return vault.governance();
    }

    function _governance() internal view override returns (address) {
        return vault.governance();
    }

    function _governanceEpoch() internal view override returns (uint256) {
        return vault.governanceEpoch();
    }

    function _adminDelay() internal view override returns (uint256) {
        return vault.ADMIN_DELAY();
    }

    function _inSetup(address caller) internal view override returns (bool) {
        return vault.setupOpen() && (caller == vault.deployer() || caller == vault.governance());
    }

    function _checkCall(bytes calldata data) internal pure override {
        bytes4 s = bytes4(data[:4]);
        require(s == this.setProver.selector || s == this.setPermissionless.selector, "not a governance call");
    }

    function setProver(address prover, bool allowed) external governed {
        require(prover != address(0), "zero prover");
        _setProver(prover, allowed);
    }

    function revokeProver(address prover) external onlyGovernance {
        _setProver(prover, false);
    }

    function _setProver(address prover, bool allowed) internal {
        if (isProver[prover] != allowed) {
            isProver[prover] = allowed;
            if (allowed) proverCount += 1;
            else proverCount -= 1;
        }
        emit ProverSet(prover, allowed);
    }

    function setPermissionless(bool on) external {
        require(msg.sender == address(this) || (!on && msg.sender == vault.governance()), "timelocked");
        permissionless = on;
        emit PermissionlessSet(on);
    }

    function _le(bytes calldata b, uint256 offset, uint256 len) internal pure returns (uint256 v) {
        for (uint256 i = len; i > 0; i--) {
            v = (v << 8) | uint8(b[offset + i - 1]);
        }
    }

    function _checkDA(bytes calldata da, BatchHeader calldata hdr, Vault.Withdrawal[] calldata ws) internal view {
        require(da.length >= DA_HEADER_LEN, "short DA header");
        require(bytes4(da[0:4]) == bytes4("NDDA"), "bad DA magic");
        require(uint8(da[4]) == DA_VERSION(), "bad DA version");
        require(_le(da, 5, 8) == batches + 1, "DA proof_seq mismatch");
        require(_le(da, 13, 4) == vault.processedInbox() && _le(da, 17, 4) == hdr.inboxIndex, "DA inbox range mismatch");
        require(_le(da, 25, 2) == ws.length, "DA outbox count mismatch");
        require(bytes32(da[27:59]) == bytes32(root), "DA rootPrev mismatch");
        require(bytes32(da[59:91]) == bytes32(hdr.rootOut), "DA rootNext mismatch");
        require(bytes6(da[91:97]) == bytes6(0), "DA reserved bytes");
        require(da.length >= DA_HEADER_LEN + 28 * ws.length, "short DA outbox");
        uint256 off = da.length - 28 * ws.length;
        for (uint256 i = 0; i < ws.length; i++) {
            require(
                address(bytes20(da[off:off + 20])) == ws[i].owner && _le(da, off + 20, 8) == ws[i].amount,
                "DA outbox differs"
            );
            off += 28;
        }
    }

    function _adoptExtension(address) internal virtual {}
    function _recordOperations(bytes calldata) internal virtual {}

    function _verifyBatch(
        bool quote,
        uint256[2] calldata a,
        uint256[2][2] calldata b,
        uint256[2] calldata c,
        BatchHeader calldata hdr,
        bytes calldata
    ) internal view virtual {
        uint256[8] memory pub_ = [root, regsHash, hdr.rootOut, hdr.regsOut, inbox, hdr.inboxOut, outbox, hdr.outboxOut];
        bool ok = quote ? quoteVerifier.verifyProof(a, b, c, pub_) : verifier.verifyProof(a, b, c, pub_);
        require(ok, "invalid proof");
    }

    function _settle(BatchHeader calldata hdr,Vault.Withdrawal[] calldata ws) internal {
        uint256 inboxIndex = hdr.inboxIndex;
        require(
            inboxIndex >= vault.processedInbox() && inboxIndex <= vault.inboxCount()
                && vault.inboxPoseidon(inboxIndex) == hdr.inboxOut,
            "inbox differs from the Vault's"
        );
        uint256 h = outbox;
        for (uint256 i = 0; i < ws.length; i++) {
            require(ws[i].amount > 0 && ws[i].amount < (1 << 63), "withdrawal amount");
            uint256[] memory xs = new uint256[](3);
            xs[0] = h;
            xs[1] = uint256(uint160(ws[i].owner));
            xs[2] = ws[i].amount;
            h = poseidon.hash(xs);
        }
        require(h == hdr.outboxOut, "withdrawals differ from the proven outbox");
        root = hdr.rootOut;
        regsHash = hdr.regsOut;
        inbox = hdr.inboxOut;
        outbox = hdr.outboxOut;
        batches += 1;
        vault.creditProven(ws, inboxIndex);
        emit BatchProven(batches, hdr.rootOut, inboxIndex, ws.length);
    }

    function submitBatchWithDA(
        bool quote,
        uint256[2] calldata a,
        uint256[2][2] calldata b,
        uint256[2] calldata c,
        BatchHeader calldata hdr,
        Vault.Withdrawal[] calldata ws,
        bytes calldata daPayload
    ) external onlyProver {
        require(!vault.frozen(), "vault frozen");
        _checkDA(daPayload, hdr, ws);
        _verifyBatch(quote, a, b, c, hdr, daPayload);
        _recordOperations(daPayload);
        _settle(hdr, ws);
        bytes32 h = sha256(daPayload);
        daHash[batches] = h;
        emit BatchDA(batches, h, daPayload.length);
    }
}
