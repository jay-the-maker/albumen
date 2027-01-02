#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# The Mac idle check in dev-install reads all of ioreg's output, so it returns
# the idle seconds instead of stopping with exit 141 under pipefail.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
fn="$(sed -n '/^mac_idle_seconds() {/,/^}/p' "$ROOT/scripts/dev-install.sh")"
[[ -n "$fn" ]] || { echo "FAIL mac_idle_seconds not found"; exit 1; }
eval "$fn"
idle="$(mac_idle_seconds)"
[[ "$idle" =~ ^[0-9]+$ ]] || { echo "FAIL idle check printed '$idle'"; exit 1; }
echo "PASS dev-install idle check returns seconds ($idle)"
