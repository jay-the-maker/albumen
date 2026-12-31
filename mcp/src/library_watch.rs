// SPDX-License-Identifier: Apache-2.0

//! Notices new files in the served library within seconds, through
//! file-system events, and lets them into the catalog only once they settle.
//!
//! The library is only read. The watcher registers read-only change
//! notifications (FSEvents on macOS, inotify on Linux, ReadDirectoryChangesW
//! on Windows) and never creates or writes anything in the library. Pending
//! changes are tracked per directory, so memory grows with the number of
//! changed folders, not with the number of files in a dump.
//!
//! A changed directory is listed only after it has been quiet for the settle
//! window (\`ALBUMEN_SETTLE_SECS\`, default 5) and a second listing, taken a
//! settle window later, shows the same names, sizes and modification times.
//! A file that is still being copied keeps changing, so it is not cataloged,
//! hashed or previewed until its copy finishes. Settled directories are then
//! picked up by the existing checkpoint walk, which relists only directories
//! whose time changed, and the catalog is published in batches.
//!
//! A slow periodic sweep stays as a safety net for folders the watcher does
//! not cover: network mounts, folders past the Linux watch limit, or a
//! watcher that could not start. \`ALBUMEN_WATCH=0\` turns watching off.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::{Condvar, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use notify::{RecursiveMode, Watcher};

pub const DEFAULT_SETTLE_SECS: u64 = 5;
/// Gap between the two listing checks that confirm a folder stopped changing.
const CONFIRM: Duration = Duration::from_secs(1);
pub const DEFAULT_SWEEP_SECS: u64 = 6 * 3600;
pub const DEFAULT_FALLBACK_SWEEP_SECS: u64 = 900;
pub const DEFAULT_BATCH_DIRS: usize = 64;

/// How new files are noticed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Watching is off (\`ALBUMEN_WATCH=0\`).
    Off,
    /// Every library folder is watched.
    Events,
    /// Some folders are watched; the rest rely on the sweep.
    Partial,
    /// Nothing is watched; the sweep finds new files.
    SweepOnly,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Events => "events",
            Mode::Partial => "partial",
            Mode::SweepOnly => "sweep-only",
        }
    }
}

#[derive(Clone, Debug)]
struct Status {
    mode: Mode,
    pending_dirs: usize,
    settling_dirs: usize,
    watched_dirs: usize,
    unwatched_dirs: usize,
    network: bool,
    settle_secs: u64,
    sweep_secs: u64,
    last_sweep: Option<u64>,
    last_event_scan: Option<u64>,
    event_scans: u64,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            pending_dirs: 0,
            settling_dirs: 0,
            watched_dirs: 0,
            unwatched_dirs: 0,
            network: false,
            settle_secs: DEFAULT_SETTLE_SECS,
            sweep_secs: DEFAULT_FALLBACK_SWEEP_SECS,
            last_sweep: None,
            last_event_scan: None,
            event_scans: 0,
        }
    }
}

fn status_cell() -> &'static Mutex<Status> {
    static STATUS: OnceLock<Mutex<Status>> = OnceLock::new();
    STATUS.get_or_init(|| Mutex::new(Status::default()))
}

fn update_status(change: impl FnOnce(&mut Status)) {
    let mut status = status_cell().lock().unwrap_or_else(|err| err.into_inner());
    change(&mut status);
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The \`watch\` object for \`GET /v1/library\`.
pub fn status_json() -> serde_json::Value {
    let status = status_cell()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone();
    serde_json::json!({
        "mode": status.mode.name(),
        "pending_dirs": status.pending_dirs,
        "settling_dirs": status.settling_dirs,
        "watched_dirs": status.watched_dirs,
        "unwatched_dirs": status.unwatched_dirs,
        "network_mount": status.network,
        "settle_secs": status.settle_secs,
        "sweep_secs": status.sweep_secs,
        "last_sweep": status.last_sweep,
        "last_event_scan": status.last_event_scan,
        "event_scans": status.event_scans,
    })
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
}

pub fn enabled() -> bool {
    std::env::var("ALBUMEN_WATCH")
        .ok()
        .map(|text| text.trim() != "0")
        .unwrap_or(true)
}

pub fn settle_window() -> Duration {
    Duration::from_secs(env_u64("ALBUMEN_SETTLE_SECS").unwrap_or(DEFAULT_SETTLE_SECS))
}

/// Seconds between safety sweeps. \`ALBUMEN_RESCAN_SECS\` wins when set, and
/// \`0\` turns sweeps off. Otherwise a fully watched local library is swept
/// every 6 hours, and anything the watcher does not fully cover every 15
/// minutes.
pub fn sweep_secs(mode: Mode) -> u64 {
    if let Some(secs) = env_u64("ALBUMEN_RESCAN_SECS") {
        return secs;
    }
    match mode {
        Mode::Events => DEFAULT_SWEEP_SECS,
        _ => DEFAULT_FALLBACK_SWEEP_SECS,
    }
}

/// True when \`path\` lives on a network file system, where change events
/// from other computers do not arrive reliably.
pub fn network_mount(path: &Path) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        let mut buf: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c_path.as_ptr(), &mut buf) } != 0 {
            return false;
        }
        let kind = buf.f_type as u64 & 0xffff_ffff;
        matches!(
            kind,
            0x6969      // NFS
                | 0x517B    // SMB
                | 0xFE53_4D42 // SMB2
                | 0xFF53_4D42 // CIFS
                | 0x0102_1997 // 9P
                | 0x00C3_6400 // Ceph
                | 0x5346_414F // AFS
                | 0x6B41_4653 // AFS
                | 0x564C // NCP
        )
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        let mut buf: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c_path.as_ptr(), &mut buf) } != 0 {
            return false;
        }
        let name: Vec<u8> = buf
            .f_fstypename
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        let name = String::from_utf8_lossy(&name).to_ascii_lowercase();
        matches!(
            name.as_str(),
            "smbfs" | "nfs" | "afpfs" | "webdav" | "ftp" | "cifs"
        )
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::path::{Component, Prefix};
        let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let root = match absolute.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::UNC(..) | Prefix::VerbatimUNC(..) => return true,
                Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                    format!("{}:\\", drive as char)
                }
                _ => return false,
            },
            _ => return false,
        };
        let wide: Vec<u16> = std::ffi::OsStr::new(&root)
            .encode_wide()
            .chain(Some(0))
            .collect();
        // DRIVE_REMOTE is 4.
        unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr()) == 4 }
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        windows
    )))]
    {
        let _ = path;
        false
    }
}

fn skipped_dir(name: &str) -> bool {
    name.starts_with('.') || crate::library_scan::is_package_dir(name)
}

/// Every directory under the library that a scan would visit.
fn library_dirs(library: &Path, data: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![library.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if data.is_some_and(|data| dir == data) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        out.push(dir.clone());
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if skipped_dir(&name) {
                continue;
            }
            if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                stack.push(entry.path());
            }
        }
    }
    out
}

#[derive(Default)]
struct Notes {
    paths: BTreeSet<PathBuf>,
    /// Folders created, removed or renamed. A folder replaced at the same
    /// path needs new watches even if it exists again already.
    structural: BTreeSet<PathBuf>,
    rescan: bool,
}

#[derive(Default)]
struct Inbox {
    notes: Mutex<Notes>,
    arrived: Condvar,
}

/// FSEvents and ReadDirectoryChangesW watch a whole tree with one handle.
/// Linux inotify needs a watch per folder, so there the watcher adds them
/// one by one and can stop partway when the system limit is reached.
const NATIVE_RECURSIVE: bool = cfg!(any(target_os = "macos", windows));

struct Watch {
    watcher: notify::RecommendedWatcher,
    inbox: Arc<Inbox>,
    root: PathBuf,
    watched: BTreeSet<PathBuf>,
    limited: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

impl Watch {
    fn start(library: &Path, data_inside: Option<&Path>) -> Result<Self, String> {
        let inbox = Arc::new(Inbox::default());
        let incoming = Arc::clone(&inbox);
        let root = library.to_path_buf();
        let canonical_root = library.canonicalize().unwrap_or_else(|_| root.clone());
        let canonical = canonical_root.clone();
        let data = data_inside.map(Path::to_path_buf);
        let watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            let mut notes = lock(&incoming.notes);
            match result {
                Ok(event) => {
                    if event.need_rescan() {
                        notes.rescan = true;
                    }
                    if !matches!(event.kind, notify::EventKind::Access(_)) {
                        for path in event.paths {
                            let path = if path.starts_with(&root) {
                                path
                            } else if let Ok(rel) = path.strip_prefix(&canonical) {
                                root.join(rel)
                            } else {
                                continue;
                            };
                            if data.as_deref().is_some_and(|data| path.starts_with(data)) {
                                continue;
                            }
                            let hidden = path
                                .strip_prefix(&root)
                                .map(|rel| {
                                    rel.components().any(|part| {
                                        skipped_dir(&part.as_os_str().to_string_lossy())
                                    })
                                })
                                .unwrap_or(true);
                            if hidden {
                                continue;
                            }
                            // Keep the folder itself for directory events and
                            // remember only directories and parent folders.
                            // A removed path is checked through its parent.
                            let is_dir = fs::symlink_metadata(&path)
                                .map(|meta| meta.is_dir())
                                .unwrap_or(false);
                            let structural = matches!(
                                event.kind,
                                notify::EventKind::Create(_)
                                    | notify::EventKind::Remove(_)
                                    | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
                            );
                            if is_dir {
                                if structural {
                                    notes.structural.insert(path.clone());
                                }
                                notes.paths.insert(path.clone());
                                if let Some(parent) = path.parent() {
                                    if parent.starts_with(&root) {
                                        notes.paths.insert(parent.to_path_buf());
                                    }
                                }
                            } else if let Some(parent) = path.parent() {
                                if parent.starts_with(&root) {
                                    notes.paths.insert(parent.to_path_buf());
                                }
                            }
                        }
                    }
                }
                Err(_) => notes.rescan = true,
            }
            if notes.rescan || !notes.paths.is_empty() {
                incoming.arrived.notify_one();
            }
        })
        .map_err(|err| err.to_string())?;
        Ok(Self {
            watcher,
            inbox,
            root: library.to_path_buf(),
            watched: BTreeSet::new(),
            limited: false,
        })
    }

    /// Watches the whole tree on macOS and Windows, and one directory on
    /// Linux. False when the platform refused, for example past the Linux
    /// watch limit.
    fn add(&mut self, dir: &Path) -> bool {
        if self.watched.contains(dir) {
            return true;
        }
        if NATIVE_RECURSIVE {
            if dir == self.root {
                if self.limited {
                    return false;
                }
                match self.watcher.watch(dir, RecursiveMode::Recursive) {
                    Ok(()) => {
                        self.watched.insert(dir.to_path_buf());
                        return true;
                    }
                    Err(_) => {
                        self.limited = true;
                        return false;
                    }
                }
            }
            return self.watched.contains(&self.root);
        }
        if self.limited {
            return false;
        }
        match self.watcher.watch(dir, RecursiveMode::NonRecursive) {
            Ok(()) => {
                self.watched.insert(dir.to_path_buf());
                true
            }
            Err(_) => {
                self.limited = true;
                false
            }
        }
    }

    fn take(&self, tick: Duration) -> Notes {
        let mut notes = lock(&self.inbox.notes);
        if notes.paths.is_empty() && !notes.rescan {
            notes = self
                .inbox
                .arrived
                .wait_timeout(notes, tick)
                .unwrap_or_else(|err| err.into_inner())
                .0;
        }
        std::mem::take(&mut *notes)
    }
}

impl Watch {
    /// Forget a removed or replaced folder and everything below it.
    fn forget_tree(
        &mut self,
        path: &Path,
        known: &mut BTreeMap<PathBuf, String>,
        unwatched: &mut BTreeSet<PathBuf>,
    ) {
        known.retain(|dir, _| !dir.starts_with(path));
        unwatched.retain(|dir| !dir.starts_with(path));
        let gone: Vec<PathBuf> = self
            .watched
            .range(path.to_path_buf()..)
            .take_while(|dir| dir.starts_with(path))
            .cloned()
            .collect();
        for dir in gone {
            self.watched.remove(&dir);
            let _ = self.watcher.unwatch(&dir);
        }
    }
}

/// Identifies a folder so a different folder at the same path is noticed.
fn dir_identity(dir: &Path) -> String {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return String::new();
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}:{:?}", meta.dev(), meta.ino(), meta.created().ok())
    }
    #[cfg(not(unix))]
    {
        format!("{:?}", meta.created().ok())
    }
}

#[derive(Default)]
struct Pending {
    last_event: Option<Instant>,
    /// Listing signature at the previous settle check.
    signature: Option<u64>,
    checked_at: Option<Instant>,
}

/// Signature of a directory's direct entries: names, sizes, mtimes. Constant
/// memory: entries are folded into one hash as they are listed.
fn signature(dir: &Path) -> u64 {
    let mut names: Vec<(std::ffi::OsString, u64, i128)> = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            // Does not follow symbolic links, which the library walk skips.
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            // Windows directory data can lag behind a file that is still
            // being written. Read the current metadata through a read-only
            // handle.
            #[cfg(windows)]
            let meta = if meta.is_file() {
                fs::File::open(entry.path())
                    .and_then(|file| file.metadata())
                    .unwrap_or(meta)
            } else {
                meta
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as i128)
                .unwrap_or(0);
            names.push((entry.file_name(), meta.len(), mtime));
        }
    }
    names.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    names.hash(&mut hasher);
    hasher.finish()
}

fn relative_dir(library: &Path, dir: &Path) -> Option<String> {
    let rel = dir.strip_prefix(library).ok()?;
    let mut parts = Vec::new();
    for part in rel.components() {
        parts.push(part.as_os_str().to_string_lossy().into_owned());
    }
    Some(parts.join("/"))
}

/// Runs the watch loop for the served library until \`shutdown\`. \`sweep\`
/// runs one full checkpoint pass and returns false when another scanner held
/// the lock.
pub fn run(
    library: &Path,
    shutdown: &AtomicBool,
    initial_scan_now: bool,
    mut sweep: impl FnMut(&BTreeSet<String>) -> bool,
    mut scan_settled: impl FnMut(&BTreeSet<String>, &BTreeSet<String>) -> bool,
) {
    let data = crate::paths::default_data_dir().0;
    let data_inside = data.starts_with(library).then(|| data.clone());
    let settle = settle_window();
    let network = network_mount(library);
    let on = enabled();

    let mut watch = if on {
        match Watch::start(library, data_inside.as_deref()) {
            Ok(watch) => Some(watch),
            Err(err) => {
                eprintln!("albumen watch: file-system events are unavailable ({err}); the periodic sweep finds new files");
                None
            }
        }
    } else {
        None
    };

    let mut unwatched: BTreeSet<PathBuf> = BTreeSet::new();
    if let Some(watch) = watch.as_mut() {
        let mut refused = 0usize;
        for dir in library_dirs(library, data_inside.as_deref()) {
            if !watch.add(&dir) {
                refused += 1;
                unwatched.insert(dir);
            }
        }
        if refused > 0 {
            eprintln!(
                "albumen watch: {refused} folders could not be watched (the system watch limit was reached); the periodic sweep covers them"
            );
        }
    }
    let watched_count = watch.as_ref().map(|w| w.watched.len()).unwrap_or(0);
    let mut mode = if !on {
        Mode::Off
    } else if watch.is_none() || watched_count == 0 {
        Mode::SweepOnly
    } else if network || !unwatched.is_empty() {
        Mode::Partial
    } else {
        Mode::Events
    };
    if network && mode == Mode::Partial {
        eprintln!("albumen watch: the library is on a network mount, where change events can be missed; the periodic sweep also runs");
    }
    let mut sweep_every = sweep_secs(mode);
    eprintln!(
        "albumen watch: mode {}, {watched_count} folders watched, settle {} s, sweep {} s",
        mode.name(),
        settle.as_secs(),
        sweep_every
    );
    update_status(|status| {
        status.mode = mode;
        status.watched_dirs = watched_count;
        status.unwatched_dirs = unwatched.len();
        status.network = network;
        status.settle_secs = settle.as_secs();
        status.sweep_secs = sweep_every;
    });

    let mut known: BTreeMap<PathBuf, String> = library_dirs(library, data_inside.as_deref())
        .into_iter()
        .map(|dir| {
            let id = dir_identity(&dir);
            (dir, id)
        })
        .collect();
    known
        .entry(library.to_path_buf())
        .or_insert_with(|| dir_identity(library));
    let mut pending: BTreeMap<PathBuf, Pending> = BTreeMap::new();
    let mut ready: BTreeSet<String> = BTreeSet::new();
    let mut ready_full = false;
    let mut sweep_due = initial_scan_now;
    let mut next_sweep = Instant::now() + Duration::from_secs(sweep_every);
    let mut sweep_retry = false;
    let mut retry_at: Option<Instant> = None;
    // Directory signatures from the previous sweep, for folders without events.
    let mut sweep_signatures: HashMap<PathBuf, u64> = HashMap::new();
    if mode != Mode::Events {
        for dir in library_dirs(library, data_inside.as_deref()) {
            let sig = signature(&dir);
            sweep_signatures.insert(dir, sig);
        }
    }
    let tick = Duration::from_millis(250).min(settle.max(Duration::from_millis(50)));

    let mark = |pending: &mut BTreeMap<PathBuf, Pending>, dir: PathBuf| {
        let entry = pending.entry(dir).or_default();
        entry.last_event = Some(Instant::now());
    };

    loop {
        if shutdown.load(Ordering::Relaxed) {
            return;
        }
        // Collect events.
        if let Some(active) = watch.as_mut() {
            let inbox = active.take(tick);
            if inbox.rescan {
                ready_full = true;
            }
            let notes = inbox.paths;
            for path in notes {
                let is_dir = fs::symlink_metadata(&path)
                    .map(|meta| meta.is_dir())
                    .unwrap_or(false);
                if !is_dir {
                    // A folder that was removed or renamed.
                    active.forget_tree(&path, &mut known, &mut unwatched);
                    if let Some(parent) = path.parent() {
                        if parent.starts_with(library) {
                            mark(&mut pending, parent.to_path_buf());
                        }
                    }
                    continue;
                }
                let identity = dir_identity(&path);
                let replaced = known.get(&path).is_some_and(|old| {
                    *old != identity
                        || (inbox.structural.contains(&path)
                            && !NATIVE_RECURSIVE
                            && !active.watched.contains(&path)
                            && !unwatched.contains(&path))
                });
                if replaced && path != library {
                    active.forget_tree(&path, &mut known, &mut unwatched);
                }
                if !known.contains_key(&path) {
                    known.insert(path.clone(), identity);
                    // A new folder, possibly moved in with a whole tree.
                    for dir in library_dirs(&path, data_inside.as_deref()) {
                        known.insert(dir.clone(), dir_identity(&dir));
                        if !active.add(&dir) {
                            unwatched.insert(dir.clone());
                        }
                        mark(&mut pending, dir);
                    }
                    if let Some(parent) = path.parent() {
                        if parent.starts_with(library) {
                            mark(&mut pending, parent.to_path_buf());
                        }
                    }
                }
                mark(&mut pending, path);
            }
            if mode == Mode::Events && !unwatched.is_empty() {
                mode = Mode::Partial;
                sweep_every = sweep_secs(mode);
                eprintln!(
                    "albumen watch: {} folders could not be watched (the system watch limit was reached); the periodic sweep covers them every {} s",
                    unwatched.len(),
                    sweep_every
                );
                for dir in &unwatched {
                    sweep_signatures.insert(dir.clone(), signature(dir));
                }
                if sweep_every > 0 {
                    next_sweep = next_sweep.min(Instant::now() + Duration::from_secs(sweep_every));
                }
            }
            let watched_now = active.watched.len();
            update_status(|status| {
                status.sweep_secs = sweep_every;
                status.watched_dirs = watched_now;
                status.unwatched_dirs = unwatched.len();
                if status.mode == Mode::Events && !unwatched.is_empty() {
                    status.mode = Mode::Partial;
                }
            });
        } else {
            std::thread::sleep(tick);
        }

        // Settle checks, one directory at a time.
        let now = Instant::now();
        let dirs: Vec<PathBuf> = pending.keys().cloned().collect();
        for dir in dirs {
            let Some(entry) = pending.get_mut(&dir) else {
                continue;
            };
            let quiet_since = entry
                .checked_at
                .into_iter()
                .chain(entry.last_event)
                .max()
                .unwrap_or(now);
            // The first check waits for the full quiet window. The confirming
            // check waits one more second (or the window, if shorter).
            let wait = if entry.signature.is_some() {
                settle.min(CONFIRM)
            } else {
                settle
            };
            if now.duration_since(quiet_since) < wait {
                continue;
            }
            if !dir.is_dir() {
                // Removed folder: let the walk notice.
                pending.remove(&dir);
                if let Some(rel) = relative_dir(library, &dir) {
                    ready.insert(rel);
                }
                if let Some(parent) = dir.parent() {
                    if let Some(rel) = relative_dir(library, parent) {
                        ready.insert(rel);
                    }
                }
                continue;
            }
            let sig = signature(&dir);
            let stable = entry.signature == Some(sig)
                && entry
                    .last_event
                    .zip(entry.checked_at)
                    .is_none_or(|(event, checked)| event <= checked);
            if stable {
                pending.remove(&dir);
                if let Some(rel) = relative_dir(library, &dir) {
                    ready.insert(rel);
                }
            } else {
                entry.signature = Some(sig);
                entry.checked_at = Some(now);
            }
        }

        // Publish settled directories in batches. Waiting directories stay
        // deferred, so a folder still being copied never holds back folders
        // that have settled.
        if (!ready.is_empty() || ready_full) && retry_at.is_none_or(|at| Instant::now() >= at) {
            let batch = std::mem::take(&mut ready);
            let defer: BTreeSet<String> = pending
                .keys()
                .filter_map(|dir| relative_dir(library, dir))
                .collect();
            let full = std::mem::take(&mut ready_full);
            // Events were lost, so every folder is checked again, except
            // those still settling.
            let done = if full {
                sweep(&defer)
            } else {
                scan_settled(&batch, &defer)
            };
            if done {
                update_status(|status| {
                    status.last_event_scan = Some(unix_now());
                    status.event_scans += 1;
                });
            } else {
                // Another scanner held the lock, or the scan failed. Keep
                // the folders and try again shortly while still collecting
                // events.
                ready.extend(batch);
                ready_full = full;
                retry_at = Some(Instant::now() + Duration::from_secs(2));
            }
        }

        // Safety sweep.
        let sweep_now =
            sweep_due || ((sweep_every > 0 || sweep_retry) && Instant::now() >= next_sweep);
        if sweep_now {
            sweep_due = false;
            // Folders the watcher does not cover are checked for stability
            // across sweeps, so a copy still running is left for later.
            let mut unstable = false;
            if mode != Mode::Events {
                let covered: Vec<PathBuf> = if mode == Mode::Partial && !network {
                    // Include folders created below an unwatched folder,
                    // which the watcher cannot report.
                    let mut covered = BTreeSet::new();
                    for dir in &unwatched {
                        if !dir
                            .parent()
                            .is_some_and(|parent| unwatched.contains(parent))
                        {
                            covered.extend(library_dirs(dir, data_inside.as_deref()));
                        }
                    }
                    unwatched.extend(covered.iter().cloned());
                    unwatched.retain(|dir| dir.is_dir());
                    covered.into_iter().collect()
                } else {
                    library_dirs(library, data_inside.as_deref())
                };
                for dir in covered {
                    let sig = signature(&dir);
                    if sweep_signatures.get(&dir).is_some_and(|prev| *prev != sig) {
                        unstable = true;
                    }
                    sweep_signatures.insert(dir, sig);
                }
            }
            if unstable {
                // Something in an unwatched folder is still changing. Look
                // again after the settle window instead of cataloging it.
                sweep_retry = true;
                next_sweep = Instant::now() + settle.max(Duration::from_secs(1));
            } else {
                let defer: BTreeSet<String> = pending
                    .keys()
                    .filter_map(|dir| relative_dir(library, dir))
                    .collect();
                let done = sweep(&defer);
                sweep_retry = !done;
                next_sweep = Instant::now()
                    + if done {
                        Duration::from_secs(sweep_every)
                    } else {
                        Duration::from_secs(5)
                    };
                if done {
                    update_status(|status| status.last_sweep = Some(unix_now()));
                }
            }
        }

        let pending_count = pending.len() + ready.len();
        let settling = pending
            .values()
            .filter(|entry| entry.signature.is_some())
            .count();
        update_status(|status| {
            status.pending_dirs = pending_count;
            status.settling_dirs = settling;
        });
    }
}

/// Log a scan error once while the same error keeps repeating.
pub(crate) fn log_scan_error(source: &str, err: &str) {
    thread_local! {
        static LAST: std::cell::RefCell<HashMap<String, String>> =
            std::cell::RefCell::new(HashMap::new());
    }
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if last.get(source).map(String::as_str) != Some(err) {
            eprintln!("albumen {source}: {err}");
            last.insert(source.to_string(), err.to_string());
        }
    });
}
