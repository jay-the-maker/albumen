#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Archive the Albumen Mac app for internal TestFlight / App Store Connect, and
# optionally export a .pkg or upload directly to App Store Connect.
#
# The Mac build shares the iPhone app record (universal purchase), so it uses
# the iPhone bundle ID photos.albumen.browse.ios. It is archived with the App
# Sandbox and Mac/AlbumenMac.entitlements: access to folders the
# person chooses, app-scoped bookmarks, and network client/server for the LAN
# library server. The bundled albumen-mcp helper is copied into the archive
# and signed before export.
#
# Required:
#   DEVELOPMENT_TEAM=<10-char Apple Team ID>
#
# Optional:
#   ALBUMEN_MAC_BUNDLE_ID=photos.albumen.browse.ios   Bundle ID (must match the app record)
#   MARKETING_VERSION=0.1.0                       Override CFBundleShortVersionString
#   CURRENT_PROJECT_VERSION=1                     Override CFBundleVersion (TestFlight build #)
#   ALBUMEN_BUILD_NUMBER=1                        Alias for CURRENT_PROJECT_VERSION
#   CONFIGURATION=Release                         Xcode build configuration
#   ALBUMEN_DERIVED=<path>                        DerivedData & output root (default: ~/albumen/runs/mac-testflight-archive)
#   ALBUMEN_ARCHIVE_PATH=<path>                   Output .xcarchive path
#   ALBUMEN_SKIP_GATE=1                           Skip scripts/requirements-gate.sh (only when the gate already passed for this commit)
#   ALBUMEN_EXPORT_PKG=1                          Run -exportArchive (method=app-store-connect, export)
#   ALBUMEN_UPLOAD=1                              Run -exportArchive (method=app-store-connect, upload)
#   APP_STORE_CONNECT_API_KEY_PATH=<path.p8>      Optional ASC API key for headless upload
#   APP_STORE_CONNECT_API_KEY_ID=<key id>         Optional ASC API key id
#   APP_STORE_CONNECT_API_ISSUER_ID=<issuer uuid> Optional ASC API issuer id
#
# Examples:
#   DEVELOPMENT_TEAM=ABCDE12345 scripts/archive-macos-testflight.sh
#   DEVELOPMENT_TEAM=ABCDE12345 CURRENT_PROJECT_VERSION=1 ALBUMEN_UPLOAD=1 scripts/archive-macos-testflight.sh
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "scripts/archive-macos-testflight.sh requires macOS and Xcode. This machine is $(uname -s)." >&2
  exit 1
fi
if ! command -v xcodebuild >/dev/null 2>&1; then
  echo "xcodebuild is not on PATH. Install Xcode and accept its license first." >&2
  exit 1
fi
if [[ -z "${DEVELOPMENT_TEAM:-}" ]]; then
  echo "DEVELOPMENT_TEAM is required (10-character Apple Developer Team ID)." >&2
  exit 1
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# One Mac job at a time: wait in line for the shared lock (scripts/mac-lock.sh).
# shellcheck source=scripts/mac-lock.sh
source "$ROOT/scripts/mac-lock.sh"
albumen_mac_lock "archive-macos-testflight.sh" || exit $?
PROJECT="$ROOT/mobile/macos/Albumen.xcodeproj"
DERIVED="${ALBUMEN_DERIVED:-$HOME/albumen/runs/mac-testflight-archive}"
ARCHIVE_PATH="${ALBUMEN_ARCHIVE_PATH:-$DERIVED/AlbumenMac.xcarchive}"
EXPORT_DIR="$DERIVED/TestFlightExport"
BUNDLE_ID="$(ALBUMEN_MAC_BUNDLE_ID="${ALBUMEN_MAC_BUNDLE_ID:-}" ALBUMEN_BUNDLE_PREFIX="${ALBUMEN_BUNDLE_PREFIX:-}" bash "$ROOT/scripts/mac-bundle-id.sh")"
CONFIG="${CONFIGURATION:-Release}"
BUILD_NUM="${CURRENT_PROJECT_VERSION:-${ALBUMEN_BUILD_NUMBER:-}}"
MKT_VER="${MARKETING_VERSION:-}"
ENTITLEMENTS="$ROOT/mobile/macos/Mac/AlbumenMac.entitlements"

INFO_PLIST="$ROOT/mobile/macos/Mac/Info.plist"
PRIVACY_PLIST="$ROOT/mobile/macos/Shared/PrivacyInfo.xcprivacy"
ICON_PNG="$ROOT/mobile/macos/iOS/Assets.xcassets/AppIcon.appiconset/AppIcon-1024.png"

export PATH="$HOME/.cargo/bin:$HOME/albumen/rust/bin:/opt/homebrew/bin:$PATH"

echo "Albumen Mac TestFlight archive"
echo "  project: $PROJECT"
echo "  derived: $DERIVED"
echo "  archive: $ARCHIVE_PATH"
echo "  bundle:  $BUNDLE_ID"
echo "  config:  $CONFIG"
echo "  commit:  $(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)"

# 1. Pre-flight packaging compliance checks
plutil -lint "$INFO_PLIST" >/dev/null
plutil -lint "$PRIVACY_PLIST" >/dev/null
plutil -lint "$ENTITLEMENTS" >/dev/null
NON_EXEMPT="$(plutil -extract ITSAppUsesNonExemptEncryption raw "$INFO_PLIST" 2>/dev/null || true)"
if [[ "$NON_EXEMPT" != "false" ]]; then
  echo "Mac/Info.plist must set ITSAppUsesNonExemptEncryption = false (found: '${NON_EXEMPT:-missing}')." >&2
  exit 1
fi
for key in com.apple.security.app-sandbox com.apple.security.files.user-selected.read-only; do
  if [[ "$(plutil -extract "${key//./\\.}" raw "$ENTITLEMENTS" 2>/dev/null || true)" != "true" ]]; then
    echo "Mac/AlbumenMac.entitlements must set $key = true." >&2
    exit 1
  fi
done
# Read-write access to a folder the person chooses is needed so backups from
# paired devices can be saved in the chosen archive destination. The photo
# folder is opened for reading, and archive copies are written only through
# ingest/src/dest.rs after their fingerprint is checked (R2, R3).
if [[ "$(plutil -extract "com\.apple\.security\.files\.user-selected\.read-write" raw "$ENTITLEMENTS" 2>/dev/null || true)" != "true" ]]; then
  echo "Mac/AlbumenMac.entitlements must set com.apple.security.files.user-selected.read-write = true so backups can be saved." >&2
  exit 1
fi

# 2. Requirements gate (default on)
if [[ "${ALBUMEN_SKIP_GATE:-0}" != "1" ]]; then
  echo "Running scripts/requirements-gate.sh…"
  bash "$ROOT/scripts/requirements-gate.sh"
else
  echo "Skipping scripts/requirements-gate.sh (ALBUMEN_SKIP_GATE=1)."
fi

# 3. Build the bundled helper
mkdir -p "$DERIVED"
if [[ -z "${CARGO_TARGET_DIR:-}" ]]; then
  export CARGO_TARGET_DIR="$DERIVED/cargo-target"
fi
echo "Building albumen-mcp (release)…"
(cd "$ROOT" && cargo build --release --locked -p albumen-mcp)
MCP_BIN="$CARGO_TARGET_DIR/release/albumen-mcp"
# The app is archived for the architectures the bundled helper was built for,
# so every slice of the app has a helper that runs.
HELPER_ARCHS="$(lipo -archs "$MCP_BIN" | tr ' ' '\n' | sed 's/^aarch64$/arm64/' | tr '\n' ' ' | sed 's/ $//')"
echo "  helper architectures: $HELPER_ARCHS"
if [[ ! -x "$MCP_BIN" ]]; then
  echo "albumen-mcp was not produced at $MCP_BIN" >&2
  exit 1
fi

# 4. App icon: the same artwork as the iPhone app, scaled to the Mac sizes.
if [[ ! -f "$ICON_PNG" ]]; then
  python3 "$ROOT/scripts/generate-ios-appicon.py" "$ICON_PNG"
fi
# The Mac App Store requires a compiled asset catalog, so the Mac AppIcon set
# is filled from the same artwork before the archive.
# The Xcode project's Mac build phase generates the same set for every build.
python3 "$ROOT/scripts/generate-macos-appicon.py"
ICONSET="$DERIVED/AppIcon.iconset"
ICNS="$DERIVED/AppIcon.icns"
rm -rf "$ICONSET"
mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z "$double" "$double" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$ICNS"

# 5. Archive generic/platform=macOS with the App Sandbox
rm -rf "$ARCHIVE_PATH"

AUTH_ARGS=()
if [[ -n "${APP_STORE_CONNECT_API_KEY_PATH:-}" || -n "${APP_STORE_CONNECT_API_KEY_ID:-}" || -n "${APP_STORE_CONNECT_API_ISSUER_ID:-}" ]]; then
  if [[ -z "${APP_STORE_CONNECT_API_KEY_PATH:-}" || -z "${APP_STORE_CONNECT_API_KEY_ID:-}" || -z "${APP_STORE_CONNECT_API_ISSUER_ID:-}" ]]; then
    echo "Set all three of APP_STORE_CONNECT_API_KEY_PATH, APP_STORE_CONNECT_API_KEY_ID, and APP_STORE_CONNECT_API_ISSUER_ID." >&2
    exit 1
  fi
  AUTH_ARGS=(
    -authenticationKeyPath "$APP_STORE_CONNECT_API_KEY_PATH"
    -authenticationKeyID "$APP_STORE_CONNECT_API_KEY_ID"
    -authenticationKeyIssuerID "$APP_STORE_CONNECT_API_ISSUER_ID"
  )
fi

VERSION_ARGS=()
if [[ -n "$MKT_VER" ]]; then
  VERSION_ARGS+=("MARKETING_VERSION=$MKT_VER")
fi
if [[ -n "$BUILD_NUM" ]]; then
  VERSION_ARGS+=("CURRENT_PROJECT_VERSION=$BUILD_NUM")
fi

echo "Archiving AlbumenMac (generic/platform=macOS, sandboxed)…"
xcodebuild archive \
  -project "$PROJECT" \
  -scheme AlbumenMac \
  -configuration "$CONFIG" \
  -destination "generic/platform=macOS" \
  -archivePath "$ARCHIVE_PATH" \
  -derivedDataPath "$DERIVED" \
  -allowProvisioningUpdates \
  ${AUTH_ARGS[@]+"${AUTH_ARGS[@]}"} \
  DEVELOPMENT_TEAM="$DEVELOPMENT_TEAM" \
  CODE_SIGN_STYLE=Automatic \
  CODE_SIGN_IDENTITY="Apple Development" \
  CODE_SIGNING_REQUIRED=YES \
  ENABLE_APP_SANDBOX=YES \
  CODE_SIGN_ENTITLEMENTS="$ENTITLEMENTS" \
  PRODUCT_BUNDLE_IDENTIFIER="$BUNDLE_ID" \
  ARCHS="$HELPER_ARCHS" \
  ONLY_ACTIVE_ARCH=NO \
  ${VERSION_ARGS[@]+"${VERSION_ARGS[@]}"}

# 6. Add the helper and icon, then verify the archive
APP_BUNDLE="$ARCHIVE_PATH/Products/Applications/AlbumenMac.app"
if [[ ! -d "$APP_BUNDLE" ]]; then
  echo "Archive did not produce $APP_BUNDLE" >&2
  exit 1
fi
MACOS_DIR="$APP_BUNDLE/Contents/MacOS"
cp "$MCP_BIN" "$MACOS_DIR/albumen-mcp"
chmod +x "$MACOS_DIR/albumen-mcp"
cp "$ICNS" "$APP_BUNDLE/Contents/Resources/AppIcon.icns"
/usr/libexec/PlistBuddy -c "Delete :CFBundleIconFile" "$APP_BUNDLE/Contents/Info.plist" >/dev/null 2>&1 || true
/usr/libexec/PlistBuddy -c "Add :CFBundleIconFile string AppIcon" "$APP_BUNDLE/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Delete :CFBundleIconName" "$APP_BUNDLE/Contents/Info.plist" >/dev/null 2>&1 || true
/usr/libexec/PlistBuddy -c "Add :CFBundleIconName string AppIcon" "$APP_BUNDLE/Contents/Info.plist"

APP_ENTITLEMENTS="$DERIVED/archived-app-entitlements.plist"
codesign -d --entitlements :- "$APP_BUNDLE" > "$APP_ENTITLEMENTS" 2>/dev/null || true
if [[ "$(plutil -extract "com\.apple\.security\.app-sandbox" raw "$APP_ENTITLEMENTS" 2>/dev/null || true)" != "true" ]]; then
  echo "Archived Mac app is not sandboxed." >&2
  exit 1
fi
SIGN_INFO="$(codesign -dvv "$APP_BUNDLE" 2>&1 || true)"
IDENTITY="$(printf '%s\n' "$SIGN_INFO" | awk -F= '/^Authority=/ {print $2; exit}')"
if [[ -z "$IDENTITY" ]]; then
  echo "Could not read the signing identity of $APP_BUNDLE" >&2
  exit 1
fi
HELPER_ENTITLEMENTS="$DERIVED/albumen-mcp-inherit.entitlements"
cat >"$HELPER_ENTITLEMENTS" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.security.app-sandbox</key>
	<true/>
	<key>com.apple.security.inherit</key>
	<true/>
</dict>
</plist>
PLIST
codesign --force --timestamp --options runtime --entitlements "$HELPER_ENTITLEMENTS" --sign "$IDENTITY" "$MACOS_DIR/albumen-mcp"
codesign --force --timestamp --options runtime --entitlements "$ENTITLEMENTS" --sign "$IDENTITY" "$APP_BUNDLE"
codesign --verify --strict "$MACOS_DIR/albumen-mcp"
codesign --verify --deep --strict "$APP_BUNDLE"

if [[ ! -f "$APP_BUNDLE/Contents/Resources/Assets.car" ]]; then
  echo "Archived Mac app is missing compiled Assets.car (asset catalog)." >&2
  exit 1
fi
if [[ ! -f "$APP_BUNDLE/Contents/Resources/PrivacyInfo.xcprivacy" ]]; then
  echo "Archived app is missing PrivacyInfo.xcprivacy" >&2
  exit 1
fi
ARCHIVED_ENC="$(plutil -extract ITSAppUsesNonExemptEncryption raw "$APP_BUNDLE/Contents/Info.plist" 2>/dev/null || true)"
ARCHIVED_ID="$(plutil -extract CFBundleIdentifier raw "$APP_BUNDLE/Contents/Info.plist" 2>/dev/null || true)"
ARCHIVED_VER="$(plutil -extract CFBundleShortVersionString raw "$APP_BUNDLE/Contents/Info.plist" 2>/dev/null || true)"
ARCHIVED_BLD="$(plutil -extract CFBundleVersion raw "$APP_BUNDLE/Contents/Info.plist" 2>/dev/null || true)"
APP_ARCHS="$(lipo -archs "$MACOS_DIR/AlbumenMac")"
if [[ "$APP_ARCHS" != "$HELPER_ARCHS" ]]; then
  echo "App architectures ($APP_ARCHS) differ from the bundled albumen-mcp ($HELPER_ARCHS)." >&2
  exit 1
fi
if [[ "$ARCHIVED_ENC" != "false" || "$ARCHIVED_ID" != "$BUNDLE_ID" ]]; then
  echo "Archived Info.plist check failed (bundle=$ARCHIVED_ID, ITSAppUsesNonExemptEncryption=$ARCHIVED_ENC)." >&2
  exit 1
fi
echo "Archive verified:"
echo "  bundle:  $APP_BUNDLE"
echo "  id:      $ARCHIVED_ID"
echo "  version: ${ARCHIVED_VER} (${ARCHIVED_BLD})"
echo "  helper:  $MACOS_DIR/albumen-mcp ($HELPER_ARCHS)"
echo "  signed:  $IDENTITY"
echo "  sandbox: $(plutil -extract "com\.apple\.security\.app-sandbox" raw "$APP_ENTITLEMENTS")"
codesign -d --entitlements :- "$APP_BUNDLE" 2>/dev/null | plutil -p - || true

# 7. Optional export or TestFlight upload (requires paid Apple Developer Program team)
EXPORT_MODE=""
if [[ "${ALBUMEN_UPLOAD:-0}" == "1" ]]; then
  EXPORT_MODE="upload"
elif [[ "${ALBUMEN_EXPORT_PKG:-0}" == "1" ]]; then
  EXPORT_MODE="export"
fi

if [[ -n "$EXPORT_MODE" ]]; then
  EXPORT_PLIST="$DERIVED/ExportOptions-MacTestFlight.plist"
  cat >"$EXPORT_PLIST" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>method</key>
	<string>app-store-connect</string>
	<key>destination</key>
	<string>${EXPORT_MODE}</string>
	<key>signingStyle</key>
	<string>automatic</string>
	<key>teamID</key>
	<string>${DEVELOPMENT_TEAM}</string>
	<key>manageAppVersionAndBuildNumber</key>
	<false/>
	<key>uploadSymbols</key>
	<true/>
</dict>
</plist>
PLIST
  rm -rf "$EXPORT_DIR"
  mkdir -p "$EXPORT_DIR"
  echo "Running xcodebuild -exportArchive (destination=${EXPORT_MODE})…"
  xcodebuild -exportArchive \
    -archivePath "$ARCHIVE_PATH" \
    -exportPath "$EXPORT_DIR" \
    -exportOptionsPlist "$EXPORT_PLIST" \
    -allowProvisioningUpdates \
    ${AUTH_ARGS[@]+"${AUTH_ARGS[@]}"}
  echo "Export/upload complete: $EXPORT_DIR"
fi
