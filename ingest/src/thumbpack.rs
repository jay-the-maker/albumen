// SPDX-License-Identifier: Apache-2.0

//! Packed thumbnail pyramid and browse index, built to stay fast at any size.
//!
//! Two rules shape this module (see docs/thumbnail-packs.md):
//!
//! 1. Browsing costs what is on screen. A screenful at a date or a position
//!    reads one slice of one day's index and one block of one day's pack. A
//!    decade overview reads one small color file per year.
//! 2. Each original is read once. The caller hands in a finished pyramid
//!    (average color and thumbnail) keyed by the SHA-256 of the original; this module
//!    never opens an original.
//!
//! Layout, all inside Albumen's data folder (never in a photo folder):
//!
//! ```text
//! <root>/calendar.bin                    day -> count, running total, bytes
//! <root>/overview/<YYYY>.colors          up to 16 colors per day
//! <root>/index/<YYYY>/<YYYY-MM-DD>.idx    sorted 56-byte entries
//! <root>/colors/<YYYY>/<YYYY-MM-DD>.pack  average colors (3 bytes each)
//! <root>/thumbs/<YYYY>/<YYYY-MM-DD>.pack  ~256 px JPEG thumbnails
//! <root>/{index,colors,thumbs}/_undated.* items with no capture date
//! ```
//!
//! Packs are append-only and every record carries its own checksum. The index
//! is the commit point: it is written to a temp file, fsynced, and renamed.
//! Bytes past the indexed end of a pack are an uncommitted tail and are cut
//! off before the next append, so a crash at any point leaves either the old
//! shard or the new one, and a rerun adds each item once.
//! Items are content-addressed by the SHA-256 of the original, so the same
//! file backed up by several people is stored and thumbnailed once.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::dest;

/// Levels per item: an average color (3 bytes) and one grid thumbnail.
/// Each has its own pack so a zoomed-out view reads only colors.
pub const LEVELS: usize = 2;
/// Average-color swatch: 1x1 RGB.
pub const SWATCH_EDGE: usize = 1;
pub const SWATCH_BYTES: usize = SWATCH_EDGE * SWATCH_EDGE * 3;
/// Swatches kept per day in a year overview file.
pub const OVERVIEW_PER_DAY: usize = 16;
pub const ENTRY_BYTES: usize = 56;
pub const INDEX_HEADER: usize = 64;
pub const RECORD_HEADER: usize = 60;
const INDEX_MAGIC: &[u8; 8] = b"ALBIDX01";
const RECORD_MAGIC: &[u8; 4] = b"ALR1";
const CALENDAR_MAGIC: &[u8; 8] = b"ALBCAL02";
const CALENDAR_ROW: usize = 24;
const SECONDS_PER_DAY: i64 = 86_400;

pub type Key = [u8; 32];
type R<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// The thumbnail record set for one original.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pyramid {
    /// SHA-256 of the original's bytes.
    pub key: Key,
    /// Capture time, seconds since 1970 on the photo's own clock.
    pub time: i64,
    /// [average color, grid thumbnail]
    pub levels: [Vec<u8>; LEVELS],
}

/// One row of a day index (56 bytes). Offsets are into that day's packs. A
/// length of zero means the level is missing and the scrub rebuilds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: Key,
    pub time: i64,
    pub off: [u32; LEVELS],
    pub len: [u32; LEVELS],
}

impl Entry {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.key);
        out.extend_from_slice(&self.time.to_le_bytes());
        for o in self.off {
            out.extend_from_slice(&o.to_le_bytes());
        }
        for l in self.len {
            out.extend_from_slice(&l.to_le_bytes());
        }
    }
    fn decode(b: &[u8]) -> Entry {
        let mut key = [0u8; 32];
        key.copy_from_slice(&b[0..32]);
        let u = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        Entry {
            key,
            time: i64::from_le_bytes(b[32..40].try_into().unwrap()),
            off: [u(40), u(44)],
            len: [u(48), u(52)],
        }
    }
    pub fn day(&self) -> i32 {
        day_of(self.time)
    }
}

pub fn day_of(time: i64) -> i32 {
    if time == UNDATED_TIME {
        return UNDATED_DAY;
    }
    time.div_euclid(SECONDS_PER_DAY) as i32
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i32 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) as i32
}

pub fn civil_from_days(z: i32) -> (i64, u32, u32) {
    let z = z as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn record_sum(level: u8, key: &Key, time: i64, payload: &[u8]) -> [u8; 8] {
    let mut h = Sha256::new();
    h.update([level]);
    h.update(key);
    h.update(time.to_le_bytes());
    h.update(payload);
    let d = h.finalize();
    d[..8].try_into().unwrap()
}

fn encode_record(level: u8, key: &Key, time: i64, payload: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(RECORD_MAGIC);
    out.extend_from_slice(&[level, 0, 0, 0]);
    out.extend_from_slice(key);
    out.extend_from_slice(&time.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&record_sum(level, key, time, payload));
    out.extend_from_slice(payload);
}

/// Checks one record read from a pack and returns its payload.
pub fn verify_record<'a>(bytes: &'a [u8], level: u8, key: &Key) -> Option<&'a [u8]> {
    let (k, _time, payload) = parse_record(bytes, level)?;
    (k == *key).then_some(payload)
}

fn parse_record(bytes: &[u8], level: u8) -> Option<(Key, i64, &[u8])> {
    if bytes.len() < RECORD_HEADER
        || &bytes[0..4] != RECORD_MAGIC
        || bytes[4] != level
        || bytes[5..8] != [0, 0, 0]
    {
        return None;
    }
    let key: Key = bytes[8..40].try_into().ok()?;
    let time = i64::from_le_bytes(bytes[40..48].try_into().ok()?);
    let len = u32::from_le_bytes(bytes[48..52].try_into().ok()?) as usize;
    let payload = bytes.get(RECORD_HEADER..RECORD_HEADER + len)?;
    (record_sum(level, &key, time, payload) == bytes[52..60]).then_some((key, time, payload))
}

pub fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buf.len() {
            let n = file.seek_read(&mut buf[done..], offset + done as u64)?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            done += n;
        }
        Ok(())
    }
}

/// Writes `bytes` to `path` through a temp file, fsync and rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> R<()> {
    let dir = path.parent().ok_or("no parent")?;
    dest::create_dir_all(dir).map_err(err)?;
    let tmp = dir.join(format!(
        ".{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("x")
    ));
    let mut f = dest::create_file(&tmp).map_err(err)?;
    f.write_all(bytes).map_err(err)?;
    f.sync_all().map_err(err)?;
    drop(f);
    dest::rename(&tmp, path).map_err(err)?;
    dest::sync_dir(dir).map_err(err)
}

/// Days with no capture date.
pub const UNDATED_DAY: i32 = i32::MIN;
/// Capture time of an item with no capture date.
pub const UNDATED_TIME: i64 = i64::MIN;

/// One day's files: <root>/index/YYYY/YYYY-MM-DD.idx,
/// <root>/colors/YYYY/YYYY-MM-DD.pack and <root>/thumbs/YYYY/YYYY-MM-DD.pack
/// (or _undated.* at the top of each). The date part comes from
/// crate::day_layout, the same function the import layout uses.
#[derive(Clone, Debug)]
pub struct DayFiles {
    pub index: PathBuf,
    pub packs: [PathBuf; LEVELS],
}

impl DayFiles {
    pub fn pack(&self, level: usize) -> &Path {
        &self.packs[level]
    }
    fn parents(&self) -> Vec<&Path> {
        let mut v: Vec<&Path> = std::iter::once(&self.index)
            .chain(self.packs.iter())
            .filter_map(|p| p.parent())
            .collect();
        v.dedup();
        v
    }
}

pub fn date_of_day(day: i32) -> Option<(i64, u32, u32)> {
    (day != UNDATED_DAY).then(|| civil_from_days(day))
}

pub fn day_files(root: &Path, day: i32) -> DayFiles {
    let date = date_of_day(day);
    let at = |kind: &str, ext: &str| {
        root.join(kind)
            .join(crate::day_layout::shard_relative(date, ext))
    };
    DayFiles {
        index: at("index", "idx"),
        packs: [at("colors", "pack"), at("thumbs", "pack")],
    }
}

/// The packed store under `root` (a folder inside Albumen's data folder).
pub struct ThumbStore {
    root: PathBuf,
}

/// What `scrub` found and fixed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScrubReport {
    pub checked: u64,
    pub bad: u64,
    pub repaired: u64,
    pub unrepairable: u64,
    pub indexes_rebuilt: u64,
}

impl ThumbStore {
    pub fn open(root: &Path) -> R<ThumbStore> {
        dest::create_dir_all(&root.join("index")).map_err(err)?;
        Ok(ThumbStore {
            root: root.to_path_buf(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn day_files(&self, day: i32) -> DayFiles {
        day_files(&self.root, day)
    }

    /// Reads a day index. A damaged or missing index is rebuilt from the
    /// packs, which hold every record's key and time. The bool says whether
    /// a rebuild happened.
    pub fn read_index(&self, day: i32) -> R<(Vec<Entry>, bool)> {
        let files = self.day_files(day);
        match std::fs::read(&files.index) {
            Ok(bytes) => match decode_index(&bytes) {
                Some(entries) => Ok((entries, false)),
                None => Ok((self.rebuild_index_from_packs(day)?, true)),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if files.pack(LEVELS - 1).is_file() {
                    Ok((self.rebuild_index_from_packs(day)?, true))
                } else {
                    Ok((Vec::new(), false))
                }
            }
            Err(e) => Err(err(e)),
        }
    }

    fn rebuild_index_from_packs(&self, day: i32) -> R<Vec<Entry>> {
        let files = self.day_files(day);
        let mut by_key: BTreeMap<Key, Entry> = BTreeMap::new();
        for level in 0..LEVELS {
            let bytes = std::fs::read(files.pack(level)).unwrap_or_default();
            let mut pos = 0usize;
            while pos + RECORD_HEADER <= bytes.len() {
                let Some((key, time, payload)) = parse_record(&bytes[pos..], level as u8) else {
                    break;
                };
                let e = by_key.entry(key).or_insert(Entry {
                    key,
                    time,
                    off: [0; LEVELS],
                    len: [0; LEVELS],
                });
                e.off[level] = pos as u32;
                e.len[level] = payload.len() as u32;
                pos += RECORD_HEADER + payload.len();
            }
        }
        let mut entries: Vec<Entry> = by_key.into_values().collect();
        entries.sort_by(|a, b| (a.time, a.key).cmp(&(b.time, b.key)));
        self.write_index(day, &entries)?;
        Ok(entries)
    }

    fn write_index(&self, day: i32, entries: &[Entry]) -> R<()> {
        write_atomic(&self.day_files(day).index, &encode_index(entries))
    }

    /// Cuts each pack back to the end of its last indexed record. Anything
    /// after that was never committed.
    fn trim_tails(&self, day: i32, entries: &[Entry]) -> R<[u64; LEVELS]> {
        let files = self.day_files(day);
        let mut ends = [0u64; LEVELS];
        for e in entries {
            for l in 0..LEVELS {
                if e.len[l] > 0 {
                    ends[l] = ends[l].max(e.off[l] as u64 + RECORD_HEADER as u64 + e.len[l] as u64);
                }
            }
        }
        for (l, end) in ends.iter().enumerate() {
            let path = files.pack(l).to_path_buf();
            if let Ok(meta) = std::fs::metadata(&path) {
                if meta.len() > *end {
                    let f = dest::open_read_write(&path).map_err(err)?;
                    dest::set_len(&f, &path, *end).map_err(err)?;
                    f.sync_all().map_err(err)?;
                }
            }
        }
        Ok(ends)
    }

    fn append_packs(&self, day: i32, bufs: &[Vec<u8>; LEVELS]) -> R<()> {
        let files = self.day_files(day);
        for l in 0..LEVELS {
            if bufs[l].is_empty() {
                continue;
            }
            let path = files.pack(l).to_path_buf();
            let mut f = dest::open_append(&path).map_err(err)?;
            f.write_all(&bufs[l]).map_err(err)?;
            f.sync_all().map_err(err)?;
        }
        for d in files.parents() {
            dest::sync_dir(d).map_err(err)?;
        }
        Ok(())
    }

    /// Adds pyramids to one day. Keys already present are skipped, so a rerun
    /// or a second family member's copy of the same file adds nothing.
    /// Returns how many were added.
    pub fn commit_day(&self, day: i32, items: &[Pyramid]) -> R<usize> {
        let files = self.day_files(day);
        for d in files.parents() {
            dest::create_dir_all(d).map_err(err)?;
        }
        let (mut entries, _) = self.read_index(day)?;
        let ends = self.trim_tails(day, &entries)?;
        let mut known: HashSet<Key> = entries.iter().map(|e| e.key).collect();
        let mut bufs: [Vec<u8>; LEVELS] = Default::default();
        let mut added = 0;
        for p in items {
            if day_of(p.time) != day || !known.insert(p.key) {
                continue;
            }
            let mut e = Entry {
                key: p.key,
                time: p.time,
                off: [0; LEVELS],
                len: [0; LEVELS],
            };
            for l in 0..LEVELS {
                let off = ends[l] + bufs[l].len() as u64;
                if off + (RECORD_HEADER + p.levels[l].len()) as u64 > u32::MAX as u64 {
                    return Err(format!(
                        "day pack {} would pass 4 GiB",
                        files.pack(l).display()
                    ));
                }
                e.off[l] = off as u32;
                e.len[l] = p.levels[l].len() as u32;
                encode_record(l as u8, &p.key, p.time, &p.levels[l], &mut bufs[l]);
            }
            entries.push(e);
            added += 1;
        }
        if added == 0 {
            return Ok(0);
        }
        self.append_packs(day, &bufs)?;
        entries.sort_by(|a, b| (a.time, a.key).cmp(&(b.time, b.key)));
        self.write_index(day, &entries)?;
        Ok(added)
    }

    /// All days that have an index shard, in order (_undated first).
    pub fn days(&self) -> Vec<i32> {
        let mut out = Vec::new();
        let Ok(top) = std::fs::read_dir(self.root.join("index")) else {
            return out;
        };
        for y in top.flatten() {
            let name = y.file_name().to_string_lossy().to_string();
            if name == format!("{}.idx", crate::day_layout::UNDATED) {
                out.push(UNDATED_DAY);
                continue;
            }
            let Ok(ds) = std::fs::read_dir(y.path()) else {
                continue;
            };
            for d in ds.flatten() {
                let n = d.file_name().to_string_lossy().to_string();
                if let Some((yy, m, dd)) = n
                    .strip_suffix(".idx")
                    .and_then(crate::day_layout::parse_date_name)
                {
                    out.push(days_from_civil(yy, m, dd));
                }
            }
        }
        out.sort();
        out
    }

    /// Rewrites calendar.bin from the day index headers. Runs after a batch,
    /// never during browsing.
    pub fn rebuild_calendar(&self) -> R<()> {
        let mut rows = Vec::new();
        for day in self.days() {
            let path = self.day_files(day).index;
            let Ok(f) = File::open(&path) else { continue };
            let mut h = [0u8; INDEX_HEADER];
            if read_at(&f, &mut h, 0).is_err() || &h[0..8] != INDEX_MAGIC {
                continue;
            }
            let files = self.day_files(day);
            let bytes: u64 = files
                .packs
                .iter()
                .filter_map(|p| std::fs::metadata(p).ok())
                .map(|m| m.len())
                .sum();
            rows.push((day, u64::from_le_bytes(h[8..16].try_into().unwrap()), bytes));
        }
        write_atomic(&self.root.join("calendar.bin"), &encode_calendar(&rows))
    }

    /// Rewrites the swatch overview for the given years.
    pub fn rebuild_overview(&self, years: &[i64]) -> R<()> {
        let days = self.days();
        for &year in years {
            let mut out = Vec::new();
            for &day in days
                .iter()
                .filter(|d| date_of_day(**d).is_some_and(|x| x.0 == year))
            {
                let (entries, _) = self.read_index(day)?;
                let take = sample(&entries, OVERVIEW_PER_DAY);
                let swatches = read_level(&self.day_files(day), &take, 0);
                let good: Vec<&Vec<u8>> = swatches
                    .iter()
                    .flatten()
                    .filter(|s| s.len() == SWATCH_BYTES)
                    .collect();
                out.extend_from_slice(&day.to_le_bytes());
                out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
                out.extend_from_slice(&(good.len() as u16).to_le_bytes());
                for s in good {
                    out.extend_from_slice(s);
                }
            }
            write_atomic(
                &self.root.join("overview").join(format!("{year:04}.colors")),
                &out,
            )?;
        }
        Ok(())
    }

    /// Finishes a batch: overviews of the touched years, then the calendar.
    pub fn finish(&self, touched_days: &HashSet<i32>) -> R<()> {
        let mut years: Vec<i64> = touched_days
            .iter()
            .filter_map(|d| date_of_day(*d).map(|x| x.0))
            .collect();
        years.sort();
        years.dedup();
        self.rebuild_overview(&years)?;
        self.rebuild_calendar()
    }

    /// Verifies up to `budget` entries, starting where the last scrub
    /// stopped, and rebuilds bad ones with `rebuild` (which reads that
    /// original once and returns its pyramid). Bad bytes stay in the pack as
    /// dead space; the index points at the fresh copy.
    pub fn scrub(
        &self,
        budget: u64,
        rebuild: &mut dyn FnMut(&Key) -> Option<Pyramid>,
    ) -> R<ScrubReport> {
        let mut report = ScrubReport::default();
        let days = self.days();
        if days.is_empty() || budget == 0 {
            return Ok(report);
        }
        let cursor_path = self.root.join("scrub.cursor");
        let (cur_day, cur_idx) = std::fs::read(&cursor_path)
            .ok()
            .filter(|b| b.len() == 12)
            .map(|b| {
                (
                    i32::from_le_bytes(b[0..4].try_into().unwrap()),
                    u64::from_le_bytes(b[4..12].try_into().unwrap()),
                )
            })
            .unwrap_or((days[0], 0));
        let start = days.iter().position(|d| *d >= cur_day).unwrap_or(0);
        let mut next = (days[0], 0u64);
        for step in 0..days.len() {
            let day = days[(start + step) % days.len()];
            let (entries, rebuilt) = self.read_index(day)?;
            report.indexes_rebuilt += rebuilt as u64;
            let mut i = if step == 0 && day == cur_day {
                (cur_idx as usize).min(entries.len())
            } else {
                0
            };
            let files = self.day_files(day);
            let mut fixes = Vec::new();
            while i < entries.len() && report.checked < budget {
                let e = &entries[i];
                report.checked += 1;
                let ok = (0..LEVELS).all(|l| {
                    e.len[l] > 0 && read_level(&files, std::slice::from_ref(e), l)[0].is_some()
                });
                if !ok {
                    report.bad += 1;
                    match rebuild(&e.key) {
                        Some(p) if p.key == e.key => fixes.push(Pyramid { time: e.time, ..p }),
                        _ => report.unrepairable += 1,
                    }
                }
                i += 1;
            }
            let more_here = i < entries.len();
            if !fixes.is_empty() {
                report.repaired += self.replace(day, entries, &fixes)? as u64;
            }
            if more_here {
                next = (day, i as u64);
                break;
            }
            next = (days[(start + step + 1) % days.len()], 0);
            if report.checked >= budget {
                break;
            }
        }
        let mut c = next.0.to_le_bytes().to_vec();
        c.extend_from_slice(&next.1.to_le_bytes());
        write_atomic(&cursor_path, &c)?;
        Ok(report)
    }

    fn replace(&self, day: i32, mut entries: Vec<Entry>, fixes: &[Pyramid]) -> R<usize> {
        let ends = self.trim_tails(day, &entries)?;
        let pos: HashMap<Key, usize> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.key, i))
            .collect();
        let mut bufs: [Vec<u8>; LEVELS] = Default::default();
        for p in fixes {
            let Some(&i) = pos.get(&p.key) else { continue };
            for l in 0..LEVELS {
                entries[i].off[l] = (ends[l] + bufs[l].len() as u64) as u32;
                entries[i].len[l] = p.levels[l].len() as u32;
                encode_record(l as u8, &p.key, p.time, &p.levels[l], &mut bufs[l]);
            }
        }
        self.append_packs(day, &bufs)?;
        self.write_index(day, &entries)?;
        Ok(fixes.len())
    }
}

fn sample(entries: &[Entry], n: usize) -> Vec<Entry> {
    if entries.len() <= n {
        return entries.to_vec();
    }
    (0..n).map(|i| entries[i * entries.len() / n]).collect()
}

pub fn encode_index(entries: &[Entry]) -> Vec<u8> {
    let mut body = Vec::with_capacity(entries.len() * ENTRY_BYTES);
    for e in entries {
        e.encode(&mut body);
    }
    let mut out = Vec::with_capacity(INDEX_HEADER + body.len());
    out.extend_from_slice(INDEX_MAGIC);
    out.extend_from_slice(&(entries.len() as u64).to_le_bytes());
    out.extend_from_slice(&Sha256::digest(&body)[..16]);
    out.resize(INDEX_HEADER, 0);
    out.extend_from_slice(&body);
    out
}

pub fn decode_index(bytes: &[u8]) -> Option<Vec<Entry>> {
    if bytes.len() < INDEX_HEADER || &bytes[0..8] != INDEX_MAGIC {
        return None;
    }
    let count = u64::from_le_bytes(bytes[8..16].try_into().ok()?) as usize;
    let body = &bytes[INDEX_HEADER..];
    if body.len() != count * ENTRY_BYTES || Sha256::digest(body)[..16] != bytes[16..32] {
        return None;
    }
    Some(body.chunks_exact(ENTRY_BYTES).map(Entry::decode).collect())
}

/// Calendar rows: day, photos that day, running total before it, and the
/// day's pack bytes (so a selection's size needs no thumbnail scan).
pub fn encode_calendar(rows: &[(i32, u64, u64)]) -> Vec<u8> {
    let mut out = CALENDAR_MAGIC.to_vec();
    let mut total = 0u64;
    for (day, count, bytes) in rows {
        out.extend_from_slice(&day.to_le_bytes());
        out.extend_from_slice(&(*count as u32).to_le_bytes());
        out.extend_from_slice(&total.to_le_bytes());
        out.extend_from_slice(&bytes.to_le_bytes());
        total += count;
    }
    out
}

/// Reads one level for entries of a single day with one ranged read of
/// that level's pack, and verifies each record. A bad or missing record is
/// None, which a viewer shows as a placeholder.
pub fn read_level(files: &DayFiles, entries: &[Entry], level: usize) -> Vec<Option<Vec<u8>>> {
    let mut out = vec![None; entries.len()];
    let live: Vec<&Entry> = entries.iter().filter(|e| e.len[level] > 0).collect();
    if live.is_empty() {
        return out;
    }
    let lo = live.iter().map(|e| e.off[level] as u64).min().unwrap();
    let hi = live
        .iter()
        .map(|e| e.off[level] as u64 + (RECORD_HEADER as u64) + e.len[level] as u64)
        .max()
        .unwrap();
    let Ok(f) = File::open(files.pack(level)) else {
        return out;
    };
    let mut block = vec![0u8; (hi - lo) as usize];
    if read_at(&f, &mut block, lo).is_err() {
        // A short pack: read record by record so the good ones still show.
        for (i, e) in entries.iter().enumerate() {
            if e.len[level] == 0 {
                continue;
            }
            let mut b = vec![0u8; RECORD_HEADER + e.len[level] as usize];
            if read_at(&f, &mut b, e.off[level] as u64).is_ok() {
                out[i] = verify_record(&b, level as u8, &e.key).map(|p| p.to_vec());
            }
        }
        return out;
    }
    for (i, e) in entries.iter().enumerate() {
        if e.len[level] == 0 {
            continue;
        }
        let s = (e.off[level] as u64 - lo) as usize;
        let rec = &block[s..s + RECORD_HEADER + e.len[level] as usize];
        out[i] = verify_record(rec, level as u8, &e.key).map(|p| p.to_vec());
    }
    out
}

/// The read side every viewer uses. Opening it loads the calendar, which is
/// 16 bytes per day that has photos (about 300 KB for 50 years), not per photo.
pub struct Browser {
    root: PathBuf,
    days: Vec<i32>,
    counts: Vec<u32>,
    cumulative: Vec<u64>,
    bytes: Vec<u64>,
}

/// One screenful, grouped by day so each day is one ranged read.
pub struct Screen {
    pub parts: Vec<(i32, Vec<Entry>)>,
}

impl Screen {
    pub fn len(&self) -> usize {
        self.parts.iter().map(|p| p.1.len()).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Browser {
    pub fn open(root: &Path) -> R<Browser> {
        let bytes = std::fs::read(root.join("calendar.bin")).map_err(err)?;
        if bytes.len() < 8
            || &bytes[0..8] != CALENDAR_MAGIC
            || (bytes.len() - 8) % CALENDAR_ROW != 0
        {
            return Err("calendar.bin is damaged; the next batch rebuilds it".into());
        }
        let mut b = Browser {
            root: root.to_path_buf(),
            days: vec![],
            counts: vec![],
            cumulative: vec![],
            bytes: vec![],
        };
        for row in bytes[8..].chunks_exact(CALENDAR_ROW) {
            b.bytes
                .push(u64::from_le_bytes(row[16..24].try_into().unwrap()));
            b.days
                .push(i32::from_le_bytes(row[0..4].try_into().unwrap()));
            b.counts
                .push(u32::from_le_bytes(row[4..8].try_into().unwrap()));
            b.cumulative
                .push(u64::from_le_bytes(row[8..16].try_into().unwrap()));
        }
        Ok(b)
    }

    pub fn total(&self) -> u64 {
        match (self.cumulative.last(), self.counts.last()) {
            (Some(c), Some(n)) => c + *n as u64,
            _ => 0,
        }
    }

    pub fn days(&self) -> &[i32] {
        &self.days
    }

    pub fn day_files(&self, day: i32) -> DayFiles {
        day_files(&self.root, day)
    }

    /// Photos and pack bytes in an inclusive range of days, from the calendar
    /// alone.
    pub fn selection(&self, first_day: i32, last_day: i32) -> (u64, u64) {
        let a = self.days.partition_point(|d| *d < first_day);
        let b = self.days.partition_point(|d| *d <= last_day);
        (
            self.counts[a..b].iter().map(|c| *c as u64).sum(),
            self.bytes[a..b].iter().sum(),
        )
    }

    /// Position of the first photo on or after `day`.
    pub fn position_of_day(&self, day: i32) -> u64 {
        let i = self.days.partition_point(|d| *d < day);
        if i == self.days.len() {
            self.total()
        } else {
            self.cumulative[i]
        }
    }

    /// `n` entries from library position `pos`, reading only the slices of
    /// the day indexes that hold them.
    pub fn screen_at(&self, pos: u64, n: usize) -> R<Screen> {
        let mut parts = Vec::new();
        let mut want = n as u64;
        let mut i = self
            .cumulative
            .partition_point(|c| *c <= pos)
            .saturating_sub(1);
        let mut skip = pos.saturating_sub(*self.cumulative.get(i).unwrap_or(&0));
        while want > 0 && i < self.days.len() {
            let take = (self.counts[i] as u64).saturating_sub(skip).min(want);
            if take > 0 {
                let f = File::open(&self.day_files(self.days[i]).index).map_err(err)?;
                let mut buf = vec![0u8; take as usize * ENTRY_BYTES];
                read_at(
                    &f,
                    &mut buf,
                    INDEX_HEADER as u64 + skip * ENTRY_BYTES as u64,
                )
                .map_err(err)?;
                parts.push((
                    self.days[i],
                    buf.chunks_exact(ENTRY_BYTES).map(Entry::decode).collect(),
                ));
                want -= take;
            }
            skip = 0;
            i += 1;
        }
        Ok(Screen { parts })
    }

    pub fn screen_at_day(&self, day: i32, n: usize) -> R<Screen> {
        self.screen_at(self.position_of_day(day), n)
    }

    /// Thumbnails of one level for a screen: one ranged pack read per day.
    pub fn load(&self, screen: &Screen, level: usize) -> Vec<Option<Vec<u8>>> {
        let mut out = Vec::with_capacity(screen.len());
        for (day, entries) in &screen.parts {
            out.extend(read_level(&self.day_files(*day), entries, level));
        }
        out
    }

    /// Swatches for a span of years, read from the per-year overview files
    /// only. Returns (day, photos that day, swatches).
    pub fn overview(
        &self,
        first_year: i64,
        last_year: i64,
    ) -> Vec<(i32, u32, Vec<[u8; SWATCH_BYTES]>)> {
        let mut out = Vec::new();
        for year in first_year..=last_year {
            let Ok(b) = std::fs::read(self.root.join("overview").join(format!("{year:04}.colors")))
            else {
                continue;
            };
            let mut p = 0;
            while p + 10 <= b.len() {
                let day = i32::from_le_bytes(b[p..p + 4].try_into().unwrap());
                let count = u32::from_le_bytes(b[p + 4..p + 8].try_into().unwrap());
                let n = u16::from_le_bytes(b[p + 8..p + 10].try_into().unwrap()) as usize;
                p += 10;
                let mut sw = Vec::with_capacity(n);
                for _ in 0..n {
                    let Some(s) = b.get(p..p + SWATCH_BYTES) else {
                        break;
                    };
                    sw.push(s.try_into().unwrap());
                    p += SWATCH_BYTES;
                }
                out.push((day, count, sw));
            }
        }
        out
    }
}

/// Synthetic shard writer for benchmarks: `count` full-size index entries
/// whose thumbnails point at the `shared` records in that day's packs, so a
/// 100M-entry library fits on one disk while every read is a real read.
pub fn write_synthetic_day(
    store: &ThumbStore,
    day: i32,
    count: usize,
    shared: &[Pyramid],
) -> R<()> {
    let files = store.day_files(day);
    for d in files.parents() {
        dest::create_dir_all(d).map_err(err)?;
    }
    let t0 = day as i64 * SECONDS_PER_DAY;
    let mut offs = vec![[0u32; LEVELS]; shared.len()];
    for l in 0..LEVELS {
        let mut buf = Vec::new();
        for (i, p) in shared.iter().enumerate() {
            offs[i][l] = buf.len() as u32;
            encode_record(l as u8, &p.key, t0, &p.levels[l], &mut buf);
        }
        write_atomic(files.pack(l), &buf)?;
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let s = i % shared.len();
        let p = &shared[s];
        entries.push(Entry {
            key: p.key,
            time: t0 + (i as i64 * SECONDS_PER_DAY / count.max(1) as i64),
            off: offs[s],
            len: std::array::from_fn(|l| p.levels[l].len() as u32),
        });
    }
    write_atomic(&files.index, &encode_index(&entries))
}
