// SPDX-License-Identifier: Apache-2.0

//! A read-only SHA-256 fingerprint index of the library's originals.
//!
//! The index answers one question for a paired iPhone: "does the library
//! already hold a file with this fingerprint?" It is built in the background
//! at low priority and can be stopped at any moment.
//!
//! - Library files are only opened for reading. Nothing is written into the
//!   library, and the index refuses to live inside it.
//! - The index is one small SQLite file in the data folder:
//!   `fingerprints/<library key>.sqlite3`. A row holds a 64-bit key made from
//!   the file's relative path, its size, its modified time, and the SHA-256.
//!   No path is stored, so a library of 344,585 files stays near 30 MB.
//! - A file whose size and modified time are unchanged is not read again.
//!   After an interrupted pass the next pass resumes by skipping what is
//!   already fingerprinted. A changed file is read again.
//! - Rows for files that left the catalog are removed only after a pass over
//!   a finished catalog completes. A file that cannot be read keeps its row.
//! - The worker runs on a low-priority thread (macOS utility QoS and the
//!   utility disk class, Linux nice 19, Windows background mode).
//!   `ALBUMEN_FINGERPRINT=0` turns it off and `ALBUMEN_FINGERPRINT_MBPS`
//!   sets the read-rate cap (100 by default, 0 for no cap).
//! - A pass looks at every file first, then reads the smallest files first.
//!   Photos are most of a library by count, so the fingerprinted share of
//!   files climbs fast and the few huge videos come last.
//!
//! Only a full 256-bit match counts. The index is never a guess.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use albumen_ingest::{dest, SourceRoot};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const READ_CHUNK: usize = 1 << 20;
const COMMIT_EVERY: u64 = 256;
const COMMIT_INTERVAL: Duration = Duration::from_secs(2);
const STATUS_INTERVAL: Duration = Duration::from_secs(2);
/// A finished library is looked at again after this long, or sooner when the catalog changed.
const REPASS_AFTER: Duration = Duration::from_secs(6 * 3600);
const REPASS_MIN_GAP: Duration = Duration::from_secs(30 * 60);

/// Where the index for `library` lives: `<home>/fingerprints/<key>.sqlite3`.
pub fn db_path(home: &Path, library: &Path) -> PathBuf {
    home.join("fingerprints").join(format!(
        "{}.sqlite3",
        crate::library_scan::library_key(library)
    ))
}

/// The small status file the Mac app reads: `<home>/fingerprints/status.json`.
pub fn status_path(home: &Path) -> PathBuf {
    home.join("fingerprints").join("status.json")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Counters shared between the worker and the server.
#[derive(Default)]
pub struct Progress {
    total: AtomicU64,
    done: AtomicU64,
    rows: AtomicU64,
    files_hashed: AtomicU64,
    bytes_hashed: AtomicU64,
    errors: AtomicU64,
    running: AtomicBool,
    complete: AtomicBool,
    finished_ms: AtomicU64,
}

impl Progress {
    /// Counters seeded from an existing index, so a restart does not show zero.
    pub fn from_index(db: &Path) -> Self {
        let progress = Self::default();
        if let Ok(conn) = open_read_only(db) {
            let rows: i64 = conn
                .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
                .unwrap_or(0);
            progress.rows.store(rows.max(0) as u64, Ordering::Relaxed);
            let finished: Option<i64> = conn
                .query_row("SELECT v FROM meta WHERE k = 'complete_ms'", [], |row| {
                    row.get(0)
                })
                .optional()
                .unwrap_or(None);
            if let Some(ms) = finished.filter(|ms| *ms > 0) {
                progress.complete.store(true, Ordering::Relaxed);
                progress.finished_ms.store(ms as u64, Ordering::Relaxed);
            }
        }
        progress
    }

    /// The numbers a phone or the Mac app shows. `catalog` supplies the total
    /// until the worker has counted it.
    pub fn snapshot(&self, db: &Path, catalog: &Path) -> Value {
        let mut total = self.total.load(Ordering::Relaxed);
        if total == 0 {
            total = catalog_count(catalog);
        }
        let rows = self.rows.load(Ordering::Relaxed);
        let fingerprinted = if total > 0 { rows.min(total) } else { rows };
        let complete = self.complete.load(Ordering::Relaxed);
        let percent = if complete {
            100
        } else {
            (fingerprinted * 100)
                .checked_div(total)
                .map_or(0, |p| p.min(99))
        };
        json!({
            "v": 1,
            "total": total,
            "fingerprinted": fingerprinted,
            "percent": percent,
            "complete": complete,
            "running": self.running.load(Ordering::Relaxed),
            "files_hashed": self.files_hashed.load(Ordering::Relaxed),
            "bytes_hashed": self.bytes_hashed.load(Ordering::Relaxed),
            "errors": self.errors.load(Ordering::Relaxed),
            "finished_ms": self.finished_ms.load(Ordering::Relaxed),
            "index_bytes": index_bytes(db),
            "updated_ms": now_ms(),
        })
    }
}

/// Size on disk of the index and its write-ahead log.
pub fn index_bytes(db: &Path) -> u64 {
    let mut total = fs::metadata(db).map(|meta| meta.len()).unwrap_or(0);
    for suffix in ["-wal", "-shm"] {
        let mut name = db.as_os_str().to_os_string();
        name.push(suffix);
        total += fs::metadata(PathBuf::from(name))
            .map(|meta| meta.len())
            .unwrap_or(0);
    }
    total
}

fn catalog_count(catalog: &Path) -> u64 {
    let Ok(file) = File::open(catalog) else {
        return 0;
    };
    let mut line = String::new();
    if BufReader::new(file).read_line(&mut line).is_err() {
        return 0;
    }
    serde_json::from_str::<Value>(&line)
        .ok()
        .and_then(|value| value.get("count").and_then(Value::as_u64))
        .unwrap_or(0)
}

fn open_read_only(db: &Path) -> Result<Connection, rusqlite::Error> {
    let conn = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_secs(2))?;
    Ok(conn)
}

fn is_sha_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn from_hex(text: &str) -> Option<[u8; 32]> {
    if !is_sha_hex(text) {
        return None;
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        *slot = (high * 16 + low) as u8;
    }
    Some(out)
}

/// The fingerprints in `shas` (lowercase hex) that the index holds. An absent or
/// unreadable index holds nothing.
pub fn lookup(db: &Path, shas: &[String]) -> HashSet<String> {
    let mut found = HashSet::new();
    if !db.is_file() {
        return found;
    }
    let Ok(conn) = open_read_only(db) else {
        return found;
    };
    let Ok(mut statement) = conn.prepare("SELECT 1 FROM files WHERE sha = ?1 LIMIT 1") else {
        return found;
    };
    for sha in shas {
        let Some(bytes) = from_hex(sha) else {
            continue;
        };
        if statement.exists(params![bytes.as_slice()]).unwrap_or(false) {
            found.insert(sha.clone());
        }
    }
    found
}

/// Rows in the index, or `None` when there is no readable index.
pub fn row_count(db: &Path) -> Option<u64> {
    let conn = open_read_only(db).ok()?;
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
        .ok()?;
    Some(rows.max(0) as u64)
}

/// Read-only access to the recorded SHA-256 of each library file. One
/// connection serves a whole scrub batch.
pub struct RecordedFingerprints {
    conn: Connection,
}

impl RecordedFingerprints {
    pub fn open(db: &Path) -> Option<Self> {
        open_read_only(db).ok().map(|conn| Self { conn })
    }

    /// The SHA-256 recorded for a library-relative path, as lowercase hex.
    /// `Ok(None)` means the index has no row for that path.
    pub fn get(&self, relative: &str) -> Result<Option<String>, String> {
        let sha: Option<Vec<u8>> = self
            .conn
            .prepare_cached("SELECT sha FROM files WHERE k = ?1")
            .map_err(|err| err.to_string())?
            .query_row(params![path_key(relative)], |row| row.get(0))
            .optional()
            .map_err(|err| err.to_string())?;
        let Some(sha) = sha else { return Ok(None) };
        if sha.len() != 32 {
            return Err(format!(
                "the recorded fingerprint for {relative} is not a SHA-256"
            ));
        }
        Ok(Some(sha.iter().map(|byte| format!("{byte:02x}")).collect()))
    }
}

pub struct Index {
    conn: Connection,
    rows: u64,
    in_transaction: bool,
    pending: u64,
    last_commit: Instant,
}

impl Index {
    /// Open or create the index. It refuses a path inside the library.
    pub fn open(db: &Path, library: &Path) -> Result<Self, String> {
        let dir = db.parent().ok_or("the index has no folder")?;
        let lib = crate::library_scan::library_identity(library);
        let data = crate::library_scan::library_identity(dir);
        // Windows paths separate folders with a backslash.
        if data == lib
            || data.starts_with(&format!("{lib}/"))
            || data.starts_with(&format!("{lib}\\"))
        {
            return Err(
                "Albumen keeps the fingerprint index in its data folder, outside the photo folder"
                    .to_string(),
            );
        }
        dest::create_dir_all(dir).map_err(|err| err.to_string())?;
        let conn = Connection::open(db).map_err(|err| err.to_string())?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|err| err.to_string())?;
        let _: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(|err| err.to_string())?;
        conn.execute_batch(
            "PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS files(
               k INTEGER PRIMARY KEY,
               size INTEGER NOT NULL,
               mtime INTEGER NOT NULL,
               sha BLOB NOT NULL
             );
             CREATE INDEX IF NOT EXISTS files_sha ON files(sha);
             CREATE TABLE IF NOT EXISTS meta(k TEXT PRIMARY KEY, v INTEGER NOT NULL);",
        )
        .map_err(|err| err.to_string())?;
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .map_err(|err| err.to_string())?;
        Ok(Self {
            conn,
            rows: rows.max(0) as u64,
            in_transaction: false,
            pending: 0,
            last_commit: Instant::now(),
        })
    }

    pub fn rows(&self) -> u64 {
        self.rows
    }

    pub fn get(&self, key: i64) -> Option<(i64, i64)> {
        self.conn
            .prepare_cached("SELECT size, mtime FROM files WHERE k = ?1")
            .ok()?
            .query_row(params![key], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .ok()
            .flatten()
    }

    /// Record one file. `relative` is the path inside the library.
    pub fn put(
        &mut self,
        relative: &str,
        size: i64,
        mtime: i64,
        sha: &[u8; 32],
    ) -> Result<(), String> {
        self.begin()?;
        let key = path_key(relative);
        if self.get(key).is_none() {
            self.rows += 1;
        }
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO files(k, size, mtime, sha) VALUES (?1, ?2, ?3, ?4)",
            )
            .and_then(|mut statement| statement.execute(params![key, size, mtime, sha.as_slice()]))
            .map_err(|err| err.to_string())?;
        self.pending += 1;
        if self.pending >= COMMIT_EVERY || self.last_commit.elapsed() >= COMMIT_INTERVAL {
            self.commit()?;
        }
        Ok(())
    }

    fn begin(&mut self) -> Result<(), String> {
        if !self.in_transaction {
            self.conn
                .execute_batch("BEGIN")
                .map_err(|err| err.to_string())?;
            self.in_transaction = true;
        }
        Ok(())
    }

    pub fn commit(&mut self) -> Result<(), String> {
        if self.in_transaction {
            self.conn
                .execute_batch("COMMIT")
                .map_err(|err| err.to_string())?;
            self.in_transaction = false;
        }
        self.pending = 0;
        self.last_commit = Instant::now();
        Ok(())
    }

    fn set_meta(&mut self, key: &str, value: i64) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO meta(k, v) VALUES (?1, ?2)",
                params![key, value],
            )
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// Delete rows whose key is not in `keep`. Returns how many left.
    fn prune_except(&mut self, keep: &HashSet<i64>) -> Result<u64, String> {
        self.commit()?;
        let mut stale: Vec<i64> = Vec::new();
        {
            let mut statement = self
                .conn
                .prepare("SELECT k FROM files")
                .map_err(|err| err.to_string())?;
            let rows = statement
                .query_map([], |row| row.get::<_, i64>(0))
                .map_err(|err| err.to_string())?;
            for row in rows.flatten() {
                if !keep.contains(&row) {
                    stale.push(row);
                }
            }
        }
        self.begin()?;
        for key in &stale {
            self.conn
                .execute("DELETE FROM files WHERE k = ?1", params![key])
                .map_err(|err| err.to_string())?;
        }
        self.commit()?;
        self.rows = self.rows.saturating_sub(stale.len() as u64);
        Ok(stale.len() as u64)
    }

    fn checkpoint(&self) {
        let _ = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    }
}

/// The 64-bit key for a library-relative path.
pub fn path_key(relative: &str) -> i64 {
    let digest = Sha256::digest(relative.as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    i64::from_be_bytes(bytes)
}

fn millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_millis() as i64,
        Err(err) => -(err.duration().as_millis() as i64),
    }
}

fn stamp(meta: &fs::Metadata) -> (i64, i64) {
    (meta.len() as i64, meta.modified().map(millis).unwrap_or(0))
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PassSummary {
    pub files: u64,
    pub hashed: u64,
    pub unchanged: u64,
    pub skipped: u64,
    pub errors: u64,
    pub pruned: u64,
    pub stopped: bool,
    /// The pass reached the end of a finished catalog.
    pub complete: bool,
}

/// Default read-rate cap in MB/s. Plenty to finish a big library in a day or
/// two and gentle enough to leave the drive free for browsing and editing.
const DEFAULT_MBPS: u64 = 100;

struct Pace {
    bytes_per_second: u64,
    started: Instant,
    bytes: u64,
}

impl Pace {
    fn from_env() -> Self {
        let mbps = std::env::var("ALBUMEN_FINGERPRINT_MBPS")
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_MBPS);
        Self {
            bytes_per_second: mbps * 1_000_000,
            started: Instant::now(),
            bytes: 0,
        }
    }

    fn after(&mut self, read: usize) {
        if self.bytes_per_second == 0 {
            return;
        }
        self.bytes += read as u64;
        let due = Duration::from_secs_f64(self.bytes as f64 / self.bytes_per_second as f64);
        let elapsed = self.started.elapsed();
        if due > elapsed {
            std::thread::sleep(due - elapsed);
        }
    }
}

enum Hashed {
    Done([u8; 32], u64),
    Stopped,
}

fn hash_file(
    file: &mut File,
    shutdown: &AtomicBool,
    pace: &mut Pace,
    buf: &mut [u8],
) -> std::io::Result<Hashed> {
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    loop {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(Hashed::Stopped);
        }
        let read = file.read(buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        total += read as u64;
        pace.after(read);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    Ok(Hashed::Done(digest, total))
}

/// Open a library file for reading only. A symlink or a path that leaves the
/// library is skipped, never followed.
fn open_for_read(
    root: &Path,
    relative: &str,
) -> Result<Option<(File, fs::Metadata)>, std::io::Error> {
    if crate::library_file::relative_rejected(relative) {
        return Ok(None);
    }
    let mut path = root.to_path_buf();
    for part in relative.split(['/', '\\']) {
        path.push(part);
    }
    let link = fs::symlink_metadata(&path)?;
    if link.file_type().is_symlink() || !link.is_file() {
        return Ok(None);
    }
    let file = File::open(&path)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // Read once, do not fill the page cache with a library-sized scan.
        unsafe {
            libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1);
        }
    }
    let meta = file.metadata()?;
    Ok(Some((file, meta)))
}

fn stat_only(root: &Path, relative: &str) -> Result<Option<(i64, i64)>, std::io::Error> {
    if crate::library_file::relative_rejected(relative) {
        return Ok(None);
    }
    let mut path = root.to_path_buf();
    for part in relative.split(['/', '\\']) {
        path.push(part);
    }
    let meta = fs::symlink_metadata(&path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(None);
    }
    Ok(Some(stamp(&meta)))
}

/// One pass over the catalog. New and changed files are read; a file whose
/// size and modified time match its row is not.
///
/// `stop_after_hashes` ends the pass early. Tests use it to stand in for a quit.
pub fn run_pass(
    index: &mut Index,
    library: &Path,
    catalog: &Path,
    progress: &Progress,
    shutdown: &AtomicBool,
    stop_after_hashes: Option<u64>,
) -> Result<PassSummary, String> {
    let root = SourceRoot::open(library).map_err(|err| err.to_string())?;
    let root = root.canonical().to_path_buf();
    let file = File::open(catalog).map_err(|err| format!("catalog: {err}"))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|err| format!("catalog: {err}"))?;
    let header: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
    let catalog_final = header
        .get("complete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let counted = header.get("count").and_then(Value::as_u64).unwrap_or(0);
    progress.total.store(counted, Ordering::Relaxed);
    progress.done.store(0, Ordering::Relaxed);
    progress.rows.store(index.rows(), Ordering::Relaxed);
    progress.running.store(true, Ordering::Relaxed);

    let mut summary = PassSummary::default();
    let mut seen: HashSet<i64> = HashSet::with_capacity(counted as usize);
    let mut buf = vec![0u8; READ_CHUNK];
    let mut pace = Pace::from_env();
    let mut last_status = Instant::now();
    // Phase one looks at every file without reading it. Phase two reads the
    // files that are new or changed, smallest first.
    let mut todo: Vec<(i64, String)> = Vec::new();
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|err| format!("catalog: {err}"))?;
        if read == 0 {
            break;
        }
        if shutdown.load(Ordering::Relaxed) {
            summary.stopped = true;
            break;
        }
        let Ok(row) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(relative) = row.get("path").and_then(Value::as_str) else {
            continue;
        };
        summary.files += 1;
        let key = path_key(relative);
        seen.insert(key);
        let done = progress.done.fetch_add(1, Ordering::Relaxed) + 1;
        if done > progress.total.load(Ordering::Relaxed) {
            progress.total.store(done, Ordering::Relaxed);
        }
        match stat_only(&root, relative) {
            Ok(Some(current)) => {
                if index.get(key) == Some(current) {
                    summary.unchanged += 1;
                } else {
                    todo.push((current.0, relative.to_string()));
                }
            }
            Ok(None) => summary.skipped += 1,
            Err(_) => {
                summary.errors += 1;
                progress.errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    todo.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (_, relative) in &todo {
        if summary.stopped {
            break;
        }
        if shutdown.load(Ordering::Relaxed) {
            summary.stopped = true;
            break;
        }
        let relative = relative.as_str();
        let opened = match open_for_read(&root, relative) {
            Ok(Some(opened)) => opened,
            Ok(None) => {
                summary.skipped += 1;
                continue;
            }
            Err(_) => {
                summary.errors += 1;
                progress.errors.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        let (mut handle, meta) = opened;
        let (size, mtime) = stamp(&meta);
        match hash_file(&mut handle, shutdown, &mut pace, &mut buf) {
            Ok(Hashed::Done(sha, bytes)) => {
                index.put(relative, size, mtime, &sha)?;
                summary.hashed += 1;
                progress.files_hashed.fetch_add(1, Ordering::Relaxed);
                progress.bytes_hashed.fetch_add(bytes, Ordering::Relaxed);
                progress.rows.store(index.rows(), Ordering::Relaxed);
            }
            Ok(Hashed::Stopped) => {
                summary.stopped = true;
                break;
            }
            Err(_) => {
                summary.errors += 1;
                progress.errors.fetch_add(1, Ordering::Relaxed);
            }
        }
        if stop_after_hashes.is_some_and(|limit| summary.hashed >= limit) {
            summary.stopped = true;
            break;
        }
        if last_status.elapsed() >= STATUS_INTERVAL {
            last_status = Instant::now();
            progress.rows.store(index.rows(), Ordering::Relaxed);
        }
    }
    index.commit()?;
    progress.rows.store(index.rows(), Ordering::Relaxed);
    if !summary.stopped && catalog_final && root.is_dir() {
        summary.pruned = index.prune_except(&seen)?;
        index.set_meta("complete_ms", now_ms() as i64)?;
        index.commit()?;
        index.checkpoint();
        summary.complete = true;
        progress.complete.store(true, Ordering::Relaxed);
        progress.finished_ms.store(now_ms(), Ordering::Relaxed);
        progress.rows.store(index.rows(), Ordering::Relaxed);
    }
    progress.running.store(false, Ordering::Relaxed);
    Ok(summary)
}

fn write_status(path: &Path, value: &Value) {
    let Some(parent) = path.parent() else {
        return;
    };
    if dest::create_dir_all(parent).is_err() {
        return;
    }
    let partial = path.with_extension(format!("partial-{}", std::process::id()));
    let Ok(mut file) = dest::create_file(&partial) else {
        return;
    };
    let wrote = file.write_all(value.to_string().as_bytes()).is_ok();
    drop(file);
    if wrote {
        let _ = dest::rename(&partial, path);
    } else {
        dest::remove_file_best_effort(&partial);
    }
}

/// Lower this thread's priority so the index never competes with browsing.
pub fn lower_thread_priority() {
    if std::env::var("ALBUMEN_FINGERPRINT_NICE").is_ok_and(|text| text.trim() == "0") {
        return;
    }
    #[cfg(target_os = "macos")]
    unsafe {
        // Utility QoS and the utility disk class: below anything the person is
        // doing, yielding the disk when something else wants it, but not
        // starved the way the background class is.
        extern "C" {
            fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
            fn setiopolicy_np(iotype: i32, scope: i32, policy: i32) -> i32;
        }
        const QOS_CLASS_UTILITY: u32 = 0x11;
        const IOPOL_TYPE_DISK: i32 = 0;
        const IOPOL_SCOPE_THREAD: i32 = 2;
        const IOPOL_UTILITY: i32 = 4;
        pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0);
        setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, IOPOL_UTILITY);
    }
    #[cfg(target_os = "linux")]
    unsafe {
        // On Linux a nice value belongs to the calling thread when who is 0.
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
    }
    #[cfg(windows)]
    unsafe {
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(thread: isize, priority: i32) -> i32;
        }
        const THREAD_MODE_BACKGROUND_BEGIN: i32 = 0x0001_0000;
        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

fn catalog_stamp(catalog: &Path) -> Option<(u64, SystemTime, u64)> {
    let meta = fs::metadata(catalog).ok()?;
    Some((
        meta.len(),
        meta.modified().ok()?,
        crate::organize::file_id(&meta),
    ))
}

/// Run passes until `shutdown`. Waits for the catalog, indexes it, then looks
/// again when the catalog changed or after a few hours.
pub fn run_loop(
    library: &Path,
    home: &Path,
    catalog: &Path,
    progress: &Progress,
    shutdown: &AtomicBool,
) {
    lower_thread_priority();
    let db = db_path(home, library);
    let status = status_path(home);
    let sleep = |seconds: u64| {
        let until = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < until && !shutdown.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(250));
        }
    };
    let mut index = match Index::open(&db, library) {
        Ok(index) => index,
        Err(err) => {
            eprintln!("albumen fingerprint: {err}");
            return;
        }
    };
    progress.rows.store(index.rows(), Ordering::Relaxed);
    let mut last_pass: Option<Instant> = None;
    let mut last_stamp: Option<(u64, SystemTime, u64)> = None;
    while !shutdown.load(Ordering::Relaxed) {
        let current = catalog_stamp(catalog);
        let due = match (last_pass, current.as_ref()) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(at), Some(now)) => {
                let changed = last_stamp.as_ref() != Some(now);
                (changed && at.elapsed() >= REPASS_MIN_GAP) || at.elapsed() >= REPASS_AFTER
            }
        };
        if !due {
            write_status(&status, &progress.snapshot(&db, catalog));
            sleep(15);
            continue;
        }
        last_stamp = current;
        let ticking = AtomicBool::new(true);
        let writer = std::thread::scope(|scope| {
            let ticker = scope.spawn(|| {
                while ticking.load(Ordering::Relaxed) {
                    write_status(&status, &progress.snapshot(&db, catalog));
                    let until = Instant::now() + STATUS_INTERVAL;
                    while Instant::now() < until && ticking.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            });
            let result = run_pass(&mut index, library, catalog, progress, shutdown, None);
            progress.running.store(false, Ordering::Relaxed);
            ticking.store(false, Ordering::Relaxed);
            let _ = ticker.join();
            result
        });
        write_status(&status, &progress.snapshot(&db, catalog));
        last_pass = Some(Instant::now());
        // A pass over a catalog that is still being walked runs again soon.
        if matches!(&writer, Ok(summary) if !summary.complete && !summary.stopped) {
            last_pass = last_pass.map(|at| at - REPASS_MIN_GAP + Duration::from_secs(60));
            last_stamp = None;
        }
    }
    write_status(&status, &progress.snapshot(&db, catalog));
}
