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
cleanup() {
  if [[ -n "$app_pid" ]] && kill -0 "$app_pid" 2>/dev/null; then
    kill -TERM "$app_pid" 2>/dev/null || true
  fi
  rm -rf "$state" "$lib"
}
trap cleanup EXIT

mkdir -p "$lib/roll"
python3 - "$lib/roll" <<'PY'
import sys
from pathlib import Path
root = Path(sys.argv[1])
for index in range(2000):
    (root / f"p{index}.jpg").write_bytes(b"x")
PY

quit_and_assert() {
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

quit_and_assert "first launch"
quit_and_assert "second launch"
echo "Quitting AlbumenMac stopped albumen-mcp both times."
