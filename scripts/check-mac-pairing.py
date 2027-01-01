#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""R7: the Mac pairing sheet shows one state with an action, and folder choices persist."""
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
FILES = {
    "views": "mobile/macos/Shared/LibraryViews.swift",
    "state": "mobile/macos/Shared/PairingState.swift",
    "app": "mobile/macos/Mac/AlbumenMacApp.swift",
    "model": "mobile/macos/Shared/LibraryModel.swift",
    "package": "mobile/macos/Package.swift",
    "project": "mobile/macos/Albumen.xcodeproj/project.pbxproj",
    "tests": "mobile/macos/DataFolderTests/PairingStateTests.swift",
}


def section(text, start, end):
    a = text.find(start)
    if a < 0:
        return ""
    b = text.find(end, a + len(start))
    return text[a:] if b < 0 else text[a:b]


def problems(src):
    found = []

    def need(ok, message):
        if not ok:
            found.append(message)

    views = src["views"]
    panel = section(views, "struct PairingPanel: View", "private struct ConnectionSheetHeightKey")
    content = section(panel, "struct PairingContent: View", "\n#endif")
    state = src["state"]
    for name in ["noLibrary", "startingServer", "ready", "noNetwork", "serverFailed"]:
        need(re.search(r"\b" + name + r"\b", section(state, "enum PairingState", "enum Action")) is not None,
             "pairing state is missing " + name)
    need(content.count("Button(") == 1, "pairing content must render one primary button")
    need(content.count("Text(state.message)") == 1, "pairing content must render one state message")
    need(len(re.findall(r"\bText\(", content)) == 2, "pairing content must render only its title and state message")
    need("Wi-Fi" not in content, "pairing content must take network wording from its state")
    need("folderAccess.choose(model: model)" in panel, "pairing sheet must open the photo folder picker")
    need("PairingNetwork.current()" in panel and "PairingState.map(" in panel,
         "pairing sheet must derive its state from the current network interfaces")
    need("waiting for a local network address" not in views, "pairing must not infer a missing network from an absent server")
    need("getifaddrs" in state and "isLocalInterface" in state, "network detection must inspect local interfaces")

    access = section(src["app"], "final class MacFolderAccess", "struct MacLibraryFolderRow")
    need("NSOpenPanel()" in access and "model.openFolder(url)" in access,
         "the shared picker must open the chosen folder")
    opening = section(src["model"], "func openFolder(_ url: URL) async", "private func unused")
    opening = opening[:opening.find("#else")] if "#else" in opening else opening
    saved = opening.find("try LibraryBookmark.save(url)")
    started = opening.find("LanHost.shared.start(library: url)")
    need(saved >= 0 and started > saved, "opening a Mac library must save its bookmark before starting the server")
    need("MacFolderAccess.shared.selectionFailure" in opening, "a failure to save the library must be shown")

    host = section(src["app"], "final class LanHost", "final class AgentConfig")
    need("proc.standardError = errors" in host and "failure = reason" in host,
         "the library server's actual error must be kept")

    devices = section(views, "struct DevicesRolesSheet: View", "struct SmartAlbumSheet")
    role = section(devices, "private func chooseMacRoleFolder", "private func sourceChooser")
    need("MacRoleFolders.shared.save(" in role, "Devices folder choices must be saved without needing a server")
    need("host.archiveDirectory = path" not in devices and "host.sourceDirectory = path" not in devices,
         "Devices must persist a folder before displaying it")
    need("MacLibraryFolderRow(model: model)" in devices, "Devices settings must offer the photo folder")
    need("MacRoleFolders.shared.restore(" in src["app"], "saved Devices folders must regain access at launch")
    need('"PairingState.swift"' in src["package"], "pairing state must be included in unit tests")
    need(src["project"].count("PairingState.swift in Sources") >= 4,
         "pairing state must be included in the app project")
    for test in ["testEveryPairingStateHasOneClearMessageAndAction",
                 "testFolderChosenBeforeAnyLibraryServerExistsSurvivesReload"]:
        need("func " + test in src["tests"], "missing test " + test)
    return found


def load(revision=None):
    result = {}
    for key, rel in FILES.items():
        if revision:
            p = subprocess.run(["git", "-C", str(ROOT), "show", revision + ":" + rel],
                               capture_output=True, text=True)
            result[key] = p.stdout if p.returncode == 0 else ""
        else:
            p = ROOT / rel
            result[key] = p.read_text() if p.exists() else ""
    return result


def self_test(src):
    mutations = [
        ("views", "Text(state.message)", 'Text("Waiting")'),
        ("views", "folderAccess.choose(model: model)", "dismiss()"),
        ("views", "MacRoleFolders.shared.save(", "unsavedFolder("),
        ("model", "try LibraryBookmark.save(url)", "try somethingElse(url)"),
        ("app", "proc.standardError = errors", "proc.standardError = FileHandle.nullDevice"),
    ]
    for key, old, new in mutations:
        changed = dict(src)
        if old not in changed[key]:
            return False
        if key == "views" and old == "Text(state.message)":
            a = changed[key].index("struct PairingContent: View")
            changed[key] = changed[key][:a] + changed[key][a:].replace(old, new)
        else:
            changed[key] = changed[key].replace(old, new)
        if not problems(changed):
            return False
    return True


def main():
    revision = sys.argv[2] if len(sys.argv) == 3 and sys.argv[1] == "--revision" else None
    src = load(revision)
    found = problems(src)
    if "--self-test" in sys.argv and not found and not self_test(src):
        found.append("the pairing check did not detect a regression")
    for item in found:
        print("PAIRING CHECK: " + item)
    if found:
        return 1
    print("PAIRING CHECK OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
