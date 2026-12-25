# Architecture

**First principle: metadata and original quality are never lost.**

Originals are stored bit-exact: Albumen does not recompress, transcode, or strip them. EXIF, XMP, IPTC, and GPS stay. Sidecars stay. Live Photo pairs, RAW+JPEG pairs, and Android motion photos stay. Edits are non-destructive and are stored alongside the originals. Timestamps and filenames are preserved. Every copy is checked with SHA-256 and fails loudly on mismatch. The default path does not move or delete a source.

This is the outline of the system. The ingest crate, the export command, and the stdio MCP skeleton exist today. The rest is the shape later crates have to fit.

## Status

| Piece | State |
| --- | --- |
| Charter, license, contribution rules | Here |
| `albumen-ingest` copy/verify for local files, S3, and rclone (SFTP, WebDAV, B2) | Here |
| Import destinations | Here. A chosen folder receives add-only originals sorted by capture day. Receipts stay in the data folder. |
| Fixture corpus and MinIO round-trip CI | Here |
| Catalog / search index | The library walk writes `catalog/<library key>/photos.jsonl` in the data folder. It is a cache a later walk can rebuild. MCP search still reads files and sidecars into a process-local cache |
| macOS, iOS, and Android apps | `mobile/macos` is the library window. iOS is a PhotoKit library and an Xcode host. Android `mobile/android/host` backs up the camera roll and, once paired, browses the Mac library. The debug APK is not published to a store |
| MCP server (`albumen-mcp`, stdio) | Here |
| Camera-to-cloud (FTP/SFTP/WebDAV/S3 and USB) | `albumen-receive` speaks WebDAV, SFTP, and FTP into `copy_verify`. `--pair` serves WebDAV over TLS and shows a pairing QR pinned by certificate fingerprint. S3 upload and USB are not started |
| Export-everything command (`albumen export`) | Here |
| Google Takeout import (`albumen import-takeout`) | Here. Streams split zip and tgz parts read-only. See [importers/takeout.md](importers/takeout.md) |
| iCloud Photos import (`albumen import-icloud`) | Here. Reads a download, export, or Photos library copy. See [importers/icloud.md](importers/icloud.md) |
| rclone-backed SMB, SFTP, WebDAV, B2 | SMB, SFTP, WebDAV, and B2 write through `RcloneStore` and `copy_verify`. A mounted SMB share is a `LocalStore` directory |
| Family library | `albumen family` namespaces, signed manifest, invite, revoke, per-viewer hide, and `family export` on a local directory or S3. [design/family-sharing.md](design/family-sharing.md). Rotation and sealing are still design |

## Shape

```text
macOS app ──────────────┐
iOS / Android backup ───┤
camera FTP/SFTP/WebDAV ─┼─► albumen-ingest copy_verify ─► BlobStore
USB / tethered import ──┤         │                        local / S3 / rclone
MCP upload (opt-in) ────┘         ▼
                          originals + sidecars + edit files
                                  │
                                  ▼
                          catalog (rebuildable)
                                  │
                                  ▼
                          MCP: search, browse, export
                          upload/ingest only if the user enables it
```

The bytes on disk are the library. The catalog is a cache. If the catalog is deleted, it can be rebuilt by reading the originals. If an original is lost, nothing rebuilds it, so ingest is not allowed to risk it.

## Ingest contract

The contract is `copy_verify` in `albumen-ingest`.

Android motion photos are one JPEG with an embedded video and XMP. They stay intact because the file is never rewritten. There is no separate pair to discover.

A stored original is not unlinked after that check. The two guarantees below say how, and where the tree is still short of them.

## Guarantees

### Sync is not backup

Deletes never propagate. Library content is append-only. A removal is a tombstone or a hide, and the stored original stays. A new file arrives through `copy_verify`. An existing stored original is left as it is.

The receiver refuses WebDAV `DELETE` and `MOVE`, SFTP remove and rename, and FTP `DELE`, `RMD`, and rename. A hide writes `{filename}.albumen-tombstone` beside the original. A second hide replaces that sidecar by rename. The original stays. When the receipt sidecar cannot be written after `copy_verify`, the same tombstone is written and the original stays. Both importers open the source read-only and `copy_verify` into the destination. `BlobStore::delete`, and an export rollback, remove only a destination this call just wrote, before that call has finished. The source is unchanged.

`albumen receive hide --library <dir> --name <stored name> [--member <id>]` and `receive unhide` print the plan and write nothing unless `--apply` or `--execute` is passed. The receiver's `POST /albumen/hide` and `POST /albumen/unhide` take `{"name": "...", "apply": false}` with the receiver password, and also default to a dry run. A hide writes or renames `{name}.albumen-tombstone`. An unhide rewrites that file with `"hidden":false` and never removes it. The original is never unlinked or rewritten. The name must be a regular file directly in the library root, which is `members/<id>/` in a member namespace; anything else, a symlink included, is refused before any write (#196). The MCP server still has no hide tool.

Two kinds of removal, and where each lives:

| Surface | What "remove" does | Where it is recorded | Does it reach another copy? |
| --- | --- | --- | --- |
| Receiver library (`albumen-receive`, `Library::hide`/`unhide`; `albumen receive hide\|unhide`, `POST /albumen/hide\|unhide`) | Hide, or unhide as a `"hidden":false` record. Dry-run unless `--apply` or `"apply": true` | `{stored name}.albumen-tombstone` beside the original, on this copy only | No. `albumen export` skips tombstones (#152), so copy B keeps its originals and passes its own manifest |
| Family library, one viewer | Per-viewer hide (`albumen family hide`) | Signed `hide` record in the member's device log, merged into `hides` | Yes, as signed state: `family export` updates add it as `provenance-<sha256>.json` (#154), and live libraries merge it as a new log file |
| Family library, owner | Tombstone (`albumen family tombstone`, #155) | Signed `tombstone` record, merged into `tombstones` | Yes, as signed state, the same way as a hide |
| Family library, founder | Revoke (`albumen family revoke`) | Signed `revoke` record | Yes, as signed state. The revoked member's originals stay |
| MCP server | Refused. There is no delete, remove, hide or move tool | Nothing | Nothing to carry |
| S3 copy | Nothing is removed from the bucket by a later export | The bucket's objects and the export manifest | A local delete or tombstone never removes an object |

In every row the stored original and sidecar stay, on the copy where the removal happened and on every other copy.

Current gaps. There is no `albumen family sync` command between two live family libraries yet; the merge test carries new signed files with an additive copy. A copy made with plain `albumen export` records family state but does not interpret it. The library is a directory of ordinary files, so another program that can write the directory can unlink a file. Albumen's own commands leave the stored original in place.

### No account lockout

There is no vendor account. The library is plain files on storage the user already has: originals, sidecars, and tombstones in a directory. Those files are readable without Albumen. Keys and config stay on that machine. Export to a directory needs no service.

`albumen export --apply` copies the library to a directory. `albumen verify-manifest` checks that directory. Neither command contacts a service. The export is the same files. The receiver password is one the user chooses for that process. On a phone it is kept in the Keychain or in Keystore. S3 and rclone use the endpoint and keys the user already holds. Those values stay in the environment or in the local rclone config.

`cli/tests/offline_restore.rs` is the offline, no-account restore. It exports a synthetic library and runs `verify-manifest` with a cleared environment. On Linux the process runs with `connect()` blocked. The exported bytes match the library.

Current gaps. Signing keys for a shared library are described in the family design and are not built. In that design the private key stays in a local file, and reading a stored file does not require it. An `s3://` export uses the user's own endpoint and keys. The offline test covers a directory. The macOS library UI is not started, so the way to open the library today is the directory itself.

## Companions discovered today

- Sidecars: `{stem}.xmp`, `{filename}.xmp`, and the same patterns for Apple `.aae` edit sidecars, either case. The `.aae` is an edit list, not a replacement for the still, and discovery copies the pair together.
- Pairs, same stem, same directory:
  - still (JPEG, HEIC, PNG, TIFF, AVIF, WebP) with RAW
  - still with video (Live Photo)
  - RAW with still
  - video with still

A non-UTF-8 name that looks like a pair is an error, not a skip. Skipping would drop a companion.

Android motion photos and Ultra HDR gain maps are one file each. The motion photo is a JPEG with an MP4 after the EOI and XMP offsets that point at that trailer. The Ultra HDR JPEG carries an ICC profile, gain-map XMP, and a second JPEG in an MPF segment. Discovery does not split them. The byte-exact copy is what keeps the trailer, the profile, and the gain map. The CI corpus round-trips both, plus an `.aae` sidecar.

## Storage

`BlobStore` is the seam: `put_verified`, `get_verified`, `delete`.

- `LocalStore` is a directory. Synced Google Drive and Dropbox folders are this store, and so is a mounted SMB share. Albumen reads and copies that directory as files. Albumen does not talk to those vendors' APIs.
- `RcloneStore::smb` reaches an SMB share that is not mounted here, through rclone's smb backend. The copy is SHA-256 verified and add-only. An object already stored stays. Removing the source leaves the stored object in place. The exact mtime is kept in a sibling `.{filename}.albumen-verify` object.
- `S3Store` speaks the S3 API with path-style addressing, so MinIO, AWS S3, and other S3-compatible endpoints work. Checksums on the request are sent only when required, which is what MinIO accepts.

S3 does not have a Unix mtime. `Last-Modified` is the upload instant and must not be shown as the time the photo was taken or the file was last modified. The original mtime is user metadata `albumen-mtime-ns` (signed Unix nanoseconds). The source SHA-256 is `albumen-sha256`. After `PUT`, the object is read back and hashed. If the metadata did not stick, or the body hash differs, the object is deleted and the call fails.

`GET` refuses to restore an object that is missing either metadata field. It writes the body, hashes it, compares it to `albumen-sha256`, then sets the local mtime from `albumen-mtime-ns`.

## Import destinations

A camera-roll import can land in a folder the person chose. That folder is add-only. Albumen stages each original under a hidden partial name, checks the SHA-256 of the bytes it just wrote, and publishes the file with a link that leaves any existing name in place. A different file that already uses the camera filename keeps that name; the new bytes take a free name (`stem__2.ext`). Companions, including a Live Photo movie and an adjustment sidecar, take the same suffix, including a later upload of that same item. The adjustment sidecar is stored as `{stem}.AAE`.

The capture day is the civil date in EXIF `DateTimeOriginal`, then `CreateDate`. The folder date is that civil date. File modification time is not a capture day. The default layout is `{YYYY}/{YYYY-MM-DD}`. A day Albumen cannot trust is placed in the destination's undated folder (`unsorted` unless another folder was chosen).

A phone backs up each original with POST /v1/originals and sends the photo library creation date of the asset in X-Albumen-Capture-Time, as ISO 8601 with the phone's UTC offset. The archive files the copy by capture day, in this order: a date the person set, then the EXIF or QuickTime date inside the file (EXIF DateTimeOriginal in JPEG and PNG, the QuickTime creationdate key with its offset, then the movie header moved to the offset the phone sent), then the device-supplied capture time, then a date hinted by the source folder. The copy goes to YYYY/YYYY-MM-DD/<original name>. A copy with no trusted day goes to undated/<original name>. The archive folder is named undated, the same name its receipts record. Placement writes only through ingest/src/dest.rs, and each copy is checked by SHA-256. Files already in the archive are not moved.

The destination list, import receipts, session records, and the per-destination fingerprint index stay in the data folder (`ALBUMEN_HOME`). The index records path, size, modification time, and SHA-256 for files already in the folder, including copies placed by another program. Modification time only decides whether a stored digest can be reused. The destination folder holds photographs and their sidecars.

`albumen compare-import` reads a reference folder and a destination and prints the SHA-256 multiset, files that differ, and whether each destination file sits in its capture-day folder. It writes neither tree. `--since` limits the reference to files modified at or after a unix timestamp.

`albumen-receive` answers `GET /albumen/destinations` with that list and a live status. A PUT that names a destination with `X-Albumen-Destination` is placed through the same add-only path. A PUT without that header is still the camera library. DELETE and MOVE stay refused.

## Edits

Edits never replace the original. A rating, a crop, or a color adjustment is a sidecar (XMP or `.aae` today; an Albumen edit file later) stored next to the original under the same stem. Rendering a preview is allowed to encode a new file. That file is a derivative, in a different place, with a different name. The original stays.

## Catalog

The library walk writes `catalog/<library key>/photos.jsonl` in the data folder. A finished catalog records path, name, capture day, and mtime. That file is a cache. The originals stay the source of truth, and a later walk can rebuild it. Nothing in that catalog is written next to the originals.

MCP search reads capture date, camera, lens, GPS, keywords, and captions from each file and from XMP or AAE sidecars beside it. A process-local cache is reused only while the file's SHA-256 and length are unchanged. Search does not write that catalog. A hash in the catalog is a hint; a copy still hashes the bytes. The catalog is not the only copy of GPS, captions, or dates.

## Apps

- macOS: `mobile/macos` is the SwiftUI library window. It reads a folder the person chose and keeps event edits, albums, flags, smart albums, places, people and pets, and media types in the data folder. On macOS it starts the library tools with `Process`. The photo folder is only read.
- iOS and Android: `mobile/ios` is the PhotoKit package plus the Xcode host and background upload extension. It writes `PHAssetResource` originals, including a Live Photo's paired video, with `isNetworkAccessAllowed` set so an iCloud original is downloaded. It does not call `PHImageManager.requestImage`, and it does not upload a derivative when the full original is missing. The background upload is [mobile-ios-backup.md](mobile-ios-backup.md). `mobile/android/host` is the Android backup app. It requests media and location permission and enqueues only when both are granted. CI does not click that dialog. Android opens MediaStore with `setRequireOriginal` and `ACCESS_MEDIA_LOCATION`. The first WorkManager job runs on a network and is aimed at a verified copy within 5 minutes of setup. Later jobs run while the device is idle, charging, and on a network. The receiver password is in Keystore-backed storage on Android and in the Keychain on iOS. WorkManager input carries the endpoint and the user only. Both PUT the bytes to `albumen-receive` and accept the copy only when `X-Albumen-Sha256` matches the client's SHA-256. A mismatch is retried and shown. The camera-roll original stays. The Android path is [mobile-android-backup.md](mobile-android-backup.md). The apps do not transcode to "save space" on the way in. The Android debug APK is not published to a store.

An iCloud Photos download, export, or Photos library copy imports into the library. Originals stay bit-exact in the directory you choose.

## Camera to cloud

Phone camera rolls are not the only ingest path. Dedicated cameras deliver RAW and video the same way, through `copy_verify`.

- Wireless. `albumen-receive` is the process the user runs on their own machine. It listens for WebDAV, SFTP, and plain FTP. `--pair` turns that WebDAV listener into TLS, generates a self-signed certificate on first run, and prints a QR code (and an optional PNG) for `albumen-pair://v1`. The URI contains the endpoint, the SHA-256 fingerprint of the certificate, a one-time pairing token, and the family member public key when `--member` is set. The phone pins that fingerprint and refuses a different certificate before the copy starts. The certificate and token are stored beside the library, not inside a member namespace. FTP stays cleartext and the camera settings are printed next to the QR. The same WebDAV and FTP actions are a `camera-setup-steps` line, and CI fails when that list is longer than five or when the SHA-256 re-read of a 100 MB synthetic RAW takes more than 5 seconds. The camera password is not printed. A camera uploads each finished file. The receiver stores it only after the upload is complete, through `copy_verify`. A partial file is not reported done. WebDAV's 201 response includes `X-Albumen-Sha256`, the digest `copy_verify` checked. A different file with the same camera filename, such as `IMG_9999` after the counter wraps or a second camera, is stored under a free name. The camera filename is kept byte-exact, and the uploaded directory such as `DCIM/100CANON` is kept, both in a `.albumen.json` sidecar. An upload of the same bytes is a 409 with that digest and is not stored again. FTP `MFMT` and `MDTM`, SFTP attributes during the upload, and the WebDAV header `X-Albumen-Mtime` set the camera mtime only inside the session that creates the file. The sidecar keeps that first `source_mtime` apart from `received_at`. A later `MFMT`, `setstat`, or identical-byte retry appends a conflict and does not replace the stored mtime. The sidecar itself is replaced by an fsynced rename, never deleted first. JPEG, RAW, and video share this path. FTP is unencrypted and is there for older bodies. S3 upload from a camera and tethered USB import are not in this receiver.
- Tethered. USB import, whether PTP/MTP or a mounted card, copies each selected file with `copy_verify`. Ingest does not erase the card.

Both paths refuse to overwrite an existing original. Success is the verified destination, not the moment the socket closed.

## Agents

The MCP server covers search, browse, ledger, the library views (events, albums, flags, smart albums, places, people and pets, media types), export, and upload/ingest.

Read tools are the default: search files and sidecars by capture date, camera, lens, GPS box, keyword, and caption; browse by path; and read the ledger. The ledger lists every stored file with its path, SHA-256, size, and member, every ExifTool read and where it ran, and every destination recorded beside the library. It is built from the files and the logs on disk. It does not open a network connection. `library_events` reads events with the saved overlay applied. `library_albums`, `library_flags`, `library_smart_albums`, `library_smart_matches`, `library_places`, `library_people`, and `library_media_types` read the same data folder the window uses. Export copies to a path the user chose. Export is `copy_verify` out of the library. It is not a move, and it is not a delete.

Upload and ingest are write tools. They stay off until the user explicitly enables them. A write calls `copy_verify` and reports success only after the destination hash and mtime have been checked. It never overwrites an existing original, and it never recompresses one.

Organizing writes (`organize_create_album`, `organize_add_photos`, `organize_drop_photos`, `organize_set_mark`, `organize_create_smart_album`, `organize_rename_event`) stay off until `--enable-organize`. With that flag they still return a plan until `--apply` or `--execute`. They write Albumen's data folder. The photo folder stays as it is.

There is no delete tool in the default set or in the enabled write set. There is no tool that rewrites an original in place.

## Scale

Hundreds of thousands of items and multiple terabytes means:

- Stream copies and hashes. Do not read a video into memory.
- One file failure does not stop the process silently; it is reported, and that file is not marked stored.
- The catalog is an index, not a blob store.
- Filenames stay as the user named them. Content-addressed paths, if they are added later, are an internal location and never a rename of the original the user sees.
- Derivatives (thumbnails, previews) are disposable and live apart from originals.

## What this system will not do

- Recompress, transcode, or strip metadata on import.
- "Fix" orientation by rewriting the file.
- Drop GPS for privacy by default. A privacy export can write a new file. The original keeps its GPS.
- Rename `IMG_0001.JPG` to a UUID.
- Treat a database row as the photo.
- Offer an agent a delete tool.

## Why the ingest core is Rust

The macOS and iOS apps will be Swift, and the Android app will be Kotlin. The piece that must not lose a byte runs in CI on Linux and is callable from all three clients. The Rust library does that: explicit errors, streaming SHA-256, filesystem timestamps, and an S3 client, without a garbage-collected runtime in the copy path. The crate is small on purpose. UI, face detection, and the catalog stay outside it.

## License boundary

This repository is Apache-2.0. Immich and Ente are useful AGPL photo libraries, and reading them for ideas is welcome. The code in this tree is Albumen's own. The same boundary covers other AGPL photo libraries: their source stays in their repositories.
