#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Prepare a gate simulator after an erase: allow photo access, and restore the
# synthetic library pairing when the app has none. Does not touch photo folders.
set -uo pipefail
SIM="${1:?simulator id}"
PORT="${2:?library port}"
SYNTH="${3:?synthetic library directory}"
BUNDLE=photos.albumen.browse.ios
xcrun simctl privacy "$SIM" grant photos "$BUNDLE" >/dev/null 2>&1 || true
DATA="$(xcrun simctl get_app_container "$SIM" "$BUNDLE" data 2>/dev/null || true)"
if [[ -z "$DATA" ]]; then
  echo "simulator app container is not available"
  exit 0
fi
DIR="$DATA/Library/Application Support/albumen"
PAIR="$DIR/paired-mac.json"
if [[ -f "$PAIR" ]]; then
  exit 0
fi
SRC="$SYNTH/pair.json"
if [[ ! -f "$SRC" ]]; then
  SRC="$HOME/albumen/runs/synth/pair.json"
fi
if [[ ! -f "$SRC" ]]; then
  echo "no saved synthetic pairing"
  exit 0
fi
mkdir -p "$DIR"
python3 - "$SRC" "$PAIR" "$PORT" << 'PY'
import json, sys
src, dest, port = sys.argv[1], sys.argv[2], sys.argv[3]
pair = json.loads(open(src).read())
out = {
    "base_url": f"http://127.0.0.1:{port}",
    "library_name": pair.get("library_name", "lib"),
    "token": pair["token"],
    "device_id": pair["device_id"],
    "host_id": pair.get("host_id", ""),
}
open(dest, "w").write(json.dumps(out))
PY
chmod 600 "$PAIR" || true
echo "restored synthetic pairing for the gate simulator"
