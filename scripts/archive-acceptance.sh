#!/usr/bin/env bash
# Acceptance run for `albumen archive`.
# Synthetic files only. The reference importer is an external command.
# Set ALBUMEN_PARITY_REFERENCE_CMD to "<cmd>" invoked as `<cmd> <src> <dst>`.
# ALBUMEN_PARITY_PRESET selects default (the default) or chronoframe.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

pass=0
fail=0
skip=0

note() {
  printf '%s\n' "$1"
}

echo "=== rust acceptance ==="
if cargo test -p albumen-ingest --locked --test archive_acceptance -- --test-threads=1; then
  note "rust acceptance: pass"
  pass=$((pass + 1))
else
  note "rust acceptance: fail"
  fail=$((fail + 1))
fi

echo "=== parity ==="
preset="${ALBUMEN_PARITY_PRESET:-default}"
if [[ -z "${ALBUMEN_PARITY_REFERENCE_CMD:-}" ]]; then
  note "parity: skipped (ALBUMEN_PARITY_REFERENCE_CMD is not set; preset would be ${preset})"
  skip=$((skip + 1))
else
  work=$(mktemp -d)
  src="$work/src"
  ref="$work/reference"
  ours="$work/albumen"
  mkdir -p "$src/roll" "$ref" "$ours"
  printf 'synthetic-a' >"$src/roll/IMG_0001.JPG"
  printf 'synthetic-a' >"$src/roll/copy.JPG"
  printf 'synthetic-b' >"$src/other.JPG"
  mkdir -p "$src/other"
  mv "$src/other.JPG" "$src/other/SAME.JPG"
  printf 'synthetic-c' >"$src/roll/SAME.JPG"
  : >"$src/empty.JPG"
  printf 'partial' >"$src/clip.part"
  printf 'store' >"$src/.DS_Store"
  set +e
  # shellcheck disable=SC2086
  ${ALBUMEN_PARITY_REFERENCE_CMD} "$src" "$ref"
  ref_status=$?
  cargo run -p albumen --locked --quiet -- archive \
    --source "$src" \
    --dest "$ours" \
    --preset "$preset" \
    --reserve 0
  our_status=$?
  set -e
  if [[ "$ref_status" -ne 0 || "$our_status" -ne 0 ]]; then
    note "parity: fail (reference status ${ref_status}, albumen status ${our_status})"
    fail=$((fail + 1))
  else
    set +e
    python3 - "$ref" "$ours" <<'PY'
import hashlib, os, sys
left, right = sys.argv[1], sys.argv[2]
skip_names = {
    "SHA256SUMS",
    "SHA256SUMS.sources.jsonl",
    "duplicates.jsonl",
    "archive.jsonl",
    "archive-journal.jsonl",
}
skip_dirs = {"_import-logs", "_admin"}
def files(root):
    found = {}
    for dirpath, dirnames, names in os.walk(root):
        dirnames[:] = [name for name in dirnames if name not in skip_dirs]
        for name in names:
            if name in skip_names or ".albumen-partial-" in name or name.endswith(".albumen-verify"):
                continue
            path = os.path.join(dirpath, name)
            rel = os.path.relpath(path, root).replace(os.sep, "/")
            digest = hashlib.sha256(open(path, "rb").read()).hexdigest()
            found[rel] = digest
    return found
a, b = files(left), files(right)
if a != b:
    only_a = sorted(set(a) - set(b))
    only_b = sorted(set(b) - set(a))
    differ = sorted(k for k in a.keys() & b.keys() if a[k] != b[k])
    print("parity mismatch")
    print("only reference", only_a)
    print("only albumen", only_b)
    print("hash differs", differ)
    sys.exit(1)
print("parity trees match", len(a), "files")
PY
    cmp_status=$?
    set -e
    if [[ "$cmp_status" -ne 0 ]]; then
      note "parity: fail (compare status ${cmp_status}, preset ${preset})"
      fail=$((fail + 1))
    else
      note "parity: pass (preset ${preset})"
      pass=$((pass + 1))
    fi
  fi
  rm -rf "$work"
fi

echo "=== interrupt, resume, and a second resume ==="
if cargo build -p albumen --locked; then
  work=$(mktemp -d)
  src="$work/src"
  dest="$work/dest"
  data="$work/data"
  mkdir -p "$src"
  for i in 1 2 3 4 5 6; do
    printf 'synthetic-%s' "$i" >"$src/IMG_000${i}.JPG"
  done
  bin="$root/target/debug/albumen"
  set +e
  ALBUMEN_ARCHIVE_PACE_MS=400 "$bin" archive \
    --source "$src" --dest "$dest" --data-dir "$data" --reserve 0 &
  pid=$!
  sleep 1
  kill -9 "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  "$bin" archive --source "$src" --dest "$dest" --data-dir "$data" --resume --reserve 0
  resume_status=$?
  second=$("$bin" archive --source "$src" --dest "$dest" --data-dir "$data" --resume --reserve 0)
  second_status=$?
  set -e
  partials=$(find "$dest" -name '*albumen-partial-*' | wc -l | tr -d ' ')
  if [[ "$resume_status" -eq 0 && "$second_status" -eq 0 && "$partials" -eq 0 ]] && printf '%s\n' "$second" | grep -q 'copied: 0'; then
    note "interrupt and resume: pass"
    pass=$((pass + 1))
  else
    note "interrupt and resume: fail (resume ${resume_status}, second ${second_status}, partials ${partials})"
    printf '%s\n' "$second"
    fail=$((fail + 1))
  fi

  echo "=== destination unavailable mid-copy ==="
  rm -rf "$dest" "$data"
  mkdir -p "$dest"
  set +e
  ALBUMEN_ARCHIVE_PACE_MS=400 "$bin" archive \
    --source "$src" --dest "$dest" --data-dir "$data" --reserve 0 &
  pid=$!
  sleep 0.8
  chmod a-w "$dest" 2>/dev/null || true
  wait "$pid"
  drop_status=$?
  chmod u+w "$dest" 2>/dev/null || true
  "$bin" archive --source "$src" --dest "$dest" --data-dir "$data" --resume --reserve 0
  recover_status=$?
  set -e
  partials=$(find "$dest" -name '*albumen-partial-*' 2>/dev/null | wc -l | tr -d ' ')
  if [[ "$recover_status" -eq 0 && "$partials" -eq 0 ]]; then
    note "destination unavailable: pass (first status ${drop_status})"
    pass=$((pass + 1))
  else
    note "destination unavailable: fail (first ${drop_status}, resume ${recover_status}, partials ${partials})"
    fail=$((fail + 1))
  fi
  rm -rf "$work"
else
  note "interrupt and resume: fail (binary did not build)"
  fail=$((fail + 1))
fi

echo "=== large stream ==="
if [[ "${ALBUMEN_TEST_LARGE:-}" == "1" ]]; then
  note "large stream: not executed here; run albumen archive --synthetic-size 4100M --dest <directory>"
  skip=$((skip + 1))
else
  note "large stream (>4 GiB sparse): skipped (set ALBUMEN_TEST_LARGE=1)"
  skip=$((skip + 1))
fi

echo "=== summary ==="
note "pass ${pass}"
note "fail ${fail}"
note "skipped ${skip}"
if [[ "$fail" -ne 0 ]]; then
  exit 1
fi
