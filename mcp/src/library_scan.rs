// SPDX-License-Identifier: Apache-2.0

//! A read-only library walk that can stop and continue, and a photo catalog
//! kept in the data folder.
//!
//! The checkpoint, the catalog, and the saved library path live in the data
//! folder. The library itself is only read. Each library path has its own
//! checkpoint and catalog, so opening another folder does not reuse the
//! previous list.
//!
//! A finished walk writes the catalog: path, name, capture day, and mtime.
//! That file is a cache. The originals stay the source of truth, and a later
//! walk can rebuild the catalog. Loading the catalog reads the data folder
//! only. It does not open the library.
//!
//! While a walk is still going, a snapshot of the photos found so far is
//! written to that same catalog about every 500 photos or 3 seconds
//! (`ALBUMEN_CATALOG_FLUSH_PHOTOS`, `ALBUMEN_CATALOG_FLUSH_SECS`). The write
//! is a temp file in the data folder renamed into place, so a reader never
//! sees a half-written line. The header says `"complete": false` until the
//! walk finishes. A catalog counts as finished when `complete` is true or
//! absent (older catalogs were written only at the end). An unfinished
//! catalog does not skip the next scan; the checkpoint resumes it.
//!
//! A checkpointed directory whose mtime still matches is reused from that
//! record. One metadata call reads the directory mtime. That is the check
//! that the directory changed. The directory is not listed again, and its
//! files are not stat'ed. The walk descends through the recorded subdirs.
//! A different mtime means the directory changed, so it is listed again.
//! New directories are appended as they finish, before cached files are
//! streamed again. Rescan is that walk. It replaces the catalog when it
//! finishes.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::BufRead;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use albumen_ingest::dest;
use serde_json::{json, Value};

use crate::diag;
use crate::import;
use crate::scan_lock;

pub use crate::scan_lock::{LockError, ScanLock};

/// Printed when a second scanner finds the data-folder lock already held.
pub const BUSY_LOG: &str = "albumen-mcp: another scan is already walking this library";
/// Printed when stdin closes, which is how a scan notices its parent left.
pub const STDIN_CLOSED: &str = "albumen-mcp: stdin closed";

#[derive(Clone, Debug, PartialEq)]
pub struct ScanPhoto {
    pub relative: String,
    pub name: String,
    pub mtime: i64,
    pub day: String,
    /// Full capture time. Empty when only the day, or nothing, is known.
    pub captured: String,
    /// `Some` once the full time was looked up. `Some(false)` marks a photo
    /// whose time is unknown, so apps show the day and never a fake 00:00.
    pub time_known: Option<bool>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
struct FileNote {
    name: String,
    mtime: i64,
    day: String,
    captured: String,
    time_known: Option<bool>,
    latitude: Option<f64>,
    longitude: Option<f64>,
}

#[derive(Clone, Debug)]
struct DirNote {
    mtime: i64,
    /// Subsecond part of the directory time. Older checkpoints lack it.
    mtime_ns: Option<u32>,
    /// Listed so soon after a change that another change could share its time.
    unsettled: bool,
    /// `1` once this directory was listed with the current media extensions.
    epoch: i64,
    files: Vec<FileNote>,
    subdirs: Vec<String>,
}

pub struct ScanSummary {
    pub listed_dirs: Vec<String>,
    pub opened_files: Vec<String>,
    pub completed_dirs: Vec<String>,
    pub photos: Vec<ScanPhoto>,
    pub seen: u64,
    pub finished: bool,
    /// Directories actually listed. A reused checkpoint record is not one.
    pub read_dirs: u64,
}

pub fn remember_library(library: &Path) -> Result<(), String> {
    if library.as_os_str().is_empty() {
        return Err("library path is empty".to_string());
    }
    let data = import::data_folder(library)?;
    let text = format!(
        "{}\n",
        crate::browser::simplified_path(&library.display().to_string())
    );
    write_text(&data.join("library-path.txt"), &text)
}

pub fn watch_parent_process() {
    scan_lock::watch_parent_process();
}

/// The library path used as the catalog key. This does not open the library.
pub fn library_identity(library: &Path) -> String {
    let absolute = std::path::absolute(library).unwrap_or_else(|_| library.to_path_buf());
    let mut clean = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(Component::Normal(_)) = clean.components().next_back() {
                    clean.pop();
                }
            }
            other => clean.push(other.as_os_str()),
        }
    }
    let text = clean.to_string_lossy();
    let trimmed = text.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        text.into_owned()
    } else {
        trimmed.to_string()
    }
}

/// Directory name for this library's catalog and checkpoint.
pub fn library_key(library: &Path) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(library_identity(library).as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `scan/<library key>/dirs.jsonl` under the data folder.
pub fn checkpoint_file(data: &Path, library: &Path) -> PathBuf {
    data.join("scan")
        .join(library_key(library))
        .join("dirs.jsonl")
}

fn catalog_root() -> PathBuf {
    crate::paths::default_data_dir().0
}

/// `catalog/<library key>/photos.jsonl` in the data folder (`ALBUMEN_HOME`,
/// otherwise the platform data directory).
pub fn catalog_file(library: &Path) -> PathBuf {
    catalog_root()
        .join("catalog")
        .join(library_key(library))
        .join("photos.jsonl")
}

fn refuse_catalog_inside(library: &Path, home: &Path) -> Result<(), String> {
    let lib = library_identity(library);
    let data = library_identity(home);
    let prefix = format!("{lib}/");
    // Windows paths separate folders with a backslash.
    let windows_prefix = format!("{lib}\\");
    if data == lib || data.starts_with(&prefix) || data.starts_with(&windows_prefix) {
        return Err(
            "Albumen keeps the library catalog in its data folder, outside the photo folder"
                .to_string(),
        );
    }
    Ok(())
}

/// The saved photo list for `library`, or `None` when this folder has no
/// finished catalog yet. Reads the data folder only.
pub fn load_catalog(library: &Path) -> Result<Option<Vec<ScanPhoto>>, String> {
    let path = catalog_file(library);
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    parse_catalog(&text, &library_identity(library))
}

/// The saved photo list for `library` along with whether the walk finished,
/// or `None` when this folder has no saved catalog yet. Reads the data folder
/// only.
pub fn load_saved_catalog(library: &Path) -> Result<Option<(Vec<ScanPhoto>, bool)>, String> {
    let path = catalog_file(library);
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    parse_saved_catalog(&text, &library_identity(library), true)
}

/// Print the saved catalog as scan events. An absent catalog prints
/// `{"event":"absent"}` and does not open the library.
pub fn stream_catalog(library: &Path) -> Result<(), String> {
    match load_saved_catalog(library)? {
        None => {
            emit_line(&json!({"event": "absent"}));
            Ok(())
        }
        Some((photos, false)) if photos.is_empty() => {
            emit_line(&json!({"event": "absent"}));
            Ok(())
        }
        Some((photos, complete)) => {
            for photo in &photos {
                emit_line(&photo_event(photo));
            }
            emit_line(&json!({
                "event": "done",
                "count": photos.len(),
                "cached": true,
                "complete": complete,
            }));
            Ok(())
        }
    }
}

fn parse_catalog(text: &str, library_id: &str) -> Result<Option<Vec<ScanPhoto>>, String> {
    Ok(parse_saved_catalog(text, library_id, false)?.map(|(photos, _)| photos))
}

fn parse_saved_catalog(
    text: &str,
    library_id: &str,
    allow_incomplete: bool,
) -> Result<Option<(Vec<ScanPhoto>, bool)>, String> {
    let mut lines = text.lines();
    let Some(header_line) = lines.next() else {
        return Ok(None);
    };
    if header_line.is_empty() {
        return Ok(None);
    }
    let header: Value = serde_json::from_str(header_line).map_err(|err| err.to_string())?;
    if header["v"].as_u64() != Some(1) || header["library"].as_str() != Some(library_id) {
        return Ok(None);
    }
    let complete = header.get("complete") != Some(&Value::Bool(false));
    // An in-progress snapshot is for the iPhone. The next launch resumes
    // the walk instead of treating that snapshot as the finished catalog.
    if !complete && !allow_incomplete {
        return Ok(None);
    }
    let mut photos = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line).map_err(|err| err.to_string())?;
        let Some(path) = value["path"].as_str() else {
            continue;
        };
        photos.push(ScanPhoto {
            relative: path.to_string(),
            name: value["name"].as_str().unwrap_or(path).to_string(),
            mtime: value["mtime"].as_i64().unwrap_or(0),
            day: value["day"].as_str().unwrap_or("").to_string(),
            captured: value["captured"].as_str().unwrap_or("").to_string(),
            time_known: value.get("time_known").and_then(Value::as_bool),
            latitude: value.get("latitude").and_then(Value::as_f64),
            longitude: value.get("longitude").and_then(Value::as_f64),
        });
    }
    Ok(Some((photos, complete)))
}

pub fn remembered_library(library: &Path) -> Result<Option<String>, String> {
    let file = import::data_folder(library)?.join("library-path.txt");
    if !file.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&file).map_err(|err| err.to_string())?;
    let path = text.trim();
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(path.to_string()))
    }
}

/// Walk `library`. `stop_after` commits that many directories, then returns
/// so a later call can continue from the checkpoint.
pub fn scan(library: &Path, stop_after: Option<usize>) -> Result<ScanSummary, String> {
    match scan_inner(library, stop_after, false, false)? {
        Outcome::Summary(summary) => Ok(summary),
        Outcome::Busy => Err("another scan is already walking this library".to_string()),
        Outcome::ParentLeft => Err("stdin closed".to_string()),
    }
}

enum Outcome {
    Summary(ScanSummary),
    Busy,
    ParentLeft,
}

fn scan_inner(
    library: &Path,
    stop_after: Option<usize>,
    echo: bool,
    watch_parent: bool,
) -> Result<Outcome, String> {
    if watch_parent && scan_lock::parent_left() {
        return Ok(Outcome::ParentLeft);
    }
    let data = import::data_folder(library)?;
    let _held = match ScanLock::try_acquire(&data) {
        Ok(lock) => lock,
        Err(LockError::Busy) => return Ok(Outcome::Busy),
        Err(LockError::Io(err)) => return Err(err),
    };
    // The parent may have left while the scan was taking its lock.
    if watch_parent && scan_lock::parent_left() {
        return Ok(Outcome::ParentLeft);
    }
    // Older catalogs kept only the day. Fill the full time before the walk
    // loads the checkpoint, so reused directories keep the filled rows.
    if let Err(err) = backfill_capture_times(library, &data, None) {
        diag::log(
            library,
            "warn",
            "scan",
            &format!("capture time backfill: {err}"),
        );
    }
    scan_locked(library, stop_after, echo, watch_parent, &data, None).map(|(outcome, _)| outcome)
}

fn pending_file(library: &Path) -> PathBuf {
    catalog_file(library).with_file_name("rescan-pending")
}

fn finished_catalog(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut line = String::new();
    if std::io::BufReader::new(file).read_line(&mut line).is_err() {
        return false;
    }
    serde_json::from_str::<Value>(&line)
        .ok()
        .is_some_and(|header| {
            header.get("v") == Some(&json!(1))
                && header.get("complete") != Some(&Value::Bool(false))
        })
}

/// One automatic pass. The scan lock covers both the walk and media
/// enrichment. Ok(false) means another scanner holds the lock, so this cycle
/// does nothing. An unchanged, finished catalog stays as it is.
pub(crate) fn rescan_and_enrich(
    library: &Path,
    catalog: &Path,
    shutdown: &AtomicBool,
    force_enrich: bool,
) -> Result<bool, String> {
    let data = import::data_folder(library)?;
    refuse_catalog_inside(library, &data)?;
    refuse_catalog_inside(library, &catalog_root())?;
    if let Some(parent) = catalog.parent() {
        refuse_catalog_inside(library, parent)?;
    }
    let _held = match ScanLock::try_acquire(&data) {
        Ok(lock) => lock,
        Err(LockError::Busy) => return Ok(false),
        Err(LockError::Io(err)) => return Err(err),
    };
    if shutdown.load(Ordering::Relaxed) {
        return Ok(true);
    }
    if !library.is_dir() {
        return Err("the library folder is not available".to_string());
    }
    if let Err(err) = backfill_capture_times(library, &data, Some(shutdown)) {
        diag::log(
            library,
            "warn",
            "scan",
            &format!("capture time backfill: {err}"),
        );
    }
    let pending = pending_file(library);
    let (_, published) = scan_locked(library, None, false, false, &data, Some(shutdown))?;
    if shutdown.load(Ordering::Relaxed) {
        return Ok(true);
    }
    if published || force_enrich || pending.exists() {
        crate::media_kind::enrich(library, catalog, shutdown)?;
    }
    if !shutdown.load(Ordering::Relaxed) && pending.exists() {
        dest::remove_file(&pending).map_err(|err| err.to_string())?;
    }
    Ok(true)
}

fn scan_locked(
    library: &Path,
    stop_after: Option<usize>,
    echo: bool,
    watch_parent: bool,
    data: &Path,
    shutdown: Option<&AtomicBool>,
) -> Result<(Outcome, bool), String> {
    if watch_parent {
        remember_library(library)?;
    }
    let checkpoint = checkpoint_file(data, library);
    let dirs = load_checkpoint(&checkpoint)?;
    let started = Instant::now();
    let mut ctx = Ctx {
        library: library.to_path_buf(),
        checkpoint,
        echo,
        dirs,
        listed_dirs: Vec::new(),
        opened_files: Vec::new(),
        completed_dirs: Vec::new(),
        photos: Vec::new(),
        seen: 0,
        stop_after,
        stop: false,
        watch_parent,
        parent_left: false,
        resumed: 0,
        logged_resume: false,
        deferred: Vec::new(),
        read_dirs: 0,
        started,
        last_note: Instant::now(),
        noted: false,
        inflight: Vec::new(),
        flushed_at: 0,
        last_flush: Instant::now(),
        enriched: crate::media_kind::saved_facts(&catalog_file(library))
            .into_iter()
            .collect(),
        upgrade_seen: 0,
        shutdown,
        keep_catalog: shutdown.is_some() && finished_catalog(&catalog_file(library)),
        catalog_changed: false,
    };
    if !ctx.dirs.is_empty() && !ctx.keep_catalog {
        ctx.write_catalog_snapshot(false)?;
        ctx.flushed_at = photos_from_dirs(&ctx.dirs).len() as u64;
    }
    diag::begin(library, "scan");
    ctx.walk(library, "")?;
    ctx.note_resumed();
    if ctx.parent_left {
        if !ctx.keep_catalog && ctx.has_interrupted_progress() {
            ctx.write_catalog_snapshot(false)?;
        }
        return Ok((Outcome::ParentLeft, false));
    }
    ctx.replay_cached();
    if ctx.parent_left {
        if !ctx.keep_catalog && ctx.has_interrupted_progress() {
            ctx.write_catalog_snapshot(false)?;
        }
        return Ok((Outcome::ParentLeft, false));
    }
    let finished = !ctx.stop;
    let mut published = false;
    if finished {
        let unchanged = ctx.keep_catalog && !ctx.catalog_changed && !pending_file(library).exists();
        if !unchanged {
            if shutdown.is_some() {
                ctx.mark_pending()?;
            }
            ctx.compact()?;
            ctx.write_catalog_snapshot(true)?;
            published = true;
        }
    } else {
        ctx.write_catalog_snapshot(false)?;
    }
    diag::finish(
        library,
        "scan",
        ctx.seen,
        ctx.opened_files.len() as u64,
        started.elapsed().as_secs_f64(),
    );
    Ok((
        Outcome::Summary(ScanSummary {
            listed_dirs: ctx.listed_dirs,
            opened_files: ctx.opened_files,
            completed_dirs: ctx.completed_dirs,
            seen: ctx.seen,
            photos: ctx.photos,
            finished,
            read_dirs: ctx.read_dirs,
        }),
        published,
    ))
}

thread_local! {
    /// Directories still settling. The walk leaves their saved record as it
    /// is, so a file that is still being copied is not cataloged yet.
    static DEFERRED: std::cell::RefCell<std::collections::BTreeSet<String>> =
        const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
    /// Directories listed between progressive catalog publishes. 0 publishes
    /// only at the end of the walk.
    static PROGRESSIVE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LISTED_SINCE_PUBLISH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Earlier contents of folders whose listing is still open. A progressive
    /// publish keeps those entries until the folder has been listed fully.
    static OPEN_PREVIOUS: std::cell::RefCell<HashMap<String, Vec<FileNote>>> =
        std::cell::RefCell::new(HashMap::new());
}

/// One automatic pass that leaves `defer` directories as they were saved.
pub(crate) fn rescan_deferring(
    library: &Path,
    catalog: &Path,
    shutdown: &AtomicBool,
    defer: &std::collections::BTreeSet<String>,
    progressive: usize,
    force_enrich: bool,
) -> Result<bool, String> {
    DEFERRED.with(|slot| *slot.borrow_mut() = defer.clone());
    PROGRESSIVE.with(|slot| slot.set(progressive));
    LISTED_SINCE_PUBLISH.with(|slot| slot.set(0));
    OPEN_PREVIOUS.with(|slot| slot.borrow_mut().clear());
    let result = rescan_and_enrich(library, catalog, shutdown, force_enrich);
    OPEN_PREVIOUS.with(|slot| slot.borrow_mut().clear());
    DEFERRED.with(|slot| slot.borrow_mut().clear());
    PROGRESSIVE.with(|slot| slot.set(0));
    result
}

struct Ctx<'a> {
    shutdown: Option<&'a AtomicBool>,
    /// An automatic rescan serves the finished catalog until it ends.
    keep_catalog: bool,
    catalog_changed: bool,
    library: PathBuf,
    checkpoint: PathBuf,
    echo: bool,
    dirs: BTreeMap<String, DirNote>,
    listed_dirs: Vec<String>,
    opened_files: Vec<String>,
    completed_dirs: Vec<String>,
    photos: Vec<ScanPhoto>,
    seen: u64,
    stop_after: Option<usize>,
    stop: bool,
    watch_parent: bool,
    parent_left: bool,
    resumed: u64,
    logged_resume: bool,
    deferred: Vec<String>,
    read_dirs: u64,
    started: Instant,
    last_note: Instant,
    noted: bool,
    /// Directories whose listing is still open, outermost first. Their files
    /// are not in `dirs` yet. A snapshot includes them.
    inflight: Vec<(String, Vec<FileNote>)>,
    flushed_at: u64,
    last_flush: Instant,
    /// Width and frame rate already stored on catalog lines.
    enriched: HashMap<String, crate::media_kind::Facts>,
    upgrade_seen: u64,
}

impl Ctx<'_> {
    fn walk(&mut self, path: &Path, relative: &str) -> Result<(), String> {
        if self.stop || self.parent_stopped() {
            return Ok(());
        }
        let directory_meta = fs::metadata(path).map_err(|err| err.to_string())?;
        let current = mtime_secs(&directory_meta);
        let current_ns = mtime_nanos(&directory_meta);
        if DEFERRED.with(|slot| slot.borrow().contains(relative)) {
            if let Some(prev) = self.dirs.get(relative).cloned() {
                self.emit_cached(relative, &prev);
                for name in &prev.subdirs {
                    let child = path.join(name);
                    let child_rel = join_rel(relative, name);
                    self.walk(&child, &child_rel)?;
                }
            }
            return Ok(());
        }
        let gentle = self
            .dirs
            .get(relative)
            .is_some_and(|prev| prev.epoch < crate::media_kind::EPOCH);
        let previous = self.dirs.get(relative).cloned();
        if let Some(prev) = previous.as_ref() {
            let same_time =
                prev.mtime == current && prev.mtime_ns.is_none_or(|ns| ns == current_ns);
            let verify = self.shutdown.is_some() && prev.unsettled;
            if same_time && !verify && prev.epoch >= crate::media_kind::EPOCH {
                self.emit_cached(relative, prev);
                for name in &prev.subdirs {
                    let child = path.join(name);
                    let child_rel = join_rel(relative, name);
                    self.walk(&child, &child_rel)?;
                }
                return Ok(());
            }
        }
        let verifying = self.shutdown.is_some()
            && previous.as_ref().is_some_and(|prev| {
                prev.unsettled
                    && prev.mtime == current
                    && prev.mtime_ns.is_none_or(|ns| ns == current_ns)
                    && prev.epoch >= crate::media_kind::EPOCH
            });
        if PROGRESSIVE.with(|slot| slot.get()) > 0 {
            if let Some(prev) = previous.as_ref() {
                OPEN_PREVIOUS.with(|slot| {
                    slot.borrow_mut()
                        .insert(relative.to_string(), prev.files.clone());
                });
            }
        }
        self.dirs.remove(relative);
        let reusable: HashMap<String, FileNote> = if verifying {
            previous
                .as_ref()
                .map(|prev| {
                    prev.files
                        .iter()
                        .map(|file| (file.name.clone(), file.clone()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        // Write the resume line before listing a changed directory. A long
        // listing must not hold the line until the walk returns.
        self.note_resumed();
        self.listed_dirs.push(relative.to_string());
        self.read_dirs += 1;
        self.inflight.push((relative.to_string(), Vec::new()));
        let mut names = Vec::new();
        for entry in fs::read_dir(path).map_err(|err| err.to_string())? {
            let entry = entry.map_err(|err| err.to_string())?;
            names.push(entry.file_name());
        }
        names.sort();
        let mut subdirs = Vec::new();
        for name in names {
            if self.stop || self.parent_stopped() {
                return Ok(());
            }
            let text = name.to_string_lossy();
            if text.starts_with('.') {
                continue;
            }
            let child = path.join(&name);
            let meta = match fs::symlink_metadata(&child) {
                Ok(meta) => meta,
                Err(_) => continue,
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if is_package_dir(&text) {
                    continue;
                }
                let child_rel = join_rel(relative, &text);
                subdirs.push(text.to_string());
                self.walk(&child, &child_rel)?;
                if self.stop {
                    return Ok(());
                }
                continue;
            }
            if !meta.is_file() || !crate::media_kind::indexed(&text) {
                continue;
            }
            let child_rel = join_rel(relative, &text);
            let file_time = mtime_secs(&meta);
            let note = match reusable.get(text.as_ref()) {
                Some(saved) if saved.mtime == file_time => saved.clone(),
                _ => {
                    self.opened_files.push(child_rel.clone());
                    let stamp = import::capture_stamp(&child);
                    let point = crate::geo::locate(&child);
                    FileNote {
                        name: text.to_string(),
                        mtime: file_time,
                        day: stamp.day,
                        captured: stamp.captured.clone().unwrap_or_default(),
                        time_known: Some(stamp.captured.is_some()),
                        latitude: point.map(|item| item.0),
                        longitude: point.map(|item| item.1),
                    }
                }
            };
            let photo = photo_from(relative, &note);
            self.keep(photo);
            if let Some((_, files)) = self.inflight.last_mut() {
                files.push(note);
            }
            self.seen += 1;
            if gentle {
                self.upgrade_seen += 1;
                if self.upgrade_seen.is_multiple_of(48) {
                    std::thread::sleep(std::time::Duration::from_millis(upgrade_pause_ms()));
                }
            }
            self.note_progress(&child_rel);
            self.maybe_flush_catalog()?;
        }
        if self.stop {
            return Ok(());
        }
        let files = self
            .inflight
            .pop()
            .filter(|(dir, _)| dir == relative)
            .map(|(_, files)| files)
            .unwrap_or_default();
        let note = DirNote {
            mtime: current,
            mtime_ns: Some(current_ns),
            epoch: crate::media_kind::EPOCH,
            unsettled: recently_changed(current),
            files,
            subdirs,
        };
        let changed = previous
            .as_ref()
            .is_none_or(|prev| prev.files != note.files || prev.subdirs != note.subdirs);
        if changed {
            self.catalog_changed = true;
            if self.shutdown.is_some() {
                self.mark_pending()?;
            }
        }
        self.append_dir(relative, &note)?;
        OPEN_PREVIOUS.with(|slot| {
            slot.borrow_mut().remove(relative);
        });
        self.dirs.insert(relative.to_string(), note);
        self.completed_dirs.push(relative.to_string());
        let progressive = PROGRESSIVE.with(|slot| slot.get());
        if progressive > 0 && self.keep_catalog {
            let listed = LISTED_SINCE_PUBLISH.with(|slot| {
                slot.set(slot.get() + 1);
                slot.get()
            });
            if listed >= progressive {
                LISTED_SINCE_PUBLISH.with(|slot| slot.set(0));
                self.write_progressive_snapshot()?;
            }
        }
        self.maybe_flush_catalog()?;
        if self.stop_after == Some(self.completed_dirs.len()) {
            self.stop = true;
        }
        Ok(())
    }

    /// Saved before the checkpoint moves ahead of the published catalog, so
    /// an interrupted automatic pass publishes on the next attempt.
    fn mark_pending(&self) -> Result<(), String> {
        let pending = pending_file(&self.library);
        if pending.exists() {
            return Ok(());
        }
        write_text(&pending, "")
    }

    /// A streamed scan stopped before recording anything needs no catalog.
    /// Automatic rescans and scans with progress keep their existing behavior.
    fn has_interrupted_progress(&self) -> bool {
        !self.watch_parent
            || self.seen > 0
            || !self.dirs.is_empty()
            || !self.completed_dirs.is_empty()
            || catalog_file(&self.library).exists()
    }

    fn parent_stopped(&mut self) -> bool {
        if self.parent_left {
            return false;
        }
        if self
            .shutdown
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            self.stop = true;
            self.parent_left = true;
            return true;
        }
        if !self.watch_parent {
            return false;
        }
        if scan_lock::parent_left() {
            self.stop = true;
            self.parent_left = true;
            true
        } else {
            false
        }
    }

    fn note_resumed(&mut self) {
        if self.logged_resume || self.resumed == 0 {
            return;
        }
        self.logged_resume = true;
        diag::log(
            &self.library,
            "info",
            "scan",
            &format!("resumed {} finished directories", self.resumed),
        );
    }

    /// Remember a matching directory. Its files are streamed after the walk,
    /// so a new directory is appended before that replay.
    fn emit_cached(&mut self, relative: &str, _note: &DirNote) {
        self.resumed += 1;
        self.deferred.push(relative.to_string());
    }

    fn replay_cached(&mut self) {
        let deferred = std::mem::take(&mut self.deferred);
        for relative in deferred {
            if self.parent_stopped() {
                return;
            }
            let Some(note) = self.dirs.get(&relative).cloned() else {
                continue;
            };
            for file in &note.files {
                self.keep(photo_from(&relative, file));
                self.seen += 1;
            }
        }
    }

    fn note_progress(&mut self, dir: &str) {
        if self.noted && self.last_note.elapsed().as_secs_f64() < 1.0 {
            return;
        }
        self.noted = true;
        self.last_note = Instant::now();
        let rate = rate_of(self.seen, self.started.elapsed().as_secs_f64());
        diag::progress(
            &self.library,
            "scan",
            self.seen,
            self.opened_files.len() as u64,
            rate,
        );
        diag::log(
            &self.library,
            "info",
            "scan",
            &format!("{dir} {seen} files", seen = self.seen),
        );
        if self.echo {
            emit_line(&json!({
                "event": "progress",
                "dir": dir,
                "seen": self.seen,
                "per_second": rate,
            }));
        }
    }

    fn keep(&mut self, photo: ScanPhoto) {
        if self.echo {
            emit_line(&photo_event(&photo));
        } else {
            self.photos.push(photo);
        }
    }

    fn append_dir(&self, relative: &str, note: &DirNote) -> Result<(), String> {
        if let Some(parent) = self.checkpoint.parent() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let line =
            serde_json::to_string(&dir_json(relative, note)).map_err(|err| err.to_string())?;
        dest::append_line(&self.checkpoint, &line).map_err(|err| err.to_string())
    }

    fn maybe_flush_catalog(&mut self) -> Result<(), String> {
        if self.keep_catalog {
            return Ok(());
        }
        if self.seen == 0 || self.seen == self.flushed_at {
            return Ok(());
        }
        let photos_due = self.seen.saturating_sub(self.flushed_at) >= flush_every();
        let time_due = self.last_flush.elapsed() >= flush_interval();
        if !photos_due && !time_due {
            return Ok(());
        }
        self.write_catalog_snapshot(false)?;
        self.flushed_at = self.seen;
        self.last_flush = Instant::now();
        Ok(())
    }

    /// `complete` is true only when the walk finished. A snapshot uses the
    /// same atomic replace as the finished catalog, under the data folder.
    /// Publish what the walk has found so far without dropping photos from
    /// parent folders that are still being listed.
    fn write_progressive_snapshot(&self) -> Result<(), String> {
        let mut inflight = self.inflight.clone();
        OPEN_PREVIOUS.with(|slot| {
            let previous = slot.borrow();
            for (dir, files) in &mut inflight {
                if let Some(prev) = previous.get(dir) {
                    let seen: std::collections::HashSet<String> =
                        files.iter().map(|file| file.name.clone()).collect();
                    files.extend(
                        prev.iter()
                            .filter(|file| !seen.contains(&file.name))
                            .cloned(),
                    );
                }
            }
        });
        self.write_catalog_with(true, &inflight)
    }

    fn write_catalog_snapshot(&self, complete: bool) -> Result<(), String> {
        self.write_catalog_with(complete, &self.inflight)
    }

    fn write_catalog_with(
        &self,
        complete: bool,
        inflight: &[(String, Vec<FileNote>)],
    ) -> Result<(), String> {
        let home = catalog_root();
        refuse_catalog_inside(&self.library, &home)?;
        let mut photos = photos_from_dirs(&self.dirs);
        for (dir, files) in inflight {
            for file in files {
                photos.push(photo_from(dir, file));
            }
        }
        let path = catalog_file(&self.library);
        let mut header = json!({
            "v": 1,
            "library": library_identity(&self.library),
            "count": photos.len(),
            "complete": complete,
            "scanning": !complete,
            "seen": photos.len(),
        });
        if complete {
            header["media"] = json!(crate::media_kind::EPOCH);
        }
        // Confirm every row being published before marking the catalog filled.
        let all_capture_times = self
            .dirs
            .values()
            .flat_map(|note| note.files.iter())
            .chain(inflight.iter().flat_map(|(_, files)| files.iter()))
            .all(|file| file.time_known.is_some() || !file.captured.is_empty());
        if all_capture_times {
            header["capture_time"] = json!(CAPTURE_TIME_VERSION);
        }
        let mut text = String::new();
        text.push_str(&serde_json::to_string(&header).map_err(|err| err.to_string())?);
        text.push('\n');
        append_catalog_lines(&mut text, &self.dirs, inflight, &self.enriched)?;
        let _ = photos;
        write_text(&path, &text)
    }

    fn compact(&self) -> Result<(), String> {
        if let Some(parent) = self.checkpoint.parent() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let mut lines = String::new();
        for (relative, note) in &self.dirs {
            lines.push_str(
                &serde_json::to_string(&dir_json(relative, note)).map_err(|err| err.to_string())?,
            );
            lines.push('\n');
        }
        write_text(&self.checkpoint, &lines)
    }
}

fn append_catalog_lines(
    text: &mut String,
    dirs: &BTreeMap<String, DirNote>,
    inflight: &[(String, Vec<FileNote>)],
    enriched: &HashMap<String, crate::media_kind::Facts>,
) -> Result<(), String> {
    for (relative, note) in dirs {
        push_dir_files(text, relative, &note.files, enriched)?;
    }
    for (relative, files) in inflight {
        push_dir_files(text, relative, files, enriched)?;
    }
    Ok(())
}

fn push_dir_files(
    text: &mut String,
    relative: &str,
    files: &[FileNote],
    enriched: &HashMap<String, crate::media_kind::Facts>,
) -> Result<(), String> {
    let names: Vec<&str> = files.iter().map(|file| file.name.as_str()).collect();
    for file in files {
        let photo = photo_from(relative, file);
        let mut line = photo_record(&photo);
        let facts = enriched
            .get(&photo.relative)
            .cloned()
            .unwrap_or(crate::media_kind::Facts {
                width: None,
                height: None,
                fps: None,
                animated: None,
                spatial: None,
            });
        crate::media_kind::attach(&mut line, &file.name, &names, &facts);
        text.push_str(&serde_json::to_string(&line).map_err(|err| err.to_string())?);
        text.push('\n');
    }
    Ok(())
}

fn photos_from_dirs(dirs: &BTreeMap<String, DirNote>) -> Vec<ScanPhoto> {
    let mut photos = Vec::new();
    for (relative, note) in dirs {
        for file in &note.files {
            photos.push(photo_from(relative, file));
        }
    }
    photos
}

fn photo_from(relative: &str, file: &FileNote) -> ScanPhoto {
    let path = join_rel(relative, &file.name);
    ScanPhoto {
        relative: path,
        name: file.name.clone(),
        mtime: file.mtime,
        day: file.day.clone(),
        captured: file.captured.clone(),
        time_known: file.time_known,
        latitude: file.latitude,
        longitude: file.longitude,
    }
}

fn attach_capture(value: &mut Value, captured: &str, time_known: Option<bool>) {
    if let Some(known) = time_known {
        value["time_known"] = json!(known);
        if known && !captured.is_empty() {
            value["captured"] = json!(captured);
        }
    } else if !captured.is_empty() {
        // A row that saved only the capture time keeps it.
        value["captured"] = json!(captured);
        value["time_known"] = json!(true);
    }
}

fn photo_event(photo: &ScanPhoto) -> Value {
    let mut value = json!({
        "event": "photo",
        "path": photo.relative,
        "name": photo.name,
        "day": photo.day,
        "mtime": photo.mtime,
    });
    attach_capture(&mut value, &photo.captured, photo.time_known);
    attach_point(&mut value, photo.latitude, photo.longitude);
    value
}

fn photo_record(photo: &ScanPhoto) -> Value {
    let mut value = json!({
        "path": photo.relative,
        "name": photo.name,
        "day": photo.day,
        "mtime": photo.mtime,
    });
    attach_capture(&mut value, &photo.captured, photo.time_known);
    attach_point(&mut value, photo.latitude, photo.longitude);
    value
}

fn file_record(file: &FileNote) -> Value {
    let mut value = json!({
        "name": file.name,
        "mtime": file.mtime,
        "day": file.day,
    });
    attach_capture(&mut value, &file.captured, file.time_known);
    attach_point(&mut value, file.latitude, file.longitude);
    value
}

fn attach_point(value: &mut Value, latitude: Option<f64>, longitude: Option<f64>) {
    if let (Some(latitude), Some(longitude)) = (latitude, longitude) {
        value["latitude"] = json!(latitude);
        value["longitude"] = json!(longitude);
    }
}

fn dir_json(relative: &str, note: &DirNote) -> Value {
    let mut value = json!({
        "dir": relative,
        "mtime": note.mtime,
        "epoch": note.epoch,
        "subdirs": note.subdirs,
        "files": note.files.iter().map(file_record).collect::<Vec<_>>(),
    });
    if let Some(ns) = note.mtime_ns {
        value["mtime_ns"] = json!(ns);
    }
    if note.unsettled {
        value["unsettled"] = json!(true);
    }
    value
}

fn load_checkpoint(path: &Path) -> Result<BTreeMap<String, DirNote>, String> {
    let mut dirs = BTreeMap::new();
    if !path.is_file() {
        return Ok(dirs);
    }
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line).map_err(|err| err.to_string())?;
        let Some(dir) = value["dir"].as_str() else {
            continue;
        };
        dirs.insert(dir.to_string(), note_from(&value));
    }
    Ok(dirs)
}

fn note_from(value: &Value) -> DirNote {
    let files = value["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| {
            Some(FileNote {
                name: file["name"].as_str()?.to_string(),
                mtime: file["mtime"].as_i64().unwrap_or(0),
                day: file["day"].as_str().unwrap_or("").to_string(),
                captured: file["captured"].as_str().unwrap_or("").to_string(),
                time_known: file.get("time_known").and_then(Value::as_bool),
                latitude: file.get("latitude").and_then(Value::as_f64),
                longitude: file.get("longitude").and_then(Value::as_f64),
            })
        })
        .collect();
    let subdirs = value["subdirs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str().map(str::to_string))
        .collect();
    DirNote {
        mtime: value["mtime"].as_i64().unwrap_or(0),
        mtime_ns: value["mtime_ns"]
            .as_u64()
            .and_then(|ns| u32::try_from(ns).ok()),
        unsettled: value["unsettled"].as_bool().unwrap_or(false),
        epoch: value["epoch"].as_i64().unwrap_or(0),
        files,
        subdirs,
    }
}

fn join_rel(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

pub(crate) fn is_package_dir(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("");
    matches!(ext, "photoslibrary" | "app" | "bundle" | "framework")
}

fn mtime_nanos(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.mtime_nsec() as u32
    }
    #[cfg(not(unix))]
    {
        meta.modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
            .map(|duration| duration.subsec_nanos())
            .unwrap_or(0)
    }
}

/// Some filesystems store times with one- or two-second precision.
fn recently_changed(mtime: i64) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    now.abs_diff(mtime) <= 2
}

fn mtime_secs(meta: &fs::Metadata) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.mtime()
    }
    #[cfg(not(unix))]
    {
        meta.modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0)
    }
}

fn rate_of(seen: u64, elapsed: f64) -> f64 {
    if elapsed <= 0.0 {
        0.0
    } else {
        (seen as f64 / elapsed * 10.0).round() / 10.0
    }
}

fn emit_line(value: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

fn upgrade_pause_ms() -> u64 {
    std::env::var("ALBUMEN_MEDIA_PAUSE_MS")
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(20)
}

fn flush_every() -> u64 {
    std::env::var("ALBUMEN_CATALOG_FLUSH_PHOTOS")
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .filter(|count| *count >= 1)
        .unwrap_or(500)
}

fn flush_interval() -> Duration {
    let secs = std::env::var("ALBUMEN_CATALOG_FLUSH_SECS")
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|secs| *secs >= 0.0)
        .unwrap_or(3.0);
    Duration::from_secs_f64(secs)
}

fn write_text(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let partial = path.with_extension(format!("partial-{}", std::process::id()));
    {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        file.write_all(text.as_bytes())
            .map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
    }
    dest::rename(&partial, path).map_err(|err| err.to_string())?;
    if let Some(parent) = path.parent() {
        let _ = dest::sync_dir(parent);
    }
    Ok(())
}

pub fn stream_stdout(library: &Path) -> Result<(), String> {
    scan_lock::watch_parent_process();
    match scan_inner(library, None, true, true)? {
        Outcome::Busy => {
            eprintln!("{BUSY_LOG}");
            Ok(())
        }
        Outcome::ParentLeft => {
            eprintln!("{STDIN_CLOSED}");
            Ok(())
        }
        Outcome::Summary(summary) => {
            emit_line(&json!({"event": "done", "count": summary.seen}));
            Ok(())
        }
    }
}

/// Catalog header value written once a full pass confirms every row was filled.
/// It records the result of that pass; every backfill still checks the rows.
const CAPTURE_TIME_VERSION: u64 = 1;

/// A row needs filling exactly when it has neither capture field.
fn needs_capture_time(row: &Value) -> bool {
    row.get("captured").is_none() && row.get("time_known").is_none()
}

fn copy_capture(to: &mut Value, from: &Value) {
    if let Some(day) = from
        .get("day")
        .and_then(Value::as_str)
        .filter(|day| !day.is_empty())
    {
        to["day"] = json!(day);
    }
    for key in ["captured", "time_known"] {
        if let Some(value) = from.get(key) {
            to[key] = value.clone();
        }
    }
}

/// Fields needed to reuse a capture time already saved in the other file.
fn saved_capture(row: &Value) -> Value {
    let mut saved = json!({});
    copy_capture(&mut saved, row);
    if let Some(mtime) = row.get("mtime") {
        saved["mtime"] = mtime.clone();
    }
    saved
}

/// Stream through a saved file and report whether any photo row needs filling.
fn saved_file_needs_capture_time(path: &Path, checkpoint: bool) -> Result<(bool, bool), String> {
    if !path.is_file() {
        return Ok((false, true));
    }
    let file = fs::File::open(path).map_err(|err| err.to_string())?;
    let mut needs = false;
    let mut flagged = true;
    for (index, line) in std::io::BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|err| err.to_string())?;
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if checkpoint {
            if value["files"].as_array().into_iter().flatten().any(|file| {
                file.get("name").and_then(Value::as_str).is_some() && needs_capture_time(file)
            }) {
                needs = true;
            }
        } else if index == 0 {
            flagged =
                value.get("capture_time").and_then(Value::as_u64) == Some(CAPTURE_TIME_VERSION);
        } else if value.get("path").and_then(Value::as_str).is_some() && needs_capture_time(&value)
        {
            needs = true;
        }
        if needs {
            break;
        }
    }
    Ok((needs, flagged))
}

/// Fill the full capture time into a catalog and checkpoint written when only
/// the day was kept.
///
/// Completion is decided per row. A row needs filling exactly when it has
/// neither \`captured\` nor \`time_known\`, whatever the catalog header says.
/// Rows already filled are kept, and an interrupted fill saves the rows it
/// finished, so the next run continues with the rest. A finished catalog is
/// checked without being rewritten. The time comes from data already saved,
/// then from the photo and the sidecar beside it, read-only, and then from
/// provenance in Albumen's data folder. Each file is replaced by renaming a
/// synced temp file in the data folder. Returns the number of rows filled.
pub fn backfill_capture_times(
    library: &Path,
    data: &Path,
    shutdown: Option<&AtomicBool>,
) -> Result<usize, String> {
    backfill_capture_times_limited(library, data, shutdown, None)
}

/// Fill at most \`limit\` photo rows with newly read capture times, then save
/// the rows finished so far, as an interrupted fill does.
#[doc(hidden)]
pub fn backfill_capture_times_limited(
    library: &Path,
    data: &Path,
    shutdown: Option<&AtomicBool>,
    limit: Option<usize>,
) -> Result<usize, String> {
    let checkpoint = checkpoint_file(data, library);
    let catalog = catalog_file(library);
    if !repair_capture_times(library, data, shutdown)? {
        return Ok(0);
    }
    let (checkpoint_needs, _) = saved_file_needs_capture_time(&checkpoint, true)?;
    let (catalog_needs, catalog_flagged) = saved_file_needs_capture_time(&catalog, false)?;
    if !checkpoint_needs && !catalog_needs && catalog_flagged {
        return Ok(0);
    }
    refuse_catalog_inside(library, data)?;
    refuse_catalog_inside(library, &catalog_root())?;

    let checkpoint_text = if checkpoint.is_file() {
        Some(fs::read_to_string(&checkpoint).map_err(|err| err.to_string())?)
    } else {
        None
    };
    let catalog_text = if catalog.is_file() {
        Some(fs::read_to_string(&catalog).map_err(|err| err.to_string())?)
    } else {
        None
    };

    // Reuse capture times already saved in either file before reading a photo.
    let mut known: HashMap<String, Value> = HashMap::new();
    if let Some(text) = catalog_text.as_deref() {
        for line in text.lines().skip(1) {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                if let Some(path) = value.get("path").and_then(Value::as_str) {
                    if !needs_capture_time(&value) {
                        known.insert(path.to_string(), saved_capture(&value));
                    }
                }
            }
        }
    }
    if let Some(text) = checkpoint_text.as_deref() {
        for line in text.lines() {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                let dir = value["dir"].as_str().unwrap_or("");
                for file in value["files"].as_array().into_iter().flatten() {
                    if let Some(name) = file.get("name").and_then(Value::as_str) {
                        if !needs_capture_time(file) {
                            known.insert(join_rel(dir, name), saved_capture(file));
                        }
                    }
                }
            }
        }
    }

    let mut filled = 0usize;
    let mut looked_up = 0usize;
    let mut stopped = false;
    let mut provenance = CaptureLookup::default();
    let mut fill = |row: &mut Value, relative: &str, known: &mut HashMap<String, Value>| -> bool {
        if let Some(saved) = known.get(relative) {
            let same_file = match (saved.get("mtime"), row.get("mtime")) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
            if same_file {
                copy_capture(row, saved);
                return true;
            }
        }
        if shutdown.is_some_and(|flag| flag.load(Ordering::Relaxed))
            || limit.is_some_and(|limit| looked_up >= limit)
        {
            return false;
        }
        let stamp = stamp_for(library, data, relative, row, &mut provenance);
        apply_stamp(row, &stamp);
        known.insert(relative.to_string(), saved_capture(row));
        looked_up += 1;
        true
    };

    // Checkpoint first, so the walk that follows loads filled rows.
    if let Some(text) = checkpoint_text.as_deref().filter(|_| checkpoint_needs) {
        let mut out = String::with_capacity(text.len() + 64);
        let mut changed = false;
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let mut value: Value = match serde_json::from_str(line) {
                Ok(value) => value,
                Err(_) => {
                    out.push_str(line);
                    out.push('\n');
                    continue;
                }
            };
            let dir = value["dir"].as_str().unwrap_or("").to_string();
            let mut line_changed = false;
            if let Some(files) = value.get_mut("files").and_then(Value::as_array_mut) {
                for file in files {
                    let Some(name) = file.get("name").and_then(Value::as_str).map(str::to_string)
                    else {
                        continue;
                    };
                    if needs_capture_time(file) && !stopped {
                        let relative = join_rel(&dir, &name);
                        if fill(file, &relative, &mut known) {
                            line_changed = true;
                            filled += 1;
                        } else {
                            stopped = true;
                        }
                    }
                }
            }
            if line_changed {
                changed = true;
                out.push_str(&serde_json::to_string(&value).map_err(|err| err.to_string())?);
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        if changed {
            write_text(&checkpoint, &out)?;
        }
    }

    // The checkpoint saved its finished rows. The next run copies them to the
    // catalog and continues with the rows that remain.
    if stopped {
        return Ok(filled);
    }

    let Some(text) = catalog_text.as_deref() else {
        return Ok(filled);
    };
    let mut lines = text.lines();
    let Some(header_line) = lines.next() else {
        return Ok(filled);
    };
    let mut header: Value = match serde_json::from_str::<Value>(header_line) {
        Ok(value) if value.is_object() => value,
        _ => return Ok(filled),
    };
    let mut body = String::with_capacity(text.len() + 64);
    let mut changed = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let mut value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => {
                body.push_str(line);
                body.push('\n');
                continue;
            }
        };
        let mut line_changed = false;
        if let Some(relative) = value
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            if needs_capture_time(&value) && !stopped {
                if fill(&mut value, &relative, &mut known) {
                    line_changed = true;
                    filled += 1;
                } else {
                    stopped = true;
                }
            }
        }
        if line_changed {
            changed = true;
            body.push_str(&serde_json::to_string(&value).map_err(|err| err.to_string())?);
        } else {
            body.push_str(line);
        }
        body.push('\n');
    }
    if stopped && !changed {
        return Ok(filled);
    }

    // The header flag follows a full pass over the rows being published.
    let all_filled = body.lines().all(|line| {
        serde_json::from_str::<Value>(line)
            .map(|value| {
                value.get("path").and_then(Value::as_str).is_none() || !needs_capture_time(&value)
            })
            .unwrap_or(false)
    });
    if all_filled {
        header["capture_time"] = json!(CAPTURE_TIME_VERSION);
    } else if let Some(object) = header.as_object_mut() {
        object.remove("capture_time");
    }
    let mut out = serde_json::to_string(&header).map_err(|err| err.to_string())?;
    out.push('\n');
    out.push_str(&body);
    write_text(&catalog, &out)?;
    Ok(filled)
}

#[derive(Default)]
struct Provenance {
    by_path: HashMap<String, Vec<ProvenanceEntry>>,
    by_hash: HashMap<String, Vec<ProvenanceEntry>>,
    /// Old basename index, used only to recognize rows an earlier fill may
    /// have given another photo's time.
    legacy_names: HashMap<String, Vec<LegacyName>>,
}

#[derive(Clone)]
struct LegacyName {
    path: String,
    resolved: String,
}

#[derive(Clone)]
struct ProvenanceEntry {
    hash: Option<String>,
    stamp: Option<import::CaptureStamp>,
}

fn unique_capture<'a>(
    entries: impl IntoIterator<Item = &'a ProvenanceEntry>,
) -> Option<import::CaptureStamp> {
    let mut found: Option<&import::CaptureStamp> = None;
    for entry in entries {
        // A provenance row with no capture time does not contradict a recorded time.
        let Some(stamp) = entry.stamp.as_ref() else {
            continue;
        };
        match found {
            Some(previous) if previous != stamp => return None,
            _ => found = Some(stamp),
        }
    }
    found.cloned()
}

fn load_provenance(library: &Path, data: &Path) -> Provenance {
    let mut map = Provenance::default();
    let Ok(rows) = import::load_rows(&data.join(import::PROVENANCE)) else {
        return map;
    };
    for row in rows {
        let stamp = row["capture"]["resolved"].as_str().and_then(|resolved| {
            let day = resolved.get(..10).filter(|day| day.len() == 10)?;
            let captured = if resolved.len() >= 19 {
                Some(import::catalog_time(
                    resolved,
                    row["capture"]["from"].as_str() == Some("exif"),
                ))
            } else {
                None
            };
            Some(import::CaptureStamp {
                day: day.to_string(),
                captured,
            })
        });
        let hash = row["sha256"]
            .as_str()
            .filter(|hash| hash.len() == 64)
            .map(str::to_ascii_lowercase);
        let entry = ProvenanceEntry {
            hash: hash.clone(),
            stamp: stamp.clone(),
        };
        if let Some(hash) = hash {
            map.by_hash.entry(hash).or_default().push(entry.clone());
        }
        // stored_path is the path in the destination library. original_path is
        // relative to the import source, so it is not this library's path.
        // The earlier fill also copied a time from either basename, including
        // a later import of the same bytes under a new source filename.
        let stored = row["stored_path"]
            .as_str()
            .filter(|path| !path.is_empty())
            .map(|path| {
                Path::new(path)
                    .strip_prefix(library)
                    .ok()
                    .and_then(Path::to_str)
                    .unwrap_or(path)
                    .to_string()
            });
        if let Some(captured) = row["capture"]["resolved"].as_str() {
            for key in ["stored_path", "original_path"] {
                if let Some(name) = row[key]
                    .as_str()
                    .and_then(|path| Path::new(path).file_name())
                    .and_then(|name| name.to_str())
                {
                    map.legacy_names
                        .entry(name.to_string())
                        .or_default()
                        .push(LegacyName {
                            path: stored.clone().unwrap_or_default(),
                            resolved: captured.to_string(),
                        });
                }
            }
        }
        if let Some(relative) = stored {
            map.by_path.entry(relative).or_default().push(entry);
        }
    }
    map
}

#[derive(Default)]
struct CaptureLookup {
    provenance: Option<Provenance>,
    fingerprints: Option<Option<crate::fingerprint::RecordedFingerprints>>,
}

fn photo_unavailable(path: &Path) -> bool {
    !path.is_file() || fs::File::open(path).is_err()
}

fn provenance_stamp(
    library: &Path,
    data: &Path,
    relative: &str,
    row: &Value,
    lookup: &mut CaptureLookup,
) -> Option<import::CaptureStamp> {
    let provenance = lookup
        .provenance
        .get_or_insert_with(|| load_provenance(library, data));
    let fingerprints = lookup.fingerprints.get_or_insert_with(|| {
        let db = crate::fingerprint::db_path(data, library);
        if db.is_file() {
            crate::fingerprint::RecordedFingerprints::open(&db)
        } else {
            None
        }
    });
    let hash = ["sha256", "fingerprint"]
        .iter()
        .find_map(|key| {
            row.get(*key)
                .and_then(Value::as_str)
                .filter(|hash| hash.len() == 64)
                .map(str::to_ascii_lowercase)
        })
        .or_else(|| {
            fingerprints
                .as_ref()
                .and_then(|index| index.get(relative).ok().flatten())
        });
    if let Some(hash) = hash.as_deref() {
        if let Some(entries) = provenance.by_hash.get(hash) {
            return unique_capture(entries);
        }
    }
    let entries = provenance.by_path.get(relative)?;
    // A recorded fingerprint rules out a provenance entry for different content.
    let compatible: Vec<&ProvenanceEntry> = entries
        .iter()
        .filter(|entry| match (hash.as_deref(), entry.hash.as_deref()) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        })
        .collect();
    unique_capture(compatible)
}

fn stamp_for(
    library: &Path,
    data: &Path,
    relative: &str,
    row: &Value,
    lookup: &mut CaptureLookup,
) -> import::CaptureStamp {
    let path = library.join(relative);
    let stamp = import::capture_stamp(&path);
    if stamp.captured.is_some() || !stamp.day.is_empty() {
        return stamp;
    }
    if photo_unavailable(&path) {
        if let Some(saved) = provenance_stamp(library, data, relative, row, lookup) {
            return saved;
        }
    }
    stamp
}

fn utc_clock(text: &str) -> Option<&str> {
    text.strip_suffix("+00:00")
        .or_else(|| text.strip_suffix('Z'))
        .filter(|clock| clock.len() >= 19)
}

fn same_capture_text(saved: &str, other: &str) -> bool {
    if saved == other {
        return true;
    }
    // Z and +00:00 are the same recorded offset. A floating clock is a
    // different value from that same clock with a UTC offset.
    match (utc_clock(saved), utc_clock(other)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// True when the saved time matches a provenance row for a different path that
/// only shares this file name. A time that also matches this photo's own path
/// is an exact match, not a basename fill.
fn basename_only_fill(provenance: &Provenance, relative: &str, captured: &str) -> bool {
    let Some(name) = Path::new(relative)
        .file_name()
        .and_then(|name| name.to_str())
    else {
        return false;
    };
    let Some(entries) = provenance.legacy_names.get(name) else {
        return false;
    };
    let own_path = entries
        .iter()
        .any(|entry| entry.path == relative && same_capture_text(captured, &entry.resolved));
    if own_path {
        return false;
    }
    entries
        .iter()
        .any(|entry| entry.path != relative && same_capture_text(captured, &entry.resolved))
}

/// Repair a row written before catalog capture times distinguished EXIF UTC
/// offsets and matched provenance only by full path or fingerprint.
fn repaired_capture(
    library: &Path,
    data: &Path,
    relative: &str,
    row: &Value,
    lookup: &mut CaptureLookup,
) -> Option<Value> {
    let captured = row
        .get("captured")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())?;
    let path = library.join(relative);
    let unavailable = photo_unavailable(&path);
    let actual = if unavailable {
        import::CaptureStamp::default()
    } else {
        import::capture_stamp(&path)
    };
    let exact = provenance_stamp(library, data, relative, row, lookup);
    let file_confirms = actual
        .captured
        .as_deref()
        .is_some_and(|time| same_capture_text(captured, time));
    let exact_confirms = exact
        .as_ref()
        .and_then(|stamp| stamp.captured.as_deref())
        .is_some_and(|time| same_capture_text(captured, time));
    let basename_only = {
        let provenance = lookup
            .provenance
            .get_or_insert_with(|| load_provenance(library, data));
        basename_only_fill(provenance, relative, captured)
    };
    let utc = captured.ends_with('Z');

    // A time the photo or an exact provenance match still confirms stays.
    // The only rewrite allowed here is the EXIF UTC spelling.
    if file_confirms || exact_confirms {
        if !utc {
            return None;
        }
        let confirmed = if file_confirms { actual } else { exact? };
        let new_captured = confirmed.captured.as_deref()?;
        let same_clock = captured
            .strip_suffix('Z')
            .is_some_and(|clock| new_captured == format!("{clock}+00:00"));
        if !same_clock || new_captured == captured {
            return None;
        }
        return rewrite_capture(row, &confirmed);
    }

    if !basename_only && !utc {
        return None;
    }
    let replacement = if !unavailable && (actual.captured.is_some() || !actual.day.is_empty()) {
        actual
    } else if basename_only {
        exact.unwrap_or_default()
    } else if utc {
        // The original is unavailable. Exact provenance can still tell whether
        // this Z came from EXIF or from a UTC sidecar.
        exact?
    } else {
        return None;
    };
    let new_captured = replacement.captured.as_deref().unwrap_or("");
    if new_captured == captured {
        return None;
    }
    // An available photo whose metadata changed is the scan's concern. Only
    // correct the UTC spelling or a legacy provenance result here.
    if !unavailable && !basename_only {
        let same_clock = captured
            .strip_suffix('Z')
            .is_some_and(|clock| new_captured == format!("{clock}+00:00"));
        if !same_clock {
            return None;
        }
    }
    rewrite_capture(row, &replacement)
}

fn rewrite_capture(row: &Value, replacement: &import::CaptureStamp) -> Option<Value> {
    let mut result = row.clone();
    let object = result.as_object_mut()?;
    object.remove("captured");
    if let Some(time) = replacement.captured.as_deref() {
        object.insert("captured".into(), json!(time));
        object.insert("time_known".into(), json!(true));
        object.insert("day".into(), json!(replacement.day));
    } else {
        object.insert("time_known".into(), json!(false));
        object.insert("day".into(), json!(replacement.day));
    }
    Some(result)
}

/// Repair saved rows once after the capture-time rules changed. Both files are
/// replaced atomically before the marker is written, so an interrupted repair
/// runs again. Repairing an already repaired row changes nothing.
fn repair_capture_times(
    library: &Path,
    data: &Path,
    shutdown: Option<&AtomicBool>,
) -> Result<bool, String> {
    let checkpoint = checkpoint_file(data, library);
    let catalog = catalog_file(library);
    let marker = catalog.with_file_name("capture-time-repair-v2");
    if marker.is_file() || (!checkpoint.is_file() && !catalog.is_file()) {
        return Ok(true);
    }
    refuse_catalog_inside(library, data)?;
    refuse_catalog_inside(library, &catalog_root())?;
    let mut lookup = CaptureLookup::default();
    for (path, is_checkpoint) in [(&checkpoint, true), (&catalog, false)] {
        if !path.is_file() {
            continue;
        }
        let file = fs::File::open(path).map_err(|err| err.to_string())?;
        let mut out = String::new();
        let mut changed = false;
        for (index, line) in std::io::BufReader::new(file).lines().enumerate() {
            if shutdown.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Ok(false);
            }
            let line = line.map_err(|err| err.to_string())?;
            let mut replacement = None;
            if let Ok(mut value) = serde_json::from_str::<Value>(&line) {
                let mut line_changed = false;
                if is_checkpoint {
                    let dir = value["dir"].as_str().unwrap_or("").to_string();
                    if let Some(files) = value.get_mut("files").and_then(Value::as_array_mut) {
                        for file in files {
                            let Some(name) =
                                file.get("name").and_then(Value::as_str).map(str::to_string)
                            else {
                                continue;
                            };
                            let relative = join_rel(&dir, &name);
                            if let Some(fixed) =
                                repaired_capture(library, data, &relative, file, &mut lookup)
                            {
                                *file = fixed;
                                line_changed = true;
                            }
                        }
                    }
                } else if index > 0 {
                    if let Some(relative) = value
                        .get("path")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                    {
                        if let Some(fixed) =
                            repaired_capture(library, data, &relative, &value, &mut lookup)
                        {
                            value = fixed;
                            line_changed = true;
                        }
                    }
                }
                if line_changed {
                    replacement =
                        Some(serde_json::to_string(&value).map_err(|err| err.to_string())?);
                }
            }
            if let Some(replacement) = replacement {
                out.push_str(&replacement);
                changed = true;
            } else {
                out.push_str(&line);
            }
            out.push('\n');
        }
        if changed {
            write_text(path, &out)?;
        }
    }
    write_text(&marker, "2\n")?;
    Ok(true)
}

fn apply_stamp(value: &mut Value, stamp: &import::CaptureStamp) {
    if !stamp.day.is_empty() {
        value["day"] = json!(stamp.day);
    }
    let known = stamp.captured.is_some();
    value["time_known"] = json!(known);
    if let Some(captured) = stamp.captured.as_deref() {
        value["captured"] = json!(captured);
    }
}
