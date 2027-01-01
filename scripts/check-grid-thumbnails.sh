#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Simulator check: grid tiles fill from saved thumbnails within the proposed budget,
# and still fill when the synthetic library server is down.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
SIM="${ALBUMEN_GATE_SIM:-9EDE168C-3383-43AE-B015-0E1FD350F30E}"
MACOS="$ROOT/mobile/macos"
LOG="$RUNS/grid-thumb-uitest.log"
xcrun simctl boot "$SIM" >/dev/null 2>&1 || true
xcodebuild build -project "$MACOS/Albumen.xcodeproj" -scheme AlbumenIOS -destination "id=$SIM" -derivedDataPath "$RUNS/roles-build" CODE_SIGNING_ALLOWED=NO >"$RUNS/grid-thumb-build.log" 2>&1 || { echo "simulator build failed"; grep "error:" "$RUNS/grid-thumb-build.log" | head -8; exit 1; }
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
  (cd "$MACOS/UITests" && xcodebuild test -project AlbumenUITests.xcodeproj -scheme AlbumenUITests -destination "platform=iOS Simulator,id=$SIM" -derivedDataPath "$RUNS/uitest-build" CODE_SIGNING_ALLOWED=NO -only-testing:AlbumenUITests/AlbumenUITests/testGridThumbnailsFillFromCache) >"$LOG.$1" 2>&1
  grep -E "GRID FILL" "$LOG.$1" | tail -3
  if grep -q "TEST SUCCEEDED" "$LOG.$1"; then echo "grid thumbnail UITest $1 passed"; return 0; fi
  echo "grid thumbnail UITest $1 failed"
  grep -E "error:|failed|XCTAssert" "$LOG.$1" | head -8
  return 1
}
RC=0
start_synth || { echo "synthetic server did not start"; exit 1; }
run_test online || RC=1
stop_synth
run_test server-down || RC=1
start_synth || RC=1
exit $RC
