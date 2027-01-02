#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Build the current commit and install it directly on this user's connected iPhone and Mac.
#
#   scripts/dev-install.sh                 build, check the gate stamp, install on iPhone and Mac
#   scripts/dev-install.sh --phone-only    install only on the connected iPhone
#   scripts/dev-install.sh --mac-only      install only on this Mac
#   scripts/dev-install.sh --mac-if-idle   install on the Mac only if nobody used it for 10 minutes
#   scripts/dev-install.sh --ota           also upload iPhone and Mac builds to internal TestFlight (scripts/ota-publish.sh)
#   scripts/dev-install.sh --check-only    only run the single-copy checks
#
# The requirements gate must have passed for exactly this commit, otherwise nothing is installed.
# The Mac app is found by its bundle id in /Applications and ~/Applications, and that one copy is
# replaced in place, keeping its path and name. If more than one copy is installed, the script
# refuses and lists them; it never removes another copy to choose between them.
# Installing over a writable TestFlight copy replaces it until the next TestFlight build arrives.
# A root-owned TestFlight or App Store copy is refused; this installer never uses sudo.
# A sandboxed installation stays sandboxed, so it keeps using the same container and settings.
# The replacement must have the same designated requirement, so saved security-scoped folder
# bookmarks and the sandbox container continue to recognize it as the same app.
# Spotlight looks up the bundle id first, at any depth in the application folders. A direct
# scan also checks every depth in those folders, including when Spotlight is disabled or stale.
# Neither lookup includes apps outside the configured application folders or apps nested inside
# another application bundle; the direct scan does not follow links to other folders.
# Staging is kept in one marked folder in the development cache, outside application folders.
# The development cache must be on the same volume as the installed app so the app can be
# moved atomically; ALBUMEN_DEV_CACHE selects that folder.
# Afterwards exactly one AlbumenMac and one library server (albumen-mcp --serve-lan) must be
# running, and there must be only one installed AlbumenMac app. Otherwise the script fails loudly.
#
# Optional local settings (never committed):
#   DEVELOPMENT_TEAM          Apple team for iPhone signing; otherwise read from local config
#   ALBUMEN_DEV_CONFIG        local config file (default: $HOME/albumen/dev-install.conf)
#   ALBUMEN_BUNDLE_PREFIX     custom bundle id prefix
#   ALBUMEN_MAC_BUNDLE_ID     exact Mac bundle id (default: AlbumenMac Release in the Xcode project)
#   ALBUMEN_MAC_INSTALL_PATH  optional check: the app found by bundle id must be at this path
#   ALBUMEN_MAC_APPLICATION_DIRS  colon-separated application folders
#                             (default: /Applications and $HOME/Applications)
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

MAC_APP=""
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
    -h|--help) sed -n '3,/^set -euo pipefail$/p' "$0" | sed '/^set -euo pipefail$/d;s/^# \{0,1\}//'; exit 0 ;;
    *) echo "Unknown option: $arg" >&2; exit 2 ;;
  esac
done

log() { printf '%s %s\n' "$(date '+%H:%M:%S')" "$*"; }
die() { printf 'DEV-INSTALL FAILED: %s\n' "$*" >&2; exit 1; }

MAC_STAGE_DIR=""
MAC_BUNDLE_ID="$(ALBUMEN_MAC_BUNDLE_ID="${ALBUMEN_MAC_BUNDLE_ID:-}" ALBUMEN_BUNDLE_PREFIX="${ALBUMEN_BUNDLE_PREFIX:-}" bash "$ROOT/scripts/mac-bundle-id.sh")" \
  || die "could not determine the Mac app's bundle id."

mac_application_roots() {
  if [[ -n "${ALBUMEN_MAC_APPLICATION_DIRS:-}" ]]; then
    local rest="$ALBUMEN_MAC_APPLICATION_DIRS" part
    while :; do
      part="${rest%%:*}"
      [[ -z "$part" ]] || printf '%s\n' "$part"
      [[ "$rest" == *:* ]] || break
      rest="${rest#*:}"
    done
  else
    printf '%s\n' /Applications "$HOME/Applications"
  fi
}

# Match the whole executable path, including application names that contain spaces.
mac_app_processes() {
  ps -axo pid=,comm= | awk '{
    cmd=$0
    sub(/^[[:space:]]*[0-9]+[[:space:]]+/, "", cmd)
    suffix="/AlbumenMac"
    if (length(cmd) >= length(suffix) && substr(cmd, length(cmd)-length(suffix)+1) == suffix) print
  }'
}
all_mac_app_pids() {
  # Any AlbumenMac GUI process, wherever it was launched from.
  mac_app_processes | awk '{print $1}'
}

plist_get() { /usr/libexec/PlistBuddy -c "Print $2" "$1/Contents/Info.plist" 2>/dev/null || true; }

# ---------- single-copy checks ----------
lan_server_pids() {
  ps -axo pid=,command= | awk '/\/albumen-mcp / && /--serve-lan/ && !/awk/ && !/tail -f/ {print $1}'
}
installed_mac_apps() {
  local roots root bid
  roots="$(mac_application_roots)"
  {
    while IFS= read -r root; do
      [[ -n "$root" && -d "$root" ]] || continue
      root="$(cd -P "$root" && pwd -P)" || return 1
      if [[ ! -r "$root" || ! -x "$root" ]]; then
        echo "Cannot read applications folder: $root" >&2
        return 1
      fi
      if command -v mdfind >/dev/null 2>&1; then
        for bid in "$MAC_BUNDLE_ID" "$PREFIX.mac"; do
          mdfind -onlyin "$root" "kMDItemCFBundleIdentifier == '$bid'" 2>/dev/null || true
        done
      fi
      # Include hidden copies such as swap leftovers, which may not end in .app.
      # Spotlight may be disabled or out of date, so also scan every depth.
      find "$root" -name Contents -prune -o \( -type d -o -type l \) -print 2>/dev/null || true
    done < <(printf '%s\n' "$roots")
  } | ALBUMEN_ACTIVE_STAGE="${MAC_STAGE_DIR:-}" ALBUMEN_SCAN_ROOTS="$roots" python3 -c '
import os, plistlib, sys

expected, prefix = sys.argv[1:]
roots = []
raw_roots = [r for r in os.environ["ALBUMEN_SCAN_ROOTS"].splitlines() if r]
for r in raw_roots:
    real = os.path.realpath(r)
    if real not in roots:
        roots.append(real)

found = {}
for line in sys.stdin:
    candidate = line.rstrip("\n")
    if not candidate.startswith("/"):
        continue
    candidate = os.path.normpath(candidate)
    # Normalize aliases of the application folders, such as /var and /private/var.
    normalized = None
    for raw in raw_roots:
        raw = os.path.normpath(raw)
        for base in (raw, os.path.realpath(raw)):
            if candidate.startswith(base.rstrip("/") + "/"):
                normalized = os.path.join(os.path.realpath(raw), candidate[len(base.rstrip("/")) + 1:])
                break
        if normalized:
            break
    if not normalized:
        continue
    parent = os.path.realpath(os.path.dirname(normalized))
    app = os.path.join(parent, os.path.basename(normalized))
    owner = next((r for r in roots if app.startswith(r.rstrip("/") + "/")), None)
    if owner is None:
        continue
    active_stage = os.environ.get("ALBUMEN_ACTIVE_STAGE", "")
    if active_stage and (app == active_stage or app.startswith(active_stage + "/")):
        continue
    relative = os.path.relpath(app, owner).split(os.sep)
    if any(part.endswith(".app") or part == "Contents" for part in relative[:-1]):
        continue
    info_path = os.path.join(app, "Contents", "Info.plist")
    try:
        with open(info_path, "rb") as f:
            info = plistlib.load(f)
    except (OSError, ValueError, plistlib.InvalidFileException):
        continue
    if not isinstance(info, dict):
        continue
    # Only Mac apps count; an iPhone app bundle has a different layout.
    exe = os.path.join(app, "Contents", "MacOS", "AlbumenMac")
    if not (os.path.isfile(exe) or info.get("CFBundleExecutable") == "AlbumenMac"):
        continue
    bid = info.get("CFBundleIdentifier", "")
    if not isinstance(bid, str):
        continue
    if bid == expected or bid.startswith(prefix + "."):
        found[app] = bid

for app in sorted(found):
    print(app)
' "$MAC_BUNDLE_ID" "$PREFIX"
}

select_mac_app() {
  local apps count app
  apps="$(installed_mac_apps)" || die "could not scan the applications folders; nothing was changed."
  count="$(printf '%s\n' "$apps" | sed '/^$/d' | wc -l | tr -d ' ')"
  if (( count > 1 )); then
    {
      echo "DEV-INSTALL FAILED: found $count installed Albumen Mac apps. Keep one copy and run the install again."
      while IFS= read -r app; do
        echo "  $app ($(plist_get "$app" CFBundleIdentifier))"
      done < <(printf '%s\n' "$apps")
      echo "No apps were removed or replaced."
    } >&2
    exit 1
  fi
  [[ "$count" == "1" ]] || die "no installed Albumen Mac app with bundle id $MAC_BUNDLE_ID was found in $(mac_application_roots | paste -sd, -). Install it once before using dev-install."

  if [[ -n "${ALBUMEN_MAC_INSTALL_PATH:-}" ]]; then
    local requested
    requested="$(cd -P "$(dirname "$ALBUMEN_MAC_INSTALL_PATH")" 2>/dev/null && pwd -P)/$(basename "$ALBUMEN_MAC_INSTALL_PATH")"
    [[ "$requested" == "$apps" ]] || die "ALBUMEN_MAC_INSTALL_PATH is $ALBUMEN_MAC_INSTALL_PATH, but bundle id $MAC_BUNDLE_ID is installed at $apps. Unset ALBUMEN_MAC_INSTALL_PATH to update the app found by bundle id."
  fi
  [[ ! -L "$apps" ]] || die "$apps is a symbolic link to an application; refusing to replace the link."
  local old_bid
  old_bid="$(plist_get "$apps" CFBundleIdentifier)"
  if [[ "$old_bid" != "$MAC_BUNDLE_ID" && "$old_bid" != "$PREFIX.mac" ]]; then
    die "bundle id mismatch: installed $old_bid, built $MAC_BUNDLE_ID. Refusing to install a second app."
  fi
  MAC_APP="$apps"
}

check_mac_replaceable() {
  python3 - "$1" <<'PY'
import os, pwd, sys

app = sys.argv[1]

def refuse(folder, owner):
    sys.exit(
        "DEV-INSTALL FAILED: " + app + " cannot be replaced by this user: "
        + folder + " is owned by " + owner + ". "
        + "Development installs never use sudo. "
        + "Replace or update this app through TestFlight, or ask the user to remove this app first "
        + "and install a development copy as themselves. Nothing was changed."
    )

def owner_name(uid):
    try:
        return pwd.getpwuid(uid).pw_name
    except KeyError:
        return str(uid)

parent = os.path.dirname(app)
uid = os.lstat(app).st_uid
if uid == 0:
    refuse(app, "root")
if not os.access(parent, os.W_OK | os.X_OK):
    refuse(parent, owner_name(os.stat(parent).st_uid))
for folder, dirs, files in os.walk(app, followlinks=False):
    uid = os.lstat(folder).st_uid
    if uid == 0 or not os.access(folder, os.W_OK | os.X_OK):
        refuse(folder, owner_name(uid))
PY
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
    mac_app_processes | sed 's/^ */  /' >&2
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

if [[ "$DO_MAC" == "1" ]]; then
  recover_mac_staging
  select_mac_app
  check_mac_replaceable "$MAC_APP" || exit 1
  log "Mac app found by bundle id: $MAC_APP"
fi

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
(cd "$WORKTREE" && ALBUMEN_NO_OPEN=1 ALBUMEN_BUILD_ONLY=1 CONFIGURATION="${CONFIGURATION:-Release}" ALBUMEN_DERIVED="$DERIVED" ALBUMEN_MAC_BUNDLE_ID="$MAC_BUNDLE_ID" bash scripts/build-apple.sh) >"$CACHE/dev-install-mac-build.log" 2>&1 \
  || { tail -30 "$CACHE/dev-install-mac-build.log"; die "Mac build failed (log $CACHE/dev-install-mac-build.log)"; }
BUILT_MAC="$(find "$DERIVED/Build/Products" -maxdepth 2 -type d -name 'AlbumenMac.app' | head -1)"
[[ -n "$BUILT_MAC" ]] || die "AlbumenMac.app was not produced under $DERIVED"
T1=$(date +%s)
log "Mac build: $(( T1 - T0 ))s"

BUILT_IOS=""
if [[ "$DO_PHONE" == "1" || "$DO_OTA" == "1" ]]; then
  log "Building the iPhone app (incremental)…"
  (cd "$WORKTREE" && ALBUMEN_NO_OPEN=1 ALBUMEN_BUILD_ONLY=1 CONFIGURATION="${CONFIGURATION:-Release}" DEVELOPMENT_TEAM="$DEVELOPMENT_TEAM" ALBUMEN_DERIVED="$DERIVED" ALBUMEN_MAC_BUNDLE_ID="$MAC_BUNDLE_ID" bash scripts/build-apple.sh) >"$CACHE/dev-install-ios-build.log" 2>&1 \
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

mac_app_is_sandboxed() {
  codesign -d --entitlements :- --xml "$1" 2>/dev/null | python3 -c '
import plistlib, sys
data = sys.stdin.buffer.read()
try:
    info = plistlib.loads(data) if data.strip() else {}
except Exception:
    sys.exit(2)
sys.exit(0 if info.get("com.apple.security.app-sandbox") is True else 1)
'
}

# Preserve the sandbox and signing team of an existing sandboxed installation,
# so the replacement opens the same container, settings and folder permissions.
prepare_mac_signing() {
  local installed="$1" staged="$2" rc=0 team identity helper
  mac_app_is_sandboxed "$installed" || rc=$?
  if [[ "$rc" != "1" && "$rc" != "0" ]]; then
    echo "Could not read the entitlements of $installed." >&2
    return 1
  fi
  if [[ "$rc" == "1" ]]; then
    return 0
  fi
  local old_bid
  old_bid="$(plist_get "$installed" CFBundleIdentifier)"
  if [[ "$old_bid" != "$MAC_BUNDLE_ID" ]]; then
    echo "$installed is a sandboxed app with bundle id $old_bid; changing it to $MAC_BUNDLE_ID would open a different container." >&2
    return 1
  fi

  team="$(codesign -dv "$installed" 2>&1 | sed -n 's/^TeamIdentifier=//p')"
  if [[ -z "$team" || "$team" == "not set" ]]; then
    identity="-"
  else
    identity="$(python3 - "$team" <<'PY'
import re, subprocess, sys

team = sys.argv[1]
identities = subprocess.run(
    ["security", "find-identity", "-v", "-p", "codesigning"],
    capture_output=True, text=True, check=False
).stdout
valid = {
    m.group(1).upper(): m.group(2)
    for m in re.finditer(r'^\s*\d+\)\s+([A-Fa-f0-9]{40})\s+"([^"]+)"', identities, re.M)
}
certs = subprocess.run(
    ["security", "find-certificate", "-a", "-Z", "-p"],
    capture_output=True, text=True, check=False
).stdout
matches = []
for block in re.split(r"(?=SHA-256 hash:)", certs):
    h = re.search(r"SHA-1 hash:\s*([A-Fa-f0-9]+)", block)
    pem = re.search(r"-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----", block, re.S)
    if not h or not pem:
        continue
    fingerprint = h.group(1).upper()
    if fingerprint not in valid:
        continue
    subject = subprocess.run(
        ["openssl", "x509", "-noout", "-subject", "-nameopt", "RFC2253"],
        input=pem.group(0), capture_output=True, text=True, check=False
    ).stdout.strip()
    if re.search(r"(?:^|[=,/])\s*OU=" + re.escape(team) + r"(?:,|/|$)", subject):
        name = valid[fingerprint]
        priority = 0 if name.startswith(("Apple Development:", "Mac Developer:")) else 1
        matches.append((priority, fingerprint))
for _, fingerprint in sorted(matches):
    print(fingerprint)
PY
)"
    [[ -n "$identity" ]] || {
      echo "DEV-INSTALL FAILED: $installed is sandboxed and signed by team $team. A signing identity for that team is needed to keep its container and folder permissions. Nothing was replaced." >&2
      return 1
    }
  fi

  helper="$MAC_STAGE_DIR/helper-entitlements.plist"
  cat >"$helper" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.app-sandbox</key><true/>
  <key>com.apple.security.inherit</key><true/>
</dict>
</plist>
PLIST
  # Several certificates can belong to one team. Choose one that preserves the
  # installed app's identity, since folder bookmarks are tied to that identity.
  local identities="$identity" signed=0
  while IFS= read -r identity; do
    [[ -n "$identity" ]] || continue
    codesign --force --timestamp=none --options runtime --entitlements "$helper" --sign "$identity" "$staged/Contents/MacOS/albumen-mcp" || return 1
    codesign --force --timestamp=none --options runtime --entitlements "$ROOT/mobile/macos/Mac/AlbumenMac.entitlements" --sign "$identity" "$staged" || return 1
    signed=1
    if verify_mac_folder_access "$installed" "$staged" 2>/dev/null; then
      break
    fi
  done <<< "$identities"
  [[ "$signed" == "1" ]] || return 1
  verify_mac_container_signing "$staged" "$team" || return 1
}

# macOS binds a sandbox container and its app-scoped security bookmarks to the
# code identity expressed by the designated requirement. The same team alone
# is not enough: App Store, development and ad hoc signatures have different
# requirements. Ad hoc requirements identify one exact build by its cdhash.
verify_mac_folder_access() {
  python3 - "$1" "$2" <<'PY'
import plistlib, subprocess, sys

installed, replacement = sys.argv[1:]

def refuse(message):
    sys.exit(
        "DEV-INSTALL FAILED: " + message + " "
        + "The installed app and its saved folder access were kept. "
        + "Sign the replacement with the same identity as the installed app, "
        + "or update the installed app through TestFlight."
    )

def entitlements(path):
    r = subprocess.run(
        ["codesign", "-d", "--entitlements", ":-", "--xml", path],
        capture_output=True
    )
    if r.returncode != 0:
        if path == installed and b"code object is not signed at all" in r.stderr:
            # Preserve support for replacing an earlier unsigned, unsandboxed build.
            return {}
        refuse("could not read signed entitlements of " + path + ".")
    try:
        value = plistlib.loads(r.stdout) if r.stdout.strip() else {}
    except Exception:
        refuse("could not read signed entitlements of " + path + ".")
    if not isinstance(value, dict):
        refuse("could not read signed entitlements of " + path + ".")
    return value

def requirements(path):
    r = subprocess.run(["codesign", "-d", "-r-", path], capture_output=True, text=True)
    if r.returncode != 0:
        refuse("could not read the designated requirement of " + path + ".")
    found = []
    for line in (r.stdout + "\n" + r.stderr).splitlines():
        line = line.strip()
        if line.startswith("# designated =>"):
            line = line[2:]
        if line.startswith("designated =>"):
            value = line[len("designated =>"):].strip()
            if value and value not in found:
                found.append(value)
    if not found:
        refuse(path + " has no designated requirement.")
    return found

old = entitlements(installed)
if old.get("com.apple.security.app-sandbox") is not True:
    # An unsandboxed installation remembers a plain folder path.
    sys.exit(0)

old_dr = requirements(installed)
new_dr = requirements(replacement)
if old_dr != new_dr:
    refuse(
        "the replacement's designated requirement differs from " + installed + ". "
        + "Installed: " + "; ".join(old_dr) + ". "
        + "Replacement: " + "; ".join(new_dr) + "."
    )
for requirement in old_dr:
    r = subprocess.run(
        ["codesign", "--verify", "--strict", "-R=" + requirement, replacement],
        capture_output=True, text=True
    )
    if r.returncode != 0:
        refuse("the replacement does not satisfy the designated requirement of " + installed + ".")

new = entitlements(replacement)
access = [
    "com.apple.security.app-sandbox",
    "com.apple.security.files.bookmarks.app-scope",
    "com.apple.security.files.bookmarks.document-scope",
    "com.apple.security.files.user-selected.read-only",
    "com.apple.security.files.user-selected.read-write",
]
for key in access:
    if key in old and new.get(key) != old[key]:
        refuse("the replacement changes " + key + ", which keeps the installed app's folder access.")
PY
}

# macOS names each sandbox container after the signed bundle identifier.
# Verify that identifier, the signing team and every sandbox entitlement
# before quitting or replacing the installed app.
verify_mac_container_signing() {
  python3 - "$1" "$2" "$MAC_BUNDLE_ID" "$ROOT/mobile/macos/Mac/AlbumenMac.entitlements" <<'PY'
import pathlib, plistlib, subprocess, sys

app, team, bundle, expected_path = sys.argv[1:]

def fail(message):
    sys.exit("Sandbox verification failed for " + app + ": " + message)

def entitlements(path):
    r = subprocess.run(
        ["codesign", "-d", "--entitlements", ":-", "--xml", path],
        capture_output=True
    )
    try:
        return plistlib.loads(r.stdout) if r.stdout.strip() else {}
    except Exception:
        fail("could not read signed entitlements of " + path)

def signature(path):
    r = subprocess.run(["codesign", "-dv", path], capture_output=True, text=True)
    result = {}
    for line in r.stdout.splitlines() + r.stderr.splitlines():
        if "=" in line:
            key, val = line.split("=", 1)
            result.setdefault(key, val)
    return result

with open(pathlib.Path(app) / "Contents/Info.plist", "rb") as f:
    info = plistlib.load(f)
if info.get("CFBundleIdentifier") != bundle:
    fail("Info.plist bundle id differs from " + bundle)

expected_team = team if team and team != "not set" else "not set"
app_signature = signature(app)
if app_signature.get("Identifier") != bundle:
    fail("signed identifier differs from " + bundle)
if app_signature.get("TeamIdentifier", "not set") != expected_team:
    fail("signed team differs from " + expected_team)

actual = entitlements(app)
with open(expected_path, "rb") as f:
    expected = plistlib.load(f)
for key, val in expected.items():
    if actual.get(key) != val:
        fail("missing or different entitlement " + key)
if actual.get("com.apple.security.app-sandbox") is not True:
    fail("the replacement is not sandboxed")

helper = str(pathlib.Path(app) / "Contents/MacOS/albumen-mcp")
helper_entitlements = entitlements(helper)
if not (helper_entitlements.get("com.apple.security.app-sandbox") is True
        and helper_entitlements.get("com.apple.security.inherit") is True):
    fail("the library server does not inherit the sandbox")
if signature(helper).get("TeamIdentifier", "not set") != expected_team:
    fail("the library server is signed by a different team")
PY
}

# Move whole bundles so the installed name and path never change.
# The previous bundle is kept in the development cache, outside Applications.
swap_mac_bundles() {
  python3 - "$MAC_APP" "$1" "$MAC_BACKUP_DIR/$(basename "$MAC_APP")" <<'PY'
import os, shutil, sys

target, staged, backup = sys.argv[1:]

def move(src, dst):
    if os.path.lexists(dst):
        raise FileExistsError("destination already exists: " + dst)
    os.rename(src, dst)

# If the cache is on another volume, keep the working backup beside the app
# during the swap. The caller copies it to the cache afterwards.
saved = backup
if os.stat(os.path.dirname(target)).st_dev != os.stat(os.path.dirname(backup)).st_dev:
    saved = os.path.join(os.path.dirname(staged), "previous-bundle")

move(target, saved)
try:
    move(staged, target)
except OSError:
    move(saved, target)
    raise
if saved != backup:
    # Keep a record of where the previous bundle is for verification rollback.
    with open(os.path.join(os.path.dirname(backup), "location"), "w") as f:
        f.write(saved)
PY
}

rollback_mac_bundles() {
  python3 - "$MAC_APP" "$1" "$MAC_BACKUP_DIR" <<'PY'
import os, sys
target, staged, backup_dir = sys.argv[1:]
record = os.path.join(backup_dir, "location")
if os.path.exists(record):
    backup = open(record).read()
else:
    backup = os.path.join(backup_dir, os.path.basename(target))
os.rename(target, staged)
os.rename(backup, target)
PY
}

# Staging belongs to Albumen only when this fixed folder carries its marker.
# The staged bundle has no .app suffix and lives outside every application folder.
mac_staging() {
  local action="$1"
  shift
  ALBUMEN_STAGING_ROOTS="$(mac_application_roots)" \
  ALBUMEN_STAGING_BUNDLE="$MAC_BUNDLE_ID" ALBUMEN_STAGING_PREFIX="$PREFIX" \
    python3 - "$action" "$CACHE" "$@" <<'PY'
import json, os, plistlib, re, shutil, stat, sys

action, cache = sys.argv[1:3]
args = sys.argv[3:]
cache = os.path.realpath(cache)
stage = os.path.join(cache, "mac-install-staging.noindex")
marker_name = ".albumen-staging"
marker_value = b"Albumen development install staging v1\n"
roots = [os.path.realpath(r) for r in os.environ["ALBUMEN_STAGING_ROOTS"].splitlines() if r]
bundle = os.environ["ALBUMEN_STAGING_BUNDLE"]
prefix = os.environ["ALBUMEN_STAGING_PREFIX"]

def fail(message):
    sys.exit("DEV-INSTALL FAILED: " + message)

def exists(path):
    return os.path.lexists(path)

def inside(path, root):
    return path == root or path.startswith(root.rstrip("/") + "/")

def owned_dir(path):
    try:
        st = os.lstat(path)
    except OSError:
        return False
    return stat.S_ISDIR(st.st_mode) and st.st_uid == os.getuid()

def regular_marker(path):
    marker = os.path.join(path, marker_name)
    try:
        if not stat.S_ISREG(os.lstat(marker).st_mode):
            return False
        with open(marker, "rb") as f:
            return f.read() == marker_value
    except OSError:
        return False

def check_location():
    application_roots = list(roots)
    application_roots += [os.path.realpath("/Applications"),
                          os.path.realpath(os.path.expanduser("~/Applications"))]
    for root in application_roots:
        if inside(stage, root):
            fail("staging folder " + stage + " is inside an applications folder. "
                 + "Set ALBUMEN_DEV_CACHE to a development folder outside application folders.")
    for root in roots:
        if inside(root, stage):
            fail("staging folder " + stage + " contains an applications folder.")

def remove_entry(path, device):
    st = os.lstat(path)
    if st.st_dev != device:
        fail("refusing to remove another volume inside staging: " + path)
    if stat.S_ISDIR(st.st_mode):
        for folder, dirs, files in os.walk(path, followlinks=False):
            for name in dirs + files:
                child = os.path.join(folder, name)
                if os.lstat(child).st_dev != device:
                    fail("refusing to remove another volume inside staging: " + child)
        shutil.rmtree(path)
    else:
        os.unlink(path)

def owned_stage():
    if not owned_dir(stage):
        fail(stage + " is not an Albumen staging folder. It was left unchanged.")
    if regular_marker(stage):
        return
    # An interruption can leave the folder empty while it is being created or removed.
    if not os.listdir(stage):
        return
    fail(stage + " has no Albumen staging marker. It was left unchanged.")

def clear_stage(remove):
    if not exists(stage):
        return
    owned_stage()
    device = os.lstat(stage).st_dev
    # Keep the marker and recovery record until all other contents are gone.
    last = ["swap.json", marker_name]
    names = [n for n in os.listdir(stage) if n not in last]
    for name in names + [n for n in last if exists(os.path.join(stage, n))]:
        if not remove and name == marker_name:
            continue
        remove_entry(os.path.join(stage, name), device)
    if remove:
        os.rmdir(stage)

def recover():
    if not exists(stage):
        return
    owned_stage()
    journal = os.path.join(stage, "swap.json")
    if exists(journal):
        try:
            if not stat.S_ISREG(os.lstat(journal).st_mode):
                raise ValueError("not a regular file")
            with open(journal) as f:
                record = json.load(f)
            target, backup = record["target"], record["backup"]
            if not isinstance(target, str) or not isinstance(backup, str):
                raise ValueError("invalid paths")
        except (OSError, ValueError, KeyError, TypeError) as e:
            fail("could not read " + journal + ": " + str(e) + ". Staging was left unchanged.")
        target_parent = os.path.realpath(os.path.dirname(target))
        backup_parent = os.path.dirname(backup)
        if (not os.path.isabs(target) or not os.path.isabs(backup)
                or not any(inside(target_parent, r) for r in roots)
                or os.path.dirname(os.path.realpath(backup_parent)) != cache
                or not os.path.basename(backup_parent).startswith("previous-AlbumenMac-new.")
                or os.path.islink(backup_parent)):
            fail("the recovery record in " + stage + " names an unexpected path. Staging was left unchanged.")
        if not exists(target):
            if exists(backup) and not os.path.islink(backup):
                os.rename(backup, target)
                print("Restored " + target + " after an interrupted install.", file=sys.stderr)
            else:
                fail("an interrupted install left " + target + " missing. "
                     + "Staging and backups were left unchanged at " + stage + ".")
    previous = os.path.join(stage, "previous-bundle")
    if exists(previous):
        fail("the previous app is kept at " + previous + ". Staging was left unchanged.")

def remove_legacy():
    # Earlier versions staged beside the installed app in a randomly named folder.
    # Remove only folders matching that version's name and contents.
    pattern = re.compile(r"^\.AlbumenMac-dev-install\.[A-Za-z0-9]{6}$")
    seen = set()
    for root in roots:
        if not os.path.isdir(root):
            continue
        for folder, dirs, files in os.walk(root, followlinks=False):
            for name in list(dirs):
                path = os.path.join(folder, name)
                if os.path.islink(path):
                    dirs.remove(name)
                    continue
                if name == "Contents" or name.endswith(".app"):
                    dirs.remove(name)
                    continue
                if not pattern.match(name):
                    continue
                dirs.remove(name)
                if path in seen or not owned_dir(path):
                    continue
                seen.add(path)
                recognized = True
                bundles = 0
                try:
                    for entry in os.listdir(path):
                        child = os.path.join(path, entry)
                        st = os.lstat(child)
                        if entry == "helper-entitlements.plist" and stat.S_ISREG(st.st_mode):
                            with open(child, "rb") as f:
                                data = plistlib.load(f)
                            if not (isinstance(data, dict)
                                    and data.get("com.apple.security.app-sandbox") is True
                                    and data.get("com.apple.security.inherit") is True):
                                recognized = False
                        elif stat.S_ISDIR(st.st_mode) and entry != "previous-bundle":
                            bundles += 1
                            info_path = os.path.join(child, "Contents", "Info.plist")
                            if exists(info_path):
                                try:
                                    with open(info_path, "rb") as f:
                                        info = plistlib.load(f)
                                    bid = info.get("CFBundleIdentifier", "")
                                    if not isinstance(bid, str) or not (bid == bundle or bid.startswith(prefix + ".")):
                                        recognized = False
                                except (OSError, ValueError, plistlib.InvalidFileException):
                                    # A partial copy may end in the middle of its Info.plist.
                                    if not entry.endswith(".app"):
                                        recognized = False
                            elif not entry.endswith(".app") and os.listdir(child):
                                if not set(os.listdir(child)).issubset({"Contents"}):
                                    recognized = False
                        else:
                            # Includes previous-bundle, which may be the only saved app.
                            recognized = False
                    if bundles > 1:
                        recognized = False
                    if recognized:
                        remove_entry(path, os.lstat(folder).st_dev)
                        print("Removed interrupted installation staging: " + path, file=sys.stderr)
                    else:
                        print("Left " + path + " unchanged because it is not a recognized staging copy.", file=sys.stderr)
                except (OSError, ValueError, plistlib.InvalidFileException) as e:
                    print("Could not clear " + path + ": " + str(e), file=sys.stderr)


check_location()

if action == "recover":
    recover()
    clear_stage(remove=True)
    remove_legacy()
elif action == "prepare":
    target, built = args
    recover()
    for other in (target, built):
        other = os.path.realpath(other)
        if inside(other, stage) or inside(stage, other):
            fail("staging folder " + stage + " overlaps " + other + ".")
    os.makedirs(cache, exist_ok=True)
    if os.stat(cache).st_dev != os.stat(os.path.dirname(target)).st_dev:
        fail("the development cache " + cache + " is on a different volume from " + target + ". "
             + "Set ALBUMEN_DEV_CACHE to a development folder on the same volume as the installed app, "
             + "outside application folders. Nothing was replaced.")
    if exists(stage):
        clear_stage(remove=False)
    else:
        os.mkdir(stage, 0o700)
    marker = os.path.join(stage, marker_name)
    if not exists(marker):
        with open(marker, "xb") as f:
            f.write(marker_value)
    print(stage)
elif action == "journal":
    owned_stage()
    target, backup = args
    journal = os.path.join(stage, "swap.json")
    temporary = os.path.join(stage, "swap.json.tmp")
    with open(temporary, "w") as f:
        json.dump({"target": os.path.abspath(target), "backup": os.path.abspath(backup)}, f)
    os.replace(temporary, journal)
elif action == "clear":
    recover()
    clear_stage(remove=True)
else:
    fail("unknown staging action: " + action)
PY

}

recover_mac_staging() {
  mac_staging recover || die "could not prepare Mac installation staging; no unrecognized files were removed."
}

finish_mac_staging() {
  local status=$?
  trap - EXIT
  trap '' INT TERM HUP
  if [[ -n "${MAC_STAGE_DIR:-}" && "${MAC_STAGE_KEEP:-0}" != "1" ]]; then
    if mac_staging clear; then
      MAC_STAGE_DIR=""
    else
      echo "Staging was kept at $MAC_STAGE_DIR." >&2
    fi
  fi
  if [[ -n "${MAC_BACKUP_DIR:-}" && -d "$MAC_BACKUP_DIR" ]]; then
    rmdir "$MAC_BACKUP_DIR" 2>/dev/null || true
  fi
  exit "$status"
}

clear_current_mac_stage() {
  [[ -n "${MAC_STAGE_DIR:-}" ]] || return 0
  if mac_staging clear; then
    MAC_STAGE_DIR=""
  else
    echo "Staging was kept at $MAC_STAGE_DIR." >&2
    return 1
  fi
}

install_mac_build() {
  local new_bid selected stage backup_parent old
  new_bid="$(plist_get "$BUILT_MAC" CFBundleIdentifier)"
  [[ -n "$new_bid" && "$new_bid" == "$MAC_BUNDLE_ID" ]] || die "built Mac app has bundle id '$new_bid', expected '$MAC_BUNDLE_ID'."

  recover_mac_staging
  select_mac_app
  selected="$MAC_APP"
  check_mac_replaceable "$MAC_APP" || exit 1

  mkdir -p "$CACHE"
  CACHE="$(cd -P "$CACHE" && pwd -P)" || die "could not open the development cache."
  MAC_STAGE_KEEP=0
  MAC_BACKUP_DIR=""
  MAC_STAGE_DIR="$(mac_staging prepare "$MAC_APP" "$BUILT_MAC")" || die "could not create a staging folder."
  trap finish_mac_staging EXIT
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM
  MAC_BACKUP_DIR="$(mktemp -d "$CACHE/previous-AlbumenMac-new.XXXXXX")" || die "could not create a backup folder."
  stage="$MAC_STAGE_DIR/new-bundle"

  if ! ditto "$BUILT_MAC" "$stage"; then
    clear_current_mac_stage || true
    rm -rf "$MAC_BACKUP_DIR"
    die "could not copy the new Mac app; nothing was replaced."
  fi
  if ! prepare_mac_signing "$MAC_APP" "$stage"; then
    clear_current_mac_stage || true
    rm -rf "$MAC_BACKUP_DIR"
    die "could not preserve the installed Mac app's sandbox signing; nothing was replaced."
  fi
  if ! verify_mac_folder_access "$MAC_APP" "$stage"; then
    clear_current_mac_stage || true
    rmdir "$MAC_BACKUP_DIR" 2>/dev/null || true
    die "the replacement cannot keep the installed Mac app's folder access; nothing was replaced."
  fi
  if ! codesign --verify --deep --strict "$stage"; then
    clear_current_mac_stage || true
    rm -rf "$MAC_BACKUP_DIR"
    die "the new Mac app's signature did not validate"
  fi

  # The application folders may have changed while the new app was being prepared.
  local current
  current="$(installed_mac_apps)" || current=""
  if [[ "$current" != "$selected" ]]; then
    clear_current_mac_stage || true
    rm -rf "$MAC_BACKUP_DIR"
    select_mac_app
    die "the installed Mac app changed during preparation; nothing was replaced."
  fi

  log "Quitting AlbumenMac…"
  if ! quit_mac_app; then
    clear_current_mac_stage || true
    rm -rf "$MAC_BACKUP_DIR"
    die "AlbumenMac or its library server did not quit; nothing was replaced."
  fi

  current="$(installed_mac_apps)" || current=""
  if [[ "$current" != "$selected" ]] || ! check_mac_replaceable "$MAC_APP"; then
    clear_current_mac_stage || true
    rm -rf "$MAC_BACKUP_DIR"
    [[ -d "$selected" ]] && open "$selected" || true
    die "the installed Mac app changed or cannot be replaced; nothing was replaced."
  fi

  if ! verify_mac_folder_access "$MAC_APP" "$stage"; then
    clear_current_mac_stage || true
    rm -rf "$MAC_BACKUP_DIR"
    open "$selected" || true
    die "the installed Mac app's signing identity changed; nothing was replaced."
  fi

  mac_staging journal "$MAC_APP" "$MAC_BACKUP_DIR/$(basename "$MAC_APP")" || die "could not record the replacement; the installed app was not replaced."
  if ! swap_mac_bundles "$stage"; then
    if [[ -e "$MAC_STAGE_DIR/previous-bundle" || ! -e "$MAC_APP" ]]; then
      MAC_STAGE_KEEP=1
      die "replacing $MAC_APP failed; the previous app is kept in $MAC_BACKUP_DIR or $MAC_STAGE_DIR for recovery."
    fi
    clear_current_mac_stage || true
    [[ -d "$selected" ]] && open "$selected" || true
    die "replacing $MAC_APP failed; the previous app was kept."
  fi

  if ! codesign --verify --deep --strict "$MAC_APP" || [[ "$(plist_get "$MAC_APP" CFBundleIdentifier)" != "$MAC_BUNDLE_ID" ]]; then
    if rollback_mac_bundles "$stage"; then
      clear_current_mac_stage || true
      rm -rf "$MAC_BACKUP_DIR"
      open "$MAC_APP" || true
      die "the installed Mac app did not validate; restored the previous app."
    fi
    MAC_STAGE_KEEP=1
    die "the installed Mac app did not validate, and restoring it failed. Previous app is in $MAC_BACKUP_DIR or $MAC_STAGE_DIR."
  fi

  if [[ -f "$MAC_BACKUP_DIR/location" ]]; then
    local previous
    previous="$(cat "$MAC_BACKUP_DIR/location")"
    if ditto "$previous" "$MAC_BACKUP_DIR/$(basename "$MAC_APP")"; then
      if rm -rf "$previous"; then
        rm -f "$MAC_BACKUP_DIR/location"
      else
        die "installed $MAC_APP, but the previous app remains at $previous."
      fi
    else
      # Restore the original rather than leave two installed copies.
      if rollback_mac_bundles "$stage"; then
        clear_current_mac_stage || true
        rm -rf "$MAC_BACKUP_DIR"
        open "$MAC_APP" || true
        die "could not save the previous app to the cache; restored the previous app."
      fi
      die "could not save the previous app; it remains at $previous."
    fi
  fi

  clear_current_mac_stage || die "installed $MAC_APP, but could not clear its staging folder."

  # Retain one previous version, as before.
  backup_parent="$CACHE/previous-AlbumenMac"
  for old in "$backup_parent" "$CACHE"/previous-AlbumenMac-new.*; do
    [[ -e "$old" ]] || continue
    [[ "$old" != "$MAC_BACKUP_DIR" ]] || continue
    rm -rf "$old" 2>/dev/null || log "Could not remove the older backup $old."
  done
  if ! mv "$MAC_BACKUP_DIR/$(basename "$MAC_APP")" "$backup_parent"; then
    log "Previous app kept at $MAC_BACKUP_DIR."
  else
    rmdir "$MAC_BACKUP_DIR" 2>/dev/null || true
  fi

  trap - EXIT HUP INT TERM
  log "Installed build $(plist_get "$MAC_APP" CFBundleVersion) at $MAC_APP"
  open "$MAC_APP"
}

MAC_RESULT="not requested"
if [[ "$DO_MAC" == "1" ]]; then
  IDLE="$(mac_idle_seconds)"
  if [[ "$MAC_IF_IDLE" == "1" && "$IDLE" -lt 600 ]]; then
    MAC_RESULT="not yet verified: the Mac was used $IDLE s ago"
    log "Skipping the Mac install because the Mac was used $IDLE s ago (needs 600 s idle)."
  else
    TM=$(date +%s)
    install_mac_build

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
