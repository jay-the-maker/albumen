#!/usr/bin/env bash
# Build the Albumen Mac library app, and, when a development team is set,
# build the iPhone app and install it on a connected iPhone.
#
# The Mac app is ad-hoc signed so it can open on this Mac without a paid
# account. The iPhone app uses automatic signing and a free personal team.
# It has no iCloud, push, or app-group capability.
#
#   scripts/build-apple.sh
#   DEVELOPMENT_TEAM=ABCDE12345 scripts/build-apple.sh
#   ALBUMEN_BUNDLE_PREFIX=photos.albumen.browse DEVELOPMENT_TEAM=ABCDE12345 scripts/build-apple.sh
#
# ALBUMEN_BUILD_ONLY=1 builds without installing on a device.
# DEVICE_UDID overrides device discovery. ALBUMEN_NO_OPEN=1 skips opening
# the Mac app. The bundle prefix defaults to photos.albumen.browse.
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "scripts/build-apple.sh needs macOS and Xcode. This machine is $(uname -s)." >&2
  exit 1
fi
if ! command -v xcodebuild >/dev/null 2>&1; then
  echo "xcodebuild is not on PATH. Install Xcode and open it once so the license is accepted." >&2
  exit 1
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# One Mac job at a time: wait in line for the shared lock (scripts/mac-lock.sh).
# shellcheck source=scripts/mac-lock.sh
source "$ROOT/scripts/mac-lock.sh"
albumen_mac_lock "build-apple.sh" || exit $?
PROJECT="$ROOT/mobile/macos/Albumen.xcodeproj"
DERIVED="${ALBUMEN_DERIVED:-$ROOT/build/apple}"
PREFIX="${ALBUMEN_BUNDLE_PREFIX:-photos.albumen.browse}"
MAC_BUNDLE_ID="$(ALBUMEN_MAC_BUNDLE_ID="${ALBUMEN_MAC_BUNDLE_ID:-}" ALBUMEN_BUNDLE_PREFIX="${ALBUMEN_BUNDLE_PREFIX:-}" bash "$ROOT/scripts/mac-bundle-id.sh")"
ARCH="$(uname -m)"
CONFIG="${CONFIGURATION:-Debug}"
# ALBUMEN_BUILD_NUMBER stamps CFBundleVersion (used by dev-install.sh).
BUILD_NUMBER_ARGS=()
if [[ -n "${ALBUMEN_BUILD_NUMBER:-}" ]]; then
  BUILD_NUMBER_ARGS=("CURRENT_PROJECT_VERSION=${ALBUMEN_BUILD_NUMBER}")
fi

echo "Albumen Apple build"
echo "  project: $PROJECT"
echo "  derived: $DERIVED"
echo "  prefix:  $PREFIX"
echo "  Mac bundle: $MAC_BUNDLE_ID"
echo "  arch:    $ARCH"

if [[ -z "${CARGO_TARGET_DIR:-}" ]]; then
  export CARGO_TARGET_DIR="$DERIVED/cargo-target"
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo is not on PATH. Use the Rust toolchain installed with rustup." >&2
  exit 1
fi
echo "Building albumen-mcp (default features, no onnx)…"
echo "  cargo target: $CARGO_TARGET_DIR"
(
  cd "$ROOT"
  cargo build --release --locked -p albumen-mcp
)
MCP_BIN="$CARGO_TARGET_DIR/release/albumen-mcp"
if [[ ! -x "$MCP_BIN" ]]; then
  echo "albumen-mcp was not produced at $MCP_BIN" >&2
  exit 1
fi

echo "Building AlbumenMac…"
xcodebuild \
  -project "$PROJECT" \
  -scheme AlbumenMac \
  -configuration "$CONFIG" \
  -destination "platform=macOS,arch=${ARCH}" \
  -derivedDataPath "$DERIVED" \
  CODE_SIGN_IDENTITY="-" \
  CODE_SIGN_STYLE=Manual \
  CODE_SIGNING_REQUIRED=NO \
  CODE_SIGNING_ALLOWED=YES \
  PRODUCT_BUNDLE_IDENTIFIER="$MAC_BUNDLE_ID" \
  ${BUILD_NUMBER_ARGS[@]+"${BUILD_NUMBER_ARGS[@]}"} \
  build

MAC_APP=""
while IFS= read -r app; do
  MAC_APP="$app"
  break
done < <(find "$DERIVED/Build/Products" -type d -name 'AlbumenMac.app')
if [[ -z "$MAC_APP" ]]; then
  echo "AlbumenMac.app was not produced under $DERIVED" >&2
  exit 1
fi
MACOS_DIR="$MAC_APP/Contents/MacOS"
mkdir -p "$MACOS_DIR"
cp "$MCP_BIN" "$MACOS_DIR/albumen-mcp"
chmod +x "$MACOS_DIR/albumen-mcp"
codesign --force --sign - "$MACOS_DIR/albumen-mcp"
codesign --force --sign - "$MAC_APP"
if [[ ! -e "$MACOS_DIR/albumen-mcp" ]]; then
  echo "Contents/MacOS/albumen-mcp is missing from $MAC_APP" >&2
  exit 1
fi
if ! "$MACOS_DIR/albumen-mcp" --version >/dev/null 2>&1; then
  echo "albumen-mcp --version did not run: $MACOS_DIR/albumen-mcp" >&2
  exit 1
fi
if ! codesign --verify --strict "$MACOS_DIR/albumen-mcp"; then
  echo "The ad-hoc signature on $MACOS_DIR/albumen-mcp did not validate." >&2
  exit 1
fi
if ! codesign --verify --strict "$MAC_APP"; then
  echo "The ad-hoc signature on $MAC_APP did not validate." >&2
  exit 1
fi
bash "$ROOT/scripts/check-mac-video-link.sh" "$MAC_APP"
echo "Mac app: $MAC_APP"
echo "  bundled: $MACOS_DIR/albumen-mcp"
if [[ "${ALBUMEN_NO_OPEN:-}" != "1" ]]; then
  open "$MAC_APP"
fi

if [[ -z "${DEVELOPMENT_TEAM:-}" ]]; then
  echo "iPhone app was not built. Set DEVELOPMENT_TEAM to your personal team id and run this script again."
  echo "The team id is in Xcode > Settings > Accounts, after the team name."
  exit 0
fi

UDID="${DEVICE_UDID:-}"
if [[ -z "$UDID" ]] && command -v python3 >/dev/null 2>&1 && xcrun devicectl list devices --json-output "$DERIVED/devices.json" >/dev/null 2>&1; then
  UDID="$(python3 - "$DERIVED/devices.json" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
devices = doc.get("result", {}).get("devices", [])
for device in devices:
    hw = device.get("hardwareProperties") or {}
    conn = device.get("connectionProperties") or {}
    if hw.get("platform") != "iOS":
        continue
    if hw.get("reality") not in (None, "physical"):
        continue
    if conn.get("tunnelState") not in (None, "connected"):
        continue
    ident = device.get("identifier") or device.get("hardwareProperties", {}).get("udid")
    if ident:
        print(ident)
        break
PY
)"
fi

IOS_DESTINATION="generic/platform=iOS"
if [[ -n "$UDID" ]]; then
  IOS_DESTINATION="id=${UDID}"
  echo "iPhone: $UDID"
else
  echo "No connected iPhone found. Building for a generic iOS device. Plug the iPhone in and rerun to install."
fi

echo "Building AlbumenIOS…"
xcodebuild \
  -project "$PROJECT" \
  -scheme AlbumenIOS \
  -configuration "$CONFIG" \
  -destination "$IOS_DESTINATION" \
  -derivedDataPath "$DERIVED" \
  -allowProvisioningUpdates \
  -allowProvisioningDeviceRegistration \
  DEVELOPMENT_TEAM="$DEVELOPMENT_TEAM" \
  CODE_SIGN_STYLE=Automatic \
  PRODUCT_BUNDLE_IDENTIFIER="${PREFIX}.ios" \
  ${BUILD_NUMBER_ARGS[@]+"${BUILD_NUMBER_ARGS[@]}"} \
  build

IOS_APP=""
while IFS= read -r app; do
  IOS_APP="$app"
  break
done < <(find "$DERIVED/Build/Products" -type d -name 'AlbumenIOS.app')
if [[ -z "$IOS_APP" ]]; then
  echo "AlbumenIOS.app was not produced under $DERIVED" >&2
  exit 1
fi
echo "iPhone app: $IOS_APP"

if [[ -n "$UDID" ]]; then
  # A device install needs scripts/requirements-gate.sh to have passed for this commit.
  # ALBUMEN_SKIP_REQUIREMENTS_GATE=1 is the emergency override and is off by default.
  GATE_STAMP="${ALBUMEN_GATE_STAMP:-$DERIVED/requirements-gate.stamp}"
  HEAD_SHA="$(git -C "$ROOT" rev-parse HEAD)"
  if [[ -n "$(git -C "$ROOT" status --porcelain --untracked-files=no)" ]]; then
    HEAD_SHA="$HEAD_SHA+dirty"
  fi
  if [[ "${ALBUMEN_SKIP_REQUIREMENTS_GATE:-0}" == "1" ]]; then
    echo "Requirements gate skipped by ALBUMEN_SKIP_REQUIREMENTS_GATE=1."
  elif [[ ! -f "$GATE_STAMP" ]] || [[ "$(cat "$GATE_STAMP")" != "$HEAD_SHA" ]]; then
    echo "Refusing to install on a device: scripts/requirements-gate.sh has not passed for $HEAD_SHA." >&2
    echo "Run scripts/requirements-gate.sh, then install again." >&2
    exit 1
  else
    echo "Requirements gate passed for $HEAD_SHA."
  fi
  if [[ "${ALBUMEN_BUILD_ONLY:-0}" == "1" ]]; then
    echo "ALBUMEN_BUILD_ONLY=1: built the iPhone app without installing it."
  else
    xcrun devicectl device install app --device "$UDID" "$IOS_APP"
    xcrun devicectl device process launch --device "$UDID" "${PREFIX}.ios" || true
    echo "Installed and launched ${PREFIX}.ios on $UDID"
  fi
fi
