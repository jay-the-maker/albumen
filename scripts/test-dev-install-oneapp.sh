#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# dev-install finds the Mac app by its bundle id, refuses duplicates without removing
# anything, and replaces the one installed copy in place. Only temporary folders
# and mocked system commands are used.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
T="$(mktemp -d /tmp/albumen-oneapp.XXXXXX)"
TEST_TMP="$(cd -P "$T" && pwd -P)"
export TEST_TMP
cleanup() {
  chmod -R u+w "$TEST_TMP" 2>/dev/null || true
  rm -rf "$TEST_TMP"
}
trap cleanup EXIT

fail() { echo "FAIL $*" >&2; exit 1; }
mkdir -p "$TEST_TMP/bin"

cat >"$TEST_TMP/bin/find" <<'MOCK'
#!/usr/bin/env bash
case "$1" in
  "$TEST_TMP"/*) ;;
  *) echo "test refused find outside temporary folder: $1" >&2; exit 90 ;;
esac
printf '%s\n' "$1" >>"$TEST_TMP/find.log"
[[ "${MOCK_FIND_HIDE:-0}" == "1" ]] && exit 0
if [[ -x /usr/bin/find ]]; then exec /usr/bin/find "$@"; fi
exec /bin/find "$@"
MOCK

cat >"$TEST_TMP/bin/mdfind" <<'MOCK'
#!/usr/bin/env bash
[[ "$1" == "-onlyin" ]] || exit 91
case "$2" in
  "$TEST_TMP"/*) ;;
  *) echo "test refused mdfind outside temporary folder: $2" >&2; exit 91 ;;
esac
printf '%s %s\n' "$2" "$3" >>"$TEST_TMP/mdfind.log"
[[ "${MOCK_SPOTLIGHT_FAIL:-0}" == "1" ]] && exit 1
if [[ -f "$TEST_TMP/spotlight" ]]; then cat "$TEST_TMP/spotlight"; fi
exit 0
MOCK

cat >"$TEST_TMP/bin/ditto" <<'MOCK'
#!/usr/bin/env bash
set -eu
cp -R "$1" "$2"
printf '%s
' "$2" >> "$TEST_TMP/ditto.log"
if [[ "${MOCK_INTERRUPT_COPY:-0}" == "1" ]]; then
  kill -TERM "$PPID"
  exit 143
fi
MOCK

cat >"$TEST_TMP/bin/codesign" <<'MOCK'
#!/usr/bin/env python3
import os, pathlib, plistlib, sys

args = sys.argv[1:]
app = pathlib.Path(args[-1])
marker = app / "Contents/test-sandbox" if app.is_dir() else pathlib.Path(str(app) + ".sandbox")

if "--entitlements" in args and "-d" in args:
    if marker.is_file():
        sys.stdout.buffer.write(marker.read_bytes())
    sys.exit(0)
if "-dv" in args:
    team = "not set"
    identifier = app.name
    if app.is_dir():
        with open(app / "Contents/Info.plist", "rb") as f:
            identifier = plistlib.load(f)["CFBundleIdentifier"]
    if marker.is_file():
        saved = plistlib.loads(marker.read_bytes())
        team = saved.get("TestTeam", "not set")
    if os.environ.get("MOCK_WRONG_TEAM") == "1" and "/mac-install-staging.noindex/" in str(app):
        team = "OTHERTEAM1"
    print("Identifier=" + identifier, file=sys.stderr)
    print("TeamIdentifier=" + team, file=sys.stderr)
    sys.exit(0)
def requirement(path):
    saved = pathlib.Path(path) / "Contents/test-designated"
    if saved.is_file():
        return saved.read_text().strip()
    ent = pathlib.Path(path) / "Contents/test-sandbox"
    team = "development"
    if ent.is_file():
        team = plistlib.loads(ent.read_bytes()).get("TestTeam", "development")
    identifier = plistlib.loads((pathlib.Path(path) / "Contents/Info.plist").read_bytes())["CFBundleIdentifier"]
    return "identifier " + identifier + " and " + team

if "-d" in args and "-r-" in args:
    print("designated => " + requirement(app))
    sys.exit(0)
if "--verify" in args:
    for arg in args:
        if arg.startswith("-R=") and requirement(app) != arg[3:]:
            sys.exit(3)
    if (app / "Contents/invalid-signature").exists():
        sys.exit(1)
    if (os.environ.get("MOCK_VERIFY_INSTALLED_FAIL") == "1"
            and str(app) == os.environ.get("MAC_APP")
            and (app / "Contents/version").read_text().strip() == "new"):
        sys.exit(1)
    sys.exit(0)
if "--force" in args:
    with open(args[args.index("--entitlements") + 1], "rb") as f:
        ent = plistlib.load(f)
    if os.environ.get("MOCK_DROP_BOOKMARKS") == "1":
        ent.pop("com.apple.security.files.bookmarks.app-scope", None)
    marker.write_bytes(plistlib.dumps(ent))
    if app.is_dir() and os.environ.get("MOCK_CHANGE_DR") == "1":
        (app / "Contents/test-designated").write_text("identifier changed and different signing identity")
    sys.exit(0)
sys.exit(92)
MOCK

cat >"$TEST_TMP/bin/sudo" <<'MOCK'
#!/usr/bin/env bash
echo "sudo called" >>"$TEST_TMP/sudo.log"
exit 93
MOCK

cat >"$TEST_TMP/bin/open" <<'MOCK'
#!/usr/bin/env bash
printf '%s\n' "$1" >>"$TEST_TMP/open.log"
MOCK

cat >"$TEST_TMP/bin/ps" <<'MOCK'
#!/usr/bin/env bash
cat "$TEST_TMP/ps"
MOCK
chmod +x "$TEST_TMP/bin/"*
export PATH="$TEST_TMP/bin:$PATH"

PREFIX=photos.albumen.browse
MAC_BUNDLE_ID="$(env -u ALBUMEN_MAC_BUNDLE_ID -u ALBUMEN_BUNDLE_PREFIX bash "$ROOT/scripts/mac-bundle-id.sh")"
[[ "$MAC_BUNDLE_ID" == "photos.albumen.browse.ios" ]] || fail "default Mac bundle id is $MAC_BUNDLE_ID"
[[ "$(env -u ALBUMEN_MAC_BUNDLE_ID ALBUMEN_BUNDLE_PREFIX=org.example.photos bash "$ROOT/scripts/mac-bundle-id.sh")" == "org.example.photos.ios" ]] || fail "custom prefix"
[[ "$(ALBUMEN_MAC_BUNDLE_ID=org.example.exact bash "$ROOT/scripts/mac-bundle-id.sh")" == "org.example.exact" ]] || fail "exact override"
if grep -n 'photos.albumen.browse.mac' "$ROOT/mobile/macos/project.yml" "$ROOT/mobile/macos/Albumen.xcodeproj/project.pbxproj"; then
  fail "the Xcode project still uses a separate Mac bundle id"
fi

python3 - "$ROOT/scripts/dev-install.sh" "$TEST_TMP/functions.sh" <<'PY'
import pathlib, re, sys
s = pathlib.Path(sys.argv[1]).read_text()
def between(start, end):
    a = s.index(start)
    b = s.index(end, a)
    return s[a:b]

out = [
    between("log() {", 'if [[ "$CHECK_ONLY" == "1" ]]; then'),
    between("mac_app_is_sandboxed() {", 'MAC_RESULT="not requested"'),
]
pathlib.Path(sys.argv[2]).write_text("\n".join(out))
PY
# shellcheck disable=SC1091
source "$TEST_TMP/functions.sh"

plist_get() {
  python3 - "$1/Contents/Info.plist" "$2" <<'PY'
import plistlib, sys
try:
    with open(sys.argv[1], "rb") as f:
        print(plistlib.load(f).get(sys.argv[2], ""))
except (OSError, plistlib.InvalidFileException):
    pass
PY
}

quit_mac_app() {
  echo quit >>"$TEST_TMP/quit.log"
  [[ "${MOCK_QUIT_FAIL:-0}" != "1" ]]
}

make_app() {
  local app="$1" bid="$2" version="$3"
  mkdir -p "$app/Contents/MacOS"
  python3 - "$app" "$bid" "$version" <<'PY'
import pathlib, plistlib, sys
app = pathlib.Path(sys.argv[1])
with open(app / "Contents/Info.plist", "wb") as f:
    plistlib.dump({
        "CFBundleIdentifier": sys.argv[2],
        "CFBundleExecutable": "AlbumenMac",
        "CFBundleVersion": sys.argv[3],
    }, f)
(app / "Contents/version").write_text(sys.argv[3] + "\n")
for name in ("AlbumenMac", "albumen-mcp"):
    exe = app / "Contents/MacOS" / name
    exe.write_text("#!/bin/sh\nexit 0\n")
    exe.chmod(0o755)
PY
}

SYS="$TEST_TMP/System Applications"
USER_APPS="$TEST_TMP/User Applications"
BUILT_MAC="$TEST_TMP/build/AlbumenMac.app"
CACHE="$TEST_TMP/cache"
export ALBUMEN_MAC_APPLICATION_DIRS="$SYS:$USER_APPS"
unset ALBUMEN_MAC_INSTALL_PATH
MAC_STAGE_DIR=""
MAC_APP=""
export MAC_APP

reset() {
  chmod -R u+w "$TEST_TMP" 2>/dev/null || true
  rm -rf "$SYS" "$USER_APPS" "$CACHE" "$TEST_TMP/build" "$TEST_TMP/outside"
  rm -f "$TEST_TMP/spotlight" "$TEST_TMP/quit.log" "$TEST_TMP/open.log" "$TEST_TMP/ditto.log"
  mkdir -p "$SYS" "$USER_APPS" "$CACHE"
  MAC_STAGE_DIR=""
  MAC_APP=""
  make_app "$BUILT_MAC" "$MAC_BUNDLE_ID" new
  make_app "$SYS/Other.app" org.example.other old
}

run_install() {
  set +e
  (
    set -e
    recover_mac_staging
    select_mac_app
    install_mac_build
  ) >"$TEST_TMP/output" 2>&1
  RC=$?
  set -e
}

expect_failure() {
  run_install
  [[ "$RC" != "0" ]] || { cat "$TEST_TMP/output"; fail "$1: install unexpectedly succeeded"; }
}

assert_version() {
  [[ -d "$1" ]] || fail "missing $1"
  [[ "$(cat "$1/Contents/version")" == "$2" ]] || { cat "$TEST_TMP/output" 2>/dev/null || true; fail "$1 is not version $2"; }
}

# Spotlight and the direct scan return the same app; it counts once.
reset
TARGET="$SYS/AlbumenMac 2.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
make_app "$TEST_TMP/outside/AlbumenMac.app" "$MAC_BUNDLE_ID" old
printf '%s\n' "$TARGET" "$TEST_TMP/outside/AlbumenMac.app" "$SYS/missing.app" "$SYS/Other.app" >"$TEST_TMP/spotlight"
select_mac_app
[[ "$MAC_APP" == "$TARGET" ]] || fail "found $MAC_APP instead of $TARGET"
grep -Fq "$MAC_BUNDLE_ID" "$TEST_TMP/mdfind.log" || fail "Spotlight was not queried by bundle id"
grep -Fxq "$SYS" "$TEST_TMP/find.log" || fail "system applications folder was not scanned"
echo "PASS finds the installed app by bundle id and ignores apps outside the application folders"

# Direct scan works without Spotlight, including the user's applications folder.
reset
TARGET="$USER_APPS/My Photos.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
( export MOCK_SPOTLIGHT_FAIL=1; select_mac_app; [[ "$MAC_APP" == "$TARGET" ]] ) || fail "direct scan with Spotlight unavailable"
# Spotlight can also find an app deeper than the direct scan.
reset
TARGET="$SYS/One/Two/Three/Four/AlbumenMac.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
printf '%s\n' "$TARGET" >"$TEST_TMP/spotlight"
( export MOCK_FIND_HIDE=1; select_mac_app; [[ "$MAC_APP" == "$TARGET" ]] ) || fail "Spotlight-only app was not found"
echo "PASS direct scan works without Spotlight and Spotlight finds nested apps"

# No installed app: do not create another one.
reset
expect_failure "no installed app"
[[ ! -e "$SYS/AlbumenMac.app" && ! -f "$TEST_TMP/quit.log" ]] || fail "missing app case changed files or quit an app"
echo "PASS refuses when no installed app matches"

# Duplicates across both folders, legacy copies and hidden leftovers are refused.
reset
TARGET="$SYS/AlbumenMac 2.app"
for duplicate in "$USER_APPS/Second.app" "$SYS/.AlbumenMac-swap" "$USER_APPS/Legacy.app"; do
  reset
  make_app "$TARGET" "$MAC_BUNDLE_ID" old
  if [[ "$duplicate" == */Legacy.app ]]; then
    make_app "$duplicate" "$PREFIX.mac" old
  else
    make_app "$duplicate" "$MAC_BUNDLE_ID" old
  fi
  expect_failure "duplicates"
  grep -Fq "$TARGET" "$TEST_TMP/output" || fail "duplicate message omitted $TARGET"
  grep -Fq "$duplicate" "$TEST_TMP/output" || fail "duplicate message omitted $duplicate"
  export ALBUMEN_MAC_INSTALL_PATH="$TARGET"
  expect_failure "override cannot hide duplicates"
  unset ALBUMEN_MAC_INSTALL_PATH
  assert_version "$TARGET" old
  assert_version "$duplicate" old
  [[ ! -f "$TEST_TMP/quit.log" ]] || fail "duplicate case quit the app"
done
echo "PASS refuses duplicates, including hidden and legacy copies, and leaves every copy unchanged"

# Replace in place under the existing name, in either applications folder.
for location in "$SYS/AlbumenMac 2.app" "$USER_APPS/My Photos.app"; do
  reset
  TARGET="$location"
  make_app "$TARGET" "$MAC_BUNDLE_ID" old
  mkdir -p "$TARGET/Contents/_MASReceipt"
  echo receipt >"$TARGET/Contents/_MASReceipt/receipt"
  # The mock verifier process needs to know the installed path.
  export MAC_APP="$TARGET"
  run_install
  [[ "$RC" == "0" ]] || { cat "$TEST_TMP/output"; fail "in-place install failed"; }
  assert_version "$TARGET" new
  [[ "$(plist_get "$TARGET" CFBundleIdentifier)" == "$MAC_BUNDLE_ID" ]] || fail "installed bundle id changed"
  [[ ! -e "$TARGET/Contents/_MASReceipt" ]] || fail "old receipt remained in the development build"
  assert_version "$CACHE/previous-AlbumenMac" old
  [[ "$(installed_mac_apps)" == "$TARGET" ]] || fail "replacement did not leave exactly one app"
  [[ "$(cat "$TEST_TMP/open.log")" == "$TARGET" ]] || fail "did not reopen the original path"
  assert_version "$SYS/Other.app" old

  # A second update replaces the same path and keeps one backup.
  run_install
  [[ "$RC" == "0" ]] || { cat "$TEST_TMP/output"; fail "second in-place install failed"; }
  [[ "$(installed_mac_apps)" == "$TARGET" ]] || fail "second replacement left another app"

  printf '  101 %s/Contents/MacOS/AlbumenMac\n' "$TARGET" >"$TEST_TMP/ps"
  check_single_copy >"$TEST_TMP/check" 2>&1 && fail "single-copy check passed without a library server"
  grep -Fq "single-copy: one installed Albumen Mac app: $TARGET" "$TEST_TMP/check" || fail "installed app check"
  grep -Fq "single-copy: one AlbumenMac process running" "$TEST_TMP/check" || fail "process with spaces was not detected"
  printf '  102 %s/Contents/MacOS/albumen-mcp --library test --serve-lan\n' "$TARGET" >>"$TEST_TMP/ps"
  check_single_copy >"$TEST_TMP/check" 2>&1 || { cat "$TEST_TMP/check"; fail "single-copy checks failed"; }
  printf '  103 %s/Other/AlbumenMac\n' "$SYS" >>"$TEST_TMP/ps"
  if check_single_copy >"$TEST_TMP/check" 2>&1; then fail "two running apps passed the single-copy check"; fi
done
echo "PASS replaces the one app in place, keeps its path and name, and retains the single-copy checks"

# Sandboxed installations remain sandboxed.
reset
TARGET="$SYS/AlbumenMac 2.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
cp "$ROOT/mobile/macos/Mac/AlbumenMac.entitlements" "$TARGET/Contents/test-sandbox"
run_install
[[ "$RC" == "0" ]] || { cat "$TEST_TMP/output"; fail "sandboxed install failed"; }
assert_version "$TARGET" new
[[ -f "$TARGET/Contents/test-sandbox" ]] || fail "sandbox was not preserved"
echo "PASS preserves sandboxing for a sandboxed installation"

for mismatch in MOCK_WRONG_TEAM MOCK_DROP_BOOKMARKS; do
  reset
  TARGET="$SYS/AlbumenMac 2.app"
  make_app "$TARGET" "$MAC_BUNDLE_ID" old
  cp "$ROOT/mobile/macos/Mac/AlbumenMac.entitlements" "$TARGET/Contents/test-sandbox"
  export "$mismatch=1"
  expect_failure "$mismatch"
  unset "$mismatch"
  grep -Fq "Sandbox verification failed" "$TEST_TMP/output" || { cat "$TEST_TMP/output"; fail "$mismatch was not reported"; }
  assert_version "$TARGET" old
  [[ ! -f "$TEST_TMP/quit.log" ]] || fail "$mismatch quit the app"
done
echo "PASS refuses a replacement whose signing team or sandbox entitlements differ"

# Failures before or after replacement keep the previous app.
reset
TARGET="$SYS/AlbumenMac 2.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
: >"$BUILT_MAC/Contents/invalid-signature"
expect_failure "invalid staged signature"
assert_version "$TARGET" old
[[ ! -f "$TEST_TMP/quit.log" ]] || fail "invalid signature quit the app"

reset
TARGET="$SYS/AlbumenMac 2.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
export MAC_APP="$TARGET"
export MOCK_VERIFY_INSTALLED_FAIL=1
expect_failure "invalid installed signature"
unset MOCK_VERIFY_INSTALLED_FAIL
assert_version "$TARGET" old
grep -Fq "restored the previous app" "$TEST_TMP/output" || { cat "$TEST_TMP/output"; fail "rollback was not reported"; }
[[ "$(installed_mac_apps)" == "$TARGET" ]] || fail "rollback left another app"

reset
TARGET="$SYS/AlbumenMac 2.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
if [[ "$(id -u)" != "0" ]]; then
  chmod 555 "$TARGET"
  expect_failure "nonwritable installation"
  assert_version "$TARGET" old
  [[ ! -f "$TEST_TMP/quit.log" ]] || fail "nonwritable installation quit the app"
  chmod 755 "$TARGET"
fi
echo "PASS failed installs preserve or restore the previous app"

# Simulate a root-owned receipt installation without changing ownership or using sudo.
reset
TARGET="$SYS/AlbumenMac 2.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
mkdir -p "$TARGET/Contents/_MASReceipt" "$TEST_TMP/root-mock"
echo receipt >"$TARGET/Contents/_MASReceipt/receipt"
cat >"$TEST_TMP/root-mock/sitecustomize.py" <<'PY'
import os

target = os.environ.get("MOCK_ROOT_APP")
if target:
    original = os.lstat

    class RootOwned:
        def __init__(self, value):
            self.value = value
            self.st_uid = 0

        def __getattr__(self, name):
            return getattr(self.value, name)

    def lstat(path, *args, **kwargs):
        value = original(path, *args, **kwargs)
        if not isinstance(path, int) and os.fspath(path) == target:
            return RootOwned(value)
        return value

    os.lstat = lstat
PY
cp "$ROOT/mobile/macos/Mac/AlbumenMac.entitlements" "$TARGET/Contents/test-sandbox"
export MOCK_ROOT_APP="$TARGET" PYTHONPATH="$TEST_TMP/root-mock"
expect_failure "root-owned TestFlight app"
unset MOCK_ROOT_APP PYTHONPATH
grep -Fq "through TestFlight, or ask the user to remove this app first" "$TEST_TMP/output" || { cat "$TEST_TMP/output"; fail "root-owned refusal message"; }
assert_version "$TARGET" old
[[ -f "$TARGET/Contents/_MASReceipt/receipt" ]] || fail "root-owned receipt changed"
[[ ! -f "$TEST_TMP/quit.log" && ! -f "$TEST_TMP/sudo.log" ]] || fail "root-owned app was quit or sudo was called"
[[ "$(installed_mac_apps)" == "$TARGET" ]] || fail "root-owned refusal changed installed apps"
echo "PASS refuses a root-owned TestFlight app without escalating privileges"

# A different designated requirement loses saved folder access, even within one team.
reset
TARGET="$SYS/AlbumenMac 2.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
cp "$ROOT/mobile/macos/Mac/AlbumenMac.entitlements" "$TARGET/Contents/test-sandbox"
export MOCK_CHANGE_DR=1
expect_failure "different designated requirement"
unset MOCK_CHANGE_DR
grep -Fq "designated requirement differs" "$TEST_TMP/output" || { cat "$TEST_TMP/output"; fail "designated requirement mismatch was not reported"; }
assert_version "$TARGET" old
[[ ! -f "$TEST_TMP/quit.log" && ! -f "$TEST_TMP/open.log" ]] || fail "designated requirement mismatch quit the app"
[[ ! -e "$CACHE/mac-install-staging.noindex" ]] || fail "refused replacement left staging"

(
  quit_mac_app() {
    echo quit >> "$TEST_TMP/quit.log"
    printf '%s\n' "identifier changed-release" > "$MAC_APP/Contents/test-designated"
  }
  select_mac_app
  install_mac_build
) > "$TEST_TMP/output" 2>&1 && fail "identity change during quitting was accepted"
assert_version "$TARGET" old
grep -Fq "designated requirement differs" "$TEST_TMP/output" || { cat "$TEST_TMP/output"; fail "late identity change was not reported"; }
rm "$TARGET/Contents/test-designated"

run_install
[[ "$RC" == "0" ]] || { cat "$TEST_TMP/output"; fail "matching designated requirement failed"; }
assert_version "$TARGET" new
echo "PASS keeps the designated requirement and refuses a different signing identity before quitting"

reset
TARGET="$SYS/AlbumenMac.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
python3 - "$ROOT/mobile/macos/Mac/AlbumenMac.entitlements" "$TARGET/Contents/test-sandbox" <<'PY'
import plistlib,sys
with open(sys.argv[1],"rb") as f: data=plistlib.load(f)
data["com.apple.security.files.bookmarks.document-scope"]=True
with open(sys.argv[2],"wb") as f: plistlib.dump(data,f)
PY
expect_failure "lost bookmark entitlement"
assert_version "$TARGET" old
[[ ! -f "$TEST_TMP/quit.log" ]] || fail "lost bookmark entitlement quit the app"
echo "PASS refuses a replacement that drops an installed app's bookmark entitlement"

# Staging is outside application folders, and termination cleans it up.
reset
TARGET="$SYS/AlbumenMac 2.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
STAGE="$CACHE/mac-install-staging.noindex"
export MOCK_INTERRUPT_COPY=1
expect_failure "interrupted copy"
unset MOCK_INTERRUPT_COPY
assert_version "$TARGET" old
[[ ! -f "$TEST_TMP/quit.log" ]] || fail "interrupted copy quit the app"
[[ ! -e "$STAGE" ]] || fail "termination left staging behind"
[[ "$(cat "$TEST_TMP/ditto.log")" == "$STAGE/new-bundle" ]] || { cat "$TEST_TMP/ditto.log"; fail "staging was not in the development cache"; }

# Simulate a process killed without cleanup, then run again.
mkdir -p "$STAGE"
printf 'Albumen development install staging v1\n' > "$STAGE/.albumen-staging"
make_app "$STAGE/new-bundle" "$MAC_BUNDLE_ID" partial
mkdir -p "$TEST_TMP/outside"
echo keep > "$TEST_TMP/outside/keep"
ln -s "$TEST_TMP/outside" "$STAGE/link-to-outside"
[[ "$(installed_mac_apps)" == "$TARGET" ]] || fail "leftover staging looked like an installed app"
run_install
[[ "$RC" == "0" ]] || { cat "$TEST_TMP/output"; fail "leftover staging blocked install"; }
assert_version "$TARGET" new
[[ ! -e "$STAGE" ]] || fail "successful install left staging"
[[ "$(cat "$TEST_TMP/outside/keep")" == "keep" ]] || fail "cleanup followed a link outside staging"

# A kill between the two moves restores the previous app before installing again.
make_app "$CACHE/previous-AlbumenMac-new.ABC123/$(basename "$TARGET")" "$MAC_BUNDLE_ID" restored
mkdir -p "$STAGE"
printf 'Albumen development install staging v1\n' > "$STAGE/.albumen-staging"
make_app "$STAGE/new-bundle" "$MAC_BUNDLE_ID" partial
mac_staging journal "$TARGET" "$CACHE/previous-AlbumenMac-new.ABC123/$(basename "$TARGET")"
rm -rf "$TARGET"
recover_mac_staging 2> "$TEST_TMP/recovery.log"
assert_version "$TARGET" restored
run_install
[[ "$RC" == "0" ]] || { cat "$TEST_TMP/output"; fail "install after restoring interrupted swap failed"; }
assert_version "$TARGET" new
echo "PASS stages outside application folders and recovers interrupted installs"

# Unowned staging paths and symbolic links are never removed.
for kind in unmarked symlink partial-marker; do
 reset
 TARGET="$SYS/AlbumenMac.app"
 make_app "$TARGET" "$MAC_BUNDLE_ID" old
 mkdir -p "$TEST_TMP/outside"
 echo keep > "$TEST_TMP/outside/keep"
 case "$kind" in
   unmarked)
     mkdir -p "$STAGE"
     echo keep > "$STAGE/keep" ;;
   partial-marker)
     mkdir -p "$STAGE"
     echo other > "$STAGE/.albumen-staging"
     echo keep > "$STAGE/keep" ;;
   symlink)
     printf 'Albumen development install staging v1\n' > "$TEST_TMP/outside/.albumen-staging"
     ln -s "$TEST_TMP/outside" "$STAGE" ;;
 esac
 expect_failure "unowned staging $kind"
 assert_version "$TARGET" old
 [[ -e "$STAGE" ]] || fail "$kind staging path was removed"
 [[ "$(cat "$TEST_TMP/outside/keep")" == "keep" ]] || fail "$kind changed outside data"
 if [[ "$kind" != "symlink" ]]; then
   [[ "$(cat "$STAGE/keep")" == "keep" ]] || fail "$kind staging content changed"
 fi
 [[ ! -f "$TEST_TMP/quit.log" ]] || fail "$kind quit the app"
done

reset
TARGET="$SYS/AlbumenMac.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
CACHE="$SYS/cache"
expect_failure "cache inside applications"
CACHE="$TEST_TMP/cache"
assert_version "$TARGET" old
[[ ! -e "$SYS/cache/mac-install-staging.noindex" ]] || fail "created staging inside applications"
[[ ! -f "$TEST_TMP/quit.log" ]] || fail "cache inside applications quit the app"
echo "PASS leaves unrecognized staging and everything outside Albumen staging unchanged"

# Leftovers from earlier installers beside the app no longer block an update.
reset
TARGET="$USER_APPS/AlbumenMac.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
LEGACY="$USER_APPS/.AlbumenMac-dev-install.Ab12Z9"
make_app "$LEGACY/AlbumenMac.app" "$MAC_BUNDLE_ID" new
run_install
[[ "$RC" == "0" ]] || { cat "$TEST_TMP/output"; fail "legacy staging blocked install"; }
[[ ! -e "$LEGACY" ]] || fail "legacy staging remained"
assert_version "$TARGET" new

reset
TARGET="$USER_APPS/AlbumenMac.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
make_app "$LEGACY/AlbumenMac.app" "$MAC_BUNDLE_ID" new
make_app "$LEGACY/previous-bundle" "$MAC_BUNDLE_ID" saved
expect_failure "legacy folder containing previous app"
assert_version "$LEGACY/previous-bundle" saved
assert_version "$TARGET" old

reset
TARGET="$USER_APPS/AlbumenMac.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
mkdir -p "$TEST_TMP/outside"
make_app "$TEST_TMP/outside/AlbumenMac.app" "$MAC_BUNDLE_ID" old
ln -s "$TEST_TMP/outside" "$LEGACY"
run_install
[[ -L "$LEGACY" ]] || fail "legacy symbolic link was removed"
assert_version "$TEST_TMP/outside/AlbumenMac.app" old
echo "PASS clears recognized staging from earlier installers and preserves other legacy folders"

# Without Spotlight, the fallback finds apps at every depth and refuses deep duplicates.
reset
TARGET="$SYS/One/Two/Three/Four/Five/Six/Seven/AlbumenMac.app"
make_app "$TARGET" "$MAC_BUNDLE_ID" old
(
 export MOCK_SPOTLIGHT_FAIL=1
 select_mac_app
 [[ "$MAC_APP" == "$TARGET" ]]
) || fail "fallback scan missed a deeply nested app"
run_install
[[ "$RC" == "0" ]] || { cat "$TEST_TMP/output"; fail "deeply nested app update failed"; }
assert_version "$TARGET" new
DEEP="$USER_APPS/A/B/C/D/E/F/G/Second.app"
make_app "$DEEP" "$MAC_BUNDLE_ID" old
export MOCK_SPOTLIGHT_FAIL=1
expect_failure "deep duplicate without Spotlight"
unset MOCK_SPOTLIGHT_FAIL
assert_version "$DEEP" old
grep -Fq "$DEEP" "$TEST_TMP/output" || fail "deep duplicate was not reported"
echo "PASS fallback scan finds deeply nested apps and duplicates without Spotlight"

[[ ! -f "$TEST_TMP/sudo.log" ]] || fail "sudo was called"
echo "PASS dev-install replaces one Mac app in place"
