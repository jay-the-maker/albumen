#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Same-network backup soak for the iPhone app. See ios-same-network-backup-soak.py.
#   scripts/ios-same-network-backup-soak.sh [--mode fast|full] [...]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
if [[ "$(uname -s)" != "Darwin" ]] || ! command -v xcrun >/dev/null 2>&1; then
  echo "the same-network backup soak needs macOS with Xcode simulators" >&2
  exit 1
fi
export PATH="$HOME/.cargo/bin:$HOME/albumen/rust/bin:/opt/homebrew/bin:$PATH"
MCP="${ALBUMEN_SOAK_MCP:-}"
if [[ -z "$MCP" ]]; then
  (cd "$ROOT" && cargo build -q -p albumen-mcp --locked --target-dir "$RUNS/backup-soak-cargo")
  MCP="$RUNS/backup-soak-cargo/debug/albumen-mcp"
fi
exec python3 "$ROOT/scripts/ios-same-network-backup-soak.py" --mcp "$MCP" "$@"
