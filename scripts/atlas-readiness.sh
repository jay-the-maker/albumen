#!/usr/bin/env bash
# Eight-point archive readiness bar.
#
# Destinations come from flags or the environment. This script names no host,
# share, or bucket.
#
#   --dest PATH|s3://bucket/prefix|smb://host/share
#   ALBUMEN_DEST
#   ALBUMEN_TEST_SMB_PATH          mounted SMB or NFS directory
#   ALBUMEN_TEST_S3_ENDPOINT
#   ALBUMEN_TEST_S3_BUCKET
#   ALBUMEN_TEST_S3_ACCESS_KEY
#   ALBUMEN_TEST_S3_SECRET_KEY
#   ALBUMEN_TEST_S3_REGION         copied to ALBUMEN_S3_REGION when that is unset
#   ALBUMEN_S3_REGION              signing region; a custom region is sent on bucket create
#   ALBUMEN_S3_ADDRESSING          path (default) or virtual
#   ALBUMEN_PARITY_REFERENCE_CMD   item 1; NOT-RUN when unset
#   ALBUMEN_PARITY_PRESET          default or chronoframe
#
#   --results DIR                  default: ./atlas-results
#   --throughput-size SIZE         default: 50G
#   --eta-for SIZE                 default: 1T
#   --source DIR                   use this corpus instead of generating one
#   --pilot --pilot-source DIR     item 8; otherwise NOT-RUN
#
# Exit 0 only when items 1-7 are all PASS. Item 8 does not change the exit.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

dest=${ALBUMEN_DEST:-}
results=${ALBUMEN_RESULTS_DIR:-$PWD/atlas-results}
throughput=${ALBUMEN_THROUGHPUT_SIZE:-50G}
eta_for=${ALBUMEN_ETA_FOR:-1T}
corpus=${ALBUMEN_CORPUS:-}
pilot=0
pilot_source=${ALBUMEN_PILOT_SOURCE:-}

usage() {
  sed -n '2,28p' "$0"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dest) dest=$2; shift 2 ;;
    --results) results=$2; shift 2 ;;
    --throughput-size) throughput=$2; shift 2 ;;
    --eta-for) eta_for=$2; shift 2 ;;
    --source) corpus=$2; shift 2 ;;
    --pilot) pilot=1; shift ;;
    --pilot-source) pilot_source=$2; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage; exit 2 ;;
  esac
done

if [[ -z "$dest" && -n "${ALBUMEN_TEST_SMB_PATH:-}" ]]; then
  dest=$ALBUMEN_TEST_SMB_PATH
fi

if [[ -z "${ATLAS_READINESS_LOGGED:-}" ]]; then
  if [[ -z "$dest" ]]; then
    endpoint=${ALBUMEN_TEST_S3_ENDPOINT:-${ALBUMEN_S3_ENDPOINT:-}}
    bucket=${ALBUMEN_TEST_S3_BUCKET:-${ALBUMEN_S3_BUCKET:-}}
    if [[ -n "$endpoint" && -n "$bucket" ]]; then
      prefix=${ALBUMEN_S3_PREFIX:-readiness/$(date -u +%Y%m%dT%H%M%SZ)}
      dest="s3://${bucket}/${prefix}"
    fi
  fi
  if [[ -z "$dest" ]]; then
    echo "pass --dest, ALBUMEN_DEST, ALBUMEN_TEST_SMB_PATH, or the ALBUMEN_TEST_S3_* settings" >&2
    exit 2
  fi
  mkdir -p "$results"
  log="$results/$(date -u +%Y%m%dT%H%M%SZ).log"
  {
    echo "commit: $(git rev-parse HEAD)"
    echo "destination: $dest"
    echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "throughput_size: $throughput"
    echo "eta_for: $eta_for"
  } >"$log"
  export ATLAS_READINESS_LOGGED=1
  set +e
  "$0" "$@" --dest "$dest" --results "$results" --throughput-size "$throughput" --eta-for "$eta_for" \
    ${corpus:+--source "$corpus"} \
    $([[ "$pilot" -eq 1 ]] && printf '%s' --pilot) \
    ${pilot_source:+--pilot-source "$pilot_source"} \
    >>"$log" 2>&1
  status=$?
  set -e
  cat "$log"
  exit "$status"
fi

map_s3() {
  local name src
  for pair in \
    ALBUMEN_S3_ENDPOINT:ALBUMEN_TEST_S3_ENDPOINT \
    ALBUMEN_S3_BUCKET:ALBUMEN_TEST_S3_BUCKET \
    ALBUMEN_S3_ACCESS_KEY:ALBUMEN_TEST_S3_ACCESS_KEY \
    ALBUMEN_S3_SECRET_KEY:ALBUMEN_TEST_S3_SECRET_KEY
  do
    name=${pair%%:*}
    src=${pair##*:}
    if [[ -z "${!name:-}" && -n "${!src:-}" ]]; then
      export "$name=${!src}"
    fi
  done
  if [[ -z "${ALBUMEN_S3_REGION:-}" && -n "${ALBUMEN_TEST_S3_REGION:-}" ]]; then
    export ALBUMEN_S3_REGION="$ALBUMEN_TEST_S3_REGION"
  fi
  export ALBUMEN_S3_ADDRESSING="${ALBUMEN_S3_ADDRESSING:-path}"
  echo "s3 region: ${ALBUMEN_S3_REGION:-us-east-1}"
  echo "s3 addressing: $ALBUMEN_S3_ADDRESSING"
}

case "$dest" in
  s3://*)
    kind=s3
    map_s3
    ;;
  smb://*)
    kind=smb
    ;;
  *://*)
    echo "destination scheme is not a directory, s3://, or smb://" >&2
    exit 2
    ;;
  *)
    kind=dir
    mkdir -p "$dest"
    ;;
esac

files=-
mismatches=-
duplicates=-
errata_skipped=-
mib_s=-
eta=-
rerun_copied=-
pass1=0 pass2=0 pass3=0 pass4=0 pass5=0 pass6=0 pass7=0

item() {
  # item N NAME STATUS detail
  printf '%s %s %s files=%s mismatches=%s duplicates=%s errata_skipped=%s mib_s=%s eta=%s rerun_copied=%s %s\n' \
    "$1" "$2" "$3" "$files" "$mismatches" "$duplicates" "$errata_skipped" "$mib_s" "$eta" "$rerun_copied" "${4:-}"
}

work=$(mktemp -d)
trap 'chmod -R u+w "$work" "$dest" 2>/dev/null || true; rm -rf "$work"' EXIT

echo "=== build ==="
if cargo build -p albumen --locked; then
  bin="$root/target/debug/albumen"
else
  bin=""
  echo "albumen binary did not build"
fi

echo "=== 2 synthetic coverage ==="
if [[ -z "$corpus" ]]; then
  corpus="$work/corpus"
  bash "$root/scripts/generate-archive-corpus.sh" "$corpus"
fi
set +e
coverage=$(python3 - "$corpus" <<'PY'
import os, sys, hashlib, unicodedata
root = sys.argv[1]
rows = []
for dirpath, dirnames, names in os.walk(root):
    for name in names:
        path = os.path.join(dirpath, name)
        rel = os.path.relpath(path, root).replace(os.sep, "/")
        rows.append((rel, name, os.path.getsize(path)))

def ext(name):
    return name.rsplit(".", 1)[-1].lower() if "." in name else ""

photo = {"jpg", "jpeg", "heic", "heif", "png", "tif", "tiff", "gif", "webp", "avif", "bmp"}
raw = {"dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "srw", "pef"}
video = {"mov", "mp4", "m4v", "mts", "m2ts", "avi", "mkv", "webm"}
missing = []

def need(ok, label):
    if not ok:
        missing.append(label)

need(any(ext(n) in photo and s > 0 and not n.startswith(".") for _, n, s in rows), "photo")
need(any(ext(n) in raw and s > 0 for _, n, s in rows), "raw")
need(any(ext(n) in video and s > 0 and "/live/" not in ("/" + r) for r, n, s in rows), "video")
stems = {}
for rel, name, _size in rows:
    parent = os.path.dirname(rel)
    stem = name.rsplit(".", 1)[0]
    stems.setdefault((parent, stem), set()).add(ext(name))
need(any({"heic", "mov"} <= exts or {"jpg", "mov"} <= exts for exts in stems.values()), "live-pair")
need(any(ext(n) in {"xmp", "aae", "thm"} for _, n, _ in rows), "sidecar")

def at_start(name):
    stem = name.rsplit(".", 1)[0]
    if len(stem) >= 10 and stem[4] == "-" and stem[7] == "-" and stem[:4].isdigit() and stem[5:7].isdigit() and stem[8:10].isdigit():
        return True
    return len(stem) >= 8 and stem[:8].isdigit()

media = photo | raw | video
need(any(ext(n) in media and s > 0 and not n.startswith(".") and not at_start(n) for _, n, s in rows), "missing-date")
need(any((not at_start(n)) and any(ch.isdigit() for ch in n) and "-" in n and ext(n) in media for _, n, _ in rows), "wrong-date")

def digest(rel):
    h = hashlib.sha256()
    with open(os.path.join(root, rel), "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()

by_hash = {}
by_key = {}
for rel, name, size in rows:
    if size == 0 or size > 100_000_000:
        continue
    digest_hex = digest(rel)
    by_hash.setdefault(digest_hex, []).append(name)
    key = (os.path.dirname(rel), unicodedata.normalize("NFC", name).casefold())
    by_key.setdefault(key, set()).add(digest_hex)
need(any(len(names) >= 2 for names in by_hash.values()), "same-bytes")
need(any(len(digests) >= 2 for digests in by_key.values()), "same-name-different-bytes")
need(any(n.startswith(".") and not n.startswith("._") for _, n, _ in rows), "dotfile")
need(any(n.startswith("._") for _, n, _ in rows), "appledouble")
need(any(s == 0 for _, _, s in rows), "zero-byte")
need(sum(1 for _, n, _ in rows if ext(n) in {"part", "crdownload"}) >= 2, "partial")
need(any(any(ord(ch) > 127 for ch in n) for _, n, _ in rows), "unicode")
need(any(s > 4_000_000_000 for _, _, s in rows), "over-4gb")
print(len(rows))
if missing:
    print("missing:" + ",".join(missing))
    sys.exit(1)
print("ok")
PY
)
coverage_status=$?
set -e
files=${coverage%%$'\n'*}
if [[ "$coverage_status" -eq 0 ]]; then
  item 2 synthetic-coverage PASS "categories present"
  pass2=1
else
  item 2 synthetic-coverage FAIL "$(printf '%s\n' "$coverage" | tail -n 1)"
fi

echo "=== 1 parity ==="
preset=${ALBUMEN_PARITY_PRESET:-default}
if [[ -z "${ALBUMEN_PARITY_REFERENCE_CMD:-}" ]]; then
  item 1 parity NOT-RUN "ALBUMEN_PARITY_REFERENCE_CMD is unset"
elif [[ -z "$bin" ]]; then
  item 1 parity FAIL "albumen binary did not build"
else
  src="$work/parity-src"
  ref="$work/parity-ref"
  ours="$work/parity-ours"
  mkdir -p "$src/roll" "$ref" "$ours"
  printf 'synthetic-a' >"$src/roll/IMG_0001.JPG"
  printf 'synthetic-a' >"$src/roll/copy.JPG"
  printf 'synthetic-b' >"$src/roll/SAME.JPG"
  mkdir -p "$src/other"
  printf 'synthetic-c' >"$src/other/SAME.JPG"
  : >"$src/empty.JPG"
  printf 'partial' >"$src/clip.part"
  printf 'store' >"$src/.DS_Store"
  set +e
  # shellcheck disable=SC2086
  ${ALBUMEN_PARITY_REFERENCE_CMD} "$src" "$ref"
  ref_status=$?
  "$bin" archive --source "$src" --dest "$ours" --preset "$preset" --reserve 0 --data-dir "$work/parity-data"
  our_status=$?
  set -e
  if [[ "$ref_status" -ne 0 || "$our_status" -ne 0 ]]; then
    item 1 parity FAIL "reference status ${ref_status}, albumen status ${our_status}"
  else
    set +e
    python3 - "$ref" "$ours" <<'PY'
import hashlib, os, sys
left, right = sys.argv[1], sys.argv[2]
skip_names = {"SHA256SUMS", "SHA256SUMS.sources.jsonl", "duplicates.jsonl", "archive.jsonl", "archive-journal.jsonl"}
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
            found[rel] = hashlib.sha256(open(path, "rb").read()).hexdigest()
    return found
a, b = files(left), files(right)
if a != b:
    print("only reference", sorted(set(a) - set(b)))
    print("only albumen", sorted(set(b) - set(a)))
    sys.exit(1)
print("match", len(a))
PY
    cmp_status=$?
    set -e
    if [[ "$cmp_status" -eq 0 ]]; then
      item 1 parity PASS "preset ${preset}"
      pass1=1
    else
      item 1 parity FAIL "trees differ, preset ${preset}"
    fi
  fi
fi

snapshot() {
  python3 - "$1" "$2" <<'PY'
import hashlib, os, sys
root, out = sys.argv[1], sys.argv[2]
lines = []
for dirpath, dirnames, names in os.walk(root):
    dirnames.sort()
    for name in sorted(names):
        path = os.path.join(dirpath, name)
        if not os.path.isfile(path):
            continue
        rel = os.path.relpath(path, root).replace(os.sep, "/")
        st = os.stat(path)
        h = hashlib.sha256()
        with open(path, "rb") as handle:
            for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                h.update(chunk)
        lines.append(f"{st.st_mtime_ns} {h.hexdigest()} {rel}")
lines.sort(key=lambda line: line.split(" ", 2)[2])
with open(out, "w", encoding="utf-8") as handle:
    handle.write("\n".join(lines) + ("\n" if lines else ""))
print(len(lines))
PY
}

echo "=== copy ==="
data="$work/data"
mkdir -p "$data"
if [[ -n "$bin" ]]; then
  snapshot "$corpus" "$work/before.txt" >/dev/null
  set +e
  copy_out=$("$bin" archive --source "$corpus" --dest "$dest" --data-dir "$data" --reserve 0 --eta-for "$eta_for" 2>&1)
  copy_status=$?
  set -e
  printf '%s\n' "$copy_out"
  if [[ "$copy_status" -ne 0 ]]; then
    echo "archive copy status ${copy_status}"
  fi
else
  copy_out=""
  copy_status=1
fi

echo "=== 5 source unchanged ==="
if [[ "$copy_status" -ne 0 || -z "$bin" ]]; then
  item 5 source-unchanged FAIL "copy did not finish"
else
  snapshot "$corpus" "$work/after.txt" >/dev/null
  if cmp -s "$work/before.txt" "$work/after.txt"; then
    item 5 source-unchanged PASS "hashes and mtimes match"
    pass5=1
  else
    item 5 source-unchanged FAIL "source hash or mtime changed"
  fi
fi

echo "=== 3 hashes ==="
if [[ "$kind" != dir ]]; then
  item 3 hashes FAIL "sha256sum -c reads a directory destination"
elif [[ "$copy_status" -ne 0 ]]; then
  item 3 hashes FAIL "copy did not finish"
else
  set +e
  check_out=$(cd "$dest" && sha256sum -c SHA256SUMS)
  check_status=$?
  set -e
  printf '%s\n' "$check_out" | tail -n 20
  failed=$(printf '%s\n' "$check_out" | grep -c 'FAILED' || true)
  mismatches=$failed
  set +e
  python3 - "$dest" <<'PY'
import os, sys
dest = sys.argv[1]
skip = {"SHA256SUMS", "SHA256SUMS.sources.jsonl", "duplicates.jsonl", "archive.jsonl", "archive-journal.jsonl"}
listed = set()
with open(os.path.join(dest, "SHA256SUMS"), encoding="utf-8") as handle:
    for line in handle:
        line = line.rstrip("\n")
        if not line:
            continue
        _digest, rel = line.split("  ", 1)
        listed.add(rel)
found = set()
for dirpath, dirnames, names in os.walk(dest):
    dirnames[:] = [name for name in dirnames if not name.startswith("readiness-")]
    for name in names:
        if name in skip or ".albumen-partial-" in name or name.endswith(".albumen-verify"):
            continue
        path = os.path.join(dirpath, name)
        found.add(os.path.relpath(path, dest).replace(os.sep, "/"))
only_disk = sorted(found - listed)
only_manifest = sorted(listed - found)
if only_disk or only_manifest:
    print("only on disk", only_disk)
    print("only in manifest", only_manifest)
    sys.exit(1)
print("manifest", len(listed))
PY
  manifest_status=$?
  set -e
  if [[ "$check_status" -eq 0 && "$failed" -eq 0 && "$manifest_status" -eq 0 ]]; then
    report_mis=$(printf '%s\n' "$copy_out" | awk -F': ' '/^mismatches: /{v=$2} END{print v+0}')
    if [[ "$report_mis" -eq 0 ]]; then
      mismatches=0
      item 3 hashes PASS "sha256sum -c and manifest"
      pass3=1
    else
      mismatches=$report_mis
      item 3 hashes FAIL "archive reported mismatches ${report_mis}"
    fi
  else
    item 3 hashes FAIL "sha256sum status ${check_status}, failed ${failed}, manifest status ${manifest_status}"
  fi
fi

echo "=== 4 duplicates, collisions, errata ==="
if [[ "$copy_status" -ne 0 ]]; then
  item 4 duplicates FAIL "copy did not finish"
else
  set +e
  dup_out=$(python3 - "$dest" "$data" "$kind" <<'PY'
import json, os, sys, hashlib
dest, data, kind = sys.argv[1], sys.argv[2], sys.argv[3]
log_path = os.path.join(dest if kind == "dir" else data, "archive.jsonl")
dup_path = os.path.join(dest if kind == "dir" else data, "duplicates.jsonl")
sums_path = os.path.join(dest if kind == "dir" else data, "SHA256SUMS")
problems = []
reasons = {}
if not os.path.isfile(log_path):
    problems.append("archive.jsonl missing")
else:
    for line in open(log_path, encoding="utf-8"):
        if not line.strip():
            continue
        row = json.loads(line)
        if row.get("action") == "skipped":
            reasons[row.get("reason", "")] = reasons.get(row.get("reason", ""), 0) + 1
for reason, least in (("zero-byte", 1), ("partial", 2), ("dotfile", 1), ("appledouble", 1)):
    if reasons.get(reason, 0) < least:
        problems.append(f"{reason}={reasons.get(reason, 0)}")
errata = sum(reasons.get(reason, 0) for reason in ("zero-byte", "partial", "dotfile", "appledouble"))
dups = []
if os.path.isfile(dup_path):
    dups = [json.loads(line) for line in open(dup_path, encoding="utf-8") if line.strip()]
if len(dups) < 1:
    problems.append("no duplicate line")
counts = {}
if os.path.isfile(sums_path):
    for line in open(sums_path, encoding="utf-8"):
        line = line.rstrip("\n")
        if not line:
            continue
        digest, _rel = line.split("  ", 1)
        counts[digest] = counts.get(digest, 0) + 1
    for row in dups:
        if counts.get(row.get("sha256"), 0) != 1:
            problems.append("duplicate hash stored more than once")
            break
else:
    problems.append("SHA256SUMS missing")
if kind == "dir":
    names = []
    for dirpath, dirnames, files in os.walk(dest):
        dirnames[:] = [name for name in dirnames if not name.startswith("readiness-")]
        for name in files:
            path = os.path.join(dirpath, name)
            rel = os.path.relpath(path, dest).replace(os.sep, "/")
            low = name.lower()
            if low.endswith(".part") or low.endswith(".crdownload") or name.startswith(".") or os.path.getsize(path) == 0:
                problems.append("errata stored " + rel)
            if low == "same.jpg" or low == "same_1.jpg":
                h = hashlib.sha256(open(path, "rb").read()).hexdigest()
                names.append(h)
    if len(names) < 2 or len(set(names)) < 2:
        problems.append("case collision did not keep both files")
print(errata)
print(len(dups))
if problems:
    print("; ".join(problems))
    sys.exit(1)
print("ok")
PY
  )
  dup_status=$?
  set -e
  errata_skipped=$(printf '%s\n' "$dup_out" | sed -n '1p')
  duplicates=$(printf '%s\n' "$dup_out" | sed -n '2p')
  if [[ "$dup_status" -eq 0 ]]; then
    item 4 duplicates PASS "stored once, both names kept, errata logged"
    pass4=1
  else
    item 4 duplicates FAIL "$(printf '%s\n' "$dup_out" | tail -n 1)"
  fi
fi

echo "=== 6 kill, drop, resume ==="
small="$work/small"
mkdir -p "$small"
for i in 1 2 3 4 5 6 7 8; do
  printf 'synthetic-%s\n' "$i" >"$small/2020-02-0${i}-file.jpg"
done

resume_pair() {
  local label=$1
  local probe=$2
  local pace_data=$3
  local mode=$4
  mkdir -p "$probe" "$pace_data"
  set +e
  ALBUMEN_ARCHIVE_PACE_MS=400 "$bin" archive \
    --source "$small" --dest "$probe" --data-dir "$pace_data" --reserve 0 &
  local pid=$!
  sleep 0.8
  if [[ "$mode" == kill ]]; then
    kill -9 "$pid" 2>/dev/null || true
  else
    chmod -R a-w "$probe" 2>/dev/null || true
  fi
  wait "$pid" 2>/dev/null || true
  if [[ "$mode" == drop ]]; then
    chmod -R u+w "$probe" 2>/dev/null || true
  fi
  "$bin" archive --source "$small" --dest "$probe" --data-dir "$pace_data" --resume --reserve 0
  local resume_status=$?
  local second
  second=$("$bin" archive --source "$small" --dest "$probe" --data-dir "$pace_data" --resume --reserve 0 2>&1)
  local second_status=$?
  set -e
  local partials
  partials=$(find "$probe" \( -name '*albumen-partial*' -o -name '*.albumen-verify' \) | wc -l | tr -d ' ')
  local copied
  copied=$(printf '%s\n' "$second" | awk -F': ' '/^copied: /{v=$2} END{print v}')
  echo "${label} resume=${resume_status} second=${second_status} partials=${partials} copied=${copied}"
  if [[ "$resume_status" -eq 0 && "$second_status" -eq 0 && "$partials" -eq 0 && "$copied" == "0" ]]; then
    return 0
  fi
  printf '%s\n' "$second"
  return 1
}

if [[ -z "$bin" ]]; then
  item 6 resume FAIL "albumen binary did not build"
elif [[ "$kind" != dir ]]; then
  item 6 resume FAIL "SIGKILL and a destination drop are checked on a directory"
else
  set +e
  kill_line=$(resume_pair kill "$dest/readiness-interrupt" "$work/kill-data" kill)
  kill_status=$?
  drop_line=$(resume_pair drop "$dest/readiness-drop" "$work/drop-data" drop)
  drop_status=$?
  set -e
  echo "$kill_line"
  echo "$drop_line"
  rerun_copied=$(printf '%s\n' "$kill_line" "$drop_line" | awk -F'copied=' '{print $2}' | awk 'BEGIN{m=0} {if ($1+0>m) m=$1+0} END{print m}')
  if [[ "$kill_status" -eq 0 && "$drop_status" -eq 0 ]]; then
    item 6 resume PASS "no partials, second copy is 0"
    pass6=1
  else
    item 6 resume FAIL "kill ${kill_status}, drop ${drop_status}"
  fi
fi

echo "=== 7 throughput, eta, low space ==="
if [[ -z "$bin" ]]; then
  item 7 throughput FAIL "albumen binary did not build"
elif [[ "$kind" != dir ]]; then
  item 7 throughput FAIL "the throughput stream and the low-space stop read a directory"
else
  probe="$dest/readiness-throughput"
  low="$dest/readiness-lowspace"
  mkdir -p "$probe" "$low"
  set +e
  rate_out=$("$bin" archive --source "$small" --dest "$probe" --data-dir "$work/rate-data" \
    --synthetic-size "$throughput" --eta-for "$eta_for" --reserve 0 2>&1)
  rate_status=$?
  low_out=$("$bin" archive --source "$small" --dest "$low" --data-dir "$work/low-data" --reserve 1000T 2>&1)
  low_status=$?
  set -e
  printf '%s\n' "$rate_out"
  printf '%s\n' "$low_out"
  mib_s=$(printf '%s\n' "$rate_out" | awk -F': ' '/^throughput: /{v=$2} END{gsub(/ MiB\/s/,"",v); print v}')
  eta=$(printf '%s\n' "$rate_out" | awk -F': ' '/^eta: /{v=$2} END{print v}')
  if [[ "$rate_status" -eq 0 && -n "$mib_s" && -n "$eta" && "$low_status" -ne 0 ]] && printf '%s\n' "$low_out" | grep -q 'not enough space'; then
    item 7 throughput PASS "low-space stop"
    pass7=1
  else
    item 7 throughput FAIL "rate status ${rate_status}, low-space status ${low_status}"
  fi
fi

echo "=== 8 real pilot ==="
if [[ "$pilot" -ne 1 ]]; then
  item 8 real-pilot NOT-RUN "pass --pilot --pilot-source to copy a real library"
elif [[ -z "$pilot_source" || -z "$bin" ]]; then
  item 8 real-pilot FAIL "needs --pilot-source and a built albumen"
else
  set +e
  pilot_out=$("$bin" archive --source "$pilot_source" --dest "$dest" --data-dir "$work/pilot-data" --reserve 0 2>&1)
  pilot_status=$?
  set -e
  printf '%s\n' "$pilot_out"
  if [[ "$pilot_status" -eq 0 ]]; then
    item 8 real-pilot PASS "copy finished"
  else
    item 8 real-pilot FAIL "status ${pilot_status}"
  fi
fi

echo "=== summary ==="
ok=0
[[ "$pass1" -eq 1 ]] && ok=$((ok + 1))
[[ "$pass2" -eq 1 ]] && ok=$((ok + 1))
[[ "$pass3" -eq 1 ]] && ok=$((ok + 1))
[[ "$pass4" -eq 1 ]] && ok=$((ok + 1))
[[ "$pass5" -eq 1 ]] && ok=$((ok + 1))
[[ "$pass6" -eq 1 ]] && ok=$((ok + 1))
[[ "$pass7" -eq 1 ]] && ok=$((ok + 1))
echo "items 1-7 pass ${ok} of 7"
if [[ "$ok" -eq 7 ]]; then
  exit 0
fi
exit 1
