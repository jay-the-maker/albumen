#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Temp-fixture checks for scripts/verify-raid.sh.
# A quiet serve PASSes. A serve that writes into the fixture FAILs.
# The fixture is synthetic and stays in a temporary directory.

set -euo pipefail

root=$(unset CDPATH; cd "$(dirname "$0")/.." && pwd)
script="$root/scripts/verify-raid.sh"

if [ ! -x "$script" ]; then
  echo "verify-raid-test: script is missing: $script" >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

write_binary() {
  local path=$1
  local data=$2
  local mode=$3
  cat >"$path" <<EOF
#!/bin/sh
set -eu
if [ "\${1:-}" = "platform-dirs" ]; then
  printf '%s\n' "platform-dirs" "  config: $data" "  data: $data" "  creates: nothing"
  exit 0
fi
lib=""
while [ \$# -gt 0 ]; do
  if [ "\$1" = "--library" ]; then
    shift
    lib=\${1:-}
    break
  fi
  shift
done
printf '%s\n' "albumen gui: http://127.0.0.1:9/"
EOF
  if [ "$mode" = "write" ]; then
    # Short sleeps so the shell can run its TERM trap between them.
    # A one-second pause puts the write's mtime after the marker.
    cat >>"$path" <<'EOF'
trap 'exit 0' TERM INT
ticks=0
while [ "$ticks" -lt 10 ]; do
  sleep 0.1
  ticks=$((ticks + 1))
done
if [ -n "$lib" ]; then
  printf 'written-during-serve\n' > "$lib/2019/during-serve.txt"
fi
while true; do
  sleep 0.1
done
EOF
  elif [ "$mode" = "refuse" ]; then
    cat >>"$path" <<EOF
touch "$work/gui-started"
exit 0
EOF
  else
    cat >>"$path" <<'EOF'
trap 'exit 0' TERM INT
while true; do
  sleep 0.1
done
EOF
  fi
  chmod +x "$path"
}

make_tree() {
  local dir=$1
  mkdir -p "$dir/2019" "$dir/2020"
  printf 'synthetic-a\n' >"$dir/2019/a.txt"
  printf 'synthetic-b\n' >"$dir/2019/b.txt"
  printf 'synthetic-c\n' >"$dir/2020/c.txt"
  printf 'note\n' >"$dir/note.txt"
}

listing() {
  (cd "$1" && find . -print | LC_ALL=C sort)
}

run_script() {
  status=0
  set +e
  stdout=$(bash "$script" "$@" 2>"$work/stderr")
  status=$?
  set -e
  stderr=$(cat "$work/stderr")
}

fail() {
  printf 'verify-raid-test: %s\n' "$1" >&2
  printf 'status %s\n' "$status" >&2
  printf 'stdout:\n%s\n' "$stdout" >&2
  printf 'stderr:\n%s\n' "$stderr" >&2
  exit 1
}

# Usage stays a usage error.
run_script
if [ "$status" -ne 2 ]; then
  fail "missing --target should exit 2"
fi

fixture="$work/library"
platform="$work/platform-data"
mkdir -p "$platform"
make_tree "$fixture"
before=$(listing "$fixture")

write_binary "$work/quiet.sh" "$platform" quiet
pushd "$fixture" >/dev/null
run_script --target "$fixture" --binary "$work/quiet.sh" --seconds 1
popd >/dev/null
if [ "$status" -ne 0 ]; then
  fail "quiet serve should PASS"
fi
if printf '%s\n' "$stderr" | grep -F -q 'kept running after TERM'; then
  fail "quiet serve was not quit with TERM"
fi
printf '%s\n' "$stdout" | grep -qx 'PASS' || fail "quiet serve did not print PASS"
printf '%s\n' "$stdout" | grep -qx 'before find-newer: 0' || fail "baseline find-newer was not recorded as 0"
printf '%s\n' "$stdout" | grep -qx 'after find-newer: 0' || fail "after find-newer was not 0"
printf '%s\n' "$stdout" | grep -qx '  . 1' || fail "root file count missing"
printf '%s\n' "$stdout" | grep -qx '  2019 2' || fail "2019 count missing"
printf '%s\n' "$stdout" | grep -qx '  2020 1' || fail "2020 count missing"
after=$(listing "$fixture")
if [ "$before" != "$after" ]; then
  fail "quiet serve changed the fixture"
fi
printf '%s\n' "$stdout" | grep -q "$fixture" || fail "report omitted the photo root"
# The marker path is printed and it is not under the fixture.
marker_line=$(printf '%s\n' "$stdout" | awk '/^marker: / { sub(/^marker: /, ""); print; exit }')
case "$marker_line" in
  "$fixture"|"$fixture"/*)
    fail "marker was placed on the photo root"
    ;;
  "")
    fail "marker path was not printed"
    ;;
esac

# A file dated after the marker is counted. The baseline is measured.
future="$work/future"
mkdir -p "$future/2019" "$future/2020"
printf 'later\n' >"$future/2019/later.txt"
touch -t 203001010000 "$future/2019/later.txt"
run_script --target "$future" --binary "$work/quiet.sh" --seconds 0
if [ "$status" -ne 1 ]; then
  fail "a future mtime should FAIL the proof"
fi
printf '%s\n' "$stdout" | grep -qx 'PASS' && fail "future mtime printed PASS"
printf '%s\n' "$stdout" | grep -qx 'FAIL' || fail "future mtime did not print FAIL"
printf '%s\n' "$stdout" | grep -qx 'before find-newer: 0' && fail "baseline was assumed to be 0"
printf '%s\n' "$stdout" | grep -q '^before find-newer: [1-9]' || fail "baseline find-newer was not recorded"

# A write during the serve window FAILs.
dirty="$work/dirty"
make_tree "$dirty"
write_binary "$work/writer.sh" "$platform" write
run_script --target "$dirty" --binary "$work/writer.sh" --seconds 3
if [ "$status" -ne 1 ]; then
  fail "a write during serve should exit 1"
fi
printf '%s\n' "$stdout" | grep -qx 'FAIL' || fail "write during serve did not print FAIL"
printf '%s\n' "$stdout" | grep -qx 'PASS' && fail "write during serve printed PASS"
printf '%s\n' "$stdout" | grep -qx 'before find-newer: 0' || fail "write test baseline was not 0"
printf '%s\n' "$stdout" | grep -qx 'after find-newer: 0' && fail "write was invisible to find -newer"
if [ ! -f "$dirty/2019/during-serve.txt" ]; then
  fail "the serve stand-in did not write"
fi

# A data folder inside the photo root is refused before serve starts.
write_binary "$work/refuse.sh" "$fixture" refuse
rm -f "$work/gui-started"
run_script --target "$fixture" --binary "$work/refuse.sh" --seconds 0
if [ "$status" -ne 2 ]; then
  fail "data folder inside the photo root should exit 2"
fi
printf '%s\n' "$stdout" | grep -qx 'PASS' && fail "refusal printed PASS"
printf '%s\n' "$stderr" | grep -q 'inside the photo root' || fail "refusal did not name the photo root"
if [ -e "$work/gui-started" ]; then
  fail "Albumen was launched after the data folder was inside the photo root"
fi

# A sibling directory whose name only shares a prefix is outside the root.
sibling="${fixture}-backup"
mkdir -p "$sibling"
write_binary "$work/sibling.sh" "$sibling" quiet
run_script --target "$fixture" --binary "$work/sibling.sh" --seconds 0
if [ "$status" -ne 0 ]; then
  fail "a sibling data folder should still PASS"
fi

if command -v shellcheck >/dev/null 2>&1; then
  shellcheck "$script" "$root/scripts/verify-raid-test.sh"
fi

echo "verify-raid-test: PASS"
