# Thumbnail packs and the browse index

Status: core landed and tested on Linux. The Mac grid code is written but not
yet built or run on a Mac (see "Mac validation" below).

## Requirement: petabyte tolerant

Albumen stays fast and correct from a thousand photos to a petabyte library
(150 to 200 million files). Concretely:

1. **Browse cost does not depend on library size.** Opening the library,
   scrolling, and jumping to a date read one slice of one day's index and one
   block of one day's thumbnail pack. A decade overview reads one small color
   file per year.
2. **Per-file work is done once.** Each original is read once, close to where
   it is stored: the same read yields its SHA-256 fingerprint and its
   thumbnail. Nothing on the browse path reads an original or builds a
   thumbnail.
3. **Everything is sharded.** Index, thumbnails and colors are split by day in
   the canonical YYYY/YYYY-MM-DD layout. New photos add or extend a few day
   shards; nothing is rewritten library-wide.
4. **No O(n) work on the UI or launch path.** Launch loads the calendar (24
   bytes per day that has photos, about 440 KB for 50 years), never a
   per-photo list.

scripts/check-scale.sh gates this: it builds synthetic libraries of 10k and
100M entries and fails if the median screenful latency at 100M is more than
twice the 10k figure (plus a little slack for timer noise).

## Layout (inside Albumen's data folder, never in a photo folder)

    <data>/thumbs/calendar.bin                 day, count, running total, bytes
    <data>/thumbs/index/2019/2019-03-14.idx    sorted 56-byte entries
    <data>/thumbs/thumbs/2019/2019-03-14.pack  ~256 px JPEG records
    <data>/thumbs/colors/2019/2019-03-14.pack  average color records (3 bytes)
    <data>/thumbs/overview/2019.colors         up to 16 colors per day
    <data>/thumbs/{index,thumbs,colors}/_undated.*

The date part comes from one function, ingest/src/day_layout.rs, which the
import destination layout ({YYYY}/{YYYY-MM-DD}) now calls too. The day is the
capture time's own local calendar date. Sources in any other layout are read
where they are and never moved.

An index entry is the original's SHA-256 (32 bytes), the capture time, and an
offset and length into each pack. Records are keyed by that SHA-256, so the
same file backed up twice is stored once (no extra cross-user machinery).

## Crash safety and self-healing

- Packs are append-only. Every record carries a magic, its level, its key, its
  capture time, its length and a SHA-256-based checksum.
- The day index is the commit point: written to a temp file, fsynced, renamed,
  and the folder fsynced. Bytes past the last indexed record are an
  uncommitted tail and are cut before the next append. A crash at any point
  leaves the old day or the new day; a rerun adds each item once.
- A damaged or missing index is rebuilt from the packs, which hold every key
  and time.
- The scrub checks a bounded number of records per run, resuming from a saved
  cursor, and rebuilds bad ones by reading that original once. Bad bytes stay
  as dead space; the index points at the fresh record.

## Sizes at 1 PB

Assume 1 PB is 150 to 200 million files.

| Piece | Per item | At 200M |
| --- | --- | --- |
| Index entry | 56 B | 11.2 GB |
| Average color | 63 B (3 B plus record header) | 12.6 GB |
| Grid thumbnail, 256 px | 8 to 20 KB measured, plus 60 B header | 1.6 to 4 TB |
| Calendar | 24 B per day | under 1 MB |
| Year overviews | up to 16 colors per day | about 0.4 MB per year |

The full set lives with the archive in Albumen's data folder. Each device
keeps the part its settings choose.

## Device cache and explicit trade-offs

ingest/src/cache_policy.rs (copied line for line in
mobile/macos/Shared/ThumbCachePolicy.swift, both checked against
fixtures/cache-policy/vectors.json) sizes the cache from the device: 25% of
free space plus what the cache already holds, at least 2 GiB, at most 50% of
capacity, and always leaving max(5% of capacity, 4 GiB) free. A size the user
picks replaces the share. If the whole library fits, the device keeps all of
it and browses fully offline (a 1 TB phone with 600 GB free keeps a 6M-photo
library whole). If not, colors are kept whole first, so the full timeline
always shows, and day shards are cached by use: frequency with aging (each
open adds one, the count halves every 14 days), not just recency.

ingest/src/scale_settings.rs holds every knob in one struct with device
defaults: cache budget, pins (years, inclusive ISO date ranges, albums,
people), thumbnail size and quality, build threads, I/O priority, and scrub
rate (the whole library every 90 days). implies() reports what the settings
mean, for example "Keeps 2024–2026 offline (18.5 GB). Every photo's color is
offline, so the full timeline always shows. Other years load from the archive
when opened." pin_report() sizes each pin from the calendar alone, for example
"2019: 41,210 photos, 0.9 GB". Pinned day shards are synced and never evicted.

## Family libraries: per-person and shared views

A family of 20 adding about 6M files a year reaches 60M entries in ten years.
Each person's devices should hold what that person looks at, not the family
total. Design (not built in this pass): a person view and a shared album are
small sorted lists of keys per day, stored beside the index as
views/<view>/YYYY/YYYY-MM-DD.keys. A device's pins and its by-use cache are
counted over the days its views touch, so a phone that follows "Mine" and two
shared albums caches only those days, and the bytes come from the same packs.

## Zoomed-out views

ingest/src/browse_shape.rs:

- bursts(): consecutive shots from the same device within 3 s of each other,
  at most 60 s overall, and within 12 bits of perceptual-hash distance form
  one group. representative() picks the shot closest to the rest. dhash()
  computes the 64-bit hash from a 9x8 gray image. Wiring the groups into the
  overview rows needs the device id and hash stored per entry; that is next.
- TimeScale maps scroll position to time with log-of-age spacing (30-day
  knee): the last month gets far more of the bar than a month decades ago. It
  is monotonic and invertible, and tests prove both.

## Measured on the build box (Linux, 8 cores, synthetic data)

See the commit message for the exact commands and numbers.

## Mac validation (not done yet)

PackThumbnailStore.swift, PackGridView.swift and ThumbCachePolicy.swift are
unvalidated. Steps, once Jay says the Mac is free:

1. swift test --package-path mobile/macos --filter ThumbCachePolicyTests
2. Build a pack store from a real library with the core backfill into
   Albumen's data folder (never onto the archive drive).
3. Swap the main grid's LazyVGrid for PackGridView behind a setting, build
   with scripts/build-apple.sh, and scroll the 2019 range and a random jump
   with the hang detector running. Pass means no main-thread stall over 100 ms
   and placeholders only where the pack has no record.
