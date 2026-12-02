# Agent-first library

**Date:** 2026-12-02. **Status:** plan only. This revises [2026-11-29-gui-round-2.md](2026-11-29-gui-round-2.md). It adds no feature code.

## RELEASE BLOCKER

Any release or distributed build must pin ONNX Runtime before it ships. Vendor the CPU build and record its SHA-256, or set `ORT_LIB_LOCATION` to a local copy that was checked on that machine. A release build does not fetch the runtime from `cdn.pyke.io`. A development build may keep the `ort` `download-binaries` feature.

Albumen is agent-first, and the same library serves a person at the window and an agent on `albumen-mcp`. A round-2 feature is done when both can drive it. The window is a view of the notes the tools read and write. The tools are the acceptance test.

Today `albumen-mcp` has `search`, `browse`, `thumbnail`, and `ledger` (read), and `export` and `upload` (copy through `copy_verify`). Export and upload return a plan and write nothing unless the process was started with `--apply` or `--execute`. Names `delete`, `remove`, `unlink`, `move`, and `quarantine` stay refused. New tools fit that set. Pages stay one page, with `cursor`, and the soft defaults in [docs/scale.md](../scale.md).

## A reunion project

One project, four sources, no named person and no named disk:

| Source kind | What arrives | How Albumen reads it |
| --- | --- | --- |
| `synced-folder` | A cloud-drive folder that is already a directory on disk | Read-only walk. The synced folder is the source. |
| `account-export` | An export tree or archive plus JSON sidecars | The existing import commands, streamed read-only. JSON stays byte-for-byte. Capture time and GPS from the sidecar are kept in a new `.albumen.json` beside the copy. |
| `shared-zip` | Albums other people shared, as plain zip files | Streamed read-only. Each member is `copy_verify`'d. The zip is left as it arrived. |
| `folder` | A local folder | Read-only walk, then `copy_verify` into the library the person named. |

Each file keeps its bytes, filename, embedded EXIF, XMP, IPTC, GPS, and sidecar timestamps. A provenance row in the data folder records the source kind, the album name the source already had, the contributor label the person typed, the original relative path, and `imported_at` as `YYYY-MM-DDTHH:MM:SSZ`. The row is keyed by SHA-256. The photo file remains the bytes. Dropping the provenance file drops the project notes and leaves every source and every stored original in place.

The same SHA-256 from two sources is one item. The first stored original stays. A later identical import is a verified skip and another provenance row. A different file is stored under a free name and is not overwritten. Source trees stay complete. Deduplication is identity for albums, faces, and exports. It does not unlink a file.

## Where files go

Paths are configuration. A default is the platform one, or the last path the person saved. Nothing in the product names one person's drive.

| Role | Sensible default | Override |
| --- | --- | --- |
| Library root | Unset until the person names the directory that receives copies | `--library`, or `paths_set` |
| Data folder | `ALBUMEN_HOME`, else the platform data directory (`albumen` under XDG, Application Support, or the Windows roaming folder) | `--ledger`, `--index-dir`, `ALBUMEN_INDEX_DIR`, `paths_set` |
| Import staging | Unset until the person names a directory outside every source. The choice is remembered in the data folder | `paths_set`, import `to` |

A data folder or a staging directory that resolves inside a source is refused. There is no override. Writes to Albumen's notes use a temp file in that data folder, fsync, and rename.

Face crops, embeddings, cluster ids, confirmed names, suggested names, birthdates, ratings, flags, event order, and album membership live in the data folder, keyed by SHA-256. Capture time, GPS, and captions that already live in a file or a sidecar stay there. The notes are not a second copy of those facts.

## Faces, names, and age

Detection and clustering run on this computer. A crop, an embedding, and a cluster id are derived data in the data folder. No photo and no embedding is sent off the machine. CI uses a deterministic stand-in on synthetic images, so the gate does not download a model. A local detector can replace the stand-in behind the same tools.

A contact sheet is one page of crops for a cluster. The person confirms a name there. That confirmation sets `confirmed` on those faces.

The propagation cutoff is a per-library setting. It has no default. Propagation refuses to run until that setting exists. Once the embedding model is chosen, calibrate it on this library: hold out a set of confirmed labels and pick the lowest cosine cutoff that reaches at least 99% precision on that set. Write the cutoff and a calibration report into the data folder. The calibration test case is the generic reunion project in this note, with contributor labels only and no real names.

`person_propagate` returns a candidate list ranked by score. It does not write labels. Candidates below the cutoff are left out. Candidates within 0.05 of the cutoff are flagged `uncertain` and are reviewed one by one. Applying a candidate is `person_confirm` with `confirm: true`.

A caption uses a `confirmed` name. A `suggested` name stays suggested and is left out of captions. Age is whole years from the person's stored birthdate (`YYYY-MM-DD`) to `capture.resolved`. That field is the capture instant defined under Import and provenance. A missing resolved time or a missing birthdate leaves the age blank. File mtime is not an input to age.

## Tool rules

| | |
| --- | --- |
| Read | Returns a page or a plan. Writes nothing, including in the data folder. |
| Write | Writes the data folder, or a destination the person named. Returns the plan when the process was started without `--apply` or `--execute`. |
| Human confirmation | `confirm: true` on that call, in addition to `--apply`. An agent session that was started with `--apply` still cannot confirm a name or store a birthdate without it. Propagation returns candidates and does not apply them. |
| Refused names | `delete`, `remove`, `unlink`, `move`, `quarantine`, and any name that would unlink a source or a stored original. |

A GUI click is the same call with `--apply` (and `confirm: true` when the person confirmed a name). The ratings window is that case for a note: the key or the click is the person, so `note_set` applies. An agent calling `note_set` still needs the process `--apply` flag. The Mac and iPhone apps call these tools in-process. They do not serve this HTTP shortcut. `albumen gui` does not keep a second copy of the rules.

### Who may use the window shortcut

`albumen gui` listens only on 127.0.0.1. A local process can still open a TCP connection to that port. The window shortcut applies a write without the process `--apply` flag, so that connection is not enough.

Each launch makes two secrets. The HTML response sets `albumen_session` as an HttpOnly `SameSite=Strict` cookie and puts the other secret in the page as `albumen-csrf`. A window write must send that cookie, the `x-albumen-csrf` header, `x-albumen: 1`, a local `Host`, and an `Origin` of `http://127.0.0.1:<port>` or `http://localhost:<port>`. A missing token or any other Origin is refused, and nothing is written.

`person_confirm`, `person_set_birthdate`, and `person_propagate` are not on that shortcut, even when the token and `confirm: true` are present. Those calls stay on the MCP tool, where `confirm: true` is the explicit human action in addition to `--apply`. The Mac and iPhone apps will make the same calls in-process rather than through this HTTP server.

## Tools by feature

Inputs are JSON fields. Outputs are one JSON object. `cursor` and `limit` page every list. `limit` has a soft default and no maximum.

### Paths

| Tool | Inputs | Outputs | Read or write | Confirmation |
| --- | --- | --- | --- | --- |
| `paths` | none | Resolved library, data folder, staging, and which default supplied each | Read | |
| `paths_set` | any of `library`, `data_dir`, `staging` | The resolved paths | Write | `--apply` |

### Import and provenance

| Tool | Inputs | Outputs | Read or write | Confirmation |
| --- | --- | --- | --- | --- |
| `import` | `from`, `kind` (`folder`, `synced-folder`, `account-export`, `shared-zip`), `contributor`, optional `album`, optional `to` | Plan: file count, bytes, sidecar count, provenance rows that would be created or seen again. With `--apply`: copied, verified skip, mismatch, unmatched sidecar, each with SHA-256 | Write | `--apply` |
| `provenance` | `sha256` or `path`, optional `cursor` | Page of source kind, album, contributor, original relative path, `imported_at`, `last_seen`, and `capture` | Read | |

`import` opens `from` read-only. The copy lands in `to` or the configured staging directory, through `copy_verify`.

A provenance row is unique on `(sha256, kind, album, contributor, original_path)`. Importing that same identity again updates `last_seen` and leaves `imported_at` as the first time. A different kind, album, contributor, or original path adds a row, including when the SHA-256 is already stored. The stored bytes stay one file.

### Capture time

The resolved capture instant is chosen in this order:

1. EXIF `DateTimeOriginal`, combined with `OffsetTimeOriginal` when that tag is present, otherwise `OffsetTime`.
2. The sidecar `photoTakenTime` timestamp, read as UTC.
3. Never the file mtime.

Both values are kept on the row when both exist. `capture.from` is `exif`, `sidecar`, `conflict`, or `none`.

When both instants exist and they differ by 120 seconds or less, they are the same instant. `capture.from` is `exif` and `capture.resolved` is the EXIF time, because EXIF is first in the order. The sidecar time stays on the row.

When both exist and they differ by more than 120 seconds, nothing is chosen. `capture.from` is `conflict`, `capture.conflict` is true, and `capture.resolved` is empty so a person can review the row. Age uses `capture.resolved` only, so a conflict leaves the age blank.

An EXIF time with no offset is a civil time. It is stored without a `Z`. The comparison with a sidecar instant treats that civil time as UTC only to measure the gap, and `capture.exif_offset` is empty so the missing zone stays visible.

`person_age`, when it exists, reads this same `capture.resolved`. It does not read mtime and it does not pick a side of a conflict.

### Duplicates

| Tool | Inputs | Outputs | Read or write | Confirmation |
| --- | --- | --- | --- | --- |
| `duplicates` | optional `cursor` | Page of `{sha256, paths, sources}` with more than one path or source | Read | |
| `dedup_refresh` | none | Counts of items and duplicate groups written into the data folder | Write | `--apply` |

`dedup_refresh` reads hashes already in the scan manifest and the provenance rows. It stores the group index in the data folder. Stored originals and sources stay in place.

### Ratings, flags, events

These are the notes from the 2026-11-29 plan.

| Tool | Inputs | Outputs | Read or write | Confirmation |
| --- | --- | --- | --- | --- |
| `note_get` | `sha256` or `path` | Rating, flag, favorite override, event id. An imported favorite from `.albumen.json` beside that path is included as `imported` | Read | |
| `note_set` | `sha256` or `path`, optional `rating` (0–5 or null), `flag` (`none`, `pick`, `reject`), `favorite` | The stored note. Omitted fields stay as they are | Write | `--apply` |

The note is one JSON object in the data folder, keyed by SHA-256. A rating set on one copy is the rating of every copy of those bytes. `note_set` hashes a path and does not write the photo or a sidecar. It returns the note it would store and writes nothing unless the process was started with `--apply` or `--execute`.

A click or a key in the ratings window is the person acting. The window calls `note_set` with the effect of `--apply` for that call only after the per-launch cookie, CSRF header, and Origin check succeed. An agent calling the same tool still receives a plan until `--apply`.

Keys in the window: `0`–`5` set the rating of the selected picture, `P` sets the flag to pick, `X` sets it to reject, `U` clears the flag, and `F` toggles favorite. Stars sit under each thumbnail.

| Tool | Inputs | Outputs | Read or write | Confirmation |
| --- | --- | --- | --- | --- |
| `events` | optional `cursor` | Page of events: id, name, ISO day range, count, order, key photo | Read | |
| `event_order` | `ids` in display order | The stored order | Write | `--apply` |
| `event_merge` | `ids`, `name` | The new event id and the member hashes. Source folders stay | Write | `--apply` |
| `event_split` | `id`, `sha256s`, `name` | The new event id. Source folders stay | Write | `--apply` |

Default events remain capture days until a person or an agent reorders, merges, or splits. A photo with no resolved capture time is Undated. File mtime is not a day. Merge keeps the earlier groups as parts. A split on that boundary restores those groups, including their names. The window drags one event onto another to merge, drops it on the line above an event to reorder, and splits at a point between photos. Those window writes use the same cookie, CSRF header, and Origin check as a rating.

### Albums and smart albums

| Tool | Inputs | Outputs | Read or write | Confirmation |
| --- | --- | --- | --- | --- |
| `albums` | optional `cursor` | Page of albums: id, name, origin (`imported` or `user`), count | Read | |
| `album_import` | `from` (an account-export tree, or a `.photoslibrary` package), optional `kind`, optional `to` | Plan of album names, member hashes, and gaps. With `--apply`: imported rows in the data folder. User albums stay | Write | `--apply` |
| `album_add` | `name`, `sha256s` | The album id | Write | `--apply` |
| `smart_album_put` | `name`, `rules` | The smart album id. `Needs review` is reserved | Write | `--apply` |
| `smart_album_query` | `id` or inline `rules`, optional `cursor` | One page of paths and hashes. No id and no rules returns the catalog | Read | |

A rule is JSON. A group is `{"op":"and"|"or","rules":[...]}`. A comparison is `{"field","cmp","value"}`, and `captured` may use `between` with `from` and `to` as `YYYY-MM-DD`. Fields are `rating`, `flag`, `favorite`, `captured`, `album`, `event`, `kind`, `contributor`, `capture_conflict`, `album_gap`, and `needs_review`. Comparisons are evaluated in process. A rule is not code and is not a database statement. The built-in album `needs-review` is the or of a capture-time conflict and an album gap. Queries are one page.

`album_import` rebuilds imported membership from one source. User albums stay. An account export uses album folders. A `metadata.json` title is the album name when it is present; otherwise the folder name is the name. A Photos library is a `.photoslibrary` package. Its database is never opened in place. The database files are copied into staging, or into the data folder when staging is unset, the copy is checked by SHA-256, and only the copy is opened `mode=ro&immutable=1`. The package is fingerprinted before and after. A schema other than `ZASSET` or `ZGENERICASSET`, with `ZGENERICALBUM` or `ZALBUM`, and a `Z_*ASSETS` join, fails with the tables that were found. Albums bind to SHA-256 through provenance. A file with no provenance row, or a library asset whose file is not in the package, is a gap on the album and is not dropped. The sidebar is Library (Events, Photos), Albums, then Smart Albums and Places. SwiftUI strings stay free of other product names.

### Places

| Tool | Inputs | Outputs | Read or write | Confirmation |
| --- | --- | --- | --- | --- |
| `places` | optional GPS box, optional `cursor` | Page of `{sha256, path, latitude, longitude, captured}` from the scan manifest and sidecars. Photos without GPS are counted and omitted from the page | Read | |

The window plots that page on a dark latitude and longitude grid drawn in the page. Dots that share a rounded degree are one cluster. The default plot fetches nothing. An online tile layer is off unless the page is opened with `tiles=1`, and that page says locations would leave the computer. No tile provider is configured, so the notice does not load one.

### Faces and names

| Tool | Inputs | Outputs | Read or write | Confirmation |
| --- | --- | --- | --- | --- |
| `faces_status` | none | Cluster count, unlabeled count, whether a local run is stored | Read | |
| `faces_run` | optional `cursor` to resume | Counts of faces and clusters written in the data folder, keyed by SHA-256 | Write | `--apply` |
| `contact_sheet` | `cluster` or a page of clusters, optional `cursor` | Page of `{face_id, sha256, crop_path, label, state}` | Read | |
| `person_confirm` | `cluster` or `face_ids`, `name`, `confirm` | The faces now marked `confirmed` | Write | `confirm: true` and `--apply`. `confirm` other than true returns the plan and writes nothing |
| `person_propagate` | `name` or `cluster` | Ranked candidates at or above the library cutoff, each with `score`. A candidate within 0.05 of the cutoff has `uncertain: true`. Candidates below the cutoff are absent. No label is written. Refuses when this library has no cutoff | Read | |
| `faces_calibrate` | none | The cutoff and a calibration report in the data folder. Hold out confirmed labels. The cutoff is the lowest cosine value with at least 99% precision on that holdout | Write | `--apply` |
| `person_labels` | optional `name`, `state` (`confirmed` or `suggested`), `sha256`, `cursor` | Page of labels | Read | |
| `person_set_birthdate` | `name`, `birthdate` (`YYYY-MM-DD`), `confirm` | The stored birthdate | Write | `confirm: true` and `--apply` |
| `person_age` | `name`, `sha256` | `{captured, birthdate, age_years}` or `age_years: null` when either date is missing | Read | |

`person_confirm` writes the data folder only. It does not write a caption, an XMP tag, or a filename. `person_propagate` writes nothing.

### Exports

| Tool | Inputs | Outputs | Read or write | Confirmation |
| --- | --- | --- | --- | --- |
| `export` | `to`, optional `manifest` | Existing whole-library plan or copy | Write | `--apply` |
| `export_selection` | `to`, optional `person`, optional `year` (`YYYY`), optional `manifest` | Plan or `copy_verify` of the matching originals and sidecars. `person` selects `confirmed` labels only | Write | `--apply` |
| `export_pdf` | `to`, optional `person`, optional `year` | A PDF derivative in `to`. Each page captions a confirmed name and, when `person_age` has a number, the age. A photo with no confirmed name is captioned with its filename and capture date. SHA-256 of the PDF is in the report | Write | `--apply` |

`year` is the capture year. The PDF sits beside the copied originals and does not replace them. `verify-manifest` still covers the originals. A destination inside a source is refused.

The dark grid has no tool. `thumbnail` is the agent's preview, cached outside the library, as it is today.

## Sequencing

Each unit is one tool group plus the window that calls it, on synthetic fixtures. The source fingerprint is the same before and after. The MCP client test is the gate. A screenshot covers the window.

1. **Tool conventions.** Paging, `--apply`, `confirm: true`, and the refused names. The tool is `apply_check`. `albumen gui` calls it and shows the plan, the confirm wait, and the open gate. The check writes nothing in the library. A test calls `apply_check` and a refused name.
2. **`paths` and `paths_set`.** Defaults resolve with no hard-coded disk. A data directory inside a source fails.
3. **`import` and `provenance`.** One synthetic tree of each source kind. Sidecar timestamps and GPS survive. Each source's hash listing matches.
4. **`duplicates` and `dedup_refresh`.** The same bytes in two sources are one hash, two provenance rows, two untouched sources.
5. **Notes.** `note_get`, `note_set`, then the ratings and flags window.
6. **Events.** `events`, `event_order`, `event_merge`, `event_split`, then the window. Three checks, folders unchanged.
7. **Albums.** `albums`, `album_import`, `album_add`, then the sidebar.
8. **Smart albums.** `smart_album_put`, `smart_album_query`.
9. **Places.** `places`, then the plot. `fixtures/jpeg-gps` is the sample.
10. **Faces.** `faces_status`, `faces_run`, `contact_sheet` with the deterministic stand-in.
11. **Names.** `faces_calibrate` writes the per-library cutoff and its report. `person_propagate` returns ranked candidates and writes no labels. `person_confirm` applies a name only with `confirm: true`. Uncertain candidates are confirmed one by one. A suggested or candidate name does not appear in a file.
12. **Age.** `person_set_birthdate`, `person_age`. A file with only mtime returns `age_years: null`.
13. **Exports.** `export_selection`, `export_pdf`, then `verify-manifest` on the originals. The PDF captions use confirmed names.

## Reunion, as an agent would run it

All of this uses synthetic fixtures.

1. `paths` and, with `--apply`, `paths_set` for the library and staging directory the person named.
2. `import` four times, once per source kind, with a contributor label. Read the plan, then run with `--apply`.
3. `dedup_refresh` with `--apply`, then `duplicates`.
4. `faces_run` with `--apply`, then `contact_sheet`.
5. `person_confirm` with `confirm: true` and `--apply` for the cluster the person named.
6. `faces_calibrate` with `--apply`, then `person_propagate` for the ranked candidates. `person_confirm` with `confirm: true` and `--apply` for each candidate the person accepts. Uncertain candidates are one call each.
7. `person_set_birthdate` with `confirm: true` and `--apply`.
8. `person_age` for one hash, then `export_selection` and `export_pdf` for that confirmed name and for one capture year.

## Risks

Contact sheets must page. Embeddings stay in the data folder so a tool response stays within the MCP message bound. A loose threshold would mark the wrong face; the mark it writes is `suggested`, and captions ignore it. A shared zip and an export can carry the same album title from two contributors; provenance keeps the contributor on each row. The shell still holds its listing in memory; the tools page, and the window should follow before a very large library.

## 2027 Q1

ChronoFrame (jay-the-maker/chronoframe) becomes an optional import step. It stays a standalone capture-date organizer. The dependency is one-way: Albumen calls it from an MCP tool and reads its CSV manifest as provenance. A shared test-fixture set keeps the Python and Rust capture-date readers in agreement.

## Open questions for the Software Lead

1. On export, is the organization file enough, or does a confirmed name also become a sidecar beside the exported original?
2. For an account export, is every folder an album, or only folders that are not a year bucket?
3. Does Places stay a plot with no tiles?
