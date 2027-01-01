#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Archive the Albumen iOS app for TestFlight / App Store Connect, and optionally
# export an .ipa or upload directly to App Store Connect.
#
# Required:
#   DEVELOPMENT_TEAM=<10-char Apple Team ID>
#
# Optional:
#   ALBUMEN_BUNDLE_PREFIX=photos.albumen.browse   Bundle ID prefix (.ios appended)
#   MARKETING_VERSION=0.1.0                       Override CFBundleShortVersionString
#   CURRENT_PROJECT_VERSION=2                     Override CFBundleVersion (TestFlight build #)
#   ALBUMEN_BUILD_NUMBER=2                        Alias for CURRENT_PROJECT_VERSION
#   CONFIGURATION=Release                         Xcode build configuration
#   ALBUMEN_DERIVED=<path>                        DerivedData & output root (default: build/apple)
#   ALBUMEN_ARCHIVE_PATH=<path>                   Output .xcarchive path
#   ALBUMEN_SKIP_GATE=1                           Skip scripts/requirements-gate.sh (local dev only)
#   ALBUMEN_EXPORT_IPA=1                          Run -exportArchive (method=app-store-connect, export)
#   ALBUMEN_UPLOAD=1                              Run -exportArchive (method=app-store-connect, upload)
#   APP_STORE_CONNECT_API_KEY_PATH=<path.p8>      Optional ASC API key for headless upload
#   APP_STORE_CONNECT_API_KEY_ID=<key id>         Optional ASC API key id
#   APP_STORE_CONNECT_API_ISSUER_ID=<issuer uuid> Optional ASC API issuer id
#
# Examples:
#   DEVELOPMENT_TEAM=ABCDE12345 scripts/archive-ios-testflight.sh
#   DEVELOPMENT_TEAM=ABCDE12345 CURRENT_PROJECT_VERSION=2 ALBUMEN_EXPORT_IPA=1 scripts/archive-ios-testflight.sh
#   DEVELOPMENT_TEAM=ABCDE12345 CURRENT_PROJECT_VERSION=2 ALBUMEN_UPLOAD=1 scripts/archive-ios-testflight.sh
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "scripts/archive-ios-testflight.sh requires macOS and Xcode. This machine is $(uname -s)." >&2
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
albumen_mac_lock "archive-ios-testflight.sh" || exit $?
PROJECT="$ROOT/mobile/macos/Albumen.xcodeproj"
DERIVED="${ALBUMEN_DERIVED:-$ROOT/build/apple}"
ARCHIVE_PATH="${ALBUMEN_ARCHIVE_PATH:-$DERIVED/AlbumenIOS.xcarchive}"
EXPORT_DIR="$DERIVED/TestFlightExport"
PREFIX="${ALBUMEN_BUNDLE_PREFIX:-photos.albumen.browse}"
CONFIG="${CONFIGURATION:-Release}"
BUILD_NUM="${CURRENT_PROJECT_VERSION:-${ALBUMEN_BUILD_NUMBER:-}}"
MKT_VER="${MARKETING_VERSION:-}"

INFO_PLIST="$ROOT/mobile/macos/iOS/Info.plist"
PRIVACY_PLIST="$ROOT/mobile/macos/Shared/PrivacyInfo.xcprivacy"
ICON_PNG="$ROOT/mobile/macos/iOS/Assets.xcassets/AppIcon.appiconset/AppIcon-1024.png"

echo "Albumen iOS TestFlight archive"
echo "  project: $PROJECT"
echo "  derived: $DERIVED"
echo "  archive: $ARCHIVE_PATH"
echo "  bundle:  ${PREFIX}.ios"
echo "  config:  $CONFIG"

# 1. Pre-flight packaging compliance checks
plutil -lint "$INFO_PLIST" >/dev/null
plutil -lint "$PRIVACY_PLIST" >/dev/null
NON_EXEMPT="$(plutil -extract ITSAppUsesNonExemptEncryption raw "$INFO_PLIST" 2>/dev/null || true)"
if [[ "$NON_EXEMPT" != "false" ]]; then
  echo "Info.plist must set ITSAppUsesNonExemptEncryption = false (found: '${NON_EXEMPT:-missing}')." >&2
  exit 1
fi
if [[ ! -f "$ICON_PNG" ]]; then
  python3 "$ROOT/scripts/generate-ios-appicon.py" "$ICON_PNG"
fi
if [[ ! -f "$ICON_PNG" ]]; then
  echo "Missing 1024x1024 App Store icon: $ICON_PNG" >&2
  exit 1
fi
ICON_W="$(sips -g pixelWidth "$ICON_PNG" | awk '/pixelWidth:/{print $2}')"
ICON_H="$(sips -g pixelHeight "$ICON_PNG" | awk '/pixelHeight:/{print $2}')"
ICON_ALPHA="$(sips -g hasAlpha "$ICON_PNG" | awk '/hasAlpha:/{print $2}')"
if [[ "$ICON_W" != "1024" || "$ICON_H" != "1024" || "$ICON_ALPHA" != "no" ]]; then
  echo "AppIcon-1024.png must be 1024x1024 with no alpha channel (got ${ICON_W}x${ICON_H}, hasAlpha=${ICON_ALPHA})." >&2
  exit 1
fi

# 2. Requirements gate (default on)
if [[ "${ALBUMEN_SKIP_GATE:-0}" != "1" ]]; then
  echo "Running scripts/requirements-gate.sh…"
  bash "$ROOT/scripts/requirements-gate.sh"
else
  echo "Skipping scripts/requirements-gate.sh (ALBUMEN_SKIP_GATE=1)."
fi

# 3. Archive generic/platform=iOS
mkdir -p "$DERIVED"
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

echo "Archiving AlbumenIOS (generic/platform=iOS)…"
xcodebuild archive   -project "$PROJECT"   -scheme AlbumenIOS   -configuration "$CONFIG"   -destination "generic/platform=iOS"   -archivePath "$ARCHIVE_PATH"   -derivedDataPath "$DERIVED"   -allowProvisioningUpdates   ${AUTH_ARGS[@]+${AUTH_ARGS[@]+"${AUTH_ARGS[@]}"}}   DEVELOPMENT_TEAM="$DEVELOPMENT_TEAM"   CODE_SIGN_STYLE=Automatic   PRODUCT_BUNDLE_IDENTIFIER="${PREFIX}.ios"   ${VERSION_ARGS[@]+${VERSION_ARGS[@]+"${VERSION_ARGS[@]}"}}

# 4. Verify archive contents
APP_BUNDLE="$ARCHIVE_PATH/Products/Applications/AlbumenIOS.app"
if [[ ! -d "$APP_BUNDLE" ]]; then
  echo "Archive did not produce $APP_BUNDLE" >&2
  exit 1
fi
if [[ ! -f "$APP_BUNDLE/PrivacyInfo.xcprivacy" ]]; then
  echo "Archived app is missing PrivacyInfo.xcprivacy" >&2
  exit 1
fi
if [[ ! -f "$APP_BUNDLE/Assets.car" ]]; then
  echo "Archived app is missing compiled Assets.car (AppIcon)" >&2
  exit 1
fi
ARCHIVED_ICON="$(plutil -extract CFBundleIcons.CFBundlePrimaryIcon.CFBundleIconName raw "$APP_BUNDLE/Info.plist" 2>/dev/null || true)"
ARCHIVED_ENC="$(plutil -extract ITSAppUsesNonExemptEncryption raw "$APP_BUNDLE/Info.plist" 2>/dev/null || true)"
ARCHIVED_VER="$(plutil -extract CFBundleShortVersionString raw "$APP_BUNDLE/Info.plist" 2>/dev/null || true)"
ARCHIVED_BLD="$(plutil -extract CFBundleVersion raw "$APP_BUNDLE/Info.plist" 2>/dev/null || true)"
if [[ "$ARCHIVED_ICON" != "AppIcon" || "$ARCHIVED_ENC" != "false" ]]; then
  echo "Archived Info.plist check failed (CFBundleIconName=$ARCHIVED_ICON, ITSAppUsesNonExemptEncryption=$ARCHIVED_ENC)." >&2
  exit 1
fi
echo "Archive verified:"
echo "  bundle:  $APP_BUNDLE"
echo "  version: ${ARCHIVED_VER} (${ARCHIVED_BLD})"
echo "  icon:    ${ARCHIVED_ICON} (Assets.car present)"
echo "  privacy: PrivacyInfo.xcprivacy present"
echo "  export:  ITSAppUsesNonExemptEncryption=${ARCHIVED_ENC}"

# 5. Optional export or TestFlight upload (requires paid Apple Developer Program team)
EXPORT_MODE=""
if [[ "${ALBUMEN_UPLOAD:-0}" == "1" ]]; then
  EXPORT_MODE="upload"
elif [[ "${ALBUMEN_EXPORT_IPA:-0}" == "1" ]]; then
  EXPORT_MODE="export"
fi

if [[ -n "$EXPORT_MODE" ]]; then
  EXPORT_PLIST="$DERIVED/ExportOptions-TestFlight.plist"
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
	<key>stripSwiftSymbols</key>
	<true/>
	<key>uploadSymbols</key>
	<true/>
</dict>
</plist>
PLIST
  rm -rf "$EXPORT_DIR"
  mkdir -p "$EXPORT_DIR"
  echo "Running xcodebuild -exportArchive (destination=${EXPORT_MODE})…"
  xcodebuild -exportArchive     -archivePath "$ARCHIVE_PATH"     -exportPath "$EXPORT_DIR"     -exportOptionsPlist "$EXPORT_PLIST"     -allowProvisioningUpdates     ${AUTH_ARGS[@]+${AUTH_ARGS[@]+"${AUTH_ARGS[@]}"}}
  echo "Export/upload complete: $EXPORT_DIR"
fi
