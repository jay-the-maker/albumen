#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Simulator check for Devices & Roles: online, offline, and online again.
# Uses the synthetic library server on port 63200 and the Albumen 15 Pro simulator.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
SIM="${ALBUMEN_GATE_SIM:-9EDE168C-3383-43AE-B015-0E1FD350F30E}"
MACOS="$ROOT/mobile/macos"
LOG="$RUNS/roles-gate-uitest.log"
xcrun simctl boot "$SIM" >/dev/null 2>&1 || true
xcodebuild build -project "$MACOS/Albumen.xcodeproj" -scheme AlbumenIOS -destination "id=$SIM" -derivedDataPath "$RUNS/roles-build" CODE_SIGNING_ALLOWED=NO >"$RUNS/roles-gate-build.log" 2>&1 || { echo "simulator build failed"; tail -5 "$RUNS/roles-gate-build.log"; exit 1; }
xcrun simctl install "$SIM" "$RUNS/roles-build/Build/Products/Debug-iphonesimulator/AlbumenIOS.app" || exit 1

start_synth() {
  if lsof -nP -iTCP:63200 -sTCP:LISTEN >/dev/null 2>&1; then return 0; fi
  nohup sh -c 'tail -f /dev/null | env ALBUMEN_HOME="$HOME/albumen/runs/synth/home" ALBUMEN_LAN_PORT=63200 ALBUMEN_LAN_ADVERTISE=none "$HOME/albumen/runs/wt-cargo/debug/albumen-mcp" --library "$HOME/albumen/runs/synth/lib" --serve-lan' >>"$RUNS/synth/serve-now.log" 2>&1 &
  for _ in $(seq 1 20); do lsof -nP -iTCP:63200 -sTCP:LISTEN >/dev/null 2>&1 && return 0; sleep 1; done
  return 1
}
stop_synth() {
  for pid in $(lsof -nP -t -iTCP:63200 -sTCP:LISTEN || true); do kill "$pid" >/dev/null 2>&1 || true; done
  # Wrappers stay after the server exits, because tail keeps their stdin open.
  for pid in $(pgrep -f 'albumen/runs/synth/home.*--serve-lan' || true); do kill "$pid" >/dev/null 2>&1 || true; done
  # dns-sd started by the synthetic server is reparented to launchd and keeps advertising.
  for pid in $(ps -ax -o pid=,ppid=,command= | awk '$2==1 && /dns-sd -R/ && / 63200 / {print $1}'); do kill "$pid" >/dev/null 2>&1 || true; done
  sleep 1
}
cleanup_synth() {
  bash "$ROOT/scripts/uninstall-uitest-runner.sh" || true
  stop_synth
  xcrun simctl terminate "$SIM" photos.albumen.browse.ios >/dev/null 2>&1 || true
}
trap cleanup_synth EXIT
run_test() {
  (cd "$MACOS/UITests" && xcodebuild test -project AlbumenUITests.xcodeproj -scheme AlbumenUITests -destination "platform=iOS Simulator,id=$SIM" -derivedDataPath "$RUNS/uitest-build" CODE_SIGNING_ALLOWED=NO -only-testing:AlbumenUITests/AlbumenUITests/testDevicesRolesStayPut) >"$LOG.$1" 2>&1
  if grep -q "TEST SUCCEEDED" "$LOG.$1"; then echo "UITest $1 passed"; grep -E "CARDS |DEVICE " "$LOG.$1" | head -6; return 0; fi
  echo "UITest $1 failed"; grep -E "error:|failed" "$LOG.$1" | head -5; return 1
}
RC=0
start_synth || { echo "synthetic server did not start"; exit 1; }
run_test online || RC=1
stop_synth
run_test offline || RC=1
start_synth || RC=1
run_test online-again || RC=1
exit $RC
