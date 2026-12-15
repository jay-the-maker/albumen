# Roadmap

**First principle: metadata and original quality are never lost.**

Albumen is early. This list is the work that is not in the tree yet, plus the importers that close the gap between a read-only archive and a storage backend. Dates appear only in the iOS App Store section, and they are the proposal recorded there.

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

## iOS App Store: photo storage you own

Jay approved this goal on 2026-12-14. The feeling at launch will be: "I installed it, paired it in a minute, my first photos were verified, and it told me the truth when something failed." That is enough to deserve the slot. The measures are reliability, fidelity, respect, and control.

The listing will say photo storage you own. It will be an archive of originals the user keeps. A cleaner and a vault are outside this version. v1 will have no rating prompt and no ads. App Store metadata will carry no comparison with another service (App Review guideline 2.3.7).

The headline pillars, in order, are Open source, Free forever, Archival-grade, Robust, and Self-healing. Open source is Apache-2.0, the license in this repository. Jay added it as a headline pillar on 2026-12-14. The subtitle will be "Archival-grade, free forever". Archival-grade means the stored file is the original, bit-exact, and SHA-256 verified. Free forever means the backup, the original, and export stay available with no purchase. The v1 listing will name Open source, Free forever, Archival-grade, and Robust. Self-healing is the fifth pillar. It will be added to the listing only once the scrub-and-repair work ships. v1 will list without it. AC11 and AC14 require AC9b and do not require AC9a.

### Decisions on 2026-12-14

AC0 is green. Jay decided D1, D2, and D3 on 2026-12-14.

D1 is verify, then tell. A Verified months view will show the total GB verified and will mark a month ready only when 100% of its items are SHA-256 verified on the receiver. That view is not built. The user deletes in Photos themselves. Albumen never deletes. The iOS app never calls a PhotoKit change request: no `PHAssetChangeRequest`, no `performChanges`, and no `deleteAssets`.

D2 is no Apple Developer Program enrollment yet. AC1 to AC6 pass on Jay's own iPhone with Xcode's free personal-team signing first. Enrollment waits for that result and for Jay's own yes.

D3 is the positioning in this section, including the pillar order and the subtitle. Open source (Apache-2.0) is part of that positioning.

### What the first listing includes

The first listing will be an iOS app with one purpose: back up originals, including Live Photo pairs and adjustment data, to a paired receiver, and verify the copy. Setup will be a QR pair (not yet built in the backup app; the scanner exists only in the viewer app). `mobile/ios` parses an `albumen-pair://` URI and does not open the camera. The scanner is `QRScanner` in `mobile/macos/iOS/AlbumenIOSApp.swift`, on `cursor/integration-2026-12-13`, and that file is not on main. Background continuation is in the tree and is unproven on a device until AC2. A status screen and a failure notification will tell the truth on a device when something fails. The simulator already writes the status line. A device notification is AC9. The Verified months ledger will be the space view from D1.

The first listing will have no account, no ads, no analytics, no purchase, and no rating prompt.

The Mac library window, browsing, smart albums, people and pets, and sidecar viewing stay on their own roadmap work. They are not required for the first verified copy. The Android host stays a debug APK and is outside this listing. Delete, move, and clean-up stay out. The bytes will stay on the receiver the user pairs. There will be no telemetry in the app. Activation will be read from App Store Connect and from GitHub.

### Self-healing and robust

Self-healing does not exist yet. The work will be a scheduled re-verify, a scrub, of stored files against the ledger SHA-256. On a mismatch or a missing file, Albumen will re-copy from the device original or from a second destination, and will log that repair in the status line and the activity log. The bad copy will move to a quarantine folder in Albumen's own state or destination area. The user's sources will stay read-only. The repair will not overwrite a file, and it will not destroy a copy.

Robust will mean an interrupted transfer resumes, no failure is silent, and the status line names what was verified and what failed. That claim is AC9b, and it is part of v1. Self-healing is AC9a, and it is not part of v1.

AC9b sits on the path from AC9 to AC10. AC9a sits beside that path: it starts once AC9 is green, and AC9b, AC10, AC11, and AC14 do not wait on it. The original AC numbers stay stable.

### Cleartext

`NSAllowsArbitraryLoads` is set to true in these files:

- `mobile/ios/App/Info.plist` (the host app)
- `mobile/ios/BackgroundUpload/Info.plist` (the upload extension)
- `mobile/ios/SimulatorHost/Info.plist` (the simulator host; this file also sets `NSAllowsLocalNetworking`)

The plan is to remove `NSAllowsArbitraryLoads` from those three files. Pinned-TLS pairing (`albumen-receive --pair`) will be the default path. Cleartext will be allowed only for local networking, through `NSAllowsLocalNetworking`, when a local receiver needs it, with `NSLocalNetworkUsageDescription` when the OS asks for that string. This section records the plan. The plists are unchanged here. That removal is gate AC6.

### Ordered acceptance gates

Gates run in order. A later gate on the v1 path starts when the earlier one is green. AC4a, AC7a, AC9a, and AC9b are new, and AC0 to AC14 keep their numbers. AC4a extends AC4: `SourcePolicyTests` will cover `mobile/macos` as well as `mobile/ios`. AC7a is the re-hash the Verified months ledger needs, and AC8 starts when AC7a is green. AC9b (robust) sits after AC9 and before AC10. AC9a (self-healing) starts when AC9 is green and does not block AC9b, AC10, AC11, or AC14. The v1 listing and submit require AC9b and do not require AC9a. A row that needs Jay's account, his money, his phone, or his name is marked Jay.

| # | Criterion | Measurable gate | Who |
| --- | --- | --- | --- |
| AC0 | Decisions D1 to D3 recorded. Jay decided them on 2026-12-14. D1 is verify, then tell. D2 is no enrollment until AC1 to AC6 pass on his iPhone with Xcode's free personal team. D3 is the positioning in this section, including Open source (Apache-2.0). This gate is green. | The decisions are written in this section, dated 2026-12-14. | Jay |
| AC1 | The build runs on a physical iPhone and completes a real backup. | A 1,000-item library (synthetic plus Jay's own phone; no real photos leave the machine): 0 SHA-256 mismatches; kill and relaunch resumes; 99.9% of items verified within 24 h (the budget in [docs/performance-budgets.md](docs/performance-budgets.md)). The first try uses Xcode's free personal team. The project's app-group and keychain-group entitlements may need the paid program; test that and report it. | Jay |
| AC2 | The background path the simulator cannot prove. | On device, with logs: a background `URLSession` finishes after the app is suspended; `BGProcessingTask` `photos.albumen.backup.refresh` runs; the upload extension launches. Two devices or two iOS versions. | Jay |
| AC3 | Setup is short and fast. | At most 4 steps ([mobile/ios/SimulatorTests/phone-friction-steps.txt](mobile/ios/SimulatorTests/phone-friction-steps.txt); CI fails above 5). The first verified copy is at most 5 minutes from setup, measured on device. | Software Lead |
| AC4 | A photo stays in Photos until the user removes it there. | `SourcePolicyTests` is green, and a scan of the release binary shows no reference to `deleteAssets`, `performChanges`, or `PHAssetChangeRequest`. | Software Lead |
| AC4a | `SourcePolicyTests` will cover the iOS backup sources and the Mac sources. | The test will walk Swift sources under `mobile/ios` and `mobile/macos`. Today `mobile/ios/Tests/AlbumenUploadTests/SourcePolicyTests.swift` walks `mobile/ios` only (`Sources`, `App`, `BackgroundUpload`, `Shared`). A `deleteAssets`, `performChanges`, or `PHAssetChangeRequest` token in either tree will fail the test. | Software Lead |
| AC5 | The privacy label will be true. | No third-party package (true today: `mobile/ios/Package.swift` declares none). A network capture of a full backup will show traffic only to the paired receiver. The privacy policy page will be live. `PrivacyInfo.xcprivacy` for this iOS app will be present and complete against Apple's current required-reason API list. The label will read Data Not Collected. | Software Lead; Jay hosts the policy page |
| AC6 | Cleartext will be limited to local networking. | `NSAllowsArbitraryLoads` will be removed from `mobile/ios/App/Info.plist`, `mobile/ios/BackgroundUpload/Info.plist`, and `mobile/ios/SimulatorHost/Info.plist`. Today each of those files sets it to true. Pinned-TLS pairing (`albumen-receive --pair`) will be the default path. Cleartext will be allowed only for local networking. `NSLocalNetworkUsageDescription` will be present if the OS needs it (verify). | Software Lead |
| AC7 | A reviewer finishes the first verified copy from the Notes for Review. | The notes name the receiver. A demo receiver is reachable during review, or an Apple-approved demo mode covers guideline 2.1(a). A person who did not write the notes completes the first verified copy from the notes alone in 10 minutes or less. | Jay |
| AC7a | The receiver will answer with the SHA-256 of a stored file, read from the bytes on disk. | A request names a stored file and the answer is the SHA-256 of those bytes. Changing one byte changes the answer. The receipt ledger and the fingerprint index are not that answer. `POST /v1/originals/check` on the integration branch checks membership of hashes the caller already has, and it does not satisfy this gate. | Software Lead |
| AC8 | The Verified months ledger will be exact. | On a synthetic 1,000-item library with mixed sizes and Live Photos, ledger bytes will equal the receiver's stored bytes for the same SHA-256 set, to the byte, using the re-read from AC7a. Derivative-only assets will not be counted. A month will show ready only at 100%. A deliberately corrupted receiver file will drop that month. Today the receiver cannot be re-asked for the SHA-256 of bytes already stored. On `main`, `receive/`, `mcp/`, and `ingest/` have no such lookup. `receive/src/webdav.rs` puts `X-Albumen-Sha256` on the 201 from the write, the digest `copy_verify` just checked. `ingest/src/checksum.rs` (`sha256_file`, `sha256_hex`) hashes a local path, and `albumen verify-manifest` checks a tree the operator names. On `origin/cursor/integration-2026-12-13`, `mcp/src/lan.rs` `POST /v1/originals/check` (`originals_check`) takes SHA-256 values the caller already holds and answers which appear in `receipts/originals.jsonl` (`receipt_hashes`) and the fingerprint index. It does not open the stored file. The upload reply in that file, and `receive/src/webdav.rs`, still name the digest of the bytes just written. | Software Lead |
| AC9 | Failures are never silent. | Injected faults (receiver down, SHA-256 mismatch, Photos denied, derivative-only) each produce a non-blank status line and a notification on the device, not only in the simulator. | Software Lead |
| AC9b | An interrupted transfer will resume, and the status line will name the result. v1 requires this gate. | Kill and relaunch will resume the transfer. The status line will name what was verified and what failed. No failure will be silent. | Software Lead |
| AC9a | Stored files will be scrubbed and repaired. Self-healing does not exist yet. This gate does not block AC9b, AC10, AC11, or AC14. The Self-healing pillar will be listed only after this gate is green. | A scheduled scrub will re-hash stored files against the ledger SHA-256. A mismatched file and a missing file will each be re-copied from the device original or from a second destination. The bad copy will move to a quarantine folder in Albumen's own state or destination area. The user's sources will stay unchanged. The status line and the activity log will name the repair. | Software Lead |
| AC10 | The backup leaves the phone usable. | Average backup CPU is at most 25% of one core. Screen-off backup is at most 5% battery per hour (the targets in [docs/performance-budgets.md](docs/performance-budgets.md)). Resolve the battery-default contradiction first. That budget says backup does not run on battery by default, and it also sets the screen-off drain target. The iOS refresh task does not require power ([docs/mobile-ios-backup.md](docs/mobile-ios-backup.md)). | Software Lead |
| AC11 | The v1 listing will be complete and true, without self-healing. | Name, subtitle, keywords, and promo text will pass App Store Connect's character limits (section 7 of the 2026-12-14 plan). Three screenshots will come from a real build and use generated images. Support URL and privacy URL will be set. The age rating will be answered. Product Lead will check the claims ledger line by line. The subtitle will be "Archival-grade, free forever". The v1 pillars will be Open source, Free forever, Archival-grade, and Robust. AC9b is required. AC9a is not. The Self-healing pillar will be added only once scrub-and-repair ships. Metadata will carry no comparison with another service (App Review guideline 2.3.7). | Product Lead; Jay |
| AC12 | A signed build will be on TestFlight. | A documented script will build a signed archive. No key will be in the repo. An internal TestFlight build will install. | Jay |
| AC13 | Docs will match what shipped. | The README sentence that calls `mobile/ios` a PhotoKit library, not an app, will be fixed. This roadmap and [docs/mobile-ios-backup.md](docs/mobile-ios-backup.md) will say what is on the Store. The philosophy check will pass. | Software Lead; Jay merges |
| AC14 | Submit the v1 listing. | AC0 to AC13 will be green, including AC4a, AC7a, and AC9b, and not including AC9a, with the evidence in one folder. v1 will list without self-healing. The Self-healing pillar will wait for AC9a. | Jay |

### What stays with Jay

Jay's own yes covers the Apple Developer Program ($99 USD per membership year, per [developer.apple.com/programs/enroll](https://developer.apple.com/programs/enroll); enrolling as an individual puts his legal name on the Store as seller, same page), signing certificates, the App Store Connect app record and name reservation, hosting the privacy policy and any demo receiver, recruiting any outside testers, and pressing Submit. Enrollment happens only after his own yes. An agent's say-so is not approval.

### Proposed timeline

Software Lead will size the work. This is the proposal recorded with the 2026-12-14 decisions.

- 2026-12-14: Jay decided D1, D2, and D3. AC0 is green. The proposal had asked for those answers by 2026-12-18.
- By 2027-01-15: Software Lead will size AC1 to AC10, including AC4a, AC7a, AC9a, and AC9b, and will report what the free personal team can and cannot do. No enrollment.
- 2027-01-31: gate review of AC1 to AC6 on device. When those are green, D2 asks Jay whether to enroll.
- Around 2027-02-20: the submission decision, after the baby arrives. Until then, the remaining ask is a few minutes with his phone.
