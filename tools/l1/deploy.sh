#!/usr/bin/env bash

set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BIN="${CARGO_TARGET_DIR:-$ROOT/target}/release"
if [[ "$OSTYPE" == msys* ]]; then BIN="${BIN//\\//}"; fi
[[ "$BIN" == /* || "$BIN" =~ ^[A-Za-z]:/ ]] || BIN="$PWD/$BIN"
DATA_ARG="${1:-}"
DATA="${DATA_ARG:-$ROOT/data/node}"
export PATH="$HOME/.foundry/bin:$PATH"
RPC="${RPC:-http://127.0.0.1:8545}"
CHAIN_ID="$(cast chain-id --rpc-url "$RPC")"
if [[ "$CHAIN_ID" != "31337" ]]; then
  missing=()
  for v in DEPLOYER_PK OPERATOR GOVERNANCE PROVER_ADDRESS USDC VK_HASH QUOTE_VK_HASH; do [[ -n "${!v:-}" ]] || missing+=("$v"); done
  if (( ${#missing[@]} )); then
    echo "chain $CHAIN_ID is not local: set ${missing[*]} explicitly (no anvil defaults, no TestUSDC)" >&2
    exit 1
  fi
  if [[ -z "$DATA_ARG" ]]; then
    echo "chain $CHAIN_ID is not local: name the data directory (bash tools/l1/deploy.sh DATA); the default, data/node, is the local demo's" >&2
    exit 1
  fi
  if [[ -e "$DATA/genesis.bin" ]]; then
    echo "chain $CHAIN_ID is not local: $DATA already holds a genesis; a deployment creates its own (the genesis binds owner signatures to this run's Vault, and a leftover one may be a dev genesis)" >&2
    exit 1
  fi
fi
PK="${DEPLOYER_PK:-${PK:-}}"
if [[ -n "$PK" ]]; then
  SIGNER=(--private-key "$PK")
elif [[ "$CHAIN_ID" == "31337" && "$RPC" =~ ^http://(127[.]0[.]0[.]1|localhost)(:[0-9]+)?/?$ ]]; then
  SIGNER=(--unlocked --from 0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266)
else
  echo "Set DEPLOYER_PK explicitly outside a loopback Anvil demo" >&2
  exit 1
fi
OPERATOR="${OPERATOR:-0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266}"
GOVERNANCE="${GOVERNANCE:-0x70997970C51812dc3A010C7d01b50e0d17dc79C8}"

PROVER="${PROVER_ADDRESS:-0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC}"
PROVER2="${PROVER2_ADDRESS:-}"
if [[ "${LOCAL_DEMO:-0}" == "1" ]]; then DEF_FORCE=300; DEF_ADMIN=600; DEF_MIN=0; else DEF_FORCE=259200; DEF_ADMIN=604800; DEF_MIN=1000000; fi
FORCE_DELAY="${FORCE_DELAY:-$DEF_FORCE}"
ADMIN_DELAY="${ADMIN_DELAY:-$DEF_ADMIN}"
MIN_DEPOSIT="${MIN_DEPOSIT:-$DEF_MIN}"
if [[ "$CHAIN_ID" != "31337" ]]; then
  if [[ "$FORCE_DELAY" -lt 86400 || "$ADMIN_DELAY" -lt $((2 * FORCE_DELAY + 86400)) ]]; then
    echo "chain $CHAIN_ID is not local: FORCE_DELAY must be at least 1 day and ADMIN_DELAY at least 2 * FORCE_DELAY + 1 day (a full exit is two rounds of forced messages)" >&2
    exit 1
  fi
  if [[ "$MIN_DEPOSIT" -lt 1 ]]; then
    echo "chain $CHAIN_ID is not local: MIN_DEPOSIT must be above 0 (it makes inbox spam and new accounts cost money)" >&2
    exit 1
  fi

  ANVIL=" 0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266 0x70997970c51812dc3a010c7d01b50e0d17dc79c8 0x3c44cdddb6a900fa2b585dd299e03d12fa4293bc
    0x90f79bf6eb2c4f870365e785982e1f101e93b906 0x15d34aaf54267db7d7c367839aaf71a00a2c6a65 0x9965507d1a55bcc2695c58ba16fb37d819b0a4dc
    0x976ea74026e726554db657fa54763abd0c3a0aa9 0x14dc79964da2c08b23698b3d3cc7ca32193d9955 0x23618e81e3f5cdf7f54c3d65f7fbc0abf5b21e8f
    0xa0ee7a142d267c1f36714e4a8f75612f20a79720 "
  ANVIL="$(tr -s ' \n' '  ' <<< "$ANVIL")"
  for pair in "the deployer key:$(cast wallet address --private-key "$PK")" "OPERATOR:$OPERATOR" "GOVERNANCE:$GOVERNANCE" \
              "PROVER_ADDRESS:$PROVER" "PROVER2_ADDRESS:$PROVER2"; do
    addr="$(tr '[:upper:]' '[:lower:]' <<< "${pair#*:}")"
    if [[ -n "$addr" && "$ANVIL" == *" $addr "* ]]; then
      echo "chain $CHAIN_ID is not local: ${pair%%:*} is a well-known anvil account ($addr) whose private key is public" >&2
      exit 1
    fi
  done
fi
SETTLEMENT_VERSION=15
if [[ "${LOCAL_DEMO:-0}" == "1" ]]; then
  [[ "$CHAIN_ID" == "31337" ]] || { echo "local demo requires chain 31337" >&2; exit 1; }
  [[ "$DATA" == /* || "$DATA" =~ ^[A-Za-z]:/ ]] || DATA="$PWD/$DATA"
  mkdir -p "$ROOT/target"
  STAGE="$(mktemp -d "$ROOT/target/demo-contracts.XXXXXXXX")"
  mkdir -p "$STAGE/src"
  cp "$ROOT/contracts/foundry.toml" "$STAGE/"
  cp "$ROOT"/contracts/src/*.sol "$STAGE/src/"
  if [[ "${ND_SETTLEMENT:-stream}" == "stream" && "${NODE_PROFILE:-dev}" == "dev" ]]; then
    SETTLEMENT_VERSION=16
    "$BIN/settle-verifier" --dev --stream --out "$STAGE" --keys-dir "$DATA/settle-keys"
  else
    "$BIN/settle-verifier" --dev --with-quote --out "$STAGE" --keys-dir "$DATA/settle-keys"
  fi
  cd "$STAGE"
else
  cd "$ROOT/contracts"
fi
deploy() { forge create --rpc-url "$RPC" "${SIGNER[@]}" --broadcast "$@" | awk '/Deployed to:/ {print $3}'; }
send() { cast send --rpc-url "$RPC" "${SIGNER[@]}" "$@" > /dev/null; }
call() { cast call --rpc-url "$RPC" "$@"; }

NODE_PROFILE="${NODE_PROFILE:-$([[ "${LOCAL_DEMO:-0}" == "1" ]] && echo dev || echo prod)}"
if [[ "$SETTLEMENT_VERSION" == 16 ]]; then
  parts=""
  for file in vk-*.hex; do
    part=$(deploy src/StreamProof.sol:StreamKeyPart --constructor-args "$(cat "$file")")
    [[ -n "$part" ]] || { echo "Stream key fragment deployment failed" >&2; exit 1; }
    parts="${parts:+$parts,}$part"
  done
  VERIFIER=$(deploy src/StreamProof.sol:StreamProof --constructor-args "[$parts]" "$(cat vk.hash)")
elif [[ "$NODE_PROFILE" == "dev" ]]; then
  [[ "$CHAIN_ID" == "31337" ]] || { echo "the dev profile is for the local chain only" >&2; exit 1; }
  [[ -f src/dev/SettlementVerifierDev.sol ]] || { echo "no dev verifier: cargo run --release -p nd-settle --bin settle-verifier -- --dev" >&2; exit 1; }
  VERIFIER=$(deploy src/dev/SettlementVerifierDev.sol:SettlementVerifierDev)
else
  VERIFIER=$(deploy src/SettlementVerifier.sol:SettlementVerifier)
fi
if [[ "$SETTLEMENT_VERSION" == 15 ]]; then QVERIFIER=$(deploy src/QuoteVerifier.sol:QuoteVerifier); fi
INSECURE=false
if [[ "$SETTLEMENT_VERSION" == 16 || "$(call "$VERIFIER" "insecureSetup()(bool)")" == "true" || "$(call "$QVERIFIER" "insecureSetup()(bool)")" == "true" ]]; then
  INSECURE=true
fi
if [[ "$CHAIN_ID" != "31337" && "$INSECURE" == "true" ]]; then
  echo "chain $CHAIN_ID is not local: refusing verifiers whose keys come from an insecure setup" >&2
  exit 1
fi
if [[ -z "${USDC:-}" ]]; then
  USDC=$(deploy src/TestUSDC.sol:TestUSDC)
elif [[ "$(cast code --rpc-url "$RPC" "$USDC")" == "0x" ]]; then
  echo "USDC $USDC has no code on chain $CHAIN_ID" >&2
  exit 1
fi
VAULT_OUT=$(forge create --rpc-url "$RPC" "${SIGNER[@]}" --broadcast src/Vault.sol:Vault   --constructor-args "$USDC" "$OPERATOR" "$GOVERNANCE" "$FORCE_DELAY" "$ADMIN_DELAY" "$MIN_DEPOSIT")
VAULT=$(awk '/Deployed to:/ {print $3}' <<< "$VAULT_OUT")
VAULT_TX=$(awk '/Transaction hash:/ {print $3}' <<< "$VAULT_OUT")
[[ -n "$VAULT" && -n "$VAULT_TX" ]] || { echo "Vault deployment failed: $VAULT_OUT" >&2; exit 1; }

DEPLOY_BLOCK=$(cast to-dec "$(cast receipt --rpc-url "$RPC" "$VAULT_TX" blockNumber)")
if [[ "$SETTLEMENT_VERSION" == 16 ]]; then
  POSEIDON=$(call "$VAULT" "poseidon()(address)")
  QVERIFIER=$(deploy src/StreamMachine.sol:StreamMachine --constructor-args "$POSEIDON")
fi
VK_HASH="${VK_HASH:-$(call "$VERIFIER" "vkHash()(bytes32)")}"
QUOTE_VK_HASH="${QUOTE_VK_HASH:-$(call "$QVERIFIER" "vkHash()(bytes32)")}"

if [[ ! -f "$DATA/genesis.bin" ]]; then
  mkdir -p "$DATA"
  cat > "$DATA/l1.json" <<JSON
{ "rpc": "$RPC", "chain_id": $CHAIN_ID, "usdc": "$USDC", "vault": "$VAULT", "governance": "$GOVERNANCE", "operator": "$OPERATOR", "provisional": true }
JSON
  INIT_LOG="$("$BIN/neodymium-node" --data "$DATA" --profile "$NODE_PROFILE" --init ${NODE_INIT_ARGS:-} 2>&1)" || {
    echo "$INIT_LOG" >&2
    echo "creating the exchange in $DATA failed" >&2
    rm -f "$DATA/l1.json"
    exit 1
  }
  echo "$INIT_LOG" >&2

  if [[ "$CHAIN_ID" != "31337" && "$INIT_LOG" != *"(dev mode false, pool seed 0,"* ]]; then
    echo "chain $CHAIN_ID is not local: the new genesis in $DATA does not report dev mode off and no pool seed; no Rollup is deployed at it" >&2
    rm -f "$DATA/l1.json"
    exit 1
  fi
fi
if [[ "$SETTLEMENT_VERSION" == 16 ]]; then
  read -r GROOT GREGS < <("$BIN/nd-prover" --stream --genesis --data "$DATA")
  ROLLUP=$(deploy src/StreamRollup.sol:StreamRollup --constructor-args "$VERIFIER" "$QVERIFIER" "$VAULT" "$GROOT" "$GREGS" "$VK_HASH" "$QUOTE_VK_HASH")
else
read -r GROOT GREGS < <("$BIN/nd-prover" --genesis --data "$DATA")

ROLLUP=$(deploy src/Rollup.sol:Rollup --constructor-args "$VERIFIER" "$QVERIFIER" "$VAULT" "$GROOT" "$GREGS" 0 0 0 "$VK_HASH" "$QUOTE_VK_HASH")
fi

send "$ROLLUP" "setProver(address,bool)" "$PROVER" true
if [[ -n "$PROVER2" ]]; then send "$ROLLUP" "setProver(address,bool)" "$PROVER2" true; fi
send "$VAULT" "setRollup(address)" "$ROLLUP"

send "$VAULT" "admin(uint32,uint256)" 16 "${POOL_BRAKE_BPS:-2000}"
send "$VAULT" "finishSetup()"
P2_JSON=""
if [[ -n "$PROVER2" ]]; then P2_JSON=", \"prover2\": \"$PROVER2\""; fi
mkdir -p "$DATA"
cat > "$DATA/l1.json" <<JSON
{ "rpc": "$RPC", "chain_id": $CHAIN_ID, "usdc": "$USDC", "vault": "$VAULT", "rollup": "$ROLLUP", "verifier": "$VERIFIER", "quote_verifier": "$QVERIFIER",
  "operator": "$OPERATOR", "governance": "$GOVERNANCE", "prover": "$PROVER"$P2_JSON,
  "settlement_version": $SETTLEMENT_VERSION, "deploy_block": $DEPLOY_BLOCK, "force_delay": $FORCE_DELAY, "admin_delay": $ADMIN_DELAY, "min_deposit": $MIN_DEPOSIT, "vk_hash": "$VK_HASH", "quote_vk_hash": "$QUOTE_VK_HASH", "insecure_setup": $INSECURE }
JSON
echo "deployed on chain $CHAIN_ID: USDC $USDC, Vault $VAULT, SettlementVerifier $VERIFIER, QuoteVerifier $QVERIFIER, Rollup $ROLLUP"
echo "governance $GOVERNANCE, operator $OPERATOR, prover $PROVER${PROVER2:+, backup prover $PROVER2}; FORCE_DELAY ${FORCE_DELAY}s, ADMIN_DELAY ${ADMIN_DELAY}s, MIN_DEPOSIT $MIN_DEPOSIT; insecure setup: $INSECURE"
echo "wrote $DATA/l1.json"
