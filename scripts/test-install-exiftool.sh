#!/usr/bin/env bash
# Prove scripts/install-exiftool.sh downloads ExifTool 13.59, checks the
# pinned SHA-256, and installs a binary that reports that version.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
INSTALL="${ROOT}/scripts/install-exiftool.sh"
GITHUB_SHA256="87d3317882fdae9cb4dcfe57a96a378d0132ffc02c731315bf128b19ddcf7aac"
RELEASE_SHA256="668ea3acececb7235fbd0f4900e72d5f12c9b07e5c778fd36cb1e9b5828fd65a"
VERSION="13.59"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

file_sha256() {
  local file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file" | awk '{print $1}'
  else
    shasum -a 256 "$file" | awk '{print $1}'
  fi
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export XDG_CACHE_HOME="${work}/cache"
tarball="${XDG_CACHE_HOME}/albumen/Image-ExifTool-${VERSION}.tar.gz"

installed="$(bash "$INSTALL")"
[[ -n "$installed" ]] || fail "installer printed no directory"
[[ -f "${installed}/exiftool" ]] || fail "installed directory has no exiftool"
actual="$(perl "${installed}/exiftool" -ver)"
[[ "$actual" == "$VERSION" ]] || fail "exiftool reported ${actual}, expected ${VERSION}"
[[ -f "$tarball" ]] || fail "installer did not cache the tarball"

sum="$(file_sha256 "$tarball")"
if [[ "$sum" != "$GITHUB_SHA256" && "$sum" != "$RELEASE_SHA256" ]]; then
  fail "cached tarball SHA-256 ${sum} matches neither pinned 13.59 archive"
fi

# The GitHub tag archive is the primary source. When that URL answers, the
# cached bytes have to be that archive, not an unpinned download.
github_code="$(curl -sL -o /dev/null -w '%{http_code}' --max-time 30 \
  "https://github.com/exiftool/exiftool/archive/refs/tags/${VERSION}.tar.gz" || true)"
if [[ "$github_code" == "200" && "$sum" != "$GITHUB_SHA256" ]]; then
  fail "GitHub tag archive returned 200, but the cache is not the pinned GitHub tarball"
fi

# A replaced cache file must not be reused. The installer downloads again
# and the replacement has to match a pinned archive.
printf 'replaced\n' >"$tarball"
installed_again="$(bash "$INSTALL")"
[[ "$installed_again" == "$installed" ]] || fail "reinstall printed ${installed_again}, expected ${installed}"
sum_again="$(file_sha256 "$tarball")"
if [[ "$sum_again" != "$GITHUB_SHA256" && "$sum_again" != "$RELEASE_SHA256" ]]; then
  fail "reinstall cached SHA-256 ${sum_again} matches neither pinned 13.59 archive"
fi
actual_again="$(perl "${installed_again}/exiftool" -ver)"
[[ "$actual_again" == "$VERSION" ]] || fail "reinstall reported ${actual_again}, expected ${VERSION}"

echo "PASS: ExifTool ${VERSION} downloaded, SHA-256 ${sum_again} verified, installed at ${installed_again}"
