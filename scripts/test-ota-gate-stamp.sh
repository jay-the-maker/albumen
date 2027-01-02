#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# OTA publishing accepts only the requirements-gate pass for its own commit,
# then uploads iPhone and Mac builds to TestFlight with one shared build number.
# Every build, upload and platform check is stubbed; this runs on Linux and macOS.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
fail() { echo "FAIL $1"; exit 1; }
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP" 2>/dev/null || true' EXIT
mkdir -p "$TMP/repo/scripts" "$TMP/runs/apple-build/gate-stamps" "$TMP/bin" "$TMP/home"
cp "$ROOT/scripts/ota-publish.sh" "$ROOT/scripts/mac-lock.sh" "$ROOT/scripts/dev-build-number.sh" "$TMP/repo/scripts/"
mv "$TMP/repo/scripts/dev-build-number.sh" "$TMP/repo/scripts/dev-build-number.real.sh"
cat > "$TMP/repo/scripts/dev-build-number.sh" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
printf 'prefix=%s team=%s\n' "${ALBUMEN_BUNDLE_PREFIX:-}" "${DEVELOPMENT_TEAM:-}" >> "$TEST_LOG/build-number-env"
exec bash "$(dirname "$0")/dev-build-number.real.sh" "$@"
STUB
for platform in ios macos; do
  cat > "$TMP/repo/scripts/archive-$platform-testflight.sh" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
platform="$(basename "$0")"
platform="${platform#archive-}"
platform="${platform%-testflight.sh}"
printf '%s %s %s %s %s %s\n' "$platform" "${ALBUMEN_UPLOAD:-}" "${CURRENT_PROJECT_VERSION:-}" "${ALBUMEN_BUILD_NUMBER:-}" "${ALBUMEN_SKIP_GATE:-}" "${DEVELOPMENT_TEAM:-}" >> "$TEST_LOG/uploads"
printf '%s prefix=%s mac=%s team=%s\n' "$platform" "${ALBUMEN_BUNDLE_PREFIX:-}" "${ALBUMEN_MAC_BUNDLE_ID:-}" "${DEVELOPMENT_TEAM:-}" >> "$TEST_LOG/child-env"
[[ "${MOCK_FAIL_UPLOAD:-}" != "$platform" ]] || exit 1
if [[ "${MOCK_DIRTY_AFTER:-}" == "$platform" ]]; then
  echo changed >> "$TEST_LOG/repo/scripts/mac-lock.sh"
fi
STUB
done
chmod +x "$TMP/repo/scripts/dev-build-number.sh" "$TMP/repo/scripts/dev-build-number.real.sh"
cat > "$TMP/bin/uname" <<'STUB'
#!/usr/bin/env bash
if [[ "${1:-}" == "-s" && -n "${MOCK_PLATFORM:-}" ]]; then echo "$MOCK_PLATFORM"
elif [[ "${1:-}" == "-s" ]]; then echo Darwin
else /usr/bin/uname "$@"; fi
STUB
cat > "$TMP/bin/date" <<'STUB'
#!/usr/bin/env bash
if [[ "${1:-}" == '+%Y%m%d%H%M' ]]; then echo 202701011800; else /bin/date "$@"; fi
STUB
for tool in tailscale curl xcodebuild; do
  cat > "$TMP/bin/$tool" <<STUB
#!/usr/bin/env bash
echo "$tool" >> "$TMP/unexpected"
exit 97
STUB
done
chmod +x "$TMP/bin/"*
cd "$TMP/repo"
git init -q
git add .
git -c user.name=Test -c user.email=test@example.invalid -c commit.gpgsign=false commit -qm first
first="$(git rev-parse HEAD)"
git -c user.name=Test -c user.email=test@example.invalid -c commit.gpgsign=false commit -q --allow-empty -m second
second="$(git rev-parse HEAD)"
: > "$TMP/config"

for key in ALBUMEN_GATE_STAMP DEVELOPMENT_TEAM ALBUMEN_MAC_LOCK_HELD ALBUMEN_BUILD_NUMBER \
  CURRENT_PROJECT_VERSION ALBUMEN_DEV_BUILD_NUMBER ALBUMEN_DERIVED ALBUMEN_ARCHIVE_PATH \
  ALBUMEN_BUNDLE_PREFIX ALBUMEN_MAC_BUNDLE_ID MARKETING_VERSION CONFIGURATION \
  APP_STORE_CONNECT_API_KEY_PATH APP_STORE_CONNECT_API_KEY_ID APP_STORE_CONNECT_API_ISSUER_ID \
  MOCK_PLATFORM MOCK_FAIL_UPLOAD MOCK_DIRTY_AFTER MOCK_STORE_FAIL; do unset "$key"; done

ARGS=()
run_mode() {
  local mode="$1"; shift
  rm -f "$TMP/uploads" "$TMP/child-env" "$TMP/build-number-env"
  local team=()
  if [[ "$mode" == "upload" ]]; then team=(DEVELOPMENT_TEAM=TESTTEAM01); fi
  set +e
  output="$(env PATH="$TMP/bin:$PATH" HOME="$TMP/home" TEST_LOG="$TMP" \
    ALBUMEN_RUNS="$TMP/runs" ALBUMEN_MAC_LOCK="$TMP/lock" ALBUMEN_MAC_LOCK_TIMEOUT=5 \
    ALBUMEN_DEV_CONFIG="$TMP/config" ${team[@]+"${team[@]}"} "$@" \
    bash "$TMP/repo/scripts/ota-publish.sh" ${ARGS[@]+"${ARGS[@]}"} 2>&1)"
  code=$?
  set -e
}
run() { run_mode stamp "$@"; }
refused() {
  [[ $code -ne 0 && "$output" == *"has not passed"* && ! -e "$TMP/uploads" ]] || fail "$1: $output"
}
accepted() {
  [[ $code -ne 0 && "$output" == *"DEVELOPMENT_TEAM is not set"* && ! -e "$TMP/uploads" ]] || fail "$1: $output"
}

printf '%s\n' "$second" > "$TMP/runs/apple-build/requirements-gate.stamp"
run
refused "an old shared stamp was accepted"
run MOCK_PLATFORM=Linux
refused "Linux reported its platform before checking the missing stamp"

printf '%s\n' "$first" > "$TMP/runs/apple-build/gate-stamps/$first"
run
refused "another commit's stamp was accepted"

printf '%s\n' "$first" > "$TMP/runs/apple-build/gate-stamps/$second"
run
refused "a stamp naming another commit was accepted"

printf '%s\n' "$second" > "$TMP/runs/apple-build/gate-stamps/$second"
run
accepted "the current commit's stamp was not read"
run MOCK_PLATFORM=Linux
[[ $code -ne 0 && "$output" == *"needs macOS and Xcode"* && ! -e "$TMP/uploads" ]] || fail "valid stamp on Linux: $output"

rm "$TMP/runs/apple-build/gate-stamps/$second"
printf '%s\n' "$second" > "$TMP/override"
run ALBUMEN_GATE_STAMP="$TMP/override"
accepted "ALBUMEN_GATE_STAMP was not read"

printf '%s\n' "$second" > "$TMP/runs/apple-build/gate-stamps/$second"
printf '%s\n' "$first" > "$TMP/override"
run ALBUMEN_GATE_STAMP="$TMP/override"
refused "ALBUMEN_GATE_STAMP did not take precedence"

echo '# uncommitted' >> "$TMP/repo/scripts/ota-publish.sh"
run_mode upload
refused "uncommitted changes were published"
git -C "$TMP/repo" checkout -q -- scripts/ota-publish.sh

for retired in --serve-only --export-only --status; do
  ARGS=("$retired")
  run_mode upload
  [[ $code -eq 2 && ! -e "$TMP/uploads" ]] || fail "retired option $retired was accepted: $output"
done
ARGS=()
echo "PASS ota-publish reads the per-commit gate stamp and its override"

expect_uploads() {
  local want="ios 1 $1 $1 1 TESTTEAM01
macos 1 $1 $1 1 TESTTEAM01"
  [[ $code -eq 0 && "$(cat "$TMP/uploads" 2>/dev/null)" == "$want" ]] || fail "unexpected uploads: $output $(cat "$TMP/uploads" 2>/dev/null)"
}

run_mode upload CURRENT_PROJECT_VERSION=1 ALBUMEN_UPLOAD=0
expect_uploads 202701011800
run_mode upload
expect_uploads 202701011801

printf '202701020000\n' > "$TMP/runs/testflight-last-build"
run_mode upload MOCK_FAIL_UPLOAD=ios
[[ $code -ne 0 && "$(wc -l < "$TMP/uploads" | tr -d ' ')" == "1" ]] || fail "failed iPhone upload did not stop publishing: $output"
grep -q '^ios 1 202701020001 ' "$TMP/uploads" || fail "previous upload was not exceeded"

run_mode upload MOCK_DIRTY_AFTER=ios
[[ $code -ne 0 && "$output" == *"has not passed"* && "$(wc -l < "$TMP/uploads" | tr -d ' ')" == "1" ]] || fail "changed checkout was uploaded for Mac: $output"
git -C "$TMP/repo" checkout -q -- scripts/mac-lock.sh

: > "$TMP/key.p8"
cat > "$TMP/bin/ruby" <<'STUB'
#!/usr/bin/env bash
cat >/dev/null
[[ "${MOCK_STORE_FAIL:-0}" != "1" ]] || exit 1
echo 202701030000
STUB
chmod +x "$TMP/bin/ruby"
run_mode upload APP_STORE_CONNECT_API_KEY_PATH="$TMP/key.p8" APP_STORE_CONNECT_API_KEY_ID=test APP_STORE_CONNECT_API_ISSUER_ID=test
expect_uploads 202701030001
run_mode upload MOCK_STORE_FAIL=1 APP_STORE_CONNECT_API_KEY_PATH="$TMP/key.p8" APP_STORE_CONNECT_API_KEY_ID=test APP_STORE_CONNECT_API_ISSUER_ID=test
[[ $code -ne 0 && ! -e "$TMP/uploads" ]] || fail "published without knowing the latest App Store Connect build: $output"

[[ ! -e "$TMP/unexpected" ]] || fail "unexpected publishing command: $(cat "$TMP/unexpected")"
echo "PASS ota-publish uploads both platforms to TestFlight with one increasing build number"

cat > "$TMP/config" <<'EOF'
DEVELOPMENT_TEAM=CONFIGTEAM
ALBUMEN_BUNDLE_PREFIX=org.example.photos
ALBUMEN_MAC_BUNDLE_ID=org.example.photos.mac
MARKETING_VERSION=0.2.0
CONFIGURATION=Release
EOF
run_mode config
want_child="ios prefix=org.example.photos mac=org.example.photos.mac team=CONFIGTEAM
macos prefix=org.example.photos mac=org.example.photos.mac team=CONFIGTEAM"
[[ $code -eq 0 && "$(cat "$TMP/child-env" 2>/dev/null)" == "$want_child" ]] || fail "config values did not reach the archive scripts: $output $(cat "$TMP/child-env" 2>/dev/null)"
[[ "$(cat "$TMP/build-number-env" 2>/dev/null)" == "prefix=org.example.photos team=CONFIGTEAM" ]] || fail "config values did not reach the build-number helper: $output $(cat "$TMP/build-number-env" 2>/dev/null)"
: > "$TMP/config"
echo "PASS ota-publish exports config bundle and team settings to the child scripts"
