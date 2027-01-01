#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Build the albumen-mcp test binaries once, then run those binaries at the same time.
# Every test binary that cargo test would run is still run. Doctests run afterwards.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
TARGET="${1:-$RUNS/wt-cargo}"
JOBS="${ALBUMEN_GATE_CARGO_JOBS:-6}"
export PATH="$HOME/.cargo/bin:$HOME/albumen/rust/bin:$PATH"
LIST="$RUNS/gate-cargo-bins.txt"
LOGDIR="$RUNS/gate-cargo-bins"
mkdir -p "$LOGDIR"
if ! cargo test -q -p albumen-mcp --locked --target-dir "$TARGET" --no-run --message-format=json >"$RUNS/gate-cargo-norun.json" 2>"$RUNS/gate-cargo-norun.err"; then
  echo "cargo test --no-run failed"
  tail -30 "$RUNS/gate-cargo-norun.err"
  exit 1
fi
python3 - "$RUNS/gate-cargo-norun.json" >"$LIST" <<'PY'
import json, sys
seen = []
for line in open(sys.argv[1]):
    line = line.strip()
    if not line.startswith("{"):
        continue
    try:
        msg = json.loads(line)
    except json.JSONDecodeError:
        continue
    if msg.get("reason") == "compiler-artifact" and msg.get("profile", {}).get("test") and msg.get("executable"):
        exe = msg["executable"]
        if exe not in seen:
            seen.append(exe)
for exe in seen:
    print(exe)
PY
COUNT="$(wc -l < "$LIST" | tr -d ' ')"
if [[ "$COUNT" -lt 1 ]]; then
  echo "no albumen-mcp test binaries were built"
  exit 1
fi
echo "Running $COUNT albumen-mcp test binaries, up to $JOBS at a time"
RC=0
run_one() {
  local exe="$1"
  local name
  name="$(basename "$exe")"
  if "$exe" --quiet >"$LOGDIR/$name.log" 2>&1; then
    echo "BIN PASS $name"
  else
    echo "BIN FAIL $name"
    tail -20 "$LOGDIR/$name.log"
    return 1
  fi
}
export -f run_one
export LOGDIR
if ! xargs -P "$JOBS" -n 1 bash -c 'run_one "$1"' _ < "$LIST"; then
  RC=1
fi
if ! cargo test -q -p albumen-mcp --locked --target-dir "$TARGET" --doc; then
  echo "albumen-mcp doctests failed"
  RC=1
fi
exit "$RC"
