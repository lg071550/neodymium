#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if command -v python3 >/dev/null 2>&1; then
  exec python3 tools/build_web.py "$@"
fi
exec python tools/build_web.py "$@"
