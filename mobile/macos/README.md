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
DEVELOPMENT_TEAM=YOURTEAMID scripts/build-apple.sh
```

The script builds `albumen-mcp` with the default Cargo features, copies it into `AlbumenMac.app/Contents/MacOS/albumen-mcp`, ad-hoc signs the app, and opens it. The build stops if that binary is missing or `--version` does not run. It then builds `AlbumenIOS.app`, installs it on the connected iPhone, and launches it. The first iPhone launch may need you to open Settings, General, VPN & Device Management, and trust the developer certificate.

To build only the Mac app, omit `DEVELOPMENT_TEAM`. To use another bundle id prefix:

```bash
ALBUMEN_BUNDLE_PREFIX=photos.example.albumen DEVELOPMENT_TEAM=YOURTEAMID scripts/build-apple.sh
```

The Mac and iPhone apps share the id `<prefix>.ios` for universal purchase. The default Mac id comes from the AlbumenMac Release configuration in the Xcode project. The default prefix is `photos.albumen.browse`. `ALBUMEN_MAC_BUNDLE_ID` can set an exact Mac id.

`ALBUMEN_NO_OPEN=1` skips opening the Mac app. `DEVICE_UDID` picks one iPhone when more than one is connected.

## Try it

On the Mac, choose a folder once. Albumen remembers it in the data folder and does not ask again after a relaunch or an update. The first time a folder has no saved catalog, the app walks it and writes that catalog in the data folder, keyed by the folder's path. A later launch reads the catalog and fills the grid without opening the folder. Rescan walks again, reuses a directory whose time still matches, and replaces the catalog when the walk finishes. The originals stay the source of truth. `AlbumenMac --library /path/to/photos` sets that folder with no dialog, and so does an agent that starts `albumen-mcp` with the same `--library` and `ALBUMEN_HOME`.

```bash
scripts/test-apple.sh
```

On the iPhone, Library, Photos on this iPhone. The prompt says Albumen shows the photos and does not change them. Or choose a folder. Events and Photos use the same dark grid.

## What this machine cannot check

A Linux checkout has no Xcode. `scripts/build-apple.sh` exits there before it compiles. Confirm on the Mac: the Mac app opens, a fixture folder stays unchanged, previews appear under Application Support, and the iPhone app installs with the personal team.

## TestFlight and Mac App Store builds

For day-to-day installs, `scripts/dev-install.sh` installs on a connected iPhone with devicectl and replaces the Mac app in place. For an over-the-air update of both apps, run `scripts/requirements-gate.sh` for the current commit and then `scripts/ota-publish.sh`. This uploads that commit to internal TestFlight using `scripts/archive-ios-testflight.sh` and `scripts/archive-macos-testflight.sh` with `ALBUMEN_UPLOAD=1`, and gives both apps the same build number.


For the Mac, scripts/dev-install.sh first asks Spotlight for the bundle id and also scans every depth of /Applications and ~/Applications (or ALBUMEN_MAC_APPLICATION_DIRS). It does not look inside other application bundles or follow links to other folders. Updates keep the installed sandbox signing identity and stage the new app in the development cache on the same volume.

scripts/archive-macos-testflight.sh builds a sandboxed Albumen Mac app. On first run, choose the photo folder in the main window. The same choice is available in the Pair iPhone sheet, Settings, and File > Choose Folder…. Albumen saves a read-only, security-scoped bookmark in its sandbox container. If that bookmark is missing or can no longer restore access, Albumen leaves the library closed and asks you to choose the folder again. Local builds made with scripts/build-apple.sh are unsandboxed and remember a plain folder path.

Every Xcode build of AlbumenMac generates its app icon with scripts/generate-macos-appicon.py, including builds from a clean checkout.

### External agents and the sandboxed app

The albumen-mcp inside the sandboxed app is signed to inherit Albumen's sandbox. Only the Albumen app launches it. An external agent cannot start that copy directly.

To connect an external agent, install the standalone albumen-macos-arm64 release from [Albumen releases](https://github.com/jay-the-maker/albumen/releases), or build one from this repository with cargo build --release --locked -p albumen-mcp. In the Albumen settings' Agents panel, replace /absolute/path/to/albumen-mcp in the configuration with the standalone executable's path. Allow the external agent to read the photo folder if macOS asks. The standalone agent keeps its own index and cache in ~/Library/Application Support/albumen-agents, separate from the sandboxed app's data, and reads the original library without writing to it.

## Serving the phone library from the Mac app

The Mac app starts its bundled albumen-mcp --serve-lan for the folder the person chose. A sandboxed TestFlight or Mac App Store build keeps access to that folder with the saved security-scoped bookmark, and the helper inherits the app sandbox. Sharing is on by default: the library stays available to paired devices while the window is closed.

The first launch turns on Open Albumen at Login, so the app starts again after a restart or a TestFlight update and serves the saved folder. Turning that login item off is remembered.

The sandboxed app keeps its own data folder inside its container. It cannot read the data folder of an earlier unsandboxed library server, so paired devices and the saved port stay with that earlier server. A phone pairs with the app by scanning the QR code in Settings, Pair iPhone.
