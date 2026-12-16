#!/usr/bin/env bash

set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DATA="${DATA:-$ROOT/data/node}"
BIN="${CARGO_TARGET_DIR:-$ROOT/target}/release"
if [[ "$OSTYPE" == msys* ]]; then
  BIN="${BIN//\\//}"
  DATA="${DATA//\\//}"
fi
export PATH="$HOME/.foundry/bin:$PATH"
cd "$ROOT"
[[ "$DATA" == /* || "$DATA" =~ ^[A-Za-z]:/ ]] || DATA="$ROOT/$DATA"
PY=python
command -v python >/dev/null || PY=python3
"$PY" tools/demo_process.py idle "$DATA"
for port in 8080 3000; do
  if curl --max-time 1 -s -o /dev/null "http://127.0.0.1:$port/"; then
    echo "Port $port is in use. Stop the existing service first." >&2
    exit 1
  fi
done

if [[ "${1:-}" == "--fresh" && -e "$DATA" ]]; then
  if [[ "$DATA" != "$ROOT/data/node" || -L "$DATA" || -L "$ROOT/data" ]]; then
    echo "For a custom data directory, set DATA to a new empty directory."
    exit 1
  fi
  backup="$ROOT/data/node-$(date +%Y%m%d-%H%M%S)"
  [[ ! -e "$backup" ]] || exit 1
  mv -- "$DATA" "$backup"
  echo "Previous local node preserved in $backup"
fi

PROVER="${PROVER:-1}"
ORACLE="${ORACLE:-external}"
case "$ORACLE" in external|inproc|sim) ;; *) echo "Use ORACLE=external, inproc or sim" >&2; exit 1 ;; esac
FLOW_PROFILE="${FLOW_PROFILE:-stress}"
FLOW_ARGS=()
case "$FLOW_PROFILE" in
  paced)
    [[ "$PROVER" == "1" ]] || { echo "Paced flow requires PROVER=1" >&2; exit 1; }
    FLOW_ARGS+=(--paced) ;;
  stress)
    if [[ "$PROVER" == "1" ]]; then
      echo "Unrestricted synthetic flow. Monitor lag_entries at /v1/proofs."
    fi ;;
  *) echo "Use FLOW_PROFILE=paced or stress" >&2; exit 1 ;;
esac
if [[ -n "${FLOW_MARKET:-}" ]]; then
  [[ "$FLOW_MARKET" =~ ^[1-9][0-9]*$ ]] || { echo "FLOW_MARKET requires a market ID" >&2; exit 1; }
  FLOW_ARGS+=(--market "$FLOW_MARKET")
fi

NEED=(neodymium-node nd-mm nd-fullnode nd-frontend settle-verifier nd-prover)
[[ "$ORACLE" == "external" ]] && NEED+=(nd-oracle)
[[ "${FLOW:-1}" != "0" ]] && NEED+=(nd-flow)

PKGS=(-p nd-server -p nd-mm -p nd-settle)
cargo build --locked --release ${BUILD_JOBS:+-j "$BUILD_JOBS"} "${PKGS[@]}" --bins
for b in "${NEED[@]}"; do [[ -x "$BIN/$b" || -x "$BIN/$b.exe" ]] || { echo "missing $BIN/$b"; exit 1; }; done
[[ -f web/build/ui.js && -f web/pkg/nd_wasm.js ]] || { echo "web UI not built: run bash web/build.sh (needs Emscripten)"; exit 1; }
mkdir -p "$DATA/logs"
L="$DATA/logs"

KEY_DIR="$DATA/settle-keys"
if [[ -f "$DATA/l1.json" ]]; then
  if grep -q '"provisional"' "$DATA/l1.json"; then
    echo "The deployment of $DATA did not finish (see $L/deploy.log). Use a new empty DATA directory." >&2
    exit 1
  fi
  if [[ ! -d "$KEY_DIR" ]]; then KEY_DIR="$ROOT/target/settle-keys"; fi
  if [[ "$PROVER" == "1" ]]; then
    if grep -Eq '"settlement_version"[[:space:]]*:[[:space:]]*16' "$DATA/l1.json"; then
      keys=("$("$BIN/nd-prover" --stream --key-prefix).pk")
    else
      prefix="$("$BIN/nd-prover" --key-prefix)"
      keys=("$prefix-full-dev-k8.pk" "$prefix-quote-k8.pk")
    fi
    for key in "${keys[@]}"; do
      file="$KEY_DIR/$key"
      if [[ ! -s "$file" ]]; then
        echo "Missing $file for this deployment. Preserve old keys. Use a new empty DATA directory for the current circuit." >&2
        exit 1
      fi
    done
  fi
fi

started=()
start() {
  "$PY" tools/demo_process.py start "$DATA" "$@"
  started+=("$1")
}
wait_for() { for _ in $(seq 1 "${START_ATTEMPTS:-240}"); do curl --max-time 2 -s -o /dev/null "$1" && return 0; sleep 0.5; done; echo "$2 did not start (see $L)"; exit 1; }
trap '"$PY" tools/demo_process.py stop "$DATA"' EXIT

if [[ -f "$DATA/genesis.bin" && -f "$DATA/l1.json" && ! -f "$DATA/anvil-state.json" ]] && ! curl -s -o /dev/null http://127.0.0.1:8545; then
  echo "the exchange in $DATA was deployed on a chain that is no longer running: use --fresh"; exit 1
fi
if ! curl -s -o /dev/null http://127.0.0.1:8545; then
  chain_args=()
  if [[ -f "$DATA/anvil-state.json" ]]; then chain_args+=(--load-state "$DATA/anvil-state.json"); fi
  start anvil anvil --host 127.0.0.1 --port 8545 "${chain_args[@]}"
  wait_for http://127.0.0.1:8545 anvil
fi

if [[ ! -f "$DATA/l1.json" ]]; then
  LOCAL_DEMO=1 NODE_PROFILE=dev bash tools/l1/deploy.sh "$DATA" > "$L/deploy.log"
  tail -1 "$L/deploy.log"
fi

if [[ "$ORACLE" == "external" ]]; then
  start node "$BIN/neodymium-node" --data "$DATA" --port 8080 --profile dev --oracle external
  wait_for http://127.0.0.1:8080/v1/markets node

  start oracle "$BIN/nd-oracle" --node http://127.0.0.1:8080 --data "$DATA"
else
  feed=live
  [[ "$ORACLE" == sim ]] && feed=sim
  start node "$BIN/neodymium-node" --data "$DATA" --port 8080 --profile dev --oracle "$feed"
  wait_for http://127.0.0.1:8080/v1/markets node
fi

ND_DEV_TOKEN="$(cat "$DATA/dev-token" 2>/dev/null || true)"
export ND_DEV_TOKEN
if [[ "$PROVER" == "1" ]]; then start prover "$BIN/nd-prover" --node http://127.0.0.1:8080 --data "$DATA" --workers "${PROVER_WORKERS:-1}" --dev --keys-dir "$KEY_DIR"; fi
start fullnode "$BIN/nd-fullnode" --node http://127.0.0.1:8080 --l1 "$DATA/l1.json"

"$PY" tools/demo_process.py ready "$DATA" "${started[@]}"
start mm "$BIN/nd-mm" --node http://127.0.0.1:8080 --data "$DATA" "${FLOW_ARGS[@]}"
if [[ "${FLOW:-1}" != "0" ]]; then start flow "$BIN/nd-flow" --node http://127.0.0.1:8080 --data "$DATA" --rate "${FLOW_RATE:-1}" --pool "${FLOW_POOL:-30000000}" "${FLOW_ARGS[@]}"; fi
start frontend "$BIN/nd-frontend" --port 3000 --web web --data "$DATA" --node http://127.0.0.1:8080
wait_for http://127.0.0.1:3000/ frontend
"$PY" tools/demo_process.py ready "$DATA" "${started[@]}"
trap - EXIT

cat <<MSG
Neodymium is up (dev profile).
  trade:        http://127.0.0.1:3000          (Chrome or Edge, WebGPU)
  node API:     http://127.0.0.1:8080/v1/markets   status: /v1/status   oracle sources: /v1/oracle
  local L1:     http://127.0.0.1:8545          contracts: $DATA/l1.json
  simulation:   $FLOW_PROFILE, market ${FLOW_MARKET:-all}, oracle $ORACLE, retail ${FLOW:-1}
  prover:       nd-prover $([[ "$PROVER" == "1" ]] && echo on || echo OFF)
  logs:         $L  (prover.log shows each batch verified on L1; fullnode.log the replica and L1 inbox checks)
  stop:         DATA="$DATA" bash tools/down.sh
MSG
