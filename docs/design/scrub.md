# Scheduled scrub (R8)

`albumen scrub` checks Albumen's own copies and derived files, heals what it
can inside Albumen's data folder, and reports damage it cannot heal. It is the
scheduled scrub in requirement R8.

## What one run does

The command works in three phases, in this order. Each phase streams its list
one line or row at a time, so memory stays flat for a library of any size (R4).

1. **Archive copies.** Two records say what Albumen's copies should contain:
   - `receipts/originals.jsonl` in the data folder: originals a phone sent to
     the archive directory chosen in Devices & Roles (`archive_directory` in
     `device-roles.json`). Each line has `sha256` and `stored_path`.
   - `import-receipts.jsonl`: files placed in a registered import destination
     (`destinations.json`), with `sha256` and `relative_path`.
   - The fingerprint index `fingerprints/<library key>.sqlite3`: the SHA-256
     the library server recorded for each file of the served library
     (`--library`, `ALBUMEN_LIBRARY`, or the remembered library). Scrub reads
     the recorded SHA-256 and hashes the file again, whatever its size and
     modified time say, so a changed copy shows up as a mismatch.

   Each recorded copy is opened read-only and hashed with SHA-256. A copy whose
   bytes no longer match, or that is missing, is named in the report.
2. **Thumbnails.** The grid previews in `previews/grid.sqlite` and
   `previews/grid/`, the screen previews in `previews/screen/`, and the
   thumbnail cache in `thumbs/`. A grid preview is healthy when its file
   exists and the content hash of its bytes equals the hash recorded in the
   index. Screen previews and cached thumbnails are healthy when they decode as
   JPEG. A missing or corrupt preview is rebuilt from the original, which is
   opened read-only, and written into the data folder. A photo whose original
   no longer matches its recorded fingerprint is not used to rebuild, so a
   damaged copy is never turned into the saved preview.
3. **Sidecars.** The transcript sidecars Albumen keeps in its data folder,
   `transcripts/by-sha/<hh>/<sha256>.json`. Each record carries a
   `content_sha256`. The per-library index
   `transcripts/libraries/<library key>.json` holds the same text and
   segments. A sidecar that is missing or fails its integrity check is rebuilt
   from that index entry, with the engine fields kept from the damaged file
   when they can still be read, and otherwise marked `albumen-scrub`. When the
   index entry is gone too, the sidecar is reported and left as it is.

Sidecar files that sit beside originals in a photo folder (`.xmp`,
`.albumen.json`, `.aae`) belong to the user's library. Scrub never writes
them.

## Bounded, resumable batches

- `--limit N` is the most items one run examines (default 1,000,000). It is a
  soft default, not a ceiling.
- The cursor lives in `<data folder>/scrub/cursor.json`: the phase, the line
  or row reached, and the key of the library being walked. The next run
  continues from there, including when the library server has rewritten its
  catalog or new receipts have arrived. When the last phase finishes, the
  cursor starts a new cycle.
- Findings from every batch of a cycle collect in
  `<data folder>/scrub/cycle.json`, so the report at the end of a cycle covers
  the whole library.
- The cursor and the cycle file are written through `ingest/src/dest.rs`.

## Read errors

If a fingerprint lookup or a receipt read fails, the run exits with status 1
and keeps the cursor at that item, so the next run retries it. A receipt line
that is not valid JSON is reported as damage, and later lines are still checked.
Before rebuilding a preview, scrub checks the original's fingerprint again.

## Report and exit status

- The report is written to `<data folder>/scrub/report.txt`, with the
  machine-readable form beside it in `report.json`.
- By default nothing is printed when the run finds no unrecoverable damage.
  `--verbose` prints the report. Damage is printed to stderr so the systemd
  journal keeps it.
- Exit status is 0 when every checked copy matches, including when thumbnails
  or sidecars were healed. It is 2 when an archive copy is damaged or missing
  and could not be restored. It is 1 only when scrub itself cannot run, for
  example when the data folder is inside the library.

## Repair of a damaged archive copy

The current design places an archive copy only under a new name and never
replaces an existing file (`place_staged_by_capture`, `publish_noreplace`).
There is no supported path that replaces a damaged copy from a verified
source, so scrub reports the damaged copy and leaves it in place. It does not
move, rename, or delete it.

## Writes

- Photo folders, the archive directory, and import destinations are opened
  read-only.
- Every write goes to the data folder: rebuilt previews, rebuilt transcript
  sidecars, the cursor, the cycle file, and the reports. All of them go through
  `ingest/src/dest.rs`.
- A data folder that resolves inside the library or an archive is refused.

## Schedule

The Ubuntu package installs `albumen-scrub.service` and
`albumen-scrub.timer`. The timer runs weekly, with a randomized delay of up to
six hours, at idle IO priority and nice 19, as the `albumen` user, with
`/var/lib/albumen` as the only writable folder. The wrapper
`/usr/lib/albumen/albumen-scrub` reads `ALBUMEN_LIBRARY` from
`/etc/albumen/albumen.env` and runs `albumen scrub`.

The timer is enabled on a fresh install and on the first upgrade to a package
that includes it. Later upgrades keep an administrator's choice to disable it.
When the package is temporarily deconfigured, configuring it again restores
the timer if it had been enabled.

## Requirements check

| Requirement | How scrub meets it |
| --- | --- |
| R1 No originals or metadata lost | Scrub opens originals and archive copies read-only and never moves, renames, or deletes them. Damaged copies stay where they are and are reported. |
| R2 No writes into photo folders or libraries | Writes go only to the data folder, through `ingest/src/dest.rs`. `scripts/check-dest-writes.py` checks this, and `scripts/check-scrub.sh` fingerprints the library before and after. |
| R3 Copies fingerprint-verified | Every recorded copy is re-hashed with SHA-256 and compared with the full recorded fingerprint. |
| R4 Scale | Streaming reads, a bounded batch, and a cursor let about 60M files be covered over several runs with flat memory. |
| R5 Viewers browse from thumbnails and sidecars | Missing or corrupt grid previews, screen previews, cached thumbnails, and transcript sidecars are rebuilt in the data folder. |
| R6 iPhone grid | No phone UI change. |
| R7 Out of the box | The timer is enabled at install, needs no account or setting, and scrub prints nothing unless there is damage or `--verbose` is given. |
| R8 Self-healing with a scheduled scrub | This document. |
| R9 General case | Paths come from `ALBUMEN_HOME`, `ALBUMEN_LIBRARY`, the remembered library, and the recorded archive and destination folders. Nothing names a machine or disk. |
| R10 Latency | Scrub runs at low priority, so browsing keeps the disk. |

## Checks

`bash scripts/check-scrub.sh` runs `cargo test -p albumen-mcp --locked --test scrub`
and `cargo test -p albumen --locked --test scrub`, and `python3 scripts/check-scrub-timer.py` for upgrades and reconfiguration. It is part of
`scripts/requirements-gate.sh` and the `ubuntu package` CI job.
