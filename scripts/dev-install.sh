#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Build the current commit and install it directly on this user's connected iPhone and Mac.
#
#   scripts/dev-install.sh                 build, check the gate stamp, install on iPhone and Mac
#   scripts/dev-install.sh --phone-only    install only on the connected iPhone
#   scripts/dev-install.sh --mac-only      install only on this Mac
#   scripts/dev-install.sh --mac-if-idle   install on the Mac only if nobody used it for 10 minutes
#   scripts/dev-install.sh --ota           also publish an ad hoc over-the-air install (scripts/ota-publish.sh)
#   scripts/dev-install.sh --check-only    only run the single-copy checks
#
# The requirements gate must have passed for exactly this commit, otherwise nothing is installed.
# The Mac app is replaced in place at /Applications/AlbumenMac.app with the same bundle id, so the
# app's container and settings stay. No second copy is left behind. Afterwards exactly one
# AlbumenMac and one library server (albumen-mcp --serve-lan) must be running, and there must be
# only one installed AlbumenMac app. Otherwise the script fails loudly.
#
# Optional local settings (never committed):
#   DEVELOPMENT_TEAM          Apple team for iPhone signing; otherwise read from local config
#   ALBUMEN_DEV_CONFIG        local config file (default: $HOME/albumen/dev-install.conf)
#   ALBUMEN_MAC_INSTALL_PATH  where the Mac app lives (default: /Applications/AlbumenMac.app)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# Noninteractive shells may omit the usual Rust and Homebrew locations.
# Append missing directories so tools already chosen by PATH keep precedence.
for tool_dir in "$HOME/.cargo/bin" /opt/homebrew/bin; do
  case ":${PATH:-}:" in
    *":$tool_dir:"*) ;;
    *) PATH="${PATH:+$PATH:}$tool_dir" ;;
  esac
done
unset tool_dir
export PATH

RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
# shellcheck source=scripts/mac-lock.sh
source "$ROOT/scripts/mac-lock.sh"
CACHE="${ALBUMEN_DEV_CACHE:-$RUNS/dev-cache}"

CONFIG_FILE="${ALBUMEN_DEV_CONFIG:-$HOME/albumen/dev-install.conf}"
if [[ -f "$CONFIG_FILE" ]]; then
  # shellcheck disable=SC1090
  source "$CONFIG_FILE"
fi

MAC_APP="${ALBUMEN_MAC_INSTALL_PATH:-/Applications/AlbumenMac.app}"
PREFIX="${ALBUMEN_BUNDLE_PREFIX:-photos.albumen.browse}"
# The stamp is keyed by the commit being installed, so another commit's gate cannot overwrite it.
GATE_STAMP="${ALBUMEN_GATE_STAMP:-$RUNS/apple-build/gate-stamps/$(git -C "$ROOT" rev-parse HEAD)}"

DO_PHONE=1; DO_MAC=1; MAC_IF_IDLE=0; DO_OTA=0; CHECK_ONLY=0
for arg in "$@"; do
  case "$arg" in
    --phone-only) DO_MAC=0 ;;
    --mac-only) DO_PHONE=0 ;;
    --mac-if-idle) MAC_IF_IDLE=1 ;;
    --ota) DO_OTA=1 ;;
    --check-only) CHECK_ONLY=1 ;;
    -h|--help) sed -n '3,20p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "Unknown option: $arg" >&2; exit 2 ;;
  esac
done

log() { printf '%s %s\n' "$(date '+%H:%M:%S')" "$*"; }
die() { printf 'DEV-INSTALL FAILED: %s\n' "$*" >&2; exit 1; }

plist_get() { /usr/libexec/PlistBuddy -c "Print $2" "$1/Contents/Info.plist" 2>/dev/null || true; }

# ---------- single-copy checks ----------
all_mac_app_pids() {
  # Any AlbumenMac GUI process, wherever it was launched from.
  ps -axo pid=,comm= | awk '$2 ~ /\/AlbumenMac$/ {print $1}'
}
lan_server_pids() {
  ps -axo pid=,command= | awk '/\/albumen-mcp / && /--serve-lan/ && !/awk/ && !/tail -f/ {print $1}'
}
installed_mac_apps() {
  local d
  for d in /Applications "$HOME/Applications"; do
    [[ -d "$d" ]] || continue
    # Include hidden copies such as swap leftovers, which may not end in .app.
    find "$d" -maxdepth 1 -type d -print 2>/dev/null
  done | while IFS= read -r app; do
    local bid; bid="$(plist_get "$app" CFBundleIdentifier)"
    case "$bid" in
      "$PREFIX".*) ;;
      *) continue ;;
    esac
    # Only Mac apps count; an iPhone app bundle has a different layout.
    [[ -x "$app/Contents/MacOS/AlbumenMac" ]] || continue
    echo "$app"
  done
}

check_single_copy() {
  local rc=0 n
  local apps; apps="$(installed_mac_apps || true)"
  n="$(printf '%s\n' "$apps" | sed '/^$/d' | wc -l | tr -d ' ')"
  if [[ "$n" != "1" ]]; then
    echo "SINGLE-COPY CHECK FAILED: found $n installed Albumen Mac apps (expected 1):" >&2
    printf '%s\n' "$apps" | sed '/^$/d;s/^/  /' >&2
    rc=1
  else
    echo "single-copy: one installed Albumen Mac app: $apps"
  fi
  local gui; gui="$(all_mac_app_pids | sed '/^$/d' | wc -l | tr -d ' ')"
  if [[ "$gui" != "1" ]]; then
    echo "SINGLE-COPY CHECK FAILED: $gui AlbumenMac processes running (expected 1):" >&2
    ps -axo pid=,comm= | awk '$2 ~ /\/AlbumenMac$/ {print "  " $0}' >&2
    rc=1
  else
    echo "single-copy: one AlbumenMac process running"
  fi
  local srv; srv="$(lan_server_pids | sed '/^$/d' | wc -l | tr -d ' ')"
  if [[ "$srv" != "1" ]]; then
    echo "SINGLE-COPY CHECK FAILED: $srv Albumen library servers running (expected 1):" >&2
    ps -axo pid=,command= | awk '/\/albumen-mcp / && /--serve-lan/ && !/awk/ && !/tail -f/ {print "  " $0}' >&2
    rc=1
  else
    echo "single-copy: one library server running"
  fi
  return $rc
}

if [[ "$CHECK_ONLY" == "1" ]]; then
  check_single_copy
  exit $?
fi

[[ "$(uname -s)" == "Darwin" ]] || die "dev-install.sh needs macOS and Xcode."

albumen_mac_lock "dev-install" || exit $?

START=$(date +%s)
cd "$ROOT"
if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
  die "uncommitted changes in $ROOT; commit them so the install matches a gated commit."
fi
HEAD_SHA="$(git rev-parse HEAD)"

# ---------- gate stamp ----------
if [[ ! -f "$GATE_STAMP" ]]; then
  die "no requirements-gate stamp at $GATE_STAMP. Run scripts/requirements-gate.sh first."
fi
STAMPED="$(tr -d '[:space:]' < "$GATE_STAMP")"
if [[ "$STAMPED" != "$HEAD_SHA" ]]; then
  die "requirements gate stamp is for '$STAMPED', not HEAD $HEAD_SHA. Run scripts/requirements-gate.sh for this commit."
fi
log "Requirements gate passed for $HEAD_SHA."

# ---------- build from the persistent workspace ----------
bash "$ROOT/scripts/dev-workspace.sh" prepare "$HEAD_SHA"
WORKTREE="$CACHE/worktree"
export CARGO_TARGET_DIR="$CACHE/cargo-target"
DERIVED="$CACHE/DerivedData"
mkdir -p "$DERIVED"

if [[ -z "${DEVELOPMENT_TEAM:-}" && "$DO_PHONE" == "1" ]]; then
  die "DEVELOPMENT_TEAM is not set. Put DEVELOPMENT_TEAM=<team id> in $CONFIG_FILE or the environment."
fi

# Stamp a build number above every App Store Connect build, unless one was requested.
if [[ -z "${ALBUMEN_BUILD_NUMBER:-}" ]]; then
  # Pass the settings this script already sourced, so the helper sees expanded paths.
  export APP_STORE_CONNECT_API_KEY_PATH APP_STORE_CONNECT_API_KEY_ID APP_STORE_CONNECT_API_ISSUER_ID
  ALBUMEN_BUILD_NUMBER="$(bash "$ROOT/scripts/dev-build-number.sh")" || die "could not choose a build number"
fi
export ALBUMEN_BUILD_NUMBER
log "Build number for this install: $ALBUMEN_BUILD_NUMBER"
T0=$(date +%s)
log "Building the Mac app (incremental)…"
(cd "$WORKTREE" && ALBUMEN_NO_OPEN=1 ALBUMEN_BUILD_ONLY=1 CONFIGURATION="${CONFIGURATION:-Release}" ALBUMEN_DERIVED="$DERIVED" bash scripts/build-apple.sh) >"$CACHE/dev-install-mac-build.log" 2>&1 \
  || { tail -30 "$CACHE/dev-install-mac-build.log"; die "Mac build failed (log $CACHE/dev-install-mac-build.log)"; }
BUILT_MAC="$(find "$DERIVED/Build/Products" -maxdepth 2 -type d -name 'AlbumenMac.app' | head -1)"
[[ -n "$BUILT_MAC" ]] || die "AlbumenMac.app was not produced under $DERIVED"
T1=$(date +%s)
log "Mac build: $(( T1 - T0 ))s"

BUILT_IOS=""
if [[ "$DO_PHONE" == "1" || "$DO_OTA" == "1" ]]; then
  log "Building the iPhone app (incremental)…"
  (cd "$WORKTREE" && ALBUMEN_NO_OPEN=1 ALBUMEN_BUILD_ONLY=1 CONFIGURATION="${CONFIGURATION:-Release}" DEVELOPMENT_TEAM="$DEVELOPMENT_TEAM" ALBUMEN_DERIVED="$DERIVED" bash scripts/build-apple.sh) >"$CACHE/dev-install-ios-build.log" 2>&1 \
    || { tail -30 "$CACHE/dev-install-ios-build.log"; die "iPhone build failed (log $CACHE/dev-install-ios-build.log)"; }
  BUILT_IOS="$(find "$DERIVED/Build/Products" -maxdepth 2 -type d -name 'AlbumenIOS.app' -path '*iphoneos*' | head -1)"
  [[ -n "$BUILT_IOS" ]] || die "AlbumenIOS.app for a device was not produced under $DERIVED"
  T2=$(date +%s)
  log "iPhone build: $(( T2 - T1 ))s"
fi

# ---------- iPhone ----------
find_iphone() {
  local json="$CACHE/devices.json"
  xcrun devicectl list devices --json-output "$json" >/dev/null 2>&1 || return 1
  python3 - "$json" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
found = []
for d in doc.get("result", {}).get("devices", []):
    hw = d.get("hardwareProperties") or {}
    conn = d.get("connectionProperties") or {}
    if hw.get("platform") != "iOS" or hw.get("reality") != "physical":
        continue
    if hw.get("deviceType") not in (None, "iPhone"):
        continue
    if conn.get("pairingState") not in (None, "paired"):
        continue
    state = conn.get("tunnelState")
    found.append((0 if state == "connected" else 1, d.get("identifier"), (d.get("deviceProperties") or {}).get("name"), state))
found.sort(key=lambda x: x[0])
if found:
    print(found[0][1])
    sys.stderr.write("iPhone: %s (%s)\n" % (found[0][2], found[0][3]))
PY
}

if [[ "$DO_PHONE" == "1" ]]; then
  PHONE_ID="$(find_iphone || true)"
  if [[ -z "$PHONE_ID" ]]; then
    die "no paired iPhone found. Connect it by cable or the local network and try again."
  fi
  TI=$(date +%s)
  xcrun devicectl device install app --device "$PHONE_ID" "$BUILT_IOS" >"$CACHE/dev-install-ios.log" 2>&1 \
    || { cat "$CACHE/dev-install-ios.log"; die "install on the iPhone failed"; }
  IOS_BID="$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' "$BUILT_IOS/Info.plist")"
  xcrun devicectl device process launch --device "$PHONE_ID" "$IOS_BID" >/dev/null 2>&1 || log "Installed, but could not launch the iPhone app (it may be locked)."
  grep -E 'bundleID|installationURL' "$CACHE/dev-install-ios.log" | sed 's/^/  /' || true
  bash "$ROOT/scripts/uninstall-uitest-runner.sh" || log "The UI test helper could not be removed from the iPhone."
  log "iPhone install: $(( $(date +%s) - TI ))s, bundle $IOS_BID build $(/usr/libexec/PlistBuddy -c 'Print CFBundleVersion' "$BUILT_IOS/Info.plist")"
fi

# ---------- Mac ----------
mac_idle_seconds() {
  # Read all of ioreg output: stopping early sends ioreg a SIGPIPE, which pipefail turns into exit 141.
  ioreg -c IOHIDSystem | awk '/HIDIdleTime/ && !seen {printf "%d", $NF/1000000000; seen=1}'
}

quit_mac_app() {
  local pid bid
  bid="$(plist_get "$MAC_APP" CFBundleIdentifier)"
  osascript -e "tell application id \"$bid\" to quit" >/dev/null 2>&1 || true
  for _ in $(seq 1 30); do
    [[ -z "$(all_mac_app_pids)" && -z "$(lan_server_pids)" ]] && return 0
    sleep 0.5
  done
  for pid in $(all_mac_app_pids); do kill -TERM "$pid" 2>/dev/null || true; done
  for _ in $(seq 1 20); do
    [[ -z "$(all_mac_app_pids)" && -z "$(lan_server_pids)" ]] && return 0
    sleep 0.5
  done
  return 1
}

server_answers() {
  local container bid port code
  bid="$(plist_get "$MAC_APP" CFBundleIdentifier)"
  container="$HOME/Library/Containers/$bid/Data/Library/Application Support/albumen"
  port="$(tr -d '[:space:]' < "$container/lan-port.txt" 2>/dev/null || true)"
  [[ -n "$port" ]] || port=47821
  code="$(curl -s -m 5 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/v1/library" || true)"
  # Any HTTP status means the server is listening; 401 means it wants pairing, which is still an answer.
  if [[ "$code" =~ ^[1-5][0-9][0-9]$ ]]; then echo "$port $code"; return 0; fi
  return 1
}

MAC_RESULT="not requested"
if [[ "$DO_MAC" == "1" ]]; then
  IDLE="$(mac_idle_seconds)"
  if [[ "$MAC_IF_IDLE" == "1" && "$IDLE" -lt 600 ]]; then
    MAC_RESULT="not yet verified: the Mac was used $IDLE s ago"
    log "Skipping the Mac install because the Mac was used $IDLE s ago (needs 600 s idle)."
  else
    TM=$(date +%s)
    [[ -d "$MAC_APP" ]] || die "$MAC_APP is not installed. Install it once before using dev-install."
    OLD_BID="$(plist_get "$MAC_APP" CFBundleIdentifier)"
    NEW_BID="$(plist_get "$BUILT_MAC" CFBundleIdentifier)"
    [[ "$OLD_BID" == "$NEW_BID" ]] || die "bundle id mismatch: installed $OLD_BID, built $NEW_BID. Refusing to install a second app."
    [[ -w "$MAC_APP" && -w "$(dirname "$MAC_APP")" ]] || die "$MAC_APP is not writable by this user; not using sudo."

    STAGE="$(dirname "$MAC_APP")/.AlbumenMac-dev-install-new.app"
    PREV="$CACHE/previous-AlbumenMac"
    rm -rf "$STAGE"
    ditto "$BUILT_MAC" "$STAGE"
    codesign --verify --deep --strict "$STAGE" || die "the new Mac app's signature did not validate"

    log "Quitting AlbumenMac…"
    quit_mac_app || die "AlbumenMac or its library server did not quit; nothing was replaced."

    rm -rf "$PREV"
    ditto "$MAC_APP" "$PREV"
    # Replace the contents in place so the path and bundle id stay the same.
    if ! { rm -rf "$MAC_APP/Contents" && ditto "$STAGE/Contents" "$MAC_APP/Contents"; }; then
      rm -rf "$MAC_APP/Contents"; ditto "$PREV/Contents" "$MAC_APP/Contents"
      rm -rf "$STAGE"
      open "$MAC_APP" || true
      die "replacing $MAC_APP failed; restored the previous app."
    fi
    rm -rf "$STAGE"
    codesign --verify --deep --strict "$MAC_APP" || die "the installed Mac app's signature did not validate"
    log "Installed build $(plist_get "$MAC_APP" CFBundleVersion) at $MAC_APP"
    open "$MAC_APP"

    ANSWER=""
    for _ in $(seq 1 60); do
      if ANSWER="$(server_answers)"; then break; fi
      sleep 1
    done
    [[ -n "$ANSWER" ]] || die "the Mac library server did not answer within 60 s"
    log "Library server answers on port ${ANSWER% *}: HTTP ${ANSWER#* }"
    sleep 2
    if check_single_copy; then
      MAC_RESULT="installed and verified"
    else
      MAC_RESULT="installed but single-copy check failed"
      die "single-copy check failed after the Mac install"
    fi
    log "Mac install: $(( $(date +%s) - TM ))s"
  fi
fi

if [[ "$DO_OTA" == "1" ]]; then
  bash "$ROOT/scripts/ota-publish.sh"
fi

log "dev-install finished in $(( $(date +%s) - START ))s for $HEAD_SHA. Mac: $MAC_RESULT"
