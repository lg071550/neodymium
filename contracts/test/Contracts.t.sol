pragma solidity ^0.8.20;

import {TestUSDC} from "../src/TestUSDC.sol";
import {IERC20} from "../src/IERC20.sol";
import {Vault, Timelocked} from "../src/Vault.sol";
import {Rollup} from "../src/Rollup.sol";
import {SettlementVerifier} from "../src/SettlementVerifier.sol";
import {QuoteVerifier} from "../src/QuoteVerifier.sol";
import {PoseidonT5} from "../src/PoseidonT5.sol";

interface Vm {
    function readFile(string calldata) external view returns (string memory);
    function parseUint(string calldata) external pure returns (uint256);
    function warp(uint256) external;
    function prank(address) external;
    function expectRevert(bytes calldata) external;
    function chainId(uint256) external;
}

contract MockRollup {
    uint256 public root;
    uint256 public regsHash;
    uint256 public inbox;
    uint256 public outbox;
    uint256 public batches;
    address public immutable vault;
    uint256 public proverCount = 1;

    constructor(Vault v) {
        vault = address(v);
    }

    function setProverCount(uint256 n) external {
        proverCount = n;
    }

    function set(uint256 r) external {
        root = r;
    }

    function setRegisters(uint256 r, uint256 regs, uint256 inb, uint256 outb, uint256 n) external {
        (root, regsHash, inbox, outbox, batches) = (r, regs, inb, outb, n);
    }

    function adopt(address previous) external virtual {
        MockRollup p = MockRollup(previous);
        (root, regsHash, inbox, outbox, batches) = (p.root(), p.regsHash(), p.inbox(), p.outbox(), p.batches());
    }

    function credit(Vault v, uint256 processed) external {
        v.creditProven(new Vault.Withdrawal[](0), processed);
    }

    function creditWs(Vault v, Vault.Withdrawal[] calldata ws, uint256 processed) external {
        v.creditProven(ws, processed);
    }
}

contract SkewedRollup is MockRollup {
    uint256 immutable which;

    constructor(Vault v, uint256 which_) MockRollup(v) {
        which = which_;
    }

    function adopt(address previous) external override {
        MockRollup p = MockRollup(previous);
        uint256[5] memory r = [p.root(), p.regsHash(), p.inbox(), p.outbox(), p.batches()];
        r[which] += 1;
        (root, regsHash, inbox, outbox, batches) = (r[0], r[1], r[2], r[3], r[4]);
    }
}

contract FeeToken {
    mapping(address => uint256) public balanceOf;
    uint256 public feeBps = 100;

    function setFee(uint256 bps) external {
        feeBps = bps;
    }

    function mint(address to, uint256 amount) external {
        balanceOf[to] += amount;
    }

    function transfer(address to, uint256 amount) external returns (bool) {
        balanceOf[msg.sender] -= amount;
        balanceOf[to] += amount;
        return true;
    }

    function transferFrom(address from, address to, uint256 amount) external returns (bool) {
        balanceOf[from] -= amount;
        balanceOf[to] += amount - amount * feeBps / 10_000;
        return true;
    }
}

contract SmtHelper {
    uint256 constant LEVELS = 11;
    uint256[LEVELS + 1] public emptyHash;
    mapping(uint256 => mapping(uint256 => uint256)) public nodes;

    constructor() {
        uint256 e = 0;
        emptyHash[0] = e;
        for (uint256 h = 0; h < LEVELS; h++) {
            uint256[] memory ch = new uint256[](4);
            ch[0] = e;
            ch[1] = e;
            ch[2] = e;
            ch[3] = e;
            e = PoseidonT5.hash(ch);
            emptyHash[h + 1] = e;
        }
    }

    function getNode(uint256 level, uint256 pos) public view returns (uint256) {
        uint256 v = nodes[level][pos];
        return v == 0 ? emptyHash[level] : v;
    }

    function update(uint256 index, uint256 leaf) external returns (uint256) {
        uint256 cur = leaf;
        uint256 pos = index;
        nodes[0][pos] = cur;
        for (uint256 h = 0; h < LEVELS; h++) {
            uint256 parent = pos >> 2;
            uint256 base = parent << 2;
            uint256[] memory ch = new uint256[](4);
            for (uint256 c = 0; c < 4; c++) {
                ch[c] = (base + c == pos) ? cur : getNode(h, base + c);
            }
            cur = PoseidonT5.hash(ch);
            pos = parent;
            nodes[h + 1][pos] = cur;
        }
        return cur;
    }

    function proof(uint256 index) external view returns (uint256[3][LEVELS] memory path) {
        uint256 pos = index;
        for (uint256 h = 0; h < LEVELS; h++) {
            uint256 base = (pos >> 2) << 2;
            uint256 slot = pos & 3;
            uint256 k = 0;
            for (uint256 c = 0; c < 4; c++) {
                if (c != slot) path[h][k++] = getNode(h, base + c);
            }
            pos >>= 2;
        }
    }

    function root() external view returns (uint256) {
        return getNode(LEVELS, 0);
    }
}

contract ContractsTest {
    Vm constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));
    uint256 constant BN254_R = 21888242871839275222246405745257275088548364400416034343698204186575808495617;
    address constant OPERATOR = address(0x0FE4);
    uint256 constant FORCE_DELAY = 60;
    uint256 constant ADMIN_DELAY = 120;
    uint256 constant GAS_CAP = 15_000_000;
    uint256 constant MIN_DEP = 1e6;
    TestUSDC usdc;
    Vault vault;

    event log_named_uint(string key, uint256 val);

    function setUp() public {
        usdc = new TestUSDC();

        vault = new Vault(usdc, OPERATOR, address(this), FORCE_DELAY, ADMIN_DELAY, MIN_DEP);
        usdc.mint(address(this), 10_000e6);
        usdc.approve(address(vault), type(uint256).max);
    }

    function _wire(address r) internal {
        vault.setRollup(r);
        vault.finishSetup();
    }

    function _mockWired() internal returns (MockRollup mock) {
        mock = new MockRollup(vault);
        _wire(address(mock));
    }

    function _newRollup(uint256 genesisRoot, uint256 genesisRegs) internal returns (Rollup) {
        SettlementVerifier sv = new SettlementVerifier();
        QuoteVerifier qv = new QuoteVerifier();
        return new Rollup(sv, qv, vault, genesisRoot, genesisRegs, 0, 0, 0, sv.vkHash(), qv.vkHash());
    }

    function _fieldSigned(int256 x) internal pure returns (uint256) {
        return x >= 0 ? uint256(x) : BN254_R - uint256(-x);
    }

    function _accLeaf(int256 cash, address owner, uint256 openPos) internal pure returns (uint256) {
        uint256[] memory xs = new uint256[](3);
        xs[0] = _fieldSigned(cash);
        xs[1] = uint256(uint160(owner));
        xs[2] = openPos;
        return PoseidonT5.hash(xs);
    }

    function _posLeaf(int256 size) internal pure returns (uint256) {
        uint256[] memory xs = new uint256[](1);
        xs[0] = _fieldSigned(size);
        return PoseidonT5.hash(xs);
    }

    function _mktLeaf(uint256 qptl, uint256 mark) internal pure returns (uint256) {
        uint256[] memory xs = new uint256[](6);
        xs[0] = qptl;
        xs[1] = 50;
        xs[2] = mark;
        xs[3] = mark;
        xs[4] = 1000;
        xs[5] = 0;
        return PoseidonT5.hash(xs);
    }

    function _read(string memory path) internal view returns (uint256[16] memory v) {
        bytes memory b = bytes(vm.readFile(path));
        uint256 n = 0;
        uint256 start = 0;
        for (uint256 i = 0; i < b.length && n < 16; i++) {
            if (b[i] == 0x0a) {
                bytes memory part = new bytes(i - start);
                for (uint256 j = start; j < i; j++) part[j - start] = b[j];
                v[n++] = vm.parseUint(string(part));
                start = i + 1;
            }
        }
    }

    function _putLE(bytes memory b, uint256 off, uint256 v, uint256 len) internal pure {
        for (uint256 i = 0; i < len; i++) b[off + i] = bytes1(uint8(v >> (8 * i)));
    }

    function _da(uint256 seq, uint256 inboxFrom, uint256 inboxTo, uint256 nOutbox, uint256 prevRoot, uint256 nextRoot, uint256 body)
        internal
        pure
        returns (bytes memory da)
    {
        da = new bytes(97 + body);
        da[0] = "N";
        da[1] = "D";
        da[2] = "D";
        da[3] = "A";
        da[4] = 0x02;
        _putLE(da, 5, seq, 8);
        _putLE(da, 13, inboxFrom, 4);
        _putLE(da, 17, inboxTo, 4);
        _putLE(da, 25, nOutbox, 2);
        bytes32 p = bytes32(prevRoot);
        bytes32 n = bytes32(nextRoot);
        for (uint256 i = 0; i < 32; i++) {
            da[27 + i] = p[i];
            da[59 + i] = n[i];
        }
    }

    function _daFor(uint256 seq, uint256 prevRoot, uint256 nextRoot) internal pure returns (bytes memory) {
        return _da(seq, 0, 0, 0, prevRoot, nextRoot, 0);
    }

    function _daWs(uint256 seq, uint256 prevRoot, uint256 nextRoot, Vault.Withdrawal[] memory ws, uint256 body)
        internal
        pure
        returns (bytes memory da)
    {
        bytes memory head = _da(seq, 0, 0, ws.length, prevRoot, nextRoot, body);
        da = new bytes(head.length + 28 * ws.length);
        for (uint256 i = 0; i < head.length; i++) da[i] = head[i];
        uint256 off = head.length;
        for (uint256 i = 0; i < ws.length; i++) {
            bytes20 o = bytes20(ws[i].owner);
            for (uint256 j = 0; j < 20; j++) da[off + j] = o[j];
            _putLE(da, off + 20, ws[i].amount, 8);
            off += 28;
        }
    }

    function _submitVector(Rollup rollup, uint256[16] memory v, bool quote, bytes memory da) internal {
        rollup.submitBatchWithDA(
            quote,
            [v[0], v[1]],
            [[v[2], v[3]], [v[4], v[5]]],
            [v[6], v[7]],
            Rollup.BatchHeader(v[10], v[11], v[13], 0, v[15]),
            new Vault.Withdrawal[](0),
            da
        );
    }

    function _txGas(uint256 execGas, bytes memory data) internal pure returns (uint256) {
        return execGas + 21_000 + 16 * data.length;
    }

    function test_a_real_settlement_proof_is_accepted_once_and_chains_with_da() public {
        uint256[16] memory v = _read("test/vector.txt");
        SettlementVerifier verifier = new SettlementVerifier();
        uint256[2] memory a = [v[0], v[1]];
        uint256[2][2] memory b = [[v[2], v[3]], [v[4], v[5]]];
        uint256[2] memory c = [v[6], v[7]];
        require(verifier.verifyProof(a, b, c, [v[8], v[9], v[10], v[11], v[12], v[13], v[14], v[15]]), "the real proof verifies");
        require(!verifier.verifyProof(a, b, c, [v[8], v[9], v[10] + 1, v[11], v[12], v[13], v[14], v[15]]), "another root does not");

        Rollup rollup = _newRollup(v[8], v[9]);
        rollup.setProver(address(this), true);
        _wire(address(rollup));

        vm.expectRevert(bytes("invalid proof"));
        _submitVector(rollup, v, true, _daFor(1, v[8], v[10]));

        bytes memory da1 = _da(1, 0, 0, 0, v[8], v[10], 40);
        _submitVector(rollup, v, false, da1);
        require(rollup.root() == v[10] && rollup.batches() == 1, "advanced");
        require(rollup.daHash(1) == sha256(da1), "DA hash stored");

        vm.expectRevert(bytes("invalid proof"));
        _submitVector(rollup, v, false, _daFor(2, v[10], v[10]));

        uint256[16] memory q = _read("test/quote_vector.txt");
        require(q[8] == v[10] && q[9] == v[11], "the quote batch starts where the first ended");
        _submitVector(rollup, q, true, _daFor(2, q[8], q[10]));
        require(rollup.root() == q[10] && rollup.batches() == 2, "a quote batch advanced the chain");
    }

    function test_batches_must_carry_a_matching_da_payload() public {
        uint256[16] memory v = _read("test/vector.txt");
        Rollup rollup = _newRollup(v[8], v[9]);
        rollup.setProver(address(this), true);
        _wire(address(rollup));

        (bool ok,) = address(rollup).call(
            abi.encodeWithSignature(
                "submitBatch(bool,uint256[2],uint256[2][2],uint256[2],uint256,uint256,uint256,uint256,uint256,(address,uint256)[])",
                false,
                [v[0], v[1]],
                [[v[2], v[3]], [v[4], v[5]]],
                [v[6], v[7]],
                v[10],
                v[11],
                v[13],
                uint256(0),
                v[15],
                new Vault.Withdrawal[](0)
            )
        );
        require(!ok && rollup.batches() == 0, "the DA-less entry point is gone");

        bytes memory shortDa = new bytes(96);
        vm.expectRevert(bytes("short DA header"));
        _submitVector(rollup, v, false, shortDa);

        bytes memory bad = _daFor(1, v[8], v[10]);
        bad[0] = "X";
        vm.expectRevert(bytes("bad DA magic"));
        _submitVector(rollup, v, false, bad);

        bad = _daFor(1, v[8], v[10]);
        bad[4] = 0x01;
        vm.expectRevert(bytes("bad DA version"));
        _submitVector(rollup, v, false, bad);

        vm.expectRevert(bytes("DA proof_seq mismatch"));
        _submitVector(rollup, v, false, _daFor(2, v[8], v[10]));

        vm.expectRevert(bytes("DA inbox range mismatch"));
        _submitVector(rollup, v, false, _da(1, 0, 1, 0, v[8], v[10], 0));

        vm.expectRevert(bytes("DA inbox range mismatch"));
        _submitVector(rollup, v, false, _da(1, 1, 0, 0, v[8], v[10], 0));

        vm.expectRevert(bytes("DA outbox count mismatch"));
        _submitVector(rollup, v, false, _da(1, 0, 0, 1, v[8], v[10], 0));

        vm.expectRevert(bytes("DA rootPrev mismatch"));
        _submitVector(rollup, v, false, _daFor(1, v[8] + 1, v[10]));

        vm.expectRevert(bytes("DA rootNext mismatch"));
        _submitVector(rollup, v, false, _daFor(1, v[8], v[10] + 1));

        bytes memory good = _da(1, 0, 0, 0, v[8], v[10], 200);
        _submitVector(rollup, v, false, good);
        require(rollup.batches() == 1 && rollup.daHash(1) == sha256(good), "accepted with its payload");
    }

    function test_only_provers_submit_and_governance_revokes_at_once() public {
        uint256[16] memory v = _read("test/vector.txt");
        Rollup rollup = _newRollup(v[8], v[9]);
        vault.setRollup(address(rollup));
        vm.expectRevert(bytes("no prover"));
        vault.finishSetup();
        rollup.setProver(address(0xB0B5), true);
        rollup.setProver(address(0xB0B5), true);
        require(rollup.proverCount() == 1, "a prover counts once");
        vault.finishSetup();

        vm.expectRevert(bytes("not a prover"));
        _submitVector(rollup, v, false, _daFor(1, v[8], v[10]));

        vm.expectRevert(bytes("timelocked"));
        rollup.setProver(address(this), true);
        bytes memory call_ = abi.encodeCall(Rollup.setProver, (address(this), true));
        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("governance"));
        rollup.queue(call_);
        (, uint256 eta) = rollup.queue(call_);
        require(eta == block.timestamp + vault.ADMIN_DELAY(), "the Vault's delay");
        vm.expectRevert(bytes("timelock not expired"));
        rollup.execute(call_);
        vm.warp(eta);
        rollup.execute(call_);
        require(rollup.isProver(address(this)) && rollup.proverCount() == 2, "registered after the delay");
        _submitVector(rollup, v, false, _daFor(1, v[8], v[10]));
        require(rollup.batches() == 1, "a prover submits");

        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("governance"));
        rollup.revokeProver(address(this));
        rollup.revokeProver(address(this));
        require(!rollup.isProver(address(this)) && rollup.proverCount() == 1, "revoked at once");
        rollup.revokeProver(address(this));
        require(rollup.proverCount() == 1, "revoking a non-prover changes nothing");
        uint256[16] memory q = _read("test/quote_vector.txt");
        vm.expectRevert(bytes("not a prover"));
        _submitVector(rollup, q, true, _daFor(2, q[8], q[10]));
    }

    function test_permissionless_proving_only_through_the_timelock() public {
        uint256[16] memory v = _read("test/vector.txt");
        Rollup rollup = _newRollup(v[8], v[9]);
        vm.expectRevert(bytes("timelocked"));
        rollup.setPermissionless(true);
        rollup.setProver(address(0xB0B5), true);
        _wire(address(rollup));
        vm.expectRevert(bytes("timelocked"));
        rollup.setPermissionless(true);

        bytes memory call_ = abi.encodeCall(Rollup.setPermissionless, (true));
        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("governance"));
        rollup.queue(call_);
        vm.expectRevert(bytes("not a governance call"));
        rollup.queue(abi.encodeCall(Rollup.revokeProver, (address(this))));
        (bytes32 id, uint256 eta) = rollup.queue(call_);
        require(rollup.queuedEta(id) == eta, "queued");
        vm.warp(eta - 1);
        vm.expectRevert(bytes("timelock not expired"));
        rollup.execute(call_);
        vm.prank(address(0xCAFE));
        vm.expectRevert(bytes("not a prover"));
        _submitVector(rollup, v, false, _daFor(1, v[8], v[10]));

        vm.warp(eta);
        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("governance"));
        rollup.execute(call_);
        rollup.execute(call_);
        require(rollup.permissionless(), "on after the delay");
        vm.prank(address(0xCAFE));
        _submitVector(rollup, v, false, _daFor(1, v[8], v[10]));
        require(rollup.batches() == 1, "anyone proves once permissionless");

        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("timelocked"));
        rollup.setPermissionless(false);
        rollup.setPermissionless(false);
        require(!rollup.permissionless(), "closed at once");
        vm.expectRevert(bytes("timelocked"));
        rollup.setPermissionless(true);
        uint256[16] memory q = _read("test/quote_vector.txt");
        vm.prank(address(0xCAFE));
        vm.expectRevert(bytes("not a prover"));
        _submitVector(rollup, q, true, _daFor(2, q[8], q[10]));
    }

    function test_verifier_keys_are_pinned_at_deployment() public {
        SettlementVerifier sv = new SettlementVerifier();
        QuoteVerifier qv = new QuoteVerifier();
        bytes32 svh = sv.vkHash();
        bytes32 qvh = qv.vkHash();
        require(svh != bytes32(0) && qvh != bytes32(0) && svh != qvh, "distinct key hashes");

        vm.expectRevert(bytes("verifier vk hash mismatch"));
        new Rollup(sv, qv, vault, 0, 0, 0, 0, 0, bytes32(uint256(svh) ^ 1), qvh);
        vm.expectRevert(bytes("quote verifier vk hash mismatch"));
        new Rollup(sv, qv, vault, 0, 0, 0, 0, 0, svh, svh);
        vm.expectRevert(bytes("verifier vk hash mismatch"));
        new Rollup(sv, qv, vault, 0, 0, 0, 0, 0, qvh, svh);

        Rollup r = new Rollup(sv, qv, vault, 0, 0, 0, 0, 0, svh, qvh);
        require(r.verifierVkHash() == svh && r.quoteVerifierVkHash() == qvh, "pinned");
        require(r.insecureSetup() && sv.insecureSetup() && qv.insecureSetup(), "the local keys say so on chain");
        require(
            r.verifierCodehash() == address(sv).codehash && r.quoteVerifierCodehash() == address(qv).codehash
                && r.verifierCodehash() != bytes32(0) && r.verifierCodehash() != r.quoteVerifierCodehash(),
            "code hashes recorded for comparison with a reproducible build"
        );
    }

    function test_c1_blocks_rollup_withdrawal_aliasing_and_da_header_mismatch() public {
        uint256[16] memory v = _read("test/vector.txt");
        Rollup rollup = _newRollup(v[8], v[9]);
        rollup.setProver(address(this), true);
        _wire(address(rollup));

        Vault.Withdrawal[] memory wsBad = new Vault.Withdrawal[](1);
        wsBad[0] = Vault.Withdrawal(address(this), 1 + BN254_R);
        bytes memory da = _daWs(1, v[8], v[10], wsBad, 0);
        vm.expectRevert(bytes("DA outbox differs"));
        _submitWs(rollup, v, wsBad, da);

        wsBad[0] = Vault.Withdrawal(address(this), 0);
        da = _daWs(1, v[8], v[10], wsBad, 0);
        vm.expectRevert(bytes("withdrawal amount"));
        _submitWs(rollup, v, wsBad, da);

        vm.expectRevert(bytes("DA rootNext mismatch"));
        _submitVector(rollup, v, false, _daFor(1, v[8], v[10] + 1));
    }

    function _submitWs(Rollup rollup, uint256[16] memory v, Vault.Withdrawal[] memory ws, bytes memory da) internal {
        rollup.submitBatchWithDA(
            false, [v[0], v[1]], [[v[2], v[3]], [v[4], v[5]]], [v[6], v[7]], Rollup.BatchHeader(v[10], v[11], v[13], 0, v[15]), ws, da
        );
    }

    function test_da_outbox_entries_must_equal_the_withdrawals_and_reserved_bytes_be_zero() public {
        uint256[16] memory v = _read("test/vector.txt");
        Rollup rollup = _newRollup(v[8], v[9]);
        rollup.setProver(address(this), true);
        _wire(address(rollup));
        address alice = address(0xA11CE);

        Vault.Withdrawal[] memory ws = new Vault.Withdrawal[](2);
        ws[0] = Vault.Withdrawal(alice, 5e6);
        ws[1] = Vault.Withdrawal(address(0xB0B), 7e6);
        Vault.Withdrawal[] memory other = new Vault.Withdrawal[](2);
        other[0] = Vault.Withdrawal(alice, 5e6);
        other[1] = Vault.Withdrawal(address(0xB0B), 7e6 + 1);
        vm.expectRevert(bytes("DA outbox differs"));
        _submitWs(rollup, v, ws, _daWs(1, v[8], v[10], other, 50));
        other[1] = Vault.Withdrawal(address(0xBAD), 7e6);
        vm.expectRevert(bytes("DA outbox differs"));
        _submitWs(rollup, v, ws, _daWs(1, v[8], v[10], other, 50));

        bytes memory shortDa = _da(1, 0, 0, 2, v[8], v[10], 20);
        vm.expectRevert(bytes("short DA outbox"));
        _submitWs(rollup, v, ws, shortDa);

        bytes memory reserved = _daWs(1, v[8], v[10], ws, 50);
        reserved[93] = 0x01;
        vm.expectRevert(bytes("DA reserved bytes"));
        _submitWs(rollup, v, ws, reserved);

        vm.expectRevert(bytes("withdrawals differ from the proven outbox"));
        _submitWs(rollup, v, ws, _daWs(1, v[8], v[10], ws, 50));
    }

    function test_a_rollup_starts_from_given_registers_and_belongs_to_one_vault() public {
        uint256[16] memory v = _read("test/vector.txt");
        SettlementVerifier sv = new SettlementVerifier();
        QuoteVerifier qv = new QuoteVerifier();
        Rollup next = new Rollup(sv, qv, vault, v[8], v[9], 0, 0, 5, sv.vkHash(), qv.vkHash());
        require(next.batches() == 5 && next.root() == v[8] && next.regsHash() == v[9], "continues an old Rollup's registers");
        Rollup odd = new Rollup(sv, qv, vault, v[8], v[9], 3, 4, 0, sv.vkHash(), qv.vkHash());
        require(odd.inbox() == 3 && odd.outbox() == 4, "inbox and outbox registers");

        Vault otherVault = new Vault(usdc, OPERATOR, address(this), FORCE_DELAY, ADMIN_DELAY, MIN_DEP);
        Rollup foreign = new Rollup(sv, qv, otherVault, v[8], v[9], 0, 0, 0, sv.vkHash(), qv.vkHash());
        vm.expectRevert(bytes("rollup of another vault"));
        vault.setRollup(address(foreign));
        MockRollup foreignMock = new MockRollup(otherVault);
        vm.expectRevert(bytes("rollup of another vault"));
        vault.setRollup(address(foreignMock));

        next.setProver(address(this), true);
        _wire(address(next));
        vm.expectRevert(bytes("DA proof_seq mismatch"));
        _submitVector(next, v, false, _daFor(1, v[8], v[10]));
        _submitVector(next, v, false, _daFor(6, v[8], v[10]));
        require(next.batches() == 6 && next.daHash(6) == sha256(_daFor(6, v[8], v[10])), "batch 6 follows batch 5");
    }

    function test_h1_blocks_post_freeze_batches_and_credit() public {
        uint256[16] memory v = _read("test/vector.txt");
        Rollup rollup = _newRollup(v[8], v[9]);
        rollup.setProver(address(this), true);
        _wire(address(rollup));

        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();
        require(vault.frozenRoot() == v[8], "the proven root is captured at freeze");

        vm.expectRevert(bytes("vault frozen"));
        _submitVector(rollup, v, false, _daFor(1, v[8], v[10]));

        vm.prank(address(rollup));
        vm.expectRevert(bytes("frozen"));
        vault.creditProven(new Vault.Withdrawal[](0), 0);
    }

    function test_inbox_chains_match_the_engine_and_the_circuit() public {
        _mockWired();
        bytes32 key = bytes32(uint256(7));
        vault.deposit(100e6, 0, key);
        vault.forcedWithdraw(0, 50e6);
        vm.prank(address(0xB0B));
        vault.forcedVaultRedeem(0, 1, 25e6);
        require(vault.inboxCount() == 3, "three messages");
        bytes32 h1 = sha256(abi.encodePacked(bytes32(0), uint8(1), address(this), uint8(0), key, uint256(100e6), uint32(0)));
        require(vault.inboxHash(1) == h1, "sha256 chain (engine)");
        uint256[] memory xs = new uint256[](8);
        xs[0] = 0;
        xs[1] = 1;
        xs[2] = uint256(uint160(address(this)));
        xs[3] = 0;
        xs[4] = 100e6;
        xs[5] = 0;
        xs[6] = 0;
        xs[7] = 7;
        require(vault.inboxPoseidon(1) == PoseidonT5.hash(xs), "Poseidon chain (circuit), with the session key");
        require(vault.cumulativeDeposits(1) == 100e6 && vault.pendingReclaims() == 100e6, "deposit tracked");
    }

    function test_register_key_is_a_deposit_of_nothing_bound_to_its_key() public {
        _mockWired();
        bytes32 key = bytes32((uint256(5) << 128) | 9);
        vault.deposit(MIN_DEP, 2, bytes32(0));
        uint256 before = usdc.balanceOf(address(this));
        vault.registerKey(2, key);
        require(usdc.balanceOf(address(this)) == before && vault.pendingReclaims() == MIN_DEP, "moves no money");
        uint256[] memory xs = new uint256[](8);
        xs[0] = vault.inboxPoseidon(1);
        xs[1] = 1;
        xs[2] = uint256(uint160(address(this)));
        xs[3] = 2;
        xs[6] = 5;
        xs[7] = 9;
        require(vault.inboxPoseidon(2) == PoseidonT5.hash(xs), "the key is in the Poseidon chain");
    }

    function test_k4_register_key_never_creates_an_account() public {
        _mockWired();
        bytes32 key = bytes32(uint256(77));

        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("deposit into this sub-account first"));
        vault.registerKey(0, key);
        vault.deposit(MIN_DEP, 3, bytes32(0));
        require(vault.depositedSubs(address(this)) == 1 << 3, "sub-account 3 is funded");
        vm.expectRevert(bytes("deposit into this sub-account first"));
        vault.registerKey(0, key);
        vm.expectRevert(bytes("deposit into this sub-account first"));
        vault.registerKey(4, key);
        uint256 i = vault.registerKey(3, key);
        (uint8 kind,, uint8 sub, bytes32 k, uint256 amount,,,) = vault.messages(i);
        require(i == 2 && kind == 1 && sub == 3 && k == key && amount == 0, "a key for the funded sub-account");
        vault.deposit(MIN_DEP, 255, bytes32(0));
        require(vault.depositedSubs(address(this)) == (1 << 3) | (1 << 255), "every sub-account has its bit");
    }

    function test_only_the_rollup_credits_withdrawals() public {
        vm.expectRevert(bytes("rollup"));
        vault.creditProven(new Vault.Withdrawal[](0), 0);
    }

    function test_setup_window_wires_once_and_blocks_user_messages() public {
        require(vault.setupOpen() && vault.deployer() == address(this), "open at deployment");
        vm.expectRevert(bytes("setup not finished"));
        vault.deposit(1e6, 0, bytes32(0));
        vm.expectRevert(bytes("setup not finished"));
        vault.forcedWithdraw(0, 1);
        vault.admin(16, 2000);
        require(vault.inboxCount() == 1, "deploy-time admin message");
        vm.warp(block.timestamp + FORCE_DELAY + 1);
        vm.expectRevert(bytes("setup open"));
        vault.freeze();

        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("timelocked"));
        vault.setRollup(address(0xBEEF));
        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("deployer"));
        vault.finishSetup();
        vm.expectRevert(bytes("no rollup"));
        vault.finishSetup();

        MockRollup first = new MockRollup(vault);
        first.setProverCount(0);
        vault.setRollup(address(first));
        vm.expectRevert(bytes("no prover"));
        vault.finishSetup();
        MockRollup mock = new MockRollup(vault);
        vault.setRollup(address(mock));
        vault.finishSetup();
        require(!vault.setupOpen() && vault.rollup() == address(mock), "closed for good");
        vm.expectRevert(bytes("setup finished"));
        vault.finishSetup();
        vm.expectRevert(bytes("timelocked"));
        vault.setRollup(address(0xBEEF));
        vm.expectRevert(bytes("timelocked"));
        vault.admin(16, 2000);
        vault.deposit(1e6, 0, bytes32(0));
        require(vault.inboxCount() == 2, "deposits open after setup");
    }

    function test_only_governance_changes_parameters_through_the_timelock() public {
        vault.admin(1, 150);
        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("timelocked"));
        vault.admin(1, 0);
        vm.expectRevert(bytes("dev mode is refused"));
        vault.admin(7, 1);
        vm.expectRevert(bytes("value"));
        vault.admin(1, uint256(type(uint64).max) + 1);
        _mockWired();

        vm.expectRevert(bytes("timelocked"));
        vault.admin(16, 2000);
        bytes memory brake = abi.encodeCall(Vault.admin, (16, 2000));
        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("governance"));
        vault.queue(brake);
        vm.expectRevert(bytes("dev mode is refused"));
        vault.queue(abi.encodeCall(Vault.admin, (7, 1)));
        vm.expectRevert(bytes("value"));
        vault.queue(abi.encodeCall(Vault.admin, (1, uint256(type(uint64).max) + 1)));
        vm.expectRevert(bytes("not a governance call"));
        vault.queue(abi.encodeCall(Vault.forcedWithdraw, (0, 1)));
        vm.expectRevert(bytes("not a governance call"));
        vault.queue(abi.encodeCall(Vault.finishSetup, ()));

        (bytes32 id, uint256 eta) = vault.queue(brake);
        require(eta == block.timestamp + ADMIN_DELAY && vault.queuedEta(id) == eta, "queued for ADMIN_DELAY");
        vm.expectRevert(bytes("already queued"));
        vault.queue(brake);
        vm.warp(eta - 1);
        vm.expectRevert(bytes("timelock not expired"));
        vault.execute(brake);
        vm.warp(eta);
        vault.execute(brake);
        (uint8 kind,,,, uint256 amount, uint32 arg,,) = vault.messages(2);
        require(vault.inboxCount() == 2 && kind == 5 && arg == 16 && amount == 2000, "the admin message lands after the delay");
        vm.expectRevert(bytes("not queued"));
        vault.execute(brake);

        bytes memory lev = abi.encodeCall(Vault.admin, (15, 10));
        (bytes32 levId,) = vault.queue(lev);
        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("governance"));
        vault.cancel(levId);
        vault.cancel(levId);
        vm.warp(block.timestamp + ADMIN_DELAY);
        vm.expectRevert(bytes("not queued"));
        vault.execute(lev);

        (bytes32 id2, uint256 eta2) = vault.queue(lev);
        require(id2 == vault.callId(lev), "ids are callId(data)");
        vm.warp(eta2 + vault.GRACE_PERIOD());
        vm.expectRevert(bytes("already queued"));
        vault.queue(lev);
        vm.warp(eta2 + vault.GRACE_PERIOD() + 1);
        vm.expectRevert(bytes("stale"));
        vault.execute(lev);

        (, uint256 eta3) = vault.queue(lev);
        require(eta3 == block.timestamp + ADMIN_DELAY, "a fresh delay");
        vm.warp(eta3);
        vault.execute(lev);
        require(vault.inboxCount() == 3, "executed after re-queueing");
    }

    function test_admin_delay_exceeds_force_delay_so_users_exit_first() public {
        require(vault.ADMIN_DELAY() > vault.FORCE_DELAY(), "enforced at construction");
        vm.expectRevert(bytes("admin delay"));
        new Vault(usdc, OPERATOR, address(this), 60, 60, 0);
        vm.expectRevert(bytes("admin delay"));
        new Vault(usdc, OPERATOR, address(this), 60, 59, 0);
        vm.expectRevert(bytes("admin delay"));
        new Vault(usdc, OPERATOR, address(this), 60, 61 days, 0);
        vm.expectRevert(bytes("force delay"));
        new Vault(usdc, OPERATOR, address(this), 31 days, 40 days, 0);
        vm.expectRevert(bytes("zero governance"));
        new Vault(usdc, OPERATOR, address(0), 60, 120, 0);

        vm.chainId(1);
        vm.expectRevert(bytes("force delay"));
        new Vault(usdc, OPERATOR, address(this), 300, 600, 1e6);
        vm.expectRevert(bytes("admin delay"));
        new Vault(usdc, OPERATOR, address(this), 1 days, 1 days + 1 hours, 1e6);
        vm.expectRevert(bytes("admin delay"));
        new Vault(usdc, OPERATOR, address(this), 3 days, 7 days - 1, 1e6);
        vm.expectRevert(bytes("min deposit"));
        new Vault(usdc, OPERATOR, address(this), 3 days, 7 days, 0);
        Vault prod = new Vault(usdc, OPERATOR, address(this), 3 days, 7 days, 1e6);
        require(prod.FORCE_DELAY() == 3 days && prod.ADMIN_DELAY() == 7 days, "production delays");
        vm.chainId(31337);

        _mockWired();
        bytes memory harmful = abi.encodeCall(Vault.admin, (15, 1));
        (, uint256 eta) = vault.queue(harmful);
        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + FORCE_DELAY + 1);
        require(block.timestamp < eta, "before the change lands");
        vault.freeze();
        vm.warp(eta);
        vm.expectRevert(bytes("frozen"));
        vault.execute(harmful);
    }

    function test_governance_handover_and_rollup_upgrade_are_timelocked() public {
        MockRollup mock = _mockWired();
        address multisig = address(0x5AFE);
        bytes memory hand = abi.encodeCall(Vault.setGovernance, (multisig));

        bytes memory oldCall = abi.encodeCall(Vault.admin, (15, 10));
        vault.queue(oldCall);
        Rollup r = _newRollup(0, 0);
        bytes memory rollupCall = abi.encodeCall(Rollup.setProver, (address(1), true));
        bytes32 rollupIdBefore = r.callId(rollupCall);
        (, uint256 eta) = vault.queue(hand);
        vm.warp(eta);
        vault.execute(hand);
        require(vault.governance() == address(this) && vault.pendingGovernance() == multisig, "two steps: proposed");
        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("not pending governance"));
        vault.acceptGovernance();
        vm.prank(multisig);
        vault.acceptGovernance();
        require(
            vault.governance() == multisig && vault.pendingGovernance() == address(0) && vault.governanceEpoch() == 1,
            "accepted; a new epoch"
        );
        vm.expectRevert(bytes("governance"));
        vault.queue(abi.encodeCall(Vault.setOperator, (address(0x0FE5))));
        vm.prank(multisig);
        vm.expectRevert(bytes("not queued"));
        vault.execute(oldCall);
        require(r.callId(rollupCall) != rollupIdBefore, "the Rollup's ids follow the Vault's epoch");

        MockRollup next = new MockRollup(vault);
        bytes memory up = abi.encodeCall(Vault.setRollup, (address(next)));
        vm.prank(multisig);
        (, eta) = vault.queue(up);
        vm.warp(eta);
        vm.prank(multisig);
        vault.execute(up);
        require(vault.rollup() == address(next), "upgraded after the delay");

        next.set(42);
        bytes memory back = abi.encodeCall(Vault.setRollup, (address(mock)));
        vm.prank(multisig);
        (, eta) = vault.queue(back);
        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + FORCE_DELAY + 1);
        vault.freeze();
        require(vault.frozenRoot() == 42, "captured");
        vm.warp(eta);
        vm.prank(multisig);
        vm.expectRevert(bytes("frozen"));
        vault.execute(back);
    }

    function test_k2_a_rollup_upgrade_carries_every_register_and_proving_continues() public {
        uint256[16] memory v = _read("test/vector.txt");
        Rollup old = _newRollup(v[8], v[9]);
        old.setProver(address(this), true);
        _wire(address(old));
        _submitVector(old, v, false, _daFor(1, v[8], v[10]));
        require(old.batches() == 1 && old.root() == v[10], "the old Rollup has proven");

        SettlementVerifier sv = new SettlementVerifier();
        QuoteVerifier qv = new QuoteVerifier();
        Rollup next = new Rollup(sv, qv, vault, 7, 8, 9, 10, 11, sv.vkHash(), qv.vkHash());
        bytes memory prover = abi.encodeCall(Rollup.setProver, (address(this), true));
        next.queue(prover);
        bytes memory up = abi.encodeCall(Vault.setRollup, (address(next)));
        (, uint256 eta) = vault.queue(up);
        vm.expectRevert(bytes("vault"));
        next.adopt(address(old));
        vm.expectRevert(bytes("timelocked"));
        vault.setRollup(address(next));
        vm.warp(eta);
        next.execute(prover);
        vault.execute(up);

        require(vault.rollup() == address(next), "switched after the delay");
        require(
            next.root() == old.root() && next.regsHash() == old.regsHash() && next.inbox() == old.inbox()
                && next.outbox() == old.outbox() && next.batches() == old.batches(),
            "every register carried over"
        );
        require(next.root() == v[10] && next.regsHash() == v[11] && next.batches() == 1, "at batch 1");

        uint256[16] memory q = _read("test/quote_vector.txt");
        vm.expectRevert(bytes("rollup"));
        _submitVector(old, q, true, _daFor(2, q[8], q[10]));
        vm.expectRevert(bytes("DA proof_seq mismatch"));
        _submitVector(next, q, true, _daFor(1, q[8], q[10]));
        _submitVector(next, q, true, _daFor(2, q[8], q[10]));
        require(next.batches() == 2 && next.root() == q[10] && old.batches() == 1, "batch 2 follows batch 1");
    }

    function test_k2_an_upgrade_whose_registers_differ_is_refused() public {
        MockRollup first = new MockRollup(vault);
        first.setRegisters(11, 12, 13, 14, 15);
        _wire(address(first));

        SkewedRollup[5] memory bad;
        bytes[5] memory calls;
        for (uint256 i = 0; i < 5; i++) {
            bad[i] = new SkewedRollup(vault, i);
            calls[i] = abi.encodeCall(Vault.setRollup, (address(bad[i])));
            vault.queue(calls[i]);
        }
        MockRollup good = new MockRollup(vault);
        bytes memory up = abi.encodeCall(Vault.setRollup, (address(good)));
        (, uint256 eta) = vault.queue(up);
        vm.warp(eta);
        for (uint256 i = 0; i < 5; i++) {
            vm.expectRevert(bytes("registers differ"));
            vault.execute(calls[i]);
        }
        require(vault.rollup() == address(first), "still the first Rollup");
        vault.execute(up);
        require(
            vault.rollup() == address(good) && good.root() == 11 && good.regsHash() == 12 && good.inbox() == 13
                && good.outbox() == 14 && good.batches() == 15,
            "the adopting Rollup is accepted"
        );
    }

    function test_k2_a_replacement_adopts_even_during_setup() public {
        MockRollup first = new MockRollup(vault);
        first.setRegisters(1, 2, 3, 4, 5);
        vault.setRollup(address(first));
        SkewedRollup bad = new SkewedRollup(vault, 4);
        vm.expectRevert(bytes("registers differ"));
        vault.setRollup(address(bad));
        MockRollup second = new MockRollup(vault);
        vault.setRollup(address(second));
        require(second.batches() == 5 && second.root() == 1, "adopted");
        vault.setRollup(address(second));
        require(vault.rollup() == address(second), "setting the same Rollup again changes nothing");
    }

    function test_k3_a_whole_exit_is_one_batch_with_one_deadline() public {
        MockRollup mock = _mockWired();
        vault.deposit(100e6, 0, bytes32(0));
        Vault.Forced[] memory exit_ = new Vault.Forced[](5);
        exit_[0] = Vault.Forced(3, 0, 7, 9);
        exit_[1] = Vault.Forced(4, 0, 0, 1);
        exit_[2] = Vault.Forced(4, 0, 5, 31);
        exit_[3] = Vault.Forced(2, 0, 2 ** 63 - 1, 3);
        exit_[4] = Vault.Forced(6, 1, 25e6, 2);
        uint256 t0 = block.timestamp;
        require(vault.forcedBatch(exit_) == 6, "returns the last index");
        require(vault.inboxCount() == 6 && vault.pendingMessage(address(this)) == 6, "five messages, one pending call");

        bytes32 h = vault.inboxHash(1);
        h = sha256(abi.encodePacked(h, uint8(3), address(this), uint8(0), bytes32(0), uint256(0), uint32(0)));
        h = sha256(abi.encodePacked(h, uint8(4), address(this), uint8(0), bytes32(0), uint256(0), uint32(1)));
        h = sha256(abi.encodePacked(h, uint8(4), address(this), uint8(0), bytes32(0), uint256(0), uint32(31)));
        h = sha256(abi.encodePacked(h, uint8(2), address(this), uint8(0), bytes32(0), uint256(2 ** 63 - 1), uint32(0)));
        h = sha256(abi.encodePacked(h, uint8(6), address(this), uint8(1), bytes32(0), uint256(25e6), uint32(2)));
        require(vault.inboxHash(6) == h, "normalised messages in order");
        for (uint256 i = 2; i <= 6; i++) {
            (,,,,,, uint64 time,) = vault.messages(i);
            require(time == t0, "one deadline");
        }

        vm.expectRevert(bytes("a message of yours is pending"));
        vault.forcedWithdraw(0, 1);
        vm.expectRevert(bytes("a message of yours is pending"));
        vault.forcedBatch(exit_);
        mock.credit(vault, 5);
        vm.expectRevert(bytes("a message of yours is pending"));
        vault.forcedWithdraw(0, 1);
        mock.credit(vault, 6);

        require(vault.forcedWithdraw(0, 2 ** 63 - 1) == 7, "second round once the batch is processed");

        address bob = address(0xB0B);
        Vault.Forced[] memory two = new Vault.Forced[](2);
        two[0] = Vault.Forced(3, 0, 0, 0);
        two[1] = Vault.Forced(2, 0, 1, 0);
        vm.prank(bob);
        vault.forcedBatch(two);
        vm.warp(block.timestamp + FORCE_DELAY);
        mock.credit(vault, 8);
        vm.warp(block.timestamp + 1);
        vault.freeze();
        require(vault.frozen(), "message 9 was overdue");
    }

    function test_k3_forced_batches_are_bounded_and_checked() public {
        _mockWired();
        vm.expectRevert(bytes("batch size"));
        vault.forcedBatch(new Vault.Forced[](0));
        Vault.Forced[] memory big = new Vault.Forced[](vault.MAX_FORCED_BATCH() + 1);
        for (uint256 i = 0; i < big.length; i++) big[i] = Vault.Forced(4, uint8(i / 32), 0, uint32(i % 32));
        vm.expectRevert(bytes("batch size"));
        vault.forcedBatch(big);

        Vault.Forced[] memory one = new Vault.Forced[](1);
        one[0] = Vault.Forced(1, 0, 5e6, 0);
        vm.expectRevert(bytes("not a forced message"));
        vault.forcedBatch(one);
        one[0] = Vault.Forced(5, 0, 1, 15);
        vm.expectRevert(bytes("not a forced message"));
        vault.forcedBatch(one);
        one[0] = Vault.Forced(2, 0, 0, 0);
        vm.expectRevert(bytes("amount"));
        vault.forcedBatch(one);
        one[0] = Vault.Forced(2, 0, 2 ** 63, 0);
        vm.expectRevert(bytes("amount"));
        vault.forcedBatch(one);
        one[0] = Vault.Forced(6, 0, 0, 1);
        vm.expectRevert(bytes("shares"));
        vault.forcedBatch(one);
        require(vault.inboxCount() == 0 && vault.pendingMessage(address(this)) == 0, "nothing was sent");

        Vault.Forced[] memory full = new Vault.Forced[](vault.MAX_FORCED_BATCH());
        full[0] = Vault.Forced(3, 0, 0, 0);
        for (uint256 m = 0; m < 32; m++) full[1 + m] = Vault.Forced(4, 0, 0, uint32(m));
        full[33] = Vault.Forced(2, 0, 2 ** 63 - 1, 0);
        bytes memory data = abi.encodeCall(Vault.forcedBatch, (full));
        uint256 g0 = gasleft();
        vault.forcedBatch{gas: GAS_CAP}(full);
        uint256 t = _txGas(g0 - gasleft(), data);
        emit log_named_uint("forcedBatch (34 messages) tx gas", t);
        require(t < GAS_CAP && vault.inboxCount() == 34, "a full batch stays under the gas cap");
    }

    function test_k6_finishing_setup_drops_an_unaccepted_governance() public {
        address proposed = address(0x5AFE);
        vault.setGovernance(proposed);
        require(vault.pendingGovernance() == proposed, "proposed during setup");
        _mockWired();
        require(vault.pendingGovernance() == address(0), "dropped when setup ends");
        vm.prank(proposed);
        vm.expectRevert(bytes("not pending governance"));
        vault.acceptGovernance();
        require(vault.governance() == address(this) && vault.governanceEpoch() == 0, "governance unchanged");
    }

    function test_k7_a_deposit_must_deliver_its_amount() public {
        FeeToken t = new FeeToken();
        Vault fv = new Vault(IERC20(address(t)), OPERATOR, address(this), FORCE_DELAY, ADMIN_DELAY, MIN_DEP);
        MockRollup m = new MockRollup(fv);
        fv.setRollup(address(m));
        fv.finishSetup();
        t.mint(address(this), 100e6);
        vm.expectRevert(bytes("received differs from the amount"));
        fv.deposit(10e6, 0, bytes32(0));
        require(fv.inboxCount() == 0 && t.balanceOf(address(fv)) == 0, "nothing credited");
        t.setFee(0);
        fv.deposit(10e6, 0, bytes32(0));
        require(fv.cumulativeDeposits(1) == 10e6 && t.balanceOf(address(fv)) == 10e6, "credited what arrived");
    }

    function test_a_withdrawal_to_address_zero_is_never_credited() public {
        MockRollup mock = _mockWired();
        vault.deposit(10e6, 0, bytes32(0));
        address alice = address(0xA11CE);
        Vault.Withdrawal[] memory ws = new Vault.Withdrawal[](2);
        ws[0] = Vault.Withdrawal(address(0), 5e6);
        ws[1] = Vault.Withdrawal(alice, 1e6);
        mock.creditWs(vault, ws, 1);
        require(vault.claimable(address(0)) == 0, "address(0) gets nothing");
        require(vault.outstanding() == 1e6 && vault.claimable(alice) == 1e6, "only the owned entry is reserved");

        SmtHelper smt = new SmtHelper();
        smt.update((1 << 19) | 9, _accLeaf(5e6, address(0), 0));
        mock.set(smt.root());
        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();
        uint256[3][11] memory p9 = smt.proof((1 << 19) | 9);
        vm.expectRevert(bytes("not in the last proven state"));
        vault.registerDesertClaim(9, 5e6, 0, p9, new Vault.PositionProof[](0));
    }

    function test_min_deposit_and_one_pending_free_message_per_owner() public {
        vm.expectRevert(bytes("min deposit"));
        new Vault(usdc, OPERATOR, address(this), FORCE_DELAY, ADMIN_DELAY, 2 ** 63);
        MockRollup mock = _mockWired();
        require(vault.MIN_DEPOSIT() == MIN_DEP, "set at construction");
        vm.expectRevert(bytes("below the minimum deposit"));
        vault.deposit(MIN_DEP - 1, 0, bytes32(0));
        vault.deposit(MIN_DEP, 0, bytes32(0));
        vault.forcedWithdraw(0, 1);
        vm.expectRevert(bytes("a message of yours is pending"));
        vault.forcedCancelAll(0);
        vm.expectRevert(bytes("a message of yours is pending"));
        vault.forcedClose(0, 1);
        vm.expectRevert(bytes("a message of yours is pending"));
        vault.forcedVaultRedeem(0, 1, 1);
        vm.expectRevert(bytes("a message of yours is pending"));
        vault.registerKey(1, bytes32(uint256(3)));
        vault.deposit(MIN_DEP, 1, bytes32(0));
        vm.prank(address(0xB0B));
        vault.forcedCancelAll(0);
        require(vault.pendingMessage(address(this)) == 2 && vault.inboxCount() == 4, "paid deposits and other owners pass");

        mock.credit(vault, 2);
        vault.registerKey(1, bytes32(uint256(3)));
        vm.expectRevert(bytes("a message of yours is pending"));
        vault.forcedWithdraw(0, 1);
        mock.credit(vault, 5);
        vault.forcedWithdraw(0, 1);
        require(vault.inboxCount() == 6 && vault.pendingMessage(address(this)) == 6, "one at a time once processed");
    }

    address constant ALICE = address(0xA1);
    address constant LATE_BOB = address(0xB2);
    address constant POOL_OWNER = address(0x9001);
    address constant INS_OWNER = address(0x1E5);
    uint256 constant INS = 32766;
    uint256 constant LIQ = 32765;
    uint256 constant POOL = 0;
    uint256 constant CRYPTO = 32763;

    function _register(SmtHelper smt, address owner, uint256 account, int256 cash) internal {
        uint256[3][11] memory path = smt.proof((1 << 19) | account);
        Vault.PositionProof[] memory none = new Vault.PositionProof[](0);
        vm.prank(owner);
        vault.registerDesertClaim(account, cash, 0, path, none);
    }

    function _claim(address owner, uint256 account) internal returns (uint256) {
        vm.prank(owner);
        return vault.claimDesert(account);
    }

    function test_protocol_accounts_are_last_loss_and_paid_in_a_fixed_order() public {
        require(
            vault.INSURANCE_ACCOUNT() == INS && vault.NLPV_LIQUIDATOR_ACCOUNT() == LIQ && vault.POOL_ACCOUNT() == POOL
                && vault.NLPV_CRYPTO_ACCOUNT() == CRYPTO && vault.NLPV_TRADFI_ACCOUNT() == 32764
                && vault.FUNDING_POT_ACCOUNT() == 32767,
            "nd_types ids"
        );
        require(vault.isProtocolAccount(POOL) && vault.isProtocolAccount(32767) && !vault.isProtocolAccount(32762), "protocol set");
        MockRollup mock = _mockWired();
        vault.deposit(300e6, 0, bytes32(0));
        mock.credit(vault, 1);

        SmtHelper smt = new SmtHelper();
        smt.update((1 << 19) | 1, _accLeaf(100e6, ALICE, 0));
        smt.update((1 << 19) | 2, _accLeaf(30e6, LATE_BOB, 0));
        smt.update((1 << 19) | INS, _accLeaf(50e6, INS_OWNER, 0));
        smt.update((1 << 19) | LIQ, _accLeaf(60e6, POOL_OWNER, 0));
        smt.update((1 << 19) | POOL, _accLeaf(80e6, POOL_OWNER, 0));
        smt.update((1 << 19) | CRYPTO, _accLeaf(40e6, POOL_OWNER, 0));
        mock.set(smt.root());
        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();

        _register(smt, POOL_OWNER, CRYPTO, 40e6);
        _register(smt, POOL_OWNER, POOL, 80e6);
        _register(smt, ALICE, 1, 100e6);
        _register(smt, POOL_OWNER, LIQ, 60e6);
        _register(smt, INS_OWNER, INS, 50e6);
        require(vault.totalDesertClaims() == 100e6, "protocol accounts are not in the user total C");

        vm.warp(block.timestamp + vault.DESERT_WINDOW());
        vault.finalizeDesert();
        require(vault.desertHaircutE18() == 1e18, "users in full");
        require(
            vault.protocolPayout(INS) == 50e6 && vault.protocolPayout(LIQ) == 60e6 && vault.protocolPayout(POOL) == 80e6
                && vault.protocolPayout(CRYPTO) == 10e6,
            "surplus 200: insurance, liquidator, pool, then crypto gets what is left"
        );

        _register(smt, LATE_BOB, 2, 30e6);
        require(_claim(LATE_BOB, 2) == 0, "a late claim cannot take the fixed payouts");
        require(_claim(POOL_OWNER, CRYPTO) == 10e6, "claiming first does not get more than the fixed share");
        require(_claim(POOL_OWNER, POOL) == 80e6, "pool");
        require(_claim(ALICE, 1) == 100e6, "the user is paid in full");
        require(_claim(POOL_OWNER, LIQ) == 60e6, "liquidator");
        require(_claim(INS_OWNER, INS) == 50e6, "insurance");
        require(usdc.balanceOf(address(vault)) == 0, "exactly the balance was paid out");
    }

    function test_an_ignored_deposit_can_be_reclaimed_after_the_deadline() public {
        _mockWired();
        vault.deposit(100e6, 0, bytes32(0));
        vm.expectRevert(bytes("deadline not passed"));
        vault.freeze();
        vm.warp(block.timestamp + 61);
        vault.freeze();
        uint256 before = usdc.balanceOf(address(this));
        vault.reclaimDeposit(1);
        require(usdc.balanceOf(address(this)) == before + 100e6, "refunded");
    }

    function test_desert_flat_account_pays_full_proven_profit_without_net_deposits_cap() public {
        MockRollup mock = _mockWired();
        address alice = address(0xA11CE);
        address bob = address(0xB0B);
        usdc.mint(alice, 100e6);
        usdc.mint(bob, 100e6);
        vm.prank(alice);
        usdc.approve(address(vault), type(uint256).max);
        vm.prank(bob);
        usdc.approve(address(vault), type(uint256).max);
        vm.prank(alice);
        vault.deposit(100e6, 0, bytes32(0));
        vm.prank(bob);
        vault.deposit(100e6, 0, bytes32(0));
        mock.credit(vault, 2);

        SmtHelper smt = new SmtHelper();
        smt.update((1 << 19) | 1, _accLeaf(150e6, alice, 0));
        smt.update((1 << 19) | 2, _accLeaf(50e6, bob, 0));
        mock.set(smt.root());

        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();

        Vault.PositionProof[] memory none = new Vault.PositionProof[](0);
        uint256[3][11] memory p1 = smt.proof((1 << 19) | 1);
        uint256[3][11] memory p2 = smt.proof((1 << 19) | 2);
        vm.prank(alice);
        vault.registerDesertClaim(1, 150e6, 0, p1, none);
        vm.prank(bob);
        vault.registerDesertClaim(2, 50e6, 0, p2, none);

        vm.warp(block.timestamp + vault.DESERT_WINDOW());
        vault.finalizeDesert();
        require(vault.desertHaircutE18() == 1e18, "fully solvent -> H = 1");

        vm.prank(alice);
        uint256 paidAlice = vault.claimDesert(1);
        vm.prank(bob);
        uint256 paidBob = vault.claimDesert(2);
        require(paidAlice == 150e6, "Alice receives full 150e6 including 50e6 profit (no netDeposits cap)");
        require(paidBob == 50e6, "Bob receives 50e6");
        require(usdc.balanceOf(alice) == 150e6 && usdc.balanceOf(bob) == 50e6, "exact payouts");
    }

    function test_desert_open_positions_across_five_markets_settle_at_proven_marks() public {
        MockRollup mock = _mockWired();
        address trader = address(0x7777);
        usdc.mint(trader, 500e6);
        vm.prank(trader);
        usdc.approve(address(vault), type(uint256).max);
        vm.prank(trader);
        vault.deposit(500e6, 0, bytes32(0));
        mock.credit(vault, 1);

        SmtHelper smt = new SmtHelper();
        for (uint256 m = 1; m <= 5; m++) {
            smt.update((4 << 19) | m, _mktLeaf(100, m * 1000));
            smt.update((3 << 20) | (5 << 5) | m, _posLeaf(10));
        }
        smt.update((1 << 19) | 5, _accLeaf(190e6, trader, 5));
        mock.set(smt.root());

        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();

        for (uint256 m = 1; m <= 5; m++) {
            vault.verifyDesertMarket(m, 100, 50, m * 1000, m * 1000, 1000, 0, smt.proof((4 << 19) | m));
        }

        Vault.PositionProof[] memory pos = new Vault.PositionProof[](5);
        for (uint256 m = 1; m <= 5; m++) {
            pos[m - 1] = Vault.PositionProof({market: m, size: 10, path: smt.proof((3 << 20) | (5 << 5) | m)});
        }
        uint256[3][11] memory accPath = smt.proof((1 << 19) | 5);
        vm.prank(trader);
        vm.expectRevert(bytes("not in the last proven state"));
        vault.registerDesertClaim(5, 191e6, 5, accPath, pos);

        vm.prank(trader);
        vault.registerDesertClaim(5, 190e6, 5, accPath, pos);
        require(vault.desertClaim(5) == 205e6, "settled all 5 open positions at proven marks");

        vm.warp(block.timestamp + vault.DESERT_WINDOW());
        vault.finalizeDesert();
        vm.prank(trader);
        uint256 paid = vault.claimDesert(5);
        require(paid == 205e6, "full equity paid");
    }

    function test_desert_haircut_insurance_first_and_late_claimant_protection() public {
        MockRollup mock = _mockWired();
        address alice = address(0xA1);
        address bob = address(0xB2);
        address lateUser = address(0xC3);
        address insOwner = address(0xD4);
        vault.deposit(150e6, 0, bytes32(0));
        mock.credit(vault, 1);

        SmtHelper smt = new SmtHelper();
        smt.update((1 << 19) | 1, _accLeaf(120e6, alice, 0));
        smt.update((1 << 19) | 2, _accLeaf(80e6, bob, 0));
        smt.update((1 << 19) | 3, _accLeaf(40e6, lateUser, 0));
        smt.update((1 << 19) | vault.INSURANCE_ACCOUNT(), _accLeaf(50e6, insOwner, 0));
        mock.set(smt.root());

        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();

        uint256 insAcc = vault.INSURANCE_ACCOUNT();
        Vault.PositionProof[] memory none = new Vault.PositionProof[](0);
        uint256[3][11] memory p1 = smt.proof((1 << 19) | 1);
        uint256[3][11] memory p2 = smt.proof((1 << 19) | 2);
        uint256[3][11] memory p3 = smt.proof((1 << 19) | 3);
        uint256[3][11] memory pInsPath = smt.proof((1 << 19) | insAcc);
        vm.prank(alice);
        vault.registerDesertClaim(1, 120e6, 0, p1, none);
        vm.prank(bob);
        vault.registerDesertClaim(2, 80e6, 0, p2, none);
        vm.prank(insOwner);
        vault.registerDesertClaim(insAcc, 50e6, 0, pInsPath, none);

        vm.warp(block.timestamp + vault.DESERT_WINDOW());
        vault.finalizeDesert();
        uint256 h = vault.desertHaircutE18();
        require(h == 75e16, "H = 0.75e18 (insurance excluded from C)");

        vm.prank(lateUser);
        vault.registerDesertClaim(3, 40e6, 0, p3, none);
        require(vault.desertHaircutE18() == h, "late claimant cannot lower H");

        vm.prank(bob);
        uint256 pBob = vault.claimDesert(2);
        vm.prank(insOwner);
        uint256 pIns = vault.claimDesert(insAcc);
        vm.prank(alice);
        uint256 pAlice = vault.claimDesert(1);
        require(pBob == 60e6 && pAlice == 90e6, "pro-rata haircut 75%");
        require(pIns == 0, "Insurance Fund takes first-loss when H < 1");
        require(pBob + pAlice + pIns <= 150e6, "total payouts never exceed vault balance");
    }

    function test_c1_blocks_desert_aliasing_and_negative_wraparound() public {
        MockRollup mock = _mockWired();
        address alice = address(0xA11CE);
        address bob = address(0xB0B);
        address charlie = address(0xC0C0);
        vault.deposit(200e6, 0, bytes32(0));
        mock.credit(vault, 1);

        SmtHelper smt = new SmtHelper();
        smt.update((4 << 19) | 1, _mktLeaf(100, 1000));
        smt.update((1 << 19) | 1, _accLeaf(100e6, alice, 0));
        smt.update((1 << 19) | 2, _accLeaf(-1000, bob, 0));
        smt.update((3 << 20) | (3 << 5) | 1, _posLeaf(10));
        smt.update((1 << 19) | 3, _accLeaf(50e6, charlie, 1));
        mock.set(smt.root());

        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();

        uint256[3][11] memory mktPath = smt.proof((4 << 19) | 1);
        vm.expectRevert(bytes("mark"));
        vault.verifyDesertMarket(1, 100, 50, 1000, 1000 + BN254_R, 1000, 0, mktPath);
        vm.expectRevert(bytes("qptl"));
        vault.verifyDesertMarket(1, 100 + BN254_R, 50, 1000, 1000, 1000, 0, mktPath);
        vault.verifyDesertMarket(1, 100, 50, 1000, 1000, 1000, 0, mktPath);

        Vault.PositionProof[] memory none = new Vault.PositionProof[](0);
        uint256[3][11] memory p1 = smt.proof((1 << 19) | 1);
        uint256[3][11] memory p2 = smt.proof((1 << 19) | 2);
        uint256[3][11] memory p3 = smt.proof((1 << 19) | 3);

        vm.prank(alice);
        vm.expectRevert(bytes("signed out of bounds"));
        vault.registerDesertClaim(1, 100e6 + int256(BN254_R), 0, p1, none);

        vm.prank(bob);
        vm.expectRevert(bytes("signed out of bounds"));
        vault.registerDesertClaim(2, int256(BN254_R - 1000), 0, p2, none);

        vm.prank(bob);
        vault.registerDesertClaim(2, -1000, 0, p2, none);
        require(vault.desertClaim(2) == 0, "bankrupt account claims 0");

        Vault.PositionProof[] memory posBad = new Vault.PositionProof[](1);
        posBad[0] = Vault.PositionProof({market: 1, size: 10 + int256(BN254_R), path: smt.proof((3 << 20) | (3 << 5) | 1)});
        vm.prank(charlie);
        vm.expectRevert(bytes("signed out of bounds"));
        vault.registerDesertClaim(3, 50e6, 1, p3, posBad);
    }

    function test_c4_reclaim_reserved() public {
        MockRollup mock = _mockWired();
        address alice = address(0xA1);
        address bob = address(0xB2);
        address charlie = address(0xC3);
        usdc.mint(charlie, 80e6);
        vm.prank(charlie);
        usdc.approve(address(vault), type(uint256).max);

        vault.deposit(150e6, 0, bytes32(0));
        mock.credit(vault, 1);
        vm.prank(charlie);
        uint256 pendingDepositIdx = vault.deposit(80e6, 0, bytes32(0));

        SmtHelper smt = new SmtHelper();
        smt.update((1 << 19) | 1, _accLeaf(150e6, alice, 0));
        smt.update((1 << 19) | 2, _accLeaf(150e6, bob, 0));
        mock.set(smt.root());

        vm.warp(block.timestamp + 61);
        vault.freeze();
        require(vault.pendingReclaims() == 80e6, "unprocessed deposit reserved");

        Vault.PositionProof[] memory none = new Vault.PositionProof[](0);
        uint256[3][11] memory p1 = smt.proof((1 << 19) | 1);
        uint256[3][11] memory p2 = smt.proof((1 << 19) | 2);
        vm.prank(alice);
        vault.registerDesertClaim(1, 150e6, 0, p1, none);
        vm.prank(bob);
        vault.registerDesertClaim(2, 150e6, 0, p2, none);

        vm.warp(block.timestamp + vault.DESERT_WINDOW());
        vault.finalizeDesert();

        vm.prank(alice);
        uint256 paidAlice = vault.claimDesert(1);
        vault.reclaimDeposit(pendingDepositIdx);
        require(vault.pendingReclaims() == 0, "reclaim cleared");
        vm.prank(bob);
        uint256 paidBob = vault.claimDesert(2);
        require(paidAlice == 75e6 && paidBob == 75e6, "post-finalize reclaim cannot starve desert claims");
    }

    function test_c4_late_claimant_isolated() public {
        MockRollup mock = _mockWired();
        address alice = address(0xA1);
        address bob = address(0xB2);
        address lateUser = address(0xD4);
        vault.deposit(150e6, 0, bytes32(0));
        mock.credit(vault, 1);

        SmtHelper smt = new SmtHelper();
        smt.update((1 << 19) | 1, _accLeaf(100e6, alice, 0));
        smt.update((1 << 19) | 2, _accLeaf(100e6, bob, 0));
        smt.update((1 << 19) | 3, _accLeaf(100e6, lateUser, 0));
        mock.set(smt.root());

        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();
        Vault.PositionProof[] memory none = new Vault.PositionProof[](0);
        uint256[3][11] memory p1 = smt.proof((1 << 19) | 1);
        uint256[3][11] memory p2 = smt.proof((1 << 19) | 2);
        uint256[3][11] memory p3 = smt.proof((1 << 19) | 3);
        vm.prank(alice);
        vault.registerDesertClaim(1, 100e6, 0, p1, none);
        vm.prank(bob);
        vault.registerDesertClaim(2, 100e6, 0, p2, none);

        vm.warp(block.timestamp + vault.DESERT_WINDOW());
        vault.finalizeDesert();

        vm.prank(lateUser);
        vault.registerDesertClaim(3, 100e6, 0, p3, none);
        vm.prank(lateUser);
        uint256 paidLate = vault.claimDesert(3);
        require(paidLate == 0, "late claimant cannot draw reserved in-window funds");

        vm.prank(alice);
        uint256 paidAlice = vault.claimDesert(1);
        vm.prank(bob);
        uint256 paidBob = vault.claimDesert(2);
        require(paidAlice == 75e6 && paidBob == 75e6, "in-window users receive full pro-rata shares");
    }

    function test_h3_desert_supports_12_open_positions() public {
        MockRollup mock = _mockWired();
        address trader = address(0x8888);
        vault.deposit(200e6, 0, bytes32(0));
        mock.credit(vault, 1);

        SmtHelper smt = new SmtHelper();
        for (uint256 m = 1; m <= 12; m++) {
            smt.update((4 << 19) | m, _mktLeaf(100, 1000));
            smt.update((3 << 20) | (7 << 5) | m, _posLeaf(10));
        }
        smt.update((1 << 19) | 7, _accLeaf(100e6, trader, 12));
        mock.set(smt.root());

        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();

        for (uint256 m = 1; m <= 12; m++) {
            vault.verifyDesertMarket(m, 100, 50, 1000, 1000, 1000, 0, smt.proof((4 << 19) | m));
        }
        Vault.PositionProof[] memory pos = new Vault.PositionProof[](12);
        for (uint256 m = 1; m <= 12; m++) {
            pos[m - 1] = Vault.PositionProof({market: m, size: 10, path: smt.proof((3 << 20) | (7 << 5) | m)});
        }
        uint256[3][11] memory accPath = smt.proof((1 << 19) | 7);
        vm.prank(trader);
        vault.registerDesertClaim(7, 100e6, 12, accPath, pos);
        require(vault.desertClaim(7) == 112e6, "settled all 12 positions");

        vm.warp(block.timestamp + vault.DESERT_WINDOW());
        vault.finalizeDesert();
        vm.prank(trader);
        require(vault.claimDesert(7) == 112e6, "paid all 12 positions");
    }

    function _positions(SmtHelper smt, uint256 account, uint256 from, uint256 to)
        internal
        view
        returns (Vault.PositionProof[] memory pos)
    {
        pos = new Vault.PositionProof[](to - from + 1);
        for (uint256 m = from; m <= to; m++) {
            pos[m - from] = Vault.PositionProof({market: m, size: 10, path: smt.proof((3 << 20) | (account << 5) | m)});
        }
    }

    function _part(address trader, uint256 account, Vault.PositionProof[] memory pos, string memory label) internal {
        bytes memory data = abi.encodeCall(Vault.registerDesertPart, (account, pos));
        vm.prank(trader);
        uint256 g0 = gasleft();
        vault.registerDesertPart{gas: GAS_CAP}(account, pos);
        uint256 tx_ = _txGas(g0 - gasleft(), data);
        emit log_named_uint(label, tx_);
        require(tx_ < GAS_CAP, "a part stays under the gas cap");
    }

    function test_desert_claim_across_transactions_with_12_positions_stays_under_the_gas_cap() public {
        MockRollup mock = _mockWired();
        address trader = address(0x8888);
        uint256 acc = 7;
        vault.deposit(200e6, 0, bytes32(0));
        mock.credit(vault, 1);

        SmtHelper smt = new SmtHelper();
        for (uint256 m = 1; m <= 13; m++) {
            smt.update((4 << 19) | m, _mktLeaf(100, 1000));

            smt.update((3 << 20) | (acc << 5) | m, _posLeaf(10));
        }
        smt.update((1 << 19) | acc, _accLeaf(100e6, trader, 12));
        mock.set(smt.root());

        vault.forcedWithdraw(0, 1);
        vm.warp(block.timestamp + 61);
        vault.freeze();

        for (uint256 m = 1; m <= 13; m++) {
            uint256[3][11] memory mp = smt.proof((4 << 19) | m);
            uint256 g0 = gasleft();
            vault.verifyDesertMarket{gas: GAS_CAP}(m, 100, 50, 1000, 1000, 1000, 0, mp);
            if (m == 1) emit log_named_uint("verifyDesertMarket tx gas", _txGas(g0 - gasleft(), abi.encodeCall(Vault.verifyDesertMarket, (m, 100, 50, 1000, 1000, 1000, 0, mp))));
        }

        Vault.PositionProof[] memory one = _positions(smt, acc, 1, 1);
        vm.expectRevert(bytes("not the claim's owner"));
        vault.registerDesertPart(acc, one);

        uint256[3][11] memory accPath = smt.proof((1 << 19) | acc);
        _desertBegin(trader, acc, accPath);
        _desertPartsAndFinalize(smt, trader, acc, accPath);

        vm.warp(block.timestamp + vault.DESERT_WINDOW());
        vault.finalizeDesert();
        vm.prank(trader);
        require(vault.claimDesert(acc) == 112e6, "paid all 12 positions");
    }

    function _desertBegin(address trader, uint256 acc, uint256[3][11] memory accPath) internal {
        {
            bytes memory data = abi.encodeCall(Vault.beginDesertClaim, (acc, int256(100e6), 12, accPath));
            vm.prank(trader);
            uint256 g0 = gasleft();
            vault.beginDesertClaim{gas: GAS_CAP}(acc, 100e6, 12, accPath);
            uint256 t = _txGas(g0 - gasleft(), data);
            emit log_named_uint("beginDesertClaim tx gas", t);
            require(t < GAS_CAP, "begin stays under the gas cap");
        }
        vm.prank(trader);
        vm.expectRevert(bytes("claim already begun"));
        vault.beginDesertClaim(acc, 100e6, 12, accPath);
        vm.prank(trader);
        vm.expectRevert(bytes("positions missing"));
        vault.finalizeDesertClaim(acc);
    }

    function _desertPartsAndFinalize(SmtHelper smt, address trader, uint256 acc, uint256[3][11] memory accPath) internal {
        Vault.PositionProof[] memory third = _positions(smt, acc, 3, 3);
        Vault.PositionProof[] memory seventh = _positions(smt, acc, 7, 7);
        Vault.PositionProof[] memory extra = _positions(smt, acc, 13, 13);
        Vault.PositionProof[] memory all12 = _positions(smt, acc, 1, 12);
        _part(trader, acc, _positions(smt, acc, 1, 6), "registerDesertPart (6 positions) tx gas");

        Vault.PositionProof[] memory again = _positions(smt, acc, 6, 7);
        vm.prank(trader);
        vm.expectRevert(bytes("markets must be strictly ascending"));
        vault.registerDesertPart(acc, again);
        vm.prank(trader);
        vm.expectRevert(bytes("markets must be strictly ascending"));
        vault.registerDesertPart(acc, third);
        vm.prank(address(0xBAD));
        vm.expectRevert(bytes("not the claim's owner"));
        vault.registerDesertPart(acc, seventh);

        _part(trader, acc, _positions(smt, acc, 7, 12), "registerDesertPart (6 positions) tx gas, 2nd");
        (,, uint32 counted, uint32 nextMarket, int256 equity) = vault.desertProgress(acc);
        require(counted == 12 && nextMarket == 13 && equity == 112e6, "each position counted once");

        vm.prank(trader);
        vm.expectRevert(bytes("more positions than the account holds"));
        vault.registerDesertPart(acc, extra);

        {
            vm.prank(trader);
            uint256 g0 = gasleft();
            uint256 claimed = vault.finalizeDesertClaim{gas: GAS_CAP}(acc);
            emit log_named_uint("finalizeDesertClaim tx gas", _txGas(g0 - gasleft(), abi.encodeCall(Vault.finalizeDesertClaim, (acc))));
            require(claimed == 112e6 && vault.desertClaim(acc) == 112e6 && vault.desertInWindow(acc), "registered in the window");
            require(vault.totalDesertClaims() == 112e6, "counted once in C");
        }
        vm.prank(trader);
        vm.expectRevert(bytes("registered"));
        vault.finalizeDesertClaim(acc);
        vm.prank(trader);
        vm.expectRevert(bytes("registered"));
        vault.registerDesertPart(acc, extra);
        vm.prank(trader);
        vm.expectRevert(bytes("registered"));
        vault.registerDesertClaim(acc, 100e6, 12, accPath, all12);
    }

    function test_m1_m2_m4_l1_verifiers_admin_constructors_and_zero_reclaim() public {
        uint256 P = 21888242871839275222246405745257275088696311157297823662689037894645226208583;
        uint256[16] memory v = _read("test/vector.txt");
        SettlementVerifier sv = new SettlementVerifier();
        uint256[2] memory badA = [v[0], v[1] + P];
        uint256[2][2] memory b = [[v[2], v[3]], [v[4], v[5]]];
        uint256[2] memory c = [v[6], v[7]];
        require(!sv.verifyProof(badA, b, c, [v[8], v[9], v[10], v[11], v[12], v[13], v[14], v[15]]), "reject non-canonical A");

        vm.expectRevert(bytes("value"));
        vault.admin(1, uint256(type(uint64).max) + 1);

        vm.expectRevert(bytes("zero usdc"));
        new Vault(TestUSDC(address(0)), address(this), address(this), 60, 120, 0);

        vm.expectRevert(bytes("force delay"));
        new Vault(usdc, address(this), address(this), 0, 120, 0);

        vm.expectRevert(bytes("zero rollup"));
        vault.setRollup(address(0));

        _mockWired();
        vault.deposit(MIN_DEP, 0, bytes32(0));
        vault.registerKey(0, bytes32(uint256(1)));
        vm.warp(block.timestamp + 61);
        vault.freeze();
        vm.expectRevert(bytes("not a reclaimable deposit"));
        vault.reclaimDeposit(2);
    }
}
