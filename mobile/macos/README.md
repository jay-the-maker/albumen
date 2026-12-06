# Albumen on Mac and iPhone

Two library apps share one grid. The Mac app reads a folder you choose. The iPhone app reads the photos on that iPhone, or a folder you choose. Both open files for reading. Albumen's own files, including preview cache and the remembered folder, stay in its data folder:

- Mac data folder, shared with `albumen-mcp`: `ALBUMEN_HOME` when it is set, otherwise `~/Library/Application Support/albumen`
- Mac preview cache: `~/Library/Application Support/albumen/browser`
- iPhone: the app's Application Support directory

The checked-in Xcode project is what `xcodebuild` uses. `project.yml` describes the same targets for XcodeGen. Regenerating is optional. The apps do not use iCloud, push, or an app group, so a free personal team can install the iPhone app.

This is separate from the camera-roll backup in `mobile/ios`.

## On a Mac with Xcode

1. Install Xcode from the App Store, open it once, and accept the license. In Xcode, Settings, Accounts, sign in with the Apple ID you use on the iPhone. Note the team id under the team name.
2. Connect the iPhone with a cable. Unlock it, tap Trust, and keep it unlocked. On the iPhone, Settings, Privacy & Security, Developer Mode, turn Developer Mode on if the phone asks, then restart.
3. In the repository:

```bash
git fetch origin cursor/mac-app-shell-ff9d
git switch cursor/mac-app-shell-ff9d
DEVELOPMENT_TEAM=YOURTEAMID scripts/build-apple.sh
```

The script builds `albumen-mcp` with the default Cargo features, copies it into `AlbumenMac.app/Contents/MacOS/albumen-mcp`, ad-hoc signs the app, and opens it. The build stops if that binary is missing or `--version` does not run. It then builds `AlbumenIOS.app`, installs it on the connected iPhone, and launches it. The first iPhone launch may need you to open Settings, General, VPN & Device Management, and trust the developer certificate.

To build only the Mac app, omit `DEVELOPMENT_TEAM`. To use another bundle id prefix:

```bash
ALBUMEN_BUNDLE_PREFIX=photos.example.albumen DEVELOPMENT_TEAM=YOURTEAMID scripts/build-apple.sh
```

The Mac id is `<prefix>.mac`. The iPhone id is `<prefix>.ios`. The default prefix is `photos.albumen.browse`.

`ALBUMEN_NO_OPEN=1` skips opening the Mac app. `DEVICE_UDID` picks one iPhone when more than one is connected.

## Try it

The first launch asks for a photo folder once. Albumen stores that choice in `paths.json` in its data folder, the same record the library core reads, and opens it on the next launch and after an update. Settings, Library, Choose folder, picks a different folder. A data folder inside the photo folder is refused, and nothing is written there. `AlbumenMac --library /path/to/photos` sets that folder with no dialog, and so does an agent that starts `albumen-mcp` with the same `--library` and `ALBUMEN_HOME`. The window is a black photo grid with the days listed in the Events sidebar. The grid fills while the walk is in progress. A later launch continues from the checkpoint in the data folder.

```bash
scripts/test-apple.sh
```

On the iPhone, Library, Photos on this iPhone. The prompt says Albumen shows the photos and does not change them. Or choose a folder. Events and Photos use the same dark grid.

## What this machine cannot check

A Linux checkout has no Xcode. `scripts/build-apple.sh` exits there before it compiles. `swift test --package-path mobile/macos` checks the remembered-folder record. Confirm on the Mac: the Mac app opens, the first launch asks once, a relaunch opens the same folder, a fixture folder stays unchanged, previews appear under Application Support, and the iPhone app installs with the personal team.
