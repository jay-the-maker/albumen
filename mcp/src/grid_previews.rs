// SPDX-License-Identifier: Apache-2.0

//! Small grid previews, built once and kept in Albumen's data folder.
//!
//! A phone that browses a large library needs a tiny picture of every photo,
//! and it needs them without the Mac reading the originals again each time.
//! This module makes one small JPEG per photo (about 200 pixels on the long
//! edge), names the file by the hash of its bytes, and records which photo it
//! belongs to in a small index. The index gives every row a sequence number, so
//! a phone can ask for "everything after the last one I have" and carry on from
//! where it stopped.
//!
//! Where things live, all under the data folder (never in the library, never
//! on the archive drive):
//!
//! - `previews/grid/<first two hex>/<hash>.jpg` the preview, named by content
//! - `previews/grid.sqlite` the index: photo path, the catalog's modification
//!   time for it, the hash, and a sequence number
//!
//! The originals are opened read-only, once each, by a background worker at low
//! priority. A photo that cannot be decoded here is recorded as skipped for its
//! current modification time, so it is not tried again until it changes.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use albumen_ingest::{dest, SourceRoot};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Shortest edge of a grid preview, in pixels.
/// A 3-across tile on a 3x phone is about 426 pixels, and a 2-across event card
/// is about 579 pixels. 640 covers both, and stays far smaller than a screen preview.
pub const GRID_SHORT_EDGE: u32 = 640;
/// Longest edge used only when a tool can bound the long edge but not the short one.
pub const GRID_EDGE: u32 = GRID_SHORT_EDGE;
/// JPEG quality of a grid preview.
pub const GRID_QUALITY: u8 = 70;
/// One pack stops after about this many bytes of previews.
pub const MAX_PACK_BYTES: usize = 6 * 1024 * 1024;
/// One pack holds at most this many previews.
pub const MAX_PACK_ITEMS: usize = 2000;
/// Originals larger than this are not decoded in memory.
const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;

/// One preview as the index knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub seq: i64,
    pub path: String,
    pub hash: String,
    pub bytes: i64,
    pub width: i64,
    pub height: i64,
}

/// How far the builder has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub built: u64,
    pub skipped: u64,
    pub target: u64,
    pub bytes: u64,
    pub last_seq: i64,
}

impl Status {
    pub fn to_json(self) -> Value {
        json!({
            "built": self.built,
            "skipped": self.skipped,
            "target": self.target,
            "bytes": self.bytes,
            "cursor": self.last_seq,
            "complete": self.target > 0 && self.built + self.skipped >= self.target,
        })
    }
}

/// The preview index and the folder of previews.
pub struct Store {
    root: PathBuf,
    conn: Mutex<Connection>,
}

impl Store {
    /// Opens (and creates) the store under `home`, the Albumen data folder.
    pub fn open(home: &Path) -> Result<Store, String> {
        let root = home.join("previews");
        dest::create_dir_all(&root.join("grid")).map_err(|err| err.to_string())?;
        let conn = Connection::open(root.join("grid.sqlite")).map_err(|err| err.to_string())?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        let _ = conn.busy_timeout(Duration::from_secs(10));
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS grid (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                path TEXT NOT NULL UNIQUE,
                src_mtime INTEGER NOT NULL,
                hash TEXT NOT NULL,
                bytes INTEGER NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS skipped (
                path TEXT PRIMARY KEY,
                src_mtime INTEGER NOT NULL,
                reason TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);",
        )
        .map_err(|err| err.to_string())?;
        let _ = conn.execute(
            "ALTER TABLE grid ADD COLUMN built_short INTEGER NOT NULL DEFAULT 200",
            [],
        );
        Ok(Store {
            root,
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn blob_path(&self, hash: &str) -> PathBuf {
        let prefix: String = hash.chars().take(2).collect();
        self.root
            .join("grid")
            .join(prefix)
            .join(format!("{hash}.jpg"))
    }

    /// Saves `jpeg` as the preview of `path` as it was at `src_mtime`. A changed photo
    /// gets a new sequence number, so a phone that already has the old preview
    /// is told about the new one.
    pub fn put(
        &self,
        path: &str,
        src_mtime: i64,
        jpeg: &[u8],
        width: u32,
        height: u32,
    ) -> Result<String, String> {
        let hash = content_hash(jpeg);
        let blob = self.blob_path(&hash);
        if !blob.is_file() {
            write_blob(&blob, jpeg)?;
        }
        let mut conn = self.conn();
        let tx = conn.transaction().map_err(|err| err.to_string())?;
        tx.execute("DELETE FROM grid WHERE path = ?1", params![path])
            .map_err(|err| err.to_string())?;
        tx.execute("DELETE FROM skipped WHERE path = ?1", params![path])
            .map_err(|err| err.to_string())?;
        tx.execute(
            "INSERT INTO grid (path, src_mtime, hash, bytes, width, height, built_short) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![path, src_mtime, hash, jpeg.len() as i64, width as i64, height as i64, GRID_SHORT_EDGE as i64],
        )
        .map_err(|err| err.to_string())?;
        tx.commit().map_err(|err| err.to_string())?;
        Ok(hash)
    }

    /// Remembers that `path` could not be previewed at `src_mtime`.
    pub fn skip(&self, path: &str, src_mtime: i64, reason: &str) {
        let conn = self.conn();
        let _ = conn.execute(
            "INSERT INTO skipped (path, src_mtime, reason) VALUES (?1, ?2, ?3)
             ON CONFLICT(path) DO UPDATE SET src_mtime = excluded.src_mtime, reason = excluded.reason",
            params![path, src_mtime, reason],
        );
    }

    /// Photo path -> catalog modification time, for every preview or skip.
    pub fn known(&self) -> HashMap<String, i64> {
        let conn = self.conn();
        let mut known = HashMap::new();
        for table in ["grid", "skipped"] {
            let sql = if table == "grid" {
                "SELECT path, src_mtime, built_short FROM grid".to_string()
            } else {
                format!("SELECT path, src_mtime, {GRID_SHORT_EDGE} FROM {table}")
            };
            let Ok(mut stmt) = conn.prepare(&sql) else {
                continue;
            };
            let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            }) else {
                continue;
            };
            for row in rows.flatten() {
                if table == "grid" && row.2 < GRID_SHORT_EDGE as i64 {
                    continue;
                }
                known.insert(row.0, row.1);
            }
        }
        known
    }

    /// Whether `path` is recorded as skipped.
    pub fn is_skipped(&self, path: &str) -> bool {
        let conn = self.conn();
        conn.query_row(
            "SELECT 1 FROM skipped WHERE path = ?1",
            params![path],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some()
    }

    /// A few skipped photos with the reason, for diagnosing a library.
    pub fn skipped_sample(&self, limit: usize) -> Vec<(String, String)> {
        let conn = self.conn();
        let Ok(mut stmt) = conn.prepare("SELECT path, reason FROM skipped LIMIT ?1") else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![limit as i64], |row| Ok((row.get(0)?, row.get(1)?)))
        else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    pub fn set_target(&self, target: u64) {
        let conn = self.conn();
        let _ = conn.execute(
            "INSERT INTO meta (key, value) VALUES ('target', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![target as i64],
        );
    }

    pub fn status(&self) -> Status {
        let conn = self.conn();
        let one = |sql: &str| -> i64 {
            conn.query_row(sql, [], |row| row.get::<_, Option<i64>>(0))
                .ok()
                .flatten()
                .unwrap_or(0)
        };
        Status {
            built: one("SELECT COUNT(*) FROM grid") as u64,
            skipped: one("SELECT COUNT(*) FROM skipped") as u64,
            target: one("SELECT value FROM meta WHERE key = 'target'") as u64,
            bytes: one("SELECT SUM(bytes) FROM grid") as u64,
            last_seq: one("SELECT MAX(seq) FROM grid"),
        }
    }

    /// Up to `limit` previews with a sequence number above `after`, oldest first.
    pub fn entries_after(&self, after: i64, limit: usize) -> Vec<Entry> {
        let conn = self.conn();
        let Ok(mut stmt) = conn.prepare(
            "SELECT seq, path, hash, bytes, width, height FROM grid WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let rows = stmt.query_map(params![after, limit as i64], |row| {
            Ok(Entry {
                seq: row.get(0)?,
                path: row.get(1)?,
                hash: row.get(2)?,
                bytes: row.get(3)?,
                width: row.get(4)?,
                height: row.get(5)?,
            })
        });
        match rows {
            Ok(rows) => rows.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn entry_for(&self, path: &str) -> Option<Entry> {
        let conn = self.conn();
        conn.query_row(
            "SELECT seq, path, hash, bytes, width, height FROM grid WHERE path = ?1",
            params![path],
            |row| {
                Ok(Entry {
                    seq: row.get(0)?,
                    path: row.get(1)?,
                    hash: row.get(2)?,
                    bytes: row.get(3)?,
                    width: row.get(4)?,
                    height: row.get(5)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    /// The bytes of one preview, if the index and the file both have it.
    pub fn read_blob(&self, hash: &str) -> Option<Vec<u8>> {
        if hash.is_empty() || !hash.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return None;
        }
        std::fs::read(self.blob_path(hash)).ok()
    }

    /// One response for a phone: the previews after `after`, each as a JSON line
    /// followed by its bytes and a newline. Returns the body, the sequence
    /// number to ask from next, and whether nothing is left after it.
    pub fn pack(&self, after: i64, limit: usize) -> (Vec<u8>, i64, bool) {
        let limit = limit.clamp(1, MAX_PACK_ITEMS);
        let entries = self.entries_after(after, limit + 1);
        let more_after_page = entries.len() > limit;
        let mut body = Vec::new();
        let mut cursor = after;
        let mut taken = 0usize;
        let mut stopped_early = false;
        for entry in entries.iter().take(limit) {
            if taken > 0 && body.len() + entry.bytes as usize > MAX_PACK_BYTES {
                stopped_early = true;
                break;
            }
            cursor = entry.seq;
            let Some(bytes) = self.read_blob(&entry.hash) else {
                continue;
            };
            let head = json!({
                "seq": entry.seq,
                "path": entry.path,
                "hash": entry.hash,
                "bytes": bytes.len(),
                "w": entry.width,
                "h": entry.height,
            });
            body.extend_from_slice(head.to_string().as_bytes());
            body.push(b'\n');
            body.extend_from_slice(&bytes);
            body.push(b'\n');
            taken += 1;
        }
        let done = !more_after_page && !stopped_early;
        (body, cursor, done)
    }

    /// Drops previews of photos that are no longer in the catalog.
    pub fn prune(&self, live: &HashSet<String>) -> usize {
        let stale: Vec<(String, String)> = {
            let conn = self.conn();
            let Ok(mut stmt) = conn.prepare("SELECT path, hash FROM grid") else {
                return 0;
            };
            let Ok(rows) = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) else {
                return 0;
            };
            rows.flatten()
                .filter(|(path, _)| !live.contains(path))
                .collect()
        };
        for (path, hash) in &stale {
            let still_used = {
                let conn = self.conn();
                let _ = conn.execute("DELETE FROM grid WHERE path = ?1", params![path]);
                conn.query_row(
                    "SELECT COUNT(*) FROM grid WHERE hash = ?1",
                    params![hash],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or(1)
                    > 0
            };
            if !still_used {
                dest::remove_file_best_effort(&self.blob_path(hash));
            }
        }
        let skipped: Vec<String> = {
            let conn = self.conn();
            let Ok(mut stmt) = conn.prepare("SELECT path FROM skipped") else {
                return stale.len();
            };
            let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) else {
                return stale.len();
            };
            rows.flatten().filter(|path| !live.contains(path)).collect()
        };
        for path in skipped {
            let conn = self.conn();
            let _ = conn.execute("DELETE FROM skipped WHERE path = ?1", params![path]);
        }
        stale.len()
    }
}

fn write_blob(file: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    static PARTIAL: AtomicU64 = AtomicU64::new(0);
    let partial = file.with_extension(format!(
        "jpg.partial-{}-{}",
        std::process::id(),
        PARTIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let mut handle = dest::create_file(&partial).map_err(|err| err.to_string())?;
    handle
        .write_all(bytes)
        .map_err(|err| format!("write preview: {err}"))?;
    drop(handle);
    dest::rename(&partial, file).map_err(|err| err.to_string())
}

/// 128 bits of SHA-256, as 32 hex characters.
pub fn content_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Scales a JPEG to the grid size, turns it upright, and encodes it again.
pub fn encode_grid(original: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let reader = ImageReader::with_format(Cursor::new(original), ImageFormat::Jpeg);
    let mut decoder = reader.into_decoder().map_err(|err| err.to_string())?;
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    encode_image(&image)
}

fn scale_short_edge(image: &DynamicImage, short: u32) -> DynamicImage {
    let width = image.width().max(1);
    let height = image.height().max(1);
    let current = width.min(height);
    if current <= short {
        return image.clone();
    }
    let scale = short as f64 / current as f64;
    let next_w = ((width as f64) * scale).round().max(1.0) as u32;
    let next_h = ((height as f64) * scale).round().max(1.0) as u32;
    image.resize_exact(next_w, next_h, image::imageops::FilterType::Triangle)
}

fn encode_image(image: &DynamicImage) -> Result<(Vec<u8>, u32, u32), String> {
    let scaled = scale_short_edge(image, GRID_SHORT_EDGE).to_rgb8();
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, GRID_QUALITY)
        .encode_image(&scaled)
        .map_err(|err| err.to_string())?;
    Ok((bytes, scaled.width(), scaled.height()))
}

const IMAGE_EXTENSIONS: &[&str] = &[
    "heic", "heif", "png", "tif", "tiff", "gif", "bmp", "webp", "dng", "cr2", "cr3", "nef", "arw",
    "orf", "rw2", "raf",
];
const VIDEO_EXTENSIONS: &[&str] = &[
    "mov", "mp4", "m4v", "avi", "mkv", "mts", "m2ts", "3gp", "wmv", "mpg", "mpeg",
];

fn extension(path: &str) -> String {
    path.rsplit('.')
        .next()
        .filter(|ext| ext.len() <= 5 && !ext.contains('/'))
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Hard limit for one external thumbnail tool. A stuck qlmanage, sips, or ffmpeg is killed.
const TOOL_TIMEOUT: Duration = Duration::from_secs(20);

fn run_with_timeout(command: &mut Command, timeout: Duration) -> Option<std::process::Output> {
    use std::process::Stdio;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().ok()?;
    #[cfg(unix)]
    let group = child.id();
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let output = child.wait_with_output().ok();
                // qlmanage can exit and leave a helper behind in the same process group.
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(group as i32), libc::SIGKILL);
                }
                return output;
            }
            Ok(None) => {
                if started.elapsed() >= timeout {
                    #[cfg(unix)]
                    unsafe {
                        libc::kill(-(group as i32), libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => {
                let _ = child.kill();
                return None;
            }
        }
    }
}

fn find_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    for fixed in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        dirs.push(PathBuf::from(fixed));
    }
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

type RenderedPreview = (Vec<u8>, u32, u32);

/// Makes a preview with a tool the computer already has. The original is only
/// read. Returns None when this computer has no way to decode it.
fn render_external(
    file: &Path,
    relative: &str,
    scratch: &Path,
    id: u64,
) -> Option<Result<RenderedPreview, String>> {
    let ext = extension(relative);
    let out = scratch.join(format!("{id}.jpg"));
    let edge = (GRID_SHORT_EDGE * 2).to_string();
    let quality = GRID_QUALITY.to_string();
    let made = if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        if let Some(sips) = find_tool("sips") {
            run_with_timeout(
                Command::new(sips)
                    .args([
                        "-Z",
                        &edge,
                        "-s",
                        "format",
                        "jpeg",
                        "-s",
                        "formatOptions",
                        &quality,
                    ])
                    .arg(file)
                    .arg("--out")
                    .arg(&out),
                TOOL_TIMEOUT,
            )
            .is_some_and(|output| output.status.success() && out.is_file())
        } else {
            let ffmpeg = find_tool("ffmpeg")?;
            let filter = format!(
                "scale='if(gt(iw,ih),-2,{GRID_SHORT_EDGE})':'if(gt(iw,ih),{GRID_SHORT_EDGE},-2)'"
            );
            run_with_timeout(
                Command::new(&ffmpeg)
                    .args(["-nostdin", "-v", "error", "-y", "-i"])
                    .arg(file)
                    .args(["-frames:v", "1", "-vf", &filter, "-q:v", "5"])
                    .arg(&out),
                TOOL_TIMEOUT,
            )
            .is_some_and(|output| output.status.success() && out.is_file())
        }
    } else if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        let ffmpeg = find_tool("ffmpeg");
        let ffmpeg_ok = ffmpeg.is_some_and(|ffmpeg| {
            let filter = format!(
                "scale='if(gt(iw,ih),-2,{GRID_SHORT_EDGE})':'if(gt(iw,ih),{GRID_SHORT_EDGE},-2)'"
            );
            ["1", "0"].iter().any(|start| {
                run_with_timeout(
                    Command::new(&ffmpeg)
                        .args(["-nostdin", "-v", "error", "-y", "-ss", start, "-i"])
                        .arg(file)
                        .args(["-frames:v", "1", "-vf", &filter, "-q:v", "5"])
                        .arg(&out),
                    TOOL_TIMEOUT,
                )
                .is_some_and(|output| output.status.success() && out.is_file())
            })
        });
        if ffmpeg_ok {
            true
        } else {
            quicklook_video(file, scratch, id, &out, &edge, &quality)
        }
    } else {
        return None;
    };
    if !made {
        dest::remove_file_best_effort(&out);
        return Some(Err("this computer could not decode it".to_string()));
    }
    let bytes = std::fs::read(&out).ok();
    dest::remove_file_best_effort(&out);
    let bytes = bytes?;
    let (width, height) = ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Jpeg)
        .into_dimensions()
        .ok()?;
    Some(Ok((bytes, width, height)))
}

fn quicklook_video(
    file: &Path,
    scratch: &Path,
    id: u64,
    out: &Path,
    edge: &str,
    quality: &str,
) -> bool {
    let (Some(qlmanage), Some(sips)) = (find_tool("qlmanage"), find_tool("sips")) else {
        return false;
    };
    let dir = scratch.join(format!("ql{id}"));
    if dest::create_dir_all(&dir).is_err() {
        return false;
    }
    let ran = run_with_timeout(
        Command::new(qlmanage)
            .args(["-t", "-s", edge, "-o"])
            .arg(&dir)
            .arg(file),
        TOOL_TIMEOUT,
    )
    .is_some_and(|output| output.status.success());
    let mut ok = false;
    if ran {
        if let Ok(read) = std::fs::read_dir(&dir) {
            if let Some(item) = read.flatten().next() {
                let png = item.path();
                ok = run_with_timeout(
                    Command::new(&sips)
                        .args(["-s", "format", "jpeg", "-s", "formatOptions", quality])
                        .arg(&png)
                        .arg("--out")
                        .arg(out),
                    TOOL_TIMEOUT,
                )
                .is_some_and(|output| output.status.success());
                dest::remove_file_best_effort(&png);
            }
        }
    }
    let _ = dest::remove_dir(&dir);
    ok
}

/// One photo that needs a preview.
#[derive(Clone, Debug)]
struct Job {
    path: String,
    mtime: i64,
}

fn catalog_rows(catalog: &Path) -> (Vec<Job>, HashSet<String>, bool) {
    let mut jobs = Vec::new();
    let mut live = HashSet::new();
    let mut complete = false;
    let Ok(file) = std::fs::File::open(catalog) else {
        return (jobs, live, false);
    };
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let Ok(line) = line else { continue };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if index == 0 && value.get("path").is_none() {
            complete = value
                .get("complete")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            continue;
        }
        let Some(path) = value.get("path").and_then(Value::as_str) else {
            continue;
        };
        if crate::library_file::relative_rejected(path) {
            continue;
        }
        let mtime = value.get("mtime").and_then(Value::as_i64).unwrap_or(0);
        live.insert(path.to_string());
        jobs.push(Job {
            path: path.to_string(),
            mtime,
        });
    }
    (jobs, live, complete)
}

/// Makes the preview of one photo. The original is read, never changed.
fn build_one(
    root: &SourceRoot,
    store: &Store,
    scratch: &Path,
    id: u64,
    job: &Job,
) -> Result<(), String> {
    let mut path = root.canonical().to_path_buf();
    for part in job.path.split('/') {
        path.push(part);
    }
    let meta = root
        .metadata_nofollow(&path)
        .map_err(|err| err.to_string())?;
    if !meta.is_file() {
        return Err("not a file".to_string());
    }
    let ext = extension(&job.path);
    let is_jpeg = matches!(ext.as_str(), "jpg" | "jpeg" | "jpe");
    let made = if is_jpeg {
        if meta.len() > MAX_DECODE_BYTES {
            return Err("too large to preview here".to_string());
        }
        let mut original = Vec::with_capacity(meta.len() as usize);
        root.open_read(&path)
            .map_err(|err| err.to_string())?
            .read_to_end(&mut original)
            .map_err(|err| err.to_string())?;
        encode_grid(&original)?
    } else {
        match render_external(&path, &job.path, scratch, id) {
            Some(result) => result?,
            None => return Err("no way to preview this kind of file here".to_string()),
        }
    };
    store.put(&job.path, job.mtime, &made.0, made.1, made.2)?;
    Ok(())
}

/// What a scrub found for one photo's grid preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewHealth {
    /// The preview file is present and matches its recorded content hash.
    Healthy,
    /// The photo is recorded as one that cannot be previewed here.
    Skipped,
    /// No preview has been recorded for this photo yet.
    Absent,
    /// The preview file is missing.
    Missing,
    /// The preview file is present but its bytes do not match the record.
    Corrupt,
}

/// Checks one photo's grid preview without writing anything.
pub fn preview_health(store: &Store, relative: &str) -> PreviewHealth {
    if let Some(entry) = store.entry_for(relative) {
        let Ok(bytes) = std::fs::read(store.blob_path(&entry.hash)) else {
            return PreviewHealth::Missing;
        };
        if content_hash(&bytes) == entry.hash {
            PreviewHealth::Healthy
        } else {
            PreviewHealth::Corrupt
        }
    } else if store.is_skipped(relative) {
        PreviewHealth::Skipped
    } else {
        PreviewHealth::Absent
    }
}

/// Builds one photo's grid preview again from the original, which is only
/// read, and stores it in the data folder. A preview file whose bytes no
/// longer match its name is replaced.
pub fn rebuild_preview(
    library: &Path,
    home: &Path,
    store: &Store,
    relative: &str,
    mtime: i64,
) -> Result<(), String> {
    let root = SourceRoot::open(library).map_err(|err| err.to_string())?;
    root.refuse_inside(home)
        .map_err(|_| "the data folder is inside the library".to_string())?;
    let scratch = home.join("previews").join("tmp");
    dest::create_dir_all(&scratch).map_err(|err| err.to_string())?;
    let job = Job {
        path: relative.to_string(),
        mtime,
    };
    let id = PREVIEW_REBUILD_ID.fetch_add(1, Ordering::Relaxed);
    build_one(&root, store, &scratch, id, &job)?;
    if let Some(entry) = store.entry_for(relative) {
        let blob = store.blob_path(&entry.hash);
        let intact = std::fs::read(&blob)
            .map(|bytes| content_hash(&bytes) == entry.hash)
            .unwrap_or(false);
        if !intact {
            // Build the bytes again and replace the damaged preview file.
            let made = render_preview(&root, &scratch, id, relative)?;
            if content_hash(&made.0) == entry.hash {
                replace_blob(&blob, &made.0)?;
            }
        }
    }
    Ok(())
}

static PREVIEW_REBUILD_ID: AtomicU64 = AtomicU64::new(1 << 40);

fn render_preview(
    root: &SourceRoot,
    scratch: &Path,
    id: u64,
    relative: &str,
) -> Result<(Vec<u8>, u32, u32), String> {
    let mut path = root.canonical().to_path_buf();
    for part in relative.split('/') {
        path.push(part);
    }
    let meta = root
        .metadata_nofollow(&path)
        .map_err(|err| err.to_string())?;
    let ext = extension(relative);
    if matches!(ext.as_str(), "jpg" | "jpeg" | "jpe") {
        if meta.len() > MAX_DECODE_BYTES {
            return Err("too large to preview here".to_string());
        }
        let mut original = Vec::with_capacity(meta.len() as usize);
        root.open_read(&path)
            .map_err(|err| err.to_string())?
            .read_to_end(&mut original)
            .map_err(|err| err.to_string())?;
        encode_grid(&original)
    } else {
        match render_external(&path, relative, scratch, id) {
            Some(result) => result,
            None => Err("no way to preview this kind of file here".to_string()),
        }
    }
}

fn replace_blob(file: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let partial = file.with_extension(format!("jpg.scrub-{}", std::process::id()));
    let mut handle = dest::create_file(&partial).map_err(|err| err.to_string())?;
    handle
        .write_all(bytes)
        .map_err(|err| format!("write preview: {err}"))?;
    drop(handle);
    dest::rename(&partial, file).map_err(|err| err.to_string())
}

/// The screen preview file for `relative` in the data folder.
pub fn screen_preview_file(home: &Path, relative: &str) -> PathBuf {
    screen_file(home, relative)
}

/// Counters the builder shares with the server.
#[derive(Default)]
pub struct Progress {
    pub built_this_run: AtomicU64,
}

/// One pass: every catalog photo without a current preview gets one.
pub fn run_pass(
    library: &Path,
    home: &Path,
    catalog: &Path,
    threads: usize,
    shutdown: &AtomicBool,
    progress: &Progress,
) -> Result<Status, String> {
    let store = Arc::new(Store::open(home)?);
    let root = Arc::new(SourceRoot::open(library).map_err(|err| err.to_string())?);
    root.refuse_inside(home)
        .map_err(|_| "the data folder is inside the library".to_string())?;
    let (jobs, live, complete) = catalog_rows(catalog);
    store.set_target(jobs.len() as u64);
    let known = store.known();
    let todo: Vec<Job> = jobs
        .into_iter()
        .filter(|job| known.get(&job.path) != Some(&job.mtime))
        .collect();
    drop(known);
    let scratch = home.join("previews").join("tmp");
    dest::create_dir_all(&scratch).map_err(|err| err.to_string())?;
    let queue = Arc::new(Mutex::new(todo.into_iter()));
    let counter = Arc::new(AtomicU64::new(0));
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            let queue = Arc::clone(&queue);
            let store = Arc::clone(&store);
            let root = Arc::clone(&root);
            let counter = Arc::clone(&counter);
            let scratch = scratch.clone();
            scope.spawn(move || {
                crate::fingerprint::lower_thread_priority();
                loop {
                    if shutdown.load(Ordering::Relaxed) {
                        return;
                    }
                    let job = {
                        let mut guard = queue.lock().unwrap_or_else(|err| err.into_inner());
                        guard.next()
                    };
                    let Some(job) = job else { return };
                    let id = counter.fetch_add(1, Ordering::Relaxed);
                    match build_one(&root, &store, &scratch, id, &job) {
                        Ok(()) => {
                            progress.built_this_run.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(reason) => store.skip(&job.path, job.mtime, &reason),
                    }
                }
            });
        }
    });
    if complete && !shutdown.load(Ordering::Relaxed) {
        store.prune(&live);
    }
    let status = store.status();
    if status.skipped > 0 {
        let sample: Vec<String> = store
            .skipped_sample(3)
            .into_iter()
            .map(|(path, reason)| format!("{path}: {reason}"))
            .collect();
        eprintln!("albumen previews: skipped e.g. {}", sample.join("; "));
    }
    Ok(status)
}

/// Number of builder threads: a few, never most of the computer.
pub fn builder_threads() -> usize {
    if let Some(count) = std::env::var("ALBUMEN_PREVIEW_THREADS")
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok())
        .filter(|count| *count >= 1)
    {
        return count.min(16);
    }
    let cores = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(2);
    (cores / 3).clamp(1, 4)
}

/// `ALBUMEN_PREVIEWS=0` turns the background builder off.
pub fn enabled() -> bool {
    std::env::var("ALBUMEN_PREVIEWS")
        .ok()
        .map(|text| text.trim() != "0")
        .unwrap_or(true)
}

/// Builds previews until `shutdown`, then looks again when the catalog changes.
pub fn run_loop(library: &Path, home: &Path, catalog: &Path, shutdown: &AtomicBool) {
    crate::fingerprint::lower_thread_priority();
    let progress = Progress::default();
    let sleep = |seconds: u64| {
        let until = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < until && !shutdown.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(250));
        }
    };
    let mut last_stamp: Option<(u64, std::time::SystemTime, u64)> = None;
    while !shutdown.load(Ordering::Relaxed) {
        let stamp = std::fs::metadata(catalog).ok().and_then(|meta| {
            Some((
                meta.len(),
                meta.modified().ok()?,
                crate::organize::file_id(&meta),
            ))
        });
        if stamp.is_none() || stamp == last_stamp {
            sleep(30);
            continue;
        }
        match run_pass(
            library,
            home,
            catalog,
            builder_threads(),
            shutdown,
            &progress,
        ) {
            Ok(status) => {
                eprintln!(
                    "albumen previews: {} of {} ready, {} skipped",
                    status.built, status.target, status.skipped
                );
                last_stamp = stamp;
            }
            Err(err) => {
                eprintln!("albumen previews: {err}");
                sleep(60);
            }
        }
        sleep(10);
    }
}

/// Longest edge of a screen preview, in pixels. An iPhone screen is up to
/// about 2796 pixels on the long edge, so this preview stays sharp full screen.
pub const SCREEN_EDGE: u32 = 2796;

fn scale_long_edge(image: &DynamicImage, edge: u32) -> DynamicImage {
    let width = image.width().max(1);
    let height = image.height().max(1);
    let current = width.max(height);
    if current <= edge {
        return image.clone();
    }
    image.thumbnail(edge, edge)
}

fn encode_screen(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let scaled = scale_long_edge(image, SCREEN_EDGE).to_rgb8();
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 82)
        .encode_image(&scaled)
        .map_err(|err| err.to_string())?;
    Ok(bytes)
}

fn screen_file(home: &Path, relative: &str) -> PathBuf {
    let hash = content_hash(relative.as_bytes());
    let prefix: String = hash.chars().take(2).collect();
    home.join("previews")
        .join("screen")
        .join(prefix)
        .join(format!("{hash}.jpg"))
}

/// A screen-resolution preview, built once on this computer and kept in the data folder.
pub fn screen_preview(library: &Path, home: &Path, relative: &str) -> Result<Vec<u8>, String> {
    let saved = screen_file(home, relative);
    if let Ok(bytes) = std::fs::read(&saved) {
        if !bytes.is_empty() {
            return Ok(bytes);
        }
    }
    let root = SourceRoot::open(library).map_err(|err| err.to_string())?;
    root.refuse_inside(home)
        .map_err(|_| "the data folder is inside the library".to_string())?;
    let mut path = root.canonical().to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err("that path is not in the library".to_string());
        }
        path.push(part);
    }
    let scratch = home.join("previews").join("tmp");
    dest::create_dir_all(&scratch).map_err(|err| err.to_string())?;
    let ext = extension(relative);
    let bytes = if matches!(ext.as_str(), "jpg" | "jpeg" | "jpe") {
        let mut original = Vec::new();
        root.open_read(&path)
            .map_err(|err| err.to_string())?
            .read_to_end(&mut original)
            .map_err(|err| err.to_string())?;
        let reader = ImageReader::with_format(Cursor::new(original), ImageFormat::Jpeg);
        let mut decoder = reader.into_decoder().map_err(|err| err.to_string())?;
        let orientation = decoder.orientation().ok();
        let mut image = DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())?;
        if let Some(orientation) = orientation {
            image.apply_orientation(orientation);
        }
        encode_screen(&image)?
    } else {
        let out = scratch.join(format!("screen-{}.jpg", std::process::id()));
        let edge = SCREEN_EDGE.to_string();
        let ok = if let Some(sips) = find_tool("sips") {
            run_with_timeout(
                Command::new(&sips)
                    .args([
                        "-Z",
                        &edge,
                        "-s",
                        "format",
                        "jpeg",
                        "-s",
                        "formatOptions",
                        "82",
                    ])
                    .arg(&path)
                    .arg("--out")
                    .arg(&out),
                TOOL_TIMEOUT,
            )
            .is_some_and(|output| output.status.success() && out.is_file())
        } else if let Some(ffmpeg) = find_tool("ffmpeg") {
            let filter = format!(
                "scale='if(gt(iw,ih),min({SCREEN_EDGE},iw),-2)':'if(gt(iw,ih),-2,min({SCREEN_EDGE},ih))'"
            );
            run_with_timeout(
                Command::new(&ffmpeg)
                    .args(["-nostdin", "-v", "error", "-y", "-i"])
                    .arg(&path)
                    .args(["-frames:v", "1", "-vf", &filter, "-q:v", "4"])
                    .arg(&out),
                TOOL_TIMEOUT,
            )
            .is_some_and(|output| output.status.success() && out.is_file())
        } else {
            return Err("no way to preview this kind of file here".to_string());
        };
        if !ok {
            dest::remove_file_best_effort(&out);
            return Err("this computer could not make a screen preview".to_string());
        }
        let bytes = std::fs::read(&out).map_err(|err| err.to_string())?;
        dest::remove_file_best_effort(&out);
        bytes
    };
    if let Some(parent) = saved.parent() {
        dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    dest::write_private(&saved, &bytes).map_err(|err| err.to_string())?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "albumen-previews-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn jpeg(width: u32, height: u32, shade: u8) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([shade, (x % 255) as u8, (y % 255) as u8])
        });
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, 90)
            .encode_image(&image)
            .unwrap();
        bytes
    }

    #[test]
    fn a_grid_preview_is_at_least_a_three_x_tile() {
        // 3-across photo tile on a 430 pt, 3x phone is 426 px. A 2-across event card is 579 px.
        let (_, width, height) = encode_grid(&jpeg(4000, 3000, 40)).unwrap();
        let short = width.min(height);
        assert!(short >= 579, "short edge {short}");
        assert_eq!(short, GRID_SHORT_EDGE);
    }

    #[test]
    fn a_screen_preview_is_built_once_at_screen_resolution() {
        let library = temp("screen-lib");
        let home = temp("screen-home");
        let rel = "day/photo.jpg";
        std::fs::create_dir_all(library.join("day")).unwrap();
        std::fs::write(library.join(rel), jpeg(4000, 3000, 20)).unwrap();
        let started = std::time::Instant::now();
        let first = screen_preview(&library, &home, rel).unwrap();
        let built = started.elapsed();
        let (width, height) = ImageReader::with_format(Cursor::new(&first), ImageFormat::Jpeg)
            .into_dimensions()
            .unwrap();
        assert_eq!(width.max(height), SCREEN_EDGE);
        let again = screen_preview(&library, &home, rel).unwrap();
        assert_eq!(first, again);
        let cached = std::time::Instant::now();
        let again_fast = screen_preview(&library, &home, rel).unwrap();
        assert_eq!(first, again_fast);
        assert!(
            cached.elapsed().as_secs_f64() < 3.0,
            "cached screen preview took {:?}",
            cached.elapsed()
        );
        let _ = built;
        let _ = std::fs::remove_dir_all(&library);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_external_tool_that_hangs_is_killed() {
        let started = std::time::Instant::now();
        let result = run_with_timeout(
            Command::new("/bin/sleep").arg("30"),
            Duration::from_millis(400),
        );
        assert!(result.is_none());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timeout took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_grid_preview_is_small_and_keeps_the_shape() {
        let (bytes, width, height) = encode_grid(&jpeg(1200, 800, 10)).unwrap();
        assert_eq!((width, height), (960, 640));
        assert!(bytes.len() < 400_000, "{} bytes", bytes.len());
        assert_eq!(
            ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Jpeg)
                .into_dimensions()
                .unwrap(),
            (960, 640)
        );
    }

    #[test]
    fn previews_are_named_by_their_content_and_shared_when_equal() {
        let home = temp("hash");
        let store = Store::open(&home).unwrap();
        let bytes = jpeg(64, 64, 3);
        let first = store.put("a/one.jpg", 10, &bytes, 64, 64).unwrap();
        let second = store.put("b/two.jpg", 11, &bytes, 64, 64).unwrap();
        assert_eq!(first, second);
        assert_eq!(first, content_hash(&bytes));
        assert_eq!(first.len(), 32);
        assert!(store.blob_path(&first).starts_with(home.join("previews")));
        assert_eq!(store.status().built, 2);
        assert_eq!(store.read_blob(&first).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_phone_resumes_from_its_cursor_and_hears_about_changed_photos() {
        let home = temp("cursor");
        let store = Store::open(&home).unwrap();
        for index in 0..5u8 {
            store
                .put(&format!("p/{index}.jpg"), 1, &jpeg(40, 40, index), 40, 40)
                .unwrap();
        }
        let (body, cursor, done) = store.pack(0, 3);
        assert!(!body.is_empty());
        assert!(!done);
        let (_, cursor_two, done_two) = store.pack(cursor, 3);
        assert!(done_two);
        assert_eq!(cursor_two, 5);
        store.put("p/1.jpg", 2, &jpeg(40, 40, 99), 40, 40).unwrap();
        let after = store.entries_after(cursor_two, 10);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].path, "p/1.jpg");
        assert!(after[0].seq > cursor_two);
        assert_eq!(store.status().built, 5);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_pack_stops_at_its_byte_budget_and_says_more_is_coming() {
        let home = temp("budget");
        let store = Store::open(&home).unwrap();
        let mut noisy = Vec::new();
        for index in 0..40u32 {
            let image = image::RgbImage::from_fn(900, 900, |x, y| {
                image::Rgb([
                    ((x * 7 + y * 13 + index) % 251) as u8,
                    ((x * 31 + index * 5) % 241) as u8,
                    ((y * 17) % 239) as u8,
                ])
            });
            let mut bytes = Vec::new();
            JpegEncoder::new_with_quality(&mut bytes, 98)
                .encode_image(&image)
                .unwrap();
            noisy.push(bytes);
        }
        for (index, bytes) in noisy.iter().enumerate() {
            store
                .put(&format!("n/{index}.jpg"), 1, bytes, 900, 900)
                .unwrap();
        }
        let (body, cursor, done) = store.pack(0, MAX_PACK_ITEMS);
        assert!(body.len() <= MAX_PACK_BYTES + noisy[0].len() + 512);
        if !done {
            assert!(cursor < 40);
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_photo_that_cannot_be_previewed_is_not_tried_again_until_it_changes() {
        let home = temp("skip");
        let store = Store::open(&home).unwrap();
        store.skip("x/odd.xyz", 5, "no way");
        let known = store.known();
        assert_eq!(known.get("x/odd.xyz"), Some(&5));
        assert_eq!(store.status().skipped, 1);
        store.put("x/odd.xyz", 6, &jpeg(30, 30, 1), 30, 30).unwrap();
        assert_eq!(store.status().skipped, 0);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn photos_that_left_the_catalog_lose_their_preview() {
        let home = temp("prune");
        let store = Store::open(&home).unwrap();
        let keep = store.put("keep.jpg", 1, &jpeg(30, 30, 1), 30, 30).unwrap();
        let gone = store.put("gone.jpg", 1, &jpeg(30, 30, 2), 30, 30).unwrap();
        let live: HashSet<String> = ["keep.jpg".to_string()].into_iter().collect();
        assert_eq!(store.prune(&live), 1);
        assert!(store.read_blob(&keep).is_some());
        assert!(store.read_blob(&gone).is_none());
        assert_eq!(store.status().built, 1);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_whole_pass_builds_from_a_catalog_and_the_second_pass_builds_nothing() {
        let library = temp("lib");
        let home = temp("home");
        std::fs::create_dir_all(library.join("2026/a")).unwrap();
        let mut lines = vec![json!({"v":1,"complete":true,"count":3}).to_string()];
        for index in 0..3u8 {
            let rel = format!("2026/a/{index}.jpg");
            std::fs::write(library.join(&rel), jpeg(300, 200, index)).unwrap();
            lines.push(
                json!({"path": rel, "mtime": 100 + index as i64, "kind":"photo"}).to_string(),
            );
        }
        lines.push(json!({"path": "2026/a/notes.txt", "mtime": 1, "kind":"other"}).to_string());
        std::fs::write(library.join("2026/a/notes.txt"), b"hello").unwrap();
        let catalog = home.join("photos.jsonl");
        std::fs::write(
            &catalog,
            lines.join(
                "
",
            ) + "
",
        )
        .unwrap();
        let before = std::fs::read(library.join("2026/a/0.jpg")).unwrap();
        let stop = AtomicBool::new(false);
        let progress = Progress::default();
        let status = run_pass(&library, &home, &catalog, 2, &stop, &progress).unwrap();
        assert_eq!(status.built, 3);
        assert_eq!(status.skipped, 1);
        assert_eq!(status.target, 4);
        assert!(status.to_json()["complete"].as_bool().unwrap());
        assert_eq!(progress.built_this_run.load(Ordering::Relaxed), 3);
        let again = Progress::default();
        run_pass(&library, &home, &catalog, 2, &stop, &again).unwrap();
        assert_eq!(again.built_this_run.load(Ordering::Relaxed), 0);
        assert_eq!(std::fs::read(library.join("2026/a/0.jpg")).unwrap(), before);
        let _ = std::fs::remove_dir_all(&library);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_data_folder_inside_the_library_is_refused() {
        let library = temp("refuse");
        let home = library.join("data");
        std::fs::create_dir_all(&home).unwrap();
        let catalog = home.join("photos.jsonl");
        std::fs::write(&catalog, "{\"v\":1}\n").unwrap();
        let stop = AtomicBool::new(false);
        let err = run_pass(&library, &home, &catalog, 1, &stop, &Progress::default());
        assert!(err.is_err());
        let _ = std::fs::remove_dir_all(&library);
    }

    #[test]
    fn a_screen_preview_works_for_png_with_ffmpeg_or_sips() {
        if find_tool("sips").is_none() && find_tool("ffmpeg").is_none() {
            return;
        }
        let library = temp("screen-png-lib");
        let home = temp("screen-png-home");
        let rel = "2026/05/sample.png";
        let file = library.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        // Valid 1x1 red PNG (no png feature needed in the image crate).
        let png: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d,
            0xb0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        std::fs::write(&file, png).unwrap();

        let first = screen_preview(&library, &home, rel).unwrap();
        assert_eq!(&first[..2], b"\xff\xd8");
        assert!(screen_file(&home, rel).is_file());

        let second = screen_preview(&library, &home, rel).unwrap();
        assert_eq!(first, second);
        assert_eq!(std::fs::read(&file).unwrap(), png);

        let _ = std::fs::remove_dir_all(&library);
        let _ = std::fs::remove_dir_all(&home);
    }
}
