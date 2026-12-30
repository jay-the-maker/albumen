#!/usr/bin/env bash
# Install one ExifTool release and refuse a tarball whose SHA-256 does not match.
#
# The 12.76 tarball that generated the fixture bytes is no longer published
# (exiftool.org and SourceForge both return 404). The comparison gate pins
# ExifTool 13.59 and uses that same binary on the source and the copy.
# Fixture bytes are not regenerated.
#
# The primary source is the GitHub tag archive. Its SHA-256 differs from the
# SourceForge release tarball. SourceForge and the archive.org snapshot of
# that release tarball stay as fallbacks, each checked against its own pin.
#
# Prints the directory that contains the exiftool executable. In GitHub Actions
# that directory is also appended to GITHUB_PATH.
set -euo pipefail

check_sha256() {
  local sum="$1"
  local file="$2"
  if command -v sha256sum >/dev/null 2>&1; then
    echo "${sum}  ${file}" | sha256sum -c - >&2
  elif command -v shasum >/dev/null 2>&1; then
    echo "${sum}  ${file}" | shasum -a 256 -c - >&2
  else
    echo "sha256sum or shasum is required" >&2
    exit 1
  fi
}

sha256_ok() {
  local sum="$1"
  local file="$2"
  if command -v sha256sum >/dev/null 2>&1; then
    echo "${sum}  ${file}" | sha256sum -c - >/dev/null 2>&1
  else
    echo "${sum}  ${file}" | shasum -a 256 -c - >/dev/null 2>&1
  fi
}

cached_tarball_ok() {
  local file="$1"
  [[ -f "$file" ]] || return 1
  sha256_ok "$GITHUB_SHA256" "$file" || sha256_ok "$RELEASE_SHA256" "$file"
}

VERSION="13.59"
# GitHub archive of tag 13.59. Computed from
# https://github.com/exiftool/exiftool/archive/refs/tags/13.59.tar.gz
GITHUB_SHA256="87d3317882fdae9cb4dcfe57a96a378d0132ffc02c731315bf128b19ddcf7aac"
GITHUB_URL="https://github.com/exiftool/exiftool/archive/refs/tags/${VERSION}.tar.gz"
# SourceForge Image-ExifTool release tarball, and the archive.org copy of
# those same bytes.
RELEASE_SHA256="668ea3acececb7235fbd0f4900e72d5f12c9b07e5c778fd36cb1e9b5828fd65a"
URL="https://downloads.sourceforge.net/project/exiftool/Image-ExifTool-${VERSION}.tar.gz"
FALLBACK_URL="https://web.archive.org/web/20260529235318id_/https://exiftool.org/Image-ExifTool-${VERSION}.tar.gz"
CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/albumen"
ROOT="${CACHE}/Image-ExifTool-${VERSION}"
GITHUB_ROOT="${CACHE}/exiftool-${VERSION}"
TARBALL="${CACHE}/Image-ExifTool-${VERSION}.tar.gz"

if ! command -v perl >/dev/null 2>&1; then
  echo "perl is required to run ExifTool ${VERSION}" >&2
  exit 1
fi

mkdir -p "$CACHE"

if ! cached_tarball_ok "$TARBALL"; then
  # A mirror can drop the TLS stream mid-body, or serve a different file.
  # The SHA-256 for that source still refuses a partial or replaced tarball.
  downloaded=0
  # url and the SHA-256 that source is pinned to.
  sources=(
    "$GITHUB_URL" "$GITHUB_SHA256"
    "$URL" "$RELEASE_SHA256"
    "$FALLBACK_URL" "$RELEASE_SHA256"
  )
  i=0
  while [[ "$i" -lt "${#sources[@]}" ]]; do
    url="${sources[$i]}"
    sum="${sources[$((i + 1))]}"
    i=$((i + 2))
    for _ in 1 2 3 4 5; do
      if curl -fsSL -o "${TARBALL}.partial" "$url" && sha256_ok "$sum" "${TARBALL}.partial"; then
        downloaded=1
        break
      fi
      rm -f "${TARBALL}.partial"
      sleep 2
    done
    if [[ "$downloaded" -eq 1 ]]; then
      break
    fi
  done
  if [[ "$downloaded" -ne 1 ]]; then
    echo "ExifTool download failed: ${GITHUB_URL}" >&2
    exit 1
  fi
  mv "${TARBALL}.partial" "$TARBALL"
fi

# Check the tarball again immediately before extracting so a replaced cache
# file cannot be unpacked.
if sha256_ok "$GITHUB_SHA256" "$TARBALL"; then
  :
elif sha256_ok "$RELEASE_SHA256" "$TARBALL"; then
  :
else
  echo "ExifTool tarball SHA-256 does not match a pinned 13.59 archive" >&2
  exit 1
fi

place_root() {
  rm -rf "$ROOT" "$GITHUB_ROOT"
  tar -xzf "$TARBALL" -C "$CACHE"
  if [[ -f "${GITHUB_ROOT}/exiftool" && ! -f "${ROOT}/exiftool" ]]; then
    mv "$GITHUB_ROOT" "$ROOT"
  fi
  if [[ ! -f "${ROOT}/exiftool" ]]; then
    echo "ExifTool ${VERSION} archive did not contain exiftool" >&2
    exit 1
  fi
}

windows_perl=0
case "${OS_NAME:-$(uname -s)}" in
  MINGW*|MSYS*|CYGWIN*) windows_perl=1 ;;
esac

if [[ "$windows_perl" -eq 1 ]]; then
  if [[ ! -f "${ROOT}/exiftool" ]] || [[ "$(perl "${ROOT}/exiftool" -ver 2>/dev/null || true)" != "$VERSION" ]]; then
    place_root
  fi
  # Rust resolves a bare name only as name.exe. exiftool.cmd is the
  # file that lookup can see, and it runs the pinned script with perl.
  cat > "${ROOT}/exiftool.cmd" <<'EOF'
@echo off
perl "%~dp0exiftool" %*
EOF
  actual="$(perl "${ROOT}/exiftool" -ver)"
else
  if [[ ! -x "${ROOT}/exiftool" ]] || [[ "$("${ROOT}/exiftool" -ver 2>/dev/null || true)" != "$VERSION" ]]; then
    place_root
  fi
  actual="$("${ROOT}/exiftool" -ver)"
fi
if [[ "$actual" != "$VERSION" ]]; then
  echo "exiftool reported ${actual}, expected ${VERSION}" >&2
  exit 1
fi

if [[ -n "${GITHUB_PATH:-}" ]]; then
  if command -v cygpath >/dev/null 2>&1; then
    cygpath -w "$ROOT" >>"$GITHUB_PATH"
  else
    echo "$ROOT" >>"$GITHUB_PATH"
  fi
fi

printf '%s\n' "$ROOT"
