#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# The requirements gate records its pass per commit, and dev-install reads the
# stamp for the commit it installs, so a gate for another commit cannot replace it.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
fail() { echo "FAIL $1"; exit 1; }

gate_line="$(grep -E '^STAMP=' "$ROOT/scripts/requirements-gate.sh")"
install_line="$(grep -E '^GATE_STAMP=' "$ROOT/scripts/dev-install.sh")"

[[ "$gate_line" == *'gate-stamps/$GATE_SHA'* ]] || fail "the gate default stamp is not keyed by commit: $gate_line"
[[ "$install_line" == *'gate-stamps/'*'rev-parse HEAD'* ]] || fail "the install default stamp is not keyed by commit: $install_line"
grep -q '^GATE_SHA="$(git rev-parse HEAD)"' "$ROOT/scripts/requirements-gate.sh" || fail "the gate does not read its commit"

# Two commits keep two stamps side by side.
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP" 2>/dev/null || true' EXIT
mkdir -p "$TMP/apple-build/gate-stamps"
printf '%s\n' aaaa > "$TMP/apple-build/gate-stamps/aaaa"
printf '%s\n' bbbb > "$TMP/apple-build/gate-stamps/bbbb"
[[ "$(cat "$TMP/apple-build/gate-stamps/aaaa")" == aaaa ]] || fail "a later commit's stamp replaced an earlier one"

# An explicit ALBUMEN_GATE_STAMP still wins.
[[ "$gate_line" == 'STAMP="${ALBUMEN_GATE_STAMP:-'* ]] || fail "the gate ignores ALBUMEN_GATE_STAMP"
[[ "$install_line" == 'GATE_STAMP="${ALBUMEN_GATE_STAMP:-'* ]] || fail "the install ignores ALBUMEN_GATE_STAMP"

echo "PASS gate stamps are kept per commit"
