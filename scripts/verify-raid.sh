#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Prove a photo root stays unchanged while Albumen serves it.
#
# Albumen reads the folder and keeps its own files in ALBUMEN_HOME.
# This command gives Albumen a fresh temporary home, serves the photo
# root twice, and reports whether the file counts and mtimes stayed put.
# The timestamp marker lives in that temporary home. Nothing is created
# on the photo root.
#
# Usage:
#   scripts/verify-raid.sh --target <photo-root> [--binary <albumen>] [--seconds N]
#
# Exit 0 is PASS. Exit 1 is FAIL. Exit 2 is a usage or setup refusal.

set -euo pipefail

usage() {
  echo "usage: scripts/verify-raid.sh --target <photo-root> [--binary <albumen>] [--seconds N]" >&2
  exit 2
}

target=""
binary="albumen"
seconds="45"

while [ $# -gt 0 ]; do
  case "$1" in
    --target)
      [ $# -ge 2 ] || usage
      target=$2
      shift 2
      ;;
    --binary)
      [ $# -ge 2 ] || usage
      binary=$2
      shift 2
      ;;
    --seconds)
      [ $# -ge 2 ] || usage
      seconds=$2
      shift 2
      ;;
    *)
      usage
      ;;
  esac
done

[ -n "$target" ] || usage

case "$seconds" in
  ""|*[!0-9]*)
    echo "verify-raid: --seconds needs a whole number of seconds" >&2
    exit 2
    ;;
esac
seconds=$((10#$seconds))

if [ ! -d "$target" ]; then
  echo "verify-raid: target is not a directory: $target" >&2
  exit 2
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "verify-raid: python3 is required to resolve paths" >&2
  exit 2
fi

if [ ! -x "$binary" ] && ! command -v "$binary" >/dev/null 2>&1; then
  echo "verify-raid: Albumen binary was not found: $binary" >&2
  exit 2
fi

if ! command -v find >/dev/null 2>&1; then
  echo "verify-raid: find is required" >&2
  exit 2
fi

home_link=$(mktemp -d)
child_pid=""
# The EXIT trap is the only caller. Shellcheck cannot see that.
# shellcheck disable=SC2317
cleanup() {
  if [ -n "$child_pid" ] && kill -0 "$child_pid" 2>/dev/null; then
    kill -TERM "$child_pid" 2>/dev/null || true
    wait "$child_pid" 2>/dev/null || true
  fi
  if [ -n "${home_link:-}" ]; then
    rm -rf "$home_link" || true
  fi
}
trap cleanup EXIT

home=$(python3 -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$home_link")
target=$(python3 -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$target")
export ALBUMEN_HOME="$home"

# A path is inside the photo root when it is that root or a descendant.
# realpath agrees on Linux and on macOS, where /tmp and /var are symlinks.
is_inside() {
  python3 - "$1" "$2" <<'PY'
import os
import sys

child = os.path.realpath(sys.argv[1])
parent = os.path.realpath(sys.argv[2])
if child == parent:
    raise SystemExit(0)
if parent == os.sep:
    raise SystemExit(0 if child.startswith(os.sep) else 1)
prefix = parent + os.sep
raise SystemExit(0 if child.startswith(prefix) else 1)
PY
}

if is_inside "$home" "$target"; then
  echo "verify-raid: refusing to run; ALBUMEN_HOME is inside the photo root" >&2
  printf '  ALBUMEN_HOME: %s\n' "$home" >&2
  printf '  photo root: %s\n' "$target" >&2
  exit 2
fi

platform_err="$home/platform-dirs.err"
if ! platform_out=$("$binary" platform-dirs 2>"$platform_err"); then
  echo "verify-raid: platform-dirs failed" >&2
  if [ -s "$platform_err" ]; then
    cat "$platform_err" >&2
  fi
  printf '%s\n' "$platform_out" >&2
  exit 2
fi

data_dir=$(printf '%s\n' "$platform_out" | awk '/^[[:space:]]*data: / { sub(/^[[:space:]]*data: /, ""); sub(/[[:space:]]+$/, ""); print; exit }')
if [ -z "$data_dir" ]; then
  echo "verify-raid: platform-dirs did not report a data folder" >&2
  printf '%s\n' "$platform_out" >&2
  exit 2
fi
data_dir=$(python3 -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$data_dir")

if is_inside "$data_dir" "$target"; then
  echo "verify-raid: refusing to run; the data folder is inside the photo root" >&2
  printf '  data folder: %s\n' "$data_dir" >&2
  printf '  photo root: %s\n' "$target" >&2
  exit 2
fi

# The marker stays in the temporary home. find -newer compares mtime.
marker="$home/marker"
touch "$marker"

write_counts() {
  local dest=$1
  python3 - "$target" "$dest" <<'PY'
import os
import sys

root = sys.argv[1]
dest = sys.argv[2]
root_files = 0
dirs = []
with os.scandir(root) as scan:
    entries = list(scan)
for entry in entries:
    if entry.is_dir(follow_symlinks=False):
        total = 0
        for _dirpath, dirnames, filenames in os.walk(entry.path, followlinks=False):
            dirnames.sort()
            total += len(filenames)
        dirs.append((entry.name, total))
    else:
        root_files += 1
dirs.sort(key=lambda item: item[0])
# Count first, then the name, so a tab in a name stays in the name.
lines = ["{0}\t.\n".format(root_files)]
for name, total in dirs:
    lines.append("{0}\t{1}\n".format(total, name))
with open(dest, "w", encoding="utf-8", errors="surrogateescape") as handle:
    handle.write("".join(lines))
PY
}

print_counts() {
  local file=$1
  python3 - "$file" <<'PY'
import sys

text = open(sys.argv[1], encoding="utf-8", errors="surrogateescape").read()
out = sys.stdout.buffer
for line in text.splitlines():
    count, name = line.split("\t", 1)
    out.write("  {0} {1}\n".format(name, count).encode("utf-8", "surrogateescape"))
PY
}

count_newer() {
  local dest=$1
  if ! find "$target" -newer "$marker" >"$dest"; then
    echo "verify-raid: find could not read the photo root" >&2
    return 1
  fi
  wc -l <"$dest" | tr -d '[:space:]'
}

if ! before_newer=$(count_newer "$home/newer-before.txt"); then
  exit 2
fi
if ! write_counts "$home/counts-before"; then
  echo "verify-raid: the photo root could not be counted" >&2
  exit 2
fi

quit_child() {
  local pid=$1
  if ! kill -0 "$pid" 2>/dev/null; then
    wait "$pid" 2>/dev/null || true
    return 0
  fi
  kill -TERM "$pid" 2>/dev/null || true
  local ticks=0
  while [ "$ticks" -lt 50 ]; do
    if ! kill -0 "$pid" 2>/dev/null; then
      wait "$pid" 2>/dev/null || true
      return 0
    fi
    sleep 0.1
    ticks=$((ticks + 1))
  done
  kill -KILL "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  echo "verify-raid: Albumen kept running after TERM; the process was stopped" >&2
}

wait_until_serving() {
  local log=$1
  local pid=$2
  local ticks=0
  while [ "$ticks" -lt 100 ]; do
    if grep -q "albumen gui: " "$log" 2>/dev/null; then
      return 0
    fi
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "verify-raid: Albumen exited before it printed a serve address" >&2
      if [ -s "$log" ]; then
        cat "$log" >&2
      fi
      wait "$pid" 2>/dev/null || true
      return 1
    fi
    sleep 0.1
    ticks=$((ticks + 1))
  done
  echo "verify-raid: Albumen did not print a serve address" >&2
  if [ -s "$log" ]; then
    cat "$log" >&2
  fi
  return 1
}

serve_window() {
  local log=$1
  local pid
  "$binary" gui --library "$target" >"$log" 2>&1 &
  pid=$!
  child_pid=$pid
  if ! wait_until_serving "$log" "$pid"; then
    quit_child "$pid"
    child_pid=""
    return 1
  fi
  local left=$seconds
  while [ "$left" -gt 0 ]; do
    sleep 1
    left=$((left - 1))
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "verify-raid: Albumen exited during the serve window" >&2
      if [ -s "$log" ]; then
        cat "$log" >&2
      fi
      wait "$pid" 2>/dev/null || true
      child_pid=""
      return 1
    fi
  done
  quit_child "$pid"
  child_pid=""
}

if ! serve_window "$home/gui-1.log"; then
  echo "verify-raid: the serve window did not finish" >&2
  exit 2
fi
if ! serve_window "$home/gui-2.log"; then
  echo "verify-raid: the serve window did not finish" >&2
  exit 2
fi

if ! after_newer=$(count_newer "$home/newer-after.txt"); then
  exit 2
fi
if ! write_counts "$home/counts-after"; then
  echo "verify-raid: the photo root could not be counted" >&2
  exit 2
fi

printf 'verify-raid\n'
printf 'target: %s\n' "$target"
printf 'ALBUMEN_HOME: %s\n' "$home"
printf 'data-folder: %s\n' "$data_dir"
printf 'marker: %s\n' "$marker"
printf 'seconds: %s\n' "$seconds"
printf 'before find-newer: %s\n' "$before_newer"
printf 'before counts:\n'
print_counts "$home/counts-before"
printf 'after find-newer: %s\n' "$after_newer"
if [ "$after_newer" -ne 0 ]; then
  python3 - "$home/newer-after.txt" <<'PY'
import sys

lines = open(sys.argv[1], encoding="utf-8", errors="surrogateescape").read().splitlines()
out = sys.stdout.buffer
for line in lines[:20]:
    out.write("  {0}\n".format(line).encode("utf-8", "surrogateescape"))
if len(lines) > 20:
    out.write("  and {0} more\n".format(len(lines) - 20).encode("utf-8"))
PY
fi
printf 'after counts:\n'
print_counts "$home/counts-after"

if [ "$after_newer" -eq 0 ] && cmp -s "$home/counts-before" "$home/counts-after"; then
  printf 'PASS\n'
  exit 0
fi
printf 'FAIL\n'
exit 1
