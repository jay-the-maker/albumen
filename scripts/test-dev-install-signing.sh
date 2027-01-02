#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Exercise folder-access verification with real macOS code signatures.
# All bundles are temporary; no application is launched or installed.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "SKIP real code-signing test requires macOS"
  exit 0
fi
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
fail() { echo "FAIL $*"; exit 1; }

python3 - "$ROOT/scripts/dev-install.sh" "$T/functions.sh" <<'PY'
import pathlib, sys
s=pathlib.Path(sys.argv[1]).read_text()
a=s.index("verify_mac_folder_access() {")
b=s.index("# Move whole bundles so the installed name and path never change.",a)
pathlib.Path(sys.argv[2]).write_text(s[a:b])
PY
source "$T/functions.sh"

printf 'int main(void){return 0;}\n' > "$T/main.c"
cc "$T/main.c" -o "$T/binary"

make_app() {
  local app="$T/$1" version="$2"
  mkdir -p "$app/Contents/MacOS"
  cp "$T/binary" "$app/Contents/MacOS/AlbumenMac"
  python3 - "$app" "$version" <<'PY'
import pathlib, plistlib, sys
p=pathlib.Path(sys.argv[1])
with open(p/"Contents/Info.plist","wb") as f:
 plistlib.dump({"CFBundleIdentifier":"org.example.albumen.signing-test",
                "CFBundleExecutable":"AlbumenMac","CFBundlePackageType":"APPL",
                "CFBundleVersion":sys.argv[2]},f)
PY
}

sign() {
  local app="$T/$1" identity="$2" requirement="${3:-}"
  if [[ -n "$requirement" ]]; then
    codesign --force --timestamp=none --entitlements "$ROOT/mobile/macos/Mac/AlbumenMac.entitlements" \
      -r="designated => $requirement" --sign "$identity" "$app" 2>/dev/null
  else
    codesign --force --timestamp=none --entitlements "$ROOT/mobile/macos/Mac/AlbumenMac.entitlements" \
      --sign "$identity" "$app" 2>/dev/null
  fi
}

make_app Installed.app 1
make_app new-bundle 2
make_app other-bundle 3

# An ad hoc signature identifies only the exact build, so a new ad hoc build
# must not replace it and lose the saved folder access.
sign Installed.app -
sign new-bundle -
verify_mac_folder_access "$T/Installed.app" "$T/Installed.app" || fail "identical ad hoc signature was refused"
if verify_mac_folder_access "$T/Installed.app" "$T/new-bundle" >"$T/out" 2>&1; then
  fail "different ad hoc build was accepted"
fi
grep -Fq "designated requirement differs" "$T/out" || { cat "$T/out"; fail "missing mismatch message"; }

# Two different builds with one stable designated requirement remain compatible.
stable='identifier "org.example.albumen.signing-test"'
sign Installed.app - "$stable"
sign new-bundle - "$stable"
verify_mac_folder_access "$T/Installed.app" "$T/new-bundle" || fail "same stable designated requirement was refused"

sign other-bundle - 'identifier "org.example.albumen.other"'
if verify_mac_folder_access "$T/Installed.app" "$T/other-bundle" >"$T/out" 2>&1; then
  fail "different designated requirement was accepted"
fi

# Matching requirement text alone does not make a modified, invalid signature valid.
printf 'changed\n' >> "$T/new-bundle/Contents/Info.plist"
if verify_mac_folder_access "$T/Installed.app" "$T/new-bundle" >"$T/out" 2>&1; then
  fail "modified replacement was accepted"
fi

# An earlier unsigned, unsandboxed installation can still be replaced.
codesign --remove-signature "$T/other-bundle" 2>/dev/null
verify_mac_folder_access "$T/other-bundle" "$T/Installed.app" || fail "unsigned unsandboxed installation was refused"

echo "PASS real macOS signatures preserve folder access only with the same designated requirement"
