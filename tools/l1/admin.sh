#!/usr/bin/env bash

set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
export PATH="$HOME/.foundry/bin:$PATH"
usage() { echo "usage: admin.sh {queue|execute|cancel|status} PARAM VALUE [DATA] or admin.sh call ACTION {vault|rollup} SIGNATURE [ARGS...]" >&2; exit 1; }
govern() {
  local -a signer
  if [[ -n "${GOV_PK:-}" ]]; then
    signer=(--private-key "$GOV_PK")
  elif [[ "$RPC" =~ ^http://(127[.]0[.]0[.]1|localhost)(:[0-9]+)?/?$ && "$(cast chain-id --rpc-url "$RPC")" == "31337" ]]; then
    signer=(--unlocked --from 0x70997970C51812dc3A010C7d01b50e0d17dc79C8)
  else
    echo "Set GOV_PK explicitly outside a loopback Anvil demo" >&2
    exit 1
  fi
  cast send --rpc-url "$RPC" "${signer[@]}" "$@"
}
[[ $# -ge 1 ]] || usage

load() {
  [[ -f "$DATA/l1.json" ]] || { echo "no $DATA/l1.json: is this exchange deployed on L1?"; exit 1; }
  field() { sed -n "s/.*\"$1\": \"\([^\"]*\)\".*/\1/p" "$DATA/l1.json" | head -1; }
  RPC="$(field rpc)"
  VAULT="$(field vault)"
  ROLLUP="$(field rollup)"
}
num() { awk '{print $1}'; }
latest() { cast block latest --rpc-url "$RPC" --field timestamp; }

act() {
  local action="$1" target="$2" cd="$3" label="$4" id eta now grace
  id="$(cast call --rpc-url "$RPC" "$target" "callId(bytes)(bytes32)" "$cd")"
  eta="$(cast call --rpc-url "$RPC" "$target" "queuedEta(bytes32)(uint256)" "$id" | num)"
  grace="$(cast call --rpc-url "$RPC" "$target" "GRACE_PERIOD()(uint256)" | num)"
  now="$(latest)"
  case "$action" in
    queue)
      govern "$target" "queue(bytes)" "$cd" > /dev/null
      eta="$(cast call --rpc-url "$RPC" "$target" "queuedEta(bytes32)(uint256)" "$id" | num)"
      now="$(latest)"
      echo "queued $label (id $id); execute at or after L1 time $eta ($((eta - now)) s from now), before $((eta + grace))";;
    execute)
      if [[ "$eta" == "0" ]]; then echo "$label is not queued"; exit 1; fi
      if (( now < eta )); then echo "$label: $((eta - now)) s left on the timelock (L1 time $now, eta $eta)"; exit 1; fi
      if (( now > eta + grace )); then echo "$label: expired at $((eta + grace)); queue it again"; exit 1; fi
      govern "$target" "execute(bytes)" "$cd" > /dev/null
      echo "executed $label";;
    cancel)
      govern "$target" "cancel(bytes32)" "$id" > /dev/null
      echo "cancelled $label";;
    status)
      if [[ "$eta" == "0" ]]; then echo "$label: not queued"
      elif (( now < eta )); then echo "$label: queued, $((eta - now)) s left (eta $eta)"
      elif (( now > eta + grace )); then echo "$label: expired (eta $eta, grace ended $((eta + grace)), L1 time $now); queue it again"
      else echo "$label: ready to execute until $((eta + grace)) (eta $eta, L1 time $now)"; fi;;
    *) usage;;
  esac
}

case "$1" in
  call)
    [[ $# -ge 4 ]] || usage
    DATA="${DATA:-$ROOT/data/node}"; load
    ACTION="$2"; WHO="$3"; SIG="$4"; shift 4
    case "$WHO" in vault) TARGET="$VAULT";; rollup) TARGET="$ROLLUP";; *) usage;; esac
    act "$ACTION" "$TARGET" "$(cast calldata "$SIG" "$@")" "$WHO.$SIG $*";;
  revoke-prover)
    [[ $# -ge 2 ]] || usage
    DATA="${DATA:-$ROOT/data/node}"; load
    govern "$ROLLUP" "revokeProver(address)" "$2" > /dev/null
    echo "revoked prover $2 (rollup $ROLLUP); provers left: $(cast call --rpc-url "$RPC" "$ROLLUP" "proverCount()(uint256)" | num)";;
  permissionless-off)
    DATA="${DATA:-$ROOT/data/node}"; load
    govern "$ROLLUP" "setPermissionless(bool)" false > /dev/null
    echo "proof submission is limited to allowlisted provers (rollup $ROLLUP)";;
  accept-governance)
    DATA="${DATA:-$ROOT/data/node}"; load
    govern "$VAULT" "acceptGovernance()" > /dev/null
    echo "governance is now $(cast call --rpc-url "$RPC" "$VAULT" "governance()(address)") (epoch $(cast call --rpc-url "$RPC" "$VAULT" "governanceEpoch()(uint256)" | num))";;
  queue|execute|cancel|status)
    PARAM="${2:?usage: admin.sh $1 PARAM VALUE [DATA]}"
    VALUE="${3:?usage: admin.sh $1 PARAM VALUE [DATA]}"
    DATA="${4:-${DATA:-$ROOT/data/node}}"; load
    act "$1" "$VAULT" "$(cast calldata "admin(uint32,uint256)" "$PARAM" "$VALUE")" "admin parameter $PARAM = $VALUE";;
  [0-9]*)
    PARAM="$1"; VALUE="${2:?usage: admin.sh PARAM VALUE [DATA]}"
    DATA="${3:-${DATA:-$ROOT/data/node}}"; load
    act queue "$VAULT" "$(cast calldata "admin(uint32,uint256)" "$PARAM" "$VALUE")" "admin parameter $PARAM = $VALUE";;
  *) usage;;
esac
