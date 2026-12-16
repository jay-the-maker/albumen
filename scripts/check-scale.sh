#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Petabyte-tolerance gate: a screenful at a random date must cost the same at
# 100M index entries as at 10k. Builds synthetic libraries (index entries at
# full size, thumbnails shared) under a scratch folder and fails when the
# median screenful latency at the largest size is more than RATIO times the
# smallest, plus a small absolute slack for timer noise.
#
#   scripts/check-scale.sh [scratch-dir]
#
# ALBUMEN_SCALE_SIZES  sizes to run (default "10k 100M"; "10k 1M" is quick)
# ALBUMEN_SCALE_RATIO  allowed growth (default 2.0)
# ALBUMEN_SCALE_KEEP   keep the synthetic libraries (default: removed)
#
# Disk: about 6 GB for 100M (56-byte index entries). Synthetic data only.
set -euo pipefail
cd "$(dirname "$0")/.."
SCRATCH="${1:-${TMPDIR:-/tmp}/albumen-check-scale}"
SIZES="${ALBUMEN_SCALE_SIZES:-10k 100M}"
RATIO="${ALBUMEN_SCALE_RATIO:-2.0}"
mkdir -p "$SCRATCH"
cargo build -q --release -p albumen-bench --bin thumb_scale
# shellcheck disable=SC2086
./target/release/thumb_scale browse "$SCRATCH" $SIZES | tee "$SCRATCH/browse.log"
status=0
python3 - "$SCRATCH/browse.log" "$RATIO" <<'PY' || status=$?
import sys
rows = {}
for line in open(sys.argv[1]):
    p = [x.strip() for x in line.split("|")]
    if len(p) == 9 and p[1].isdigit():
        w = float(p[6].split("/")[0]); c = float(p[7].split("/")[0])
        rows[int(p[1])] = (p[0], w, c)
if len(rows) < 2:
    sys.exit("check-scale: need at least two sizes")
ratio = float(sys.argv[2])
lo, hi = rows[min(rows)], rows[max(rows)]
ok = True
for name, i, slack in (("warm", 1, 0.5), ("cold", 2, 1.0)):
    limit = lo[i] * ratio + slack
    verdict = "ok" if hi[i] <= limit else "FAIL"
    ok &= verdict == "ok"
    print(f"check-scale {name} p50: {lo[0]} {lo[i]:.3f} ms -> {hi[0]} {hi[i]:.3f} ms (limit {limit:.3f}) {verdict}")
sys.exit(0 if ok else 1)
PY
if [ -z "${ALBUMEN_SCALE_KEEP:-}" ]; then rm -rf "$SCRATCH"; fi
exit $status
