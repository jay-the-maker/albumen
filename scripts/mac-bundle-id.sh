#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Print the bundle id of the Mac app. The AlbumenMac Release configuration in
# mobile/macos/Albumen.xcodeproj is the source for development and release builds.
#
#   ALBUMEN_MAC_BUNDLE_ID   use this exact bundle id
#   ALBUMEN_BUNDLE_PREFIX   use a custom prefix, keeping the project's suffix
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 - "$ROOT/mobile/macos/Albumen.xcodeproj/project.pbxproj" \
  "${ALBUMEN_MAC_BUNDLE_ID:-}" "${ALBUMEN_BUNDLE_PREFIX:-}" <<'PY'
import pathlib, re, sys

path, exact, prefix = sys.argv[1:]

def fail(message):
    print("Mac bundle id: " + message, file=sys.stderr)
    sys.exit(1)

text = pathlib.Path(path).read_text()
objects = {}
for match in re.finditer(r"(?ms)^\t\t([A-Za-z0-9_]+)(?:\s*/\*.*?\*/)?\s*=\s*\{\n(.*?)^\t\t\};", text):
    objects[match.group(1)] = match.group(2)

def value(body, key):
    m = re.search(r"(?:^|[;\n])\s*" + re.escape(key) + r"\s*=\s*(?:\"([^\"]*)\"|([^;\n]*))\s*;", body)
    return None if not m else (m.group(1) if m.group(1) is not None else m.group(2).strip())

def release_id(target):
    for body in objects.values():
        if value(body, "isa") == "PBXNativeTarget" and value(body, "name") == target:
            m = re.search(r"buildConfigurationList\s*=\s*(\w+)", body)
            configs = objects.get(m.group(1), "") if m else ""
            for key, cfg in objects.items():
                if re.search(r"\b" + re.escape(key) + r"\b", configs) and value(cfg, "name") == "Release":
                    result = value(cfg, "PRODUCT_BUNDLE_IDENTIFIER")
                    if result:
                        return result
    fail("could not read the Release bundle id of " + target + " from " + path)

bundle = exact
if not bundle:
    bundle = release_id("AlbumenMac")
    if prefix:
        ios = release_id("AlbumenIOS")
        if ios.endswith(".ios"):
            default = ios[:-4]
            if prefix != default:
                if bundle == default or bundle.startswith(default + "."):
                    bundle = prefix + bundle[len(default):]
                else:
                    bundle = prefix + "." + bundle.rsplit(".", 1)[-1]
        else:
            fail("could not apply a custom prefix to " + bundle)

if not re.fullmatch(r"[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+", bundle):
    fail("invalid bundle id: " + bundle)
print(bundle)
PY
