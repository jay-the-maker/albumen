#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Publish the current commit to internal TestFlight, for iPhone and Mac.
#
#   scripts/ota-publish.sh
#
# Day-to-day installs use scripts/dev-install.sh (devicectl for the iPhone).
# Both uploads use one build number, above every recorded previous build.
# The requirements gate must have passed for exactly this commit.
#
# Optional local settings (environment or ALBUMEN_DEV_CONFIG, default $HOME/albumen/dev-install.conf; never committed):
#   DEVELOPMENT_TEAM, ALBUMEN_BUNDLE_PREFIX, ALBUMEN_MAC_BUNDLE_ID,
#   APP_STORE_CONNECT_API_KEY_PATH, APP_STORE_CONNECT_API_KEY_ID,
#   APP_STORE_CONNECT_API_ISSUER_ID
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
CONFIG_FILE="${ALBUMEN_DEV_CONFIG:-$HOME/albumen/dev-install.conf}"

die() { printf 'OTA PUBLISH FAILED: %s\n' "$*" >&2; exit 1; }

if [[ $# -gt 0 ]]; then
  case "$1" in
    -h|--help)
      sed -n '3,14p' "$0" | sed 's/^# \{0,1\}//'
      exit 0 ;;
    *) echo "usage: $0" >&2; exit 2 ;;
  esac
fi

cd "$ROOT"
GATED_SHA=""
check_gate() {
  local head sha stamp
  head="$(git -C "$ROOT" rev-parse HEAD)"
  sha="$head"
  if [[ -n "$(git -C "$ROOT" status --porcelain --untracked-files=no)" ]]; then
    sha="$sha+dirty"
  fi
  stamp="${ALBUMEN_GATE_STAMP:-$RUNS/apple-build/gate-stamps/$head}"
  if [[ ! -f "$stamp" ]] || [[ "$(tr -d '[:space:]' < "$stamp")" != "$sha" ]]; then
    die "scripts/requirements-gate.sh has not passed for $sha."
  fi
  if [[ -n "$GATED_SHA" && "$GATED_SHA" != "$sha" ]]; then
    die "the checkout changed during publishing; expected $GATED_SHA, found $sha."
  fi
  GATED_SHA="$sha"
}

# Check the exact commit first, on every platform.
check_gate

[[ "$(uname -s)" == "Darwin" ]] || die "ota-publish.sh needs macOS and Xcode."

if [[ -f "$CONFIG_FILE" ]]; then
  # shellcheck disable=SC1090
  source "$CONFIG_FILE"
fi
[[ -n "${DEVELOPMENT_TEAM:-}" ]] || die "DEVELOPMENT_TEAM is not set (environment or $CONFIG_FILE)."

AUTH_COUNT=0
for key in APP_STORE_CONNECT_API_KEY_PATH APP_STORE_CONNECT_API_KEY_ID APP_STORE_CONNECT_API_ISSUER_ID; do
  [[ -z "${!key:-}" ]] || AUTH_COUNT=$((AUTH_COUNT + 1))
done
if [[ "$AUTH_COUNT" -ne 0 && "$AUTH_COUNT" -ne 3 ]]; then
  die "Set all three of APP_STORE_CONNECT_API_KEY_PATH, APP_STORE_CONNECT_API_KEY_ID, and APP_STORE_CONNECT_API_ISSUER_ID (environment or $CONFIG_FILE)."
fi
case "${APP_STORE_CONNECT_API_KEY_PATH:-}" in
  '~/'*) APP_STORE_CONNECT_API_KEY_PATH="$HOME/${APP_STORE_CONNECT_API_KEY_PATH:2}" ;;
esac
if [[ "$AUTH_COUNT" -eq 3 ]]; then
  [[ -f "$APP_STORE_CONNECT_API_KEY_PATH" && -r "$APP_STORE_CONNECT_API_KEY_PATH" ]] || die "The App Store Connect API key file is missing or not readable."
fi

# Child scripts read these from the environment. Values loaded from the local
# config stay in this shell unless they are exported.
for key in DEVELOPMENT_TEAM ALBUMEN_BUNDLE_PREFIX ALBUMEN_MAC_BUNDLE_ID \
  MARKETING_VERSION CONFIGURATION ALBUMEN_DEV_BUILD_NUMBER \
  APP_STORE_CONNECT_API_KEY_PATH APP_STORE_CONNECT_API_KEY_ID APP_STORE_CONNECT_API_ISSUER_ID; do
  [[ -n "${!key:-}" ]] && export "$key"
done

# shellcheck source=scripts/mac-lock.sh
source "$ROOT/scripts/mac-lock.sh"
albumen_mac_lock "ota-publish" || exit $?
check_gate

BUILD="$(ALBUMEN_REQUIRE_STORE_QUERY=1 bash "$ROOT/scripts/dev-build-number.sh")" || die "could not choose a build number above the latest upload."
[[ "$BUILD" =~ ^[0-9]+$ ]] || die "could not choose a build number."

# Remember the number before uploading, including when an upload is interrupted.
RECORD="$RUNS/testflight-last-build"
mkdir -p "$RUNS"
printf '%s\n' "$BUILD" > "$RECORD.tmp.$$"
mv "$RECORD.tmp.$$" "$RECORD"
echo "TestFlight build for $GATED_SHA: $BUILD"

DERIVED_BASE="${ALBUMEN_DERIVED:-}"

upload() {
  local platform="$1" script="$2"
  check_gate
  if [[ -n "$DERIVED_BASE" ]]; then
    ALBUMEN_DERIVED="$DERIVED_BASE/$platform" \
      ALBUMEN_ARCHIVE_PATH="$DERIVED_BASE/$platform/Albumen$3.xcarchive" \
      ALBUMEN_UPLOAD=1 ALBUMEN_SKIP_GATE=1 ALBUMEN_EXPORT_IPA=0 ALBUMEN_EXPORT_PKG=0 \
      CURRENT_PROJECT_VERSION="$BUILD" ALBUMEN_BUILD_NUMBER="$BUILD" \
      bash "$ROOT/scripts/$script" || die "$platform TestFlight upload failed for build $BUILD."
  else
    env -u ALBUMEN_ARCHIVE_PATH \
      ALBUMEN_UPLOAD=1 ALBUMEN_SKIP_GATE=1 ALBUMEN_EXPORT_IPA=0 ALBUMEN_EXPORT_PKG=0 \
      CURRENT_PROJECT_VERSION="$BUILD" ALBUMEN_BUILD_NUMBER="$BUILD" \
      bash "$ROOT/scripts/$script" || die "$platform TestFlight upload failed for build $BUILD."
  fi
}

upload ios archive-ios-testflight.sh IOS
upload macos archive-macos-testflight.sh Mac
echo "Uploaded $GATED_SHA to internal TestFlight for iPhone and Mac as build $BUILD."
