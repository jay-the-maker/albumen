# Roadmap

**First principle: metadata and original quality are never lost.**

Albumen is early. This list is the work that is not in the tree yet, plus the importers that close the gap between a read-only archive and a storage backend. Nothing here is a date.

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

- rclone for SMB. SFTP, WebDAV, and Backblaze B2 already go through `RcloneStore`: the adapter calls `copy_verify`, and rclone is the transport. CI serves SFTP and WebDAV with rclone and uses MinIO as the B2 stand-in.
- Camera-to-cloud: `albumen-receive` accepts WebDAV, SFTP, and FTP and stores each file with `copy_verify`. `--pair` adds a TLS WebDAV listener and a pairing QR pinned by certificate fingerprint. S3 upload from a camera, and tethered USB import, are still open. Described in [docs/architecture.md](docs/architecture.md).
- Synced Google Drive and Dropbox folders stay a `LocalStore` root. Albumen reads and copies that folder as a filesystem, so the stored file is the file in the folder.

Each connector refuses to overwrite, preserves the filename and mtime, and reports done only after the SHA-256 check.

## Linux and NAS

A home NAS holds the library as a folder of ordinary files. The NAS is the home, not an add-on. The gates below are the checks for that folder, in order. A gate is Shipped when the pass condition is met on `main`. Work that exists only on `cursor/integration-2026-12-13` is on the integration branch, not yet merged. Nothing here is a date. The measures are reliability, fidelity, respect, and control.

### LN0. Bit-exact dated tree

Partial. Pass: every original will be the camera bytes, in a plain dated folder such as `YYYY/YYYY-MM-DD/`, and that folder will open without Albumen.

`copy_verify` stores the bytes it read and leaves the source unchanged (`ingest/src/store.rs`). The receiver keeps the camera filename and records the camera directory in a `.albumen.json` sidecar (`receive/src/store.rs`). `albumen export` keeps the relative paths of the library it copies (`ingest/src/export.rs`). `cli/tests/offline_restore.rs` reads that export with a cleared environment. The default import-destination layout `{YYYY}/{YYYY-MM-DD}` is on the integration branch, not yet merged (`ingest/src/import_dest/layout.rs`). The receiver library on that branch still stores by camera filename.

### LN1. User metadata outside the photo folders

Partial. Pass: user edits, tags, ratings, and date corrections that Albumen records will be stored as plain-text day-packed metadata outside the photo folders, which will scale to petabytes without touching the originals. Standard per-file `.xmp` sidecars will be generated on export or through an opt-in setting, and the original bytes will stay as they were.

Existing `.xmp` and `.aae` sidecars are copied with the original (`ingest/src/discover.rs`). `albumen import-takeout --derive-xmp` writes a new XMP from Takeout JSON and leaves the original untouched (`ingest/src/takeout.rs`). The flag is off unless it is passed. A rating, flag, or favorite set in Albumen is stored in `notes.json` in the data folder (`mcp/src/notes.rs`).

### LN2. Rebuildable index

Shipped. Pass: deleting the index and opening the library again restores the file list and the metadata that lives in the files and sidecars.

`LibraryIndex::open` lists the library through a read-only root. A missing index, or a file whose first line is not `albumen-index/1`, is built again from those directories (`ingest/src/index.rs`). Search reads capture date, camera, lens, GPS, keywords, and captions from the files and from XMP or AAE sidecars (`mcp/src/metadata.rs`). The saved index lives outside the library. A separate SHA-256 fingerprint index, a SQLite file in the data folder that stores no path and no file bytes, is on the integration branch, not yet merged (`mcp/src/fingerprint.rs`).

### LN3. No database holds the only copy

Partial. Pass: removing every database will leave the originals, their embedded metadata, and their sidecars readable.

On `main` those bytes are the files. Search does not keep a catalog that replaces a caption or a GPS point (`docs/architecture.md`). An iCloud `Photos.sqlite` is opened `mode=ro&immutable=1` and is not the library (`ingest/src/photos_library.rs`). Ratings, flags, favorites, and album notes Albumen writes live in the data folder (`mcp/src/notes.rs`). The fingerprint SQLite on the integration branch holds hashes that can be computed again from the files. It is on the integration branch, not yet merged.

### LN4. Manifest beside the files

Partial. Pass: a SHA-256 manifest will sit beside the files, and `sha256sum -c` on that manifest will exit 0.

`albumen export` writes `<destination>/ALBUMEN-MANIFEST.txt` (`cli/src/main.rs`). Each line is the SHA-256, the byte length, and the relative path, under a `# albumen-manifest-v1` header (`ingest/src/export.rs`). `albumen verify-manifest` checks that file. `sha256sum -c` reads a hash, then two spaces or a space and an asterisk, then the path. The export line carries the byte length as well, so that command does not check this manifest. `ingest/tests/real_corpus.rs` parses sha256sum lines from an external `sanitized.sha256`. Albumen does not write that form beside the library.

### LN5. Scheduled scrub

Roadmap. Pass: a schedule will re-hash every stored file, write a report, and leave a match in place. That report will be the one the self-healing scrub-and-repair work reads.

Neither tree has that schedule or that shared report. `albumen verify-manifest` checks an export when a person runs it. A checksum mismatch names both hashes (`ingest/src/export.rs`).

### LN6. Headless receive image

Roadmap. Pass: a headless `albumen-receive` image will be published for `linux/amd64` and `linux/arm64`, and a `docker-compose` file will run it.

The Dockerfile builds `albumen-mcp` and starts `albumen-mcp --library /library` (`Dockerfile`). CI builds that image on `ubuntu-24.04` (`.github/workflows/ci.yml`). The publish workflow pushes `ghcr.io/jay-the-maker/albumen-mcp` (`.github/workflows/publish-mcp.yml`). Release archives include an `albumen-receive` binary for Linux `x86_64` and `aarch64` (`.github/workflows/macos-binaries.yml`). `albumen-receive --print-service` prints a systemd user unit and does not start it (`receive/src/service.rs`). `GET /albumen/destinations` and a destination upload are on the integration branch, not yet merged (`receive/src/webdav.rs`, `receive/src/destinations.rs`).

### LN7. NAS application catalogs

Roadmap. Pass: that same image will install from the application catalog on Unraid, on TrueNAS, and on Synology.

No catalog package for those three is in either tree.

### LN8. Low-memory board

Roadmap. Pass: the headless image will complete a verified receive on a low-memory Raspberry Pi.

No board job and no memory budget for that receive are in either tree. Library memory stays constant as the file count grows (`docs/scale.md`). That bound is the library, and it is a separate check from this gate.

### LN9. Snapshots on ZFS and Btrfs

Partial. Pass: it will be possible to snapshot a library on ZFS and a library on Btrfs, and each original in the snapshot will match the stored file. Albumen will add files and will not rewrite a stored original.

New files are created and renamed in `ingest/src/dest.rs`. A source is opened read-only (`ingest/src/source.rs`). Neither tree runs a ZFS or Btrfs snapshot test.

### LN10. Files Albumen did not write

Shipped. Pass: after every command, a file Albumen did not create still has the same bytes, mtime, mode, and extended attributes.

`SourceRoot` opens `O_RDONLY` and, on Linux, `O_NOATIME` when the kernel allows it (`ingest/src/source.rs`). Scan records drift and leaves the file (`ingest/src/scan.rs`). `cli/tests/source_readonly.rs` and `cli/tests/scan_source_untouched.rs` check the source. A destination that already holds different bytes is left in place (`ingest/src/local.rs`). `scripts/check-dest-writes.py` fails the CI job when production code writes outside `ingest/src/dest.rs` (`.github/workflows/ci.yml`). The integration branch also refuses a writable SQLite open outside `mcp/src/fingerprint.rs`. That extra check is on the integration branch, not yet merged.

### LN11. Read-only mounts

Partial. Pass: scan, search, and verify will finish on a library mounted read-only, and the mount will be unchanged.

Commands open the library through `SourceRoot`. The test ladder runs them again after the tree is made unwritable (`docs/test-ladder.md`, `cli/tests/source_readonly.rs`). The MCP image mounts `/library` read-only, and `scripts/check-library-mount.sh` checks that create, modify, rename, and delete fail while the host bytes stay. That script reads the file with the shell. On the integration branch, not yet merged, a volume probe reads `/proc/self/mountinfo` and reports a mount whose option is `ro` (`ingest/src/import_dest/volume.rs`). Placement then refuses that destination.

### LN12. Index an existing tree in place

Shipped. Pass: pointing Albumen at an existing folder builds an index and does not copy those files.

`albumen scan` hashes the folder and writes the manifest outside it (`ingest/src/scan.rs`, `cli/src/main.rs`). `LibraryIndex` lists that same folder (`ingest/src/index.rs`). On the integration branch, not yet merged, a dated tree can be recognized by reading directory names (`ingest/src/import_dest/layout.rs`), and an unmounted SMB share can be a destination through `RcloneStore::smb` (`ingest/src/rclone.rs`). A mounted share on `main` is a directory.

### LN13. Duplicates by hash

Shipped. Pass: a SHA-256 with more than one path is reported, and no file is removed.

The `duplicates` tool groups provenance by SHA-256. With no index file it groups the provenance log in memory and writes nothing (`mcp/src/dedup.rs`, `mcp/src/tools.rs`). `dedup_refresh` rewrites `duplicates.json` in the data folder when apply is set, and does not unlink. `mcp/tests/dedup.rs` checks the sources and the stored files. A delete, remove, unlink, or move tool is refused (`mcp/src/gate.rs`). The receiver answers that the same bytes are already stored and leaves that file in place (`receive/src/store.rs`). On the integration branch, not yet merged, an opt-in `dedup_across_names` can skip storing a second copy of the same hash. It leaves the file that is already there (`ingest/src/import_dest/place.rs`).

### LN14. No telemetry and no account

Shipped. Pass: the library works with no account, and no command sends telemetry.

There is no account (`DESIGN_PHILOSOPHY.md`, `docs/friction.md`). `cli/tests/offline_restore.rs` exports and runs `verify-manifest` with a cleared environment, and on Linux with `connect()` blocked. Diagnostics report `"telemetry": false` (`mcp/src/diag.rs`, `mcp/tests/diagnostics.rs`). The optional ONNX build calls `with_telemetry(false)` (`mcp/src/faces_onnx.rs`). `scripts/no-unexpected-egress.sh` fails a connection the command did not name.

### LN15. CLI and readable logs

Partial. Pass: every library action will have a command, and the log will be lines a person can read.

`albumen` implements export, scan, import-takeout, import-icloud, family, receive hide and unhide, ledger, verify-manifest, platform-dirs, completions, and gui (`cli/src/main.rs`). `albumen-receive` is the listener. A stored camera file prints `camera-verify` with the protocol, the byte length, and the SHA-256 (`receive/src/store.rs`). Activity is JSON lines in `diagnostics/activity.jsonl` (`mcp/src/diag.rs`, `docs/diagnostics.md`). The duplicate report is an MCP tool and a page in `albumen gui` (`cli/tests/gui_duplicates.rs`). On the integration branch, not yet merged, `albumen browse` serves the library page on this computer (`cli/src/browse.rs`) and a LAN server listens for a paired phone (`mcp/src/lan.rs`).

### LN16. An upgrade keeps the library

Partial. Pass: a library from the previous release will still verify with the new binary, and a test will fail when it does not.

The library is the files. A saved index whose first line is not `albumen-index/1` is ignored and built again from the directories (`ingest/src/index.rs`). Neither tree has a test that opens a library written by an older binary and checks `verify-manifest`.
