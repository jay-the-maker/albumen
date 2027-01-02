#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Publish the current iPhone build for ad hoc over-the-air install on this user's tailnet.
#
#   scripts/ota-publish.sh              export the ad hoc .ipa, write the manifest, serve it over HTTPS
#   scripts/ota-publish.sh --export-only export the ad hoc .ipa and write the manifest, without serving
#   scripts/ota-publish.sh --serve-only re-serve an already published build
#   scripts/ota-publish.sh --status     show what is published and whether it is served
#
# Output goes to ${ALBUMEN_RUNS:-$HOME/albumen/runs}/ota, overwritten in place so only the latest
# build is kept, and capped at ALBUMEN_OTA_CAP_MB (default 500).
# The tailnet host name is read from the local Tailscale client at run time, never committed (R9).
# Serving uses "tailscale serve" without sudo. If that needs sudo or a Tailscale admin change,
# the script stops and says so.
#
# Optional local settings (environment or ALBUMEN_DEV_CONFIG, default $HOME/albumen/dev-install.conf; never committed):
#   DEVELOPMENT_TEAM, APP_STORE_CONNECT_API_KEY_PATH, APP_STORE_CONNECT_API_KEY_ID,
#   APP_STORE_CONNECT_API_ISSUER_ID
# The App Store Connect API key lets xcodebuild create and use the ad hoc profile unattended.
# Without it, the script uses the account signed in to Xcode.

# The requirements gate must have passed for this commit before publishing.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
# shellcheck source=scripts/mac-lock.sh
source "$ROOT/scripts/mac-lock.sh"
CACHE="${ALBUMEN_DEV_CACHE:-$RUNS/dev-cache}"
OTA="$RUNS/ota"
CAP_MB="${ALBUMEN_OTA_CAP_MB:-500}"
PREFIX="${ALBUMEN_BUNDLE_PREFIX:-photos.albumen.browse}"
BUNDLE_ID="$PREFIX.ios"
GATE_STAMP="${ALBUMEN_GATE_STAMP:-$RUNS/apple-build/gate-stamps/$(git -C "$ROOT" rev-parse HEAD)}"
CONFIG_FILE="${ALBUMEN_DEV_CONFIG:-$HOME/albumen/dev-install.conf}"
if [[ -f "$CONFIG_FILE" ]]; then
  # shellcheck disable=SC1090
  source "$CONFIG_FILE"
fi

die() { printf 'OTA PUBLISH FAILED: %s\n' "$*" >&2; exit 1; }

tailscale_bin() {
  if command -v tailscale >/dev/null 2>&1; then command -v tailscale
  elif [[ -x /Applications/Tailscale.app/Contents/MacOS/Tailscale ]]; then echo /Applications/Tailscale.app/Contents/MacOS/Tailscale
  else return 1
  fi
}

tailnet_host() {
  local ts; ts="$(tailscale_bin)" || return 1
  "$ts" status --json 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin)["Self"]["DNSName"].rstrip("."))'
}

serve_ota() {
  local ts; ts="$(tailscale_bin)" || die "Tailscale is not installed on this Mac."
  local host; host="$(tailnet_host)" || die "Could not read this Mac's tailnet name."
  [[ -n "$host" ]] || die "Could not read this Mac's tailnet name."
  local out rc=0
  # --yes avoids an interactive prompt. Serve stays on the tailnet; it is not Funnel.
  out="$("$ts" serve --bg --yes --https=443 --set-path /albumen-ota "$OTA" 2>&1)" || rc=$?
  if [[ $rc -ne 0 ]]; then
    echo "$out" >&2
    if echo "$out" | grep -qiE 'sudo|root|permission|denied|admin|https|cert'; then
      die "tailscale serve could not publish without sudo or a Tailscale admin change. Nothing was changed."
    fi
    die "tailscale serve failed."
  fi
  echo "$out"
  local url="https://$host/albumen-ota/manifest.plist"
  echo "Manifest: $url"
  echo "Install link: itms-services://?action=download-manifest&url=$url"
  local code
  code="$(curl -sS -m 20 -o /dev/null -w '%{http_code} %{ssl_verify_result}' "$url" || true)"
  echo "HTTPS check of manifest: $code (status, ssl_verify_result; 0 means the certificate verified)"
  code="$(curl -sS -m 60 -o /dev/null -w '%{http_code} %{ssl_verify_result}' "https://$host/albumen-ota/AlbumenIOS.ipa" || true)"
  echo "HTTPS check of ipa: $code"
}

status() {
  ls -la "$OTA" 2>/dev/null || echo "Nothing published in $OTA"
  local ts; ts="$(tailscale_bin)" && "$ts" serve status 2>&1 || true
}

MODE="${1:-publish}"
case "$MODE" in
  --status) status; exit 0 ;;
  --serve-only) serve_ota; exit 0 ;;
  publish|--export-only) ;;
  *) echo "usage: $0 [--export-only|--serve-only|--status]" >&2; exit 2 ;;
esac

[[ "$(uname -s)" == "Darwin" ]] || die "ota-publish.sh needs macOS and Xcode."
albumen_mac_lock "ota-publish" || exit $?

cd "$ROOT"
HEAD_SHA="$(git rev-parse HEAD)"
if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then HEAD_SHA="$HEAD_SHA+dirty"; fi
if [[ ! -f "$GATE_STAMP" ]] || [[ "$(tr -d '[:space:]' < "$GATE_STAMP")" != "$HEAD_SHA" ]]; then
  die "scripts/requirements-gate.sh has not passed for $HEAD_SHA."
fi
[[ -n "${DEVELOPMENT_TEAM:-}" ]] || die "DEVELOPMENT_TEAM is not set (environment or $CONFIG_FILE)."

AUTH_ARGS=()
if [[ -n "${APP_STORE_CONNECT_API_KEY_PATH:-}${APP_STORE_CONNECT_API_KEY_ID:-}${APP_STORE_CONNECT_API_ISSUER_ID:-}" ]]; then
  if [[ -z "${APP_STORE_CONNECT_API_KEY_PATH:-}" || -z "${APP_STORE_CONNECT_API_KEY_ID:-}" || -z "${APP_STORE_CONNECT_API_ISSUER_ID:-}" ]]; then
    die "Set all three of APP_STORE_CONNECT_API_KEY_PATH, APP_STORE_CONNECT_API_KEY_ID, and APP_STORE_CONNECT_API_ISSUER_ID (environment or $CONFIG_FILE)."
  fi
  case "$APP_STORE_CONNECT_API_KEY_PATH" in
    '~/'*) APP_STORE_CONNECT_API_KEY_PATH="$HOME/${APP_STORE_CONNECT_API_KEY_PATH:2}" ;;
  esac
  [[ -f "$APP_STORE_CONNECT_API_KEY_PATH" && -r "$APP_STORE_CONNECT_API_KEY_PATH" ]] || die "The App Store Connect API key file is missing or not readable."
  AUTH_ARGS=(
    -authenticationKeyPath "$APP_STORE_CONNECT_API_KEY_PATH"
    -authenticationKeyID "$APP_STORE_CONNECT_API_KEY_ID"
    -authenticationKeyIssuerID "$APP_STORE_CONNECT_API_ISSUER_ID"
  )
fi

WORKTREE="$CACHE/worktree"
DERIVED="$CACHE/DerivedData"
bash "$ROOT/scripts/dev-workspace.sh" prepare "$HEAD_SHA"
ARCHIVE="$CACHE/ota/AlbumenIOS.xcarchive"
EXPORT="$CACHE/ota/export"
mkdir -p "$CACHE/ota"
rm -rf "$ARCHIVE" "$EXPORT"

if [[ -z "${ALBUMEN_BUILD_NUMBER:-}" ]]; then
  # Pass the settings this script already sourced, so the helper sees expanded paths.
  export APP_STORE_CONNECT_API_KEY_PATH APP_STORE_CONNECT_API_KEY_ID APP_STORE_CONNECT_API_ISSUER_ID
  ALBUMEN_BUILD_NUMBER="$(bash "$ROOT/scripts/dev-build-number.sh")" || die "could not choose a build number"
fi
echo "Build number for this ad hoc build: $ALBUMEN_BUILD_NUMBER"
echo "Archiving AlbumenIOS for ad hoc distribution…"
xcodebuild archive \
  -project "$WORKTREE/mobile/macos/Albumen.xcodeproj" \
  -scheme AlbumenIOS \
  -configuration Release \
  -destination "generic/platform=iOS" \
  -archivePath "$ARCHIVE" \
  -derivedDataPath "$DERIVED" \
  -allowProvisioningUpdates \
  ${AUTH_ARGS[@]+"${AUTH_ARGS[@]}"} \
  DEVELOPMENT_TEAM="$DEVELOPMENT_TEAM" \
  CODE_SIGN_STYLE=Automatic \
  PRODUCT_BUNDLE_IDENTIFIER="$BUNDLE_ID" \
  CURRENT_PROJECT_VERSION="$ALBUMEN_BUILD_NUMBER" \
  >"$CACHE/ota/archive.log" 2>&1 || { tail -30 "$CACHE/ota/archive.log"; die "archive failed"; }

PLIST="$CACHE/ota/ExportOptions-adhoc.plist"
cat >"$PLIST" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>method</key>
	<string>release-testing</string>
	<key>destination</key>
	<string>export</string>
	<key>signingStyle</key>
	<string>automatic</string>
	<key>teamID</key>
	<string>$DEVELOPMENT_TEAM</string>
	<key>stripSwiftSymbols</key>
	<true/>
</dict>
</plist>
PL

echo "Exporting the ad hoc .ipa…"
if ! xcodebuild -exportArchive -archivePath "$ARCHIVE" -exportPath "$EXPORT" -exportOptionsPlist "$PLIST" -allowProvisioningUpdates ${AUTH_ARGS[@]+"${AUTH_ARGS[@]}"} >"$CACHE/ota/export.log" 2>&1; then
  # Older Xcode versions call the ad hoc method "ad-hoc".
  sed -i '' 's/release-testing/ad-hoc/' "$PLIST"
  if ! xcodebuild -exportArchive -archivePath "$ARCHIVE" -exportPath "$EXPORT" -exportOptionsPlist "$PLIST" -allowProvisioningUpdates ${AUTH_ARGS[@]+"${AUTH_ARGS[@]}"} >>"$CACHE/ota/export.log" 2>&1; then
    tail -30 "$CACHE/ota/export.log"
    die "ad hoc export failed (log $CACHE/ota/export.log)"
  fi
fi

IPA="$(find "$EXPORT" -maxdepth 1 -name '*.ipa' | head -1)"
[[ -n "$IPA" ]] || die "no .ipa was exported"

mkdir -p "$OTA"
# Overwrite in place: only the latest build is kept.
rm -f "$OTA"/*.ipa "$OTA"/manifest.plist
cp "$IPA" "$OTA/AlbumenIOS.ipa"

SIZE_MB=$(( $(du -sk "$OTA" | awk '{print $1}') / 1024 ))
if (( SIZE_MB > CAP_MB )); then
  die "published OTA files are ${SIZE_MB} MB, over the ${CAP_MB} MB cap."
fi

APP="$ARCHIVE/Products/Applications/AlbumenIOS.app"
VERSION="$(/usr/libexec/PlistBuddy -c 'Print CFBundleVersion' "$APP/Info.plist")"
SHORT="$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$APP/Info.plist")"
HOST="$(tailnet_host)" || die "Could not read this Mac's tailnet name."
cat >"$OTA/manifest.plist" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>items</key>
	<array>
		<dict>
			<key>assets</key>
			<array>
				<dict>
					<key>kind</key>
					<string>software-package</string>
					<key>url</key>
					<string>https://$HOST/albumen-ota/AlbumenIOS.ipa</string>
				</dict>
			</array>
			<key>metadata</key>
			<dict>
				<key>bundle-identifier</key>
				<string>$BUNDLE_ID</string>
				<key>bundle-version</key>
				<string>$VERSION</string>
				<key>kind</key>
				<string>software</string>
				<key>title</key>
				<string>Albumen</string>
			</dict>
		</dict>
	</array>
</dict>
</plist>
PL
printf '%s %s (%s) %s\n' "$HEAD_SHA" "$SHORT" "$VERSION" "$(date '+%Y-%m-%dT%H:%M:%S%z')" > "$OTA/published.txt"
echo "Published $SHORT ($VERSION) for $HEAD_SHA, ${SIZE_MB} MB."

# Report which devices the embedded ad hoc profile allows, by count only.
PROF="$EXPORT/DistributionSummary.plist"
if [[ -f "$PROF" ]]; then
  echo "Distribution summary written: $PROF"
fi
if [[ "$MODE" == "--export-only" ]]; then
  echo "Exported without serving. Run scripts/ota-publish.sh --serve-only to serve this build."
else
  serve_ota
fi
