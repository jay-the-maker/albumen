# User metadata

Status: design. Nothing in this document is built yet, except where it names
existing code. Today a rating, flag, or favorite set in Albumen is stored in
`notes.json` in the data folder (`mcp/src/notes.rs`), and archive locations
are saved in `<data_dir>/archives/<name>.json` (`ingest/src/archive_config.rs`).

## First principles and invariants

1. **Originals are never modified.** Every original stays bit-exact, and every
   copy is checked by SHA-256. User metadata is written only into Albumen's
   own files, never into an original.
2. **Albumen never writes into user photo folders.** For a read-only source
   library, every metadata file lives in Albumen's data folder. In an archive
   Albumen manages, metadata lives in one top-level `_albumen/` folder, so
   every `YYYY/YYYY-MM-DD/` folder stays 100% pure originals. Sidecars that
   arrived with the photos (existing `.xmp` and `.aae` files) are copied with
   their originals and stay beside them.
3. **No database lock-in.** The plain-text metadata files are the source of
   truth. Wiping every SQLite index, or every database Albumen keeps, loses
   zero user metadata, because the index rebuilds from those files. Leaving
   is one command: an export carries the user metadata with the originals
   (see "Standard .xmp interoperability").
4. **Petabyte tolerant.** The design holds from a thousand photos to a
   petabyte library (150 to 200 million files), including a 20-person family
   library of about 60 million files over ten years. The number of metadata
   files grows with days and devices, not with photos.

## Effective metadata and the precedence chain

The effective value of a field (capture date, rating, tags, event, location)
is the first one present in this order:

1. **User override.** An explicit per-photo correction (a date, rating, tag,
   event, or location), or an approved bulk rule such as a folder-year rule or
   a camera-clock offset rule. When both exist for the same field, the later
   record wins under the merge rule below, so a person can always correct one
   photo inside a rule's scope.
2. **Embedded file metadata.** EXIF `DateTimeOriginal` (then `CreateDate`), or
   the QuickTime creation date, read as
   `ingest/src/import_dest/capture.rs` reads them today.
3. **Optional folder or filename hint.** Used only when the user has opted in
   for that source, or has confirmed it after Albumen surfaced a mismatch. A
   hint never silently overrides a valid embedded date.

When the embedded date and a folder or filename date disagree, or the
embedded date is missing, implausible, or a midnight conflict, Albumen lists
the mismatch and its count and waits. Nothing changes until the user chooses.

The effective date decides where an original is filed in an archive Albumen
manages (`YYYY/YYYY-MM-DD/<original>`, or `_undated/` when there is none),
and whether it matches a selective archive filter (`--year`, `--range`,
`--include-undated`). A source library is read where it is and never moved;
its effective date changes only where Albumen shows and files copies.

Example: 45 MP4s in a folder named `2016 12 06 z 05` carry `2019-12-06` in
their headers. Albumen reports the mismatch. If the user confirms the folder
date, one folder rule records it, the 45 clips get the effective date
`2016-12-06`, and a `--year 2016` archive includes them under
`2016/2016-12-06/`.

## Storage layout

### Sparse, with rule-level overrides

- A photo nobody has edited gets no metadata record.
- A bulk correction is one rule, not one record per photo. Fixing 45 clips,
  or 10,000, writes one rule.

A rule record names its scope (a source folder, a filename pattern, a camera
serial, or a list of SHA-256 values), the field it sets, and the value. A
per-photo record names one original by its SHA-256.

### Day and device sharded, append-only, plain-text JSONL

Each line is one JSON record: the schema version, the original's SHA-256 (for
a per-photo record) or the rule id and scope (for a rule), the fields set or
cleared, the UTC timestamp, and the writing device id.

For read-only source libraries, in Albumen's data folder:

    <data_dir>/meta/YYYY/YYYY-MM-DD.<device_id>.jsonl   per-photo records for that day
    <data_dir>/meta/_undated.<device_id>.jsonl          per-photo records for undated items
    <data_dir>/meta/rules.<device_id>.jsonl             rule-level overrides

The day in a file name is the photo's effective day when the record was
written, taken from the same `ingest/src/day_layout.rs` used by the thumbnail
packs and the import layout. A later date correction that moves a photo to
another day does not move its older records; the rebuild joins records by
SHA-256, so every record for a photo is found wherever its shard sits.

For archives Albumen manages, the same files are mirrored under
`<archive>/_albumen/meta/`, with the same names. A fresh machine that opens
the archive reads the user metadata without needing the original data folder.

`<device_id>` is the stable id of the device that writes the record, made of
filename-safe characters.

**Why this scales to 1 PB.** One hundred years of photos is at most about
36,500 day buckets, however many files the library holds, from 10,000 to
150 million. With D devices, the metadata is at most about 36,500 x D day
files plus a few rule and undated files. A full index rebuild reads those
files sequentially, instead of opening up to 150 million tiny sidecars.

### Multi-device and family merges without conflicts

Each device appends only to its own files, so two family members who edit
photos from the same day while offline never write the same file. On sync,
their files arrive side by side.

The merge is deterministic. Records are grouped by photo (SHA-256) or rule,
and applied per field in order of `(timestamp_utc, device_id)`. The last
record for a field wins, and a tie on the timestamp is broken by the device
id, so every device reaches the same result whatever order the files arrive
in. A cleared field is a record too, so removing a rating merges the same way.

Because files are append-only, ZFS and Btrfs snapshots keep every earlier
state, and a snapshot never catches a file half rewritten.

### Self-healing and crash safety

- Writes append whole lines and are synced before the edit is reported as
  saved. A crash can leave at most one torn last line, which readers ignore.
- Compaction is optional and atomic: a device rewrites only its own shard to
  a temp file that keeps the latest record per photo and field, syncs it,
  renames it into place, and syncs the folder. Other devices' files are not
  touched.
- SQLite indexes are caches. Deleting every one loses nothing: the index
  rebuilds deterministically from the JSONL files and the rules.

## Standard .xmp interoperability

- **On export or share,** Albumen generates standard per-file `.xmp` sidecars
  (`<filename>.xmp`) beside the exported originals, carrying the effective
  user metadata, so tools that read XMP sidecars, such as Lightroom and
  Darktable, see the ratings, tags, captions, and corrected dates. The
  exported originals stay bit-exact.
- **Opt-in live sidecars.** Users with smaller libraries who want other tools
  to read and write their edits live can turn on per-file `.xmp` beside the
  originals in an archive Albumen manages, or in a folder they choose. The
  setting explains the trade-off: one extra file per edited photo, which at
  large scale adds many small files to directory listings, network shares,
  and backups. It is off by default, and it never writes into a read-only
  source library.

## Archive selection specs

Each archive location is a versioned plain-text JSON file,
`<data_dir>/archives/<name>.json`, written atomically
(`ingest/src/archive_config.rs`). It holds the destination, layout, dedupe
scope, and the selection: all items, or a list of years, inclusive ISO date
ranges, and undated items. Date-resolution choices, such as confirmed folder
rules for a source, are recorded with the rules they approve.

The spec is optionally mirrored to `<archive>/_albumen/archive-spec.json`, so
a fresh machine can see which rules built that archive.

The file stays small whatever the library size. Evaluating a selection reads
the day-level indexes and manifests (which days exist and how many items each
holds) and the rules, rather than walking every file.
