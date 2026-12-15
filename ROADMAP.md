# Roadmap

**First principle: metadata and original quality are never lost.**

The library window, import destinations, compare-import, the Android host, SMB copies through `RcloneStore`, the organize tools, and the Windows workspace job are in the tree. A section that says it is not built is still open. Nothing here is a date.

## Library window

Shipped. `mobile/macos` opens a folder and shows the saved catalog from the data folder. Events start as capture days. Merge, split, rename, move, and reorder are an overlay in `events-overrides` and are replayed onto the next catalog. Albums live in `library-albums`. Flags are annotations in the data folder. Smart albums are rules in `smart-albums`. Places are photos with a location from EXIF GPS or a sidecar. People and pets stay in separate albums in `vision/<library-key>/people-pets.json`. Media types are videos, panoramas, slo-mo, Live Photos, 3D and spatial, RAW, screenshots, and animated images. The photo folder is only read. `albumen-mcp` reads those same records. Organizing writes stay off until `--enable-organize`, return a plan until `--apply` or `--execute`, and write the data folder.

The library server asks for the pairing token on the library routes. `mobile/android/host` pairs with that server and browses Photos (with media-type chips), Events, Places, People & Pets, and Devices & Backup. The token stays in the app's private preferences. The host also backs up the camera roll. The debug APK is not published to a store.

## Import destinations

Shipped. A chosen folder receives add-only originals sorted by capture day. The partial file, the SHA-256 check, and the publish that leaves an existing name in place are in `ingest/src/dest.rs`. Receipts, the destination list, and the fingerprint index stay in the data folder. `albumen compare-import` reads a reference folder and a destination and writes neither tree. The iOS package sends `X-Albumen-Destination` when a destination is chosen, and it records a refusal when that destination is not ready.

## Safety and read-only sources

Shipped. A source is opened read-only. Scan, import, and export read through that root. A destination that resolves inside a source, or is the same path, is refused. There is no override. Export, Takeout import, and iCloud import write nothing unless `--apply` or `--execute` is passed. See [DESIGN_PHILOSOPHY.md](DESIGN_PHILOSOPHY.md), [docs/test-ladder.md](docs/test-ladder.md), and [docs/threat-model.md](docs/threat-model.md).

## Google Takeout and iCloud export

`albumen import-takeout` and `albumen import-icloud` bring a Google Takeout download and an iCloud Photos download, export, or Photos library copy into the library you choose. The source stays read-only. Originals stay bit-exact.

`albumen import-takeout` reads split zip and tgz parts, or an extracted Takeout folder, read-only. Each file is `copy_verify`'d. Takeout JSON, including truncated names, `(1)` suffixes, and `.supplemental-metadata.json`, stays byte-for-byte beside the photo it describes. Capture time and GPS are restored into a new `.albumen.json` sidecar. The original bytes are not modified. A still and a video that share a stem are reported as a Motion Photo pair. The JSONL report lists every unmatched file. Nothing is dropped because of its extension. The default is a dry-run. See [docs/importers/takeout.md](docs/importers/takeout.md).

`albumen import-icloud` reads a multi-part download (zip parts plus Photo Details CSVs), a Photos export, or a copied Photos library, read-only. Originals, edited versions, Live Photo pairs, and AAE/XMP sidecars are `copy_verify`'d. CSVs stay byte-for-byte. Album, favorite, caption, capture time, and GPS metadata is a sidecar export. `Photos.sqlite` is opened `mode=ro&immutable=1`. The report lists every unmatched sidecar. The default is a dry-run. See [docs/importers/icloud.md](docs/importers/icloud.md).

Synthetic fixtures cover both imports. The throughput bench is 100,000 generated items with a budget of 4 hours. It is [`.github/workflows/takeout-scale.yml`](.github/workflows/takeout-scale.yml), on `workflow_dispatch` and a weekly schedule, not on every pull request.

## Sync is not backup

Next, after the importers above. Deletes never propagate. Library content is append-only, and a removal is a tombstone or a hide. The stored original stays. Receivers and importers leave the source and the stored library in place. How that is met, and the gaps that remain, are in [docs/architecture.md](docs/architecture.md).

Test: met on synthetic CI. Two-copy delete-propagation tests run on ubuntu-24.04, windows-2025 and macos-15. They cover a delete, a receiver hide or tombstone, family hides, tombstones and revokes, an additive family update, a live two-library merge, an S3 copy, and MCP. In each, the other copy keeps every original's bytes, name and mtime. `cli/tests/deletes_never_propagate.rs` still rejects an unlink in the receiver, the importers, the CLI and the MCP server. The list of tests and the two kinds of removal are in [docs/architecture.md](docs/architecture.md). Remaining: an `albumen family sync` command, and the real-device soak (XO-52).

## No account lockout

Next, with the item above. There is no vendor account. The library is plain files on the user's own storage, readable without Albumen. Keys and config stay local. Export to a directory needs no service.

Test idea: an offline/no-account restore test. `cli/tests/offline_restore.rs` is that test and runs in CI. It exports a synthetic library and runs `verify-manifest` with a cleared environment, and on Linux with `connect()` blocked.

## Family library

`albumen family` stores each member's originals under `members/<member-id>/` on a local directory or an S3 prefix. The member id is an Ed25519 public key. Logs are append-only and signed. `family manifest` merges them into the shared album view, and `family manifest --key --apply` appends a signed snapshot. Invite, join, and admit use a one-time token and do not create an account. Revoke and hide are log records. They leave the other member's bytes, mtime, and sidecars in place. `albumen family export` copies every member's originals and sidecars in one command, with that member's public key and the signed manifest. It opens each namespace read-only and refuses a destination inside the library. `albumen export`, `albumen-mcp` upload, and `albumen-receive` refuse a destination inside that library. The full rules, including key rotation and sealing, stay in [docs/design/family-sharing.md](docs/design/family-sharing.md). Rotation, sealing, and the rclone prefix are not in this slice.

## Live Photo playback

Not built. A Live Photo would play as the still and its paired video. Both files stay the originals Albumen stored. Playback does not transcode them and does not write a new master.

## Windows and Linux, with macOS

Linux, Windows, and macOS are first-class for the ingest tools. The round-trip suite, the read-only source snapshot, and the in-process scale tests run on `ubuntu-24.04`, `ubuntu-26.04`, `windows-2025`, `windows-latest`, and `macos-15`. `windows-2025` is the pinned image.

Windows opens paths longer than 260 characters, reserved device names, and trailing dots or spaces with the `\\?\` prefix. A destination that already has another spelling of the same name is reported. Named NTFS alternate data streams are copied with the file. Modification time is kept to the 100 ns tick NTFS stores.

`albumen platform-dirs` prints the config and data directories and creates nothing. Linux uses XDG, macOS uses `~/Library/Application Support`, and Windows uses the roaming Known Folder. Pass those paths to another command when you want them.

The `windows-workspace` job on `windows-latest` installs the pinned ExifTool, checks that destination writes stay in `ingest/src/dest.rs`, runs `cargo test --locked --workspace`, and builds `albumen`, `albumen-mcp`, and `albumen-receive`. Each release binary prints a version.

`albumen-receive --keyring` reads the camera password from the Keychain, Windows Credential Manager, or the Secret Service. `--keyring-set` stores it. The password is not printed. `--print-service` prints a launchd plist, a systemd user unit, or a Task Scheduler definition. `--service-dir` with `--apply` writes that file and does not start the service. The definition names `ALBUMEN_RECEIVE_PASSWORD` and does not contain the password.

The test ladder runs on all three. The Windows sandbox rung is [docs/test-ladder.md](docs/test-ladder.md). Details are in [docs/platforms.md](docs/platforms.md).

## Export everything

Shipped as `albumen export` and `albumen verify-manifest`. The command copy-verifies the library, sidecars, and pairs to a directory or `s3://` prefix, writes a SHA-256 manifest, and can be run again without overwriting. See the README.

## Camera-roll background backup spike

`mobile/ios` is the host app and the background upload extension. `mobile/android` is the camera-roll library and host. Each one exports the camera original, uploads it to `albumen-receive`, and accepts the copy only when the client's SHA-256 matches `X-Albumen-Sha256` from `copy_verify`. Nothing in the camera roll is deleted. No transcode on the way in.

### iOS

- `mobile/ios` reads PhotoKit `PHAssetResource` originals. A Live Photo is the still plus the paired video. An edited asset prefers the full-size unadjusted resource when PhotoKit has one. An iCloud-optimized asset is downloaded with `isNetworkAccessAllowed`. If only a derivative is available, the export fails and logs that refusal. Adjustment data is kept as `{filename}.adjustment`. `PHImageManager.requestImage` is not used.
- The package builds with `swift test` on a macOS runner. PhotoKit is present there.
- The receiver password is stored in the Keychain. The host and the background upload extension share it through a keychain access group. The PUT request does not carry it.
- The Xcode host and the `AlbumenBackgroundUpload` extension are in `mobile/ios/Albumen.xcodeproj`. The host requests PhotoKit access and copies `PHAssetResource` originals, so location stays in the file that is uploaded. A background `URLSession` and a background-processing task continue the PUT after the app leaves the foreground. SHA-256 is checked against `X-Albumen-Sha256`. Failures are written to the shared status file and posted as a local notification. Nothing in Photos is deleted. See [docs/mobile-ios-backup.md](docs/mobile-ios-backup.md).
- CI builds that Xcode project on `macos-15` only, with code signing off. A signing identity is not in this repository, and the app is not published.

### Android

Shipped as `mobile/android/host`. The host reads images and video through MediaStore with `setRequireOriginal` and `openFileDescriptor` in mode `"r"`. `ACCESS_MEDIA_LOCATION` is required, because without it MediaStore would strip GPS and the backup does not start. A motion photo is copied whole. The first WorkManager job runs on a network and is aimed at a verified copy within 5 minutes of setup. Later jobs run while the phone is idle, charging, and on a network. A killed pass resumes from a progress file of URI, size, and modified time. The upload counts when `X-Albumen-Sha256` matches, and a mismatch is retried and shown. The receiver password is in Keystore-backed storage. WorkManager input does not contain it. Nothing in the camera roll is deleted or updated. The debug APK is not published to a store. See [docs/mobile-android-backup.md](docs/mobile-android-backup.md).

On Android 14 and newer, choosing **Select photos** is recognized. The host says that Albumen backs up the whole camera roll, shows one **Allow all** button back to full access, and starts the backup once full access is granted. The worker checks the access level before every pass and every item, so a later change to selected photos stops before the next read and shows the same line. An API 34 emulator leg runs this beside API 30. A selected-only backup mode is not built. That is a product decision.

## Connectors

Storage adapters beyond the local directory and the S3 API that exist now:

- rclone for SMB, SFTP, WebDAV, and Backblaze B2. The adapter calls `copy_verify`, and rclone is the transport. CI serves SFTP and WebDAV with rclone and uses MinIO as the B2 stand-in. An SMB integration test runs when `ALBUMEN_SMB_HOST` is set. A mounted SMB share is a filesystem directory.
- Camera-to-cloud: `albumen-receive` accepts WebDAV, SFTP, and FTP and stores each file with `copy_verify`. `--pair` adds a TLS WebDAV listener and a pairing QR pinned by certificate fingerprint. S3 upload from a camera, and tethered USB import, are still open. Described in [docs/architecture.md](docs/architecture.md).
- Synced Google Drive and Dropbox folders stay a `LocalStore` root. Albumen reads and copies that folder as a filesystem, so the stored file is the file in the folder.

Each connector refuses to overwrite, preserves the filename and mtime, and reports done only after the SHA-256 check.

## Smart tags

Long-term, not built, and not part of current import work. Smart tags start with eyes open or closed, to help pick the best shot in a burst. Tagging runs on the device only, with no private server. Tags live in Albumen's own rebuildable index and are never written into original files.

In real testing, the eye-landmark openness score from Apple Vision did not reliably detect a blink: a photo with closed eyes scored as more open than nearby shots with open eyes. The plan is a small Core ML blink classifier, or a better landmark-based method, whose license allows redistribution in an Apache-2.0 app.
