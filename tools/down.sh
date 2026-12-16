#!/usr/bin/env bash

set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
DATA="${DATA:-$ROOT/data/node}"
PY=python
command -v python >/dev/null || PY=python3
"$PY" tools/demo_process.py stop "$DATA"
echo "Stopped tracked services for $DATA"
