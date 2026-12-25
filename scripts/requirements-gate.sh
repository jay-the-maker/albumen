#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Run every automated requirement check. Exit nonzero if any check fails.
# On success, record the commit so a device install can confirm the gate passed for it.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
STAMP="${ALBUMEN_GATE_STAMP:-$RUNS/apple-build/requirements-gate.stamp}"
export PATH="$HOME/.cargo/bin:$HOME/albumen/rust/bin:$PATH"
FAILED=0
pass() { echo "GATE PASS $1"; }
fail() { echo "GATE FAIL $1"; FAILED=1; }

echo "== R2: python3 scripts/check-dest-writes.py"
if python3 scripts/check-dest-writes.py; then pass "R2 check-dest-writes.py"; else fail "R2 check-dest-writes.py"; fi

echo "== R3: cargo test -p albumen-mcp --test fingerprint_index"
if cargo test -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" --test fingerprint_index; then pass "R3 fingerprint_index"; else fail "R3 fingerprint_index"; fi

echo "== cargo test -p albumen-mcp --locked"
if cargo test -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo"; then pass "cargo test albumen-mcp"; else fail "cargo test albumen-mcp"; fi

echo "== swift test (mobile/macos)"
if (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles"); then pass "swift test"; else fail "swift test"; fi

echo "== device roles model"
cargo build -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" || fail "build albumen-mcp"
if python3 scripts/device-roles-model.py "$RUNS/wt-cargo/debug/albumen-mcp" "${ALBUMEN_MODEL_SEED:-20261224}"; then pass "device-roles model"; else fail "device-roles model"; fi

echo "== R8: archive Mac restarts its library server"
if bash scripts/check-archive-server.sh; then pass "R8 archive server restart"; else fail "R8 archive server restart"; fi

echo "== simulator UITest: Devices & Roles online, offline, online again"
if bash scripts/check-roles-uitest.sh; then pass "roles UITest"; else fail "roles UITest"; fi

if [[ "$FAILED" -ne 0 ]]; then
  echo "REQUIREMENTS GATE FAILED"
  exit 1
fi
SHA="$(git rev-parse HEAD)"
if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
  SHA="$SHA+dirty"
fi
mkdir -p "$(dirname "$STAMP")"
printf '%s\n' "$SHA" > "$STAMP"
echo "REQUIREMENTS GATE PASSED $SHA"
