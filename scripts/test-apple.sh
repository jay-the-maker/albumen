#!/usr/bin/env bash
# Check the resumable library scan, the saved catalog, the single-scanner
# lock, and, on a Mac, that quitting AlbumenMac stops the bundled
# albumen-mcp. The launch uses a temporary library and a temporary
# ALBUMEN_HOME. It does not open a photo folder.
set -euo pipefail

data_folder_refusal() {
  local state_phys="$1"
  local resolved_phys="$2"
  local real_phys="${3:-}"
  local real_display="${4:-${real_dir:-$HOME/Library/Application Support/albumen}}"
  if [[ -z "$resolved_phys" ]]; then
    printf 'refusing to launch: ALBUMEN_HOME is empty, so the app would use %s\n' "$real_display"
    return 1
  fi
  case "${resolved_phys}/" in
    "${state_phys}/"*) ;;
    *)
      printf 'refusing to launch: data folder %s is not under %s\n' "$resolved_phys" "$state_phys"
      return 1
      ;;
  esac
  if [[ -n "$real_phys" && "$resolved_phys" == "$real_phys" ]]; then
    printf 'refusing to launch: data folder is %s\n' "$real_display"
    return 1
  fi
  return 0
}

fingerprint_real() {
  local out="$1"
  local name file
  : > "$out"
  for name in library-path.txt mcp.json; do
    file="${real_dir}/${name}"
    if [[ -f "$file" ]]; then
      shasum -a 256 "$file" >> "$out"
    else
      printf 'absent %s\n' "$name" >> "$out"
    fi
  done
}

self_test() {
  local fail=0
  assert_refuses() {
    local label="$1"
    shift
    if data_folder_refusal "$@" >/dev/null; then
      echo "self-test: ${label} was accepted" >&2
      fail=1
    else
      echo "self-test violation (${label}): refused"
    fi
  }
  assert_allows() {
    local label="$1"
    shift
    if ! data_folder_refusal "$@" >/dev/null; then
      echo "self-test: ${label} was refused" >&2
      fail=1
    fi
  }
  local support="/Users/example/Library/Application Support/albumen"
  assert_refuses "empty home" /tmp/albumen-home.abc "" "" "$support"
  assert_refuses "home outside the temp directory" /tmp/albumen-home.abc /tmp/other "" "$support"
  assert_refuses "home beside the temp directory" /tmp/albumen-home.abc /tmp/albumen-home.abc-evil "" "$support"
  assert_refuses "real Application Support" "$support" "$support" "$support" "$support"
  assert_allows "temp home" /tmp/albumen-home.abc /tmp/albumen-home.abc "$support" "$support"
  assert_allows "nested temp home" /tmp/albumen-home.abc /tmp/albumen-home.abc/data "$support" "$support"

  local scratch before after
  scratch="$(mktemp -d "${TMPDIR:-/tmp}/albumen-fingerprint.XXXXXX")"
  real_dir="$scratch"
  before="${scratch}/before.sha256"
  after="${scratch}/after.sha256"
  printf 'one\n' > "${scratch}/library-path.txt"
  printf 'two\n' > "${scratch}/mcp.json"
  fingerprint_real "$before"
  fingerprint_real "$after"
  if ! cmp -s "$before" "$after"; then
    echo "self-test: an unchanged data folder compared different" >&2
    fail=1
  fi
  printf 'changed\n' > "${scratch}/library-path.txt"
  fingerprint_real "$after"
  if cmp -s "$before" "$after"; then
    echo "self-test: a changed library-path.txt was accepted" >&2
    fail=1
  else
    echo "self-test violation (changed library-path.txt): fingerprint differs"
  fi
  rm -rf "$scratch"
  if [[ "$fail" != 0 ]]; then
    exit 1
  fi
  echo "test-apple self-test ok"
}

if [[ "${1:-}" == "--self-test" ]]; then
  self_test
  exit 0
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
cargo test --locked -p albumen-mcp --test scan_resume --test scan_lock
echo "Scan resume and the scanner lock passed."

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "This machine is not macOS, so the quit check waits for the Mac. Run scripts/build-apple.sh there, then run this script again."
  exit 0
fi

DERIVED="${ALBUMEN_DERIVED:-$ROOT/build/apple}"
APP="$(find "$DERIVED" -type d -name 'AlbumenMac.app' -print -quit 2>/dev/null || true)"
if [[ -z "${APP}" || ! -d "$APP" ]]; then
  echo "AlbumenMac.app was not found under $DERIVED. Run scripts/build-apple.sh, then run this script again." >&2
  exit 1
fi
MCP="$APP/Contents/MacOS/albumen-mcp"
if [[ ! -x "$MCP" ]]; then
  echo "The app bundle does not contain albumen-mcp at $MCP." >&2
  exit 1
fi

regex_escape() {
  printf '%s' "$1" | sed -e 's/[][(){}.^$*+?|\\]/\\&/g'
}
MCP_PATTERN="$(regex_escape "$MCP")"

# pgrep is the check. The command line must contain this bundle's albumen-mcp,
# and pgrep's own process is ignored.
mcp_pids() {
  local pid args
  while read -r pid; do
    [[ -z "$pid" ]] && continue
    args="$(ps -p "$pid" -o args= 2>/dev/null || true)"
    case "$args" in
      pgrep*|*/pgrep\ *) continue ;;
    esac
    case "$args" in
      *"$MCP"*) printf '%s\n' "$pid" ;;
    esac
  done < <(pgrep -f "$MCP_PATTERN" || true)
}

state="$(mktemp -d "${TMPDIR:-/tmp}/albumen-home.XXXXXX")"
lib="$(mktemp -d "${TMPDIR:-/tmp}/albumen-lib.XXXXXX")"
app_pid=""
real_dir="${HOME}/Library/Application Support/albumen"
before_sum="${state}/real-before.sha256"
after_sum="${state}/real-after.sha256"
cleanup() {
  if [[ -n "$app_pid" ]] && kill -0 "$app_pid" 2>/dev/null; then
    kill -TERM "$app_pid" 2>/dev/null || true
  fi
  rm -rf "$state" "$lib"
}
trap cleanup EXIT

# ALBUMEN_HOME wins over Application Support. The launch below exports it.
export ALBUMEN_HOME="$state"
resolved="$ALBUMEN_HOME"
state_phys="$(cd "$state" && pwd -P)"
if [[ -n "$resolved" ]]; then
  mkdir -p "$resolved"
  resolved_phys="$(cd "$resolved" && pwd -P)"
else
  resolved_phys=""
fi
real_phys=""
if [[ -d "$real_dir" ]]; then
  real_phys="$(cd "$real_dir" && pwd -P)"
fi
if ! data_folder_refusal "$state_phys" "$resolved_phys" "$real_phys" "$real_dir" >&2; then
  exit 1
fi
fingerprint_real "$before_sum"

if ! command -v xcrun >/dev/null 2>&1; then
  echo "xcrun is required to test that ALBUMEN_HOME overrides the data folder" >&2
  exit 1
fi
xcrun swift test --package-path "$ROOT/mobile/macos"

mkdir -p "$lib/roll"
python3 - "$lib/roll" <<'PY'
import sys
from pathlib import Path
root = Path(sys.argv[1])
for index in range(2000):
    (root / f"p{index}.jpg").write_bytes(b"x")
PY

launch_app() {
  local label="$1"
  local require_mcp="${2:-1}"
  ALBUMEN_HOME="$state" "$APP/Contents/MacOS/AlbumenMac" --library "$lib" >/dev/null 2>&1 &
  app_pid=$!
  if [[ "$require_mcp" != 1 ]]; then
    return 0
  fi
  local seen=0
  local _
  for _ in $(seq 1 40); do
    if [[ -n "$(mcp_pids)" ]]; then
      seen=1
      break
    fi
    sleep 0.25
  done
  if [[ "$seen" != 1 ]]; then
    echo "$label: albumen-mcp did not start from $MCP" >&2
    exit 1
  fi
}

scan_lines() {
  local file="${state}/diagnostics/activity.jsonl"
  if [[ ! -f "$file" ]]; then
    echo 0
    return 0
  fi
  grep -c '"job":"scan"' "$file" || true
}

# A walk is `--scan-stream`. Reading the saved catalog is a different process.
scanning_pids() {
  local pid args
  while read -r pid; do
    [[ -z "$pid" ]] && continue
    args="$(ps -p "$pid" -o args= 2>/dev/null || true)"
    case "$args" in
      pgrep*|*/pgrep\ *) continue ;;
    esac
    case "$args" in
      *"$MCP"*--scan-stream*) printf '%s\n' "$pid" ;;
    esac
  done < <(pgrep -f "$MCP_PATTERN" || true)
}

stop_app() {
  local label="$1"
  # Quit only the process this test launched; the installed app shares its bundle id.
  osascript -l JavaScript -e "ObjC.import('AppKit'); var app = $.NSRunningApplication.runningApplicationWithProcessIdentifier($app_pid); if (app) app.terminate;" >/dev/null 2>&1 || true
  local _
  for _ in $(seq 1 20); do
    if ! kill -0 "$app_pid" 2>/dev/null; then
      break
    fi
    sleep 0.25
  done
  if kill -0 "$app_pid" 2>/dev/null; then
    kill -TERM "$app_pid" 2>/dev/null || true
    sleep 1
  fi
  if kill -0 "$app_pid" 2>/dev/null; then
    kill -KILL "$app_pid" 2>/dev/null || true
    sleep 0.5
  fi
  app_pid=""
  local leftover=""
  for _ in $(seq 1 20); do
    leftover="$(mcp_pids)"
    if [[ -z "$leftover" ]]; then
      break
    fi
    sleep 0.25
  done
  if [[ -n "$leftover" ]]; then
    echo "$label: albumen-mcp is still running after quit ($MCP)" >&2
    ps -p "$leftover" -o pid=,args= >&2 || true
    exit 1
  fi
  echo "$label: no albumen-mcp from $MCP is running."
}

launch_app "first launch"
catalog_ready=0
for _ in $(seq 1 120); do
  if find "$state/catalog" -name photos.jsonl -size +0c -print -quit 2>/dev/null | grep -q .; then
    catalog_ready=1
    break
  fi
  sleep 0.5
done
if [[ "$catalog_ready" != 1 ]]; then
  echo "first launch: the catalog was not written under $state/catalog" >&2
  stop_app "first launch"
  exit 1
fi
scans_after_first="$(scan_lines)"
stop_app "first launch"

launch_app "second launch" 0
for _ in $(seq 1 16); do
  sleep 0.5
  scans_after_second="$(scan_lines)"
  if [[ "$scans_after_first" != "$scans_after_second" || -n "$(scanning_pids)" ]]; then
    echo "second launch: the saved catalog was walked again ($scans_after_first scan lines, then $scans_after_second)" >&2
    if [[ -f "${state}/diagnostics/activity.jsonl" ]]; then
      cat "${state}/diagnostics/activity.jsonl" >&2
    fi
    stop_app "second launch"
    exit 1
  fi
done
stop_app "second launch"
fingerprint_real "$after_sum"
if ! cmp -s "$before_sum" "$after_sum"; then
  echo "the real data folder changed during the quit check:" >&2
  echo "before:" >&2
  cat "$before_sum" >&2
  echo "after:" >&2
  cat "$after_sum" >&2
  exit 1
fi
echo "Quitting AlbumenMac stopped albumen-mcp both times."
echo "The real data folder was not modified."
