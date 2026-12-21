#!/usr/bin/env bash
# Prove a library snapshot stays bit-exact after Albumen adds files and
# reads the tree. On ZFS this takes `zfs snapshot` and reads `zfs diff`.
# On Btrfs this takes `btrfs subvolume snapshot -r`. On any other filesystem
# the same SHA-256 inventory runs against a portable directory tree.
#
# Usage:
#   bash scripts/check-snapshot-invariance.sh
#   bash scripts/check-snapshot-invariance.sh /path/to/library
#
# ALBUMEN_HOME, when set, must sit outside the library. The default is a
# temporary directory. Originals are never rewritten.
set -euo pipefail

root=$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)
library_arg=${1:-}
work=$(mktemp -d)
cleanup() {
  local status=$?
  if [[ -n "${portable_library:-}" && -d "${portable_library}" ]]; then
    chmod -R u+w "${portable_library}" 2>/dev/null || true
  fi
  rm -rf "$work"
  exit "$status"
}
trap cleanup EXIT

albumen_bin() {
  if [[ -n "${ALBUMEN_BIN:-}" && -x "${ALBUMEN_BIN}" ]]; then
    printf '%s\n' "$ALBUMEN_BIN"
    return
  fi
  if [[ -x "${root}/target/debug/albumen" ]]; then
    printf '%s\n' "${root}/target/debug/albumen"
    return
  fi
  if [[ -x "${root}/target/release/albumen" ]]; then
    printf '%s\n' "${root}/target/release/albumen"
    return
  fi
  if command -v albumen >/dev/null 2>&1; then
    command -v albumen
    return
  fi
  (cd "$root" && cargo build -q -p albumen --locked)
  printf '%s\n' "${root}/target/debug/albumen"
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

inventory() {
  local tree=$1
  local out=$2
  : >"$out"
  if [[ ! -d "$tree" ]]; then
    echo "library is not a directory: $tree" >&2
    return 1
  fi
  # Relative path, inode, byte length, mtime seconds, SHA-256.
  find "$tree" -type f -print | LC_ALL=C sort | while IFS= read -r path; do
    rel=${path#"$tree"/}
    inode=$(stat -c '%i' "$path" 2>/dev/null || stat -f '%i' "$path")
    bytes=$(stat -c '%s' "$path" 2>/dev/null || stat -f '%z' "$path")
    mtime=$(stat -c '%Y' "$path" 2>/dev/null || stat -f '%m' "$path")
    hash=$(sha256_file "$path")
    printf '%s\t%s\t%s\t%s\t%s\n' "$rel" "$inode" "$bytes" "$mtime" "$hash"
  done >>"$out"
}

assert_originals_match() {
  local before=$1
  local after=$2
  local rel inode bytes mtime hash now
  while IFS=$'\t' read -r rel inode bytes mtime hash; do
    now=$(awk -F '\t' -v rel="$rel" '$1 == rel { print; exit }' "$after")
    if [[ -z "$now" ]]; then
      echo "stored original missing after the check: $rel" >&2
      return 1
    fi
    local now_inode now_bytes now_mtime now_hash
    IFS=$'\t' read -r _ now_inode now_bytes now_mtime now_hash <<<"$now"
    if [[ "$now_inode" != "$inode" || "$now_bytes" != "$bytes" || "$now_mtime" != "$mtime" || "$now_hash" != "$hash" ]]; then
      echo "stored original changed: $rel" >&2
      echo "  before: inode=$inode bytes=$bytes mtime=$mtime sha256=$hash" >&2
      echo "  after:  inode=$now_inode bytes=$now_bytes mtime=$now_mtime sha256=$now_hash" >&2
      return 1
    fi
  done <"$before"
}

fstype_of() {
  local path=$1
  df -T "$path" 2>/dev/null | awk 'NR == 2 { print $2 }'
}

zfs_dataset_of() {
  local path=$1
  if ! command -v zfs >/dev/null 2>&1; then
    return 1
  fi
  zfs list -H -o name,mountpoint 2>/dev/null | awk -v path="$path" '
    $2 != "none" && $2 != "-" && (path == $2 || index(path, $2 "/") == 1) {
      if (length($2) > length(best)) {
        best = $2
        name = $1
      }
    }
    END { if (name != "") print name }
  '
}

btrfs_subvol_of() {
  local path=$1
  if ! command -v btrfs >/dev/null 2>&1; then
    return 1
  fi
  if [[ "$(fstype_of "$path")" != "btrfs" ]]; then
    return 1
  fi
  btrfs subvolume show "$path" >/dev/null 2>&1
}

plant_library() {
  local library=$1
  mkdir -p "${library}/2024/2024-06-01"
  printf 'synthetic-original-keep' >"${library}/2024/2024-06-01/IMG_KEEP.jpg"
  printf 'synthetic-sidecar-note' >"${library}/2024/2024-06-01/NOTE.txt"
}

exercise() {
  local library=$1
  local home=$2
  local bin=$3
  mkdir -p "$home"
  ALBUMEN_HOME="$home" "$bin" scan "$library" --manifest "${home}/scan.jsonl" >/dev/null
  ALBUMEN_HOME="$home" "$bin" manifest "$library" --out "${home}/SHA256SUMS" >/dev/null
  ALBUMEN_HOME="$home" "$bin" scrub "$library" --manifest "${home}/SHA256SUMS" --report-dir "${home}/scrub" >/dev/null
  ALBUMEN_HOME="$home" "$bin" ledger --library "$library" >/dev/null
  # Append a new original beside the stored files. Existing bytes stay.
  if [[ ! -e "${library}/2021/2021-06-15/IMG_NEW.jpg" ]]; then
    mkdir -p "${library}/2021/2021-06-15"
    printf 'synthetic-received-original' >"${library}/2021/2021-06-15/IMG_NEW.jpg"
  fi
}

compare_snapshot_hashes() {
  local snapshot_tree=$1
  local live_tree=$2
  local before=$3
  local rel inode bytes mtime hash snap_hash live_hash
  while IFS=$'\t' read -r rel inode bytes mtime hash; do
    if [[ ! -f "${snapshot_tree}/${rel}" ]]; then
      echo "snapshot is missing original: $rel" >&2
      return 1
    fi
    if [[ ! -f "${live_tree}/${rel}" ]]; then
      echo "live library is missing original: $rel" >&2
      return 1
    fi
    snap_hash=$(sha256_file "${snapshot_tree}/${rel}")
    live_hash=$(sha256_file "${live_tree}/${rel}")
    if [[ "$snap_hash" != "$hash" || "$live_hash" != "$hash" ]]; then
      echo "snapshot SHA-256 does not match stored original: $rel" >&2
      return 1
    fi
  done <"$before"
}

run_zfs() {
  local library=$1
  local dataset=$2
  local home=$3
  local bin=$4
  local snap_name="albumen-inv-$$"
  local snap="${dataset}@${snap_name}"
  local snap_tree
  zfs snapshot "$snap"
  snap_tree=$(zfs get -H -o value mountpoint "$dataset")
  if [[ -d "${snap_tree}/.zfs/snapshot/${snap_name}" ]]; then
    snap_tree="${snap_tree}/.zfs/snapshot/${snap_name}"
    local prefix=${library#"$(zfs get -H -o value mountpoint "$dataset")"}
    prefix=${prefix#/}
    if [[ -n "$prefix" ]]; then
      snap_tree="${snap_tree}/${prefix}"
    fi
  fi
  inventory "$library" "${work}/before.txt"
  exercise "$library" "$home" "$bin"
  inventory "$library" "${work}/after.txt"
  assert_originals_match "${work}/before.txt" "${work}/after.txt"
  compare_snapshot_hashes "$snap_tree" "$library" "${work}/before.txt"
  local diff
  diff=$(zfs diff -H "$snap" "$dataset" || true)
  if printf '%s\n' "$diff" | awk '$1 == "M" { found = 1 } END { exit found ? 0 : 1 }'; then
    echo "zfs diff reported a modified stored original" >&2
    printf '%s\n' "$diff" >&2
    zfs destroy "$snap" || true
    return 1
  fi
  zfs destroy "$snap"
  echo "ZFS snapshot originals match the stored files ($dataset)"
}

run_btrfs() {
  local library=$1
  local home=$2
  local bin=$3
  local snap="${work}/btrfs-snap"
  inventory "$library" "${work}/before.txt"
  btrfs subvolume snapshot -r "$library" "$snap"
  exercise "$library" "$home" "$bin"
  inventory "$library" "${work}/after.txt"
  assert_originals_match "${work}/before.txt" "${work}/after.txt"
  compare_snapshot_hashes "$snap" "$library" "${work}/before.txt"
  echo "Btrfs snapshot originals match the stored files ($library)"
}

run_portable() {
  local library=$1
  local home=$2
  local bin=$3
  inventory "$library" "${work}/before.txt"
  exercise "$library" "$home" "$bin"
  inventory "$library" "${work}/after.txt"
  assert_originals_match "${work}/before.txt" "${work}/after.txt"
  echo "portable directory-tree originals match the stored files ($library)"
}

bin=$(albumen_bin)
home=${ALBUMEN_HOME:-"${work}/home"}
mkdir -p "$home"

if [[ -n "$library_arg" ]]; then
  library=$(CDPATH='' cd -- "$library_arg" && pwd)
else
  portable_library="${work}/library"
  mkdir -p "$portable_library"
  plant_library "$portable_library"
  library=$portable_library
fi

case "$home" in
  "$library"|"$library"/*)
    echo "ALBUMEN_HOME must sit outside the library" >&2
    exit 1
    ;;
esac

fs=$(fstype_of "$library" || true)
dataset=$(zfs_dataset_of "$library" || true)

if [[ -n "$dataset" && "$fs" == "zfs" ]]; then
  run_zfs "$library" "$dataset" "$home" "$bin"
elif btrfs_subvol_of "$library"; then
  run_btrfs "$library" "$home" "$bin"
else
  run_portable "$library" "$home" "$bin"
fi
