pragma solidity ^0.8.20;

import {IERC20} from "./IERC20.sol";
import {PoseidonT5} from "./PoseidonT5.sol";

abstract contract Timelocked {
    uint256 public constant GRACE_PERIOD = 14 days;

    mapping(bytes32 => uint256) public queuedEta;

    event CallQueued(bytes32 indexed id, bytes data, uint256 eta);
    event CallCancelled(bytes32 indexed id);
    event CallExecuted(bytes32 indexed id, bytes data);

    function _governance() internal view virtual returns (address);
    function _governanceEpoch() internal view virtual returns (uint256);
    function _adminDelay() internal view virtual returns (uint256);
    function _inSetup(address caller) internal view virtual returns (bool);

    function _checkCall(bytes calldata data) internal view virtual;

    modifier onlyGovernance() {
        require(msg.sender == _governance(), "governance");
        _;
    }

    modifier onlyTimelock() {
        require(msg.sender == address(this), "timelocked");
        _;
    }

    modifier governed() {
        require(msg.sender == address(this) || _inSetup(msg.sender), "timelocked");
        _;
    }

    function callId(bytes calldata data) public view returns (bytes32) {
        return keccak256(abi.encode(_governanceEpoch(), data));
    }

    function queue(bytes calldata data) external onlyGovernance returns (bytes32 id, uint256 eta) {
        require(data.length >= 4, "not a governance call");
        _checkCall(data);
        id = callId(data);
        uint256 old = queuedEta[id];
        require(old == 0 || block.timestamp > old + GRACE_PERIOD, "already queued");
        eta = block.timestamp + _adminDelay();
        queuedEta[id] = eta;
        emit CallQueued(id, data, eta);
    }

    function cancel(bytes32 id) external onlyGovernance {
        require(queuedEta[id] != 0, "not queued");
        delete queuedEta[id];
        emit CallCancelled(id);
    }

    function execute(bytes calldata data) external onlyGovernance returns (bytes memory ret) {
        bytes32 id = callId(data);
        uint256 eta = queuedEta[id];
        require(eta != 0, "not queued");
        require(block.timestamp >= eta, "timelock not expired");
        require(block.timestamp <= eta + GRACE_PERIOD, "stale");
        delete queuedEta[id];
        bool ok;
        (ok, ret) = address(this).call(data);
        if (!ok) {
            assembly {
                revert(add(ret, 0x20), mload(ret))
            }
        }
        emit CallExecuted(id, data);
    }
}

contract PoseidonHasher {
    uint256 constant LEVELS = 11;

    function hash(uint256[] calldata xs) external pure returns (uint256) {
        return PoseidonT5.hash(xs);
    }

    function streamRoot(uint256 index,uint256 node,uint256[3][LEVELS] calldata path) external pure returns(uint256){
        uint256[4] memory ch;
        for(uint256 h;h<LEVELS;h++){
            uint256 k;
            for(uint256 i;i<4;i++) ch[i]=i==(index&3)?node:path[h][k++];
            node=ch[0]|ch[1]|ch[2]|ch[3]==0?0:uint256(keccak256(abi.encode(ch)))%PoseidonT5.R;
            index>>=2;
        }
        return node;
    }

    function merkleRoot(uint256 index, uint256 leafHash, uint256[3][LEVELS] calldata path)
        external
        pure
        returns (uint256 node)
    {
        node = leafHash;
        uint256[] memory ch = new uint256[](4);
        for (uint256 h = 0; h < LEVELS; h++) {
            uint256 pos = (index >> (2 * h)) & 3;
            uint256 k = 0;
            for (uint256 c = 0; c < 4; c++) {
                if (c == pos) ch[c] = node;
                else ch[c] = path[h][k++];
            }
            node = PoseidonT5.hash(ch);
        }
    }
}

contract Vault is Timelocked {
    IERC20 public immutable usdc;
    PoseidonHasher public immutable poseidon;
    bool public streamTree;

    address public immutable deployer;
    uint256 public immutable FORCE_DELAY;
    uint256 public immutable ADMIN_DELAY;

    uint256 public immutable MIN_DEPOSIT;

    address public governance;

    address public pendingGovernance;

    uint256 public governanceEpoch;

    address public operator;
    address public rollup;

    bool public setupOpen = true;

    uint256 public constant LOCAL_CHAIN_ID = 31337;
    uint256 public constant MIN_FORCE_DELAY = 1 days;
    uint256 public constant MAX_FORCE_DELAY = 30 days;

    uint256 public constant MIN_EXIT_WINDOW = 1 days;

    uint256 public constant MAX_FORCED_BATCH = 34;
    uint256 public constant MAX_ADMIN_DELAY = 60 days;

    uint32 public constant DEV_MODE_PARAM = 7;

    uint256 constant LEVELS = 11;
    uint256 constant NS_SHIFT = 19;
    uint256 constant MARKET_BITS = 5;
    uint256 constant MAX_MARKETS = 1 << MARKET_BITS;
    uint256 constant BN254_R = 21888242871839275222246405745257275088548364400416034343698204186575808495617;
    int256 constant MAX_ABS_CASH = int256(1 << 120);
    int256 constant MAX_ABS_SIZE = int256(1 << 63);
    uint256 constant MAX_U64 = type(uint64).max;

    uint256 public constant POOL_ACCOUNT = 0;
    uint256 public constant NLPV_CRYPTO_ACCOUNT = 32763;
    uint256 public constant NLPV_TRADFI_ACCOUNT = 32764;
    uint256 public constant NLPV_LIQUIDATOR_ACCOUNT = 32765;
    uint256 public constant INSURANCE_ACCOUNT = 32766;
    uint256 public constant FUNDING_POT_ACCOUNT = 32767;
    uint256 public constant MAX_DESERT_POSITIONS = MAX_MARKETS;
    uint256 public constant DESERT_WINDOW = 14 days;

    uint8 constant DEPOSIT = 1;
    uint8 constant FORCED_WITHDRAW = 2;
    uint8 constant FORCED_CANCEL_ALL = 3;
    uint8 constant FORCED_CLOSE = 4;
    uint8 constant ADMIN = 5;
    uint8 constant FORCED_VAULT_REDEEM = 6;

    struct Message {
        uint8 kind;
        address owner;
        uint8 sub;
        bytes32 sessionKey;
        uint256 amount;
        uint32 arg;
        uint64 time;
        bool reclaimed;
    }

    struct Withdrawal {
        address owner;
        uint256 amount;
    }

    struct Forced {
        uint8 kind;
        uint8 sub;
        uint256 amount;
        uint32 arg;
    }

    struct PositionProof {
        uint256 market;
        int256 size;
        uint256[3][LEVELS] path;
    }

    struct DesertProgress {
        address owner;
        uint32 openPositions;
        uint32 counted;
        uint32 nextMarket;
        int256 equity;
    }

    Message[] public messages;
    bytes32[] public inboxHash;
    uint256[] public inboxPoseidon;
    uint256[] public cumulativeDeposits;
    uint256 public processedInbox;
    uint256 public reclaimedDeposits;

    mapping(address => uint256) public pendingMessage;

    mapping(address => uint256) public depositedSubs;
    mapping(address => uint256) public claimable;
    uint256 public outstanding;
    bool public frozen;
    uint256 public freezeTime;

    uint256 public frozenRoot;

    mapping(uint256 => bool) public marketVerified;
    mapping(uint256 => uint256) public provenMark;
    mapping(uint256 => uint256) public provenQptl;
    mapping(uint256 => DesertProgress) public desertProgress;
    mapping(uint256 => bool) public desertRegistered;
    mapping(uint256 => bool) public desertInWindow;
    mapping(uint256 => address) public desertOwner;
    mapping(uint256 => uint256) public desertClaim;
    mapping(uint256 => bool) public desertClaimed;

    uint256 public totalDesertClaims;
    uint256 public remainingUserObligation;

    mapping(uint256 => uint256) public protocolPayout;
    uint256 public remainingProtocolObligation;
    bool public desertFinalized;
    uint256 public desertHaircutE18;

    uint256 private _locked = 1;

    event InboxMessage(
        uint256 indexed index, uint8 kind, address indexed owner, uint8 sub, bytes32 sessionKey, uint256 amount, uint32 arg
    );
    event Credited(uint256 processedInbox, uint256 withdrawals);
    event ZeroOwnerWithdrawalSkipped(uint256 amount);
    event Claimed(address indexed owner, uint256 amount);
    event Frozen(uint256 atIndex, uint256 freezeTime);
    event Reclaimed(uint256 indexed index, address indexed owner, uint256 amount);
    event DesertMarketVerified(uint256 indexed market, uint256 mark, uint256 qptl);
    event DesertClaimBegun(uint256 indexed account, address indexed owner, int256 cash, uint256 openPositions);
    event DesertPositionsAdded(uint256 indexed account, uint256 counted, int256 equity);
    event DesertClaimRegistered(uint256 indexed account, address indexed owner, uint256 claim, bool inWindow);
    event DesertFinalized(uint256 vNet, uint256 totalClaims, uint256 haircutE18);
    event DesertProtocolPayout(uint256 indexed account, uint256 amount);
    event DesertClaimed(uint256 indexed account, address indexed owner, uint256 amount);
    event GovernanceProposed(address indexed governance);
    event GovernanceSet(address indexed governance, uint256 epoch);
    event OperatorSet(address indexed operator);
    event RollupSet(address indexed rollup);
    event SetupFinished();

    modifier nonReentrant() {
        require(_locked == 1, "reentrant");
        _locked = 2;
        _;
        _locked = 1;
    }

    constructor(
        IERC20 _usdc,
        address _operator,
        address governance_,
        uint256 forceDelay,
        uint256 adminDelay,
        uint256 minDeposit
    ) {
        require(address(_usdc) != address(0), "zero usdc");
        require(_operator != address(0), "zero operator");
        require(governance_ != address(0), "zero governance");
        bool local = block.chainid == LOCAL_CHAIN_ID;
        require(
            forceDelay > 0 && forceDelay <= MAX_FORCE_DELAY && (local || forceDelay >= MIN_FORCE_DELAY), "force delay"
        );
        require(
            adminDelay > forceDelay && adminDelay <= MAX_ADMIN_DELAY
                && (local || adminDelay >= 2 * forceDelay + MIN_EXIT_WINDOW),
            "admin delay"
        );
        require(minDeposit < 2 ** 63 && (local || minDeposit > 0), "min deposit");
        usdc = _usdc;
        poseidon = new PoseidonHasher();
        deployer = msg.sender;
        governance = governance_;
        operator = _operator;
        FORCE_DELAY = forceDelay;
        ADMIN_DELAY = adminDelay;
        MIN_DEPOSIT = minDeposit;
        messages.push();
        inboxHash.push(bytes32(0));
        inboxPoseidon.push(0);
        cumulativeDeposits.push(0);
        emit GovernanceSet(governance_, 0);
        emit OperatorSet(_operator);
    }

    function _governance() internal view override returns (address) {
        return governance;
    }

    function _governanceEpoch() internal view override returns (uint256) {
        return governanceEpoch;
    }

    function _adminDelay() internal view override returns (uint256) {
        return ADMIN_DELAY;
    }

    function _inSetup(address caller) internal view override returns (bool) {
        return setupOpen && (caller == deployer || caller == governance);
    }

    function _checkCall(bytes calldata data) internal pure override {
        bytes4 s = bytes4(data[:4]);
        if (s == this.admin.selector) {
            (uint32 param, uint256 value) = abi.decode(data[4:], (uint32, uint256));
            _checkParam(param, value);
        } else {
            require(
                s == this.setRollup.selector || s == this.setGovernance.selector || s == this.setOperator.selector,
                "not a governance call"
            );
        }
    }

    function finishSetup() external {
        require(setupOpen, "setup finished");
        require(msg.sender == deployer || msg.sender == governance, "deployer");
        require(rollup != address(0), "no rollup");
        require(IRollup(rollup).proverCount() > 0, "no prover");
        setupOpen = false;
        if (pendingGovernance != address(0)) {
            pendingGovernance = address(0);
            emit GovernanceProposed(address(0));
        }
        emit SetupFinished();
    }

    function setRollup(address r) external governed {
        require(r != address(0), "zero rollup");
        require(!frozen, "frozen");
        require(IRollup(r).vault() == address(this), "rollup of another vault");
        address old = rollup;
        (bool ok,bytes memory response)=r.staticcall(abi.encodeWithSignature("DA_VERSION()"));
        bool stream=ok&&response.length==32&&abi.decode(response,(uint256))==3;
        require(!stream||block.chainid==31337,"local only");
        require(old==address(0)||stream==streamTree,"tree scheme");
        streamTree=stream;
        if (old != address(0) && old != r) {
            IRollup(r).adopt(old);
            IRollup a = IRollup(old);
            IRollup b = IRollup(r);
            require(
                a.root() == b.root() && a.regsHash() == b.regsHash() && a.inbox() == b.inbox()
                    && a.outbox() == b.outbox() && a.batches() == b.batches(),
                "registers differ"
            );
        }
        rollup = r;
        emit RollupSet(r);
    }

    function setGovernance(address g) external governed {
        require(g != address(0) && g != address(this), "governance address");
        pendingGovernance = g;
        emit GovernanceProposed(g);
    }

    function acceptGovernance() external {
        require(msg.sender == pendingGovernance && msg.sender != address(0), "not pending governance");
        governance = msg.sender;
        pendingGovernance = address(0);
        governanceEpoch += 1;
        emit GovernanceSet(msg.sender, governanceEpoch);
    }

    function setOperator(address o) external governed {
        require(o != address(0), "zero operator");
        operator = o;
        emit OperatorSet(o);
    }

    function admin(uint32 param, uint256 value) external governed returns (uint256) {
        _checkParam(param, value);
        return _push(ADMIN, 0, bytes32(0), value, param);
    }

    function _checkParam(uint32 param, uint256 value) internal pure {
        require(value <= MAX_U64, "value");
        require(param != DEV_MODE_PARAM, "dev mode is refused");
    }

    function inboxCount() external view returns (uint256) {
        return messages.length - 1;
    }

    function pendingReclaims() public view returns (uint256) {
        uint256 totalUnprocessed = cumulativeDeposits[messages.length - 1] - cumulativeDeposits[processedInbox];
        return totalUnprocessed > reclaimedDeposits ? totalUnprocessed - reclaimedDeposits : 0;
    }

    function _safeTransfer(address token, address to, uint256 amount) internal {
        (bool ok, bytes memory ret) = token.call(abi.encodeCall(IERC20.transfer, (to, amount)));
        require(ok && (ret.length == 0 || abi.decode(ret, (bool))), "transfer");
    }

    function _safeTransferFrom(address token, address from, address to, uint256 amount) internal {
        (bool ok, bytes memory ret) = token.call(abi.encodeCall(IERC20.transferFrom, (from, to, amount)));
        require(ok && (ret.length == 0 || abi.decode(ret, (bool))), "transfer");
    }

    function _push(uint8 kind, uint8 sub, bytes32 key, uint256 amount, uint32 arg) internal returns (uint256 index) {
        require(!frozen, "frozen");
        require(!setupOpen || kind == ADMIN, "setup not finished");
        index = messages.length;
        messages.push(Message(kind, msg.sender, sub, key, amount, arg, uint64(block.timestamp), false));
        inboxHash.push(sha256(abi.encodePacked(inboxHash[index - 1], kind, msg.sender, sub, key, amount, arg)));
        cumulativeDeposits.push(cumulativeDeposits[index - 1] + (kind == DEPOSIT ? amount : 0));
        uint256[] memory xs = new uint256[](8);
        xs[0] = inboxPoseidon[index - 1];
        xs[1] = kind;
        xs[2] = uint256(uint160(msg.sender));
        xs[3] = sub;
        xs[4] = amount;
        xs[5] = arg;
        xs[6] = uint256(key) >> 128;
        xs[7] = uint256(key) & type(uint128).max;
        inboxPoseidon.push(poseidon.hash(xs));
        emit InboxMessage(index, kind, msg.sender, sub, key, amount, arg);
    }

    modifier free() {
        require(pendingMessage[msg.sender] <= processedInbox, "a message of yours is pending");
        _;
        pendingMessage[msg.sender] = messages.length - 1;
    }

    function deposit(uint256 amount, uint8 sub, bytes32 sessionKey) external nonReentrant returns (uint256 index) {
        require(amount > 0 && amount < 2 ** 63, "amount");
        require(amount >= MIN_DEPOSIT, "below the minimum deposit");
        index = _push(DEPOSIT, sub, sessionKey, amount, 0);
        depositedSubs[msg.sender] |= uint256(1) << sub;
        uint256 before = usdc.balanceOf(address(this));
        _safeTransferFrom(address(usdc), msg.sender, address(this), amount);
        require(usdc.balanceOf(address(this)) == before + amount, "received differs from the amount");
    }

    function registerKey(uint8 sub, bytes32 sessionKey) external free returns (uint256) {
        require(depositedSubs[msg.sender] & (uint256(1) << sub) != 0, "deposit into this sub-account first");
        return _push(DEPOSIT, sub, sessionKey, 0, 0);
    }

    function forcedWithdraw(uint8 sub, uint256 amount) external free returns (uint256) {
        return _forced(FORCED_WITHDRAW, sub, amount, 0);
    }

    function forcedCancelAll(uint8 sub) external free returns (uint256) {
        return _forced(FORCED_CANCEL_ALL, sub, 0, 0);
    }

    function forcedClose(uint8 sub, uint32 market) external free returns (uint256) {
        return _forced(FORCED_CLOSE, sub, 0, market);
    }

    function forcedVaultRedeem(uint8 sub, uint32 vaultId, uint256 shares) external free returns (uint256) {
        return _forced(FORCED_VAULT_REDEEM, sub, shares, vaultId);
    }

    function forcedBatch(Forced[] calldata ms) external free returns (uint256 last) {
        require(ms.length > 0 && ms.length <= MAX_FORCED_BATCH, "batch size");
        for (uint256 i = 0; i < ms.length; i++) {
            last = _forced(ms[i].kind, ms[i].sub, ms[i].amount, ms[i].arg);
        }
    }

    function _forced(uint8 kind, uint8 sub, uint256 amount, uint32 arg) internal returns (uint256) {
        if (kind == FORCED_WITHDRAW) {
            require(amount > 0 && amount < 2 ** 63, "amount");
            arg = 0;
        } else if (kind == FORCED_VAULT_REDEEM) {
            require(amount > 0 && amount < 2 ** 63, "shares");
        } else if (kind == FORCED_CANCEL_ALL) {
            (amount, arg) = (0, 0);
        } else {
            require(kind == FORCED_CLOSE, "not a forced message");
            amount = 0;
        }
        return _push(kind, sub, bytes32(0), amount, arg);
    }

    function creditProven(Withdrawal[] calldata ws, uint256 processed) external {
        require(msg.sender == rollup, "rollup");
        require(!frozen, "frozen");
        require(processed < messages.length, "processed out of range");
        if (processed > processedInbox) processedInbox = processed;
        for (uint256 i = 0; i < ws.length; i++) {
            if (ws[i].owner == address(0)) {
                emit ZeroOwnerWithdrawalSkipped(ws[i].amount);
                continue;
            }
            claimable[ws[i].owner] += ws[i].amount;
            outstanding += ws[i].amount;
        }
        emit Credited(processed, ws.length);
    }

    function claim() external nonReentrant returns (uint256 amount) {
        amount = claimable[msg.sender];
        require(amount > 0, "nothing to claim");
        claimable[msg.sender] = 0;
        outstanding -= amount;
        _safeTransfer(address(usdc), msg.sender, amount);
        emit Claimed(msg.sender, amount);
    }

    function freeze() external {
        uint256 next = processedInbox + 1;
        require(!setupOpen, "setup open");
        require(!frozen, "frozen");
        require(next < messages.length, "nothing waiting");
        require(block.timestamp > messages[next].time + FORCE_DELAY, "deadline not passed");
        frozen = true;
        freezeTime = block.timestamp;
        frozenRoot = IRollup(rollup).root();
        emit Frozen(next, freezeTime);
    }

    function reclaimDeposit(uint256 index) external nonReentrant {
        require(frozen, "not frozen");
        require(index > processedInbox && index < messages.length, "processed");
        Message storage m = messages[index];
        require(m.kind == DEPOSIT && m.amount > 0 && !m.reclaimed, "not a reclaimable deposit");
        m.reclaimed = true;
        reclaimedDeposits += m.amount;
        _safeTransfer(address(usdc), m.owner, m.amount);
        emit Reclaimed(index, m.owner, m.amount);
    }

    function _fieldSigned(int256 x, int256 maxAbs) internal pure returns (uint256) {
        require(x > -maxAbs && x < maxAbs, "signed out of bounds");
        if (x >= 0) return uint256(x);
        return BN254_R - uint256(-x);
    }

    function _accountIndex(uint256 account) internal pure returns (uint256) {
        return (1 << NS_SHIFT) | account;
    }

    function _positionIndex(uint256 account, uint256 market) internal pure returns (uint256) {
        return (3 << 20) | (account << MARKET_BITS) | market;
    }

    function _marketIndex(uint256 market) internal pure returns (uint256) {
        return (4 << NS_SHIFT) | market;
    }

    function _accountLeaf(int256 cash, address owner, uint256 openPositions) internal view returns (uint256) {
        uint256[] memory f = new uint256[](3);
        f[0] = _fieldSigned(cash, MAX_ABS_CASH);
        f[1] = uint256(uint160(owner));
        f[2] = openPositions;
        return poseidon.hash(f);
    }

    function _positionLeaf(int256 size) internal view returns (uint256) {
        uint256[] memory f = new uint256[](1);
        f[0] = _fieldSigned(size, MAX_ABS_SIZE);
        return poseidon.hash(f);
    }

    function _marketLeaf(
        uint256 qptl,
        uint256 clampBps,
        uint256 indexPx,
        uint256 mark,
        uint256 markTime,
        uint256 ladderTableHash
    ) internal view returns (uint256) {
        require(qptl <= MAX_U64, "qptl");
        require(clampBps <= MAX_U64, "clampBps");
        require(indexPx <= MAX_U64, "indexPx");
        require(mark <= MAX_U64, "mark");
        require(markTime <= MAX_U64, "markTime");
        require(ladderTableHash < BN254_R, "ladderTableHash");
        uint256[] memory f = new uint256[](6);
        f[0] = qptl;
        f[1] = clampBps;
        f[2] = indexPx;
        f[3] = mark;
        f[4] = markTime;
        f[5] = ladderTableHash;
        if(streamTree)return uint256(keccak256(abi.encode(qptl,clampBps,indexPx,mark,markTime,ladderTableHash)))%BN254_R;
        return poseidon.hash(f);
    }

    function _verifyLeaf(uint256 index, uint256 leafHash, uint256[3][LEVELS] calldata path) internal view {
        uint256 root = streamTree ? poseidon.streamRoot(index,leafHash,path) : poseidon.merkleRoot(index, leafHash, path);
        require(root == frozenRoot, "not in the last proven state");
    }

    function verifyDesertMarket(
        uint256 market,
        uint256 qptl,
        uint256 clampBps,
        uint256 indexPx,
        uint256 mark,
        uint256 markTime,
        uint256 ladderTableHash,
        uint256[3][LEVELS] calldata path
    ) external {
        require(frozen, "not frozen");
        require(market < MAX_MARKETS, "market");
        require(!marketVerified[market], "already verified");
        _verifyLeaf(_marketIndex(market), _marketLeaf(qptl, clampBps, indexPx, mark, markTime, ladderTableHash), path);
        marketVerified[market] = true;
        provenQptl[market] = qptl;
        provenMark[market] = mark;
        emit DesertMarketVerified(market, mark, qptl);
    }

    function registerDesertClaim(
        uint256 account,
        int256 cash,
        uint256 openPositions,
        uint256[3][LEVELS] calldata accPath,
        PositionProof[] calldata positions
    ) external {
        require(positions.length == openPositions, "position count mismatch");
        _beginDesert(account, cash, openPositions, accPath);
        _addPositions(account, positions);
        _registerDesert(account);
    }

    function beginDesertClaim(uint256 account, int256 cash, uint256 openPositions, uint256[3][LEVELS] calldata accPath)
        external
    {
        _beginDesert(account, cash, openPositions, accPath);
    }

    function registerDesertPart(uint256 account, PositionProof[] calldata positions) external {
        _addPositions(account, positions);
    }

    function finalizeDesertClaim(uint256 account) external returns (uint256) {
        return _registerDesert(account);
    }

    function _beginDesert(uint256 account, int256 cash, uint256 openPositions, uint256[3][LEVELS] calldata accPath)
        internal
    {
        require(frozen, "not frozen");
        require(!desertRegistered[account], "registered");
        require(desertProgress[account].owner == address(0), "claim already begun");
        require(account < 2 ** 15, "account");
        require(openPositions <= MAX_DESERT_POSITIONS, "too many positions");
        _verifyLeaf(_accountIndex(account), _accountLeaf(cash, msg.sender, openPositions), accPath);
        desertProgress[account] = DesertProgress(msg.sender, uint32(openPositions), 0, 0, cash);
        emit DesertClaimBegun(account, msg.sender, cash, openPositions);
    }

    function _addPositions(uint256 account, PositionProof[] calldata positions) internal {
        DesertProgress storage p = desertProgress[account];
        require(p.owner == msg.sender, "not the claim's owner");
        require(!desertRegistered[account], "registered");
        int256 equity = p.equity;
        uint256 next = p.nextMarket;
        for (uint256 i = 0; i < positions.length; i++) {
            uint256 m = positions[i].market;
            require(m < MAX_MARKETS, "market");
            require(m >= next, "markets must be strictly ascending");
            next = m + 1;
            require(positions[i].size != 0, "zero position");
            require(marketVerified[m], "verify market first");
            _verifyLeaf(_positionIndex(account, m), _positionLeaf(positions[i].size), positions[i].path);
            equity += positions[i].size * int256(provenMark[m]) * int256(provenQptl[m]);
        }
        uint256 counted = p.counted + positions.length;
        require(counted <= p.openPositions, "more positions than the account holds");
        p.counted = uint32(counted);
        p.nextMarket = uint32(next);
        p.equity = equity;
        if (positions.length > 0) emit DesertPositionsAdded(account, counted, equity);
    }

    function isProtocolAccount(uint256 account) public pure returns (bool) {
        return account == POOL_ACCOUNT || account >= NLPV_CRYPTO_ACCOUNT;
    }

    function _registerDesert(uint256 account) internal returns (uint256 claimAmt) {
        DesertProgress storage p = desertProgress[account];
        require(p.owner == msg.sender, "not the claim's owner");
        require(!desertRegistered[account], "registered");
        require(p.counted == p.openPositions, "positions missing");

        int256 equity = p.equity;
        claimAmt = equity > 0 ? uint256(equity) : 0;
        bool inWin = !desertFinalized && block.timestamp < freezeTime + DESERT_WINDOW;
        desertRegistered[account] = true;
        desertInWindow[account] = inWin;
        desertOwner[account] = msg.sender;
        desertClaim[account] = claimAmt;
        if (inWin && !isProtocolAccount(account)) totalDesertClaims += claimAmt;
        emit DesertClaimRegistered(account, msg.sender, claimAmt, inWin);
    }

    function finalizeDesert() external {
        require(frozen, "not frozen");
        require(!desertFinalized, "finalized");
        require(block.timestamp >= freezeTime + DESERT_WINDOW, "window open");
        uint256 bal = usdc.balanceOf(address(this));
        uint256 reserved = outstanding + pendingReclaims();
        uint256 vNet = bal > reserved ? bal - reserved : 0;
        if (totalDesertClaims == 0 || vNet >= totalDesertClaims) {
            desertHaircutE18 = 1e18;
            remainingUserObligation = totalDesertClaims;
            uint256 surplus = vNet - totalDesertClaims;
            uint256[6] memory order = [
                INSURANCE_ACCOUNT,
                NLPV_LIQUIDATOR_ACCOUNT,
                POOL_ACCOUNT,
                NLPV_CRYPTO_ACCOUNT,
                NLPV_TRADFI_ACCOUNT,
                FUNDING_POT_ACCOUNT
            ];
            for (uint256 i = 0; i < order.length; i++) {
                uint256 a = order[i];
                if (!desertRegistered[a] || !desertInWindow[a]) continue;
                uint256 pay = desertClaim[a] < surplus ? desertClaim[a] : surplus;
                surplus -= pay;
                protocolPayout[a] = pay;
                remainingProtocolObligation += pay;
                emit DesertProtocolPayout(a, pay);
            }
        } else {
            desertHaircutE18 = (vNet * 1e18) / totalDesertClaims;
            remainingUserObligation = (totalDesertClaims * desertHaircutE18) / 1e18;
        }
        desertFinalized = true;
        emit DesertFinalized(vNet, totalDesertClaims, desertHaircutE18);
    }

    function claimDesert(uint256 account) external nonReentrant returns (uint256 pay) {
        require(frozen && desertFinalized, "not finalized");
        require(desertRegistered[account], "not registered");
        require(!desertClaimed[account], "claimed");
        require(msg.sender == desertOwner[account], "not owner");
        desertClaimed[account] = true;

        uint256 c = desertClaim[account];
        uint256 bal = usdc.balanceOf(address(this));
        uint256 reserved = outstanding + pendingReclaims();
        uint256 avail = bal > reserved ? bal - reserved : 0;
        uint256 afterUsers = avail > remainingUserObligation ? avail - remainingUserObligation : 0;

        if (!desertInWindow[account]) {

            uint256 left = afterUsers > remainingProtocolObligation ? afterUsers - remainingProtocolObligation : 0;
            uint256 entitled = isProtocolAccount(account)
                ? (desertHaircutE18 == 1e18 ? c : 0)
                : (c * desertHaircutE18) / 1e18;
            pay = entitled < left ? entitled : left;
        } else if (isProtocolAccount(account)) {
            uint256 alloc = protocolPayout[account];
            pay = alloc < afterUsers ? alloc : afterUsers;
            remainingProtocolObligation -= alloc;
        } else {
            pay = (c * desertHaircutE18) / 1e18;
            if (pay > avail) pay = avail;
            remainingUserObligation = remainingUserObligation > pay ? remainingUserObligation - pay : 0;
        }
        if (pay > 0) {
            _safeTransfer(address(usdc), msg.sender, pay);
        }
        emit DesertClaimed(account, msg.sender, pay);
    }
}

interface IRollup {
    function root() external view returns (uint256);
    function regsHash() external view returns (uint256);
    function inbox() external view returns (uint256);
    function outbox() external view returns (uint256);
    function batches() external view returns (uint256);
    function vault() external view returns (address);
    function proverCount() external view returns (uint256);
    function adopt(address previous) external;
}
