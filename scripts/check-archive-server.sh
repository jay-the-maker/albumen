#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# R8: while the Mac is the archive, the Mac app starts its library server and
# starts it again if it stops. Uses a synthetic library and its own data folder
# on port 63220, and quits the app it launched.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
APP="$RUNS/mac-build/Build/Products/Debug/AlbumenMac.app/Contents/MacOS"
LIB="$RUNS/synth/lib"
PORT=63220
if [[ ! -x "$APP/AlbumenMac" ]] || [[ "$ROOT/mobile/macos/Mac/AlbumenMacApp.swift" -nt "$APP/AlbumenMac" ]]; then
  xcodebuild build -project "$ROOT/mobile/macos/Albumen.xcodeproj" -scheme AlbumenMac -destination platform=macOS -derivedDataPath "$RUNS/mac-build" CODE_SIGNING_ALLOWED=NO >/dev/null 2>&1 || { echo "Mac app did not build"; exit 1; }
fi
if [[ -x "$RUNS/wt-cargo/debug/albumen-mcp" ]]; then
  cp "$RUNS/wt-cargo/debug/albumen-mcp" "$APP/albumen-mcp" && codesign --force --sign - "$APP/albumen-mcp" >/dev/null 2>&1
fi
if lsof -nP -iTCP:$PORT -sTCP:LISTEN >/dev/null 2>&1; then echo "port $PORT is busy"; exit 1; fi
HOME_DIR="$(mktemp -d "$RUNS/r8-home.XXXXXX")"
ALBUMEN_HOME="$HOME_DIR" ALBUMEN_LAN_PORT=$PORT ALBUMEN_LAN_ADVERTISE=none "$APP/AlbumenMac" --library "$LIB" >"$HOME_DIR/app.log" 2>&1 &
APP_PID=$!
cleanup() {
  kill "$APP_PID" >/dev/null 2>&1 || true
  sleep 2
  for child in $(pgrep -P "$APP_PID" || true); do kill "$child" >/dev/null 2>&1 || true; done
  sleep 1
  for pid in $(ps -ax -o pid=,ppid=,command= | awk '$2==1 && /dns-sd -R/ && / 63220 / {print $1}'); do kill "$pid" >/dev/null 2>&1 || true; done
}
trap cleanup EXIT
listening() { lsof -nP -iTCP:$PORT -sTCP:LISTEN >/dev/null 2>&1; }
for _ in $(seq 1 30); do listening && break; sleep 1; done
if ! listening; then echo "R8: the Mac app did not start its library server"; exit 1; fi
echo "R8: server started with the app"
SERVER_PID="$(lsof -nP -t -iTCP:$PORT -sTCP:LISTEN | head -1)"
kill -9 "$SERVER_PID"
for _ in $(seq 1 30); do
  NEW="$(lsof -nP -t -iTCP:$PORT -sTCP:LISTEN | head -1)"
  if [[ -n "$NEW" && "$NEW" != "$SERVER_PID" ]]; then echo "R8: server restarted after it was killed"; exit 0; fi
  sleep 1
done
echo "R8: server was not restarted after it was killed"
exit 1
