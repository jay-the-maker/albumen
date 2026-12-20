// SPDX-License-Identifier: Apache-2.0

//! Copy a read-only source tree into an archive layout.
//!
//! The default preset stores originals at `YYYY/YYYY-MM-DD/<name>`. Identical
//! bytes are kept once. Every source path for that hash is written beside the
//! manifest. Dot-files, AppleDouble names, zero-byte files, and partial or
//! temp names are skipped and listed with a reason. A group that shares a
//! folder and a stem takes its date from one primary file. Sidecars and a
//! Live Photo movie follow that date.
//!
//! `--preset chronoframe` is the legacy layout
//! `YYYY/YYYYMMDD/{category}/<name>`, with same-name dedupe inside a folder.
//!
//! The source is opened read-only. Destination writes go through [`crate::dest`].
//! The journal lives in Albumen's data folder, never in the source.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::archive_config::ArchiveSelection;
use crate::checksum::{copy_hashed, sha256_file, sha256_hex, to_hex};
use crate::day_layout::UNDATED;
use crate::dest;
use crate::discover::check_filename;
use crate::error::IngestError;
use crate::export::{check_relative, ExportDest};
use crate::import_dest::{
    render_layout_with, resolve_capture_day, CaptureClocksSource, CaptureResolution, CivilDay,
    ExifToolClocks,
};
use crate::mtime::{mtime_of, representable_mtime};
use crate::source::SourceRoot;
use crate::user_meta::{
    data_meta_root, resolve_effective_metadata, EmbeddedMetadata, PhotoIdentity, ResolveRequest,
    UserMetaIndex, UserMetaStore,
};

/// Photo extensions. Compared in lowercase, without the dot.
pub const PHOTO_EXT: &[&str] = &[
    "jpg", "jpeg", "heic", "heif", "png", "tif", "tiff", "gif", "webp", "avif", "bmp",
];
/// Camera raw extensions.
pub const RAW_EXT: &[&str] = &[
    "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "srw", "pef",
];
/// Video extensions.
pub const VIDEO_EXT: &[&str] = &[
    "mov", "mp4", "m4v", "mts", "m2ts", "avi", "3gp", "mkv", "webm", "wmv", "insv",
];
/// Audio extensions.
pub const AUDIO_EXT: &[&str] = &["m4a", "wav", "mp3", "aac"];
/// Sidecars that follow the primary file's date.
pub const SIDECAR_EXT: &[&str] = &["aae", "xmp", "thm"];
/// Partial and temp extensions the default preset skips.
pub const PARTIAL_EXT: &[&str] = &[
    "part",
    "crdownload",
    "tmp",
    "temp",
    "download",
    "filepart",
    "partial",
    "incomplete",
];

const MANIFEST: &str = "SHA256SUMS";
const SOURCES: &str = "SHA256SUMS.sources.jsonl";
const DUPLICATES: &str = "duplicates.jsonl";
const LOG: &str = "archive.jsonl";
const JOURNAL: &str = "archive-journal.jsonl";

/// How identical bytes are treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedupeScope {
    /// One copy for the whole destination. Other names are logged.
    Content,
    /// Skip only when the same name in that folder already has these bytes.
    SameName,
    /// Do not look across names. An existing identical path is still left as it is.
    None,
}

/// What to do with a zero-byte file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZeroByte {
    Skip,
    Copy,
}

/// How a name that already holds different bytes is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollisionStyle {
    /// `name__2.ext`, then `name__3.ext`.
    Albumen,
    /// `name_1.ext`, then `name_2.ext`.
    Chrono,
}

/// Where a capture day comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatePolicy {
    /// DateTimeOriginal, then CreateDate, then a date in the filename.
    /// File mtime is not a capture day. A missing day uses the undated folder.
    Metadata,
    /// The metadata order, then a birth time that is not 1970, then mtime.
    Legacy,
}

/// Named rule set. Flags can replace any field after the preset is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveRules {
    pub layout: String,
    pub dedupe: DedupeScope,
    pub zero_byte: ZeroByte,
    pub collision: CollisionStyle,
    pub date_policy: DatePolicy,
    pub skip_dotfiles: bool,
    pub skip_partials: bool,
    pub media_only: bool,
    pub undated_folder: String,
    pub selection: ArchiveSelection,
}

/// `default` or `chronoframe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Default,
    Chronoframe,
}

impl ArchiveRules {
    pub fn preset(preset: Preset) -> Self {
        match preset {
            Preset::Default => Self {
                layout: "{YYYY}/{YYYY-MM-DD}".to_string(),
                dedupe: DedupeScope::Content,
                zero_byte: ZeroByte::Skip,
                collision: CollisionStyle::Chrono,
                date_policy: DatePolicy::Metadata,
                skip_dotfiles: true,
                skip_partials: true,
                media_only: false,
                undated_folder: UNDATED.to_string(),
                selection: ArchiveSelection::All,
            },
            Preset::Chronoframe => Self {
                layout: "{YYYY}/{YYYYMMDD}/{category}".to_string(),
                dedupe: DedupeScope::SameName,
                zero_byte: ZeroByte::Skip,
                collision: CollisionStyle::Chrono,
                date_policy: DatePolicy::Legacy,
                skip_dotfiles: true,
                skip_partials: true,
                media_only: false,
                undated_folder: UNDATED.to_string(),
                selection: ArchiveSelection::All,
            },
        }
    }
}

impl DedupeScope {
    pub fn parse(text: &str) -> Result<Self, IngestError> {
        match text {
            "content" => Ok(Self::Content),
            "same-name" => Ok(Self::SameName),
            "none" => Ok(Self::None),
            _ => Err(IngestError::store(
                "archive",
                text,
                "dedupe is content, same-name, or none",
            )),
        }
    }
}

impl ZeroByte {
    pub fn parse(text: &str) -> Result<Self, IngestError> {
        match text {
            "skip" => Ok(Self::Skip),
            "copy" => Ok(Self::Copy),
            _ => Err(IngestError::store(
                "archive",
                text,
                "zero-byte is skip or copy",
            )),
        }
    }
}

impl CollisionStyle {
    pub fn parse(text: &str) -> Result<Self, IngestError> {
        match text {
            "albumen" => Ok(Self::Albumen),
            "chrono" => Ok(Self::Chrono),
            _ => Err(IngestError::store(
                "archive",
                text,
                "collision is albumen or chrono",
            )),
        }
    }
}

impl ArchiveRules {
    pub fn apply_flags(
        mut self,
        layout: Option<String>,
        dedupe: Option<&str>,
        zero_byte: Option<&str>,
        collision: Option<&str>,
    ) -> Result<Self, IngestError> {
        if let Some(layout) = layout {
            self.layout = layout;
        }
        if let Some(dedupe) = dedupe {
            self.dedupe = DedupeScope::parse(dedupe)?;
        }
        if let Some(zero_byte) = zero_byte {
            self.zero_byte = ZeroByte::parse(zero_byte)?;
        }
        if let Some(collision) = collision {
            self.collision = CollisionStyle::parse(collision)?;
        }
        Ok(self)
    }
}

impl Preset {
    pub fn parse(text: &str) -> Result<Self, IngestError> {
        match text {
            "default" => Ok(Self::Default),
            "chronoframe" => Ok(Self::Chronoframe),
            _ => Err(IngestError::store(
                "archive",
                text,
                "preset is default or chronoframe",
            )),
        }
    }
}

/// One capture day for a source file. `None` means the undated folder.
pub trait DateProbe {
    fn day(&self, path: &Path, name: &str) -> Option<CivilDay>;
}

/// ExifTool when it is present, then the filename, then the legacy fallbacks.
#[derive(Debug, Clone, Copy)]
pub struct MetadataDates {
    pub policy: DatePolicy,
    /// Seconds east of UTC. `None` uses this computer's local offset.
    pub zone_offset: Option<i32>,
}

impl DateProbe for MetadataDates {
    fn day(&self, path: &Path, name: &str) -> Option<CivilDay> {
        if let Some(day) = exif_day(path, self.zone_offset) {
            return Some(day);
        }
        if let Some(day) = filename_day(name) {
            return Some(day);
        }
        if self.policy == DatePolicy::Legacy {
            if let Some(day) = birth_day(path) {
                return Some(day);
            }
            if let Some(day) = mtime_day(path) {
                return Some(day);
            }
        }
        None
    }
}

/// Dates supplied by the caller. A missing name is undated.
#[derive(Debug, Default, Clone)]
pub struct FixedDates {
    pub by_name: HashMap<String, CivilDay>,
}

impl DateProbe for FixedDates {
    fn day(&self, _path: &Path, name: &str) -> Option<CivilDay> {
        self.by_name.get(name).copied()
    }
}

/// Free bytes on the destination volume.
pub trait FreeSpace {
    fn available(&self, path: &Path) -> Result<u64, IngestError>;
}

/// The volume that holds `path`, via the platform call in `albumen-win`.
#[derive(Debug, Default, Clone, Copy)]
pub struct VolumeFree;

impl FreeSpace for VolumeFree {
    fn available(&self, path: &Path) -> Result<u64, IngestError> {
        let probe = nearest_existing(path);
        let space = albumen_win::volume_space(&probe).map_err(|err| {
            IngestError::store(
                "archive",
                probe.display().to_string(),
                format!("share not reachable: {err}"),
            )
        })?;
        if space.read_only {
            return Err(IngestError::store(
                "archive",
                probe.display().to_string(),
                "share not reachable: destination is read-only",
            ));
        }
        Ok(space.free_bytes)
    }
}

/// Pause or stop between files. The Mac app and `albumen browse` can hold one.
#[derive(Debug, Clone)]
pub struct ArchiveControl {
    pause: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl Default for ArchiveControl {
    fn default() -> Self {
        Self::new()
    }
}

impl ArchiveControl {
    pub fn new() -> Self {
        Self {
            pause: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn pause(&self) {
        self.pause.store(true, Ordering::Relaxed);
    }

    pub fn resume_running(&self) {
        self.pause.store(false, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn wait(&self) -> bool {
        while self.pause.load(Ordering::Relaxed) {
            if self.stop.load(Ordering::Relaxed) {
                return false;
            }
            thread::sleep(Duration::from_millis(50));
        }
        !self.stop.load(Ordering::Relaxed)
    }
}

/// Progress the app can show. The CLI prints a line for each one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveEvent {
    Skipped {
        source: String,
        reason: String,
    },
    Stored {
        source: String,
        stored: String,
        sha256: String,
    },
    Duplicate {
        source: String,
        stored: String,
        sha256: String,
    },
    Stopped,
    /// Bytes copied so far against the dry-run total.
    Progress {
        mib_s: String,
        eta: String,
    },
}

/// Text summary for the CLI and a future backup screen.
pub fn format_report(report: &ArchiveReport) -> String {
    let mut lines = Vec::new();
    if report.dry_run {
        lines.push("dry-run: the source was only read".to_string());
    }
    lines.push(format!("seen: {}", report.seen));
    lines.push(format!("copied: {}", report.copied));
    lines.push(format!("stored: {}", report.stored_total));
    lines.push(format!("duplicates: {}", report.duplicates));
    lines.push(format!("unique bytes: {}", report.unique_bytes));
    lines.push(format!("duplicate bytes: {}", report.duplicate_bytes));
    lines.push(format!("mismatches: {}", report.mismatches));
    for (reason, count) in &report.skipped {
        lines.push(format!("skipped {reason}: {count}"));
    }
    if report.skipped_unselected > 0 {
        lines.push(format!("skipped unselected: {}", report.skipped_unselected));
    }
    for (year, (files, bytes)) in &report.by_year {
        let undated = year == "undated";
        if *bytes == 0 && !undated {
            continue;
        }
        if undated && *files == 0 {
            continue;
        }
        let label = if undated { "_undated" } else { year.as_str() };
        lines.push(format!("year {label}: {files} files, {bytes} bytes"));
    }
    if let Some(rate) = &report.throughput_mib_s {
        lines.push(format!("throughput: {rate} MiB/s"));
    }
    if let Some(eta) = &report.eta {
        lines.push(format!("eta: {eta}"));
    }
    if report.stopped {
        lines.push("stopped: run again with --resume".to_string());
    }
    if !report.dry_run {
        if let Some(rate) = &report.throughput_mib_s {
            lines.push(format!(
                "summary: copied {} files, {} bytes, {rate} MiB/s",
                report.copied, report.unique_bytes
            ));
        }
    }
    lines.join("\n")
}

/// Counts from one run. Dry-run fills the same fields and writes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveReport {
    pub dry_run: bool,
    pub stopped: bool,
    pub seen: u64,
    pub skipped: BTreeMap<String, u64>,
    pub skipped_unselected: u64,
    pub stored_total: u64,
    pub duplicates: u64,
    pub copied: u64,
    pub unique_bytes: u64,
    pub duplicate_bytes: u64,
    pub by_year: BTreeMap<String, (u64, u64)>,
    pub mismatches: u64,
    pub throughput_mib_s: Option<String>,
    pub eta: Option<String>,
}

impl ArchiveReport {
    fn new(dry_run: bool) -> Self {
        Self {
            dry_run,
            stopped: false,
            seen: 0,
            skipped: BTreeMap::new(),
            skipped_unselected: 0,
            stored_total: 0,
            duplicates: 0,
            copied: 0,
            unique_bytes: 0,
            duplicate_bytes: 0,
            by_year: BTreeMap::new(),
            mismatches: 0,
            throughput_mib_s: None,
            eta: None,
        }
    }
}

/// Arguments for one archive run. Paths come from the caller.
pub struct ArchiveOptions<'a> {
    pub source: &'a Path,
    pub dest: &'a str,
    pub rules: ArchiveRules,
    pub dry_run: bool,
    pub resume: bool,
    pub reserve_bytes: u64,
    pub data_dir: &'a Path,
    /// Folder that holds `<dir>/meta` user-metadata shards. When `None`,
    /// [`Self::data_dir`] is used. Journals stay in `data_dir`.
    pub user_meta_dir: Option<&'a Path>,
    pub dates: &'a dyn DateProbe,
    pub space: &'a dyn FreeSpace,
    pub control: Option<&'a ArchiveControl>,
    /// Copy one generated stream of this many bytes and print a rate.
    pub synthetic_bytes: Option<u64>,
    /// Extrapolate the measured rate to this many bytes.
    pub eta_for: Option<u64>,
}

struct Item {
    relative: String,
    name: String,
    len: u64,
    parent: String,
    stem: String,
    force_skip: Option<&'static str>,
}

struct Planned {
    item: Item,
    day: Option<CivilDay>,
    category: String,
}

#[derive(Clone)]
struct Kept {
    stored: String,
    sha256: String,
    bytes: u64,
}

enum Sink {
    Dir(PathBuf),
    S3(crate::s3::S3Store),
    Smb(crate::rclone::RcloneStore),
}

/// `8M`, `50G`, `14.6T`, or a plain byte count. `K`, `M`, `G`, and `T` are powers of 1024.
pub fn parse_size(text: &str) -> Result<u64, IngestError> {
    let text = text.trim();
    let (number, factor) = if let Some(rest) = text.strip_suffix(['T', 't']) {
        (rest, 1024u64.pow(4))
    } else if let Some(rest) = text.strip_suffix(['G', 'g']) {
        (rest, 1024u64.pow(3))
    } else if let Some(rest) = text.strip_suffix(['M', 'm']) {
        (rest, 1024u64.pow(2))
    } else if let Some(rest) = text.strip_suffix(['K', 'k']) {
        (rest, 1024)
    } else {
        (text, 1)
    };
    let value: f64 = number.parse().map_err(|_| {
        IngestError::store(
            "archive",
            text,
            "size is a number with optional K, M, G, or T",
        )
    })?;
    if !value.is_finite() || value < 0.0 {
        return Err(IngestError::store("archive", text, "size is not negative"));
    }
    Ok((value * factor as f64).round() as u64)
}

/// Read `source` and copy originals into `dest`. Dry-run writes nothing.
pub fn run_archive(
    opts: &ArchiveOptions<'_>,
    events: &mut dyn FnMut(ArchiveEvent),
) -> Result<ArchiveReport, IngestError> {
    if let Some(bytes) = opts.synthetic_bytes {
        return run_throughput(opts, bytes);
    }
    opts.rules.selection.validate()?;
    let source = SourceRoot::open(opts.source)?;
    refuse_dest_text(&source, opts.dest)?;
    source.refuse_destination(opts.data_dir)?;
    if let Some(meta_dir) = opts.user_meta_dir {
        source.refuse_destination(meta_dir)?;
    }
    let user_meta = load_user_meta(opts)?;
    if opts.dry_run {
        let items = collect(&source)?;
        return plan_only(opts, &items, &user_meta);
    }
    let sink = open_sink(opts.dest)?;
    if let Sink::Dir(ref root) = sink {
        dest::create_dir_all(root).map_err(explain)?;
        sweep_partials(root)?;
    }
    dest::create_dir_all(opts.data_dir)?;
    let mut journal = load_journal(&opts.data_dir.join(JOURNAL))?;
    let mut report = ArchiveReport::new(false);
    let items = collect(&source)?;
    let planned = arrange(opts, &source, &items, &user_meta)?;
    let control = opts.control.cloned().unwrap_or_default();
    let pace = pace_ms();
    let started = Instant::now();
    let mut last_print = Instant::now() - Duration::from_secs(2);
    let mut plan_bytes: u64 = planned
        .iter()
        .filter(|file| {
            skip_reason(&file.item, &opts.rules).is_none() && opts.rules.selection.matches(file.day)
        })
        .map(|file| file.item.len)
        .sum();
    let mut copied_bytes = 0u64;
    for file in planned {
        if !control.wait() {
            report.stopped = true;
            events(ArchiveEvent::Stopped);
            break;
        }
        if pace > 0 {
            thread::sleep(Duration::from_millis(pace));
        }
        report.seen += 1;
        if let Some(reason) = skip_reason(&file.item, &opts.rules) {
            note_skip(
                &mut report,
                events,
                opts,
                &mut journal,
                &file.item.relative,
                reason,
            )?;
            continue;
        }
        if !opts.rules.selection.matches(file.day) {
            report.skipped_unselected += 1;
            events(ArchiveEvent::Skipped {
                source: file.item.relative.clone(),
                reason: "unselected".to_string(),
            });
            continue;
        }
        let full = source.canonical().join(rel_path(&file.item.relative));
        let sha = sha256_file(&full)?;
        let sha_hex = to_hex(&sha);
        if let Some(kept) = journal.by_source.get(&file.item.relative) {
            if kept.sha256 == sha_hex && dest_has(&sink, &kept.stored, &sha_hex)? {
                plan_bytes = plan_bytes.saturating_sub(file.item.len);
                remember_year(&mut report, file.day, file.item.len, false);
                continue;
            }
        }
        if opts.rules.dedupe == DedupeScope::Content {
            if let Some(kept) = journal.by_hash.get(&sha_hex) {
                plan_bytes = plan_bytes.saturating_sub(file.item.len);
                note_duplicate(&mut report, events, opts, &file, &sha_hex, kept)?;
                continue;
            }
        }
        let mut stored_rel = dest_relative(&opts.rules, file.day, &file.category, &file.item.name)?;
        stored_rel = choose_name(&sink, &opts.rules, &stored_rel, &sha_hex, &journal)?;
        if dest_has(&sink, &stored_rel, &sha_hex)? {
            let kept = Kept {
                stored: stored_rel,
                sha256: sha_hex,
                bytes: file.item.len,
            };
            if !journal.by_source.contains_key(&file.item.relative) {
                record(&mut journal, &mut report, opts, &file, &kept, "stored")?;
            }
            plan_bytes = plan_bytes.saturating_sub(file.item.len);
            remember_year(&mut report, file.day, file.item.len, false);
            continue;
        }
        ensure_space(opts, &sink, file.item.len)?;
        place_new(
            &source,
            &sink,
            opts,
            &full,
            &stored_rel,
            &sha,
            &mut |file_done| {
                note_progress(
                    events,
                    started,
                    &mut last_print,
                    copied_bytes + file_done,
                    plan_bytes,
                    false,
                );
            },
        )?;
        copied_bytes += file.item.len;
        note_progress(
            events,
            started,
            &mut last_print,
            copied_bytes,
            plan_bytes,
            true,
        );
        let kept = Kept {
            stored: stored_rel.clone(),
            sha256: sha_hex.clone(),
            bytes: file.item.len,
        };
        record(&mut journal, &mut report, opts, &file, &kept, "stored")?;
        report.copied += 1;
        report.stored_total += 1;
        report.unique_bytes += file.item.len;
        remember_year(&mut report, file.day, file.item.len, true);
        events(ArchiveEvent::Stored {
            source: file.item.relative.clone(),
            stored: stored_rel,
            sha256: sha_hex,
        });
    }
    publish_remote_manifests(opts, &sink)?;
    if copied_bytes > 0 {
        let elapsed = started.elapsed().as_secs_f64().max(0.001);
        let mib = (copied_bytes as f64 / elapsed) / (1024.0 * 1024.0);
        report.throughput_mib_s = Some(format!("{mib:.2}"));
        let total = opts.eta_for.unwrap_or(plan_bytes.max(copied_bytes));
        report.eta = Some(eta_text(elapsed, copied_bytes, total));
    }
    Ok(report)
}

fn note_progress(
    events: &mut dyn FnMut(ArchiveEvent),
    started: Instant,
    last_print: &mut Instant,
    done: u64,
    total: u64,
    force: bool,
) {
    if done == 0 || (!force && last_print.elapsed() < Duration::from_secs(1)) {
        return;
    }
    *last_print = Instant::now();
    let elapsed = started.elapsed().as_secs_f64().max(0.001);
    let mib = (done as f64 / elapsed) / (1024.0 * 1024.0);
    events(ArchiveEvent::Progress {
        mib_s: format!("{mib:.2}"),
        eta: eta_text(elapsed, done, total.max(done)),
    });
}

fn run_throughput(opts: &ArchiveOptions<'_>, bytes: u64) -> Result<ArchiveReport, IngestError> {
    if opts.dry_run {
        let mut report = ArchiveReport::new(true);
        report.unique_bytes = bytes;
        report.eta = opts.eta_for.map(|total| eta_text(1.0, bytes, total));
        return Ok(report);
    }
    let Sink::Dir(root) = open_sink(opts.dest)? else {
        return Err(IngestError::store(
            "archive",
            opts.dest,
            "the throughput stream writes to a directory or a mounted share",
        ));
    };
    dest::create_dir_all(&root)?;
    ensure_space(opts, &Sink::Dir(root.clone()), bytes)?;
    let staging = opts.data_dir.join("staging");
    dest::create_dir_all(&staging)?;
    let source = staging.join("STREAM.bin");
    write_sparse(&source, bytes)?;
    let started = Instant::now();
    let relative = "throughput/STREAM.bin";
    let source_root = SourceRoot::open(&staging)?;
    place_new(
        &source_root,
        &Sink::Dir(root.clone()),
        opts,
        &source,
        relative,
        &sha256_file(&source)?,
        &mut |_| {},
    )?;
    let elapsed = started.elapsed().as_secs_f64().max(0.001);
    let mut report = ArchiveReport::new(false);
    report.copied = 1;
    report.stored_total = 1;
    report.unique_bytes = bytes;
    let mib_s = (bytes as f64 / elapsed) / (1024.0 * 1024.0);
    report.throughput_mib_s = Some(format!("{mib_s:.2}"));
    if let Some(total) = opts.eta_for {
        report.eta = Some(eta_text(elapsed, bytes, total));
    }
    let _ = dest::remove_file(&source);
    Ok(report)
}

fn eta_text(elapsed: f64, copied: u64, total: u64) -> String {
    if copied == 0 {
        return "unknown".to_string();
    }
    let secs = elapsed * (total as f64 / copied as f64);
    let secs = secs.round() as u64;
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    format!("{hours}h {mins}m")
}

fn plan_only(
    opts: &ArchiveOptions<'_>,
    items: &[Item],
    user_meta: &UserMetaIndex,
) -> Result<ArchiveReport, IngestError> {
    let source = SourceRoot::open(opts.source)?;
    let planned = arrange(opts, &source, items, user_meta)?;
    let mut report = ArchiveReport::new(true);
    let mut seen_hash: HashMap<String, String> = HashMap::new();
    for file in planned {
        report.seen += 1;
        if let Some(reason) = skip_reason(&file.item, &opts.rules) {
            *report.skipped.entry(reason.to_string()).or_default() += 1;
            continue;
        }
        if !opts.rules.selection.matches(file.day) {
            report.skipped_unselected += 1;
            continue;
        }
        let full = source.canonical().join(rel_path(&file.item.relative));
        let sha_hex = sha256_hex(&full)?;
        if opts.rules.dedupe == DedupeScope::Content && seen_hash.contains_key(&sha_hex) {
            report.duplicates += 1;
            report.duplicate_bytes += file.item.len;
            remember_year(&mut report, file.day, file.item.len, false);
            continue;
        }
        seen_hash.insert(sha_hex, file.item.relative.clone());
        report.stored_total += 1;
        report.unique_bytes += file.item.len;
        remember_year(&mut report, file.day, file.item.len, true);
    }
    Ok(report)
}

fn arrange(
    opts: &ArchiveOptions<'_>,
    source: &SourceRoot,
    items: &[Item],
    user_meta: &UserMetaIndex,
) -> Result<Vec<Planned>, IngestError> {
    let mut groups: BTreeMap<(String, String), Vec<&Item>> = BTreeMap::new();
    for item in items {
        if skip_reason(item, &opts.rules).is_some() {
            continue;
        }
        groups
            .entry((item.parent.clone(), item.stem.clone()))
            .or_default()
            .push(item);
    }
    let mut out = Vec::new();
    for item in items {
        if skip_reason(item, &opts.rules).is_some() {
            out.push(Planned {
                day: None,
                category: category_of(&item.name).to_string(),
                item: item.clone_item(),
            });
        }
    }
    for ((_parent, _stem), group) in groups {
        let primary = primary_of(&group);
        let full = source.canonical().join(rel_path(&primary.relative));
        let embedded = opts.dates.day(&full, &primary.name);
        let day = effective_archive_day(source, primary, embedded, user_meta)?;
        let category = live_category(&group, primary);
        for item in group {
            let cat = if follows_primary(&item.name, &category) {
                category.clone()
            } else {
                category_of(&item.name).to_string()
            };
            out.push(Planned {
                item: item.clone_item(),
                day,
                category: cat,
            });
        }
    }
    out.sort_by(|left, right| left.item.relative.cmp(&right.item.relative));
    Ok(out)
}

/// Load `<data_dir>/meta` shards. A missing folder is an empty index.
fn load_user_meta(opts: &ArchiveOptions<'_>) -> Result<UserMetaIndex, IngestError> {
    let root = opts.user_meta_dir.unwrap_or(opts.data_dir);
    UserMetaStore::rebuild_from_shards(&data_meta_root(root))
}

/// Capture day after user overrides. A bulk rule or a later per-photo
/// record wins over the embedded (or filename) day from [`DateProbe`].
fn effective_archive_day(
    source: &SourceRoot,
    item: &Item,
    embedded: Option<CivilDay>,
    index: &UserMetaIndex,
) -> Result<Option<CivilDay>, IngestError> {
    if index.photo_count() == 0 && index.rule_count() == 0 {
        return Ok(embedded);
    }
    let full = source.canonical().join(rel_path(&item.relative));
    let sha256 = sha256_hex(&full)?;
    let source_folder = full
        .parent()
        .map(|parent| parent.display().to_string().replace('\\', "/"));
    let identity = PhotoIdentity {
        sha256,
        source_folder,
        relative_folder: if item.parent.is_empty() {
            None
        } else {
            Some(item.parent.clone())
        },
        filename: Some(item.name.clone()),
        ..PhotoIdentity::default()
    };
    let embedded_meta = EmbeddedMetadata {
        capture_date: embedded.map(CivilDay::format),
        ..EmbeddedMetadata::default()
    };
    let effective = resolve_effective_metadata(
        index,
        &ResolveRequest {
            identity: &identity,
            embedded: &embedded_meta,
            folder_hint: None,
            allow_folder_hint: false,
        },
    );
    Ok(effective
        .capture_date
        .as_deref()
        .and_then(civil_day_from_capture))
}

fn civil_day_from_capture(date: &str) -> Option<CivilDay> {
    let day = date.get(..10).unwrap_or(date);
    let (year, month, day) = crate::day_layout::parse_date_name(day)?;
    Some(CivilDay::new(year as i32, month, day))
}

impl Item {
    fn clone_item(&self) -> Item {
        Item {
            relative: self.relative.clone(),
            name: self.name.clone(),
            len: self.len,
            parent: self.parent.clone(),
            stem: self.stem.clone(),
            force_skip: self.force_skip,
        }
    }
}

fn follows_primary(name: &str, primary_category: &str) -> bool {
    let ext = extension(name);
    if SIDECAR_EXT.contains(&ext.as_str()) {
        return true;
    }
    ext == "mov" && primary_category == "Photo"
}

fn live_category(group: &[&Item], primary: &Item) -> String {
    let cat = category_of(&primary.name).to_string();
    let _ = group;
    cat
}

fn primary_of<'a>(group: &[&'a Item]) -> &'a Item {
    group
        .iter()
        .copied()
        .min_by(|left, right| {
            primary_rank(&left.name)
                .cmp(&primary_rank(&right.name))
                .then_with(|| left.name.cmp(&right.name))
        })
        .expect("group")
}

fn primary_rank(name: &str) -> (u8, u8) {
    let edit = u8::from(is_edit(name));
    (edit, kind_rank(name))
}

fn is_edit(name: &str) -> bool {
    let stem = media_stem(name);
    stem_is_marked(&stem, &["IMG_E", "img_E", "Img_E"])
}

fn kind_rank(name: &str) -> u8 {
    let ext = extension(name);
    if matches!(ext.as_str(), "heic" | "heif") {
        0
    } else if matches!(ext.as_str(), "jpg" | "jpeg") {
        1
    } else if RAW_EXT.contains(&ext.as_str()) {
        2
    } else if PHOTO_EXT.contains(&ext.as_str()) {
        3
    } else if VIDEO_EXT.contains(&ext.as_str()) {
        4
    } else if AUDIO_EXT.contains(&ext.as_str()) {
        5
    } else if SIDECAR_EXT.contains(&ext.as_str()) {
        7
    } else {
        6
    }
}

pub fn category_of(name: &str) -> &'static str {
    let ext = extension(name);
    if PHOTO_EXT.contains(&ext.as_str()) || RAW_EXT.contains(&ext.as_str()) {
        "Photo"
    } else if VIDEO_EXT.contains(&ext.as_str()) {
        "Video"
    } else if AUDIO_EXT.contains(&ext.as_str()) {
        "Audio"
    } else {
        "Other"
    }
}

fn skip_reason(item: &Item, rules: &ArchiveRules) -> Option<&'static str> {
    if let Some(reason) = item.force_skip {
        return Some(reason);
    }
    if rules.skip_dotfiles && item.name.starts_with("._") {
        return Some("appledouble");
    }
    if rules.skip_dotfiles && item.name.starts_with('.') {
        return Some("dotfile");
    }
    if rules.skip_partials && PARTIAL_EXT.contains(&extension(&item.name).as_str()) {
        return Some("partial");
    }
    if rules.zero_byte == ZeroByte::Skip && item.len == 0 {
        return Some("zero-byte");
    }
    if rules.media_only && !is_kept_type(&item.name) {
        return Some("not-media");
    }
    None
}

fn is_kept_type(name: &str) -> bool {
    let ext = extension(name);
    PHOTO_EXT.contains(&ext.as_str())
        || RAW_EXT.contains(&ext.as_str())
        || VIDEO_EXT.contains(&ext.as_str())
        || AUDIO_EXT.contains(&ext.as_str())
        || SIDECAR_EXT.contains(&ext.as_str())
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Stem used to keep a still, its movie, its sidecars, and an edit together.
pub fn group_stem(name: &str) -> String {
    normalize_pair(&media_stem(name))
}

fn media_stem(name: &str) -> String {
    let mut stem = name.to_string();
    if let Some(stripped) = strip_known_ext(&stem, SIDECAR_EXT) {
        stem = stripped;
    }
    if let Some(stripped) = strip_known_ext(&stem, PHOTO_EXT)
        .or_else(|| strip_known_ext(&stem, RAW_EXT))
        .or_else(|| strip_known_ext(&stem, VIDEO_EXT))
        .or_else(|| strip_known_ext(&stem, AUDIO_EXT))
    {
        stem = stripped;
    }
    stem
}

fn strip_known_ext(name: &str, exts: &[&str]) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    if exts.contains(&ext.to_ascii_lowercase().as_str()) {
        Some(stem.to_string())
    } else {
        None
    }
}

fn normalize_pair(stem: &str) -> String {
    if stem_is_marked(stem, &["IMG_E", "IMG_O", "img_e", "img_o"]) {
        let rest = &stem[5..];
        return format!("IMG_{rest}");
    }
    stem.to_string()
}

fn stem_is_marked(stem: &str, marks: &[&str]) -> bool {
    for mark in marks {
        if let Some(rest) = stem
            .get(..mark.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(mark))
            .and(stem.get(mark.len()..))
        {
            if !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// Folders that an operating system keeps at the root of a volume for its
/// own bookkeeping. They hold no user photos and are often unreadable.
const SYSTEM_DIRS: &[&str] = &[
    ".Trashes",
    ".Trash",
    ".Trash-1000",
    ".Spotlight-V100",
    ".fseventsd",
    ".DocumentRevisions-V100",
    ".TemporaryItems",
    ".PKInstallSandboxManager",
    ".PKInstallSandboxManager-SystemSoftware",
    ".vol",
    ".cleverfiles",
    "$RECYCLE.BIN",
    "$Recycle.Bin",
    "System Volume Information",
    "lost+found",
];

fn is_system_dir(name: &str) -> bool {
    SYSTEM_DIRS
        .iter()
        .any(|known| name.eq_ignore_ascii_case(known))
        || name
            .strip_prefix(".Trash-")
            .is_some_and(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
}

/// The last component of a `/`-joined relative path starts with a dot.
fn is_dot_name(relative: &str) -> bool {
    relative
        .rsplit('/')
        .next()
        .is_some_and(|name| name.starts_with('.'))
}

fn is_permission_denied(err: &IngestError) -> bool {
    matches!(err, IngestError::Io { source, .. } if source.kind() == std::io::ErrorKind::PermissionDenied)
}

fn skipped_dir_item(relative: &str, reason: &'static str) -> Item {
    let name = relative.rsplit('/').next().unwrap_or(relative).to_string();
    Item {
        relative: relative.to_string(),
        stem: name.clone(),
        name,
        len: 0,
        parent: relative
            .rsplit_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default(),
        force_skip: Some(reason),
    }
}

fn collect(source: &SourceRoot) -> Result<Vec<Item>, IngestError> {
    let mut out = Vec::new();
    walk_collect(source, source.canonical(), "", &mut out)?;
    out.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(out)
}

fn walk_collect(
    source: &SourceRoot,
    dir: &Path,
    prefix: &str,
    out: &mut Vec<Item>,
) -> Result<(), IngestError> {
    let read = match source.read_dir(dir) {
        Ok(read) => read,
        // A dot-directory the OS will not let us list (a volume's private
        // folder, for one) is recorded and left alone instead of stopping
        // the whole archive run.
        Err(err) if is_dot_name(prefix) && is_permission_denied(&err) => {
            out.push(skipped_dir_item(prefix, "unreadable-dir"));
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    for entry in read {
        let entry = entry.map_err(|err| IngestError::io(dir, err))?;
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            out.push(Item {
                relative: format!("{prefix}(non-utf8)"),
                name: "non-utf8".to_string(),
                len: 0,
                parent: prefix.to_string(),
                stem: "non-utf8".to_string(),
                force_skip: Some("non-utf8"),
            });
            continue;
        };
        if check_filename(name).is_err() {
            continue;
        }
        match source.metadata_nofollow(&path) {
            Ok(meta) if meta.is_dir() => {
                let relative = join_rel(prefix, name);
                // Volume and OS bookkeeping folders are never descended
                // into, whether or not they can be read.
                if is_system_dir(name) {
                    out.push(skipped_dir_item(&relative, "system-dir"));
                    continue;
                }
                walk_collect(source, &path, &relative, out)?;
            }
            Err(err)
                if (name.starts_with('.') || is_system_dir(name)) && is_permission_denied(&err) =>
            {
                let relative = join_rel(prefix, name);
                out.push(skipped_dir_item(&relative, "unreadable-dir"));
            }
            Ok(meta) if meta.is_file() => {
                let relative = join_rel(prefix, name);
                let parent = prefix.to_string();
                out.push(Item {
                    relative,
                    stem: group_stem(name),
                    name: name.to_string(),
                    len: meta.len(),
                    parent,
                    force_skip: None,
                });
            }
            Ok(_) => {}
            Err(IngestError::Symlink(link)) => {
                let relative = join_rel(prefix, name);
                out.push(Item {
                    relative,
                    stem: name.to_string(),
                    name: name.to_string(),
                    len: 0,
                    parent: prefix.to_string(),
                    force_skip: Some("symlink"),
                });
                let _ = link;
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn join_rel(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

fn dest_relative(
    rules: &ArchiveRules,
    day: Option<CivilDay>,
    category: &str,
    name: &str,
) -> Result<String, IngestError> {
    let folder = match day {
        Some(day) => {
            let category = if rules.layout.contains("{category}") {
                Some(category)
            } else {
                None
            };
            let path = render_layout_with(&rules.layout, day, None, None, category)
                .map_err(|err| IngestError::store("archive", &rules.layout, err.to_string()))?;
            slash_path(&path)
        }
        None if rules.layout.contains("{category}") => {
            format!("{}/{category}", rules.undated_folder)
        }
        None => rules.undated_folder.clone(),
    };
    let relative = format!("{folder}/{name}");
    check_relative(&relative)?;
    Ok(relative)
}

fn slash_path(path: &Path) -> String {
    path.components()
        .filter_map(|component| component.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

fn collision_key(name: &str) -> String {
    icu_normalizer::ComposingNormalizer::new_nfc()
        .normalize(name)
        .to_lowercase()
}

fn choose_name(
    sink: &Sink,
    rules: &ArchiveRules,
    relative: &str,
    sha_hex: &str,
    journal: &Journal,
) -> Result<String, IngestError> {
    let mut candidate = relative.to_string();
    for n in 0..10_000u32 {
        if n > 0 {
            candidate = suffix_relative(relative, n, rules.collision);
        }
        if journal
            .by_hash
            .get(sha_hex)
            .is_some_and(|kept| collision_key(file_of(kept)) == collision_key(file_of(&candidate)))
        {
            return Ok(candidate);
        }
        match name_state(sink, &candidate, sha_hex)? {
            NameState::Free | NameState::SameBytes => return Ok(candidate),
            NameState::OtherBytes => continue,
        }
    }
    Err(IngestError::store(
        "archive",
        relative,
        "no free name for a different file",
    ))
}

enum NameState {
    Free,
    SameBytes,
    OtherBytes,
}

fn name_state(sink: &Sink, relative: &str, sha_hex: &str) -> Result<NameState, IngestError> {
    if let Some(existing) = dest_hash(sink, relative)? {
        return Ok(if existing == sha_hex {
            NameState::SameBytes
        } else {
            NameState::OtherBytes
        });
    }
    let (folder, name) = split_rel(relative);
    let wanted = collision_key(name);
    for sibling in folder_names(sink, folder)? {
        if sibling == name || collision_key(&sibling) != wanted {
            continue;
        }
        let sibling_rel = join_folder(folder, &sibling);
        if let Some(existing) = dest_hash(sink, &sibling_rel)? {
            return Ok(if existing == sha_hex {
                NameState::SameBytes
            } else {
                NameState::OtherBytes
            });
        }
    }
    Ok(NameState::Free)
}

fn file_of(relative: &str) -> &str {
    relative.rsplit('/').next().unwrap_or(relative)
}

fn split_rel(relative: &str) -> (&str, &str) {
    match relative.rsplit_once('/') {
        Some((folder, name)) => (folder, name),
        None => ("", relative),
    }
}

fn join_folder(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

fn folder_names(sink: &Sink, folder: &str) -> Result<Vec<String>, IngestError> {
    match sink {
        Sink::Dir(root) => {
            let dir = if folder.is_empty() {
                root.clone()
            } else {
                push_rel(root, folder)
            };
            if !dir.is_dir() {
                return Ok(Vec::new());
            }
            let mut names = Vec::new();
            for entry in std::fs::read_dir(&dir).map_err(|err| IngestError::io(&dir, err))? {
                let entry = entry.map_err(|err| IngestError::io(&dir, err))?;
                if !entry
                    .file_type()
                    .map(|kind| kind.is_file())
                    .unwrap_or(false)
                {
                    continue;
                }
                if let Some(name) = entry.file_name().to_str() {
                    names.push(name.to_string());
                }
            }
            Ok(names)
        }
        Sink::S3(store) => {
            let prefix = if folder.is_empty() {
                String::new()
            } else {
                format!("{folder}/")
            };
            let mut names = Vec::new();
            for key in store.list()? {
                let Some(rest) = key.strip_prefix(&prefix) else {
                    continue;
                };
                if !rest.is_empty() && !rest.contains('/') {
                    names.push(rest.to_string());
                }
            }
            Ok(names)
        }
        Sink::Smb(_) => Ok(Vec::new()),
    }
}

fn suffix_relative(relative: &str, n: u32, style: CollisionStyle) -> String {
    let (folder, name) = match relative.rsplit_once('/') {
        Some((folder, name)) => (Some(folder), name),
        None => (None, relative),
    };
    let file = match style {
        CollisionStyle::Albumen => suffixed(name, n + 1),
        CollisionStyle::Chrono => chrono_suffix(name, n),
    };
    match folder {
        Some(folder) => format!("{folder}/{file}"),
        None => file,
    }
}

fn suffixed(filename: &str, suffix: u32) -> String {
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}__{suffix}.{ext}")
        }
        _ => format!("{filename}__{suffix}"),
    }
}

fn chrono_suffix(filename: &str, n: u32) -> String {
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}_{n}.{ext}")
        }
        _ => format!("{filename}_{n}"),
    }
}

fn place_new(
    source: &SourceRoot,
    sink: &Sink,
    opts: &ArchiveOptions<'_>,
    full: &Path,
    relative: &str,
    expected: &[u8; 32],
    on_chunk: &mut dyn FnMut(u64),
) -> Result<(), IngestError> {
    match sink {
        Sink::Dir(root) => copy_fs(source, full, &push_rel(root, relative), expected, on_chunk),
        Sink::S3(store) => {
            let staged = staged_source(opts, full, relative)?;
            let result = store.place(&staged, relative).map(|_| ());
            if staged != full {
                let _ = dest::remove_file(&staged);
            }
            if result.is_ok() {
                on_chunk(std::fs::metadata(full).map(|meta| meta.len()).unwrap_or(0));
            }
            result.map_err(explain)
        }
        Sink::Smb(store) => {
            let result = store.put_relative(full, relative).map(|_| ());
            if result.is_ok() {
                on_chunk(std::fs::metadata(full).map(|meta| meta.len()).unwrap_or(0));
            }
            result.map_err(explain)
        }
    }
}

fn staged_source(
    opts: &ArchiveOptions<'_>,
    full: &Path,
    relative: &str,
) -> Result<PathBuf, IngestError> {
    let base = relative.rsplit('/').next().unwrap_or(relative);
    let source_name = full
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if source_name == base {
        return Ok(full.to_path_buf());
    }
    let staging = opts.data_dir.join("staging");
    dest::create_dir_all(&staging)?;
    let dest = staging.join(base);
    if dest.exists() {
        let _ = dest::remove_file(&dest);
    }
    let root = SourceRoot::open(full.parent().unwrap_or(full))?;
    copy_fs(&root, full, &dest, &sha256_file(full)?, &mut |_| {})?;
    Ok(dest)
}

fn copy_fs(
    source: &SourceRoot,
    full: &Path,
    dest: &Path,
    expected: &[u8; 32],
    on_chunk: &mut dyn FnMut(u64),
) -> Result<(), IngestError> {
    let parent = dest.parent().unwrap_or(dest);
    dest::create_dir_all(parent).map_err(explain)?;
    let name = dest
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| IngestError::store("archive", dest.display().to_string(), "name"))?;
    let partial = parent.join(fresh_partial(name)?);
    let mtime = mtime_of(full)?;
    let mut input = source.open_read(full)?;
    let copy_result = (|| {
        let mut output = dest::open_new(&partial)?;
        let written = {
            let mut tick = ChunkTick {
                inner: &mut output,
                written: 0,
                on_chunk,
            };
            copy_hashed(&mut input, &mut tick, full, &partial)?
        };
        if written != *expected {
            return Err(IngestError::checksum_mismatch(
                name,
                to_hex(expected),
                to_hex(&written),
                partial.display().to_string(),
                false,
            ));
        }
        let expected_mtime = representable_mtime(mtime);
        dest::set_mtime_on(&output, &partial, expected_mtime)?;
        dest::sync_file(&output).map_err(|err| IngestError::io(&partial, err))?;
        drop(output);
        let actual = sha256_file(&partial)?;
        if actual != *expected {
            return Err(IngestError::checksum_mismatch(
                name,
                to_hex(expected),
                to_hex(&actual),
                partial.display().to_string(),
                false,
            ));
        }
        dest::publish_noreplace(&partial, dest)?;
        let stored = sha256_file(dest)?;
        if stored != *expected {
            let removed = dest::remove_file(dest).is_ok();
            return Err(IngestError::checksum_mismatch(
                name,
                to_hex(expected),
                to_hex(&stored),
                dest.display().to_string(),
                removed,
            ));
        }
        Ok(())
    })();
    if copy_result.is_err() && partial.exists() {
        let _ = dest::remove_file(&partial);
    }
    copy_result.map_err(explain)
}

fn ensure_space(opts: &ArchiveOptions<'_>, sink: &Sink, bytes: u64) -> Result<(), IngestError> {
    let Sink::Dir(root) = sink else {
        return Ok(());
    };
    let free = opts.space.available(root)?;
    if free < opts.reserve_bytes.saturating_add(bytes) {
        return Err(IngestError::store(
            "archive",
            root.display().to_string(),
            "not enough space",
        ));
    }
    Ok(())
}

struct Journal {
    by_source: HashMap<String, Kept>,
    by_hash: HashMap<String, String>,
    manifest_paths: BTreeSet<String>,
    skips: BTreeSet<(String, String)>,
}

fn load_journal(path: &Path) -> Result<Journal, IngestError> {
    let mut journal = Journal {
        by_source: HashMap::new(),
        by_hash: HashMap::new(),
        manifest_paths: BTreeSet::new(),
        skips: BTreeSet::new(),
    };
    load_skips(&path.with_file_name(LOG), &mut journal.skips)?;
    if !path.exists() {
        return Ok(journal);
    }
    let text = std::fs::read_to_string(path).map_err(|err| IngestError::io(path, err))?;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line).map_err(|err| {
            IngestError::store("archive", path.display().to_string(), err.to_string())
        })?;
        let Some(source) = value.get("source").and_then(Value::as_str) else {
            continue;
        };
        let Some(stored) = value.get("stored").and_then(Value::as_str) else {
            continue;
        };
        let Some(sha256) = value.get("sha256").and_then(Value::as_str) else {
            continue;
        };
        let bytes = value.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        let action = value.get("action").and_then(Value::as_str).unwrap_or("");
        journal.by_source.insert(
            source.to_string(),
            Kept {
                stored: stored.to_string(),
                sha256: sha256.to_string(),
                bytes,
            },
        );
        if action == "stored" {
            journal
                .by_hash
                .entry(sha256.to_string())
                .or_insert_with(|| stored.to_string());
            journal.manifest_paths.insert(stored.to_string());
        }
    }
    Ok(journal)
}

fn load_skips(path: &Path, skips: &mut BTreeSet<(String, String)>) -> Result<(), IngestError> {
    if !path.is_file() {
        return Ok(());
    }
    let text = std::fs::read_to_string(path).map_err(|err| IngestError::io(path, err))?;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("action").and_then(Value::as_str) != Some("skipped") {
            continue;
        }
        let Some(source) = value.get("source").and_then(Value::as_str) else {
            continue;
        };
        let Some(reason) = value.get("reason").and_then(Value::as_str) else {
            continue;
        };
        skips.insert((source.to_string(), reason.to_string()));
    }
    Ok(())
}

fn note_skip(
    report: &mut ArchiveReport,
    events: &mut dyn FnMut(ArchiveEvent),
    opts: &ArchiveOptions<'_>,
    journal: &mut Journal,
    source: &str,
    reason: &str,
) -> Result<(), IngestError> {
    *report.skipped.entry(reason.to_string()).or_default() += 1;
    if !journal
        .skips
        .insert((source.to_string(), reason.to_string()))
    {
        events(ArchiveEvent::Skipped {
            source: source.to_string(),
            reason: reason.to_string(),
        });
        return Ok(());
    }
    let line = json!({
        "source": source,
        "action": "skipped",
        "reason": reason,
    });
    append_line_file(&opts.data_dir.join(LOG), &line.to_string())?;
    if let Some(root) = filesystem_root(opts.dest) {
        append_line_file(&root.join(LOG), &line.to_string())?;
    }
    events(ArchiveEvent::Skipped {
        source: source.to_string(),
        reason: reason.to_string(),
    });
    Ok(())
}

fn note_duplicate(
    report: &mut ArchiveReport,
    events: &mut dyn FnMut(ArchiveEvent),
    opts: &ArchiveOptions<'_>,
    file: &Planned,
    sha_hex: &str,
    stored: &str,
) -> Result<(), IngestError> {
    report.duplicates += 1;
    report.duplicate_bytes += file.item.len;
    remember_year(report, file.day, file.item.len, false);
    let line = json!({
        "source": file.item.relative,
        "name": file.item.name,
        "sha256": sha_hex,
        "bytes": file.item.len,
        "stored": stored,
        "action": "duplicate",
    });
    append_line_file(&opts.data_dir.join(DUPLICATES), &line.to_string())?;
    append_line_file(&opts.data_dir.join(SOURCES), &line.to_string())?;
    append_line_file(&opts.data_dir.join(JOURNAL), &line.to_string())?;
    if let Some(root) = filesystem_root(opts.dest) {
        append_line_file(&root.join(DUPLICATES), &line.to_string())?;
        append_line_file(&root.join(SOURCES), &line.to_string())?;
    }
    events(ArchiveEvent::Duplicate {
        source: file.item.relative.clone(),
        stored: stored.to_string(),
        sha256: sha_hex.to_string(),
    });
    Ok(())
}

fn record(
    journal: &mut Journal,
    _report: &mut ArchiveReport,
    opts: &ArchiveOptions<'_>,
    file: &Planned,
    kept: &Kept,
    action: &str,
) -> Result<(), IngestError> {
    journal
        .by_source
        .insert(file.item.relative.clone(), kept.clone());
    journal
        .by_hash
        .entry(kept.sha256.clone())
        .or_insert_with(|| kept.stored.clone());
    let line = json!({
        "source": file.item.relative,
        "name": file.item.name,
        "sha256": kept.sha256,
        "bytes": kept.bytes,
        "stored": kept.stored,
        "action": action,
    });
    append_line_file(&opts.data_dir.join(JOURNAL), &line.to_string())?;
    append_line_file(&opts.data_dir.join(SOURCES), &line.to_string())?;
    if journal.manifest_paths.insert(kept.stored.clone()) {
        let manifest = format!("{}  {}", kept.sha256, kept.stored);
        append_line_file(&opts.data_dir.join(MANIFEST), &manifest)?;
        if let Some(root) = filesystem_root(opts.dest) {
            append_line_file(&root.join(MANIFEST), &manifest)?;
            append_line_file(&root.join(SOURCES), &line.to_string())?;
        }
    }
    Ok(())
}

fn append_line_file(path: &Path, line: &str) -> Result<(), IngestError> {
    dest::append_line(path, line).map_err(explain)
}

fn remember_year(report: &mut ArchiveReport, day: Option<CivilDay>, bytes: u64, unique: bool) {
    let key = day
        .map(|day| format!("{:04}", day.year))
        .unwrap_or_else(|| "undated".to_string());
    let entry = report.by_year.entry(key).or_insert((0, 0));
    entry.0 += 1;
    if unique {
        entry.1 += bytes;
    }
}

fn filesystem_root(dest: &str) -> Option<PathBuf> {
    if dest.starts_with("s3://") || dest.starts_with("smb://") {
        None
    } else {
        Some(PathBuf::from(dest))
    }
}

fn open_sink(dest: &str) -> Result<Sink, IngestError> {
    if let Some(rest) = dest.strip_prefix("s3://") {
        return Ok(Sink::S3(open_s3(rest)?));
    }
    if let Some(rest) = dest.strip_prefix("smb://") {
        return Ok(Sink::Smb(open_smb(rest)?));
    }
    if dest.contains("://") {
        return Err(IngestError::store(
            "archive",
            dest,
            "share not reachable: destination is a directory, s3://bucket/prefix, or smb://host/share",
        ));
    }
    Ok(Sink::Dir(PathBuf::from(dest)))
}

fn open_s3(rest: &str) -> Result<crate::s3::S3Store, IngestError> {
    if rest.contains('@') {
        return Err(IngestError::store(
            "archive",
            "s3",
            "share not reachable: put the access key and secret in ALBUMEN_S3_ACCESS_KEY and ALBUMEN_S3_SECRET_KEY",
        ));
    }
    let (bucket, prefix) = split_bucket(rest)?;
    let mut config = crate::s3::S3Config::from_env().map_err(|err| {
        IngestError::store("archive", "s3", format!("share not reachable: {err}"))
    })?;
    config.bucket = bucket;
    config.prefix = prefix;
    crate::s3::S3Store::connect(config).map_err(explain)
}

fn open_smb(rest: &str) -> Result<crate::rclone::RcloneStore, IngestError> {
    if rest.contains('@') {
        return Err(IngestError::store(
            "archive",
            "smb",
            "share not reachable: put the password in ALBUMEN_SMB_PASS",
        ));
    }
    let (host, port, share, prefix) = split_smb(rest)?;
    let user = std::env::var("ALBUMEN_SMB_USER").map_err(|_| {
        IngestError::store(
            "archive",
            "smb",
            "share not reachable: ALBUMEN_SMB_USER is not set",
        )
    })?;
    let password = std::env::var("ALBUMEN_SMB_PASS").map_err(|_| {
        IngestError::store(
            "archive",
            "smb",
            "share not reachable: ALBUMEN_SMB_PASS is not set",
        )
    })?;
    let domain = std::env::var("ALBUMEN_SMB_DOMAIN").unwrap_or_default();
    let bin = std::env::var("ALBUMEN_RCLONE").unwrap_or_else(|_| "rclone".to_string());
    crate::rclone::RcloneStore::smb(&bin, &host, port, &user, &password, &share, &domain)
        .map(|store| store.with_prefix(&prefix))
        .map_err(explain)
}

fn split_bucket(rest: &str) -> Result<(String, String), IngestError> {
    let rest = rest.trim_matches('/');
    if rest.is_empty() {
        return Err(IngestError::store(
            "archive",
            "s3",
            "share not reachable: expected s3://bucket or s3://bucket/prefix",
        ));
    }
    match rest.split_once('/') {
        Some((bucket, prefix)) => Ok((bucket.to_string(), prefix.to_string())),
        None => Ok((rest.to_string(), String::new())),
    }
}

fn split_smb(rest: &str) -> Result<(String, u16, String, String), IngestError> {
    let rest = rest.trim_matches('/');
    let (host_port, path) = rest.split_once('/').ok_or_else(|| {
        IngestError::store(
            "archive",
            "smb",
            "share not reachable: expected smb://host/share",
        )
    })?;
    let (host, port) = if let Some((host, port)) = host_port.rsplit_once(':') {
        let port = port.parse::<u16>().map_err(|_| {
            IngestError::store(
                "archive",
                "smb",
                "share not reachable: SMB port is not a number",
            )
        })?;
        (host.to_string(), port)
    } else {
        let port = std::env::var("ALBUMEN_SMB_PORT")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(445);
        (host_port.to_string(), port)
    };
    let (share, prefix) = match path.split_once('/') {
        Some((share, prefix)) => (share.to_string(), prefix.to_string()),
        None => (path.to_string(), String::new()),
    };
    if host.is_empty() || share.is_empty() {
        return Err(IngestError::store(
            "archive",
            "smb",
            "share not reachable: expected smb://host/share",
        ));
    }
    Ok((host, port, share, prefix))
}

fn dest_has(sink: &Sink, relative: &str, sha_hex: &str) -> Result<bool, IngestError> {
    match sink {
        Sink::Smb(store) => store.exists_relative(relative),
        _ => Ok(dest_hash(sink, relative)?.as_deref() == Some(sha_hex)),
    }
}

fn dest_hash(sink: &Sink, relative: &str) -> Result<Option<String>, IngestError> {
    match sink {
        Sink::Dir(root) => {
            let path = push_rel(root, relative);
            if !path.is_file() {
                return Ok(None);
            }
            Ok(Some(sha256_hex(&path)?))
        }
        Sink::S3(store) => Ok(store.read_hash(relative)?.map(|(hash, _)| hash)),
        Sink::Smb(store) => {
            if store.exists_relative(relative)? {
                Ok(Some(String::new()))
            } else {
                Ok(None)
            }
        }
    }
}

fn push_rel(root: &Path, relative: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

fn rel_path(relative: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for part in relative.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

fn sweep_partials(root: &Path) -> Result<(), IngestError> {
    if !root.exists() {
        return Ok(());
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read = std::fs::read_dir(&dir).map_err(|err| IngestError::io(&dir, err))?;
        for entry in read {
            let entry = entry.map_err(|err| IngestError::io(&dir, err))?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                stack.push(path);
            } else if name.contains(".albumen-partial-") {
                dest::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

fn publish_remote_manifests(opts: &ArchiveOptions<'_>, sink: &Sink) -> Result<(), IngestError> {
    let Sink::S3(store) = sink else {
        return Ok(());
    };
    for name in [MANIFEST, SOURCES, DUPLICATES, LOG] {
        let path = opts.data_dir.join(name);
        if path.is_file() {
            let _ = store.place(&path, name);
        }
    }
    Ok(())
}

fn write_sparse(path: &Path, len: u64) -> Result<(), IngestError> {
    if let Some(parent) = path.parent() {
        dest::create_dir_all(parent)?;
    }
    let file = dest::open_new(path)?;
    dest::set_len(&file, path, len)?;
    dest::sync_file(&file).map_err(|err| IngestError::io(path, err))?;
    Ok(())
}

fn explain(err: IngestError) -> IngestError {
    match &err {
        IngestError::Io { source, .. }
            if matches!(
                source.kind(),
                std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::NotADirectory
            ) =>
        {
            IngestError::store(
                "archive",
                "destination",
                format!("share not reachable: {err}"),
            )
        }
        _ => err,
    }
}

fn refuse_dest_text(source: &SourceRoot, dest: &str) -> Result<(), IngestError> {
    if dest.starts_with("s3://") || dest.starts_with("smb://") {
        return Ok(());
    }
    source.refuse_destination(Path::new(dest))
}

fn nearest_existing(path: &Path) -> PathBuf {
    let mut cursor = path.to_path_buf();
    loop {
        if cursor.exists() {
            return cursor;
        }
        if !cursor.pop() {
            return path.to_path_buf();
        }
    }
}

/// A QuickTime video stores UTC. `zone` is seconds east of UTC. `None` leaves
/// that video undated. A still's civil date is not shifted.
pub(crate) fn day_from_clocks(
    clocks: &crate::import_dest::CaptureClocks,
    zone: Option<i32>,
) -> Option<CivilDay> {
    match resolve_capture_day(clocks, CivilDay::today_utc(), zone) {
        CaptureResolution::Day { day, .. } => Some(day),
        CaptureResolution::Undated { .. } => None,
    }
}

fn exif_day(path: &Path, zone: Option<i32>) -> Option<CivilDay> {
    if !crate::exiftool::exiftool_present() {
        return None;
    }
    let clocks = ExifToolClocks.clocks(path).ok()?;
    day_from_clocks(&clocks, zone.or_else(local_zone_offset))
}

fn local_zone_offset() -> Option<i32> {
    albumen_win::local_offset_seconds()
}

/// `YYYY-MM-DD` or `YYYYMMDD` at the start of the file name, before the extension.
fn filename_day(name: &str) -> Option<CivilDay> {
    let stem = name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(name);
    let bytes = stem.as_bytes();
    if bytes.len() >= 10 && bytes[4] == b'-' && bytes[7] == b'-' {
        return parse_ymd(&stem[0..4], &stem[5..7], &stem[8..10]);
    }
    if bytes.len() >= 8 && bytes[..8].iter().all(u8::is_ascii_digit) {
        return parse_ymd(&stem[0..4], &stem[4..6], &stem[6..8]);
    }
    None
}

fn parse_ymd(year: &str, month: &str, day: &str) -> Option<CivilDay> {
    let year: i32 = year.parse().ok()?;
    let month: u32 = month.parse().ok()?;
    let day: u32 = day.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year < 1970 {
        return None;
    }
    Some(CivilDay::new(year, month, day))
}

fn birth_day(path: &Path) -> Option<CivilDay> {
    let created = std::fs::metadata(path).ok()?.created().ok()?;
    let day = system_day(created)?;
    if day.year == 1970 {
        None
    } else {
        Some(day)
    }
}

fn mtime_day(path: &Path) -> Option<CivilDay> {
    system_day(mtime_of(path).ok()?)
}

fn system_day(time: SystemTime) -> Option<CivilDay> {
    let secs = time.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Some(CivilDay::new(year, month, day))
}

fn civil_from_days(mut z: i64) -> (i32, u32, u32) {
    z += 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year as i32, month as u32, day as u32)
}

struct ChunkTick<'a, W> {
    inner: &'a mut W,
    written: u64,
    on_chunk: &'a mut dyn FnMut(u64),
}

impl<W: Write> Write for ChunkTick<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        (self.on_chunk)(self.written);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn fresh_partial(filename: &str) -> Result<String, IngestError> {
    let mut buf = [0u8; 4];
    getrandom::getrandom(&mut buf)
        .map_err(|err| IngestError::store("archive", filename, err.to_string()))?;
    let hex: String = buf.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(".{filename}.albumen-partial-{hex}"))
}

fn pace_ms() -> u64 {
    std::env::var("ALBUMEN_ARCHIVE_PACE_MS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_group_an_edit_with_its_original_and_a_sidecar() {
        assert_eq!(group_stem("IMG_E1234.HEIC"), "IMG_1234");
        assert_eq!(group_stem("IMG_O1234.JPG"), "IMG_1234");
        assert_eq!(group_stem("IMG_0001.HEIC"), "IMG_0001");
        assert_eq!(group_stem("IMG_0001.xmp"), "IMG_0001");
        assert_eq!(group_stem("IMG_0001.HEIC.xmp"), "IMG_0001");
        assert_eq!(group_stem("IMG_0001.MOV"), "IMG_0001");
    }

    #[test]
    fn an_original_outranks_an_edit_and_heic_outranks_jpeg() {
        assert!(primary_rank("IMG_O1234.JPG") < primary_rank("IMG_E1234.HEIC"));
        assert!(primary_rank("IMG_0001.HEIC") < primary_rank("IMG_0001.JPG"));
        assert!(primary_rank("IMG_0001.JPG") < primary_rank("IMG_0001.CR2"));
        assert!(primary_rank("IMG_0001.CR2") < primary_rank("IMG_0001.MOV"));
    }

    #[test]
    fn filename_dates_and_sizes_parse() {
        assert_eq!(
            filename_day("2021-08-09-view.jpg"),
            Some(CivilDay::new(2021, 8, 9))
        );
        assert_eq!(
            filename_day("20200809_view.jpg"),
            Some(CivilDay::new(2020, 8, 9))
        );
        assert_eq!(filename_day("trip-2021-08-09-view.jpg"), None);
        let utc = crate::import_dest::CaptureClocks {
            date_time_original: None,
            create_date: Some(crate::import_dest::ClockStamp::at_utc(2020, 1, 1, 3, 0, 0)),
            video: true,
        };
        assert_eq!(day_from_clocks(&utc, None), None);
        assert_eq!(
            day_from_clocks(&utc, Some(-8 * 3600)),
            Some(CivilDay::new(2019, 12, 31))
        );
        assert_eq!(parse_size("2K").unwrap(), 2048);
        assert_eq!(parse_size("1M").unwrap(), 1024 * 1024);
        assert!(parse_size("14.6T").unwrap() > parse_size("14T").unwrap());
    }

    #[test]
    fn a_resume_report_keeps_undated_and_drops_empty_years() {
        let mut report = ArchiveReport::new(false);
        report.by_year.insert("2020".into(), (4, 0));
        report.by_year.insert("undated".into(), (2, 0));
        report.by_year.insert("2021".into(), (1, 40));
        let text = format_report(&report);
        assert!(!text.contains("year 2020:"));
        assert!(text.contains("year _undated: 2 files, 0 bytes"));
        assert!(text.contains("year 2021: 1 files, 40 bytes"));
    }

    #[test]
    fn categories_follow_the_extension_list() {
        assert_eq!(category_of("a.HEIC"), "Photo");
        assert_eq!(category_of("a.CR2"), "Photo");
        assert_eq!(category_of("a.MOV"), "Video");
        assert_eq!(category_of("a.m4a"), "Audio");
        assert_eq!(category_of("a.txt"), "Other");
    }
}
