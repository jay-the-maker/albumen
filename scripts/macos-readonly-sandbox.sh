#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Optional rung 4 helper. CI does not run this. chmod a-w is not a substitute:
# this profile denies network and denies writes outside the manifest parent.

set -euo pipefail

manifest_write_root() {
  python3 - "$1" "$2" <<'PY'
import os, sys

def contains(parent, child):
    parent = os.path.normpath(parent)
    child = os.path.normpath(child)
    if parent == os.sep:
        return child.startswith(os.sep)
    return child == parent or child.startswith(parent + os.sep)

source, manifest = sys.argv[1], sys.argv[2]
source = os.path.realpath(source)
parent = os.path.dirname(os.path.abspath(manifest))
cursor = parent
missing = []
while not os.path.exists(cursor):
    name = os.path.basename(cursor)
    missing.append(name)
    nxt = os.path.dirname(cursor)
    if nxt == cursor:
        raise SystemExit("macos-readonly-sandbox: cannot resolve the manifest")
    cursor = nxt
resolved = os.path.realpath(cursor)
for part in reversed(missing):
    resolved = os.path.join(resolved, part)
if contains(source, resolved):
    raise SystemExit(f"macos-readonly-sandbox: refusing manifest inside {source}")
if contains(resolved, source):
    raise SystemExit(
        f"macos-readonly-sandbox: refusing manifest parent that contains {source}"
    )
print(resolved)
PY
}

self_test() {
  local root source out err got
  root="$(mktemp -d "${TMPDIR:-/tmp}/albumen-sandbox.XXXXXX")"
  source="${root}/library"
  out="${root}/out"
  mkdir -p "$source" "$out"
  err="${root}/err"
  assert_refuses() {
    local label="$1"
    local manifest="$2"
    if manifest_write_root "$source" "$manifest" >/dev/null 2>"$err"; then
      echo "self-test: ${label} was accepted" >&2
      return 1
    fi
    if ! grep -q "refusing manifest" "$err"; then
      echo "self-test: ${label} did not name the refusal" >&2
      cat "$err" >&2
      return 1
    fi
    echo "self-test violation (${label}): refused"
  }
  assert_root() {
    local label="$1"
    local manifest="$2"
    local want="$3"
    if ! got="$(manifest_write_root "$source" "$manifest" 2>"$err")"; then
      echo "self-test: ${label} was refused" >&2
      cat "$err" >&2
      return 1
    fi
    if [[ "$got" != "$want" ]]; then
      echo "self-test: ${label} write root is ${got}, want ${want}" >&2
      return 1
    fi
  }
  local fail=0
  assert_refuses "manifest inside the source" "${source}/manifest.json" || fail=1
  assert_refuses "manifest in a new source subdirectory" "${source}/new/manifest.json" || fail=1
  assert_refuses "manifest parent contains the source" "${root}/manifest.json" || fail=1
  assert_refuses "manifest at the filesystem root" "/manifest.json" || fail=1
  assert_root "manifest beside the source" "${out}/manifest.json" "$(cd "$out" && pwd -P)" || fail=1
  mkdir -p "${root}/library-extra"
  assert_root "manifest beside a source prefix" "${root}/library-extra/manifest.json" "$(cd "${root}/library-extra" && pwd -P)" || fail=1
  ln -s "$source" "${root}/link"
  assert_refuses "manifest through a symlink into the source" "${root}/link/manifest.json" || fail=1
  rm -rf "$root"
  if [[ "$fail" != 0 ]]; then
    exit 1
  fi
  echo "macos-readonly-sandbox self-test ok"
}

if [[ "${1:-}" == "--self-test" ]]; then
  self_test
  exit 0
fi

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "macos-readonly-sandbox: not macOS; nothing to run"
  exit 0
fi

if [[ $# -ne 2 ]]; then
  echo "usage: scripts/macos-readonly-sandbox.sh SOURCE MANIFEST" >&2
  exit 2
fi

source="$1"
manifest="$2"
if [[ ! -d "$source" ]]; then
  echo "macos-readonly-sandbox: source is not a directory: $source" >&2
  exit 1
fi

manifest_parent="$(manifest_write_root "$source" "$manifest")"
mkdir -p "$manifest_parent"

profile="$(mktemp)"
trap 'rm -f "$profile"' EXIT
cat > "$profile" <<EOF
(version 1)
(deny default)
(allow process*)
(allow signal)
(allow sysctl-read)
(allow mach*)
(allow ipc*)
(allow file-read*)
(allow file-write* (subpath "$manifest_parent"))
(deny network*)
EOF

repo="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$repo/target/release:$PATH"
sandbox-exec -f "$profile" albumen scan "$source" --manifest "$manifest"
echo "macos-readonly-sandbox: scan finished"
