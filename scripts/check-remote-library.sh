#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# R2/R5/R7/R9: verify headless --serve-lan --stay-open, --pair-link,
# thumbnail + screen-preview + sidecar browsing (JPEG and PNG),
# zero writes to the library folder, and clean shutdown.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${ALBUMEN_RUNS_DIR:-$ROOT/target/remote-library-check}"
BIN="${ALBUMEN_MCP_BIN:-}"

if [[ -z "$BIN" ]]; then
  if [[ -x "$HOME/albumen/runs/wt-cargo/debug/albumen-mcp" ]]; then
    BIN="$HOME/albumen/runs/wt-cargo/debug/albumen-mcp"
  elif [[ -x "$ROOT/target/debug/albumen-mcp" ]]; then
    BIN="$ROOT/target/debug/albumen-mcp"
  else
    cargo build -q -p albumen-mcp --locked --manifest-path "$ROOT/Cargo.toml"
    BIN="$ROOT/target/debug/albumen-mcp"
  fi
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/albumen-remote-lib.XXXXXX")"
LIB="$WORK/lib"
HOME_DIR="$WORK/home"
LOG="$WORK/server.log"
SERVER_PID=""

cleanup() {
  if [[ -n "$SERVER_PID" ]] && kill -0 "$SERVER_PID" 2>/dev/null; then
    kill "$SERVER_PID" 2>/dev/null || true
    for _ in $(seq 1 40); do
      kill -0 "$SERVER_PID" 2>/dev/null || break
      sleep 0.1
    done
    kill -9 "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

mkdir -p "$LIB/2026/05" "$HOME_DIR"
cp "$ROOT/fixtures/jpeg-gps/IMG_0001.jpg" "$LIB/2026/05/IMG_0001.jpg"
python3 - "$LIB/2026/05/sample.png" <<'PY'
import struct, sys, zlib
w, h = 160, 120
raw = bytearray()
for y in range(h):
    raw.append(0)
    for x in range(w):
        raw.extend((x % 256, y % 256, 180))
def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xffffffff)
png = b"\x89PNG\r\n\x1a\n"
png += chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
png += chunk(b"IDAT", zlib.compress(bytes(raw)))
png += chunk(b"IEND", b"")
with open(sys.argv[1], "wb") as f:
    f.write(png)
PY

SNAPSHOT_BEFORE="$(python3 - "$LIB" <<'PY'
import hashlib, os, sys
root = sys.argv[1]
out = []
for dp, _, fns in os.walk(root):
    for fn in sorted(fns):
        p = os.path.join(dp, fn)
        rel = os.path.relpath(p, root)
        out.append(f"{rel}:{hashlib.sha256(open(p, 'rb').read()).hexdigest()}")
print("\n".join(sorted(out)))
PY
)"

# 1. Scan synthetic library into the data folder (library stays read-only).
ALBUMEN_HOME="$HOME_DIR" "$BIN" --library "$LIB" --scan-stream >/dev/null

# 2. Start headless server with stdin closed (</dev/null) and --stay-open.
ALBUMEN_HOME="$HOME_DIR" ALBUMEN_LAN_PORT=0 ALBUMEN_LAN_ADVERTISE=127.0.0.1   "$BIN" --library "$LIB" --serve-lan --stay-open </dev/null >"$LOG" 2>&1 &
SERVER_PID=$!

for _ in $(seq 1 50); do
  [[ -f "$HOME_DIR/lan-server.json" ]] && break
  sleep 0.1
done
if [[ ! -f "$HOME_DIR/lan-server.json" ]]; then
  echo "FAIL: lan-server.json not created" >&2
  cat "$LOG" >&2 || true
  exit 1
fi
sleep 0.2
if ! kill -0 "$SERVER_PID" 2>/dev/null; then
  echo "FAIL: --serve-lan --stay-open exited with closed stdin" >&2
  cat "$LOG" >&2 || true
  exit 1
fi

# 3. Mint a pairing link via the headless CLI (--pair-link, no --library needed).
PAIR_LINK="$(ALBUMEN_HOME="$HOME_DIR" "$BIN" --pair-link)"
if [[ "$PAIR_LINK" != albumen://pair?v=1* ]]; then
  echo "FAIL: unexpected pairing link: $PAIR_LINK" >&2
  exit 1
fi

# 4. Pair as an iPhone viewer and browse catalog, thumbnails, screen previews, and sidecars.
python3 - "$PAIR_LINK" "$HOME_DIR/lan-server.json" <<'PY'
import json, sys, urllib.parse, urllib.request

link = sys.argv[1]
status = json.load(open(sys.argv[2]))
parsed = urllib.parse.urlparse(link)
qs = urllib.parse.parse_qs(parsed.query)
code = qs["t"][0]
base = f"http://127.0.0.1:{status['port']}"

req = urllib.request.Request(
    base + "/v1/pair",
    data=json.dumps({
        "token": code,
        "device_name": "Test iPhone",
        "device_type": "iphone",
        "roles": {"archive": False, "source": False, "viewer": True},
    }).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)
with urllib.request.urlopen(req, timeout=10) as resp:
    assert resp.status == 200
    pair_body = json.loads(resp.read())
token = pair_body["token"]
headers = {"Authorization": f"Bearer {token}"}

def get_bytes(path):
    r = urllib.request.Request(base + path, headers=headers)
    with urllib.request.urlopen(r, timeout=15) as resp:
        assert resp.status == 200, f"{path} -> {resp.status}"
        return resp.read(), resp.headers.get("Content-Type", "")

lib_bytes, _ = get_bytes("/v1/library")
lib_json = json.loads(lib_bytes)
assert lib_json.get("host_id"), "missing host_id"
assert isinstance(lib_json.get("endpoints"), list), "missing endpoints"

cat_bytes, _ = get_bytes("/v1/catalog")
cat_text = cat_bytes.decode("utf-8")
assert "IMG_0001.jpg" in cat_text, "catalog missing JPEG"
assert "sample.png" in cat_text, "catalog missing PNG"

thumb, ct = get_bytes("/v1/thumb?" + urllib.parse.urlencode({"path": "2026/05/IMG_0001.jpg"}))
assert thumb[:2] == b"\xff\xd8", "thumb not JPEG"
assert "image/jpeg" in ct

for rel in ("2026/05/IMG_0001.jpg", "2026/05/sample.png"):
    q = urllib.parse.urlencode({"path": rel})
    screen, sct = get_bytes("/v1/previews/screen?" + q)
    assert screen[:2] == b"\xff\xd8", f"screen preview not JPEG for {rel}"
    assert "image/jpeg" in sct
    sidecar, _ = get_bytes("/v1/sidecars?" + q)
    json.loads(sidecar)

print(f"REMOTE_LIBRARY_OK host_id={lib_json['host_id']} photos=2 thumb_and_screen_jpeg_png=ok")
PY

# 5. Verify zero writes inside the library folder (R2).
SNAPSHOT_AFTER="$(python3 - "$LIB" <<'PY'
import hashlib, os, sys
root = sys.argv[1]
out = []
for dp, _, fns in os.walk(root):
    for fn in sorted(fns):
        p = os.path.join(dp, fn)
        rel = os.path.relpath(p, root)
        out.append(f"{rel}:{hashlib.sha256(open(p, 'rb').read()).hexdigest()}")
print("\n".join(sorted(out)))
PY
)"
if [[ "$SNAPSHOT_BEFORE" != "$SNAPSHOT_AFTER" ]]; then
  echo "FAIL: library folder was modified!" >&2
  exit 1
fi

# 6. Verify SIGTERM triggers clean shutdown and removes lan-server.json.
kill -TERM "$SERVER_PID"
for _ in $(seq 1 50); do
  kill -0 "$SERVER_PID" 2>/dev/null || break
  sleep 0.1
done
wait "$SERVER_PID" 2>/dev/null || true
SERVER_PID=""
if [[ -f "$HOME_DIR/lan-server.json" ]]; then
  echo "FAIL: lan-server.json was not removed on SIGTERM" >&2
  exit 1
fi
