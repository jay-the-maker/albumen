#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Persistent development workspace for fast incremental Albumen builds.
#
#   scripts/dev-workspace.sh prepare [ref]   create or update the long-lived worktree (default: HEAD of this repo)
#   scripts/dev-workspace.sh env            print shell exports for the shared caches
#   scripts/dev-workspace.sh status         show paths, sizes and free disk space
#   scripts/dev-workspace.sh clean          trim caches to the size cap and keep the disk at least 50 GB free
#   scripts/dev-workspace.sh measure        time a cold and a warm Mac + iPhone build in the workspace
#
# Layout under ${ALBUMEN_RUNS:-$HOME/albumen/runs}/dev-cache:
#   repo.git      a bare mirror used only to host the worktree, so no other checkout is modified
#   worktree/     the one long-lived worktree
#   cargo-target/ shared CARGO_TARGET_DIR
#   DerivedData/  shared Xcode DerivedData
#   swift/        shared SwiftPM scratch path
#
# Size cap: ALBUMEN_DEV_CACHE_CAP_GB (default 40). Free-space floor: ALBUMEN_MIN_FREE_GB (default 50).
# clean removes only build caches inside dev-cache. It never touches sources, originals or libraries.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${ALBUMEN_RUNS:-$HOME/albumen/runs}"
CACHE="${ALBUMEN_DEV_CACHE:-$RUNS/dev-cache}"
MIRROR="$CACHE/repo.git"
WORKTREE="$CACHE/worktree"
CAP_GB="${ALBUMEN_DEV_CACHE_CAP_GB:-40}"
MIN_FREE_GB="${ALBUMEN_MIN_FREE_GB:-50}"

free_gb() { df -Pk "$RUNS" | awk 'NR==2 {printf "%d", $4/1024/1024}'; }
size_kb() { if [[ -e "$1" ]]; then du -sk "$1" | awk '{print $1}'; else echo 0; fi; }

ensure_space_before_growth() {
  local free; free="$(free_gb)"
  if (( free < MIN_FREE_GB )); then
    echo "Only ${free} GB free; trimming the dev cache before building." >&2
    clean_cache
    free="$(free_gb)"
    if (( free < MIN_FREE_GB )); then
      echo "Still only ${free} GB free after trimming the dev cache; need at least ${MIN_FREE_GB} GB." >&2
      exit 1
    fi
  fi
}

prepare() {
  local ref="${1:-HEAD}"
  local sha
  sha="$(git -C "$ROOT" rev-parse --verify "$ref^{commit}")"
  mkdir -p "$CACHE"
  if [[ ! -d "$MIRROR" ]]; then
    git clone -q --bare "$ROOT" "$MIRROR"
    git -C "$MIRROR" remote set-url origin "$(git -C "$ROOT" remote get-url origin 2>/dev/null || echo "$ROOT")"
  fi
  # Bring the commit (and any uncommitted tracked changes are refused) into the mirror.
  if [[ -n "$(git -C "$ROOT" status --porcelain --untracked-files=no)" ]]; then
    echo "This checkout has uncommitted changes. Commit them first so the build matches a commit." >&2
    exit 1
  fi
  if ! git -C "$MIRROR" fetch -q "$ROOT" "+$sha:refs/albumen/dev-workspace" 2>/dev/null; then
    git -C "$ROOT" bundle create "$CACHE/ref.bundle" "$sha" >/dev/null 2>&1 || true
    if [[ -f "$CACHE/ref.bundle" ]]; then
      git -C "$MIRROR" fetch -q "$CACHE/ref.bundle" "+$sha:refs/albumen/dev-workspace" 2>/dev/null || true
    fi
  fi
  rm -f "$CACHE/ref.bundle"
  if ! git -C "$MIRROR" cat-file -e "$sha^{commit}" 2>/dev/null; then
    echo "Could not copy commit $sha into $MIRROR." >&2
    exit 1
  fi
  if [[ ! -e "$WORKTREE/.git" ]]; then
    git -C "$MIRROR" worktree add -q --detach "$WORKTREE" "$sha"
  else
    if [[ -n "$(git -C "$WORKTREE" status --porcelain --untracked-files=no)" ]]; then
      echo "$WORKTREE has local changes. Commit or discard them before switching commits." >&2
      exit 1
    fi
    git -C "$WORKTREE" checkout -q --detach "$sha"
  fi
  mkdir -p "$CACHE/cargo-target" "$CACHE/DerivedData" "$CACHE/swift"
  echo "Dev workspace: $WORKTREE at $(git -C "$WORKTREE" rev-parse --short HEAD)"
}

print_env() {
  echo "export CARGO_TARGET_DIR=\"$CACHE/cargo-target\""
  echo "export ALBUMEN_DERIVED=\"$CACHE/DerivedData\""
  echo "export ALBUMEN_DEV_WORKTREE=\"$WORKTREE\""
}

status() {
  echo "cache: $CACHE"
  for d in worktree cargo-target DerivedData swift; do
    printf '  %-13s %6d MB\n' "$d" "$(( $(size_kb "$CACHE/$d") / 1024 ))"
  done
  printf '  %-13s %6d MB (cap %s GB)\n' total "$(( $(size_kb "$CACHE") / 1024 ))" "$CAP_GB"
  echo "  free disk: $(free_gb) GB (floor $MIN_FREE_GB GB)"
  if [[ -e "$WORKTREE/.git" ]]; then echo "  worktree HEAD: $(git -C "$WORKTREE" rev-parse HEAD)"; fi
}

# Remove build caches, largest and most rebuildable first, until under the cap and above the free floor.
clean_cache() {
  local total_kb cap_kb free
  cap_kb=$(( CAP_GB * 1024 * 1024 ))
  total_kb="$(size_kb "$CACHE")"
  free="$(free_gb)"
  if (( total_kb <= cap_kb )) && (( free >= MIN_FREE_GB )); then
    echo "Dev cache is $(( total_kb / 1024 )) MB, free disk ${free} GB: nothing to trim."
    return 0
  fi
  local d
  for d in DerivedData cargo-target swift; do
    total_kb="$(size_kb "$CACHE")"
    free="$(free_gb)"
    if (( total_kb <= cap_kb )) && (( free >= MIN_FREE_GB )); then break; fi
    if [[ -d "$CACHE/$d" ]]; then
      echo "Trimming $CACHE/$d ($(( $(size_kb "$CACHE/$d") / 1024 )) MB)"
      rm -rf "$CACHE/$d"
      mkdir -p "$CACHE/$d"
    fi
  done
  echo "Dev cache is now $(( $(size_kb "$CACHE") / 1024 )) MB, free disk $(free_gb) GB."
  if (( $(free_gb) < MIN_FREE_GB )); then
    echo "Free disk is still below ${MIN_FREE_GB} GB after trimming the dev cache." >&2
    return 1
  fi
}

measure() {
  # shellcheck source=scripts/mac-lock.sh
  source "$ROOT/scripts/mac-lock.sh"
  albumen_mac_lock "dev-workspace measure" || exit $?
  prepare HEAD
  local log="$CACHE/measure-$(date '+%Y%m%dT%H%M%S').log"
  local team="${DEVELOPMENT_TEAM:-}"
  rm -rf "$CACHE/cargo-target" "$CACHE/DerivedData"
  mkdir -p "$CACHE/cargo-target" "$CACHE/DerivedData"
  local label start end
  for label in cold warm; do
    start=$(date +%s)
    if [[ -n "$team" ]]; then
      (cd "$WORKTREE" && ALBUMEN_NO_OPEN=1 ALBUMEN_BUILD_ONLY=1 CONFIGURATION=Release DEVELOPMENT_TEAM="$team" CARGO_TARGET_DIR="$CACHE/cargo-target" ALBUMEN_DERIVED="$CACHE/DerivedData" bash scripts/build-apple.sh) >"$log.$label" 2>&1 || { echo "$label build failed; see $log.$label"; exit 1; }
    else
      (cd "$WORKTREE" && ALBUMEN_NO_OPEN=1 ALBUMEN_BUILD_ONLY=1 CONFIGURATION=Release CARGO_TARGET_DIR="$CACHE/cargo-target" ALBUMEN_DERIVED="$CACHE/DerivedData" bash scripts/build-apple.sh) >"$log.$label" 2>&1 || { echo "$label build failed; see $log.$label"; exit 1; }
    fi
    end=$(date +%s)
    echo "$label build: $(( end - start ))s (log $log.$label)"
  done
}

cmd="${1:-status}"
shift || true
case "$cmd" in
  prepare) prepare "$@" ;;
  env) print_env ;;
  status) status ;;
  clean) source "$ROOT/scripts/mac-lock.sh"; albumen_mac_lock "dev-workspace clean" || exit $?; clean_cache ;;
  measure) measure ;;
  *) echo "usage: $0 prepare [ref] | env | status | clean | measure" >&2; exit 2 ;;
esac
