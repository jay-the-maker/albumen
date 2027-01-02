#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# OTA publishing accepts only the requirements-gate pass for its own commit.
# Nothing is built or published: a passing stamp check stops at the missing
# development team, before any export.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
fail() { echo "FAIL $1"; exit 1; }
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP" 2>/dev/null || true' EXIT
mkdir -p "$TMP/repo/scripts" "$TMP/runs/apple-build/gate-stamps"
cp "$ROOT/scripts/ota-publish.sh" "$ROOT/scripts/mac-lock.sh" "$TMP/repo/scripts/"
cd "$TMP/repo"
git init -q
git -c user.name=Test -c user.email=test@example.invalid add .
git -c user.name=Test -c user.email=test@example.invalid -c commit.gpgsign=false commit -qm first
first="$(git rev-parse HEAD)"
git -c user.name=Test -c user.email=test@example.invalid -c commit.gpgsign=false commit -q --allow-empty -m second
second="$(git rev-parse HEAD)"
: > "$TMP/config"

run() {
  set +e
  output="$(env -u ALBUMEN_GATE_STAMP -u DEVELOPMENT_TEAM -u ALBUMEN_MAC_LOCK_HELD \
    ALBUMEN_RUNS="$TMP/runs" ALBUMEN_MAC_LOCK="$TMP/lock" ALBUMEN_MAC_LOCK_TIMEOUT=5 \
    ALBUMEN_DEV_CONFIG="$TMP/config" "$@" bash "$TMP/repo/scripts/ota-publish.sh" --export-only 2>&1)"
  code=$?
  set -e
}
refused() {
  [[ $code -ne 0 && "$output" == *"has not passed"* ]] || fail "$1: $output"
}
accepted() {
  [[ $code -ne 0 && "$output" == *"DEVELOPMENT_TEAM is not set"* ]] || fail "$1: $output"
}

printf '%s\n' "$second" > "$TMP/runs/apple-build/requirements-gate.stamp"
run
refused "an old shared stamp was accepted"

printf '%s\n' "$first" > "$TMP/runs/apple-build/gate-stamps/$first"
run
refused "another commit's stamp was accepted"

printf '%s\n' "$first" > "$TMP/runs/apple-build/gate-stamps/$second"
run
refused "a stamp naming another commit was accepted"

printf '%s\n' "$second" > "$TMP/runs/apple-build/gate-stamps/$second"
run
accepted "the current commit's stamp was not read"

rm "$TMP/runs/apple-build/gate-stamps/$second"
printf '%s\n' "$second" > "$TMP/override"
run ALBUMEN_GATE_STAMP="$TMP/override"
accepted "ALBUMEN_GATE_STAMP was not read"

printf '%s\n' "$second" > "$TMP/runs/apple-build/gate-stamps/$second"
printf '%s\n' "$first" > "$TMP/override"
run ALBUMEN_GATE_STAMP="$TMP/override"
refused "ALBUMEN_GATE_STAMP did not take precedence"

echo "PASS ota-publish reads the per-commit gate stamp and its override"
