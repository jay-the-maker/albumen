#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Remove the UI test helper app "AlbumenUITests-Runner" (photos.albumen.uitests.xctrunner)
# from connected physical iPhones after tests or a dev install, so it does not stay on the phone.
# Only that helper is removed. The Albumen app and its data are never touched.
# Finds devices by listing them; no device id is stored in the repo.
#
#   scripts/uninstall-uitest-runner.sh            remove the helper if it is installed
#   scripts/uninstall-uitest-runner.sh --check    only report whether it is installed
set -uo pipefail

RUNNER_ID="${ALBUMEN_UITEST_RUNNER_ID:-photos.albumen.uitests.xctrunner}"
CHECK_ONLY=0
[[ "${1:-}" == "--check" ]] && CHECK_ONLY=1

if [[ "$(uname -s)" != "Darwin" ]] || ! command -v xcrun >/dev/null 2>&1; then
  exit 0
fi
command -v python3 >/dev/null 2>&1 || exit 0

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

if ! xcrun devicectl list devices --json-output "$TMP/devices.json" >/dev/null 2>&1; then
  echo "Could not list devices; skipped removing the UI test helper."
  exit 0
fi

DEVICES="$(python3 - "$TMP/devices.json" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
for d in doc.get("result", {}).get("devices", []):
    hw = d.get("hardwareProperties") or {}
    conn = d.get("connectionProperties") or {}
    if hw.get("platform") != "iOS" or hw.get("reality") != "physical":
        continue
    if conn.get("pairingState") not in (None, "paired"):
        continue
    if conn.get("tunnelState") == "unavailable":
        continue
    ident = d.get("identifier")
    if ident:
        print(ident)
PY
)"

RC=0
if [[ -z "$DEVICES" ]]; then
  echo "No connected iPhone; no UI test helper to remove."
  exit 0
fi

for dev in $DEVICES; do
  if ! xcrun devicectl device info apps --device "$dev" --bundle-id "$RUNNER_ID" --json-output "$TMP/apps.json" >/dev/null 2>&1; then
    echo "Could not read the app list of a connected iPhone; skipped removing the UI test helper there."
    continue
  fi
  PRESENT="$(python3 - "$TMP/apps.json" "$RUNNER_ID" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
apps = doc.get("result", {}).get("apps", [])
print("yes" if any(a.get("bundleIdentifier") == sys.argv[2] for a in apps) else "no")
PY
)"
  if [[ "$PRESENT" != "yes" ]]; then
    echo "UI test helper $RUNNER_ID is not on the connected iPhone."
    continue
  fi
  if [[ "$CHECK_ONLY" == "1" ]]; then
    echo "UI test helper $RUNNER_ID is installed on the connected iPhone."
    continue
  fi
  if xcrun devicectl device uninstall app --device "$dev" "$RUNNER_ID" >/dev/null 2>&1; then
    echo "Removed the UI test helper $RUNNER_ID from the connected iPhone."
  else
    echo "Could not remove the UI test helper $RUNNER_ID from the connected iPhone." >&2
    RC=1
  fi
done
exit $RC
