#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Check that a transcript search hit opens its video at the matched moment.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export ALBUMEN_NO_OPEN=1
export PATH="$HOME/.cargo/bin:$HOME/albumen/rust/bin:/opt/homebrew/bin:$PATH"
exec python3 "$ROOT/scripts/check-transcript-seek.py" "$@"
