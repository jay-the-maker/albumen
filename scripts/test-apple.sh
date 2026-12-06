#!/usr/bin/env bash
# Check the resumable library scan, the single-scanner lock, and, on a Mac,
# that quitting AlbumenMac stops the bundled albumen-mcp. The launch uses a
# temporary library and a temporary ALBUMEN_HOME. It does not open a photo folder.
set -euo pipefail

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
if [[ -z "$resolved" ]]; then
  echo "refusing to launch: ALBUMEN_HOME is empty, so the app would use ${real_dir}" >&2
  exit 1
fi
state_phys="$(cd "$state" && pwd -P)"
mkdir -p "$resolved"
resolved_phys="$(cd "$resolved" && pwd -P)"
case "${resolved_phys}/" in
  "${state_phys}/"*) ;;
  *)
    echo "refusing to launch: data folder ${resolved_phys} is not under ${state_phys}" >&2
    exit 1
    ;;
esac
if [[ -d "$real_dir" ]]; then
  real_phys="$(cd "$real_dir" && pwd -P)"
  if [[ "$resolved_phys" == "$real_phys" ]]; then
    echo "refusing to launch: data folder is ${real_dir}" >&2
    exit 1
  fi
fi

fingerprint_real() {
  local out="$1"
  local name file
  : > "$out"
  for name in library-path.txt mcp.json paths.json; do
    file="${real_dir}/${name}"
    if [[ -f "$file" ]]; then
      shasum -a 256 "$file" >> "$out"
    else
      printf 'absent %s\n' "$name" >> "$out"
    fi
  done
}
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

# A JSON activity line from the scan, for example
# {"level":"info","job":"scan","message":"resumed 12 finished directories"}.
resumed_line() {
  local file="${state}/diagnostics/activity.jsonl"
  [[ -f "$file" ]] || return 1
  grep -E '"job":"scan"' "$file" | grep -E '"level":"info"' | grep -E '"message":"resumed [1-9][0-9]* finished directories"' >/dev/null 2>&1
}

launch_app() {
  local label="$1"
  ALBUMEN_HOME="$state" "$APP/Contents/MacOS/AlbumenMac" --library "$lib" >/dev/null 2>&1 &
  app_pid=$!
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

stop_app() {
  local label="$1"
  osascript -e 'tell application id "photos.albumen.browse.mac" to quit' >/dev/null 2>&1 || true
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
checkpoint="${state}/scan/dirs.jsonl"
checkpoint_ready=0
for _ in $(seq 1 120); do
  if [[ -s "$checkpoint" ]]; then
    checkpoint_ready=1
    break
  fi
  sleep 0.5
done
if [[ "$checkpoint_ready" != 1 ]]; then
  echo "first launch: the checkpoint was not written at $checkpoint" >&2
  stop_app "first launch"
  exit 1
fi
stop_app "first launch"

launch_app "second launch"
resumed_ready=0
for _ in $(seq 1 60); do
  if resumed_line; then
    resumed_ready=1
    break
  fi
  sleep 0.5
done
if [[ "$resumed_ready" != 1 ]]; then
  echo "second launch: activity.jsonl has no resumed line with N > 0" >&2
  if [[ -f "${state}/diagnostics/activity.jsonl" ]]; then
    cat "${state}/diagnostics/activity.jsonl" >&2
  fi
  stop_app "second launch"
  exit 1
fi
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
