#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Run every automated requirement check. Exit nonzero if any check fails.
# On success, record the commit so a device install can confirm the gate passed for it.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
BASELINE_PROCS="$(ps -ax -o pid=,command= | awk '/albumen-mcp|qlmanage/ && !/awk/ {print $1}' | sort -n)"
# One stamp per commit, so a gate for another commit in another worktree cannot overwrite it.
GATE_SHA="$(git rev-parse HEAD)"
STAMP="${ALBUMEN_GATE_STAMP:-$RUNS/apple-build/gate-stamps/$GATE_SHA}"
export PATH="$HOME/.cargo/bin:$HOME/albumen/rust/bin:$PATH"
FAILED=0
pass() { echo "GATE PASS $1"; }
fail() { echo "GATE FAIL $1"; FAILED=1; }

# One Mac job at a time: wait in line for the shared lock instead of colliding with another gate or build.
# shellcheck source=scripts/mac-lock.sh
source "$ROOT/scripts/mac-lock.sh"
albumen_mac_lock "requirements-gate" || exit $?


prepare_lane() {
  # $1 lane name, $2 port. Clone the synthetic library copy-on-write and point the lane simulator at that port.
  local name="$1" port="$2" sim="$3"
  local dest="$RUNS/gate-lanes/$name"
  mkdir -p "$dest"
  if [[ ! -d "$dest/home" ]]; then
    cp -c -R "$HOME/albumen/runs/synth/home" "$dest/home" 2>/dev/null || cp -R "$HOME/albumen/runs/synth/home" "$dest/home"
    cp -c -R "$HOME/albumen/runs/synth/lib" "$dest/lib" 2>/dev/null || cp -R "$HOME/albumen/runs/synth/lib" "$dest/lib"
  fi
  python3 - "$sim" "$port" <<'PY'
import json, sys
from pathlib import Path
sim, port = sys.argv[1], sys.argv[2]
root = Path.home() / "Library/Developer/CoreSimulator/Devices" / sim / "data/Containers/Data/Application"
if not root.is_dir():
    raise SystemExit(0)
for path in root.rglob("*"):
    if not path.is_file() or path.suffix not in {".json", ".txt"}:
        continue
    try:
        text = path.read_text()
    except Exception:
        continue
    if ":63200" not in text and ":63201" not in text and ":63202" not in text:
        continue
    updated = text
    for old in (":63200", ":63201", ":63202"):
        updated = updated.replace(old, ":" + port)
    if updated != text:
        path.write_text(updated)
PY
}

GATE_STARTED=$SECONDS
STEP_STARTED=$SECONDS
STEP_NAME=""
step_time() {
  if [[ -n "$STEP_NAME" ]]; then
    echo "GATE TIME $(( SECONDS - STEP_STARTED ))s $STEP_NAME"
  fi
  STEP_STARTED=$SECONDS
  STEP_NAME="$1"
}

step_time "R2: python3 scripts/check-dest-writes.py"
# The same-network backup soak takes several minutes on its own simulator ("Albumen Backup Soak")
# and its own ports, so it runs alongside the other checks and is collected at its place below.
SOAK_PID=""
SWIFT_PID=""
SWIFT_LOG="$RUNS/requirements-gate-swift.log"
SOAK_LOG="$RUNS/requirements-gate-soak.log"
GATE_APP=""
GATE_XCTESTRUN=""
if [[ "$(uname -s)" == "Darwin" ]] && command -v xcrun >/dev/null 2>&1 && [[ "${ALBUMEN_GATE_SERIAL:-0}" != "1" ]]; then
  echo "== build the simulator app and UI tests once"
  if xcodebuild build -project mobile/macos/Albumen.xcodeproj -scheme AlbumenIOS -destination "generic/platform=iOS Simulator" -derivedDataPath "$RUNS/roles-build" CODE_SIGNING_ALLOWED=NO >"$RUNS/gate-sim-build.log" 2>&1; then
    GATE_APP="$RUNS/roles-build/Build/Products/Debug-iphonesimulator/AlbumenIOS.app"
    export ALBUMEN_GATE_PREBUILT=1
  else
    echo "simulator build failed"
    grep "error:" "$RUNS/gate-sim-build.log" | head -8
    FAILED=1
  fi
  if (cd mobile/macos/UITests && xcodebuild build-for-testing -project AlbumenUITests.xcodeproj -scheme AlbumenUITests -destination "generic/platform=iOS Simulator" -derivedDataPath "$RUNS/uitest-build" CODE_SIGNING_ALLOWED=NO) >"$RUNS/gate-uitest-build.log" 2>&1; then
    GATE_XCTESTRUN="$(ls -t "$RUNS/uitest-build/Build/Products/"*.xctestrun 2>/dev/null | head -1)"
    export ALBUMEN_GATE_XCTESTRUN="$GATE_XCTESTRUN"
    echo "UI tests built once: $GATE_XCTESTRUN"
  else
    echo "UI test build failed; checks will build them themselves"
    grep "error:" "$RUNS/gate-uitest-build.log" | head -8
  fi
fi
if [[ "$(uname -s)" == "Darwin" ]] && command -v xcrun >/dev/null 2>&1 && [[ "${ALBUMEN_GATE_SERIAL:-0}" != "1" ]]; then
  SOAK_APP_ARGS=()
  if [[ -n "$GATE_APP" && -d "$GATE_APP" ]]; then SOAK_APP_ARGS=(--app "$GATE_APP"); fi
  SOAK_PENDING=1
fi
# The full SwiftPM suite includes a wall-clock layout limit (200 ms for 300k items).
# Starting it beside the parallel cargo binaries makes that limit fail, so it starts
# after cargo finishes and still overlaps the background soak.


collect_swift() {
  [[ "${SWIFT_COLLECTED:-0}" == "1" ]] && return 0
  SWIFT_COLLECTED=1
  SWIFT_RC=0
  if [[ -n "$SWIFT_PID" ]]; then
    wait "$SWIFT_PID" || SWIFT_RC=$?
  fi
}
stop_background_jobs() {
  local pid
  for pid in "${SOAK_PID:-}" "${SWIFT_PID:-}" "${DAY_PID:-}" "${ROLES_PID:-}"; do
    [[ -n "$pid" ]] || continue
    if kill -0 "$pid" 2>/dev/null; then kill "$pid" 2>/dev/null || true; fi
  done
}
booted_simulators() {
  xcrun simctl list devices booted 2>/dev/null | awk -F '[()]' '/Booted/ {print $2}'
}
GATE_SIMS_BEFORE=" $(booted_simulators | tr '\n' ' ') "
shutdown_gate_simulators() {
  local id
  command -v xcrun >/dev/null 2>&1 || return 0
  for id in $(booted_simulators); do
    case "$GATE_SIMS_BEFORE" in
      *" $id "*) continue ;;
    esac
    xcrun simctl shutdown "$id" >/dev/null 2>&1 || true
  done
}
trap 'stop_background_jobs; shutdown_gate_simulators' EXIT
echo "== Rust formatting: cargo fmt --all -- --check"
if cargo fmt --all -- --check; then pass "cargo fmt --all -- --check"; else fail "cargo fmt --all -- --check"; fi
echo "== R2: python3 scripts/check-dest-writes.py"
if python3 scripts/check-dest-writes.py; then pass "R2 check-dest-writes.py"; else fail "R2 check-dest-writes.py"; fi

step_time "R3: cargo test -p albumen-mcp --test fingerprint_index"
echo "== R3: cargo test -p albumen-mcp --test fingerprint_index"
if cargo test -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" --test fingerprint_index; then pass "R3 fingerprint_index"; else fail "R3 fingerprint_index"; fi

step_time "cargo test -p albumen-mcp --locked"
echo "== cargo test -p albumen-mcp --locked"
if [[ "${ALBUMEN_GATE_SERIAL:-0}" == "1" ]]; then
  if cargo test -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo"; then pass "cargo test albumen-mcp"; else fail "cargo test albumen-mcp"; fi
else
  if bash scripts/gate-cargo-parallel.sh "$RUNS/wt-cargo"; then pass "cargo test albumen-mcp"; else fail "cargo test albumen-mcp"; fi
fi

step_time "R2: archive location command"
echo "== R2: archive location command"
if cargo test -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" --test archive_cli; then pass "R2 archive location command"; else fail "R2 archive location command"; fi

step_time "combined library shows an archived phone photo once"
echo "== combined library shows an archived phone photo once"
if [[ -n "$SWIFT_PID" ]]; then
  # The full suite includes this test; collect it first so both never use the scratch path at once.
  collect_swift
  if [[ "$SWIFT_RC" -eq 0 ]] && grep -q "testCombinedLibraryShowsAnArchivedPhonePhotoOnce.*passed" "$SWIFT_LOG"; then
    echo "Covered by the full swift test in this run."
    pass "combined library dedupe"
  elif (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter testCombinedLibraryShowsAnArchivedPhonePhotoOnce); then pass "combined library dedupe"; else fail "combined library dedupe"; fi
else
  if (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter testCombinedLibraryShowsAnArchivedPhonePhotoOnce); then pass "combined library dedupe"; else fail "combined library dedupe"; fi
fi

step_time "swift test (mobile/macos)"
echo "== swift test (mobile/macos)"
if [[ -n "$SWIFT_PID" ]]; then
  collect_swift
  cat "$SWIFT_LOG"
else
  SWIFT_RC=0
  (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles") || SWIFT_RC=$?
fi
if [[ "$SWIFT_RC" -eq 0 ]]; then pass "swift test"; else fail "swift test"; fi

# Start the soak only after the Swift suite, whose layout check has a 200 ms wall-clock limit.
if [[ "${SOAK_PENDING:-0}" == "1" ]]; then
  SOAK_PENDING=0
  bash scripts/ios-same-network-backup-soak.sh --mode "${ALBUMEN_BACKUP_SOAK_MODE:-full}" "${SOAK_APP_ARGS[@]}" >"$SOAK_LOG" 2>&1 &
  SOAK_PID=$!
  echo "Started the same-network backup soak in the background (pid $SOAK_PID)."
fi

step_time "device roles model"
echo "== device roles model"
cargo build -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" || fail "build albumen-mcp"
if python3 scripts/device-roles-model.py "$RUNS/wt-cargo/debug/albumen-mcp" "${ALBUMEN_MODEL_SEED:-20261224}"; then pass "device-roles model"; else fail "device-roles model"; fi

step_time "R8: archive Mac restarts its library server"
echo "== R8: archive Mac restarts its library server"
if bash scripts/check-archive-server.sh; then pass "R8 archive server restart"; else fail "R8 archive server restart"; fi

step_time "R8: scrub heals thumbnails and sidecars and reports damaged copies"
echo "== R8: scrub heals thumbnails and sidecars and reports damaged copies"
if CARGO_TARGET_DIR="$RUNS/wt-cargo" bash scripts/check-scrub.sh; then pass "R8 scheduled scrub"; else fail "R8 scheduled scrub"; fi

step_time "R5/R10: grid thumbnails fill from cache, including with the server down"
echo "== R5/R10: grid thumbnails fill from cache, including with the server down"
if bash scripts/check-grid-thumbnails.sh; then pass "grid thumbnails"; else fail "grid thumbnails"; fi

# The grid check has a 2 s stall limit, so it runs alone. Day refresh stays on the gate simulator and port 63200, because the lane simulator did not show the Mac catalog event. Roles runs beside it on its own simulator and port.
DAY_PID=""
ROLES_PID=""
DAY_LOG="$RUNS/gate-lane-day.log"
ROLES_LOG="$RUNS/gate-lane-roles.log"
if [[ "$(uname -s)" == "Darwin" ]] && command -v xcrun >/dev/null 2>&1 && [[ "${ALBUMEN_GATE_SERIAL:-0}" != "1" && "${ALBUMEN_GATE_UI_PARALLEL:-0}" == "1" ]]; then
    prepare_lane roles 63202 FBA6A270-6181-47EE-BD47-AEE60A099446
  bash scripts/check-day-refresh.sh >"$DAY_LOG" 2>&1 &
  DAY_PID=$!
  ALBUMEN_GATE_SIM=FBA6A270-6181-47EE-BD47-AEE60A099446 ALBUMEN_GATE_PORT=63202 ALBUMEN_GATE_SYNTH="$RUNS/gate-lanes/roles" bash scripts/check-roles-uitest.sh >"$ROLES_LOG" 2>&1 &
  ROLES_PID=$!
  echo "Started day-refresh and roles UI lanes in the background, after the grid check."
fi

step_time "R5/R10: grid tile pixels and viewer screen preview"
echo "== R5/R10: grid tile pixels and viewer screen preview"
if cargo test -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" --lib a_grid_preview_is_at_least_a_three_x_tile && cargo test -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" --lib a_screen_preview_is_built_once_at_screen_resolution; then pass "preview sharpness"; else fail "preview sharpness"; fi

step_time "R5/R10: day and viewer stay open after refresh, phone-local tiles are sharp"
echo "== R5/R10: day and viewer stay open after refresh, phone-local tiles are sharp"
if [[ -n "$DAY_PID" ]]; then
  DAY_RC=0
  wait "$DAY_PID" || DAY_RC=$?
  DAY_PID=""
  cat "$DAY_LOG"
  if [[ "$DAY_RC" -eq 0 ]]; then pass "day refresh and phone-local tiles"; else fail "day refresh and phone-local tiles"; fi
elif bash scripts/check-day-refresh.sh; then pass "day refresh and phone-local tiles"; else fail "day refresh and phone-local tiles"; fi

step_time "R5/R9: custom phone preview storage limit, persistence and eviction"
echo "== R5/R9: custom phone preview storage limit, persistence and eviction"
if (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter PreviewCapTests); then pass "custom preview storage limit"; else fail "custom preview storage limit"; fi

step_time "R7: Mac pairing states and persistent folder choices"
echo "== R7: Mac pairing states and persistent folder choices"
if python3 -B scripts/check-mac-pairing.py --self-test && (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter 'PairingStateTests|MacRoleFolderPersistenceTests'); then pass "R7 Mac pairing and folder choices"; else fail "R7 Mac pairing and folder choices"; fi

step_time "R5/R7: pairing QR code stays sparse and decodes, earlier previews can be brought in"
echo "== R5/R7: pairing QR code stays sparse and decodes, earlier previews can be brought in"
if (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter 'PairingQRTests|PreviousDataImportTests') && cargo test -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" --lib lan::tests::short_pairing_codes_are_eight_unambiguous_characters; then pass "pairing QR density and earlier preview import"; else fail "pairing QR density and earlier preview import"; fi

step_time "R5: pairing follows a port change only for the same device id"
echo "== R5: pairing follows a port change only for the same device id"
if (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter testPairingFollowsAPortChangeOnlyForTheSameDeviceId && swift test --scratch-path "$RUNS/swifttest-roles" --filter testSavedThumbnailsAreReadableWithNoServer); then pass "pairing id and offline thumbnail cache"; else fail "pairing id and offline thumbnail cache"; fi

step_time "simulator UITest: Devices & Roles online, offline, online again"
echo "== simulator UITest: Devices & Roles online, offline, online again"
if [[ -n "$ROLES_PID" ]]; then
  ROLES_RC=0
  wait "$ROLES_PID" || ROLES_RC=$?
  ROLES_PID=""
  cat "$ROLES_LOG"
  if [[ "$ROLES_RC" -eq 0 ]]; then pass "roles UITest"; else fail "roles UITest"; fi
elif bash scripts/check-roles-uitest.sh; then pass "roles UITest"; else fail "roles UITest"; fi

step_time "R1/R3: phone-only items with automatic backup on drain, or show why not"
echo "== R1/R3: phone-only items with automatic backup on drain, or show why not"
if (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter PhonePolishTests); then pass "phone backup drains or shows an error"; else fail "phone backup drains or shows an error"; fi

step_time "R1/R3/R8: same-network backup soak, every queued photo and video is verified in the archive within the limit"
echo "== R1/R3/R8: same-network backup soak, every queued photo and video is verified in the archive within the limit"
if [[ "$(uname -s)" == "Darwin" ]] && command -v xcrun >/dev/null 2>&1; then
  if [[ -n "$SOAK_PID" ]]; then
    SOAK_RC=0
    wait "$SOAK_PID" || SOAK_RC=$?
    cat "$SOAK_LOG"
  else
    SOAK_RC=0
    bash scripts/ios-same-network-backup-soak.sh --mode "${ALBUMEN_BACKUP_SOAK_MODE:-full}" || SOAK_RC=$?
  fi
  if [[ "$SOAK_RC" -eq 0 ]]; then pass "same-network backup soak"; else fail "same-network backup soak"; fi
else
  echo "skipped: the same-network backup soak needs macOS with the iOS Simulator"
fi

step_time "R9: phone copy names the library computer, never your Mac"
echo "== R9: phone copy names the library computer, never your Mac"
if python3 scripts/check-host-copy.py; then pass "R9 host copy"; else fail "R9 host copy"; fi

step_time "R1: a photo backed up moments ago stays visible in Events, Photos and the day grid"
echo "== R1: a photo backed up moments ago stays visible in Events, Photos and the day grid"
if (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter testAPhotoBackedUpMomentsAgoStaysVisibleUntilTheMacListsIt); then pass "backed-up photo stays visible"; else fail "backed-up photo stays visible"; fi

step_time "R1: a phone backup is filed by capture day: override, EXIF/QuickTime, device capture time, folder hint"
echo "== R1: a phone backup is filed by capture day: override, EXIF/QuickTime, device capture time, folder hint"
if cargo test -p albumen-ingest --locked --target-dir "$RUNS/wt-cargo" --lib archive_receive && (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter PhoneCaptureTimeTests); then pass "capture-date filing"; else fail "capture-date filing"; fi

step_time "R1/R3/R9: remote sync endpoint book, identity pinning, cellular policy, and non-LAN auth"
echo "== R1/R3/R9: remote sync endpoint book, identity pinning, cellular policy, and non-LAN auth"
if (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter RemoteSyncTests) && cargo test -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" --lib lan::tests::authenticated_non_lan_peer_accepted_and_unauthenticated_rejected; then pass "remote sync policy and auth"; else fail "remote sync policy and auth"; fi

step_time "R2/R3/R5: local video transcription stays in data folder and finds spoken phrases"
echo "== R2/R3/R5: local video transcription stays in data folder and finds spoken phrases"
if cargo test -q -p albumen-mcp --locked --target-dir "$RUNS/wt-cargo" --test transcripts_lan && (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter VideoTranscriptionTests); then pass "R2/R3/R5 local video transcription"; else fail "R2/R3/R5 local video transcription"; fi

step_time "R2/R5/R7/R9: headless remote library server (--stay-open, --pair-link, JPEG+PNG previews)"
echo "== R2/R5/R7/R9: headless remote library server (--stay-open, --pair-link, JPEG+PNG previews)"
if ALBUMEN_MCP_BIN="$RUNS/wt-cargo/debug/albumen-mcp" bash scripts/check-remote-library.sh; then pass "R2/R5/R7/R9 remote library server"; else fail "R2/R5/R7/R9 remote library server"; fi

step_time "R7/R9: Mac development install replaces one app in place"
echo "== iPhone viewer: previous and next tap zones stay wide, and edge taps never zoom"
if (cd mobile/macos && swift test --scratch-path "$RUNS/swifttest-roles" --filter ViewerTapZonesTests) \
  && grep -q 'ViewerTapZones.action' mobile/macos/Shared/LibraryViews.swift \
  && grep -q 'onNavigate: { delta in step(delta) }' mobile/macos/Shared/LibraryViews.swift; then
  pass "viewer navigation tap zones"
else
  fail "viewer navigation tap zones"
fi

echo "== R7/R9: Mac development install replaces one app in place"
if bash scripts/test-dev-install-oneapp.sh; then pass "R7/R9 Mac development install replaces one app"; else fail "R7/R9 Mac development install replaces one app"; fi

step_time "R7: TestFlight publishing requires the gate pass for this commit"
if bash scripts/test-ota-gate-stamp.sh; then pass "R7 TestFlight publishing requires the gate pass for this commit"; else fail "R7 TestFlight publishing requires the gate pass for this commit"; fi

if [[ "$(uname -s)" == "Darwin" ]]; then
  step_time "R7: Mac replacement keeps the installed signing identity"
  if bash scripts/test-dev-install-signing.sh; then pass "R7 Mac replacement keeps the installed signing identity"; else fail "R7 Mac replacement keeps the installed signing identity"; fi
else
  echo "SKIP R7 Mac signing identity: requires macOS"
fi

step_time "R10: iPhone speed measurement analysis (the full measurement is a separate nightly check)"
echo "== R10: iPhone speed measurement analysis (the full measurement is a separate nightly check)"
if python3 -B scripts/measure-ios-speed.py --self-test; then pass "R10 speed measurement analysis"; else fail "R10 speed measurement analysis"; fi

step_time "leftover processes started by this run"
echo "== leftover processes started by this run"
AFTER_PROCS="$(ps -ax -o pid=,command= | awk '/albumen-mcp|qlmanage/ && !/awk/ {print $1}' | sort -n)"
LEAKED="$(comm -13 <(printf '%s\n' "$BASELINE_PROCS") <(printf '%s\n' "$AFTER_PROCS") | sed '/^$/d')"
if [[ -n "$LEAKED" ]]; then
  echo "leftover albumen-mcp or qlmanage:"
  ps -p $(echo "$LEAKED" | tr '\n' ',') -o pid,etime,command 2>/dev/null | cat || true
  fail "leftover processes"
else
  pass "leftover processes"
fi

step_time "orphaned Bonjour advertisements"
echo "== orphaned Bonjour advertisements"
ORPHAN_DNS="$(ps -ax -o pid=,ppid=,command= | awk '$2==1 && /dns-sd -R/ {print}')"
if [[ -n "$ORPHAN_DNS" ]]; then
  echo "$ORPHAN_DNS"
  fail "orphaned Bonjour advertisements"
else
  pass "orphaned Bonjour advertisements"
fi

# Collect any lane that has not been collected yet, before the stamp is written.
if [[ -n "${DAY_PID:-}" ]]; then
  DAY_RC=0
  wait "$DAY_PID" || DAY_RC=$?
  DAY_PID=""
  cat "$DAY_LOG"
  if [[ "$DAY_RC" -eq 0 ]]; then pass "day refresh and phone-local tiles"; else fail "day refresh and phone-local tiles"; fi
fi
if [[ -n "${ROLES_PID:-}" ]]; then
  ROLES_RC=0
  wait "$ROLES_PID" || ROLES_RC=$?
  ROLES_PID=""
  cat "$ROLES_LOG"
  if [[ "$ROLES_RC" -eq 0 ]]; then pass "roles UITest"; else fail "roles UITest"; fi
fi
if [[ -n "${SOAK_PID:-}" ]] && kill -0 "$SOAK_PID" 2>/dev/null; then
  wait "$SOAK_PID" || fail "same-network backup soak"
fi

step_time ""
echo "GATE TIME $(( SECONDS - GATE_STARTED ))s total"
if [[ "$FAILED" -ne 0 ]]; then
  echo "REQUIREMENTS GATE FAILED"
  exit 1
fi
SHA="$(git rev-parse HEAD)"
if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
  SHA="$SHA+dirty"
fi
mkdir -p "$(dirname "$STAMP")"
printf '%s\n' "$SHA" > "$STAMP"
echo "REQUIREMENTS GATE PASSED $SHA"
