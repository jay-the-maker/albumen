#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Measure iPhone speed in the simulator with a synthetic library.
#   scripts/measure-ios-speed.sh [-n 5] [--items 10000] [other options]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export ALBUMEN_NO_OPEN=1
export PATH="$HOME/.cargo/bin:$HOME/albumen/rust/bin:/opt/homebrew/bin:$PATH"
exec python3 "$ROOT/scripts/measure-ios-speed.py" "$@"
