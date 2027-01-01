#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# A real tap opens a day. After forced library refreshes, the day and the viewer stay open
# for a phone-local item and for a Mac-catalog item. Phone-local tiles must be at least 390 px on the shorter side.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
SIM="${ALBUMEN_GATE_SIM:-9EDE168C-3383-43AE-B015-0E1FD350F30E}"
MACOS="$ROOT/mobile/macos"
LOG="$RUNS/day-refresh-uitest.log"
xcrun simctl boot "$SIM" >/dev/null 2>&1 || true
xcodebuild build -project "$MACOS/Albumen.xcodeproj" -scheme AlbumenIOS -destination "id=$SIM" -derivedDataPath "$RUNS/roles-build" CODE_SIGNING_ALLOWED=NO >"$RUNS/day-refresh-build.log" 2>&1 || { echo "simulator build failed"; grep "error:" "$RUNS/day-refresh-build.log" | head -8; exit 1; }
xcrun simctl install "$SIM" "$RUNS/roles-build/Build/Products/Debug-iphonesimulator/AlbumenIOS.app" || exit 1
xcrun simctl privacy "$SIM" grant photos photos.albumen.browse.ios >/dev/null 2>&1 || true

FIXTURE="$RUNS/phone-fixture/phone-local.png"
if [[ ! -f "$FIXTURE" ]]; then
  mkdir -p "$RUNS/phone-fixture"
  python3 - "$FIXTURE" << 'PY'
import struct, zlib, sys
w, h = 1200, 900
def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xffffffff)
rows = []
for y in range(h):
    row = bytearray([0])
    for x in range(w):
        row += bytes([(x * 3) % 256, (y * 5) % 256, (x + y) % 256])
    rows.append(bytes(row))
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(b"".join(rows), 6)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
PY
fi
xcrun simctl addmedia "$SIM" "$FIXTURE" >/dev/null 2>&1 || true

start_synth() {
  if lsof -nP -iTCP:63200 -sTCP:LISTEN >/dev/null 2>&1; then return 0; fi
  nohup sh -c 'tail -f /dev/null | env ALBUMEN_HOME="$HOME/albumen/runs/synth/home" ALBUMEN_LAN_PORT=63200 ALBUMEN_LAN_ADVERTISE=none "$HOME/albumen/runs/wt-cargo/debug/albumen-mcp" --library "$HOME/albumen/runs/synth/lib" --serve-lan' >>"$RUNS/synth/serve-now.log" 2>&1 &
  for _ in $(seq 1 20); do lsof -nP -iTCP:63200 -sTCP:LISTEN >/dev/null 2>&1 && return 0; sleep 1; done
  return 1
}
stop_synth() {
  for pid in $(lsof -nP -t -iTCP:63200 -sTCP:LISTEN || true); do kill "$pid" >/dev/null 2>&1 || true; done
  for pid in $(pgrep -f 'albumen/runs/synth/home.*--serve-lan' || true); do kill "$pid" >/dev/null 2>&1 || true; done
  for pid in $(ps -ax -o pid=,ppid=,command= | awk '$2==1 && /dns-sd -R/ && / 63200 / {print $1}'); do kill "$pid" >/dev/null 2>&1 || true; done
  sleep 1
}
cleanup() {
  bash "$ROOT/scripts/uninstall-uitest-runner.sh" || true
  stop_synth
  xcrun simctl terminate "$SIM" photos.albumen.browse.ios >/dev/null 2>&1 || true
}
trap cleanup EXIT
start_synth || { echo "synthetic server did not start"; exit 1; }

(cd "$MACOS/UITests" && xcodebuild test -project AlbumenUITests.xcodeproj -scheme AlbumenUITests -destination "platform=iOS Simulator,id=$SIM" -derivedDataPath "$RUNS/uitest-build" CODE_SIGNING_ALLOWED=NO -only-testing:AlbumenUITests/AlbumenUITests/testDayStaysOpenAfterRefresh) >"$LOG" 2>&1
grep -E "DAY OPEN|VIEWER OPEN|MAC DAY|MAC VIEWER" "$LOG" | tail -8
if ! grep -q "TEST SUCCEEDED" "$LOG"; then
  echo "day refresh UITest failed"
  grep -E "error:|failed|XCTAssert" "$LOG" | head -8
  exit 1
fi
echo "day refresh UITest passed"

DATA="$(xcrun simctl get_app_container "$SIM" photos.albumen.browse.ios data)"
python3 - "$DATA/Library/Application Support/albumen/previews" << 'PY'
import sqlite3, struct, sys
from pathlib import Path
root = Path(sys.argv[1])
db = sqlite3.connect(f"file:{root}/previews.sqlite?mode=ro", uri=True)
rows = db.execute("select key, hash from item where space='p'").fetchall()
index = {}
for p in root.rglob("*"):
    if p.is_file():
        index[p.stem] = p

def size(path):
    data = path.read_bytes()
    if data[:8] == b"\x89PNG\r\n\x1a\n":
        return struct.unpack(">II", data[16:24])
    i = 2
    while i < len(data) - 8:
        if data[i] != 0xFF:
            i += 1
            continue
        marker = data[i + 1]
        if marker in (0xC0, 0xC1, 0xC2):
            h, w = struct.unpack(">HH", data[i + 5:i + 9])
            return w, h
        if marker in (0xD8, 0xD9):
            i += 2
            continue
        seglen = struct.unpack(">H", data[i + 2:i + 4])[0]
        i += 2 + seglen
    return (0, 0)

if not rows:
    print("no phone-local tiles stored")
    sys.exit(1)
shorts = []
for key, h in rows:
    p = index.get(h)
    if not p:
        print("missing file for", key)
        sys.exit(1)
    w, ht = size(p)
    shorts.append(min(w, ht))
print("PHONE TILES", len(shorts), "min shorter side", min(shorts), "median", sorted(shorts)[len(shorts)//2])
if min(shorts) < 390:
    print("phone-local tile shorter side is below 390")
    sys.exit(1)
PY
