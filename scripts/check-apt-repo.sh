#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Check that Ubuntu installs and upgrades Albumen from the apt repository the
# normal way.
#
# 1. Build the .deb for a first release version and an apt repository signed
#    with a throwaway test key that exists only for this run.
# 2. In a clean Ubuntu 24.04 container (docker or podman), add the repository
#    as a file:// source with signed-by, run apt update and apt install albumen,
#    and confirm the service unit and the weekly scrub timer are installed.
# 3. Confirm apt refuses the repository when it is signed by a different key.
# 4. Add a version-bumped package to the repository, run apt update and
#    apt upgrade, and confirm the newer version is installed.
#
# Usage: bash scripts/check-apt-repo.sh [--bin-dir DIR]
#   --bin-dir DIR  Use already built release binaries (passed to build-deb.sh).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN_DIR=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin-dir) BIN_DIR=$2; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/albumen-apt-check.XXXXXX")"
CONTAINER="albumen-apt-check-$$"
ENGINE=""
runner=""
cleanup() {
  # Stop the container or chroot run before unmounting anything.
  if [[ -n "$runner" ]] && kill -0 "$runner" 2>/dev/null; then
    touch "$WORK/sync/upgraded" 2>/dev/null || true
    for _ in $(seq 1 30); do kill -0 "$runner" 2>/dev/null || break; sleep 1; done
    if [[ "$ENGINE" = chroot ]]; then
      sudo pkill -TERM -f "chroot $WORK/rootfs" >/dev/null 2>&1 || true
    elif [[ -n "$ENGINE" ]]; then
      "$ENGINE" kill "$CONTAINER" >/dev/null 2>&1 || true
    fi
    wait "$runner" 2>/dev/null || true
  fi
  if [[ "$ENGINE" = chroot && -d "$WORK/rootfs" ]]; then
    for m in repo repo-other sync proc dev; do
      if mountpoint -q "$WORK/rootfs/$m"; then
        sudo umount -R "$WORK/rootfs/$m" >/dev/null 2>&1 || true
      fi
    done
    # Never delete while a mount is still present: a remaining /dev bind
    # mount would make rm descend into the host's device files.
    if [[ -z "$(findmnt -rn -o TARGET | grep -F "$WORK/rootfs" || true)" ]]; then
      sudo rm -rf --one-file-system "$WORK/rootfs"
    else
      echo "check-apt-repo.sh: mounts remain under $WORK/rootfs; leaving it in place" >&2
    fi
  fi
  if [[ -n "$ENGINE" && "$ENGINE" != chroot ]]; then
    "$ENGINE" rm -f "$CONTAINER" >/dev/null 2>&1 || true
  fi
  if [[ -d "$WORK/rootfs" ]] && findmnt -rn -o TARGET | grep -qF "$WORK/rootfs"; then
    echo "check-apt-repo.sh: mounts remain under $WORK/rootfs; leaving $WORK in place" >&2
  else
    rm -rf --one-file-system "$WORK"
  fi
}
trap cleanup EXIT

for tool in gpg dpkg-scanpackages apt-ftparchive; do
  command -v "$tool" >/dev/null 2>&1 || { echo "FAIL: $tool is required (packages gnupg, dpkg-dev, apt-utils)" >&2; exit 1; }
done

# Release versions: the first is the current package version, the second is
# the next patch release, so the upgrade is a real version increase.
base_version=$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT/cli/Cargo.toml")
first_tag="v$base_version"
IFS=. read -r major minor patch <<<"$base_version"
second_tag="v$major.$minor.$((patch + 1))"
first_version=$(bash "$ROOT/scripts/deb-version.sh" "$first_tag")
second_version=$(bash "$ROOT/scripts/deb-version.sh" --check "$second_tag" "$first_tag")
echo "release versions: $first_tag -> $first_version, $second_tag -> $second_version"

build_args=()
if [[ -n "$BIN_DIR" ]]; then build_args=(--bin-dir "$BIN_DIR"); fi
bash "$ROOT/scripts/build-deb.sh" "${build_args[@]}" --release-tag "$first_tag" --out-dir "$WORK/deb1" >/dev/null
# The second package uses the same binaries; only the version differs.
if [[ -z "$BIN_DIR" ]]; then BIN_DIR="$ROOT/target/release"; fi
bash "$ROOT/scripts/build-deb.sh" --bin-dir "$BIN_DIR" --release-tag "$second_tag" --out-dir "$WORK/deb2" >/dev/null
deb1=$(ls "$WORK"/deb1/albumen_*_*.deb)
deb2=$(ls "$WORK"/deb2/albumen_*_*.deb)
[[ "$(dpkg-deb --field "$deb1" Version)" = "$first_version" ]] || { echo "FAIL: first package version" >&2; exit 1; }
[[ "$(dpkg-deb --field "$deb2" Version)" = "$second_version" ]] || { echo "FAIL: second package version" >&2; exit 1; }

# Throwaway signing keys, kept in this run's scratch folder only.
make_key() {
  local home=$1 name=$2
  mkdir -p "$home"; chmod 700 "$home"
  GNUPGHOME="$home" gpg --batch --quiet --pinentry-mode loopback --passphrase '' \
    --quick-generate-key "$name" ed25519 sign never
}
export GNUPGHOME="$WORK/gnupg"
make_key "$GNUPGHOME" "Albumen apt repository test key <test@example.invalid>"
make_key "$WORK/gnupg-other" "Albumen apt repository other test key <other@example.invalid>"
key=$(GNUPGHOME="$GNUPGHOME" gpg --batch --list-secret-keys --with-colons | awk -F: '/^fpr:/ { print $10; exit }')
echo "throwaway test key: $key"

repo="$WORK/repo"
bash "$ROOT/scripts/build-apt-repo.sh" --out "$repo" --key "$key" "$deb1"
for f in pool dists/stable/Release dists/stable/Release.gpg dists/stable/InRelease \
  dists/stable/main/binary-amd64/Packages dists/stable/main/binary-amd64/Packages.gz \
  albumen-archive-keyring.gpg; do
  if [[ "$f" = pool ]]; then [[ -d "$repo/pool/main/a/albumen" ]] || { echo "FAIL: pool missing" >&2; exit 1; }
  else [[ -f "$repo/$f" ]] || { echo "FAIL: $f missing from the repository" >&2; exit 1; }; fi
done
gpg --batch --verify "$repo/dists/stable/InRelease" >/dev/null 2>&1 || { echo "FAIL: InRelease does not verify" >&2; exit 1; }
grep -q "^Version: $first_version\$" "$repo/dists/stable/main/binary-amd64/Packages" || { echo "FAIL: Packages lacks $first_version" >&2; exit 1; }
grep -q '^SHA256:' "$repo/dists/stable/Release" || { echo "FAIL: Release lacks SHA256 checksums" >&2; exit 1; }
echo "repository layout ok: pool, Packages, Release, Release.gpg, InRelease (signed)"

# A repository signed by another key must not verify with this key.
GNUPGHOME="$WORK/gnupg-other" bash "$ROOT/scripts/build-apt-repo.sh" --out "$WORK/repo-other" --key \
  "$(GNUPGHOME="$WORK/gnupg-other" gpg --batch --list-secret-keys --with-colons | awk -F: '/^fpr:/ { print $10; exit }')" "$deb1" >/dev/null
if gpg --batch --verify "$WORK/repo-other/dists/stable/InRelease" >/dev/null 2>&1; then
  echo "FAIL: a repository signed by another key verified with the test key" >&2; exit 1
fi
echo "signature check ok: another key's signature does not verify"

if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
  ENGINE=docker
elif command -v podman >/dev/null 2>&1 && podman info >/dev/null 2>&1; then
  ENGINE=podman
elif [[ "${ALBUMEN_APT_CHECK_CHROOT:-}" = 1 ]] && command -v mmdebstrap >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
  # Local fallback for machines without docker or podman: a clean Ubuntu 24.04
  # chroot built with mmdebstrap, used the same way as the container.
  ENGINE=chroot
else
  echo "SKIP: docker or podman is required for the container install check" >&2
  exit 77
fi
echo "container engine: $ENGINE"

mkdir -p "$WORK/sync"
cat >"$WORK/inside.sh" <<'INSIDE'
#!/bin/bash
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
FIRST="$1"; SECOND="$2"
fail() { echo "FAIL: $*" >&2; exit 1; }
snapshot_state() {
  (cd /var/lib/albumen && find . -printf '%P %y %u %g %m\n' | sort && find . -type f -exec sha256sum {} + | sort)
}

apt-get update -qq >/dev/null

# One-time source setup, the same pattern as the install docs:
# a keyring in /etc/apt/keyrings and a deb822 file in /etc/apt/sources.list.d.
install -d -m 0755 /etc/apt/keyrings
install -m 0644 /repo/albumen-archive-keyring.gpg /etc/apt/keyrings/albumen-archive-keyring.gpg
cat >/etc/apt/sources.list.d/albumen.sources <<EOF
Types: deb
URIs: file:/repo
Suites: stable
Components: main
Architectures: amd64
Signed-By: /etc/apt/keyrings/albumen-archive-keyring.gpg
EOF
apt-get update -qq >/tmp/update.log 2>&1 || { cat /tmp/update.log; fail "apt update with the signed repository"; }
if grep -Eiq 'not signed|NO_PUBKEY|is not signed' /tmp/update.log; then cat /tmp/update.log; fail "apt reported a signature problem"; fi
policy=$(apt-cache policy albumen)
grep -q "file:/repo" <<<"$policy" || { echo "$policy"; fail "albumen is not offered by the repository"; }
echo "apt source added: $(apt-cache policy albumen | sed -n '2p' | xargs)"

apt-get install -y -qq albumen >/tmp/install.log 2>&1 || { cat /tmp/install.log; exit 1; }
installed=$(dpkg-query -W -f='${Version}' albumen)
[[ "$installed" = "$FIRST" ]] || fail "installed version $installed, expected $FIRST"
test -f /usr/lib/systemd/system/albumen.service || fail "albumen.service not installed"
test -f /usr/lib/systemd/system/albumen-scrub.service || fail "albumen-scrub.service not installed"
test -f /usr/lib/systemd/system/albumen-scrub.timer || fail "albumen-scrub.timer not installed"
grep -q '^OnCalendar=weekly$' /usr/lib/systemd/system/albumen-scrub.timer || fail "scrub timer is not weekly"
getent passwd albumen >/dev/null || fail "albumen user missing"
/usr/bin/albumen --version
dpkg-query -W -f='${Conffiles}\n' albumen | grep -q '^ /etc/albumen/albumen.env ' \
  || { dpkg-query -W -f='${Conffiles}\n' albumen; fail "/etc/albumen/albumen.env is not a dpkg conffile"; }
echo "conffile registered: /etc/albumen/albumen.env"

# The administrator edits the config, and the service has written its state,
# including the devices and roles records.
sed -i 's|^ALBUMEN_LIBRARY=.*|ALBUMEN_LIBRARY=/srv/photos|' /etc/albumen/albumen.env
grep -q '^ALBUMEN_LIBRARY=/srv/photos$' /etc/albumen/albumen.env || fail "could not edit ALBUMEN_LIBRARY"
install -d -o albumen -g albumen -m 0750 /var/lib/albumen
printf '%s\n' '{"devices":[{"name":"Test iPhone","roles":{"viewer":true}}]}' > /var/lib/albumen/device-roles.json
printf '%s\n' '{"devices":[{"device_name":"Test iPhone"}]}' > /var/lib/albumen/paired-devices.json
chown albumen:albumen /var/lib/albumen/device-roles.json /var/lib/albumen/paired-devices.json
state_before=$(snapshot_state)
echo "edited ALBUMEN_LIBRARY=/srv/photos and wrote devices/roles state in /var/lib/albumen"
echo "apt install albumen: installed $installed, service unit and weekly scrub timer present"

# apt must refuse a repository whose signature is not from the trusted key.
cp /etc/apt/sources.list.d/albumen.sources /tmp/albumen.sources
sed 's|file:/repo|file:/repo-other|' /tmp/albumen.sources >/etc/apt/sources.list.d/albumen.sources
if apt-get update -qq >/tmp/other.log 2>&1 && ! grep -Eiq 'not signed|invalid|NO_PUBKEY|not valid' /tmp/other.log; then
  cat /tmp/other.log; fail "apt accepted a repository signed by an untrusted key"
fi
cp /tmp/albumen.sources /etc/apt/sources.list.d/albumen.sources
echo "apt refused the repository signed by an untrusted key"

# Wait for the host to add the version-bumped package.
touch /sync/installed
for _ in $(seq 1 600); do [[ -e /sync/upgraded ]] && break; sleep 1; done
[[ -e /sync/upgraded ]] || fail "host did not publish the newer package"

apt-get update -qq >/tmp/update2.log 2>&1 || { cat /tmp/update2.log; fail "apt update after the new release"; }
candidate=$(apt-cache policy albumen | awk '/Candidate:/ { print $2 }')
[[ "$candidate" = "$SECOND" ]] || fail "candidate $candidate, expected $SECOND"
apt-get upgrade -y -qq >/tmp/upgrade.log 2>&1 || { cat /tmp/upgrade.log; fail "apt upgrade"; }
installed=$(dpkg-query -W -f='${Version}' albumen)
[[ "$installed" = "$SECOND" ]] || fail "after apt upgrade version is $installed, expected $SECOND"
test -f /usr/lib/systemd/system/albumen.service || fail "albumen.service missing after upgrade"
test -f /usr/lib/systemd/system/albumen-scrub.timer || fail "albumen-scrub.timer missing after upgrade"
grep -q '^ALBUMEN_LIBRARY=/srv/photos$' /etc/albumen/albumen.env \
  || { cat /etc/albumen/albumen.env; fail "upgrade replaced the edited /etc/albumen/albumen.env"; }
if ls /etc/albumen/ | grep -Eq 'albumen\.env\.(dpkg-dist|dpkg-new|dpkg-old)'; then
  ls -l /etc/albumen; fail "upgrade left a dpkg conffile conflict for albumen.env"
fi
[[ "$(snapshot_state)" = "$state_before" ]] \
  || { snapshot_state; fail "upgrade changed /var/lib/albumen"; }
test -f /var/lib/albumen/device-roles.json && test -f /var/lib/albumen/paired-devices.json || fail "devices/roles state missing after upgrade"
echo "upgrade kept the edited /etc/albumen/albumen.env (ALBUMEN_LIBRARY=/srv/photos) and left /var/lib/albumen, including device-roles.json and paired-devices.json, unchanged"
echo "apt upgrade: upgraded to $installed, service unit and weekly scrub timer present"
echo "APT_REPO_OK $FIRST -> $SECOND"
INSIDE
chmod +x "$WORK/inside.sh"
chmod -R a+rX "$repo" "$WORK/repo-other" "$WORK/sync"

if [[ "$ENGINE" = chroot ]]; then
  rootfs="$WORK/rootfs"
  sudo mmdebstrap --variant=apt --skip=check/empty noble "$rootfs" http://archive.ubuntu.com/ubuntu >"$WORK/mmdebstrap.log" 2>&1 \
    || { cat "$WORK/mmdebstrap.log"; echo "FAIL: mmdebstrap" >&2; exit 1; }
  sudo mkdir -p "$rootfs/repo" "$rootfs/repo-other" "$rootfs/sync"
  # A private bind mount, so unmounting it never propagates to the host's /dev.
  sudo mount --bind /dev "$rootfs/dev"
  sudo mount --make-rprivate "$rootfs/dev"
  sudo mount -t proc proc "$rootfs/proc"
  sudo mount --bind "$repo" "$rootfs/repo"
  sudo mount --bind "$WORK/repo-other" "$rootfs/repo-other"
  sudo mount --bind "$WORK/sync" "$rootfs/sync"
  sudo cp "$WORK/inside.sh" "$rootfs/inside.sh"
  sudo chroot "$rootfs" /bin/bash /inside.sh "$first_version" "$second_version" &
else
  "$ENGINE" run --name "$CONTAINER" \
    -v "$repo:/repo:ro" -v "$WORK/repo-other:/repo-other:ro" -v "$WORK/sync:/sync" -v "$WORK/inside.sh:/inside.sh:ro" \
    ubuntu:24.04 /bin/bash /inside.sh "$first_version" "$second_version" &
fi
runner=$!

for _ in $(seq 1 900); do [[ -e "$WORK/sync/installed" ]] && break; kill -0 "$runner" 2>/dev/null || break; sleep 1; done
if [[ -e "$WORK/sync/installed" ]]; then
  # Publish the version-bumped package into the same repository, keeping the earlier one.
  bash "$ROOT/scripts/build-apt-repo.sh" --out "$repo" --existing "$repo" --key "$key" "$deb2" >/dev/null
  chmod -R a+rX "$repo"
  grep -q "^Version: $second_version\$" "$repo/dists/stable/main/binary-amd64/Packages" || { echo "FAIL: newer version not indexed" >&2; exit 1; }
  grep -q "^Version: $first_version\$" "$repo/dists/stable/main/binary-amd64/Packages" || { echo "FAIL: earlier version dropped from the index" >&2; exit 1; }
  gpg --batch --verify "$repo/dists/stable/InRelease" >/dev/null 2>&1 || { echo "FAIL: updated InRelease does not verify" >&2; exit 1; }
  echo "repository updated with $second_version; $first_version kept in the pool"
  touch "$WORK/sync/upgraded"
fi
status=0
wait "$runner" || status=$?
exit "$status"
