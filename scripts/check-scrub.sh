#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# R8 gate: the scheduled scrub heals a corrupt thumbnail and a removed
# transcript sidecar in Albumen's data folder, reports an archive copy whose
# bytes changed, resumes from its cursor, and leaves the library unchanged.
# The fixtures are synthetic and live in tempdirs created by the tests.
#
# Usage: bash scripts/check-scrub.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "== cargo test -p albumen-mcp --locked --test scrub"
cargo test -p albumen-mcp --locked --test scrub
echo "== cargo test -p albumen --locked --test scrub"
cargo test -p albumen --locked --test scrub

for unit in packaging/debian/albumen-scrub.timer packaging/debian/albumen-scrub.service; do
  test -f "$unit" || { echo "FAIL: $unit missing" >&2; exit 1; }
done
grep -q '^OnCalendar=weekly$' packaging/debian/albumen-scrub.timer
grep -q '^IOSchedulingClass=idle$' packaging/debian/albumen-scrub.service
grep -q 'albumen-scrub.timer' scripts/build-deb.sh
echo "== python3 scripts/check-scrub-timer.py"
python3 scripts/check-scrub-timer.py
echo "SCRUB CHECK PASSED"
