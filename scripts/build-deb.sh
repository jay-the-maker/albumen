#!/usr/bin/env bash
# Build a Debian/Ubuntu package for the Albumen library browser.
# Photo folders are only read. Albumen state stays in /var/lib/albumen.
set -euo pipefail

usage() {
  cat <<'EOF'
Usage:
  bash scripts/build-deb.sh [--binary PATH]

  --binary PATH   Use an already built albumen binary instead of compiling.
EOF
}

die() {
  echo "build-deb.sh: $*" >&2
  exit 1
}

script_dir() {
  CDPATH='' cd -- "$(dirname -- "$0")" && pwd
}

repo_root() {
  CDPATH='' cd -- "$(script_dir)/.." && pwd
}

package_version() {
  local root=$1
  local version
  version=$(awk -F'"' '/^version = / { print $2; exit }' "${root}/cli/Cargo.toml")
  [[ -n "$version" ]] || die "could not read the albumen version from cli/Cargo.toml"
  printf '%s\n' "$version"
}

package_arch() {
  if command -v dpkg >/dev/null 2>&1; then
    dpkg --print-architecture
    return
  fi
  case "$(uname -m)" in
    x86_64) printf 'amd64\n' ;;
    aarch64 | arm64) printf 'arm64\n' ;;
    *) die "unsupported architecture: $(uname -m)" ;;
  esac
}

find_or_build_binary() {
  local root=$1
  local given=$2
  if [[ -n "$given" ]]; then
    [[ -x "$given" ]] || die "binary is not executable: ${given}"
    printf '%s\n' "$given"
    return
  fi
  command -v cargo >/dev/null 2>&1 || die "cargo is required to build albumen"
  echo "build-deb.sh: building albumen" >&2
  (cd "$root" && cargo build --release --locked -p albumen)
  [[ -x "${root}/target/release/albumen" ]] || die "release binary was not produced"
  printf '%s\n' "${root}/target/release/albumen"
}

main() {
  local binary=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --binary)
        [[ $# -ge 2 ]] || die "--binary needs a path"
        binary=$2
        shift 2
        ;;
      -h | --help)
        usage
        exit 0
        ;;
      *)
        usage >&2
        die "unknown argument: $1"
        ;;
    esac
  done

  command -v dpkg-deb >/dev/null 2>&1 || die "dpkg-deb is required"

  local root version arch stage deb
  root=$(repo_root)
  version=$(package_version "$root")
  arch=$(package_arch)
  binary=$(find_or_build_binary "$root" "$binary")

  mkdir -p "${root}/dist"
  stage=$(mktemp -d "${TMPDIR:-/tmp}/albumen-deb.XXXXXX")
  trap 'rm -rf "${stage:-}"' EXIT

  install -d \
    "${stage}/DEBIAN" \
    "${stage}/usr/bin" \
    "${stage}/lib/systemd/system" \
    "${stage}/usr/lib/albumen" \
    "${stage}/etc/albumen" \
    "${stage}/etc/avahi/services" \
    "${stage}/etc/ufw/applications.d"

  install -m 0755 "$binary" "${stage}/usr/bin/albumen"
  install -m 0644 "${root}/packaging/debian/albumen.service" \
    "${stage}/lib/systemd/system/albumen.service"
  install -m 0644 "${root}/packaging/debian/albumen-scrub.service" \
    "${stage}/lib/systemd/system/albumen-scrub.service"
  install -m 0644 "${root}/packaging/debian/albumen-scrub.timer" \
    "${stage}/lib/systemd/system/albumen-scrub.timer"
  install -m 0755 "${root}/packaging/debian/albumen-scrub" \
    "${stage}/usr/lib/albumen/albumen-scrub"
  install -m 0644 "${root}/packaging/debian/albumen.env" \
    "${stage}/etc/albumen/albumen.env"
  install -m 0644 "${root}/packaging/debian/albumen.avahi.service" \
    "${stage}/etc/avahi/services/albumen.service"
  install -m 0644 "${root}/packaging/debian/ufw-albumen" \
    "${stage}/etc/ufw/applications.d/albumen"
  install -m 0644 "${root}/packaging/debian/conffiles" "${stage}/DEBIAN/conffiles"
  install -m 0755 "${root}/packaging/debian/postinst" "${stage}/DEBIAN/postinst"
  install -m 0755 "${root}/packaging/debian/prerm" "${stage}/DEBIAN/prerm"
  install -m 0755 "${root}/packaging/debian/postrm" "${stage}/DEBIAN/postrm"

  cat >"${stage}/DEBIAN/control" <<EOF
Package: albumen
Version: ${version}
Architecture: ${arch}
Maintainer: Jay Strickland <jay-the-maker@users.noreply.github.com>
Section: graphics
Priority: optional
Depends: libc6
Recommends: avahi-daemon
Description: Read-only photo library browser
 Albumen serves the photo library on this machine. Originals stay in the
 folder you choose. Catalogs, thumbnails, and other Albumen state stay in
 /var/lib/albumen.
EOF

  deb="${root}/dist/albumen_${version}_${arch}.deb"
  dpkg-deb --build --root-owner-group "$stage" "$deb"
  dpkg-deb --info "$deb"
  dpkg-deb --contents "$deb"
  echo "build-deb.sh: wrote ${deb}"
}

main "$@"
