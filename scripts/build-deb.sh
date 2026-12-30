#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Build the Ubuntu/Debian package for Albumen.
# The package installs albumen, albumen-mcp, and albumen-receive, plus a
# systemd service that serves the library to a paired iPhone, and a weekly
# low-priority scrub timer.
# Photo folders are only read. Albumen state stays in /var/lib/albumen.
#
# Usage:
#   bash scripts/build-deb.sh [--bin-dir DIR] [--out-dir DIR] [--version VER | --release-tag TAG]
#
#   --bin-dir DIR  Use already built release binaries from DIR instead of compiling.
#   --out-dir DIR  Write the .deb to DIR (default: dist/).
#   --version VER  Use VER as the Debian package version.
#   --release-tag TAG
#                  Use the Debian version for release tag TAG (scripts/deb-version.sh).
#                  With neither option, the version comes from cli/Cargo.toml.
set -euo pipefail

die() { echo "build-deb.sh: $*" >&2; exit 1; }

root="$(cd "$(dirname "$0")/.." && pwd)"
bin_dir=""
out_dir="$root/dist"
version_arg=""
release_tag=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin-dir) [[ $# -ge 2 ]] || die "--bin-dir needs a directory"; bin_dir=$2; shift 2 ;;
    --out-dir) [[ $# -ge 2 ]] || die "--out-dir needs a directory"; out_dir=$2; shift 2 ;;
    --version) [[ $# -ge 2 ]] || die "--version needs a version"; version_arg=$2; shift 2 ;;
    --release-tag) [[ $# -ge 2 ]] || die "--release-tag needs a tag"; release_tag=$2; shift 2 ;;
    -h|--help) sed -n '8,11p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

command -v dpkg-deb >/dev/null 2>&1 || die "dpkg-deb is required (package dpkg)"

if [[ -n "$version_arg" && -n "$release_tag" ]]; then
  die "use either --version or --release-tag"
fi
if [[ -n "$release_tag" ]]; then
  version=$(bash "$root/scripts/deb-version.sh" "$release_tag")
elif [[ -n "$version_arg" ]]; then
  version=$version_arg
else
  version=$(awk -F'"' '/^version = / { print $2; exit }' "$root/cli/Cargo.toml")
fi
[[ -n "$version" ]] || die "could not determine the package version"
if command -v dpkg >/dev/null 2>&1; then
  dpkg --validate-version "$version" >/dev/null 2>&1 || die "invalid Debian version: $version"
fi

if command -v dpkg >/dev/null 2>&1; then
  arch=$(dpkg --print-architecture)
else
  case "$(uname -m)" in
    x86_64) arch=amd64 ;;
    aarch64|arm64) arch=arm64 ;;
    *) die "unsupported architecture: $(uname -m)" ;;
  esac
fi

if [[ -z "$bin_dir" ]]; then
  command -v cargo >/dev/null 2>&1 || die "cargo is required to build Albumen"
  echo "build-deb.sh: building albumen, albumen-mcp, and albumen-receive" >&2
  (cd "$root" && cargo build --release --locked -p albumen -p albumen-mcp -p albumen-receive)
  bin_dir="$root/target/release"
fi
for name in albumen albumen-mcp albumen-receive; do
  [[ -f "$bin_dir/$name" ]] || die "missing binary: $bin_dir/$name"
done

pkg="$root/packaging/debian"
stage=$(mktemp -d "${TMPDIR:-/tmp}/albumen-deb.XXXXXX")
trap 'rm -rf "$stage"' EXIT

install -d "$stage/DEBIAN" "$stage/usr/bin" "$stage/usr/lib/albumen" \
  "$stage/usr/lib/systemd/system" "$stage/etc/albumen" "$stage/usr/share/doc/albumen"
for name in albumen albumen-mcp albumen-receive; do
  install -m 0755 "$bin_dir/$name" "$stage/usr/bin/$name"
done
install -m 0755 "$pkg/albumen-library-server" "$stage/usr/lib/albumen/albumen-library-server"
install -m 0644 "$pkg/albumen.service" "$stage/usr/lib/systemd/system/albumen.service"
install -m 0755 "$pkg/albumen-scrub" "$stage/usr/lib/albumen/albumen-scrub"
install -m 0644 "$pkg/albumen-scrub.service" "$stage/usr/lib/systemd/system/albumen-scrub.service"
install -m 0644 "$pkg/albumen-scrub.timer" "$stage/usr/lib/systemd/system/albumen-scrub.timer"
install -m 0644 "$pkg/albumen.env" "$stage/etc/albumen/albumen.env"
install -m 0644 "$root/LICENSE" "$stage/usr/share/doc/albumen/copyright"
install -m 0644 "$pkg/conffiles" "$stage/DEBIAN/conffiles"
for script in postinst prerm postrm; do
  install -m 0755 "$pkg/$script" "$stage/DEBIAN/$script"
done

installed_size=$(du -sk "$stage" | cut -f1)
cat >"$stage/DEBIAN/control" <<EOF
Package: albumen
Version: $version
Architecture: $arch
Maintainer: Jay Strickland <jay-the-maker@users.noreply.github.com>
Section: graphics
Priority: optional
Depends: libc6, adduser
Recommends: ffmpeg, avahi-daemon, avahi-utils
Installed-Size: $installed_size
Homepage: https://github.com/jay-the-maker/albumen
Description: Photo library served to phones on the local network
 Albumen installs albumen, albumen-mcp, and albumen-receive, and a systemd
 service that serves the photo library to a paired iPhone over the local
 network or a private VPN. Originals stay in the folder named by
 ALBUMEN_LIBRARY in /etc/albumen/albumen.env. Catalogs, thumbnails, and
 pairing records stay in /var/lib/albumen.
EOF

mkdir -p "$out_dir"
deb="$out_dir/albumen_${version}_${arch}.deb"
dpkg-deb --build --root-owner-group "$stage" "$deb" >/dev/null
(cd "$out_dir" && sha256sum "$(basename "$deb")" >"$(basename "$deb").sha256")
dpkg-deb --contents "$deb"
echo "build-deb.sh: wrote $deb"
