#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Build the Ubuntu .deb, install it in a throwaway Ubuntu container (docker or
# podman), start the packaged library server as the albumen service user
# against synthetic fixtures, and run scripts/check-remote-library.sh against
# the installed albumen-mcp.
#
# Usage: bash scripts/check-deb-package.sh [--deb PATH]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEB=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --deb) DEB=$2; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/albumen-deb-check.XXXXXX")"
CONTAINER="albumen-deb-check-$$"
ENGINE=""
cleanup() {
  if [[ -n "$ENGINE" ]]; then
    "$ENGINE" rm -f "$CONTAINER" >/dev/null 2>&1 || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

if [[ -z "$DEB" ]]; then
  bash "$ROOT/scripts/build-deb.sh" --out-dir "$WORK/dist"
  DEB="$(ls "$WORK"/dist/albumen_*_*.deb | head -n 1)"
fi
DEB="$(cd "$(dirname "$DEB")" && pwd)/$(basename "$DEB")"

contents="$(dpkg-deb --contents "$DEB")"
for path in ./usr/bin/albumen ./usr/bin/albumen-mcp ./usr/bin/albumen-receive \
  ./usr/lib/albumen/albumen-library-server ./usr/lib/systemd/system/albumen.service \
  ./etc/albumen/albumen.env; do
  grep -q " ${path}\$" <<<"$contents" || { echo "FAIL: $path is not in the package" >&2; exit 1; }
done
depends="$(dpkg-deb --field "$DEB" Depends)"
recommends="$(dpkg-deb --field "$DEB" Recommends)"
if grep -Eq '(^|[ ,])(ffmpeg|avahi-daemon|avahi-utils)([ ,]|$)' <<<"$depends"; then
  echo "FAIL: ffmpeg and avahi must be Recommends, not Depends: $depends" >&2; exit 1
fi
for pkg in ffmpeg avahi-daemon avahi-utils; do
  grep -Eq "(^|[ ,])${pkg}([ ,]|\$)" <<<"$recommends" || { echo "FAIL: $pkg is not in Recommends: $recommends" >&2; exit 1; }
done
for path in ./usr/lib/albumen/albumen-scrub ./usr/lib/systemd/system/albumen-scrub.service \
  ./usr/lib/systemd/system/albumen-scrub.timer; do
  grep -q " ${path}\$" <<<"$contents" || { echo "FAIL: $path is not in the package" >&2; exit 1; }
done
echo "package metadata ok: Depends: $depends | Recommends: $recommends"

if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
  ENGINE=docker
elif command -v podman >/dev/null 2>&1 && podman info >/dev/null 2>&1; then
  ENGINE=podman
else
  echo "SKIP: docker or podman is required for the container install check" >&2
  exit 77
fi
echo "container engine: $ENGINE"

mkdir -p "$WORK/pkg"
cp "$DEB" "$WORK/pkg/albumen.deb"

cat >"$WORK/inside.sh" <<'INSIDE'
#!/bin/bash
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
# Install with Recommends, the way apt install does by default.
apt-get install -y -qq /pkg/albumen.deb python3 >/tmp/install.log 2>&1 || { cat /tmp/install.log; exit 1; }
tail -n 4 /tmp/install.log

for b in albumen albumen-mcp albumen-receive; do
  test -x "/usr/bin/$b" || { echo "FAIL: /usr/bin/$b missing" >&2; exit 1; }
done
/usr/bin/albumen --version
/usr/bin/albumen-receive --help >/dev/null
getent passwd albumen >/dev/null || { echo "FAIL: albumen user missing" >&2; exit 1; }
test -d /srv/albumen/library || { echo "FAIL: default library folder missing" >&2; exit 1; }
test "$(stat -c %U /var/lib/albumen)" = albumen || { echo "FAIL: /var/lib/albumen owner" >&2; exit 1; }
grep -q '^ExecStart=/usr/lib/albumen/albumen-library-server$' /usr/lib/systemd/system/albumen.service
grep -q -- '--serve-lan --stay-open' /usr/lib/albumen/albumen-library-server
for setting in User=albumen Group=albumen NoNewPrivileges=true ProtectSystem=full   ProtectHome=read-only PrivateTmp=true ProtectKernelTunables=true   ProtectControlGroups=true RestrictSUIDSGID=true LockPersonality=true; do
  grep -qx "$setting" /usr/lib/systemd/system/albumen.service || { echo "FAIL: albumen.service is missing $setting" >&2; exit 1; }
done
test ! -e /etc/systemd/system/albumen.service.d || { echo "FAIL: unexpected albumen.service drop-in" >&2; exit 1; }
command -v ffmpeg >/dev/null || { echo "FAIL: Recommends did not install ffmpeg" >&2; exit 1; }
echo "install ok: binaries, albumen user, default library, service unit"
test -x /usr/lib/albumen/albumen-scrub || { echo "FAIL: scrub wrapper missing" >&2; exit 1; }
grep -q '^OnCalendar=weekly$' /usr/lib/systemd/system/albumen-scrub.timer || { echo "FAIL: scrub timer is not weekly" >&2; exit 1; }
grep -q '^IOSchedulingClass=idle$' /usr/lib/systemd/system/albumen-scrub.service || { echo "FAIL: scrub service is not idle IO" >&2; exit 1; }
grep -q '^ExecStart=/usr/lib/albumen/albumen-scrub$' /usr/lib/systemd/system/albumen-scrub.service || { echo "FAIL: scrub service ExecStart" >&2; exit 1; }
/usr/bin/albumen scrub --help >/dev/null || { echo "FAIL: installed albumen has no scrub command" >&2; exit 1; }
echo "scrub timer installed: weekly, idle IO, albumen scrub"

# Point the one config file at a synthetic library outside the default.
mkdir -p /srv/photos/2026/05
cp /src/fixtures/jpeg-gps/IMG_0001.jpg /srv/photos/2026/05/IMG_0001.jpg
chmod -R a+rX /srv/photos
sed -i 's|^ALBUMEN_LIBRARY=.*|ALBUMEN_LIBRARY=/srv/photos|' /etc/albumen/albumen.env
grep -q '^ALBUMEN_LIBRARY=/srv/photos$' /etc/albumen/albumen.env
before="$(cd /srv/photos && find . -type f -exec sha256sum {} + | sort)"

# Start the server the way the systemd unit does: as albumen, with the unit's
# environment and the config file, through the unit's ExecStart wrapper.
set -a; . /etc/albumen/albumen.env; set +a
runuser -u albumen -- env ALBUMEN_HOME=/var/lib/albumen ALBUMEN_LIBRARY="$ALBUMEN_LIBRARY" \
  /usr/lib/albumen/albumen-library-server </dev/null >/tmp/server.log 2>&1 &
server=$!
for _ in $(seq 1 100); do
  [[ -s /var/lib/albumen/lan-server.json ]] && break
  sleep 0.1
done
if [[ ! -s /var/lib/albumen/lan-server.json ]]; then
  echo "FAIL: packaged server did not start" >&2; cat /tmp/server.log >&2; exit 1
fi
sleep 1
kill -0 "$server"
echo "packaged server running as $(ps -o user= -C albumen-mcp | sed -n 2p | tr -d ' ') on port $(python3 -c 'import json;print(json.load(open("/var/lib/albumen/lan-server.json"))["port"])')"
link="$(runuser -u albumen -- env ALBUMEN_HOME=/var/lib/albumen /usr/bin/albumen-mcp --pair-link)"
[[ "$link" == albumen://pair?v=1* ]] || { echo "FAIL: pairing link from packaged server" >&2; exit 1; }
echo "pairing link minted from the packaged server"

python3 - "$link" <<'PY'
import json, sys, time, urllib.parse, urllib.request
link = sys.argv[1]
port = json.load(open("/var/lib/albumen/lan-server.json"))["port"]
code = urllib.parse.parse_qs(urllib.parse.urlparse(link).query)["t"][0]
base = f"http://127.0.0.1:{port}"
req = urllib.request.Request(base + "/v1/pair", data=json.dumps({
    "token": code, "device_name": "Test iPhone", "device_type": "iphone",
    "roles": {"archive": False, "source": False, "viewer": True}}).encode(),
    headers={"Content-Type": "application/json"}, method="POST")
token = json.loads(urllib.request.urlopen(req, timeout=10).read())["token"]
def get(path):
    r = urllib.request.Request(base + path, headers={"Authorization": f"Bearer {token}"})
    with urllib.request.urlopen(r, timeout=30) as resp:
        assert resp.status == 200, (path, resp.status)
        return resp.read()
assert json.loads(get("/v1/library")).get("host_id")
for _ in range(120):
    if "IMG_0001.jpg" in get("/v1/catalog").decode():
        break
    time.sleep(1)
else:
    raise SystemExit("FAIL: packaged server catalog never listed the fixture")
thumb = get("/v1/thumb?" + urllib.parse.urlencode({"path": "2026/05/IMG_0001.jpg"}))
assert thumb[:2] == b"\xff\xd8", "thumbnail is not JPEG"
print("packaged server paired and served the catalog and a thumbnail")
PY

# Set an archive folder outside /var/lib/albumen while the server runs, and
# upload one synthetic copy through the running service without a drop-in.
install -d -o albumen -g albumen -m 0750 /srv/albumen/archive
runuser -u albumen -- env ALBUMEN_HOME=/var/lib/albumen   /usr/bin/albumen-mcp archive set /srv/albumen/archive
archive_shown="$(runuser -u albumen -- env ALBUMEN_HOME=/var/lib/albumen /usr/bin/albumen-mcp archive show)"
echo "$archive_shown"
case "$archive_shown" in
  *'/srv/albumen/archive'*) ;;
  *) echo "FAIL: archive show does not list /srv/albumen/archive" >&2; exit 1 ;;
esac
archive_link="$(runuser -u albumen -- env ALBUMEN_HOME=/var/lib/albumen /usr/bin/albumen-mcp --pair-link)"
python3 - "$archive_link" "$server" <<'PY'
import hashlib, json, os, pwd, sys, urllib.parse, urllib.request
from pathlib import Path

link, server = sys.argv[1], int(sys.argv[2])
os.kill(server, 0)
port = json.load(open("/var/lib/albumen/lan-server.json"))["port"]
code = urllib.parse.parse_qs(urllib.parse.urlparse(link).query)["t"][0]
base = f"http://127.0.0.1:{port}"

def post(path, data, headers):
    req = urllib.request.Request(base + path, data=data, headers=headers, method="POST")
    with urllib.request.urlopen(req, timeout=30) as resp:
        return resp.status, json.loads(resp.read())

status, paired = post("/v1/pair", json.dumps({
    "token": code, "device_name": "Test archive source", "device_type": "iphone",
    "roles": {"archive": False, "source": True, "viewer": False}}).encode(),
    {"Content-Type": "application/json"})
assert status in (200, 201), status

# Make a copy distinct from the photo the server is already browsing.
data = Path("/src/fixtures/jpeg-gps/IMG_0001.jpg").read_bytes() + b"albumen archive check"
digest = hashlib.sha256(data).hexdigest()
status, saved = post("/v1/originals", data, {
    "Authorization": f"Bearer {paired['token']}",
    "Content-Type": "application/octet-stream",
    "X-Albumen-Filename": "archive-check.jpg",
    "X-Albumen-Sha256": digest,
    "X-Albumen-Capture-Time": "2026-05-01T12:00:00Z",
})
assert status == 201 and saved.get("status") == "stored", (status, saved)
root = Path("/srv/albumen/archive")
found = [p for p in root.rglob("*") if p.is_file()]
assert found == [root / saved["stored_path"]], (found, saved)
copy = found[0]
assert copy.name == "archive-check.jpg", copy
assert hashlib.sha256(copy.read_bytes()).hexdigest() == digest == saved["sha256"], saved
assert copy.stat().st_uid == pwd.getpwnam("albumen").pw_uid, copy
os.kill(server, 0)
import urllib.error
host_id = Path("/var/lib/albumen/device-id").read_text().strip()
library = Path("/srv/photos")
auth = {"Authorization": f"Bearer {paired['token']}", "Content-Type": "application/json"}
post("/v1/devices/roles", json.dumps({
    "device_id": host_id, "archive_directory": str(library)
}).encode(), auth)
saved_roles = json.loads(Path("/var/lib/albumen/device-roles.json").read_text())
assert saved_roles.get("archive_directory") == str(library), saved_roles
post("/v1/devices/roles", json.dumps({
    "device_id": host_id, "archive_directory": "/srv/albumen/archive"
}).encode(), auth)

for overlapping in [library / "new-archive", library.parent]:
    try:
        post("/v1/devices/roles", json.dumps({
            "device_id": host_id, "archive_directory": str(overlapping)
        }).encode(), auth)
    except urllib.error.HTTPError as err:
        body_error = err.read().decode()
        assert err.code == 400 and "overlaps the photo library" in body_error, (overlapping, err.code, body_error)
    else:
        raise SystemExit(f"FAIL: server accepted overlapping archive folder {overlapping}")

# A saved setting inside the photo library is also refused.
profile_path = Path("/var/lib/albumen/device-roles.json")
profile_before = profile_path.read_bytes()
try:
    profile = json.loads(profile_before)
    profile["archive_directory"] = str(library / "new-archive")
    profile_path.write_text(json.dumps(profile))
    try:
        post("/v1/originals", data, {
            "Authorization": f"Bearer {paired['token']}",
            "Content-Type": "application/octet-stream",
            "X-Albumen-Filename": "overlap-check.jpg",
            "X-Albumen-Sha256": digest,
        })
    except urllib.error.HTTPError as err:
        body_error = err.read().decode()
        assert err.code == 409 and "overlaps the photo library" in body_error, (err.code, body_error)
    else:
        raise SystemExit("FAIL: server uploaded into the photo library")
finally:
    profile_path.write_bytes(profile_before)
assert not (library / "new-archive").exists()
print("server refused archive settings and uploads overlapping the photo library")
print(f"archive set /srv/albumen/archive: running service stored a verified copy as albumen without a drop-in ({digest})")
PY

# The installed albumen-mcp passes the remote-library check.
(cd /src && ALBUMEN_MCP_BIN=/usr/bin/albumen-mcp bash scripts/check-remote-library.sh)

# Stop the whole wrapper, including its background catalog walk, as systemd does.
pkill -TERM -u albumen -f 'albumen-mcp --library /srv/photos' || true
kill -TERM "$server" 2>/dev/null || true
for _ in $(seq 1 50); do kill -0 "$server" 2>/dev/null || break; sleep 0.1; done
sleep 0.5
if pgrep -u albumen -f 'albumen-mcp --library /srv/photos' >/dev/null; then
  echo "FAIL: packaged server processes still running after SIGTERM" >&2; pgrep -a -u albumen || true; exit 1
fi
if [[ -e /var/lib/albumen/lan-server.json ]]; then
  echo "FAIL: lan-server.json left behind after SIGTERM" >&2; exit 1
fi
after="$(cd /srv/photos && find . -type f -exec sha256sum {} + | sort)"
[[ "$before" == "$after" ]] || { echo "FAIL: the library folder changed" >&2; exit 1; }
extra="$(cd /srv/photos && find . -mindepth 1 ! -path './2026' ! -path './2026/05' ! -path './2026/05/IMG_0001.jpg')"
[[ -z "$extra" ]] || { echo "FAIL: unexpected files in the library folder: $extra" >&2; exit 1; }
echo "library folder unchanged; packaged server stopped cleanly"

# The packaged scrub wrapper runs as the albumen user and leaves the library unchanged.
runuser -u albumen -- env ALBUMEN_HOME=/var/lib/albumen ALBUMEN_LIBRARY=/srv/photos   /usr/lib/albumen/albumen-scrub || { echo "FAIL: packaged scrub exited nonzero on a healthy library" >&2; exit 1; }
test -f /var/lib/albumen/scrub/report.txt || { echo "FAIL: scrub report missing" >&2; exit 1; }
[[ "$before" == "$(cd /srv/photos && find . -type f -exec sha256sum {} + | sort)" ]] || { echo "FAIL: scrub changed the library folder" >&2; exit 1; }
echo "packaged scrub ran as albumen and left the library folder unchanged"

test "$(find /srv/albumen/archive -type f -name archive-check.jpg | wc -l)" -eq 1 || { echo "FAIL: archive copy missing after scrub" >&2; exit 1; }
apt-get remove -y -qq albumen >/dev/null
apt-get purge -y -qq albumen >/dev/null
[[ "$before" == "$(cd /srv/photos && find . -type f -exec sha256sum {} + | sort)" ]] || { echo "FAIL: purge changed the library" >&2; exit 1; }
echo "remove and purge left the library folder unchanged"
echo "DEB_PACKAGE_OK"
INSIDE
chmod +x "$WORK/inside.sh"

"$ENGINE" run --name "$CONTAINER" \
  -v "$WORK/pkg:/pkg:ro" -v "$ROOT:/src:ro" -v "$WORK/inside.sh:/inside.sh:ro" \
  ubuntu:24.04 /bin/bash /inside.sh
