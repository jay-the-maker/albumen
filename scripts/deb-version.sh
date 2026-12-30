#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Print the Debian package version for an Albumen release.
#
# Each release tag vX.Y.Z becomes the Debian version X.Y.Z, so every release
# gets a version that apt orders after the one before it. A prerelease tag
# such as v0.2.0-rc.1 becomes 0.2.0~rc.1, which apt orders before 0.2.0.
#
# Usage:
#   bash scripts/deb-version.sh v0.2.0          print 0.2.0
#   bash scripts/deb-version.sh --check v0.2.0 PREV
#       print the version, and fail unless it is newer than PREV
#       (PREV may be a tag such as v0.1.1 or a Debian version)
set -euo pipefail

die() { echo "deb-version.sh: $*" >&2; exit 1; }

check=no
if [[ "${1:-}" = --check ]]; then check=yes; shift; fi
[[ $# -ge 1 ]] || die "give a release tag, for example v0.2.0"
tag=$1
prev=${2:-}

to_deb() {
  local t=${1#v}
  # vX.Y.Z or vX.Y.Z-suffix
  [[ "$t" =~ ^[0-9]+(\.[0-9]+)*([~-][0-9A-Za-z.~]+)?$ ]] || die "not a release tag of the form vX.Y.Z: $1"
  if [[ "$t" == *-* && "$t" != *~* ]]; then
    t="${t%%-*}~${t#*-}"
  fi
  printf '%s\n' "$t"
}

version=$(to_deb "$tag")
if [[ "$check" = yes ]]; then
  [[ -n "$prev" ]] || die "--check needs the previous version"
  prev_deb=$(to_deb "$prev")
  if ! dpkg --compare-versions "$version" gt "$prev_deb"; then
    die "release $tag ($version) is not newer than $prev ($prev_deb)"
  fi
  echo "deb-version.sh: $version is newer than $prev_deb" >&2
fi
printf '%s\n' "$version"
