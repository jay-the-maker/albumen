#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Build a standard apt repository from one or more Albumen .deb files.
#
# The repository has the layout apt expects:
#   pool/main/a/albumen/albumen_<version>_<arch>.deb
#   dists/<suite>/main/binary-<arch>/Packages and Packages.gz
#   dists/<suite>/Release, Release.gpg, and InRelease (signed with GPG)
#   albumen-archive-keyring.gpg and albumen-archive-keyring.asc (public key)
#
# Usage:
#   bash scripts/build-apt-repo.sh --out DIR --key KEYID [--suite stable]
#        [--existing DIR] [--unsigned] DEB [DEB...]
#
#   --out DIR       Write the repository to DIR (created if missing).
#   --key KEYID     GPG key (fingerprint, key id, or email) that signs Release.
#                   The secret key must be in the keyring GNUPGHOME points to.
#   --suite NAME    Suite name (default: stable).
#   --existing DIR  Start from an earlier copy of the repository, so packages
#                   from earlier releases stay available.
#   --unsigned      Build the indexes without signing. Only for local checks;
#                   apt refuses an unsigned repository unless told otherwise.
#
# The passphrase of a protected key is read from ALBUMEN_APT_KEY_PASSPHRASE
# when that variable is set. The script never creates a key.
set -euo pipefail

die() { echo "build-apt-repo.sh: $*" >&2; exit 1; }

out=""
key=""
suite="stable"
existing=""
unsigned=no
debs=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --out) [[ $# -ge 2 ]] || die "--out needs a directory"; out=$2; shift 2 ;;
    --key) [[ $# -ge 2 ]] || die "--key needs a key id"; key=$2; shift 2 ;;
    --suite) [[ $# -ge 2 ]] || die "--suite needs a name"; suite=$2; shift 2 ;;
    --existing) [[ $# -ge 2 ]] || die "--existing needs a directory"; existing=$2; shift 2 ;;
    --unsigned) unsigned=yes; shift ;;
    -h|--help) sed -n '5,22p' "$0"; exit 0 ;;
    -*) die "unknown argument: $1" ;;
    *) debs+=("$1"); shift ;;
  esac
done

[[ -n "$out" ]] || die "--out is required"
[[ ${#debs[@]} -gt 0 ]] || die "give at least one .deb"
if [[ "$unsigned" = no && -z "$key" ]]; then
  die "--key is required (or pass --unsigned for a local check)"
fi
[[ "$suite" =~ ^[a-z0-9][a-z0-9.-]*$ ]] || die "invalid suite name: $suite"

for tool in dpkg-deb dpkg-scanpackages apt-ftparchive gzip; do
  command -v "$tool" >/dev/null 2>&1 || die "$tool is required (packages dpkg-dev and apt-utils)"
done
if [[ "$unsigned" = no ]]; then
  command -v gpg >/dev/null 2>&1 || die "gpg is required (package gnupg)"
  gpg --batch --list-secret-keys "$key" >/dev/null 2>&1 || die "no secret key for $key in the GPG keyring"
fi

mkdir -p "$out"
out="$(cd "$out" && pwd)"
if [[ -n "$existing" ]]; then
  [[ -d "$existing" ]] || die "--existing directory not found: $existing"
  existing="$(cd "$existing" && pwd)"
  if [[ "$existing" != "$out" ]]; then
    cp -a "$existing/." "$out/"
  fi
fi

pool="$out/pool/main/a/albumen"
mkdir -p "$pool"
for deb in "${debs[@]}"; do
  [[ -f "$deb" ]] || die "not a file: $deb"
  name=$(dpkg-deb --field "$deb" Package) || die "not a .deb: $deb"
  [[ "$name" = albumen ]] || die "$deb is package $name, not albumen"
  version=$(dpkg-deb --field "$deb" Version)
  arch=$(dpkg-deb --field "$deb" Architecture)
  [[ "$arch" != all ]] || arch=all
  target="$pool/albumen_${version}_${arch}.deb"
  if [[ -f "$target" ]] && ! cmp -s "$deb" "$target"; then
    die "$target already exists with different contents; publish a higher version instead"
  fi
  cp "$deb" "$target"
done

# Index every architecture present in the pool.
mapfile -t archs < <(for f in "$pool"/*.deb; do dpkg-deb --field "$f" Architecture; done | sort -u)
[[ ${#archs[@]} -gt 0 ]] || die "the pool is empty"

dists="$out/dists/$suite"
rm -rf "$dists"
for arch in "${archs[@]}"; do
  [[ "$arch" = all ]] && continue
  dir="$dists/main/binary-$arch"
  mkdir -p "$dir"
  (cd "$out" && dpkg-scanpackages --multiversion --arch "$arch" pool/main /dev/null > "dists/$suite/main/binary-$arch/Packages" 2>/dev/null)
  gzip -9 -n -k -f "$dir/Packages"
done

arches_line=""
for arch in "${archs[@]}"; do
  [[ "$arch" = all ]] && continue
  arches_line="$arches_line $arch"
done
arches_line="${arches_line# }"

conf=$(mktemp "${TMPDIR:-/tmp}/albumen-apt-release.XXXXXX")
trap 'rm -f "$conf"' EXIT
cat >"$conf" <<EOF
APT::FTPArchive::Release::Origin "Albumen";
APT::FTPArchive::Release::Label "Albumen";
APT::FTPArchive::Release::Suite "$suite";
APT::FTPArchive::Release::Codename "$suite";
APT::FTPArchive::Release::Architectures "$arches_line";
APT::FTPArchive::Release::Components "main";
APT::FTPArchive::Release::Description "Albumen apt repository";
EOF
(cd "$dists" && apt-ftparchive -c "$conf" release . > Release)

if [[ "$unsigned" = no ]]; then
  pass_args=()
  if [[ -n "${ALBUMEN_APT_KEY_PASSPHRASE:-}" ]]; then
    pass_args=(--pinentry-mode loopback --passphrase-fd 0)
  fi
  sign() {
    if [[ ${#pass_args[@]} -gt 0 ]]; then
      printf '%s' "$ALBUMEN_APT_KEY_PASSPHRASE" | gpg --batch --yes "${pass_args[@]}" --local-user "$key" "$@"
    else
      gpg --batch --yes --local-user "$key" "$@"
    fi
  }
  sign --detach-sign --armor --output "$dists/Release.gpg" "$dists/Release"
  sign --clearsign --output "$dists/InRelease" "$dists/Release"
  gpg --batch --yes --export "$key" > "$out/albumen-archive-keyring.gpg"
  gpg --batch --yes --armor --export "$key" > "$out/albumen-archive-keyring.asc"
  # Verify what was written, so a bad signature never leaves the build.
  gpg --batch --verify "$dists/Release.gpg" "$dists/Release" >/dev/null 2>&1 || die "Release.gpg does not verify"
  gpg --batch --verify "$dists/InRelease" >/dev/null 2>&1 || die "InRelease does not verify"
  echo "build-apt-repo.sh: signed $suite with $key"
else
  echo "build-apt-repo.sh: UNSIGNED repository (local checks only)"
fi

echo "build-apt-repo.sh: architectures: $arches_line"
(cd "$out" && find . -type f | sort)
echo "APT_REPO_BUILT $out"
