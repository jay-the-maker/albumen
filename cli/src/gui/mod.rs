// SPDX-License-Identifier: Apache-2.0

//! `albumen gui`: a small local web page over the CLI.
//!
//! Serves on 127.0.0.1 only. The page lists the library (read-only), runs
//! `scan`, `import-card`, `backup`, and `verify-manifest` as child processes
//! of this same binary, and shows `albumen status` for each backup folder.
//! Every write goes through those commands, so the GUI has no write path of
//! its own into a library or a source. `--demo` builds a synthetic library.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use albumen_ingest::{IngestError, SourceRoot};

pub mod demo;
mod found_watch;
pub mod http;
pub mod live;
pub mod taken;
pub mod thumbs;

const PAGE: &str = include_str!("page.html");

/// Image types the grid shows as thumbnails.
/// Formats a browser shows directly.
const IMAGE_EXT: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "avif"];
/// Photos a browser cannot show yet: listed, counted and dated, with a
/// placeholder tile. Never silently dropped.
const PLACEHOLDER_EXT: &[&str] = &[
    "heic", "heif", "tif", "tiff", "dng", "cr2", "cr3", "nef", "arw", "orf", "rw2", "raf",
];

/// Camera RAW types that pair with a same-stem JPEG in the same folder.
const RAW_EXT: &[&str] = &["dng", "cr2", "cr3", "nef", "arw", "orf", "rw2", "raf"];

/// The key a RAW + JPEG pair shares: the folder exactly as it is on disk,
/// plus the file stem compared case-insensitively.
fn pair_key(rel: &str) -> Option<String> {
    let (stem, _) = rel.rsplit_once('.')?;
    let (folder, name) = stem.rsplit_once('/').unwrap_or(("", stem));
    Some(format!("{folder}/{}", name.to_lowercase()))
}

fn is_raw(rel: &str) -> bool {
    ext(rel).is_some_and(|e| RAW_EXT.contains(&e.as_str()))
}

fn is_jpeg(rel: &str) -> bool {
    ext(rel).is_some_and(|e| e == "jpg" || e == "jpeg")
}

pub struct GuiArgs {
    pub library: Option<PathBuf>,
    pub backups: Vec<String>,
    pub card: Option<PathBuf>,
    pub work: Option<PathBuf>,
    pub demo: bool,
    pub port: u16,
    pub open: bool,
    pub max_age: String,
}

/// What the server knows. Paths are fixed at start.
pub struct Config {
    pub library: PathBuf,
    pub backups: Vec<String>,
    pub card: Option<PathBuf>,
    /// Folder for scan manifests and backup state, outside the library.
    pub state: PathBuf,
    pub max_age_secs: u64,
    /// `--demo` only: also serves /api/demo/clock, a fixture hook that lets
    /// gui-behaviour compare the page's local() with the Rust formatter.
    pub demo: bool,
}

#[derive(Default)]
struct Job {
    kind: String,
    lines: Vec<String>,
    done: u64,
    total: u64,
    exit: Option<i32>,
}

struct Server {
    config: Config,
    jobs: Mutex<Vec<Job>>,
    /// The last finished scan, passed as `--previous` to the next one.
    last_scan: Mutex<Option<PathBuf>>,
    /// HEIC thumbnail index state, refreshed off the request path.
    thumbs: Mutex<ThumbView>,
    /// Refreshes started; the view keeps the newest finished one.
    thumb_gen: std::sync::atomic::AtomicU64,
    /// The last built /api/library answer (one walk per refresh, not per
    /// request); None until the first refresh finishes.
    library: Mutex<Option<Arc<LibraryView>>>,
    /// Photos the running walk has found so far, shown while indexing so a
    /// first open (no saved index) never sits at 0.
    found: std::sync::atomic::AtomicUsize,
    /// The first photos a first-ever walk finds, in the order found (at most
    /// [`FOUND_SHOWN`]), so the grid has tiles before the listing is ready.
    found_paths: Mutex<Vec<String>>,
    /// Why the last index save failed, if it did; shown as one quiet line.
    index_note: Mutex<Option<String>>,
}

/// How many walk-order photos the page may show while a first walk runs.
const FOUND_SHOWN: usize = 600;

/// One library walk, kept compact so /api/library never walks per request:
/// each image's JSON record in one byte arena, each path in another, and
/// events as indices. The full answer is written as a stream, never held.
#[derive(Default)]
struct LibraryView {
    generation: u64,
    /// False while the background walk is still adding images.
    ready: bool,
    library: String,
    files: usize,
    image_bytes: u64,
    records: Vec<u8>,
    record_ends: Vec<u32>,
    /// Length of the full answer once ready, counted on first request.
    full_len: std::sync::OnceLock<usize>,
    /// The full answer's bytes once ready, built once per view (1073 root
    /// cause: re-serializing every path on every request was ~3 ms of CPU
    /// of a ~4 ms debug request, so any CPU contention pushed requests
    /// past the 10 ms p95 bar). A view never changes once built.
    full_body: std::sync::OnceLock<Vec<u8>>,
    paths: Vec<u8>,
    path_ends: Vec<u32>,
    events: Vec<EventIdx>,
    /// While indexing: photos found so far by the running walk (set from the
    /// server just before answering). Never below the images already here.
    found: std::sync::atomic::AtomicUsize,
}

struct EventIdx {
    title: String,
    day: Option<String>,
    cover: u32,
    photos: Vec<u32>,
}

fn slice_at<'a>(buf: &'a [u8], ends: &[u32], i: usize) -> &'a [u8] {
    let start = if i == 0 { 0 } else { ends[i - 1] as usize };
    &buf[start..ends[i] as usize]
}

impl LibraryView {
    fn len(&self) -> usize {
        self.record_ends.len()
    }

    fn path(&self, i: u32) -> &str {
        std::str::from_utf8(slice_at(&self.paths, &self.path_ends, i as usize)).unwrap_or("")
    }

    fn push(&mut self, item: &serde_json::Value) {
        let _ = serde_json::to_writer(&mut self.records, item);
        self.record_ends.push(self.records.len() as u32);
        self.paths
            .extend_from_slice(item["path"].as_str().unwrap_or_default().as_bytes());
        self.path_ends.push(self.paths.len() as u32);
    }

    /// Walk the library once. `partial` gets an "indexing" copy of the
    /// first page as soon as it exists, so the first request never waits
    /// for the whole walk.
    fn build(
        server: &Server,
        generation: u64,
        files: Vec<String>,
        cached: &std::collections::HashSet<String>,
        partial: &mut dyn FnMut(LibraryView),
    ) -> Self {
        const FIRST_PAGE: usize = 200;
        let lib = &server.config.library;
        let cache = live::cache_dir(lib);
        let mut v = LibraryView {
            generation,
            library: lib.display().to_string(),
            ..Default::default()
        };
        let mut when: Vec<(Option<Box<str>>, bool)> = Vec::new();
        let (files, bytes) =
            library_items(lib, files, cache.as_deref(), cached, &mut |files, item| {
                v.push(&item);
                when.push((
                    item["taken"].as_str().map(Into::into),
                    item["preview"] != false,
                ));
                if v.len() == FIRST_PAGE {
                    let mut early = LibraryView {
                        generation,
                        library: v.library.clone(),
                        files,
                        records: v.records.clone(),
                        record_ends: v.record_ends.clone(),
                        paths: v.paths.clone(),
                        path_ends: v.path_ends.clone(),
                        ..Default::default()
                    };
                    early.events = Vec::new();
                    partial(early);
                }
            });
        v.files = files;
        v.image_bytes = bytes;
        v.events = event_indices(&when);
        v.ready = true;
        v
    }

    /// The answer as JSON: everything, or one page of images (no events).
    fn write_json(&self, w: &mut dyn Write, page: Option<(usize, usize)>) -> std::io::Result<()> {
        let n = self.len();
        let (a, b) = match page {
            Some((o, l)) => (o.min(n), o.saturating_add(l).min(n)),
            None => (0, n),
        };
        let js = |s: &str| serde_json::Value::from(s).to_string();
        write!(
            w,
            "{{\"library\":{},\"files\":{},\"image_bytes\":{},\"thumbs_generation\":{},\"status\":\"{}\",\"total_images\":{},\"found\":{},\"offset\":{}",
            js(&self.library),
            self.files,
            self.image_bytes,
            self.generation,
            if self.ready { "ready" } else { "indexing" },
            n,
            if self.ready {
                n
            } else {
                n.max(self.found.load(std::sync::atomic::Ordering::Relaxed))
            },
            a
        )?;
        if page.is_none() {
            w.write_all(b",\"events\":[")?;
            for (k, e) in self.events.iter().enumerate() {
                if k > 0 {
                    w.write_all(b",")?;
                }
                write!(
                    w,
                    "{{\"title\":{},\"day\":{},\"count\":{},\"key\":{},\"photos\":[",
                    js(&e.title),
                    e.day.as_deref().map_or("null".into(), js),
                    e.photos.len(),
                    js(self.path(e.cover))
                )?;
                for (j, &p) in e.photos.iter().enumerate() {
                    if j > 0 {
                        w.write_all(b",")?;
                    }
                    // Straight into the stream: no String per path (380k
                    // of them per answer made R2 slower than its baseline).
                    serde_json::to_writer(&mut *w, self.path(p))?;
                }
                w.write_all(b"]}")?;
            }
            w.write_all(b"]")?;
        }
        w.write_all(b",\"images\":[")?;
        for i in a..b {
            if i > a {
                w.write_all(b",")?;
            }
            w.write_all(slice_at(&self.records, &self.record_ends, i))?;
        }
        w.write_all(b"]}")
    }

    /// Count the full answer's length once (off the request path).
    fn count_full_len(&self) {
        struct Count(usize);
        impl Write for Count {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0 += b.len();
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        if self.ready && !body_cache_mutant() && self.full_body.get().is_none() {
            let mut b = Vec::with_capacity(self.full_len.get().copied().unwrap_or(1 << 16));
            if self.write_json(&mut b, None).is_ok() {
                LIB_BODY_BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = self.full_len.set(b.len());
                let _ = self.full_body.set(b);
            }
            return;
        }
        if self.ready && self.full_len.get().is_none() {
            let mut c = Count(0);
            if self.write_json(&mut c, None).is_ok() {
                let _ = self.full_len.set(c.0);
            }
        }
    }

    /// Send the answer: Content-Length known (cached) and streamed, or
    /// built once into a buffer.
    fn respond(&self, stream: &mut TcpStream, page: Option<(usize, usize)>) -> std::io::Result<()> {
        // D2 (08:09Z): the first answer for a view (and every page) is
        // built once into a buffer and sent, not counted in one pass and
        // written in a second: the counting pass was ~half of the first
        // request after each re-walk (per-request timing, lib_req lines).
        let header = |stream: &mut TcpStream, len: usize| {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
                len
            )
        };
        if let (None, true, Some(b)) = (page, self.ready, self.full_body.get()) {
            LIB_BODY_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            header(stream, b.len())?;
            return stream.write_all(b);
        }
        if let (None, true, Some(&n)) = (page, self.ready, self.full_len.get()) {
            header(stream, n)?;
            let mut w = std::io::BufWriter::with_capacity(1 << 16, &mut *stream);
            self.write_json(&mut w, page)?;
            return w.flush();
        }
        let mut buf = Vec::with_capacity(self.full_len.get().copied().unwrap_or(1 << 16));
        self.write_json(&mut buf, page)?;
        header(stream, buf.len())?;
        let r = stream.write_all(&buf);
        if page.is_none() && self.ready {
            let _ = self.full_len.set(buf.len());
            if !body_cache_mutant() {
                LIB_BODY_BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = self.full_body.set(buf);
            }
        }
        r
    }
}

/// `events`, from each image's capture time and preview flag, by index.
/// Images arrive in path order, so (time, index) sorts like (time, path).
fn event_indices(when: &[(Option<Box<str>>, bool)]) -> Vec<EventIdx> {
    let mut by_day: std::collections::BTreeMap<&str, Vec<(&str, u32)>> = Default::default();
    let mut undated = Vec::new();
    for (i, (t, _)) in when.iter().enumerate() {
        match t.as_deref() {
            Some(t) if t.len() >= 10 => by_day.entry(&t[..10]).or_default().push((t, i as u32)),
            _ => undated.push(i as u32),
        }
    }
    let cover = |ps: &[u32]| *ps.iter().find(|&&p| when[p as usize].1).unwrap_or(&ps[0]);
    let mut out: Vec<EventIdx> = by_day
        .into_iter()
        .map(|(day, mut ps)| {
            ps.sort();
            let photos: Vec<u32> = ps.into_iter().map(|(_, i)| i).collect();
            EventIdx {
                title: taken::day_title(day),
                day: Some(day.to_string()),
                cover: cover(&photos),
                photos,
            }
        })
        .collect();
    if !undated.is_empty() {
        out.push(EventIdx {
            title: "No date".into(),
            day: None,
            cover: cover(&undated),
            photos: undated,
        });
    }
    out
}

/// The generation of the last finished thumbnail-index refresh (what it
/// found lives in the published library view).
#[derive(Default)]
struct ThumbView {
    generation: u64,
}

/// Refresh the HEIC thumbnail index in the background (at start and after
/// each scan), so /api/library never reads the index or stats every HEIC.
/// A newer generation always wins over an older one that finishes late.
fn refresh_thumbs(server: &Arc<Server>) {
    refresh_thumbs_try(server, 0);
}

/// Walks that panicked (FRAGO 06:29Z (3)); a photo already sent on a walk
/// is sent again once this moves (see `grew_sent`).
static WALK_FAILURES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Walks started again after one panicked.
static WALK_RETRIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const WALK_TRIES: u32 = 4;

/// Test hook: the first N walks after startup panic
/// (`ALBUMEN_TEST_PANIC_WALKS=N`), so a test proves a new photo's walk is
/// retried.
fn walk_panic_hook() {
    static LEFT: std::sync::OnceLock<std::sync::atomic::AtomicI64> = std::sync::OnceLock::new();
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let left = LEFT.get_or_init(|| {
        std::sync::atomic::AtomicI64::new(
            std::env::var("ALBUMEN_TEST_PANIC_WALKS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        )
    });
    // The startup walk is never failed (the page waits on it).
    if SEEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
        return;
    }
    if left.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) > 0 {
        panic!("test hook: walk panic");
    }
}

/// Walks under way now (for the per-request timing, D2).
static WALKS_RUNNING: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

fn refresh_thumbs_try(server: &Arc<Server>, attempt: u32) {
    use std::sync::atomic::Ordering;
    let gen = server.thumb_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let s = Arc::clone(server);
    std::thread::spawn(move || {
        WALKS_RUNNING.fetch_add(1, Ordering::SeqCst);
        let walked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            walk_panic_hook();
            walk_once(&s, gen);
        }));
        WALKS_RUNNING.fetch_sub(1, Ordering::SeqCst);
        if walked.is_err() {
            // A new photo's walk is not lost: logged, counted and started
            // again after 1, 2, 4 s; past that the next re-list that sees
            // the photo sends it again (WALK_FAILURES clears `grew_sent`).
            WALK_FAILURES.fetch_add(1, Ordering::SeqCst);
            eprintln!(
                "albumen gui: walk panicked (attempt {}); {}",
                attempt + 1,
                if attempt + 1 < WALK_TRIES {
                    "retrying"
                } else {
                    "giving up until the next change"
                }
            );
            if attempt + 1 < WALK_TRIES {
                std::thread::sleep(std::time::Duration::from_secs(1 << attempt));
                WALK_RETRIES.fetch_add(1, Ordering::SeqCst);
                refresh_thumbs_try(&s, attempt + 1);
            }
        }
    });
}

/// Test hook (XO 09:42Z (1)): `ALBUMEN_TEST_WALK_GATE=<file>`. A re-walk
/// (not the startup walk) that has finished listing writes `<file>.parked`
/// and waits while `<file>` exists, so a test can land a hide after the
/// listing and before the walk thread's pre-filter, for certain.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn walk_gate_hook(gen: u64) {
    let Ok(gate) = std::env::var("ALBUMEN_TEST_WALK_GATE") else {
        return;
    };
    let gate = std::path::PathBuf::from(gate);
    if gen <= 1 || !gate.exists() {
        return;
    }
    let _ = std::fs::write(gate.with_extension("parked"), gen.to_string());
    while gate.exists() {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[cfg(not(any(debug_assertions, feature = "test-hooks")))]
fn walk_gate_hook(_gen: u64) {}

fn walk_once(s: &Arc<Server>, gen: u64) {
    {
        let lib = &s.config.library;
        // One listing for the thumbnails and the page, from the M3 index.
        let files = if s.config.demo {
            library_files(lib)
        } else {
            let files = library_files_indexed(lib, &s.found, &s.found_paths, &s.index_note);
            retry_pending_save(s);
            files
        };
        walk_gate_hook(gen);
        let Some(cache) = live::cache_dir(lib) else {
            publish_library(s, gen, files, &Default::default());
            return;
        };
        let scan = s
            .last_scan
            .lock()
            .unwrap()
            .clone()
            .or_else(|| newest_scan(&s.config.state));
        let heics: Vec<&str> = files
            .iter()
            .map(String::as_str)
            .filter(|r| thumbs::is_heic(r))
            .collect();
        let r = thumbs::refresh(lib, &heics, &thumbs::thumbs_root(&cache), scan.as_deref());
        publish_library(s, gen, files, &r.cached);
        {
            let mut view = s.thumbs.lock().unwrap();
            if gen > view.generation {
                *view = ThumbView { generation: gen };
            }
        }
    }
}

/// One background retry loop at a time for an index save left pending.
static RETRYING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const RETRY_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
const RETRY_TRIES: u32 = 120;

/// D1(b): when the index save was left pending (another writer kept the
/// lock), retry it in the background every [`RETRY_EVERY`] until it lands,
/// so a save is never lost and no request ever waits on the lock. The page
/// shows one quiet line (`/api/index` "pending") until then.
fn retry_pending_save(s: &Arc<Server>) {
    use std::sync::atomic::Ordering;
    if s.index_note.lock().unwrap().is_none() || RETRYING.swap(true, Ordering::SeqCst) {
        return;
    }
    let s = Arc::clone(s);
    std::thread::spawn(move || {
        let dir = albumen_ingest::index::default_index_dir();
        for _ in 0..RETRY_TRIES {
            std::thread::sleep(RETRY_EVERY);
            match albumen_ingest::index::LibraryIndex::open(&s.config.library, dir.as_deref()) {
                Ok(index) => {
                    let still = index.save_error.clone();
                    let done = still.is_none();
                    *s.index_note.lock().unwrap() = still;
                    if done {
                        break;
                    }
                }
                Err(err) => *s.index_note.lock().unwrap() = Some(err.to_string()),
            }
        }
        RETRYING.store(false, Ordering::SeqCst);
    });
}

/// Build the listing for `gen` and publish it: an early first page while
/// indexing, then the whole thing. An older generation never replaces a
/// newer finished one.
fn publish_library(
    s: &Arc<Server>,
    gen: u64,
    files: Vec<String>,
    cached: &std::collections::HashSet<String>,
) {
    let put = |v: LibraryView| {
        let mut lv = s.library.lock().unwrap();
        let newer = lv
            .as_ref()
            .is_none_or(|o| gen > o.generation || (gen == o.generation && !o.ready));
        if newer && (v.ready || lv.as_ref().is_none_or(|o| !o.ready)) {
            *lv = Some(Arc::new(v));
        }
    };
    let full = LibraryView::build(s, gen, files, cached, &mut |early| put(early));
    // D2 (08:09Z): the full answer's length is counted here, on the walk
    // thread, so the first request after a re-walk streams at once (the
    // count was ~5 ms of that request at 5,000 photos, lib_req lines).
    let ready = full.ready;
    put(full);
    // D2 (08:09Z): and the hide filter for it is applied here too (what the
    // first request after the re-walk did inline), so that request finds the
    // filtered view in place. Same function the request calls; a request
    // arriving first simply does it itself. Not for the startup walk: its
    // first answer is checked in full on the request (and says so).
    if ready && gen > 1 {
        let cur = s.library.lock().unwrap().clone();
        if let Some(v) = cur.filter(|v| v.generation == gen) {
            lock_hold::set_role(lock_hold::WALK);
            current_view(s, v).count_full_len();
            lock_hold::set_role(lock_hold::REQ);
        }
        // Product Lead 0951Z D1: the walk test waits on this (not a timer)
        // before it asks for the view the walk thread filtered.
        WALK_PREFILTERED.store(gen, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The generation whose walk-thread pre-filter last finished
/// (`hide_walk_prefiltered`).
static WALK_PREFILTERED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Requests served the cached filtered view (`hide_view_same`).
static VIEW_SAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn run(args: GuiArgs) -> Result<(), IngestError> {
    let max_age_secs = crate::status::parse_max_age(&args.max_age)
        .map_err(|message| IngestError::Usage { message })?;
    let config = if args.demo {
        let work = args
            .work
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("albumen-gui-demo"));
        let built = demo::build(&work)?;
        Config {
            library: built.library,
            backups: built.backups,
            card: Some(built.card),
            state: built.state,
            max_age_secs,
            demo: true,
        }
    } else {
        let library = args.library.clone().ok_or_else(|| IngestError::Usage {
            message: "albumen gui needs --library DIR, or --demo".into(),
        })?;
        let state = match &args.work {
            Some(work) => work.clone(),
            None => albumen_ingest::ledger::directory(&library).join("gui"),
        };
        Config {
            library,
            backups: args.backups.clone(),
            card: args.card.clone(),
            state,
            max_age_secs,
            demo: false,
        }
    };
    SourceRoot::open(&config.library)?.refuse_destination(&config.state)?;
    albumen_ingest::dest::create_dir_all(&config.state)?;
    let listener = TcpListener::bind(("127.0.0.1", args.port))
        .map_err(|err| io_err(Path::new("127.0.0.1"), err))?;
    let port = listener
        .local_addr()
        .map_err(|err| io_err(Path::new("127.0.0.1"), err))?
        .port();
    let url = format!("http://127.0.0.1:{port}/");
    // The banner is best-effort: a closed stdout (`albumen gui | head -1`)
    // returns EPIPE, which println! would turn into a panic. Ignore write
    // errors and keep serving.
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "albumen gui: {url}");
    let _ = writeln!(out, "  library: {}", config.library.display());
    for b in &config.backups {
        let _ = writeln!(out, "  backup: {b}");
    }
    let _ = writeln!(out, "  Ctrl-C stops it.");
    let _ = out.flush();
    drop(out);
    if args.open {
        open_browser(&url);
    }
    serve(listener, config, port);
    Ok(())
}

fn open_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = Command::new(opener)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn serve(listener: TcpListener, config: Config, port: u16) {
    let server = Arc::new(Server {
        config,
        jobs: Mutex::new(Vec::new()),
        last_scan: Mutex::new(None),
        thumbs: Mutex::new(ThumbView::default()),
        thumb_gen: Default::default(),
        library: Mutex::new(None),
        found: Default::default(),
        found_paths: Default::default(),
        index_note: Default::default(),
    });
    *SERVER.lock().unwrap() = Some(Arc::downgrade(&server));
    if server.config.demo {
        // The demo library is tiny: have it ready before the first request.
        publish_library(
            &server,
            0,
            library_files(&server.config.library),
            &Default::default(),
        );
    }
    refresh_thumbs(&server);
    // XO 14:22Z (c): when serving ends the found watcher is stopped (no
    // process-wide watch left alive past the library).
    struct StopWatch;
    impl Drop for StopWatch {
        fn drop(&mut self) {
            found_watch::stop();
            *PREREAD.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }
    found_watch::set_on_notice(on_notice);
    let _stop = StopWatch;
    for stream in listener.incoming().flatten() {
        let server = Arc::clone(&server);
        std::thread::spawn(move || {
            let _ = handle(&server, stream, port);
        });
    }
}

fn handle(server: &Arc<Server>, mut stream: TcpStream, port: u16) -> std::io::Result<()> {
    let Some(req) = http::read_request(&mut stream)? else {
        return Ok(());
    };
    // Only this page may call the API: the Host must be our loopback
    // address (no DNS rebinding) and writes need a custom header.
    let host_ok = matches!(
        req.header("host"),
        Some(h) if h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}")
    );
    if !host_ok {
        return http::respond(&mut stream, 403, "text/plain", b"forbidden host");
    }
    if req.method == "POST" && req.header("x-albumen") != Some("1") {
        return http::respond(&mut stream, 403, "text/plain", b"missing X-Albumen header");
    }
    let (path, _) = req.target.split_once('?').unwrap_or((&req.target, ""));
    match (req.method.as_str(), path) {
        ("GET", "/") => http::respond(
            &mut stream,
            200,
            "text/html; charset=utf-8",
            PAGE.as_bytes(),
        ),
        ("GET", "/api/thumbs") => {
            // S-H6: one page of the HEIC thumbnail index, streamed from disk.
            let num = |k: &str, d: usize| {
                http::query_param(&req.target, k)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(d)
            };
            let (offset, limit) = (num("offset", 0), num("limit", 200).min(1000));
            let rows: Vec<serde_json::Value> = thumbs::thumbs_dir(&server.config.library)
                .map(|root| {
                    thumbs::page(&root, offset, limit)
                        .0
                        .iter()
                        .map(|e| {
                            serde_json::json!({
                                "path": e.path, "key": e.key,
                                "thumb": thumbs::thumb_state(&root, e),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let body = serde_json::json!({ "offset": offset, "entries": rows }).to_string();
            http::respond(&mut stream, 200, "application/json", body.as_bytes())
        }
        ("GET", "/api/hide-status") => {
            // XO 04:41Z (2): the page's poll. A few numbers, no paths, no
            // file reads: folders pending, the hidden set's version and the
            // listing's generation. The page fetches /api/library only
            // when the version or generation changes.
            let body = hide_status_json(server).to_string();
            refresh_hide_note_in_background(&server.config.library);
            http::respond(&mut stream, 200, "application/json", body.as_bytes())
        }
        ("GET", "/api/found") => {
            // While a first walk runs: the photos found so far, in the order
            // found (append-only, so tiles already shown never move).
            let body = found_json(server).to_string();
            http::respond(&mut stream, 200, "application/json", body.as_bytes())
        }
        ("GET", "/api/index") => {
            // X4: whether an index save is still owed (retried in the
            // background); never waits on the index or its lock.
            let note = server.index_note.lock().unwrap().clone();
            let body = serde_json::json!({ "pending": note.is_some(), "detail": note }).to_string();
            http::respond(&mut stream, 200, "application/json", body.as_bytes())
        }
        ("GET", "/api/library") => {
            // Served from the last background walk, never walked here. Until
            // its first page exists the answer is an empty "indexing" one;
            // the page polls until "status" is "ready".
            // D2: per-request timing (ALBUMEN_HIDE_DIAG_FILE): what each
            // listing request waited on.
            let t0 = std::time::Instant::now();
            let (c0, q0) = (inline_t::cpu_us(), inline_t::rq_ns());
            let walks = WALKS_RUNNING.load(std::sync::atomic::Ordering::Relaxed);
            let cur = server.library.lock().unwrap().clone();
            let t_lock = t0.elapsed();
            if http::query_param(&req.target, "refresh").is_some() {
                refresh_thumbs(server);
            }
            let page = http::query_param(&req.target, "offset").map(|o| {
                let limit = http::query_param(&req.target, "limit")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(500);
                (o.parse().unwrap_or(0), limit)
            });
            let found = server.found.load(std::sync::atomic::Ordering::Relaxed);
            // M7: hides made since the listing apply on this request.
            let cur = cur.map(|v| current_view(server, v));
            let t_view = t0.elapsed();
            match cur {
                Some(v) => {
                    if !v.ready {
                        v.found.store(found, std::sync::atomic::Ordering::Relaxed);
                    }
                    let t_resp = t0.elapsed();
                    let r = v.respond(&mut stream, page);
                    lib_req_record(t_lock, t_view, t_resp, t0.elapsed());
                    // 1073 root cause: CPU and run-queue wait of the whole
                    // request, and the respond (body write) step on its own.
                    hide_diag::line(&format!(
                        "lib_req gen={} walks={walks} lock_ms={:.2} view_ms={:.2} respond_ms={:.2} total_ms={:.2} cpu_ms={:.2} runq_ms={:.2}",
                        v.generation,
                        t_lock.as_secs_f64() * 1e3,
                        (t_view - t_lock).as_secs_f64() * 1e3,
                        (t0.elapsed() - t_resp).as_secs_f64() * 1e3,
                        t0.elapsed().as_secs_f64() * 1e3,
                        inline_t::cpu_us().saturating_sub(c0) as f64 / 1e3,
                        (inline_t::rq_ns() - q0) as f64 / 1e6
                    ));
                    r
                }
                None => LibraryView {
                    library: server.config.library.display().to_string(),
                    found: found.into(),
                    ..Default::default()
                }
                .respond(&mut stream, page),
            }
        }
        ("GET", "/video") => {
            // A Live Photo's movie, bytes as on disk, streamed with Range
            // support so the player can seek. No transcode.
            let rel = http::query_param(&req.target, "p").unwrap_or_default();
            let open = (!hidden_now(server, &rel))
                .then(|| live::open_video(&server.config.library, &rel))
                .flatten();
            match open {
                Some((mut file, len)) => {
                    live::write_video(&mut stream, &mut file, len, req.header("range"))
                }
                None => http::respond(&mut stream, 404, "text/plain", b"not found"),
            }
        }
        ("GET", "/api/status") => {
            let body = status_json(&server.config, SystemTime::now()).to_string();
            http::respond(&mut stream, 200, "application/json", body.as_bytes())
        }
        ("GET", "/img") => {
            let rel = http::query_param(&req.target, "p").unwrap_or_default();
            let read = (!hidden_now(server, &rel))
                .then(|| read_image(&server.config.library, &rel))
                .flatten();
            match read {
                Some((bytes, mime)) => http::respond(&mut stream, 200, mime, &bytes),
                None => http::respond(&mut stream, 404, "text/plain", b"not found"),
            }
        }
        ("GET", "/api/proof") => {
            // Only a path that a finished verify job printed as `proof: …`.
            let want = http::query_param(&req.target, "path").unwrap_or_default();
            let known = server.jobs.lock().unwrap().iter().any(|j| {
                j.kind == "verify"
                    && j.lines
                        .iter()
                        .any(|l| l.strip_prefix("proof: ") == Some(want.as_str()))
            });
            let raw = http::query_param(&req.target, "raw").is_some();
            match known.then(|| std::fs::read(&want).ok()).flatten() {
                Some(bytes) if raw => {
                    http::respond(&mut stream, 200, "text/plain; charset=utf-8", &bytes)
                }
                Some(bytes) => {
                    use sha2::Digest as _;
                    let sha = format!("{:x}", sha2::Sha256::digest(&bytes));
                    let body = serde_json::json!({
                        "path": want, "bytes": bytes.len(), "sha256": sha,
                        "text": String::from_utf8_lossy(&bytes),
                    });
                    http::respond(
                        &mut stream,
                        200,
                        "application/json",
                        body.to_string().as_bytes(),
                    )
                }
                None => http::respond(
                    &mut stream,
                    404,
                    "text/plain",
                    b"not a proof this window wrote",
                ),
            }
        }
        ("GET", "/api/job") => {
            let id: usize = http::query_param(&req.target, "id")
                .and_then(|v| v.parse().ok())
                .unwrap_or(usize::MAX);
            let jobs = server.jobs.lock().unwrap();
            match jobs.get(id) {
                Some(job) => {
                    let body = serde_json::json!({
                        "kind": job.kind, "lines": job.lines, "done": job.done,
                        "total": job.total, "exit": job.exit,
                    });
                    http::respond(
                        &mut stream,
                        200,
                        "application/json",
                        body.to_string().as_bytes(),
                    )
                }
                None => http::respond(&mut stream, 404, "text/plain", b"no such job"),
            }
        }
        ("POST", "/api/job") => {
            let kind = http::query_param(&req.target, "kind").unwrap_or_default();
            let dest = http::query_param(&req.target, "dest");
            match start_job(server, &kind, dest.as_deref()) {
                Ok(id) => {
                    let body = serde_json::json!({ "id": id }).to_string();
                    http::respond(&mut stream, 200, "application/json", body.as_bytes())
                }
                Err(message) => http::respond(&mut stream, 400, "text/plain", message.as_bytes()),
            }
        }
        ("GET", "/api/demo/clock") if server.config.demo => {
            // Demo-only parity hook: the shared Rust formatter at an explicit
            // offset, so the page's local() can be checked against it.
            let num =
                |k: &str| http::query_param(&req.target, k).and_then(|v| v.parse::<i64>().ok());
            match (num("unix"), num("offset")) {
                (Some(unix), Some(offset)) if offset.abs() <= 14 * 60 => {
                    let body = serde_json::json!({
                        "stamp": albumen_ingest::clock::stamp_at(unix, offset),
                    });
                    http::respond(
                        &mut stream,
                        200,
                        "application/json",
                        body.to_string().as_bytes(),
                    )
                }
                _ => http::respond(&mut stream, 400, "text/plain", b"unix and offset needed"),
            }
        }
        _ => http::respond(&mut stream, 404, "text/plain", b"not found"),
    }
}

/// Relative paths of every file in the library, read-only, sorted.
fn library_files(library: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(root) = SourceRoot::open(library) {
        let _ = root.walk(None, &mut |relative| {
            out.push(relative.to_string());
            true
        });
    }
    out.sort();
    without_hidden(library, out)
}

/// The last listing's hide problems as one quiet line (None when there were
/// none). Shown on the page via `/api/found` "hide_note"; one gui per
/// process, so one note.
static HIDE_NOTE: Mutex<Option<String>> = Mutex::new(None);

/// Bumped whenever the quiet hide line changes (FRAGO 06:29Z (2)), so the
/// page reads /api/found only when it moved, not on idle ticks.
static HIDE_NOTE_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// A background re-check of the hide line is running (one at a time).
static NOTE_REFRESHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn set_hide_note(note: Option<String>) {
    let mut cur = HIDE_NOTE.lock().unwrap();
    if *cur != note {
        *cur = note;
        HIDE_NOTE_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Re-check the hide line off the request path (the status poll stays a
/// few numbers): a tombstone that breaks or is fixed moves the note
/// version, which the next status poll carries to the page.
fn refresh_hide_note_in_background(library: &Path) {
    use std::sync::atomic::Ordering::AcqRel;
    if NOTE_REFRESHING
        .compare_exchange(false, true, AcqRel, std::sync::atomic::Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let library = library.to_path_buf();
    std::thread::spawn(move || {
        let _ = std::panic::catch_unwind(|| current_hide_note(&library));
        NOTE_REFRESHING.store(false, std::sync::atomic::Ordering::Release);
    });
}

/// One quiet line for hide problems: the photo stays hidden (fail closed),
/// and the user is told which file made that call.
fn hide_note(errors: &[String]) -> Option<String> {
    use albumen_ingest::hides::FAMILY_HIDDEN;
    // A family line is shown as is, first line only: "Family photos hidden:
    // can't read the family log <path>" or "... a family log entry can't be
    // read: <path>/log/<seq>.json" (any detail goes to the log).
    let family = errors
        .iter()
        .find(|e| e.starts_with(FAMILY_HIDDEN))
        .map(|e| e.split('\n').next().unwrap_or(e).to_string());
    let rest: Vec<&String> = errors
        .iter()
        .filter(|e| !e.starts_with(FAMILY_HIDDEN))
        .collect();
    let receiver = match rest.as_slice() {
        [] => None,
        [one] => Some(format!("Hidden because a hide file can't be read: {one}")),
        [first, more @ ..] => Some(format!(
            "{} hide files can't be read, so their photos stay hidden. First: {first}",
            more.len() + 1
        )),
    };
    match (family, receiver) {
        (Some(f), Some(r)) => Some(format!("{f} · {r}")),
        (f, r) => f.or(r),
    }
}

/// The hide files the last listing read (receiver tombstones). None until
/// a listing exists. `/api/found` re-reads them (and the family log) on
/// each poll so the quiet line follows a file that breaks or is fixed.
static HIDE_WATCH: Mutex<Option<std::sync::Arc<Vec<String>>>> = Mutex::new(None);

/// Per-tombstone state `/api/found` keeps between polls (XO 02:30Z (c)).
static FOUND_TOMBS: Mutex<Option<std::collections::HashMap<String, TombState>>> = Mutex::new(None);

/// The quiet line as of now: re-checked against the files once a listing
/// exists, else what the first walk found so far. Every watched tombstone
/// is stamped on every poll (the same key as the request path: ctime on
/// Unix, ChangeTime on Windows, a content hash with the portable key) and
/// only a changed, new or same-tick one is read again, so a tombstone that
/// breaks shows in the note on the next poll. The family log is read every
/// poll, as before.
fn current_hide_note(library: &Path) -> Option<String> {
    let watch = HIDE_WATCH.lock().unwrap().clone();
    let serve: Vec<String> = SERVE_NOTES.lock().unwrap().values().cloned().collect();
    if let Some(watch) = watch {
        let checked_at = SystemTime::now();
        let mut errors = Vec::new();
        {
            // Windows CI 8e83a30 (XO 09:46Z): a tombstone rewritten in place
            // while its writer still holds it open kept its OLD stamp in the
            // folder listing (hide_dir_listed=288, reads 144 -> 144, no note):
            // NTFS updates the directory entry's times lazily (on close), so
            // a listing cannot see an open writer. The listing path is gone;
            // every tombstone gets its own handle stamp (`mtime`), which sees
            // the writer and leaves the stamp untrusted (fail closed). The
            // stamps run on `hide_threads()` threads (r12), outside the lock.
            //
            // A9 (c) (XO 12:52Z (d)): only the tombstones a change
            // notification named are stamped again, plus every untrusted,
            // unstamped or new one; any doubt (no watcher, overflow, a lost
            // or new folder) stamps them all (`found_watch`). One poll at a
            // time, so a drained notification is never seen by a poll that
            // then publishes a note from an older cache.
            static NOTE_RUN: Mutex<()> = Mutex::new(());
            let _run = NOTE_RUN.lock().unwrap_or_else(|e| e.into_inner());
            let dirty = found_watch::take(library, &watch);
            let todo: Vec<bool> = {
                let guard = FOUND_TOMBS.lock().unwrap();
                watch
                    .iter()
                    .map(|rel| {
                        let Some(d) = &dirty else { return true };
                        d.contains(rel)
                            || guard
                                .as_ref()
                                .and_then(|c| c.get(rel))
                                .is_none_or(|t| !t.trusted || t.stamp.is_none())
                    })
                    .collect()
            };
            let picked: Vec<&String> = watch
                .iter()
                .zip(&todo)
                .filter_map(|(r, &t)| t.then_some(r))
                .collect();
            let t_stamp = std::time::Instant::now();
            let fresh = par_map(
                &picked,
                |rel: &&String| {
                    stamp_panic_hook(rel);
                    mtime(&library.join(rel))
                },
                |_| None,
            );
            found_note_t::stamped(t_stamp.elapsed(), picked.len());
            let mut fresh = fresh.into_iter();
            let mut guard = FOUND_TOMBS.lock().unwrap();
            let cache = guard.get_or_insert_with(Default::default);
            let keep: std::collections::HashSet<&String> = watch.iter().collect();
            cache.retain(|k, _| keep.contains(k));
            for (rel, &todo) in watch.iter().zip(&todo) {
                if !todo {
                    // Trusted, stamped, and no notification named it.
                    if let Some(Err(e)) = cache.get(rel).map(|t| &t.verdict) {
                        errors.push(e.clone());
                    }
                    continue;
                }
                let st = fresh.next().flatten();
                if key_kind() == KeyKind::Portable {
                    // mtime() hashed the bytes.
                    TOMB_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                let reuse = cache
                    .get(rel)
                    .is_some_and(|t| (t.trusted) && st.is_some() && st == t.stamp);
                if !reuse {
                    let mut t = read_tomb_quiet(library, rel, checked_at);
                    if st.is_none() {
                        // No stamp this poll (it failed or panicked): never
                        // trusted, so every poll stamps and reads it again
                        // even when no notification names it (fail closed).
                        t.stamp = None;
                        t.trusted = false;
                    }
                    cache.insert(rel.clone(), t);
                }
                if let Some(Err(e)) = cache.get(rel).map(|t| &t.verdict) {
                    errors.push(e.clone());
                }
            }
        }
        if library.join("genesis.json").is_file() {
            errors.extend(albumen_ingest::hides::hidden_paths(library, &[], None).errors);
        }
        for e in &serve {
            let tomb = e.split(':').next().unwrap_or(e);
            if !errors.iter().any(|h| h.starts_with(tomb)) {
                errors.push(e.clone());
            }
        }
        set_hide_note(hide_note(&errors));
        found_note_t::done(checked_at);
        return HIDE_NOTE.lock().unwrap().clone();
    }
    HIDE_NOTE
        .lock()
        .unwrap()
        .clone()
        .or_else(|| hide_note(&serve))
}

/// XO 10:55Z (B, Windows `dirst`): the slowest single folder stamp in the
/// request path's serial folder-stamp pass, which folder it was, and the
/// folder count of the pass, so a 78 ms `dirst` shows whether one folder's
/// stat stalled or every stat was slow.
mod dirst_t {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::Mutex;
    static ONE_MAX_US: AtomicU64 = AtomicU64::new(0);
    static ONE_MAX_DIR: Mutex<String> = Mutex::new(String::new());
    static DIRS: AtomicU64 = AtomicU64::new(0);
    static OVER_10MS: AtomicU64 = AtomicU64::new(0);
    static NAME_SKIPPED: AtomicU64 = AtomicU64::new(0);
    pub fn one(d: std::time::Duration, dir: &str) {
        let us = d.as_micros() as u64;
        if us > 10_000 {
            OVER_10MS.fetch_add(1, Relaxed);
        }
        // XO FRAGO 11:05Z (4): the record path never waits on a lock; a
        // busy name is skipped (counted), the max itself is still atomic.
        if ONE_MAX_US.fetch_max(us, Relaxed) < us {
            match ONE_MAX_DIR.try_lock() {
                Ok(mut g) => *g = dir.to_string(),
                Err(_) => {
                    NAME_SKIPPED.fetch_add(1, Relaxed);
                }
            }
        }
    }
    pub fn pass(n: usize) {
        DIRS.store(n as u64, Relaxed);
    }
    pub fn json() -> serde_json::Value {
        serde_json::json!({
            "one_max_ms": ONE_MAX_US.load(Relaxed) as f64 / 1000.0,
            "one_max_dir": ONE_MAX_DIR.lock().unwrap().clone(),
            "stats_over_10ms": OVER_10MS.load(Relaxed),
            "dirs_last_pass": DIRS.load(Relaxed),
            "name_skipped": NAME_SKIPPED.load(Relaxed),
        })
    }
}

/// XO FRAGO 10:42Z: where /api/found's hide line spends its time (the
/// per-tombstone handle stamps vs the rest), last and max, so the Windows
/// /api/found POLL line can print it beside `hide_lock_hold`.
mod found_note_t {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static STAMP_LAST_US: AtomicU64 = AtomicU64::new(0);
    static STAMP_MAX_US: AtomicU64 = AtomicU64::new(0);
    static TOTAL_LAST_US: AtomicU64 = AtomicU64::new(0);
    static TOTAL_MAX_US: AtomicU64 = AtomicU64::new(0);
    static TOMBS: AtomicU64 = AtomicU64::new(0);
    static CALLS: AtomicU64 = AtomicU64::new(0);
    pub fn stamped(d: std::time::Duration, n: usize) {
        let us = d.as_micros() as u64;
        STAMP_LAST_US.store(us, Relaxed);
        STAMP_MAX_US.fetch_max(us, Relaxed);
        TOMBS.store(n as u64, Relaxed);
    }
    pub fn done(start: std::time::SystemTime) {
        let us = start.elapsed().map_or(0, |d| d.as_micros() as u64);
        TOTAL_LAST_US.store(us, Relaxed);
        TOTAL_MAX_US.fetch_max(us, Relaxed);
        CALLS.fetch_add(1, Relaxed);
    }
    pub fn json() -> serde_json::Value {
        let ms = |a: &AtomicU64| a.load(Relaxed) as f64 / 1000.0;
        serde_json::json!({
            "tombs": TOMBS.load(Relaxed), "calls": CALLS.load(Relaxed),
            "stamp_last_ms": ms(&STAMP_LAST_US), "stamp_max_ms": ms(&STAMP_MAX_US),
            "total_last_ms": ms(&TOTAL_LAST_US), "total_max_ms": ms(&TOTAL_MAX_US),
        })
    }
}

/// `paths` minus what the hide files (receiver tombstones, the family log)
/// say is hidden, read now on every listing (M7, A8). The index stays a
/// plain path cache; the files are the only source of truth. Hide problems
/// are logged one per line and kept as the page's quiet line, never a panic.
fn without_hidden(library: &Path, mut paths: Vec<String>) -> Vec<String> {
    let hidden = albumen_ingest::hides::hidden_paths(library, &paths, None);
    for err in &hidden.errors {
        eprintln!("albumen gui: hide: {}", err.replace('\n', ": "));
    }
    set_hide_note(hide_note(&hidden.errors));
    *HIDE_WATCH.lock().unwrap() = Some(std::sync::Arc::new(
        paths
            .iter()
            .filter(|p| p.ends_with(albumen_ingest::hides::TOMBSTONE_SUFFIX))
            .cloned()
            .collect(),
    ));
    if !hidden.paths.is_empty() {
        paths.retain(|p| !hidden.paths.contains(p));
    }
    paths
}

/// M7: hide state as of the last request, for one ready listing, kept per
/// directory and per tombstone so a request re-reads only what changed
/// (XO 02:04Z). Reads only; nothing in the library is written.
/// What a pending folder withholds: everything (`all`: not checked yet, or
/// its listing failed, so fail closed) or only `set`, the photos that were
/// already off screen plus those whose tombstone came or changed. Kept as
/// the (small) withheld part rather than the (large) kept part, so the cost
/// follows the tombstones, not the photos (XO 05:06Z (c)).
#[derive(Debug, Clone)]
struct Withhold {
    all: bool,
    set: std::collections::HashSet<String>,
}

impl Default for Withhold {
    fn default() -> Self {
        Self {
            all: true,
            set: Default::default(),
        }
    }
}

impl Withhold {
    fn holds(&self, p: &str) -> bool {
        self.all || self.set.contains(p)
    }
}

struct Fresh {
    generation: u64,
    /// Every directory holding a listed photo, and the listed photos in it.
    dirs: Vec<String>,
    photos_in: Vec<Vec<u32>>,
    /// The unfiltered view `photos_in` indexes (later views of the same
    /// generation are filtered copies with fewer entries).
    base: Arc<LibraryView>,
    state: Vec<DirState>,
    /// Family log stamps and what the family log hid as of them.
    family: Option<FamilyState>,
    primed: bool,
    /// A new generation took over the folders' state: the hidden set is
    /// rebuilt for its view on the next check even if no folder changed.
    rebuild: bool,
    /// Bumped whenever `hidden` changes, so a view already filtered for it
    /// is served as is.
    version: u64,
    hidden: Arc<std::collections::HashSet<String>>,
    /// The part of `hidden` that is only withheld (pending folders).
    withheld: std::collections::HashSet<String>,
    /// The part of `hidden` hidden by a tombstone, family log or unlisted
    /// folder at the last check (not only withheld).
    hard: Arc<std::collections::HashSet<String>>,
    /// Withheld photos that were in `hard` (or `hard_w`) before.
    hard_w: std::collections::HashSet<String>,
    /// Each folder's pending flag and keep set as of the last build, so the
    /// next build revisits only the folders that changed (XO 05:00Z (a)).
    built: Vec<(bool, Arc<Withhold>)>,
    /// Each folder's state version as of the last build and what it added
    /// to `hard`, so a build revisits only the folders whose tombstones or
    /// listing changed (XO 05:41Z (1)): the cost follows the changed
    /// folders, not every tombstone of the library.
    cver: Vec<u64>,
    contrib: Vec<Contrib>,
    /// How many sources (folders, the family log) hide each `hard` photo.
    hard_n: std::collections::HashMap<String, u32>,
    /// What the family log added to `hard` at the last build.
    fam_contrib: Vec<String>,
    /// The family log was read again since the last build.
    fam_dirty: bool,
    /// A confirmed listing holds a photo the view lacks: list the library
    /// again (XO 04:41Z (1)).
    grew: bool,
    /// Photos that already started a re-walk this generation: a re-list
    /// while that walk runs (slow on Windows CI: 41/42 walks for 22)
    /// must not start another for the same photo.
    grew_sent: std::collections::HashSet<String>,
    /// WALK_FAILURES when `grew_sent` was last trusted: a walk that panicked
    /// may have lost those photos, so they are sent again.
    grew_epoch: u64,
    /// The previous generation's view, kept until this generation's first
    /// check has decided which photos of a pending folder were on screen.
    prev: Option<Prev>,
}

/// What the previous generation showed, by folder (XO 03:36Z (1)).
struct Prev {
    dir_idx: std::collections::HashMap<String, usize>,
    photos_in: Vec<Vec<u32>>,
    base: Arc<LibraryView>,
    hidden: Arc<std::collections::HashSet<String>>,
}

#[derive(Default)]
struct DirState {
    stamp: Option<(SystemTime, u64)>,
    /// False when the stamp was taken within [`recent`] of its mtime (the
    /// same tick) or could not be taken: the folder is listed again.
    trusted: bool,
    /// The folder could not be listed: its photos are hidden (fail closed).
    unlisted: bool,
    /// Being listed and read in the background (A8, XO 03:22Z): until that
    /// is done, every photo in the folder is hidden (fail closed). The
    /// state itself is with the worker; `since` is when it was handed over.
    pending: Option<std::time::Instant>,
    /// For a pending folder: the photos that were on screen and whose own
    /// tombstone is absent, or unchanged with a trusted show verdict. They
    /// stay shown; the folder's other photos are withheld (XO 03:36Z (1)).
    keep: Arc<Withhold>,
    tombs: std::collections::BTreeMap<String, TombState>,
    /// The photo files the last listing saw (taken by [`apply_relist`] to
    /// spot photos synced in that the view does not have yet).
    photos: Vec<String>,
    /// Listings in a row that kept panicking, and when the folder is sent
    /// again (backoff; its shown photos stay under `keep` meanwhile).
    fails: u32,
    retry_at: Option<std::time::Instant>,
    /// Set on the result of a listing that kept panicking.
    failed: bool,
    /// Changes whenever `tombs` or `unlisted` may have (0: an empty state,
    /// such as one handed to a worker).
    ver: u64,
    /// For a pending folder: its stamp when it was handed to the worker.
    sent_st: Option<(SystemTime, u64)>,
    /// For a pending folder: its tombstones that read as a trusted show
    /// when it was handed over (their stamps), so a re-check of its carried
    /// show does not withhold them while they are unchanged.
    sent_shows: Arc<Vec<(String, (SystemTime, u64))>>,
}

/// One folder's part of the hard-hidden set, its tombstone files and
/// their errors, as of its state version.
#[derive(Default, Clone)]
struct Contrib {
    hides: Vec<String>,
    tombs: Vec<String>,
    errors: Vec<String>,
}

/// A new version for a folder state whose tombstones or listing changed.
fn next_ver() -> u64 {
    static VER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    VER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

struct TombState {
    stamp: Option<(SystemTime, u64)>,
    trusted: bool,
    verdict: Result<bool, String>,
    /// When the stamp was last stat'ed and found unchanged (or read). A
    /// confirmed-hidden tombstone is stat'ed again once this is older than
    /// HID_REVERIFY (PL 14:36Z (1): a remote unhide shows within 1 s).
    seen: std::time::Instant,
}

/// PL 14:36Z (1): the age past which a confirmed-hidden tombstone is
/// stat'ed again even in an unchanged folder (with the page's 200 ms poll
/// an in-place unhide is seen within about 1 s).
const HID_REVERIFY: std::time::Duration = std::time::Duration::from_millis(500);

struct FamilyState {
    stamp: Vec<Option<(SystemTime, u64)>>,
    trusted: bool,
    paths: Vec<String>,
    errors: Vec<String>,
}

static FRESH: Mutex<Option<Fresh>> = Mutex::new(None);

/// Tombstone files the request-path hide check has read (or hashed, off
/// Unix) since start; shown in `/api/found` as `hide_tombstone_reads` so a
/// test can prove an unchanged request reads none.
static TOMB_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Request-path counters only (not `/api/found`'s own polls): tombstones
/// read and folders listed by [`hidden_for`]; `/api/found` shows them as
/// `hide_recheck_reads` and `hide_dirs_listed`.
static RECHECK_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DIRS_LISTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Set when the library is on ext2/3/4 (0xEF53): see [`stamp_window`].
static EXT_STAMPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The same-tick window for one stamp, and the time it is measured from.
///
/// The time is the later of the mtime and (ctime key) the ctime: `rsync -t`
/// sets an mtime back, but the ctime is when the entry really changed.
///
/// ext2/3/4 (XO 02:53Z): the filesystem window is 2 s because 0xEF53 may
/// keep whole seconds. A ctime with a non-zero sub-second part, though,
/// proves this inode is being stamped in ns (on disk, or in memory for a
/// 128-byte inode, where a reload drops the ns and so changes the key and
/// forces a re-list): a later change gets a different ctime unless it lands
/// in the same kernel clock tick, which the fine window covers. A ctime of
/// exactly .000000000 keeps the 2 s window (fail safe; a fine stamp is
/// that by chance 1 time in 10^9).
///
/// Windows ChangeTime (XO 03:12Z): there is no statfs, so the filesystem
/// window is 2 s, but NTFS and ReFS keep ChangeTime in 100 ns ticks. A
/// ChangeTime with a non-zero sub-second part proves this entry is stamped
/// finely, so it gets the fine window (covering the clock tick); a whole-
/// second one (a coarse SMB server, FAT has none at all) keeps 2 s. A
/// ChangeTime before 1970 keeps the mtime and 2 s (fail safe).
fn stamp_window(
    mtime: SystemTime,
    key: u64,
    kind: KeyKind,
    ext: bool,
    fs_window: std::time::Duration,
) -> (SystemTime, std::time::Duration) {
    let fine = RECENT_FINE.min(fs_window);
    match kind {
        KeyKind::Portable => (mtime, fs_window),
        KeyKind::Ctime => {
            let ctime = SystemTime::UNIX_EPOCH + std::time::Duration::from_nanos(key);
            let w = if ext && !key.is_multiple_of(1_000_000_000) {
                fine
            } else {
                fs_window
            };
            (mtime.max(ctime), w)
        }
        KeyKind::ChangeTime => {
            // 100 ns ticks since 1601-01-01.
            const TO_UNIX: u64 = 116_444_736_000_000_000;
            let Some(ticks) = key.checked_sub(TO_UNIX) else {
                return (mtime, fs_window);
            };
            let changed =
                SystemTime::UNIX_EPOCH + std::time::Duration::from_nanos(ticks.saturating_mul(100));
            let w = if !key.is_multiple_of(10_000_000) {
                fine
            } else {
                fs_window
            };
            (mtime.max(changed), w)
        }
    }
}

fn trusted_at(st: &Option<(SystemTime, u64)>, checked_at: SystemTime) -> bool {
    st.is_some_and(|(t, key)| {
        let (since, w) = stamp_window(
            t,
            key,
            key_kind(),
            EXT_STAMPS.load(std::sync::atomic::Ordering::Relaxed),
            recent(),
        );
        checked_at.duration_since(since).is_ok_and(|d| d >= w)
    })
}

/// Stamp, then read, one tombstone (stamped BEFORE the read, so a rewrite
/// during it differs next time). Logs an unreadable one.
fn read_tomb(lib: &Path, rel: &str, checked_at: SystemTime) -> TombState {
    let t = match preread_take(lib, rel, checked_at) {
        Some(t) => t,
        None => {
            RECHECK_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            read_tomb_quiet(lib, rel, checked_at)
        }
    };
    if let Err(e) = &t.verdict {
        eprintln!("albumen gui: hide: {}", e.replace('\n', ": "));
    }
    t
}

/// PL post-sync ruling (1): verdicts pre-read by the notice thread for
/// the tombstones the OS named, by library and rel. Kept only when the
/// stamp was taken before the read, held across it, and was past its
/// same-tick window when the read began (as a trusted request read).
struct PreRead {
    stamp: Option<(SystemTime, u64)>,
    verdict: Result<bool, String>,
}
type PreReads = (
    PathBuf,
    std::collections::HashMap<String, PreRead>,
    std::collections::BTreeSet<String>,
);
static PREREAD: Mutex<Option<PreReads>> = Mutex::new(None);
static PREREAD_STORED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PREREAD_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PREREAD_HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PREREAD_MISMATCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PREREAD_SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Names waiting for their stamp's window at most (no walk: OS-named).
const PREREAD_PENDING_MAX: usize = 100_000;
/// Reads per call, so the thread answers a stop (and, on Windows, a read
/// to arm) between batches.
const PREREAD_BATCH: usize = 256;

/// `ALBUMEN_TEST_MUTATE=gui-trust-preread` (test-hooks/debug only): a
/// request uses a pre-read verdict whose stamp does not match its own.
fn trust_preread_mutant() -> bool {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    {
        std::env::var("ALBUMEN_TEST_MUTATE").is_ok_and(|v| v == "gui-trust-preread")
    }
    #[cfg(not(any(debug_assertions, feature = "test-hooks")))]
    {
        false
    }
}

/// The notice thread's hook: queue the named tombstones, pre-read those
/// whose stamp is past its window. Returns when to be called again (only
/// while names wait).
fn on_notice(lib: &Path, names: Vec<String>) -> Option<std::time::Duration> {
    use std::sync::atomic::Ordering::Relaxed;
    let mut g = PREREAD.lock().unwrap_or_else(|e| e.into_inner());
    if g.as_ref().is_none_or(|(l, ..)| l != lib) {
        *g = Some((lib.to_path_buf(), Default::default(), Default::default()));
    }
    let (_, done, pending) = g.as_mut()?;
    let paused = cfg!(any(debug_assertions, feature = "test-hooks"))
        && lib.join(".albumen-test-notice-pause").exists();
    for n in names {
        if !n.ends_with(albumen_ingest::hides::TOMBSTONE_SUFFIX) {
            continue;
        }
        if paused || pending.len() >= PREREAD_PENDING_MAX {
            PREREAD_SKIPPED.fetch_add(1, Relaxed);
            continue;
        }
        done.remove(&n);
        pending.insert(n);
    }
    if paused {
        pending.clear();
        return None;
    }
    // Read without the lock (a request's take must not wait on it).
    let rels: Vec<String> = pending.iter().take(PREREAD_BATCH).cloned().collect();
    let more = pending.len() > rels.len();
    drop(g);
    let mut wait: Option<std::time::Duration> = None;
    let mut got = Vec::new();
    let mut gone = Vec::new();
    for rel in rels {
        let path = lib.join(&rel);
        let checked_at = SystemTime::now();
        let stamp = mtime(&path);
        let Some((since, _)) = stamp else {
            gone.push(rel);
            continue;
        };
        if !trusted_at(&stamp, checked_at) {
            // Still in its same-tick window: again once it may be past.
            let left = recent()
                .saturating_sub(checked_at.duration_since(since).unwrap_or_default())
                .max(std::time::Duration::from_millis(10));
            wait = Some(wait.map_or(left, |w| w.min(left)));
            continue;
        }
        PREREAD_READS.fetch_add(1, Relaxed);
        let verdict = albumen_ingest::hides::read_receiver_tombstone(&path)
            .map_err(|err| format!("{rel}: {err}; hiding it"));
        // Kept only if the stamp held across the read.
        got.push((
            rel,
            (mtime(&path) == stamp).then_some(PreRead { stamp, verdict }),
        ));
    }
    let mut g = PREREAD.lock().unwrap_or_else(|e| e.into_inner());
    let (l, done, pending) = g.as_mut()?;
    if l != lib {
        return None;
    }
    for rel in gone {
        pending.remove(&rel);
    }
    for (rel, e) in got {
        // A rewrite after the read moves the stamp: the request's own
        // live stamp then differs and it reads (fail closed).
        pending.remove(&rel);
        if let Some(e) = e {
            PREREAD_STORED.fetch_add(1, Relaxed);
            done.insert(rel, e);
        }
    }
    if more {
        return Some(std::time::Duration::ZERO);
    }
    wait
}

/// A request's read of `rel`: the pre-read verdict, only if the request's
/// own live stamp equals the pre-read's exactly (and is trusted now); else
/// None and the caller reads (fail closed).
fn preread_take(lib: &Path, rel: &str, checked_at: SystemTime) -> Option<TombState> {
    use std::sync::atomic::Ordering::Relaxed;
    // A test-injected read error is a real read's (the pre-read never saw it).
    if tomb_error_hook(rel).is_some() {
        return None;
    }
    let e = {
        let mut g = PREREAD.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_mut() {
            Some((l, done, _)) if l == lib => done.remove(rel)?,
            _ => return None,
        }
    };
    let live = mtime(&lib.join(rel));
    if trust_preread_mutant()
        || (live.is_some() && live == e.stamp && trusted_at(&live, checked_at))
    {
        PREREAD_HITS.fetch_add(1, Relaxed);
        return Some(TombState {
            trusted: trusted_at(&live, checked_at),
            stamp: live,
            verdict: e.verdict,
            seen: std::time::Instant::now(),
        });
    }
    PREREAD_MISMATCH.fetch_add(1, Relaxed);
    None
}

fn preread_json() -> serde_json::Value {
    use std::sync::atomic::Ordering::Relaxed;
    let g = PREREAD.lock().unwrap_or_else(|e| e.into_inner());
    serde_json::json!({
        "stored": PREREAD_STORED.load(Relaxed),
        "reads": PREREAD_READS.load(Relaxed),
        "hits": PREREAD_HITS.load(Relaxed),
        "mismatch": PREREAD_MISMATCH.load(Relaxed),
        "skipped": PREREAD_SKIPPED.load(Relaxed),
        "held": g.as_ref().map_or(0, |(_, d, _)| d.len()),
        "pending": g.as_ref().map_or(0, |(_, _, p)| p.len()),
    })
}

/// [`read_tomb`] without the log line (the `/api/found` poll).
fn read_tomb_quiet(lib: &Path, rel: &str, checked_at: SystemTime) -> TombState {
    let path = lib.join(rel);
    TOMB_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    tomb_io();
    if let Some(err) = tomb_error_hook(rel) {
        // As a real failed read (both read paths below): stamped before the
        // read and trusted by the same rule, so the failure is kept until
        // the stamp moves, not re-opened on every request and listing
        // (the hook used to return an untrusted, unstamped state, which no
        // real read does: the worker_error keep cost). Fail closed: an Err
        // verdict hides its photo; a rewrite moves the stamp.
        let stamp = mtime(&path);
        return TombState {
            trusted: trusted_at(&stamp, checked_at),
            stamp,
            verdict: Err(format!("{rel}: {err}; hiding it")),
            seen: std::time::Instant::now(),
        };
    }
    #[cfg(windows)]
    if key_kind() == KeyKind::ChangeTime {
        // One open (XO 03:12Z): stamp from the handle, then read it.
        if let Some((stamp, verdict)) = stamp_and_read_windows(&path) {
            return TombState {
                trusted: trusted_at(&stamp, checked_at),
                stamp,
                verdict: verdict.map_err(|err| format!("{rel}: {err}; hiding it")),
                seen: std::time::Instant::now(),
            };
        }
    }
    let stamp = mtime(&path);
    let verdict = albumen_ingest::hides::read_receiver_tombstone(&path)
        .map_err(|err| format!("{rel}: {err}; hiding it"));
    TombState {
        trusted: trusted_at(&stamp, checked_at),
        stamp,
        seen: std::time::Instant::now(),
        verdict,
    }
}

/// Same-tick window where the filesystem keeps a fine-grained ctime
/// (XO 02:30Z (a)): ext4, xfs, btrfs, tmpfs, f2fs, zfs; APFS on macOS.
const RECENT_FINE: std::time::Duration = std::time::Duration::from_millis(50);
/// Everywhere else (unknown, network or FUSE, FAT/exFAT, HFS+, overlayfs,
/// and Windows, where there is no statfs): an entry modified this close to
/// a check may change again in the same coarse tick.
const RECENT_COARSE: std::time::Duration = std::time::Duration::from_secs(2);

/// The window in force, in ms; set from the library's filesystem when a
/// listing's hide state is first built. Starts coarse (fail safe).
static RECENT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(2000);

fn recent() -> std::time::Duration {
    std::time::Duration::from_millis(RECENT_MS.load(std::sync::atomic::Ordering::Relaxed))
}

/// Test hook: `ALBUMEN_TEST_FS_MAGIC` (a Linux statfs f_type, hex `0x...`
/// or decimal) replaces the real filesystem type, on any platform, so a
/// test can force the 2 s fallback (or the fine window). Honoured only in
/// debug builds or with the `test-hooks` cargo feature (CI's `--release`
/// test builds enable it); a plain release build ignores it.
#[cfg(not(any(debug_assertions, feature = "test-hooks")))]
fn fs_magic_override() -> Option<u64> {
    None
}

#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn fs_magic_override() -> Option<u64> {
    let v = std::env::var("ALBUMEN_TEST_FS_MAGIC").ok()?;
    let v = v.trim();
    match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => v.parse().ok(),
    }
}

/// Linux statfs f_type magics with a fine-grained (ns) ctime.
/// ext2/3/4 (0xEF53) is NOT here: all three share the magic, and ext2/3 or
/// an ext4 made with 128-byte inodes stores whole seconds only, so it gets
/// the 2 s window (safe; costs only the first 2 s after a change).
const FINE_MAGICS: &[(u64, &str)] = &[
    (0x5846_5342, "xfs"),
    (0x9123_683E, "btrfs"),
    (0x0102_1994, "tmpfs"),
    (0xF2F5_2010, "f2fs"),
    (0x2FC1_2FC1, "zfs"),
];

/// Known coarse or untrusted ones (named in `/api/found` only; anything not
/// in [`FINE_MAGICS`] gets the 2 s window).
const COARSE_MAGICS: &[(u64, &str)] = &[
    (0xEF53, "ext2/3/4"),
    (0x6969, "nfs"),
    (0x517B, "smb"),
    (0xFF53_4D42, "cifs"),
    (0xFE53_4D42, "smb2"),
    (0x6573_5546, "fuse"),
    (0x4D44, "msdos"),
    (0x2011_BAB0, "exfat"),
    (0x4244, "hfs"),
    (0x482B, "hfsplus"),
    (0x794C_7630, "overlayfs"),
    (0x7366_746E, "ntfs3"),
];

/// The window for a statfs f_type (None: unknown), and a name for it.
fn window_for_magic(magic: Option<u64>) -> (std::time::Duration, String) {
    let Some(m) = magic else {
        return (RECENT_COARSE, "unknown".into());
    };
    if let Some((_, n)) = FINE_MAGICS.iter().find(|(k, _)| *k == m) {
        return (RECENT_FINE, (*n).into());
    }
    let name = COARSE_MAGICS
        .iter()
        .find(|(k, _)| *k == m)
        .map_or_else(|| format!("unknown {m:#x}"), |(_, n)| (*n).to_string());
    (RECENT_COARSE, name)
}

#[cfg(target_os = "linux")]
fn fs_window(library: &Path) -> (std::time::Duration, String) {
    use std::os::unix::ffi::OsStrExt;
    if let Some(m) = fs_magic_override() {
        return window_for_magic(Some(m));
    }
    let Ok(c) = std::ffi::CString::new(library.as_os_str().as_bytes()) else {
        return window_for_magic(None);
    };
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a statfs buffer of the right type.
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return window_for_magic(None);
    }
    #[allow(clippy::unnecessary_cast)]
    window_for_magic(Some(st.f_type as u64))
}

#[cfg(target_os = "macos")]
fn fs_window(library: &Path) -> (std::time::Duration, String) {
    use std::os::unix::ffi::OsStrExt;
    if let Some(m) = fs_magic_override() {
        return window_for_magic(Some(m));
    }
    let Ok(c) = std::ffi::CString::new(library.as_os_str().as_bytes()) else {
        return window_for_magic(None);
    };
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a statfs buffer of the right type.
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return window_for_magic(None);
    }
    // SAFETY: f_fstypename is a NUL-terminated C string inside the buffer.
    let name = unsafe { std::ffi::CStr::from_ptr(st.f_fstypename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    if name == "apfs" {
        (RECENT_FINE, name)
    } else {
        (RECENT_COARSE, name)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn fs_window(_library: &Path) -> (std::time::Duration, String) {
    window_for_magic(fs_magic_override())
}

/// Filesystem the window was chosen for (shown in `/api/found`).
static FS_NAME: Mutex<String> = Mutex::new(String::new());

fn set_window_for(library: &Path) {
    let (w, name) = fs_window(library);
    RECENT_MS.store(w.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    EXT_STAMPS.store(name == "ext2/3/4", std::sync::atomic::Ordering::Relaxed);
    *FS_NAME.lock().unwrap() = name;
}

/// Hide files `/img` or `/video` could not read (fail closed), by the path
/// they hide, until a later request reads them; shown in the quiet line.
static SERVE_NOTES: Mutex<std::collections::BTreeMap<String, String>> =
    Mutex::new(std::collections::BTreeMap::new());

/// An entry's mtime plus a change key mtime alone misses: `rsync -t`/`-a`
/// brings a hide in and puts the folder's old mtime back (A8). On Unix the
/// key is the ctime alone, which no user call can set back; on Windows the
/// ChangeTime (`GetFileInformationByHandleEx(FileBasicInfo)`), likewise.
/// The portable key (other targets, or forced by `ALBUMEN_TEST_HIDE_KEY=
/// portable`) is, for a folder, its entry count plus a hash of its
/// tombstone names and sizes; for a file, its size plus a hash of its bytes
/// (see [`content_key`]). No key: no stamp, so the entry is never trusted
/// and is read again (fail closed, and counted, never a silent fallback).
fn mtime(p: &Path) -> Option<(SystemTime, u64)> {
    #[cfg(windows)]
    if key_kind() == KeyKind::ChangeTime {
        if let Some(st) = byname::stamp(p) {
            return Some(st);
        }
    }
    let m = std::fs::symlink_metadata(p).ok()?;
    stamp_of(p, &m)
}

/// The stamp from metadata already in hand: its mtime plus the change key
/// (ctime on Unix; on Windows the ChangeTime from the file's own handle,
/// `change_time`, never a folder listing).
fn stamp_of(p: &Path, m: &std::fs::Metadata) -> Option<(SystemTime, u64)> {
    let key = os_key(p, m)?;
    Some((m.modified().ok()?, key))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeyKind {
    Ctime,
    ChangeTime,
    Portable,
}

impl KeyKind {
    fn name(self) -> &'static str {
        match self {
            KeyKind::Ctime => "ctime",
            KeyKind::ChangeTime => "changetime",
            KeyKind::Portable => "portable",
        }
    }
}

/// The change key in use: the platform's own, unless a test forces the
/// portable one (`ALBUMEN_TEST_HIDE_KEY=portable`).
fn key_kind() -> KeyKind {
    static KIND: std::sync::OnceLock<KeyKind> = std::sync::OnceLock::new();
    *KIND.get_or_init(|| {
        if std::env::var("ALBUMEN_TEST_HIDE_KEY").is_ok_and(|v| v == "portable") {
            KeyKind::Portable
        } else if cfg!(unix) {
            KeyKind::Ctime
        } else if cfg!(windows) {
            KeyKind::ChangeTime
        } else {
            KeyKind::Portable
        }
    })
}

/// Windows ChangeTime keys taken, and change keys that could not be taken
/// (shown in `/api/found` so a test proves the ChangeTime path is used).
static CHANGETIME_KEYS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Tombstone stamps taken from a folder listing: `hide_dir_listed`. Always
/// 0 since XO 09:46Z (a listing can't see an open writer on NTFS); kept so
/// a test proves no listing stamp is used.
static DIR_LISTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Tombstone file touches (reads, plus stamps on the request path; on
/// Windows each is an open): process-wide, so a request's delta can include
/// a background re-list running at the same time.
static TOMB_IO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn tomb_io() {
    TOMB_IO.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    lock_hold::io_here();
}

/// Who holds the hide-state lock (`FRESH`) and for how long: max and
/// count per holder (walk pre-filter, background applier, request), so a
/// request's lock wait names its cause (XO 10:09Z (1)).
mod lock_hold {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    pub const REQ: u8 = 0;
    pub const WALK: u8 = 1;
    pub const APPLY: u8 = 2;
    thread_local! {
        static ROLE: std::cell::Cell<u8> = const { std::cell::Cell::new(REQ) };
        /// Tombstone touches by THIS thread while it holds FRESH (None:
        /// not holding). The process-wide `io_at_max` also counts other
        /// threads' off-lock reads; this is the I/O done under the lock.
        static HELD_IO: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    }
    static HELD_MAX: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    static HELD_TOTAL: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    pub fn io_here() {
        HELD_IO.with(|h| {
            if let Some(n) = h.get() {
                h.set(Some(n + 1));
            }
        });
    }
    static MAX_US: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    static COUNT: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    /// Tombstone file touches (all threads) during the longest hold.
    static IO_AT_MAX: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    pub fn set_role(r: u8) {
        ROLE.set(r);
    }
    pub struct Hold(std::time::Instant, u8, u64);
    impl Hold {
        pub fn start() -> Hold {
            HELD_IO.set(Some(0));
            Hold(
                std::time::Instant::now(),
                ROLE.get(),
                super::TOMB_IO.load(Relaxed),
            )
        }
    }
    impl Drop for Hold {
        fn drop(&mut self) {
            let r = self.1 as usize;
            let us = self.0.elapsed().as_micros() as u64;
            if MAX_US[r].fetch_max(us, Relaxed) < us {
                IO_AT_MAX[r].store(super::TOMB_IO.load(Relaxed) - self.2, Relaxed);
            }
            COUNT[r].fetch_add(1, Relaxed);
            let held = HELD_IO.take().unwrap_or(0);
            HELD_MAX[r].fetch_max(held, Relaxed);
            HELD_TOTAL[r].fetch_add(held, Relaxed);
        }
    }
    pub fn json() -> serde_json::Value {
        let ms = |r: usize| MAX_US[r].load(Relaxed) as f64 / 1000.0;
        let n = |r: usize| COUNT[r].load(Relaxed);
        let io = |r: usize| IO_AT_MAX[r].load(Relaxed);
        let hm = |r: usize| HELD_MAX[r].load(Relaxed);
        let ht = |r: usize| HELD_TOTAL[r].load(Relaxed);
        serde_json::json!({
            "walk_max_ms": ms(1), "walk_n": n(1), "walk_io_at_max": io(1),
            "apply_max_ms": ms(2), "apply_n": n(2), "apply_io_at_max": io(2),
            "req_max_ms": ms(0), "req_n": n(0), "req_io_at_max": io(0),
            "req_io_held_max": hm(0), "req_io_held_total": ht(0),
            "apply_io_held_max": hm(2), "apply_io_held_total": ht(2),
            "walk_io_held_max": hm(1), "walk_io_held_total": ht(1),
        })
    }
}

/// Per-request hide cost, requests only (not the background applier):
/// maxima and the last request, in `/api/found` (XO 09:12Z: one CI run
/// must show where worker_error and the k=10 outlier spend their time).
mod req_stats {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    pub static COUNT: AtomicU64 = AtomicU64::new(0);
    pub static LOCK_MAX_US: AtomicU64 = AtomicU64::new(0);
    pub static DRAIN_MAX_US: AtomicU64 = AtomicU64::new(0);
    pub static IO_MAX: AtomicU64 = AtomicU64::new(0);
    pub static IO_TOTAL: AtomicU64 = AtomicU64::new(0);
    pub static TOTAL_MAX_US: AtomicU64 = AtomicU64::new(0);
    pub static LAST_LOCK_US: AtomicU64 = AtomicU64::new(0);
    pub static LAST_DRAIN_US: AtomicU64 = AtomicU64::new(0);
    pub static LAST_IO: AtomicU64 = AtomicU64::new(0);
    pub static LAST_TOTAL_US: AtomicU64 = AtomicU64::new(0);
    pub static LAST_KEEP_DIRS: AtomicU64 = AtomicU64::new(0);
    pub fn record(lock: u64, drain: u64, io: u64, total: u64, keep_dirs: u64) {
        COUNT.fetch_add(1, Relaxed);
        LOCK_MAX_US.fetch_max(lock, Relaxed);
        DRAIN_MAX_US.fetch_max(drain, Relaxed);
        IO_MAX.fetch_max(io, Relaxed);
        IO_TOTAL.fetch_add(io, Relaxed);
        TOTAL_MAX_US.fetch_max(total, Relaxed);
        LAST_LOCK_US.store(lock, Relaxed);
        LAST_DRAIN_US.store(drain, Relaxed);
        LAST_IO.store(io, Relaxed);
        LAST_TOTAL_US.store(total, Relaxed);
        LAST_KEEP_DIRS.store(keep_dirs, Relaxed);
    }
    pub fn json() -> serde_json::Value {
        let ms = |a: &AtomicU64| a.load(Relaxed) as f64 / 1000.0;
        serde_json::json!({
            "requests": COUNT.load(Relaxed),
            "lock_wait_max_ms": ms(&LOCK_MAX_US),
            "drain_max_ms": ms(&DRAIN_MAX_US),
            "tomb_io_max": IO_MAX.load(Relaxed),
            "tomb_io_total": IO_TOTAL.load(Relaxed),
            "total_max_ms": ms(&TOTAL_MAX_US),
            "last_lock_wait_ms": ms(&LAST_LOCK_US),
            "last_drain_ms": ms(&LAST_DRAIN_US),
            "last_tomb_io": LAST_IO.load(Relaxed),
            "last_total_ms": ms(&LAST_TOTAL_US),
            "last_keep_dirs": LAST_KEEP_DIRS.load(Relaxed),
        })
    }
}
static KEY_FAILURES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn os_key(p: &Path, m: &std::fs::Metadata) -> Option<u64> {
    let key = match key_kind() {
        KeyKind::Portable => Some(portable_key(p, m)),
        KeyKind::Ctime => ctime_key(m),
        KeyKind::ChangeTime => change_time(p),
    };
    if key.is_none() {
        KEY_FAILURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    key
}

#[cfg(unix)]
fn ctime_key(m: &std::fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let nsec = if coarse_ctime_override() {
        0
    } else {
        m.ctime_nsec() as u64
    };
    Some(
        (m.ctime() as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(nsec),
    )
}

/// Test hook: `ALBUMEN_TEST_COARSE_CTIME=1` drops the ctime's nanoseconds,
/// as a filesystem storing whole seconds would (ext2/3, 128-byte-inode
/// ext4), so a test proves the 2 s window is then used on ext. Honoured
/// only in debug builds or with the `test-hooks` feature, like
/// `ALBUMEN_TEST_FS_MAGIC`.
#[cfg(all(unix, not(any(debug_assertions, feature = "test-hooks"))))]
fn coarse_ctime_override() -> bool {
    false
}

#[cfg(all(unix, any(debug_assertions, feature = "test-hooks")))]
fn coarse_ctime_override() -> bool {
    static COARSE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *COARSE.get_or_init(|| std::env::var("ALBUMEN_TEST_COARSE_CTIME").is_ok_and(|v| v == "1"))
}

#[cfg(not(unix))]
fn ctime_key(_: &std::fs::Metadata) -> Option<u64> {
    None
}

/// XO 11:02Z (B option 1): a stamp by name, no handle, on Windows 11 24H2 /
/// Server 2025 and later: `GetFileInformationByName(FileStatBasicByNameInfo)`
/// gives the same LastWriteTime and ChangeTime the handle path reads (its
/// own entry, every tombstone still stamped). It is looked up at run time
/// (kernelbase.dll); missing, or failing for a path (an older filesystem
/// filter, a reparse point, a zero ChangeTime), the caller takes the
/// handle path as before. Counts in `/api/found` `hide_stat_byname`.
/// `ALBUMEN_TEST_STAT_BYNAME=off` (test hooks) forces the handle path.
mod byname {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    pub static USED: AtomicU64 = AtomicU64::new(0);
    pub static FELL_BACK: AtomicU64 = AtomicU64::new(0);

    #[cfg(windows)]
    type GetByName = unsafe extern "system" fn(*const u16, i32, *mut core::ffi::c_void, u32) -> i32;

    /// FILE_STAT_BASIC_INFORMATION (winbase.h).
    #[cfg(windows)]
    #[repr(C)]
    #[derive(Default)]
    struct StatBasic {
        file_id: i64,
        creation_time: i64,
        last_access_time: i64,
        last_write_time: i64,
        change_time: i64,
        allocation_size: i64,
        end_of_file: i64,
        file_attributes: u32,
        reparse_tag: u32,
        number_of_links: u32,
        device_type: u32,
        device_characteristics: u32,
        reserved: u32,
        volume_serial_number: i64,
        file_id_128: [u8; 16],
    }

    #[cfg(windows)]
    fn func() -> Option<GetByName> {
        static F: std::sync::OnceLock<Option<GetByName>> = std::sync::OnceLock::new();
        *F.get_or_init(|| {
            #[cfg(any(debug_assertions, feature = "test-hooks"))]
            if std::env::var("ALBUMEN_TEST_STAT_BYNAME").is_ok_and(|v| v == "off") {
                return None;
            }
            use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
            let name: Vec<u16> = "kernelbase.dll\0".encode_utf16().collect();
            // SAFETY: a NUL-terminated module name; kernelbase is always loaded.
            let m = unsafe { GetModuleHandleW(name.as_ptr()) };
            if m.is_null() {
                return None;
            }
            // SAFETY: a NUL-terminated export name on a loaded module.
            let f = unsafe { GetProcAddress(m, c"GetFileInformationByName".as_ptr().cast()) }?;
            // SAFETY: the documented signature of GetFileInformationByName.
            Some(unsafe {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, GetByName>(f)
            })
        })
    }

    pub fn available() -> bool {
        #[cfg(windows)]
        return func().is_some();
        #[cfg(not(windows))]
        false
    }

    /// The stamp by name, or None (the caller uses the handle path).
    #[cfg(windows)]
    pub fn stamp(p: &std::path::Path) -> Option<(std::time::SystemTime, u64)> {
        use std::os::windows::ffi::OsStrExt;
        const FILE_STAT_BASIC_BY_NAME_INFO: i32 = 3;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        let f = func()?;
        let w: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut b = StatBasic::default();
        // SAFETY: a NUL-terminated wide path and a buffer of the size passed.
        let ok = unsafe {
            f(
                w.as_ptr(),
                FILE_STAT_BASIC_BY_NAME_INFO,
                (&mut b as *mut StatBasic).cast(),
                std::mem::size_of::<StatBasic>() as u32,
            )
        } != 0;
        if !ok
            || b.change_time <= 0
            || b.last_write_time <= 0
            || b.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            FELL_BACK.fetch_add(1, Relaxed);
            return None;
        }
        // FILETIME ticks (100 ns since 1601) to SystemTime, as std does.
        const EPOCH_DIFF: i64 = 116_444_736_000_000_000;
        let t = b.last_write_time - EPOCH_DIFF;
        let when = if t >= 0 {
            std::time::UNIX_EPOCH + std::time::Duration::from_nanos(t as u64 * 100)
        } else {
            std::time::UNIX_EPOCH - std::time::Duration::from_nanos((-t) as u64 * 100)
        };
        USED.fetch_add(1, Relaxed);
        super::CHANGETIME_KEYS.fetch_add(1, Relaxed);
        Some((when, b.change_time as u64))
    }

    pub fn json() -> serde_json::Value {
        serde_json::json!({
            "available": available(),
            "used": USED.load(Relaxed),
            "fell_back": FELL_BACK.load(Relaxed),
        })
    }
}

/// The NTFS/ReFS ChangeTime (100 ns ticks), from a handle opened for
/// attributes only (directories too, via FILE_FLAG_BACKUP_SEMANTICS).
/// None if it can't be read or is zero (the filesystem keeps none).
#[cfg(windows)]
fn change_time(p: &Path) -> Option<u64> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_READ_ATTRIBUTES,
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(p)
        .ok()?;
    let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for the call and the buffer is a
    // FILE_BASIC_INFO of the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    } != 0;
    if !ok || basic.ChangeTime == 0 {
        return None;
    }
    CHANGETIME_KEYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Some(basic.ChangeTime as u64)
}

/// A tombstone's stamp and verdict from ONE open handle (Windows): the
/// stamp (LastWriteTime as std's `modified()` gives it, and ChangeTime) is
/// taken before the read, as [`read_tomb_quiet`] does elsewhere. A file not
/// a plain file, or a stamp that can't be read, gets no stamp (untrusted,
/// read again next time); an unreadable one is an Err (hidden). None for
/// a directory or reparse point (or an open failure): the caller takes the
/// usual path (stat, ChangeTime, read), which follows links as before.
#[cfg(windows)]
#[allow(clippy::type_complexity)]
fn stamp_and_read_windows(p: &Path) -> Option<(Option<(SystemTime, u64)>, Result<bool, String>)> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(p)
    {
        Ok(f) => f,
        Err(_) => return None,
    };
    let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for the call and the buffer is a
    // FILE_BASIC_INFO of the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    } != 0;
    if ok && basic.FileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return None;
    }
    // 100 ns ticks since 1601, as std converts LastWriteTime for modified().
    const TO_UNIX: i64 = 116_444_736_000_000_000;
    let stamp = if ok && basic.ChangeTime != 0 && basic.LastWriteTime >= TO_UNIX {
        CHANGETIME_KEYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let t = SystemTime::UNIX_EPOCH
            + std::time::Duration::from_nanos(((basic.LastWriteTime - TO_UNIX) as u64) * 100);
        Some((t, basic.ChangeTime as u64))
    } else {
        KEY_FAILURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        None
    };
    // XO 03:22Z (2): NTFS only promises a file's times are right once the
    // handle that changed it is closed, so a writer still holding the file
    // open may have changed bytes the stamp does not show yet. Fail closed:
    // the stamp is kept only if the size and times are the same before and
    // after the read on this handle and the bytes read are the whole file;
    // otherwise the tombstone is untrusted and read again next time (the
    // writer's close then changes the times, which forces a read anyway).
    let size_before = end_of_file(&file);
    let mut bytes = Vec::new();
    let verdict = match file.read_to_end(&mut bytes) {
        Ok(_) => albumen_ingest::hides::parse_receiver_tombstone(&bytes),
        Err(err) => Err(format!("could not read ({err})")),
    };
    let mut again: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    let ok2 = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileBasicInfo,
            (&mut again as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    } != 0;
    let steady = ok2
        && again.ChangeTime == basic.ChangeTime
        && again.LastWriteTime == basic.LastWriteTime
        && size_before.is_some()
        && size_before == end_of_file(&file)
        && size_before == Some(bytes.len() as u64);
    if stamp.is_some() && !steady {
        WRITER_UNTRUSTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    Some((stamp.filter(|_| steady), verdict))
}

/// A file's size from its handle (FileStandardInfo), as NTFS keeps it now.
#[cfg(windows)]
fn end_of_file(file: &std::fs::File) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileStandardInfo, GetFileInformationByHandleEx, FILE_STANDARD_INFO,
    };
    let mut info: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for the call and the buffer is a
    // FILE_STANDARD_INFO of the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as _,
            FileStandardInfo,
            (&mut info as *mut FILE_STANDARD_INFO).cast(),
            std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
        )
    } != 0;
    ok.then_some(info.EndOfFile as u64)
}

/// Tombstones left untrusted because their size or times moved during
/// the read (a writer still open, Windows): `hide_writer_untrusted`.
static WRITER_UNTRUSTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(not(windows))]
fn change_time(_: &Path) -> Option<u64> {
    None
}

/// Largest stamped file (a tombstone) hashed whole; tombstones are tiny.
const CONTENT_KEY_MAX: u64 = 16 * 1024;

/// Portable key: a hash of a stamped file's bytes, so a same-size rewrite
/// with its mtime set back (hidden true <-> false) is seen. A file over the
/// cap or that can't be read gets a fresh key every time: it is always
/// re-read (caching is off for it).
fn content_key(p: &Path, m: &std::fs::Metadata) -> u64 {
    use std::hash::{Hash, Hasher};
    static UNSTABLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let fresh = || UNSTABLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) | 1 << 63;
    if m.len() > CONTENT_KEY_MAX {
        return fresh();
    }
    match std::fs::read(p) {
        Ok(bytes) => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut h);
            h.finish()
        }
        Err(_) => fresh(),
    }
}

fn portable_key(p: &Path, m: &std::fs::Metadata) -> u64 {
    use std::hash::{Hash, Hasher};
    if !m.is_dir() {
        return m.len().wrapping_mul(31).wrapping_add(content_key(p, m));
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut count = 0u64;
    let mut tombs: Vec<(String, u64)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            count += 1;
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(albumen_ingest::hides::TOMBSTONE_SUFFIX) {
                tombs.push((name, e.metadata().map_or(0, |m| m.len())));
            }
        }
    }
    tombs.sort();
    count.hash(&mut h);
    tombs.hash(&mut h);
    h.finish()
}

/// Family log directories (`members/<m>/log`), or none outside a family
/// library. Their own mtimes change when an entry is added.
fn family_logs(library: &Path) -> Vec<PathBuf> {
    if !library.join("genesis.json").is_file() {
        return Vec::new();
    }
    let mut out = vec![library.join("members")];
    if let Ok(rd) = std::fs::read_dir(library.join("members")) {
        for e in rd.flatten() {
            out.push(e.path().join("log"));
        }
    }
    out.sort();
    out
}

/// The listed paths hidden right now, and the hide-state version.
///
/// Incremental (XO 02:04Z): each request stats every photo directory (off
/// Unix: lists it, for the entry count and tombstone names and sizes). A
/// directory whose stamp changed, or that was stamped in the same tick, is
/// listed again and only its new or changed tombstones are read. In an
/// unchanged directory only tombstones that do NOT hide right now
/// (`"hidden": false`, or unreadable) are stamped (Unix: ctime; elsewhere a
/// content hash) and re-read on change, so a hide (false -> true, also a
/// same-size swap with mtimes set back) applies on the next request. A
/// tombstone that hides is re-read when its directory changes (a rename
/// replace, as albumen's own hide and unhide do) or at the next listing;
/// an in-place rewrite to unhide waits for that (docs/m7-hide-limits.md).
/// Fails closed: a directory that can't be listed hides its photos, and an
/// unreadable tombstone hides its photo and sets the quiet line.
fn hidden_for(
    server: &Server,
    v: &Arc<LibraryView>,
) -> (Arc<std::collections::HashSet<String>>, u64) {
    use albumen_ingest::hides::TOMBSTONE_SUFFIX;
    let lib = &server.config.library;
    hide_diag::start();
    let req_io0 = TOMB_IO.load(std::sync::atomic::Ordering::Relaxed);
    let is_req = !APPLY_ONLY.get();
    // XO 11:51Z (4)/(2): a request stamps every folder (and its carried and
    // non-hiding tombstones) on the hide threads before taking FRESH, and
    // lists the pending folders that moved; used under the lock only for
    // the same generation (else stamped inline: fail closed).
    let own_pre = is_req
        && req_prestamp_on()
        && PRESTAMP.with(|p| p.borrow().is_none())
        && match prestamp_snapshot(lib) {
            Some(p) => {
                PRESTAMP.with(|c| *c.borrow_mut() = Some(p));
                true
            }
            None => false,
        };
    let _pre_guard = PrestampGuard(own_pre);
    hide_diag::mark("prestamp");
    let req_t0 = std::time::Instant::now();
    let mut fresh = FRESH.lock().unwrap();
    let mut hold = lock_hold::Hold::start();
    let req_lock_us = req_t0.elapsed().as_micros() as u64;
    let mut req_keep_dirs = 0u64;
    hide_diag::mark("lock");
    if fresh.as_ref().is_some_and(|f| f.generation > v.generation) {
        GEN_BACKWARDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    if fresh.as_ref().is_none_or(|f| f.generation != v.generation) {
        // Grouped by borrowed folder name (one String per folder, not per
        // photo): this runs on the first request of every re-walk.
        let mut by_dir: std::collections::BTreeMap<&str, Vec<u32>> = Default::default();
        for i in 0..v.len() as u32 {
            let d = v.path(i).rsplit_once('/').map_or("", |(d, _)| d);
            by_dir.entry(d).or_default().push(i);
        }
        let version = fresh.as_ref().map_or(0, |f| f.version + 1);
        set_window_for(lib);
        // A post-sync rebuild keeps each folder's state (stamp, trust and
        // tombstones, XO 03:12Z): a folder whose stamp is unchanged and
        // trusted is not listed again, as within one generation, so the
        // first check after a sync lists and reads only what changed. Its
        // trust rests on the same stamp test, so this stays fail-closed.
        let (mut carried, primed, prev, (hard, hard_w)) = match fresh.take() {
            Some(old) => {
                let dir_idx = old
                    .dirs
                    .iter()
                    .enumerate()
                    .map(|(i, d)| (d.clone(), i))
                    .collect();
                let prev = Prev {
                    dir_idx,
                    photos_in: old.photos_in,
                    base: old.base,
                    hidden: old.hidden,
                };
                (
                    old.dirs
                        .into_iter()
                        .zip(old.state)
                        .collect::<std::collections::HashMap<_, _>>(),
                    old.primed,
                    Some(prev),
                    (old.hard, old.hard_w),
                )
            }
            None => (Default::default(), false, None, Default::default()),
        };
        let (dirs, photos_in): (Vec<String>, Vec<Vec<u32>>) =
            by_dir.into_iter().map(|(d, p)| (d.to_string(), p)).unzip();
        let mut state: Vec<DirState> = dirs
            .iter()
            .map(|d| carried.remove(d).unwrap_or_default())
            .collect();
        // A folder still pending across the re-walk withholds what it did,
        // plus every photo the old view did not have (nothing new shows
        // before its listing is confirmed; fail closed).
        if let Some(prev) = &prev {
            for ((d, ds), photos) in dirs.iter().zip(state.iter_mut()).zip(&photos_in) {
                if ds.pending.is_none() || ds.keep.all {
                    continue;
                }
                let old: std::collections::HashSet<&str> = prev
                    .dir_idx
                    .get(d)
                    .map(|&k| {
                        prev.photos_in[k]
                            .iter()
                            .map(|&p| prev.base.path(p))
                            .collect()
                    })
                    .unwrap_or_default();
                let add: Vec<String> = photos
                    .iter()
                    .map(|&p| v.path(p))
                    .filter(|p| !old.contains(p))
                    .map(str::to_string)
                    .collect();
                if !add.is_empty() {
                    Arc::make_mut(&mut ds.keep).set.extend(add);
                }
            }
        }
        *fresh = Some(Fresh {
            generation: v.generation,
            dirs,
            photos_in,
            base: Arc::clone(v),
            state,
            family: None,
            primed,
            rebuild: true,
            version,
            hidden: Default::default(),
            withheld: Default::default(),
            hard,
            hard_w,
            built: Vec::new(),
            cver: Vec::new(),
            contrib: Vec::new(),
            hard_n: Default::default(),
            fam_contrib: Vec::new(),
            fam_dirty: true,
            grew: false,
            grew_sent: Default::default(),
            grew_epoch: WALK_FAILURES.load(std::sync::atomic::Ordering::SeqCst),
            prev,
        });
    }
    hide_diag::mark("init");
    let mut f = fresh.as_mut().unwrap();
    if APPLY_ONLY.get()
        && PRESTAMP.with(|p| {
            p.borrow()
                .as_ref()
                .is_some_and(|p| p.generation != f.generation || test_always_stale())
        })
    {
        // The stamps are for another generation: apply nothing and run
        // again with new ones (fail closed; never a mismatched view).
        PRESTAMP.with(|p| *p.borrow_mut() = None);
        APPLY_STALE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        APPLY_AGAIN.store(true, std::sync::atomic::Ordering::SeqCst);
        return (Arc::clone(&f.hidden), f.version);
    }
    if !APPLY_ONLY.get()
        && PRESTAMP.with(|p| {
            p.borrow()
                .as_ref()
                .is_some_and(|p| p.generation != f.generation)
        })
    {
        PRESTAMP.with(|p| *p.borrow_mut() = None);
        PRESTAMP_REQ_STALE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Windows 8fed753 m7_no_flicker_changetime: the first request of
        // every re-walk dropped its stamps (taken for the old generation)
        // and stamped and read every tombstone under the lock (req hold
        // 22 ms, 300 io). Its own stamps are taken once more, off the
        // lock, for the generation just built, and used only if it is
        // still the generation under the lock again (else inline, as
        // before: fail closed).
        if own_pre {
            drop(hold);
            drop(fresh);
            let again = prestamp_snapshot(lib);
            fresh = FRESH.lock().unwrap();
            hold = lock_hold::Hold::start();
            f = fresh.as_mut().unwrap();
            if let Some(p) = again.filter(|p| p.generation == f.generation) {
                PRESTAMP.with(|c| *c.borrow_mut() = Some(p));
                PRESTAMP_REQ_REDONE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    let v = Arc::clone(&f.base);
    // With pre-taken stamps, "same tick" is judged as of when they were
    // taken (never later: a later time could trust a stamp that was racy).
    let checked_at = PRESTAMP
        .with(|p| p.borrow().as_ref().map(|p| p.taken_at))
        .map_or_else(SystemTime::now, |t| t.min(SystemTime::now()));
    let primed = f.primed;
    // An unchanged folder: stamp only its non-hiding tombstones (inline,
    // cheap). Returns whether the hidden set may have changed.
    let cheap = |ds: &mut DirState| -> bool {
        let mut changed = false;
        {
            for (rel, t) in ds.tombs.iter_mut() {
                // A tombstone that hides is not re-read in an unchanged
                // folder (even in its first tick): only an unhide or a note
                // change could follow, and those wait for a folder change.
                if t.verdict == Ok(true) {
                    // PL 14:36Z (1): bounded age. Past HID_REVERIFY it is
                    // stat'ed again (from the prestamp, off the lock) and
                    // read again if its stamp moved or is not trusted.
                    if t.seen.elapsed() < HID_REVERIFY || trust_cache_mutant() {
                        continue;
                    }
                    let st = stamp_rel(lib, rel, true);
                    if st.is_some() && st == t.stamp && trusted_at(&st, checked_at) {
                        t.seen = std::time::Instant::now();
                        HID_REVERIFIED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        continue;
                    }
                    HID_AGE_REREADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let new = read_tomb_at(lib, rel, checked_at, &t.stamp);
                    changed |= new.verdict != t.verdict;
                    *t = new;
                    continue;
                }
                if t.trusted && t.stamp.is_some() && stamp_rel(lib, rel, true) == t.stamp {
                    if key_kind() == KeyKind::Portable {
                        // mtime() hashed the bytes off Unix.
                        TOMB_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    continue;
                }
                let new = read_tomb_at(lib, rel, checked_at, &t.stamp);
                changed |= new.verdict != t.verdict;
                *t = new;
            }
        }
        if changed {
            ds.ver = next_ver();
        }
        changed
    };
    // Stamp every folder first (one stat each). Unchanged trusted folders
    // take the cheap path; the rest are listed again and their tombstones
    // read on up to 8 threads. Before the first answer that is done in
    // full; after it, the request waits only if a shown photo would blink (BLINK_BUDGET)
    // and every folder not done by then stays pending (its photos withheld
    // but for the carried show, fail closed) until the background finishes it (XO 03:22Z),
    // so a request never waits on thousands of tombstone reads.
    let mut changed = !primed;
    let drain_t0 = std::time::Instant::now();
    changed |= drain_relists(f);
    let req_drain_us = drain_t0.elapsed().as_micros() as u64;
    hide_diag::mark("drain");
    // XO 12:47Z: folder stamps come from the prestamp (taken outside FRESH,
    // in parallel); any folder it lacks is stat'ed here on up to
    // `hide_threads()` threads at once (not one after another: Windows 10k
    // dirst was 161 ms serial, one folder 72 ms). Every folder is stamped.
    let sts: Vec<_> = dir_stamps(lib, &f.dirs);
    hide_diag::mark("dirst");
    dirst_t::pass(f.dirs.len());
    let mut jobs: Vec<RelistJob> = Vec::new();
    // Pending folders that changed after they were handed over: their
    // carried show is checked again below.
    let mut moved: Vec<RelistJob> = Vec::new();
    for (i, ((d, ds), st)) in f.dirs.iter().zip(f.state.iter_mut()).zip(sts).enumerate() {
        if let Some(since) = ds.pending {
            // XO 08:24Z (c): the rsync-style flake. A folder still being
            // listed in the background (its listing started before a hide
            // arrived) kept the carried show computed at hand-over, so a
            // photo whose tombstone came after it stayed shown (fail open)
            // until that stale listing landed. When the folder's stamp
            // moved (or is not yet trusted) the show is re-checked against
            // the tombstones present now, none of them trusted (fail
            // closed); the listing itself is redone when it lands.
            // XO FRAGO 08:40Z D2: a show tombstone rewritten in place (no
            // rename) need not move the folder's stamp, so each carried
            // show is stamped too; one that changed is dropped from the
            // carried show (untrusted below: fail closed).
            let mut shows_moved = false;
            if primed && !ds.sent_shows.is_empty() {
                let still: Vec<_> = ds
                    .sent_shows
                    .iter()
                    .filter(|(rel, s)| stamp_rel(lib, rel, false) == Some(*s))
                    .cloned()
                    .collect();
                if still.len() != ds.sent_shows.len() {
                    shows_moved = true;
                    ds.sent_shows = Arc::new(still);
                }
            }
            if primed && (shows_moved || st != ds.sent_st || !trusted_at(&ds.sent_st, checked_at)) {
                ds.sent_st = st;
                let mut probe = DirState::default();
                for (rel, stamp) in ds.sent_shows.iter() {
                    probe.tombs.insert(
                        rel.clone(),
                        TombState {
                            stamp: Some(*stamp),
                            trusted: true,
                            verdict: Ok(false),
                            seen: std::time::Instant::now(),
                        },
                    );
                }
                moved.push(RelistJob {
                    i,
                    dir: d.clone(),
                    ds: probe,
                    st,
                });
            }
            match ds.retry_at {
                // A listing that kept panicking: sent again after its
                // backoff (XO 04:41Z (4)); shown photos stay under `keep`.
                Some(t) if std::time::Instant::now() < t => continue,
                Some(_) => {
                    eprintln!(
                        "albumen gui: hide: listing {d} again after {} failed tries",
                        ds.fails
                    );
                }
                None => {
                    // XO 03:36Z (5): a folder never stays pending silently. A
                    // worker that died or hangs is logged and the folder sent
                    // again (its photos stay withheld meanwhile).
                    if since.elapsed() < PENDING_LIMIT {
                        continue;
                    }
                    eprintln!(
                        "albumen gui: hide: {d} still pending after {:?}; listing it again",
                        since.elapsed()
                    );
                    REDISPATCHED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        if primed && ds.trusted && st.is_some() && st == ds.stamp {
            changed |= cheap(ds);
        } else if APPLY_ONLY.get() {
            // A worker applying its results starts no re-list; the next
            // request does.
        } else {
            let fails = ds.fails;
            let taken = std::mem::take(ds);
            ds.fails = fails;
            ds.pending = Some(std::time::Instant::now());
            ds.sent_st = st;
            ds.sent_shows = Arc::new(
                taken
                    .tombs
                    .iter()
                    .filter(|(_, t)| t.trusted && t.verdict == Ok(false))
                    .filter_map(|(r, t)| Some((r.clone(), t.stamp?)))
                    .collect(),
            );
            jobs.push(RelistJob {
                i,
                dir: d.clone(),
                ds: taken,
                st,
            });
        }
    }
    hide_diag::mark("stamps");
    if !moved.is_empty() {
        let (keeps, _) = keep_shown(lib, f, &moved);
        for (j, keep) in moved.iter().zip(keeps) {
            f.state[j.i].keep = Arc::new(keep);
            f.state[j.i].ver = next_ver();
        }
        changed = true;
    }
    // Folders (index in `f`) where a shown photo would blink out.
    let mut blinking: std::collections::HashSet<usize> = Default::default();
    if !jobs.is_empty() && primed {
        // Which photos of each folder about to go pending stay on screen:
        // one stat of each shown photo's own tombstone, on up to 8 threads.
        let probe = inline_t::start();
        let t = probe.t;
        req_keep_dirs = jobs.len() as u64;
        let (keeps, b) = keep_shown(lib, f, &jobs);
        let keep_done = t.elapsed();
        for ((j, keep), b) in jobs.iter().zip(keeps).zip(b) {
            f.state[j.i].keep = Arc::new(keep);
            if b && !blink_wait_mutant() {
                blinking.insert(j.i);
            }
        }
        let us = t.elapsed().as_micros() as u64;
        KEEP_STAT_LAST_US.store(us, std::sync::atomic::Ordering::Relaxed);
        KEEP_STAT_MAX_US.fetch_max(us, std::sync::atomic::Ordering::Relaxed);
        inline_t::record(inline_t::KEEP, &probe, || {
            format!(
                "dirs={} keep_shown_ms={:.2} store_ms={:.2} {}",
                jobs.len(),
                keep_done.as_secs_f64() * 1e3,
                (t.elapsed() - keep_done).as_secs_f64() * 1e3,
                keep_detail_get()
            )
        });
    }
    hide_diag::mark("keep");
    // The previous view has served once this generation has been checked.
    if !APPLY_ONLY.get() {
        f.prev = None;
    }
    if !jobs.is_empty() {
        changed = true;
        // Folders that would blink are listed first, so the wait for them
        // is not spent behind the others.
        jobs.sort_by_key(|j| !blinking.contains(&j.i));
        let rx = spawn_relists(lib.to_path_buf(), jobs, checked_at, f.generation);
        // XO 12:30Z (1): the wait for folders that would blink is spent
        // with FRESH released (the re-lists' I/O and a panicked worker's
        // full budget were counted as lock hold: 40 ms box, 301 ms Windows
        // 10k). Results are collected here and applied once the lock is
        // taken again, only for the same generation (else fail closed).
        if primed && !blinking.is_empty() && req_wait_unlocked_on() {
            let gen = f.generation;
            let deadline = std::time::Instant::now() + BLINK_BUDGET;
            drop(hold);
            drop(fresh);
            // Race test: a re-walk replaces the state while the lock is out.
            #[cfg(any(debug_assertions, feature = "test-hooks"))]
            if std::fs::remove_file(lib.join(".albumen-test-bump-gen")).is_ok() {
                if let Some(x) = FRESH.lock().unwrap().as_mut() {
                    x.generation = x.generation.wrapping_add(1_000_000);
                }
            }
            let mut got = Vec::new();
            let mut left = blinking.clone();
            while !left.is_empty() {
                let Ok(done) =
                    rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                else {
                    break;
                };
                if done.generation == gen {
                    left.remove(&done.i);
                }
                got.push(done);
            }
            fresh = FRESH.lock().unwrap();
            hold = lock_hold::Hold::start();
            let same = fresh.as_ref().is_some_and(|x| x.generation == gen);
            if !same {
                // A re-walk replaced the state meanwhile: the results go
                // to the shared queue (dropped there for the old
                // generation) and this answer withholds every photo of
                // the view it was asked for (fail closed; never a show
                // judged against another generation's state).
                RELISTS.lock().unwrap().push(rx);
                REQ_RETAKE_STALE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                drop(hold);
                drop(fresh);
                // The last good grid stays: photos the last served view
                // did not hold stay out; nothing new is shown on this
                // answer. With no served view yet, everything is withheld.
                let last = FILTERED
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|(w, _)| w.upgrade());
                let shown: Option<std::collections::HashSet<&str>> = last
                    .as_ref()
                    .map(|l| (0..l.len() as u32).map(|i| l.path(i)).collect());
                let all: std::collections::HashSet<String> = (0..v.len() as u32)
                    .map(|i| v.path(i))
                    .filter(|p| !shown.as_ref().is_some_and(|s| s.contains(p)))
                    .map(str::to_string)
                    .collect();
                let ver = RETAKE_VERSION_BIT
                    | REQ_RETAKE_STALE.load(std::sync::atomic::Ordering::Relaxed);
                hide_diag::mark("wait");
                return (Arc::new(all), ver);
            }
            f = fresh.as_mut().unwrap();
            // PL ruling (post-sync, 2): the re-lock and the apply count
            // against the budget. Results for the blinking folders are
            // applied (they are what the wait was for); others past the
            // deadline go to the background applier with the rest.
            let (later_tx, later_rx) = std::sync::mpsc::channel();
            for done in got {
                let for_blink = done.generation == f.generation && blinking.contains(&done.i);
                if !for_blink && std::time::Instant::now() >= deadline {
                    let _ = later_tx.send(done);
                    continue;
                }
                if done.generation == f.generation {
                    blinking.remove(&done.i);
                }
                apply_relist(f, done);
            }
            drop(later_tx);
            // Folders not in by the deadline finish in the background.
            let mut q = RELISTS.lock().unwrap();
            q.push(later_rx);
            q.push(rx);
            drop(q);
        } else {
            // Once primed the request does not wait at all (XO 04:08Z): the
            // per-photo carried show keeps what is on screen, and a coalescing
            // background applier puts finished folders (and the rebuilt view)
            // in place. Only the very first answer is done in full.
            let waits = primed && !blinking.is_empty();
            let deadline = primed.then(|| {
                std::time::Instant::now()
                    + if !blinking.is_empty() {
                        BLINK_BUDGET
                    } else {
                        Default::default()
                    }
            });
            loop {
                let got = match deadline {
                    None => rx.recv().ok(),
                    Some(t) => rx
                        .recv_timeout(t.saturating_duration_since(std::time::Instant::now()))
                        .ok(),
                };
                match got {
                    Some(done) => {
                        // Waiting is only for the folders that would blink:
                        // once they are in, the rest finish in the background
                        // (their shown photos stay under `keep`), XO 05:41Z (2).
                        if done.generation == f.generation {
                            blinking.remove(&done.i);
                        }
                        apply_relist(f, done);
                        if waits && blinking.is_empty() {
                            break;
                        }
                        // XO 08:36Z (2), D3: the budget bounds the whole wait,
                        // applying included. Results that arrive inside it were
                        // applied one after another past the deadline (380k/10k
                        // first request after a sync: wait 103 ms against the
                        // 40 ms budget); past it the rest go to the background
                        // applier (their shown photos stay under `keep`).
                        if deadline.is_some_and(|t| std::time::Instant::now() >= t) {
                            break;
                        }
                    }
                    None => break,
                }
            }
            // Whatever is still running reports through the shared queue.
            RELISTS.lock().unwrap().push(rx);
        }
    }
    hide_diag::mark("wait");
    PENDING_DIRS.store(
        f.state.iter().filter(|d| d.pending.is_some()).count() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    if lib.join("genesis.json").is_file() {
        let st: Vec<_> = family_logs(lib).iter().map(|p| mtime(p)).collect();
        let fresh_family = f
            .family
            .as_ref()
            .is_some_and(|fam| fam.trusted && fam.stamp == st);
        if !fresh_family {
            let paths: Vec<String> = (0..v.len() as u32).map(|i| v.path(i).to_string()).collect();
            let h = albumen_ingest::hides::hidden_paths(lib, &paths, None);
            for err in &h.errors {
                eprintln!("albumen gui: hide: {}", err.replace('\n', ": "));
            }
            let trusted = st.iter().all(|s| trusted_at(s, checked_at));
            f.family = Some(FamilyState {
                stamp: st,
                trusted,
                paths: h.paths.into_iter().collect(),
                errors: h.errors,
            });
            f.fam_dirty = true;
            changed = true;
        }
    } else if f.family.take().is_some() {
        f.fam_dirty = true;
        changed = true;
    }
    f.primed = true;
    changed |= std::mem::take(&mut f.rebuild);
    if !changed {
        return (Arc::clone(&f.hidden), f.version);
    }
    let probe = inline_t::start();
    let built = probe.t;
    // The hard-hidden set, kept up to date per changed folder: a folder
    // whose state version is unchanged since the last build is skipped, so
    // a request with one changed folder does not walk every tombstone.
    let mut hard = std::mem::take(&mut f.hard);
    let full = f.cver.len() != f.state.len();
    let old_full = full.then(|| Arc::clone(&hard));
    if full {
        f.cver = vec![u64::MAX; f.state.len()];
        f.contrib = vec![Contrib::default(); f.state.len()];
        f.hard_n.clear();
        f.fam_contrib.clear();
        f.fam_dirty = true;
        hard = Default::default();
    }
    let mut added: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut watch_changed = full;
    let mut errors_changed = full;
    // XO 12:33Z (b): phase times inside the hard-set build, so a recurring
    // 69 ms outlier (j-40k-ps1, hard_ms 69.0) names its phase.
    let hard_shared = Arc::strong_count(&hard) > 1;
    let mut n_dirs = 0usize;
    let t_cow;
    let t_dirs;
    {
        let hs = Arc::make_mut(&mut hard);
        t_cow = built.elapsed();
        let hard_n = &mut f.hard_n;
        let mut swap =
            |old: &[String], new: &[String], added: &mut Vec<String>, removed: &mut Vec<String>| {
                let o: std::collections::HashSet<&str> = old.iter().map(String::as_str).collect();
                let n: std::collections::HashSet<&str> = new.iter().map(String::as_str).collect();
                for p in old.iter().filter(|p| !n.contains(p.as_str())) {
                    if let Some(c) = hard_n.get_mut(p) {
                        *c -= 1;
                        if *c == 0 {
                            hard_n.remove(p);
                            hs.remove(p);
                            removed.push(p.clone());
                        }
                    }
                }
                for p in new.iter().filter(|p| !o.contains(p.as_str())) {
                    let c = hard_n.entry(p.clone()).or_insert(0);
                    *c += 1;
                    if *c == 1 {
                        hs.insert(p.clone());
                        added.push(p.clone());
                    }
                }
            };
        for (i, (ds, photos)) in f.state.iter().zip(&f.photos_in).enumerate() {
            if f.cver[i] == ds.ver {
                continue;
            }
            f.cver[i] = ds.ver;
            n_dirs += 1;
            let mut c = Contrib::default();
            for (rel, t) in &ds.tombs {
                c.tombs.push(rel.clone());
                let hides = match &t.verdict {
                    Ok(h) => *h,
                    Err(e) => {
                        c.errors.push(e.clone());
                        true
                    }
                };
                if hides {
                    if let Some(o) = rel.strip_suffix(TOMBSTONE_SUFFIX) {
                        c.hides.push(o.to_string());
                    }
                }
            }
            if ds.unlisted {
                c.hides
                    .extend(photos.iter().map(|&k| v.path(k).to_string()));
            }
            let old = std::mem::take(&mut f.contrib[i]);
            watch_changed |= old.tombs != c.tombs;
            errors_changed |= old.errors != c.errors;
            swap(&old.hides, &c.hides, &mut added, &mut removed);
            f.contrib[i] = c;
        }
        t_dirs = built.elapsed();
        if std::mem::take(&mut f.fam_dirty) {
            let new: Vec<String> = f
                .family
                .as_ref()
                .map_or(Vec::new(), |fam| fam.paths.clone());
            let old = std::mem::take(&mut f.fam_contrib);
            swap(&old, &new, &mut added, &mut removed);
            f.fam_contrib = new;
            errors_changed = true;
        }
    }
    let t_fam = built.elapsed();
    if let Some(old) = &old_full {
        added = hard.iter().filter(|p| !old.contains(*p)).cloned().collect();
        removed = old.iter().filter(|p| !hard.contains(*p)).cloned().collect();
    }
    let t_diff = built.elapsed();
    if errors_changed {
        let mut errors: Vec<String> = f
            .contrib
            .iter()
            .flat_map(|c| c.errors.iter().cloned())
            .collect();
        if let Some(fam) = &f.family {
            errors.extend(fam.errors.iter().cloned());
        }
        set_hide_note(hide_note(&errors));
    }
    let t_note = built.elapsed();
    if watch_changed {
        *HIDE_WATCH.lock().unwrap() = Some(std::sync::Arc::new(
            f.contrib
                .iter()
                .flat_map(|c| c.tombs.iter().cloned())
                .collect(),
        ));
    }
    let t_hard = built.elapsed();
    let hidden: &std::collections::HashSet<String> = &hard;
    // An unhide needs the photo back, which the view no longer holds: list
    // again in the background (hides only ever narrow the view here). A
    // photo only withheld (pending folder) is in the base view, so putting
    // that back is enough. The photos that left the hard set are `removed`
    // (plus `hard_w`), so only those are walked here.
    // (Checked after the withheld update below: a hard-hidden photo whose
    // folder just went pending moves from the hard set to the withheld set,
    // which is not an unhide; testing it against the old withheld set made
    // every re-list of a folder with tombstones look like one, and each
    // re-walked the library: XO 05:06Z (c).)
    let mut unhid = false;
    // The withheld set is updated in place, folder by folder: only folders
    // whose pending flag or keep set changed since the last build are
    // revisited, so the cost follows the changed folders, not the library
    // (XO 05:00Z (a)). A new generation starts from empty.
    let new_gen = f.built.len() != f.state.len();
    if new_gen {
        f.built = vec![(false, Default::default()); f.state.len()];
        let old: Vec<String> = f.withheld.drain().collect();
        // Photos withheld under the old generation all count as changed.
        let hidden_all = Arc::make_mut(&mut f.hidden);
        // (A new generation is a full build: `old_full` is the old hard set.)
        for p in old {
            if !old_full.as_ref().is_some_and(|h| h.contains(&p)) {
                hidden_all.remove(&p);
            }
        }
    }
    let mut touched: Vec<String> = Vec::new();
    let mut released = false;
    for (i, (ds, photos)) in f.state.iter().zip(&f.photos_in).enumerate() {
        let now = (ds.pending.is_some(), &ds.keep);
        let i_photos = photos;
        let was = f.built[i].clone();
        if was.0 == now.0 && (!now.0 || Arc::ptr_eq(&was.1, now.1)) {
            continue;
        }
        let mut visit = |p: &str, f_withheld: &mut std::collections::HashSet<String>| {
            let w0 = was.0 && was.1.holds(p);
            let w1 = now.0 && now.1.holds(p);
            if w0 == w1 {
                return;
            }
            if w1 {
                f_withheld.insert(p.to_string());
            } else {
                f_withheld.remove(p);
                released |= !hidden.contains(p);
            }
            touched.push(p.to_string());
        };
        if (was.0 && was.1.all) || (now.0 && now.1.all) {
            for &k in i_photos {
                visit(v.path(k), &mut f.withheld);
            }
        } else {
            let mut seen = std::collections::HashSet::new();
            for p in was.1.set.iter().chain(&now.1.set) {
                if seen.insert(p.as_str()) {
                    visit(p, &mut f.withheld);
                }
            }
        }
        f.built[i] = (now.0, Arc::clone(now.1));
    }
    let withheld = &f.withheld;
    // A photo hidden, then withheld while its folder was pending, then
    // shown is an unhide too: test against the hard-hidden set, not only
    // the photos withheld at the last check (the base view lacks it).
    if let Some(p) = removed
        .iter()
        .chain(&f.hard_w)
        .find(|p| !hidden.contains(*p) && !withheld.contains(*p))
    {
        unhid = true;
        rewalk_cause(format!("unhid {p}"));
    }
    // Hard-hidden before and now only withheld; walks the (small) hard sets.
    let hard_w: std::collections::HashSet<String> = removed
        .iter()
        .chain(&f.hard_w)
        .filter(|p| withheld.contains(*p) && !hidden.contains(*p))
        .cloned()
        .collect();
    // The served set (hard plus withheld) changes only at the touched
    // photos and where the hard set changed.
    touched.extend(removed.iter().cloned());
    if new_gen {
        touched.extend(hidden.iter().cloned());
    } else {
        touched.extend(added.iter().cloned());
    }
    let t_withheld = built.elapsed();
    let shared = Arc::strong_count(&f.hidden) > 1;
    let mut delta = false;
    {
        let all = Arc::make_mut(&mut f.hidden);
        for p in touched {
            let want = hidden.contains(&p) || f.withheld.contains(&p);
            delta |= if want { all.insert(p) } else { all.remove(&p) };
        }
    }
    if unhid || released || delta {
        f.version += 1;
    }
    f.hard_w = hard_w;
    f.hard = hard;
    HIDE_VERSION.store(f.version, std::sync::atomic::Ordering::Relaxed);
    let us = built.elapsed().as_micros() as u64;
    BUILD_LAST_US.store(us, std::sync::atomic::Ordering::Relaxed);
    BUILD_MAX_US.fetch_max(us, std::sync::atomic::Ordering::Relaxed);
    inline_t::record(inline_t::BUILD, &probe, || {
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
        format!(
            "hard_ms={:.2} withheld_ms={:.2} served_ms={:.2} served_cloned={shared} served_n={} full={full} \
             hard_phases=cow:{:.2}(shared={hard_shared}),dirs:{:.2}(n={n_dirs}),fam:{:.2},diff:{:.2},note:{:.2},watch:{:.2}(changed={watch_changed})",
            ms(t_hard),
            ms(t_withheld - t_hard),
            ms(built.elapsed() - t_withheld),
            f.hidden.len(),
            ms(t_cow),
            ms(t_dirs - t_cow),
            ms(t_fam - t_dirs),
            ms(t_diff - t_fam),
            ms(t_note - t_diff),
            ms(t_hard - t_note),
        )
    });
    let out = (Arc::clone(&f.hidden), f.version);
    let grew = std::mem::take(&mut f.grew);
    if grew {
        GREW.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    if released {
        let mut lv = server.library.lock().unwrap();
        if lv.as_ref().is_some_and(|c| c.generation == f.generation) {
            *lv = Some(Arc::clone(&f.base));
        }
    }
    drop(hold);
    drop(fresh);
    if is_req {
        req_stats::record(
            req_lock_us,
            req_drain_us,
            TOMB_IO.load(std::sync::atomic::Ordering::Relaxed) - req_io0,
            req_t0.elapsed().as_micros() as u64,
            req_keep_dirs,
        );
    }
    hide_diag::mark("build");
    if unhid || grew {
        if let Some(s) = SERVER.lock().unwrap().as_ref().and_then(|w| w.upgrade()) {
            refresh_thumbs(&s);
        }
    }
    out
}

/// One folder handed to [`spawn_relists`]: its index in `Fresh` (valid
/// for `generation`), name, state and the stamp taken before the listing.
struct RelistJob {
    i: usize,
    dir: String,
    ds: DirState,
    st: Option<(SystemTime, u64)>,
}

struct RelistDone {
    generation: u64,
    i: usize,
    dir: String,
    ds: DirState,
}

/// Once primed, a request waits for re-lists only when a photo on screen
/// would otherwise be withheld (its tombstone changed or is untrusted), and
/// then at most this long (XO 03:22Z / 04:08Z).
const BLINK_BUDGET: std::time::Duration = std::time::Duration::from_millis(40);

/// Re-list workers still running, drained by each check.
static RELISTS: Mutex<Vec<std::sync::mpsc::Receiver<RelistDone>>> = Mutex::new(Vec::new());
/// Folders pending now, folders confirmed after being withheld, and the
/// longest and the latest time (from hand-over to applied) one was withheld.
static PENDING_DIRS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static WITHHELD_DIRS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static WITHHELD_MAX_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static WITHHELD_LAST_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Every withheld time (us, hand-over to applied), for the p95 in
/// `/api/found` (capped).
static WITHHELD_SAMPLES: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// The hidden set's version, so the page can redraw when it changes.
static HIDE_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Time to decide which photos of the folders going pending stay shown.
static KEEP_STAT_LAST_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static KEEP_STAT_MAX_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static KEEP_STATS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Worker panics caught, and folders sent again after `PENDING_LIMIT`.
static WORKER_PANICS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static REDISPATCHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Listings that kept panicking (all tries), and re-walks started because a
/// confirmed folder held a photo synced in.
static EXHAUSTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GREW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Why each library re-walk from the hide checks started (FRAGO 06:13Z
/// (3)): "grew <photo> <tombstone state>" or "unhid <photo>", first 200.
static REWALK_CAUSES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn rewalk_cause(c: String) {
    eprintln!("albumen gui: hide: re-walk: {c}");
    let mut v = REWALK_CAUSES.lock().unwrap();
    if v.len() < 200 {
        v.push(c);
    }
}
/// Time to build the hidden and withheld sets (the last and longest).
static BUILD_LAST_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static BUILD_MAX_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The longest backoff before a folder whose listing kept panicking is
/// listed again.
const RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(60);
/// A folder pending this long is logged and listed again (XO 03:36Z (5)).
const PENDING_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
/// A worker applies what it has finished at least this often, so a
/// withheld photo comes back without waiting for the next request.
const APPLY_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// For each folder about to go pending: the photos the previous view showed
/// whose own tombstone is absent, or unchanged since a trusted read that
/// said show. One listing per folder (and a stat per tombstone present), on up to 8 threads. A stat that
/// fails other than "not found" withholds the photo (fail closed).
/// Also says, per folder, whether a shown photo is withheld (it would blink
/// out).
/// How the last keep_shown spent its time (for `inline_t`).
static KEEP_DETAIL: Mutex<String> = Mutex::new(String::new());
/// XO FRAGO 11:30Z (d): KEEP_DETAIL is only ever try_locked (a diagnostic
/// never waits on another request); each write or read given up is counted
/// here (`/api/found` `keep_detail_skipped`).
static KEEP_DETAIL_SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn keep_detail_set(make: impl FnOnce() -> String) {
    match KEEP_DETAIL.try_lock() {
        Ok(mut g) => *g = make(),
        Err(_) => {
            KEEP_DETAIL_SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

fn keep_detail_get() -> String {
    match KEEP_DETAIL.try_lock() {
        Ok(g) => g.clone(),
        Err(_) => {
            KEEP_DETAIL_SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            "keep_detail=busy".to_string()
        }
    }
}

fn keep_shown(lib: &Path, f: &Fresh, jobs: &[RelistJob]) -> (Vec<Withhold>, Vec<bool>) {
    use albumen_ingest::hides::TOMBSTONE_SUFFIX;
    let t_keep = std::time::Instant::now();
    // Photos of each folder that were off screen (the reference hidden set,
    // grouped by folder): they stay withheld. Walks the hidden set, which
    // follows the tombstones, never the photos of the folder.
    let off: &std::collections::HashSet<String> = match &f.prev {
        None => &f.hidden,
        Some(prev) => &prev.hidden,
    };
    let want: std::collections::HashMap<&str, usize> = jobs
        .iter()
        .enumerate()
        .map(|(n, j)| (j.dir.as_str(), n))
        .collect();
    let mut sets: Vec<std::collections::HashSet<String>> = vec![Default::default(); jobs.len()];
    for p in off {
        let d = p.rsplit_once('/').map_or("", |(d, _)| d);
        if let Some(&n) = want.get(d) {
            sets[n].insert(p.clone());
        }
    }
    let threads = hide_threads();
    // XO 11:51Z (2): listings taken outside FRESH (request or applier
    // prestamp), read here on the caller's thread (PRESTAMP is per thread).
    let pre: Option<(SystemTime, Arc<std::collections::HashMap<String, PreScan>>)> =
        PRESTAMP.with(|p| {
            p.borrow()
                .as_ref()
                .filter(|p| p.generation == f.generation)
                .map(|p| (p.taken_at, Arc::clone(&p.scans)))
        });
    enum Ent<'a> {
        Live(Box<std::fs::DirEntry>),
        Pre(&'a Option<(SystemTime, u64)>),
    }
    // One listing of the folder instead of one stat per shown photo (the
    // stats cost up to 150 ms a request on NTFS, Windows CI 0e54af1): a
    // photo whose tombstone is in the listing gets the stat and trusted-read
    // check and is withheld unless that clears it. A folder that cannot be
    // listed withholds everything (fail closed).
    let fold = |n: &str| -> String {
        if cfg!(windows) {
            n.to_lowercase()
        } else {
            n.to_string()
        }
    };
    let check = |j: &RelistJob, off: &std::collections::HashSet<String>| -> (Withhold, bool) {
        let all = (
            Withhold {
                all: true,
                set: Default::default(),
            },
            false,
        );
        if j.ds.unlisted {
            return (Withhold::default(), false);
        }
        KEEP_STATS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Folded photo name -> tombstone file name, for tombstones present.
        // The entry's metadata rides along (Windows: from the listing itself,
        // no per-tombstone stat; Windows CI 90f10f2 keep_max 100 ms at 10k).
        // XO 09:16Z (1): Linux CI 649dc1e keep_shown 156.5 ms at 380k/10k
        // (50 ms at 1k, same folders): every listed tombstone got a stat
        // here (`metadata()` is an fstatat off Windows) and every withheld
        // one a second stat of its photo. Now the entry is kept and its
        // metadata taken only for a tombstone that was a trusted show (the
        // only case that can keep a photo; it still gets its own stamp),
        // and the photo stat only until the folder is known to blink.
        let mut tombs: std::collections::HashMap<String, Ent> = Default::default();
        // Used only for the same folder stamp (trusted as of the listing:
        // no same-tick change can hide behind it) and the same carried
        // shows; anything else lists here.
        let scan = pre.as_ref().and_then(|(at, m)| {
            let s = m.get(&j.dir)?;
            let shows_now: std::collections::BTreeMap<&str, &Option<(SystemTime, u64)>> =
                j.ds.tombs
                    .iter()
                    .filter(|(_, t)| t.trusted && t.verdict == Ok(false))
                    .map(|(r, t)| (r.as_str(), &t.stamp))
                    .collect();
            let same = s.st == j.st
                && (s.job || trusted_at(&s.st, *at))
                && s.shows.len() == shows_now.len()
                && s.shows
                    .iter()
                    .all(|(r, st)| shows_now.get(r.as_str()) == Some(&&Some(*st)));
            if !same {
                PREKEEP_MISSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            same.then_some(s)
        });
        if let Some(s) = scan {
            PREKEEP_USED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Ok(m) = &s.tombs else { return all };
            for (stem, st) in m {
                tombs.insert(stem.clone(), Ent::Pre(st));
            }
        } else {
            match std::fs::read_dir(lib.join(&j.dir)) {
                Ok(rd) => {
                    for e in rd {
                        let Ok(e) = e else { return all };
                        let n = e.file_name();
                        // Only a tombstone's name is copied: a folder of
                        // thousands of photos costs no allocation per photo
                        // (Windows: the suffix compared case-insensitively).
                        let b = n.as_encoded_bytes();
                        let sfx = TOMBSTONE_SUFFIX.as_bytes();
                        let is_tomb = b.len() >= sfx.len() && {
                            let tail = &b[b.len() - sfx.len()..];
                            if cfg!(windows) {
                                tail.eq_ignore_ascii_case(sfx)
                            } else {
                                tail == sfx
                            }
                        };
                        if !is_tomb {
                            continue;
                        }
                        let n = n.to_string_lossy();
                        let stem = &n[..n.len() - TOMBSTONE_SUFFIX.len()];
                        let stem = fold(stem);
                        tombs.insert(stem, Ent::Live(Box::new(e)));
                    }
                }
                Err(_) => return all,
            }
        }
        let mut set = off.clone();
        let mut blink = false;
        if tombs.is_empty() {
            return (Withhold { all: false, set }, false);
        }
        // The folder's photos in the view on screen; None: not known.
        let view_photos = || -> Option<Vec<String>> {
            match &f.prev {
                None => f
                    .photos_in
                    .get(j.i)
                    .map(|ps| ps.iter().map(|&p| f.base.path(p).to_string()).collect()),
                Some(prev) => prev.dir_idx.get(&j.dir).map(|&k| {
                    prev.photos_in[k]
                        .iter()
                        .map(|&p| prev.base.path(p).to_string())
                        .collect()
                }),
            }
        };
        // PL ruling (post-sync, 2): only a photo on screen blinks. Linux
        // used to count any tombstone whose photo file exists (a photo
        // not in the view, e.g. one hidden before, too) and so waited the
        // 40 ms for folders where nothing could blink. Built once per
        // folder, only when a photo is withheld; unknown counts as on
        // screen (if unsure, wait).
        let mut on_screen: Option<Option<std::collections::HashSet<String>>> = None;
        let photos: Vec<String> = if cfg!(windows) {
            // Case-folded names: match against the folder's photos.
            view_photos().unwrap_or_default()
        } else {
            tombs
                .keys()
                .map(|stem| {
                    if j.dir.is_empty() {
                        stem.clone()
                    } else {
                        format!("{}/{stem}", j.dir)
                    }
                })
                .collect()
        };
        for p in photos {
            if set.contains(&p) {
                continue;
            }
            let name = p.rsplit_once('/').map_or(p.as_str(), |(_, n)| n);
            let Some(entry) = tombs.get(&fold(name)) else {
                continue;
            };
            let rel = format!("{p}{TOMBSTONE_SUFFIX}");
            let path = lib.join(&rel);
            KEEP_STATS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // Listed, so present: its metadata came with the listing (an
            // entry whose metadata could not be read is not kept).
            let kept = j.ds.tombs.get(&rel).is_some_and(|t| {
                t.trusted
                    && t.verdict == Ok(false)
                    && t.stamp.is_some()
                    && match entry {
                        Ent::Pre(st) => **st == t.stamp,
                        Ent::Live(e) => {
                            tomb_io();
                            e.metadata().is_ok_and(|m| stamp_of(&path, &m) == t.stamp)
                        }
                    }
            });
            if !kept {
                // Only a photo on screen blinks out (Linux: the tombstone's
                // photo file exists; Windows: taken from the view).
                blink = blink
                    || cfg!(windows)
                    || on_screen
                        .get_or_insert_with(|| view_photos().map(|v| v.into_iter().collect()))
                        .as_ref()
                        .is_none_or(|v| v.contains(&p));
                set.insert(p);
            }
        }
        (Withhold { all: false, set }, blink)
    };
    let grouped = t_keep.elapsed();
    let run = |n: usize| check(&jobs[n], &sets[n]);
    if threads == 1 || jobs.len() < 4 {
        let r = (0..jobs.len()).map(run).unzip();
        keep_detail_set(|| {
            format!(
                "group_ms={:.2} threads=1 checks_ms={:.2}",
                grouped.as_secs_f64() * 1e3,
                (t_keep.elapsed() - grouped).as_secs_f64() * 1e3
            )
        });
        return r;
    }
    let out: Vec<Mutex<Option<(Withhold, bool)>>> =
        (0..jobs.len()).map(|_| Mutex::new(None)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    // Per worker: (start delay after the spawn, wall, CPU) in us.
    let workers: Mutex<Vec<(u64, u64, u64)>> = Mutex::new(Vec::new());
    std::thread::scope(|sc| {
        for _ in 0..threads {
            let spawned = std::time::Instant::now();
            let (next, out, workers, run) = (&next, &out, &workers, &run);
            sc.spawn(move || {
                let delay = spawned.elapsed().as_micros() as u64;
                let t = std::time::Instant::now();
                let cpu = inline_t::cpu_us();
                loop {
                    let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if n >= jobs.len() {
                        break;
                    }
                    *out[n].lock().unwrap() = Some(run(n));
                }
                workers.lock().unwrap().push((
                    delay,
                    t.elapsed().as_micros() as u64,
                    inline_t::cpu_us().saturating_sub(cpu),
                ));
            });
        }
    });
    {
        let w = workers.into_inner().unwrap();
        let mx = |f: fn(&(u64, u64, u64)) -> u64| w.iter().map(f).max().unwrap_or(0) as f64 / 1e3;
        keep_detail_set(|| {
            format!(
                "group_ms={:.2} threads={threads} checks_ms={:.2} worker_start_delay_max_ms={:.2} \
             worker_wall_max_ms={:.2} worker_cpu_max_ms={:.2}",
                grouped.as_secs_f64() * 1e3,
                (t_keep.elapsed() - grouped).as_secs_f64() * 1e3,
                mx(|x| x.0),
                mx(|x| x.1),
                mx(|x| x.2)
            )
        });
    }
    let out: Vec<(Withhold, bool)> = out
        .into_iter()
        .map(|m| m.into_inner().unwrap().unwrap_or_default())
        .collect();
    out.into_iter().unzip()
}

/// Test hook: `ALBUMEN_TEST_RELIST_DELAY_MS` delays each background
/// re-list, so a test can hold a folder pending (XO 03:36Z (4)).
/// `ALBUMEN_TEST_RELIST_PANIC=<dir>` makes the re-list of that folder panic
/// once (XO 03:36Z (5)). Honoured only in debug builds or with the
/// `test-hooks` feature.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn relist_hooks(lib: &Path, dir: &str) {
    // `ALBUMEN_TEST_RELIST_GATE=<dir>` (XO 04:08Z): a test holds that
    // folder pending for certain rather than by timing.
    // While the file `<library>/.albumen-test-gate` exists the re-list
    // blocks; removing it releases the gate.
    static GATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if std::env::var("ALBUMEN_TEST_RELIST_GATE").is_ok_and(|d| d == dir) {
        let flag = lib.join(".albumen-test-gate");
        while flag.exists() {
            GATED.store(true, std::sync::atomic::Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    // `ALBUMEN_TEST_RELIST_PANIC_AFTER_GATE=1`: the panic below fires only
    // on a re-list that was held at the gate (not the startup listing).
    if std::env::var("ALBUMEN_TEST_RELIST_PANIC_AFTER_GATE").is_ok_and(|v| v == "1")
        && !GATED.load(std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    static DELAY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let ms = *DELAY.get_or_init(|| {
        std::env::var("ALBUMEN_TEST_RELIST_DELAY_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    });
    if ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    // `ALBUMEN_TEST_RELIST_PANIC_TIMES=<n>` (default 1): panic that often.
    static PANICKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let times = std::env::var("ALBUMEN_TEST_RELIST_PANIC_TIMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1u64);
    if std::env::var("ALBUMEN_TEST_RELIST_PANIC").is_ok_and(|d| d == dir)
        && PANICKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < times
    {
        panic!("ALBUMEN_TEST_RELIST_PANIC {dir}");
    }
}

#[cfg(not(any(debug_assertions, feature = "test-hooks")))]
fn relist_hooks(_: &Path, _: &str) {}

/// Test hook: `ALBUMEN_TEST_TOMB_ERROR=<rel>` makes reading that tombstone
/// fail (the worker_error variant of the no-flicker test).
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn tomb_error_hook(rel: &str) -> Option<&'static str> {
    std::env::var("ALBUMEN_TEST_TOMB_ERROR")
        .is_ok_and(|r| r == rel)
        .then_some("test hook: unreadable")
}

#[cfg(not(any(debug_assertions, feature = "test-hooks")))]
fn tomb_error_hook(_: &str) -> Option<&'static str> {
    None
}

thread_local! {
    /// Set on the thread that applies finished re-lists for a worker.
    static APPLY_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Apply finished re-lists now (from a worker), so a withheld photo comes
/// back without waiting for the next request (XO 03:36Z (2)).
fn apply_landed() {
    use std::sync::atomic::Ordering::SeqCst;
    // One applier at a time; a landing meanwhile makes it run once more,
    // so N finished folders cost a few rebuilds, not N.
    APPLY_AGAIN.store(true, SeqCst);
    if APPLYING.swap(true, SeqCst) {
        return;
    }
    APPLY_ONLY.set(true);
    lock_hold::set_role(lock_hold::APPLY);
    // XO FRAGO 11:05Z (1): stale passes are bounded. After
    // APPLY_MAX_STALE in a row the applier stops (fail closed: it applied
    // nothing, so nothing stale is served; withheld photos stay withheld)
    // and the next request, which stamps inline, applies the landings.
    let mut stale_run = 0u32;
    let mut gave_up = false;
    while APPLY_AGAIN.swap(false, SeqCst) {
        let Some(s) = SERVER.lock().unwrap().as_ref().and_then(|w| w.upgrade()) else {
            break;
        };
        let stale0 = APPLY_STALE.load(SeqCst);
        let cur = s.library.lock().unwrap().clone();
        if let Some(v) = cur {
            // XO FRAGO 10:42Z (1): the applier's tombstone and folder stamps
            // are taken here, outside FRESH; under the lock it uses them
            // only if the generation is unchanged (else it applies nothing
            // and runs again: fail closed, no mismatched view is built).
            let pre = prestamp_snapshot(&s.config.library);
            PRESTAMP.with(|p| *p.borrow_mut() = pre);
            current_view(&s, v);
            PRESTAMP.with(|p| *p.borrow_mut() = None);
        }
        if APPLY_STALE.load(SeqCst) == stale0 {
            stale_run = 0;
        } else {
            stale_run += 1;
            if stale_run >= APPLY_MAX_STALE {
                APPLY_GAVE_UP.fetch_add(1, SeqCst);
                APPLY_AGAIN.store(false, SeqCst);
                gave_up = true;
                break;
            }
        }
    }
    APPLYING.store(false, SeqCst);
    // A landing between the last pass and the release above (not after a
    // give-up: that pass is left to the next request).
    if !gave_up && APPLY_AGAIN.load(SeqCst) {
        apply_landed();
    }
}

/// Stamps the applier took outside FRESH for one pass: the generation they
/// belong to and each folder's and tombstone's stamp by relative path.
struct Prestamp {
    generation: u64,
    /// Wall time just before the stamps were taken: a pass that uses them
    /// judges "same tick" against this, not the later lock time.
    taken_at: SystemTime,
    stamps: std::collections::HashMap<String, Option<(SystemTime, u64)>>,
    /// XO 11:51Z (2): pending folders whose stamp or carried shows moved,
    /// listed outside FRESH for keep_shown (keyed by folder).
    scans: Arc<std::collections::HashMap<String, PreScan>>,
    /// Tombstones read outside FRESH (stat and read off the lock), keyed
    /// by rel: the state's stamp when they were picked, and the read.
    /// Used under the lock only if the state still has that stamp (so no
    /// newer pass's verdict is replaced by an older read) and the read's
    /// own stamp is this pass's stamp; anything else is read again
    /// (fail closed). `read_tomb_at`.
    reads: std::collections::HashMap<String, (Stamp, TombState)>,
}

/// One pending folder's tombstones, listed outside FRESH: valid under the
/// lock only for the same generation, folder stamp and carried shows.
struct PreScan {
    st: Option<(SystemTime, u64)>,
    shows: Vec<(String, (SystemTime, u64))>,
    /// Folded photo name -> its tombstone's stamp if it was a carried show
    /// (None: present, not a carried show or unreadable). Err: the folder
    /// could not be listed (fail closed: all withheld).
    tombs: Result<std::collections::HashMap<String, Option<(SystemTime, u64)>>, ()>,
    /// Listed for a folder going pending this request (not yet pending).
    /// Its listing is taken after its stamp, as the inline one would be,
    /// so it is used without the trusted-stamp test: a same-tick change is
    /// caught by the sent stamp's trust test on the next request (moved).
    job: bool,
}

/// Request passes whose pre-taken stamps were for another generation and
/// were dropped (stamped inline under the lock instead).
static PRESTAMP_REQ_STALE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Of those, passes whose stamps were taken again off the lock for the
/// new generation and used (`hide_prestamp_req_redone`).
static PRESTAMP_REQ_REDONE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Moved folders whose keep_shown used the pre-taken listing (`hide_prekeep`).
static PREKEEP_USED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Moved folders whose pre-taken listing did not match under the lock and
/// were listed inline instead.
static PREKEEP_MISSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A file or folder stamp (None: unreadable, never trusted).
type Stamp = Option<(SystemTime, u64)>;
/// A folder's trusted shows: tombstone and its stamp.
type Shows = Vec<(String, (SystemTime, u64))>;

/// Requests whose blink wait (FRESH released) found another generation
/// when the lock was taken again: answered with everything withheld.
/// Marks a fail-closed retake answer's version (never cached or stored).
const RETAKE_VERSION_BIT: u64 = 1 << 63;
static REQ_RETAKE_STALE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Requests whose view was older than the state's generation (a walk
/// installed while the request held the previous view).
static GEN_BACKWARDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The blink wait releases FRESH (XO 12:30Z (1)); off with
/// ALBUMEN_REQ_WAIT_UNLOCKED=0 (for an A/B).
fn req_wait_unlocked_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("ALBUMEN_REQ_WAIT_UNLOCKED").as_deref() != Ok("0"))
}

/// Requests stamp outside FRESH too (XO 11:51Z (4)); off with
/// ALBUMEN_REQ_PRESTAMP=0 (for an A/B at 10k).
fn req_prestamp_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("ALBUMEN_REQ_PRESTAMP").as_deref() != Ok("0"))
}

/// Clears this thread's PRESTAMP when a request that set it returns.
struct PrestampGuard(bool);
impl Drop for PrestampGuard {
    fn drop(&mut self) {
        if self.0 {
            PRESTAMP.with(|p| *p.borrow_mut() = None);
        }
    }
}

thread_local! {
    static PRESTAMP: std::cell::RefCell<Option<Prestamp>> = const { std::cell::RefCell::new(None) };
}

/// Applier passes that found the generation changed between their stamps
/// and the lock and applied nothing (`hide_apply_stale`).
static APPLY_STALE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Stale applier passes in a row before it stops and leaves the landings
/// to the next request (XO FRAGO 11:05Z (1)).
const APPLY_MAX_STALE: u32 = 4;

/// Times the applier stopped after APPLY_MAX_STALE stale passes in a row
/// (`hide_apply_gave_up`).
static APPLY_GAVE_UP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What the applier will stamp, listed under FRESH (no I/O), then stamped
/// with the lock released, on the hide threads. None before the first
/// request built the state.
/// XO 14:00Z: the request prestamp's stamps without a stat per path on
/// every request (Windows 8855148: prestamp 207 ms at 1k right after a
/// sync, one `byname::stamp` per tombstone and folder). A path is stamped
/// again only if a change notification (`found_watch`, the same watcher
/// as the note) named it, its folder or any folder above it, or if its
/// cached stamp is missing, absent or inside the trust window; every
/// other path keeps the stamp cached at its last stat. Any doubt (no
/// watcher, overflow, a folder watched only from now, a lost folder,
/// ALBUMEN_FOUND_NOTIFY=0) stamps everything, as before. One prestamp at
/// a time, so a drained notification is never skipped by a request
/// reusing a cache another request has not updated yet.
fn prestamp_stamps(
    lib: &Path,
    rels: Vec<String>,
    n_dirs: usize,
    taken_at: SystemTime,
) -> std::collections::HashMap<String, Option<(SystemTime, u64)>> {
    let t0 = std::time::Instant::now();
    type Cache = std::collections::HashMap<String, Option<(SystemTime, u64)>>;
    static RUN: Mutex<Option<(std::path::PathBuf, Cache)>> = Mutex::new(None);
    let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    if run.as_ref().is_none_or(|(l, _)| l != lib) {
        *run = Some((lib.to_path_buf(), Cache::new()));
    }
    let cache = &mut run.as_mut().unwrap().1;
    let parent = |r: &str| r.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    // Every followed folder (`rels[..n_dirs]`) and every folder above a
    // followed path is watched: an entry made or removed in a folder moves
    // its stamp, and a folder's own change is seen in it and its parent.
    let mut dirs: std::collections::HashSet<String> =
        rels[..n_dirs.min(rels.len())].iter().cloned().collect();
    // A followed file (tombstone or shown photo) is in a followed folder;
    // its parent is checked anyway, and only folders walk up.
    for r in rels[n_dirs.min(rels.len())..].iter() {
        let d = parent(r);
        if !dirs.contains(&d) {
            dirs.insert(d);
        }
    }
    for r in rels[..n_dirs.min(rels.len())].iter() {
        let mut d = parent(r);
        loop {
            dirs.insert(d.clone());
            if d.is_empty() {
                break;
            }
            d = parent(&d);
        }
    }
    let dset: std::collections::HashSet<&str> = dirs.iter().map(String::as_str).collect();
    let dirty = found_watch::take_req(lib, &dset);
    let todo: Vec<bool> = rels
        .iter()
        .map(|r| {
            let Some(dirty) = &dirty else { return true };
            // Untrusted, absent or never stamped: stat again (as before).
            let Some(Some(st)) = cache.get(r) else {
                return true;
            };
            if !trusted_at(&Some(*st), taken_at) {
                return true;
            }
            // The path, anything in it (a folder), or a folder above it.
            if dirty.contains(r.as_str()) {
                return true;
            }
            let mut d = r.as_str();
            while let Some((up, _)) = d.rsplit_once('/') {
                if dirty.contains(up) {
                    return true;
                }
                d = up;
            }
            false
        })
        .collect();
    // PL 14:31Z / XO 14:35Z: the cache is an accelerator only. Every
    // followed folder and every followed file (a shown photo, a sent show
    // or a tombstone not confirmed hiding; confirmed-hidden tombstones are
    // not followed here) is stat'ed on every request whatever the watcher
    // said, so a silently missed event (NAS/SMB/synced folders) cannot keep
    // a new hide, or a show rewritten in place to a hide, unseen. A folder
    // whose stamp moved has its entries stat'ed again below (a no-op while
    // everything is live; what remains if the live stats are cut).
    let mutant = trust_cache_mutant();
    let n_live = if mutant { 0 } else { n_dirs.min(rels.len()) };
    let todo: Vec<bool> = todo.into_iter().map(|t| t || !mutant).collect();
    let todo: Vec<bool> = match &dirty {
        // A folder's stamp moves when an entry in it changes.
        Some(d) if !d.is_empty() => {
            let touched: std::collections::HashSet<String> = d.iter().map(|p| parent(p)).collect();
            rels.iter()
                .zip(todo)
                .map(|(r, t)| t || touched.contains(r.as_str()))
                .collect()
        }
        _ => todo,
    };
    let picked: Vec<&String> = rels
        .iter()
        .zip(&todo)
        .filter(|(_, t)| **t)
        .map(|(r, _)| r)
        .collect();
    PRESTAMP_STATS.fetch_add(picked.len() as u64, std::sync::atomic::Ordering::Relaxed);
    PRESTAMP_REUSED.fetch_add(
        (rels.len() - picked.len()) as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    let got = par_map(&picked, |r| mtime(&lib.join(r)), |_| None);
    if dirty.is_none() {
        cache.clear();
    }
    // Folders (live-stat'ed above) whose stamp differs from the cached one.
    let mut moved: std::collections::HashSet<String> = std::collections::HashSet::new();
    let live: std::collections::HashSet<&str> = rels[..n_live].iter().map(String::as_str).collect();
    for (r, st) in picked.iter().zip(got) {
        if dirty.is_some() && live.contains(r.as_str()) && cache.get(*r) != Some(&st) {
            moved.insert((*r).clone());
        }
        cache.insert((*r).clone(), st);
    }
    let again: Vec<&String> = rels[n_dirs.min(rels.len())..]
        .iter()
        .zip(&todo[n_dirs.min(rels.len())..])
        .filter(|(r, t)| !**t && moved.contains(&parent(r)))
        .map(|(r, _)| r)
        .collect();
    if !again.is_empty() {
        PRESTAMP_STATS.fetch_add(again.len() as u64, std::sync::atomic::Ordering::Relaxed);
        PRESTAMP_REUSED.fetch_sub(again.len() as u64, std::sync::atomic::Ordering::Relaxed);
        let got = par_map(&again, |r| mtime(&lib.join(r)), |_| None);
        for (r, st) in again.iter().zip(got) {
            cache.insert((*r).clone(), st);
        }
    }
    PRESTAMP_FOLDER_STATS.fetch_add(n_live as u64, std::sync::atomic::Ordering::Relaxed);
    PRESTAMP_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    PRESTAMP_NS.fetch_add(
        t0.elapsed().as_nanos() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    rels.into_iter()
        .map(|r| {
            let st = cache.get(&r).copied().flatten();
            (r, st)
        })
        .collect()
}

/// CI mutant `gui-trust-cache`: skip the live folder stats and trust the
/// notification-driven cache alone (must make the silent-miss test fail).
/// Full /api/library answers sent from a view's cached bytes, and those
/// bytes built (`lib_body_hits`, `lib_body_builds`).
static LIB_BODY_HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LIB_BODY_BUILDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `ALBUMEN_TEST_MUTATE=gui-no-body-cache` (test-hooks/debug only): every
/// full answer is serialized again, as before the 1073 fix.
fn body_cache_mutant() -> bool {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    {
        std::env::var("ALBUMEN_TEST_MUTATE").is_ok_and(|v| v == "gui-no-body-cache")
    }
    #[cfg(not(any(debug_assertions, feature = "test-hooks")))]
    {
        false
    }
}

/// `ALBUMEN_TEST_MUTATE=gui-skip-blink-wait` (test-hooks/debug only): no
/// folder counts as blinking, so the request never waits for a re-list,
/// even where a shown photo would blink out. The no-flicker tests must fail.
fn blink_wait_mutant() -> bool {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    {
        std::env::var("ALBUMEN_TEST_MUTATE").is_ok_and(|v| v == "gui-skip-blink-wait")
    }
    #[cfg(not(any(debug_assertions, feature = "test-hooks")))]
    {
        false
    }
}

fn trust_cache_mutant() -> bool {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    {
        std::env::var("ALBUMEN_TEST_MUTATE").is_ok_and(|v| v == "gui-trust-cache")
    }
    #[cfg(not(any(debug_assertions, feature = "test-hooks")))]
    {
        false
    }
}

/// Confirmed-hidden tombstones re-verified unchanged (bounded age).
static HID_REVERIFIED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Hiding tombstones read again by the HID_REVERIFY bounded age (their
/// stamp moved or is not trusted); part of `hide_recheck_reads`.
static HID_AGE_REREADS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Request prestamps run and their total time.
static PRESTAMP_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PRESTAMP_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Followed folders stat'ed live by the request prestamp.
static PRESTAMP_FOLDER_STATS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Paths the request prestamp stat'ed / reused from its cache.
static PRESTAMP_STATS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PRESTAMP_REUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn prestamp_snapshot(lib: &Path) -> Option<Prestamp> {
    type Pend = (
        String,
        Option<(SystemTime, u64)>,
        Arc<Vec<(String, (SystemTime, u64))>>,
    );
    let (generation, rels, pend, cand, n_dirs, cur) = {
        let fresh = FRESH.lock().unwrap();
        let f = fresh.as_ref()?;
        let mut rels: Vec<String> = f.dirs.clone();
        // Tombstones the pass may read in an unchanged folder: (rel, the
        // state's stamp, trusted, confirmed hidden). Read off the lock
        // below when their stamp moved or is not trusted.
        let mut cur: Vec<(String, Stamp, bool, bool)> = Vec::new();
        let mut pend: Vec<Pend> = Vec::new();
        // XO 12:30Z (1): folders not pending that may go pending in this
        // request (stamp moved or untrusted): listed outside FRESH too, so
        // keep_shown for a sync's first request does no I/O under the lock.
        let mut cand: Vec<(String, Stamp, bool)> = Vec::new();
        for (d, ds) in f.dirs.iter().zip(&f.state) {
            if f.primed && ds.pending.is_some() {
                pend.push((d.clone(), ds.sent_st, Arc::clone(&ds.sent_shows)));
            } else if f.primed {
                cand.push((d.clone(), ds.stamp, ds.trusted));
            }
        }
        for ds in &f.state {
            rels.extend(ds.sent_shows.iter().map(|(r, _)| r.clone()));
            rels.extend(
                ds.tombs
                    .iter()
                    .filter(|(_, t)| t.verdict != Ok(true) && t.trusted && t.stamp.is_some())
                    .map(|(r, _)| r.clone()),
            );
            for (r, t) in &ds.tombs {
                if t.verdict != Ok(true) {
                    cur.push((r.clone(), t.stamp, t.trusted && t.stamp.is_some(), false));
                } else if !trust_cache_mutant()
                    && t.stamp.is_some()
                    && t.seen.elapsed() >= HID_REVERIFY
                {
                    cur.push((r.clone(), t.stamp, true, true));
                }
            }
            rels.extend(
                ds.tombs
                    .iter()
                    .filter(|(_, t)| t.verdict != Ok(true) && !(t.trusted && t.stamp.is_some()))
                    .map(|(r, _)| r.clone()),
            );
            // PL 14:36Z (1): confirmed-hidden tombstones due a re-verify
            // are stat'ed here too, off the lock, in parallel.
            if !trust_cache_mutant() {
                rels.extend(
                    ds.tombs
                        .iter()
                        .filter(|(_, t)| {
                            t.verdict == Ok(true)
                                && t.stamp.is_some()
                                && t.seen.elapsed() >= HID_REVERIFY
                        })
                        .map(|(r, _)| r.clone()),
                );
            }
        }
        (f.generation, rels, pend, cand, f.dirs.len(), cur)
    };
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    if let Some(ms) = std::env::var_os("ALBUMEN_TEST_PRESTAMP_DELAY_MS") {
        let ms: u64 = ms.to_string_lossy().parse().unwrap_or(0);
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let taken_at = SystemTime::now();
    let stamps = prestamp_stamps(lib, rels, n_dirs, taken_at);
    // Change (1) (XO 09:21): the reads too, off the lock. The same test
    // the unchanged-folder pass applies under the lock picks them; each
    // read keeps only if its own stamp (taken before the read) is the
    // stamp just taken, so the verdict belongs to that stamp.
    let want: Vec<(String, Stamp)> = cur
        .into_iter()
        .filter(|(rel, was, trusted, hid)| {
            let st = stamps.get(rel).copied().flatten();
            if *hid {
                !(st.is_some() && st == *was && trusted_at(&st, taken_at))
            } else {
                !(*trusted && st.is_some() && st == *was)
            }
        })
        .map(|(rel, was, _, _)| (rel, was))
        .collect();
    // Request-path reads (`hide_recheck_reads`), wherever they run.
    RECHECK_READS.fetch_add(want.len() as u64, std::sync::atomic::Ordering::Relaxed);
    let got = par_map(
        &want,
        |(rel, _)| Some(read_tomb_quiet(lib, rel, taken_at)),
        |_| None,
    );
    let mut reads = std::collections::HashMap::new();
    for ((rel, was), t) in want.into_iter().zip(got) {
        let Some(t) = t else { continue };
        let st = stamps.get(&rel).copied().flatten();
        if t.stamp.is_some() && t.stamp == st {
            reads.insert(rel, (was, t));
        } else {
            OFFLOCK_MOVED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    OFFLOCK_READS.fetch_add(reads.len() as u64, std::sync::atomic::Ordering::Relaxed);
    offlock_test_hold(lib, !reads.is_empty());
    // The same "moved" test hidden_for applies under the lock, on these
    // stamps; each moved folder is listed here (fail closed: a listing
    // error withholds the folder, a mismatch under the lock lists inline).
    let moved: Vec<(String, Stamp, Shows)> = pend
        .into_iter()
        .filter_map(|(d, sent_st, shows)| {
            let st = stamps.get(&d).copied().flatten();
            let still: Vec<_> = shows
                .iter()
                .filter(|(rel, s)| stamps.get(rel).copied().flatten() == Some(*s))
                .cloned()
                .collect();
            let moved =
                still.len() != shows.len() || st != sent_st || !trusted_at(&sent_st, taken_at);
            moved.then_some((d, st, still))
        })
        .collect();
    let n_moved = moved.len();
    let mut moved = moved;
    // Folders whose stamp moved (or is untrusted): they go pending this
    // request; their trusted shows are read under a short lock (no I/O).
    let to_job: Vec<(String, Option<(SystemTime, u64)>)> = cand
        .into_iter()
        .filter_map(|(d, stamp, trusted)| {
            let st = stamps.get(&d).copied().flatten();
            (!(trusted && st.is_some() && st == stamp)).then_some((d, st))
        })
        .collect();
    if !to_job.is_empty() {
        let fresh = FRESH.lock().unwrap();
        if let Some(f) = fresh.as_ref().filter(|f| f.generation == generation) {
            let idx: std::collections::HashMap<&str, usize> = f
                .dirs
                .iter()
                .enumerate()
                .map(|(i, d)| (d.as_str(), i))
                .collect();
            for (d, st) in to_job {
                let Some(&i) = idx.get(d.as_str()) else {
                    continue;
                };
                let shows: Vec<_> = f.state[i]
                    .tombs
                    .iter()
                    .filter(|(_, t)| t.trusted && t.verdict == Ok(false))
                    .filter_map(|(r, t)| Some((r.clone(), t.stamp?)))
                    .collect();
                moved.push((d, st, shows));
            }
        }
    }
    let lists = par_map(&moved, |(d, _, still)| pre_list(lib, d, still), |_| Err(()));
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    if let Some(ms) = std::env::var_os("ALBUMEN_TEST_PREKEEP_DELAY_MS") {
        let ms: u64 = ms.to_string_lossy().parse().unwrap_or(0);
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let scans = moved
        .into_iter()
        .zip(lists)
        .enumerate()
        .map(|(k, ((d, st, shows), tombs))| {
            (
                d,
                PreScan {
                    st,
                    shows,
                    tombs,
                    job: k >= n_moved,
                },
            )
        })
        .collect();
    Some(Prestamp {
        generation,
        taken_at,
        stamps,
        scans: Arc::new(scans),
        reads,
    })
}

/// Tombstones read outside FRESH and kept (`hide_offlock.reads`).
static OFFLOCK_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Off-lock reads whose stamp moved between the pass's stat and the read
/// (dropped; read again under the lock).
static OFFLOCK_MOVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Off-lock reads used under the lock (state stamp unchanged).
static OFFLOCK_USED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Off-lock reads refused under the lock because the state's stamp moved
/// since they were picked (a newer pass applied): read again (fail closed).
static OFFLOCK_REDO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Requests held by the test hold file (`hide_offlock.held`).
static OFFLOCK_HELD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn offlock_json() -> serde_json::Value {
    use std::sync::atomic::Ordering::Relaxed;
    serde_json::json!({
        "reads": OFFLOCK_READS.load(Relaxed),
        "moved": OFFLOCK_MOVED.load(Relaxed),
        "used": OFFLOCK_USED.load(Relaxed),
        "redo": OFFLOCK_REDO.load(Relaxed),
        "held": OFFLOCK_HELD.load(Relaxed),
    })
}

/// Test hook: the first request whose off-lock reads are non-empty while
/// `.albumen-test-offlock-hold` exists in the library waits (FRESH not
/// held) until the test removes it (at most 20 s), so the test can make
/// another pass apply a newer verdict meanwhile.
#[allow(unused_variables)]
fn offlock_test_hold(lib: &Path, any: bool) {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    {
        static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !any || APPLY_ONLY.get() || ONCE.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let f = lib.join(".albumen-test-offlock-hold");
        if !f.exists() || ONCE.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        OFFLOCK_HELD.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let t0 = std::time::Instant::now();
        while f.exists() && t0.elapsed() < std::time::Duration::from_secs(20) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

/// Mutant `gui-apply-stale-offlock`: an off-lock read is used without the
/// state-stamp compare (CI requires the off-lock stale test to fail).
fn stale_offlock_mutant() -> bool {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var("ALBUMEN_TEST_MUTATE").is_ok_and(|v| v == "gui-apply-stale-offlock")
        })
    }
    #[cfg(not(any(debug_assertions, feature = "test-hooks")))]
    {
        false
    }
}

/// `read_tomb` for a tombstone whose state stamp is `cur`: this pass's
/// off-lock read when the state still has the stamp it was picked
/// against (and the read is for this pass's stamp), else a read now.
fn read_tomb_at(lib: &Path, rel: &str, checked_at: SystemTime, cur: &Stamp) -> TombState {
    let pre = PRESTAMP.with(|p| p.borrow_mut().as_mut().and_then(|p| p.reads.remove(rel)));
    if let Some((was, t)) = pre {
        let ok = was == *cur && t.stamp.is_some() && t.stamp == stamp_rel(lib, rel, false);
        if ok || stale_offlock_mutant() {
            OFFLOCK_USED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if let Err(e) = &t.verdict {
                eprintln!("albumen gui: hide: {}", e.replace('\n', ": "));
            }
            return t;
        }
        OFFLOCK_REDO.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    read_tomb(lib, rel, checked_at)
}

/// A pending folder's tombstones for keep_shown, listed outside FRESH: the
/// stamp of each carried show's tombstone from the listing's metadata.
fn pre_list(
    lib: &Path,
    dir: &str,
    shows: &[(String, (SystemTime, u64))],
) -> Result<std::collections::HashMap<String, Option<(SystemTime, u64)>>, ()> {
    use albumen_ingest::hides::TOMBSTONE_SUFFIX;
    let show: std::collections::HashSet<&str> = shows.iter().map(|(r, _)| r.as_str()).collect();
    let mut out = std::collections::HashMap::new();
    for e in std::fs::read_dir(lib.join(dir)).map_err(|_| ())? {
        let e = e.map_err(|_| ())?;
        let n = e.file_name();
        let b = n.as_encoded_bytes();
        let sfx = TOMBSTONE_SUFFIX.as_bytes();
        let is_tomb = b.len() >= sfx.len() && {
            let tail = &b[b.len() - sfx.len()..];
            if cfg!(windows) {
                tail.eq_ignore_ascii_case(sfx)
            } else {
                tail == sfx
            }
        };
        if !is_tomb {
            continue;
        }
        let n = n.to_string_lossy();
        let rel = if dir.is_empty() {
            n.to_string()
        } else {
            format!("{dir}/{n}")
        };
        let stem = &n[..n.len() - TOMBSTONE_SUFFIX.len()];
        let stem = if cfg!(windows) {
            stem.to_lowercase()
        } else {
            stem.to_string()
        };
        let st = if show.contains(rel.as_str()) {
            tomb_io();
            e.metadata()
                .ok()
                .and_then(|m| stamp_of(&lib.join(&rel), &m))
        } else {
            None
        };
        out.insert(stem, st);
    }
    Ok(out)
}

/// Test hook: every applier pass counts as stale (drives the retry cap).
fn test_always_stale() -> bool {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("ALBUMEN_TEST_APPLY_ALWAYS_STALE").is_some())
    }
    #[cfg(not(any(debug_assertions, feature = "test-hooks")))]
    {
        false
    }
}

/// A stamp for `rel`: the applier's pre-taken one when it has it, else
/// one stat now (counted in the lock-held I/O).
fn stamp_rel(lib: &Path, rel: &str, count: bool) -> Option<(SystemTime, u64)> {
    if let Some(st) =
        PRESTAMP.with(|p| p.borrow().as_ref().and_then(|p| p.stamps.get(rel).copied()))
    {
        return st;
    }
    if count {
        tomb_io();
    }
    mtime(&lib.join(rel))
}

/// Every folder's stamp: the prestamp's where it has one, the rest stat'ed
/// in parallel (scoped threads, in order, a panic fails closed to None).
fn dir_stamps(lib: &Path, dirs: &[String]) -> Vec<Option<(SystemTime, u64)>> {
    let pre: Vec<Option<Option<(SystemTime, u64)>>> = PRESTAMP.with(|p| {
        let p = p.borrow();
        dirs.iter()
            .map(|d| p.as_ref().and_then(|p| p.stamps.get(d).copied()))
            .collect()
    });
    let miss: Vec<usize> = (0..dirs.len()).filter(|&i| pre[i].is_none()).collect();
    let one = |i: &usize| {
        let t = std::time::Instant::now();
        let st = std::panic::catch_unwind(|| mtime(&lib.join(&dirs[*i]))).unwrap_or_else(|_| {
            STAMP_PANICS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            None
        });
        dirst_t::one(t.elapsed(), &dirs[*i]);
        st
    };
    let got: Vec<Option<(SystemTime, u64)>> = if miss.len() < 2 {
        miss.iter().map(one).collect()
    } else {
        let n = hide_threads().min(miss.len()).max(1);
        let per = miss.len().div_ceil(n);
        std::thread::scope(|sc| {
            let hs: Vec<_> = miss
                .chunks(per)
                .map(|c| sc.spawn(move || c.iter().map(one).collect::<Vec<_>>()))
                .collect();
            hs.into_iter()
                .zip(miss.chunks(per))
                .flat_map(|(h, c)| h.join().unwrap_or_else(|_| vec![None; c.len()]))
                .collect()
        })
    };
    let mut got = got.into_iter();
    pre.into_iter()
        .map(|p| p.unwrap_or_else(|| got.next().flatten()))
        .collect()
}

static APPLYING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static APPLY_AGAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `f` over `items` on up to `hide_threads()` scoped threads (in order);
/// one thread under 1,024 items. XO FRAGO 09:45Z (3): fails closed. A
/// panic in `f` is caught per item and that item gets `fallback` (for a
/// tombstone stamp: no stamp, so it is untrusted and read again, and an
/// unreadable one is hidden); the request does not panic.
/// `hide_stamp_panics` in `/api/found` counts them.
fn par_map<T: Sync, R: Send>(
    items: &[T],
    f: impl Fn(&T) -> R + Sync,
    fallback: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let one = |t: &T| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(t))).unwrap_or_else(|_| {
            STAMP_PANICS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            fallback(t)
        })
    };
    let threads = hide_threads();
    if threads <= 1 || items.len() < 1024 {
        return items.iter().map(one).collect();
    }
    let chunk = items.len().div_ceil(threads);
    let one = &one;
    std::thread::scope(|sc| {
        let hs: Vec<_> = items
            .chunks(chunk)
            .map(|c| (c, sc.spawn(move || c.iter().map(one).collect::<Vec<R>>())))
            .collect();
        hs.into_iter()
            .flat_map(|(c, h)| {
                // `one` catches every panic of `f`; a thread that still died
                // (fallback panicked) gives its whole chunk the fallback.
                h.join().unwrap_or_else(|_| {
                    STAMP_PANICS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    c.iter().map(&fallback).collect::<Vec<R>>()
                })
            })
            .collect()
    })
}

/// Test hook (XO FRAGO 09:45Z (3)): `ALBUMEN_TEST_STAMP_PANIC=<suffix>`
/// panics the stamp of a tombstone whose path ends with it.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn stamp_panic_hook(rel: &str) {
    if let Some(v) = std::env::var_os("ALBUMEN_TEST_STAMP_PANIC") {
        if !v.is_empty() && rel.ends_with(&*v.to_string_lossy()) {
            panic!("ALBUMEN_TEST_STAMP_PANIC {rel}");
        }
    }
}

#[cfg(not(any(debug_assertions, feature = "test-hooks")))]
fn stamp_panic_hook(_: &str) {}

/// Panics caught in [`par_map`] (`hide_stamp_panics`).
static STAMP_PANICS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Threads for re-lists and the carried-show stats: one core is left for
/// requests (XO 04:08Z, the Windows k=1/k=2 stalls).
fn hide_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .saturating_sub(1)
        .clamp(1, 8)
}

/// List and read `jobs` on up to 8 threads, off the request; each folder
/// is sent as soon as it is done.
fn spawn_relists(
    lib: PathBuf,
    jobs: Vec<RelistJob>,
    checked_at: SystemTime,
    generation: u64,
) -> std::sync::mpsc::Receiver<RelistDone> {
    let (tx, rx) = std::sync::mpsc::channel();
    let threads = hide_threads().min(jobs.len());
    let mut work: Vec<Vec<RelistJob>> = (0..threads).map(|_| Vec::new()).collect();
    for (n, j) in jobs.into_iter().enumerate() {
        work[n % threads].push(j);
    }
    for w in work {
        let tx = tx.clone();
        let lib = lib.clone();
        let run = move || {
            let mut applied = std::time::Instant::now();
            let n = w.len();
            for (k, mut j) in w.into_iter().enumerate() {
                let mut first = Some(std::mem::take(&mut j.ds));
                let mut out = None;
                for attempt in 0..3 {
                    // A retry starts from nothing (every tombstone read
                    // again); the folder stays pending meanwhile, so what is
                    // on screen stays and nothing new shows.
                    let mut ds = first.take().unwrap_or_default();
                    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        relist_hooks(&lib, &j.dir);
                        relist_dir(&lib, &j.dir, &mut ds, j.st, checked_at);
                        ds
                    }));
                    match ok {
                        Ok(ds) => {
                            out = Some(ds);
                            break;
                        }
                        Err(_) => {
                            // XO 03:36Z (5) / 04:08Z: logged and retried.
                            eprintln!(
                                "albumen gui: hide: worker panicked; retrying {} (attempt {})",
                                j.dir,
                                attempt + 2
                            );
                            WORKER_PANICS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
                let ds = out.unwrap_or_else(|| {
                    eprintln!(
                        "albumen gui: hide: listing {} kept panicking; keeping its shown photos, withholding the rest and listing it again later",
                        j.dir
                    );
                    DirState {
                        failed: true,
                        ..Default::default()
                    }
                });
                let done = RelistDone {
                    generation,
                    i: j.i,
                    dir: j.dir,
                    ds,
                };
                if tx.send(done).is_err() {
                    return;
                }
                if k + 1 == n || applied.elapsed() >= APPLY_EVERY {
                    // On its own thread: a request may hold the lock while
                    // it waits for this worker's next folder.
                    let _ = std::thread::Builder::new()
                        .name("albumen-hide-apply".into())
                        .spawn(apply_landed);
                    applied = std::time::Instant::now();
                }
            }
        };
        if let Err(e) = std::thread::Builder::new()
            .name("albumen-relist".into())
            .spawn(run)
        {
            // No thread: the folders stay pending and are sent again after
            // PENDING_LIMIT.
            eprintln!("albumen gui: hide: can't start a re-list worker ({e})");
        }
    }
    rx
}

/// Test hook (`ALBUMEN_TEST_NO_GROW=1`): a re-listed folder never counts
/// as grown, so a test sees the unhide path alone bring a photo back
/// (FRAGO 06:29Z (4)).
fn test_no_grow() -> bool {
    static NO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NO.get_or_init(|| std::env::var("ALBUMEN_TEST_NO_GROW").is_ok_and(|v| v == "1"))
}

/// Put a finished folder back (by index if the generation is the same,
/// else by name; a folder no longer listed is dropped).
fn apply_relist(f: &mut Fresh, done: RelistDone) {
    let i = if done.generation == f.generation {
        Some(done.i)
    } else {
        f.dirs.iter().position(|d| *d == done.dir)
    };
    let Some(i) = i.filter(|&i| i < f.state.len()) else {
        return;
    };
    let slot = &mut f.state[i];
    if done.ds.failed {
        // XO 04:41Z (4): still pending (fail closed for anything new or
        // changed), its shown photos kept per photo, and sent again after
        // a backoff of 1, 2, 4 .. 60 s.
        slot.fails = slot.fails.saturating_add(1);
        let wait = std::time::Duration::from_secs(1 << (slot.fails - 1).min(6)).min(RETRY_MAX);
        slot.retry_at = Some(std::time::Instant::now() + wait);
        slot.pending.get_or_insert_with(std::time::Instant::now);
        EXHAUSTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return;
    }
    let mut ds = done.ds;
    // A photo synced in: listed, not hidden by its own tombstone, and not
    // in the view (the view is from the last walk).
    let photos = std::mem::take(&mut ds.photos);
    let failed_walks = WALK_FAILURES.load(std::sync::atomic::Ordering::SeqCst);
    if failed_walks != f.grew_epoch {
        f.grew_sent.clear();
        f.grew_epoch = failed_walks;
    }
    if !photos.is_empty() && !f.grew && !test_no_grow() {
        let have: std::collections::HashSet<&str> =
            f.photos_in[i].iter().map(|&j| f.base.path(j)).collect();
        // Only a photo not already in the view needs its tombstone looked
        // up; at 380k building that key for every listed photo dominated
        // the hold of the view lock.
        let why = photos.iter().find_map(|p| {
            if have.contains(p.as_str()) || f.grew_sent.contains(p) {
                return None;
            }
            let t = ds
                .tombs
                .get(&format!("{p}{}", albumen_ingest::hides::TOMBSTONE_SUFFIX));
            (!have.contains(p.as_str())
                && !f.grew_sent.contains(p)
                && t.is_none_or(|t| t.verdict == Ok(false)))
            .then(|| {
                format!(
                    "grew {p} tomb={} view_dir_photos={}",
                    match t {
                        None => "none".to_string(),
                        Some(t) => format!("{:?}", t.verdict),
                    },
                    have.len()
                )
            })
        });
        f.grew = why.is_some();
        if let Some(w) = why {
            // Every new photo this listing brings rides the same walk.
            for p in &photos {
                if !have.contains(p.as_str()) {
                    f.grew_sent.insert(p.clone());
                }
            }
            rewalk_cause(w);
        }
    }
    let slot = &mut f.state[i];
    if let Some(since) = slot.pending {
        let us = since.elapsed().as_micros() as u64;
        WITHHELD_DIRS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        WITHHELD_MAX_US.fetch_max(us, std::sync::atomic::Ordering::Relaxed);
        WITHHELD_LAST_US.store(us, std::sync::atomic::Ordering::Relaxed);
        let mut w = WITHHELD_SAMPLES.lock().unwrap();
        if w.len() < 100_000 {
            w.push(us);
        }
    }
    *slot = ds;
    slot.pending = None;
}

/// Apply every finished background re-list; whether any was applied.
fn drain_relists(f: &mut Fresh) -> bool {
    let mut any = false;
    let mut rs = RELISTS.lock().unwrap();
    rs.retain(|rx| loop {
        match rx.try_recv() {
            Ok(done) => {
                apply_relist(f, done);
                any = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => return true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return false,
        }
    });
    any
}

/// List one folder again (stamp `st` taken before the listing) and read
/// each tombstone that is new or whose stamp changed. Returns whether the
/// hidden set may have changed.
fn relist_dir(
    lib: &Path,
    d: &str,
    ds: &mut DirState,
    st: Option<(SystemTime, u64)>,
    checked_at: SystemTime,
) -> bool {
    use albumen_ingest::hides::TOMBSTONE_SUFFIX;
    let mut changed = false;
    // Listed again (stamp taken before the listing). The hidden set
    // is rebuilt only if a tombstone came, went or reads differently.
    ds.trusted = trusted_at(&st, checked_at);
    ds.stamp = st;
    let mut old = std::mem::take(&mut ds.tombs);
    DIRS_LISTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    match std::fs::read_dir(lib.join(d)) {
        Ok(rd) => {
            changed |= ds.unlisted;
            ds.unlisted = false;
            ds.photos.clear();
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let rel = if d.is_empty() {
                    name.clone()
                } else {
                    format!("{d}/{name}")
                };
                if !name.ends_with(TOMBSTONE_SUFFIX) || name == TOMBSTONE_SUFFIX {
                    if is_photo(&rel) {
                        ds.photos.push(rel);
                    }
                    continue;
                }
                let keep = old.remove(&rel).filter(|t| {
                    (t.trusted || t.verdict == Ok(true)) && t.stamp.is_some() && {
                        if key_kind() == KeyKind::Portable {
                            TOMB_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        mtime(&lib.join(&rel)) == t.stamp
                    }
                });
                let t = match keep {
                    Some(t) => t,
                    None => {
                        let t = read_tomb(lib, &rel, checked_at);
                        changed = true;
                        t
                    }
                };
                ds.tombs.insert(rel, t);
            }
        }
        Err(err) => {
            eprintln!("albumen gui: hide: can't list {d} ({err}); hiding its photos");
            if !ds.unlisted {
                changed = true;
            }
            ds.unlisted = true;
            ds.trusted = false;
        }
    }
    changed |= !old.is_empty();
    ds.ver = next_ver();
    changed
}

/// The server, for the background re-list an unhide needs.
static SERVER: Mutex<Option<std::sync::Weak<Server>>> = Mutex::new(None);

/// The cached view minus anything hidden since it was built. A ready view
/// that lost photos is replaced (so pages and counts stay consistent) unless
/// a newer listing was published meanwhile.
fn current_view(server: &Server, v: Arc<LibraryView>) -> Arc<LibraryView> {
    if !v.ready {
        return v;
    }
    let (hidden, version) = hidden_for(server, &v);
    {
        let filtered = FILTERED.lock().unwrap();
        if filtered.as_ref().is_some_and(|(w, ver)| {
            *ver == version && w.upgrade().is_some_and(|f| Arc::ptr_eq(&f, &v))
        }) {
            hide_diag::finish("same");
            VIEW_SAME.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return v;
        }
    }
    // Which photos are hidden: one lookup per photo, split over the hide
    // threads for a large library (the first request after a sync rebuilds
    // the view: 380k lookups, XO 05:41Z (2)).
    let shown = shown_mask(&v, &hidden);
    hide_diag::mark("mask");
    if shown.iter().all(|&s| s) {
        *FILTERED.lock().unwrap() = Some((Arc::downgrade(&v), version));
        hide_diag::finish("none");
        return v;
    }
    let mut out = LibraryView {
        generation: v.generation,
        ready: true,
        library: v.library.clone(),
        files: v.files,
        image_bytes: v.image_bytes,
        ..Default::default()
    };
    // Copied a run of shown photos at a time (a few thousand hidden among
    // 380k leave long runs), the bytes on the hide threads: the arenas are
    // ~100 MB at 380k and a copy per photo took ~50 ms (XO 05:41Z (2)).
    let n = v.len();
    let mut map = vec![u32::MAX; n];
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < n {
        if !shown[i] {
            i += 1;
            continue;
        }
        let a = i;
        while i < n && shown[i] {
            i += 1;
        }
        runs.push((a, i));
    }
    let mut k = 0u32;
    for &(a, b) in &runs {
        for slot in &mut map[a..b] {
            *slot = k;
            k += 1;
        }
    }
    out.files = out.files.saturating_sub(n - k as usize);
    (out.records, out.record_ends) = gather_runs(&v.records, &v.record_ends, &runs);
    (out.paths, out.path_ends) = gather_runs(&v.paths, &v.path_ends, &runs);
    hide_diag::mark("runs");
    for e in &v.events {
        let photos: Vec<u32> = e
            .photos
            .iter()
            .map(|&p| map[p as usize])
            .filter(|&p| p != u32::MAX)
            .collect();
        let Some(&first) = photos.first() else {
            continue;
        };
        let cover = match map[e.cover as usize] {
            u32::MAX => first,
            c => c,
        };
        out.events.push(EventIdx {
            title: e.title.clone(),
            day: e.day.clone(),
            cover,
            photos,
        });
    }
    let out = Arc::new(out);
    // A fail-closed answer (generation changed during the unlocked blink
    // wait: everything withheld) is served once, never kept as the base
    // view: withheld photos come back without a re-walk.
    if version & RETAKE_VERSION_BIT == 0 {
        let mut lv = server.library.lock().unwrap();
        if lv.as_ref().is_some_and(|c| Arc::ptr_eq(c, &v)) {
            *lv = Some(Arc::clone(&out));
        }
        *FILTERED.lock().unwrap() = Some((Arc::downgrade(&out), version));
    }
    hide_diag::finish("copy");
    out
}

/// The entries `runs` (half-open index ranges, ascending) of an arena with
/// end offsets `ends`, as a new arena and ends. Large copies are split over
/// the hide threads.
fn gather_runs(buf: &[u8], ends: &[u32], runs: &[(usize, usize)]) -> (Vec<u8>, Vec<u32>) {
    let start = |i: usize| if i == 0 { 0 } else { ends[i - 1] as usize };
    let mut out_ends = Vec::with_capacity(runs.iter().map(|r| r.1 - r.0).sum());
    // (source range, destination offset) of each run's bytes.
    let mut parts = Vec::with_capacity(runs.len());
    let mut at = 0usize;
    for &(a, b) in runs {
        let (from, to) = (start(a), ends[b - 1] as usize);
        out_ends.extend(ends[a..b].iter().map(|&e| (e as usize - from + at) as u32));
        parts.push((from..to, at));
        at += to - from;
    }
    let mut out = vec![0u8; at];
    let threads = if at < (8 << 20) { 1 } else { hide_threads() };
    let per = at.div_ceil(threads.max(1)).max(1);
    std::thread::scope(|sc| {
        let mut rest: &mut [u8] = &mut out;
        let mut base = 0usize;
        let mut parts = parts.into_iter().peekable();
        while parts.peek().is_some() {
            // One thread's share: whole runs up to about `per` bytes.
            let mut mine = Vec::new();
            let mut len = 0usize;
            while let Some(p) = parts.next_if(|_| len < per) {
                len += p.0.len();
                mine.push(p);
            }
            let (chunk, tail) = std::mem::take(&mut rest).split_at_mut(len);
            rest = tail;
            let b0 = base;
            base += len;
            let job = move || {
                for (r, d) in mine {
                    chunk[d - b0..d - b0 + r.len()].copy_from_slice(&buf[r]);
                }
            };
            if threads == 1 {
                job();
            } else {
                sc.spawn(job);
            }
        }
    });
    (out, out_ends)
}

/// Opt-in timing of the hide work in one library request: with
/// ALBUMEN_HIDE_DIAG_FILE set, each filtered request appends one line of
/// phase times (ms since the request's hide work began) to that file. Off
/// (one cached env lookup) otherwise. For the 380k profile (XO 05:41Z).
/// FRAGO 10:22Z (4): the per-step timer of the last /api/library request
/// (ms): the server's library lock, each hide-check phase (from
/// `hide_diag`, as deltas), the view filter, the response write and the
/// handler total. The test subtracts the handler total from its own
/// round trip, so time outside the handler (accept, connect, scheduling)
/// is shown too.
static LIB_REQ_LAST: Mutex<String> = Mutex::new(String::new());

fn lib_req_record(
    lock: std::time::Duration,
    view: std::time::Duration,
    resp: std::time::Duration,
    total: std::time::Duration,
) {
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    let mut s = format!("srv_lock={:.2}", ms(lock));
    let mut prev = 0.0;
    let mut hide = 0.0;
    for (k, t) in hide_diag::take_last() {
        s.push_str(&format!(" {k}={:.2}", t - prev));
        prev = t;
        hide = t;
    }
    s.push_str(&format!(
        " view_other={:.2} respond={:.2} total={:.2}",
        (ms(view) - ms(lock) - hide).max(0.0),
        ms(total) - ms(resp),
        ms(total)
    ));
    // XO FRAGO 11:05Z (4): the request never waits on a reader; a busy
    // line is skipped and counted (`lib_req_skipped`).
    match LIB_REQ_LAST.try_lock() {
        Ok(mut g) => *g = s,
        Err(_) => {
            LIB_REQ_SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// `lib_req_record` lines skipped because a reader held LIB_REQ_LAST.
static LIB_REQ_SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// FRAGO 10:22Z (2): what an inline step (keep_shown, the hidden-set build)
/// spent its wall time on, kept for the slowest of each: the calling
/// thread's own CPU time and involuntary context switches (Linux) over the
/// step, its sub-phases, and (keep_shown) the worker threads' start delay
/// and CPU. Wall much larger than CPU with involuntary switches means the
/// thread was runnable but not running (preempted), not doing work.
mod inline_t {
    use std::sync::Mutex;
    use std::time::Instant;
    pub struct Probe {
        pub t: Instant,
        cpu: u64,
        ivcsw: (i64, i64),
        rq: i64,
    }
    /// This thread's run-queue wait in ns from
    /// /proc/thread-self/schedstat field 2 (Linux, print-only); -1 when
    /// unavailable (no procfs or schedstats).
    pub fn rq_ns() -> i64 {
        #[cfg(target_os = "linux")]
        {
            if let Ok(t) = std::fs::read_to_string("/proc/thread-self/schedstat") {
                if let Some(v) = t.split_whitespace().nth(1).and_then(|v| v.parse().ok()) {
                    return v;
                }
            }
            -1
        }
        #[cfg(not(target_os = "linux"))]
        {
            -1
        }
    }
    /// This thread's CPU time (us).
    pub fn cpu_us() -> u64 {
        #[cfg(unix)]
        {
            let mut ts = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: a valid out pointer to a timespec.
            if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0 {
                return ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000;
            }
            0
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::FILETIME;
            use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
            let z = || FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut c, mut e, mut k, mut u) = (z(), z(), z(), z());
            // SAFETY: the pseudo-handle of this thread and valid out pointers.
            if unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) } != 0 {
                let t = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
                return (t(k) + t(u)) / 10;
            }
            0
        }
        #[cfg(not(any(unix, windows)))]
        {
            0
        }
    }
    /// This thread's (involuntary, voluntary) context switches (Linux; -1
    /// elsewhere). Voluntary: it blocked (I/O, a lock, a sleep).
    fn ivcsw() -> (i64, i64) {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: zeroed rusage is a valid out value.
            let mut r: libc::rusage = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer.
            if unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut r) } == 0 {
                return (r.ru_nivcsw as i64, r.ru_nvcsw as i64);
            }
            (-1, -1)
        }
        #[cfg(not(target_os = "linux"))]
        {
            (-1, -1)
        }
    }
    pub fn start() -> Probe {
        Probe {
            t: Instant::now(),
            cpu: cpu_us(),
            ivcsw: ivcsw(),
            rq: rq_ns(),
        }
    }
    pub const KEEP: usize = 0;
    pub const BUILD: usize = 1;
    static SLOWEST: Mutex<[(u64, String); 2]> =
        Mutex::new([(0, String::new()), (0, String::new())]);
    /// Records the step if it is the slowest so far; `extra` is only built
    /// then.
    pub fn record(which: usize, p: &Probe, extra: impl FnOnce() -> String) {
        let wall = p.t.elapsed().as_micros() as u64;
        let mut s = SLOWEST.lock().unwrap();
        if wall < s[which].0 {
            return;
        }
        let cpu = cpu_us().saturating_sub(p.cpu);
        let rq = rq_ns();
        let rq = if rq < 0 || p.rq < 0 {
            "na".to_string()
        } else {
            format!("{:.2}", (rq - p.rq) as f64 / 1e6)
        };
        let (iv, v) = ivcsw();
        let (iv, v) = if iv < 0 || p.ivcsw.0 < 0 {
            (-1, -1)
        } else {
            (iv - p.ivcsw.0, v - p.ivcsw.1)
        };
        s[which] = (
            wall,
            format!(
                "wall_ms={:.2} cpu_ms={:.2} runq_delay_ms={rq} ivcsw={iv} vcsw={v} {}",
                wall as f64 / 1e3,
                cpu as f64 / 1e3,
                extra()
            ),
        );
    }
    pub fn json() -> serde_json::Value {
        let s = SLOWEST.lock().unwrap();
        serde_json::json!({ "keep": s[KEEP].1, "build": s[BUILD].1 })
    }
}

mod hide_diag {
    use std::cell::RefCell;
    use std::time::Instant;
    type Marks = (Instant, Vec<(&'static str, f64)>);
    thread_local!(static MARKS: RefCell<Option<Marks>> = const { RefCell::new(None) });
    fn file() -> Option<&'static std::path::PathBuf> {
        static F: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
        F.get_or_init(|| std::env::var_os("ALBUMEN_HIDE_DIAG_FILE").map(Into::into))
            .as_ref()
    }
    // FRAGO 10:22Z (4): the marks are always taken (a few pushes a
    // request), so every /api/library request's phases can be reported
    // (`take_last`); the diag file stays opt-in.
    thread_local!(static LAST: RefCell<Vec<(&'static str, f64)>> = const { RefCell::new(Vec::new()) });
    pub fn start() {
        MARKS.with(|m| *m.borrow_mut() = Some((Instant::now(), Vec::new())));
        LAST.with(|l| l.borrow_mut().clear());
    }
    pub fn mark(what: &'static str) {
        MARKS.with(|m| {
            if let Some((t, v)) = m.borrow_mut().as_mut() {
                v.push((what, t.elapsed().as_secs_f64() * 1000.0));
            }
        });
    }
    /// The phases (ms since `start`, cumulative) of this thread's last
    /// finished hide check.
    pub fn take_last() -> Vec<(&'static str, f64)> {
        LAST.with(|l| std::mem::take(&mut *l.borrow_mut()))
    }
    pub fn line(l: &str) {
        let Some(path) = file() else { return };
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{l}");
        }
    }
    pub fn finish(what: &'static str) {
        mark(what);
        let Some((_, v)) = MARKS.with(|m| m.borrow_mut().take()) else {
            return;
        };
        LAST.with(|l| *l.borrow_mut() = v.clone());
        let Some(path) = file() else { return };
        let mut line = String::from("hide_diag");
        for (k, ms) in v {
            line.push_str(&format!(" {k}={ms:.2}"));
        }
        line.push('\n');
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

/// For each photo of `v`, whether it is not in `hidden`.
fn shown_mask(v: &LibraryView, hidden: &std::collections::HashSet<String>) -> Vec<bool> {
    let n = v.len();
    let threads = if n < 50_000 { 1 } else { hide_threads() };
    if threads == 1 {
        return (0..n as u32).map(|i| !hidden.contains(v.path(i))).collect();
    }
    let mut out = vec![true; n];
    let chunk = n.div_ceil(threads);
    std::thread::scope(|sc| {
        for (k, part) in out.chunks_mut(chunk).enumerate() {
            sc.spawn(move || {
                for (j, s) in part.iter_mut().enumerate() {
                    *s = !hidden.contains(v.path((k * chunk + j) as u32));
                }
            });
        }
    });
    out
}

/// The view already filtered for a hide-state version: served as is, with
/// no per-photo lookup, until the version changes.
static FILTERED: Mutex<Option<(std::sync::Weak<LibraryView>, u64)>> = Mutex::new(None);

/// Whether `rel` is hidden right now, for `/img` and `/video`: its own
/// tombstone (read now, fail closed) or the current hide state of the
/// listing. Before a listing is ready only the tombstone is checked.
fn hidden_now(server: &Server, rel: &str) -> bool {
    match albumen_ingest::hides::receiver_hidden(&server.config.library, rel) {
        Ok(h) => {
            SERVE_NOTES.lock().unwrap().remove(rel);
            if h {
                return true;
            }
        }
        Err(err) => {
            eprintln!("albumen gui: hide: {err}");
            SERVE_NOTES.lock().unwrap().insert(rel.to_string(), err);
            return true;
        }
    }
    // Outside a family library only `rel`'s own tombstone (read above) or
    // a folder that can't be listed can hide it, so the per-listing state
    // is not needed. A family library asks the full (cached) state.
    let lib = &server.config.library;
    if !lib.join("genesis.json").is_file() {
        let dir = rel.rsplit_once('/').map_or("", |(d, _)| d);
        return std::fs::read_dir(lib.join(dir)).is_err();
    }
    let cur = server.library.lock().unwrap().clone();
    match cur {
        Some(v) if v.ready => hidden_for(server, &v).0.contains(rel),
        _ => false,
    }
}

/// The library's files from the persisted M3 path index (the one search
/// keeps outside the library): load it, stat each indexed directory, list
/// again only the changed ones, save. A cold open with a saved index never
/// walks the whole tree. No index dir, or any index error: a plain walk.
/// Sorted like [`library_files`], so both give the same listing.
/// `found` counts the photos a first build (no saved index) lists, as it
/// lists them, for the "photos so far" line.
fn library_files_indexed(
    library: &Path,
    found: &std::sync::atomic::AtomicUsize,
    found_paths: &Mutex<Vec<String>>,
    note: &Mutex<Option<String>>,
) -> Vec<String> {
    let dir = albumen_ingest::index::default_index_dir();
    library_files_indexed_in(library, dir.as_deref(), found, found_paths, note)
}

/// The `/api/found` answer: the running count and the photos found so far.
fn withheld_p95_ms() -> f64 {
    let mut w = WITHHELD_SAMPLES.lock().unwrap().clone();
    if w.is_empty() {
        return 0.0;
    }
    w.sort_unstable();
    w[((w.len() * 95).div_ceil(100)).saturating_sub(1)] as f64 / 1000.0
}

fn hide_status_json(server: &Server) -> serde_json::Value {
    use std::sync::atomic::Ordering::Relaxed;
    let generation = server
        .library
        .lock()
        .unwrap()
        .as_ref()
        .map_or(0, |v| v.generation);
    serde_json::json!({
        "pending": PENDING_DIRS.load(Relaxed),
        "version": HIDE_VERSION.load(Relaxed),
        "generation": generation,
        "found": server.found.load(Relaxed),
        "note_version": HIDE_NOTE_VERSION.load(Relaxed),
    })
}

fn found_json(server: &Server) -> serde_json::Value {
    let paths = server.found_paths.lock().unwrap().clone();
    let mut out = serde_json::json!({
        "found": server.found.load(std::sync::atomic::Ordering::Relaxed),
        "paths": paths,
        "index_note": server.index_note.lock().unwrap().clone(),
        "hide_note": current_hide_note(&server.config.library),
        "hide_note_version": HIDE_NOTE_VERSION.load(std::sync::atomic::Ordering::Relaxed),
        "hide_tombstone_reads": TOMB_READS.load(std::sync::atomic::Ordering::Relaxed),
        "hide_recheck_reads": RECHECK_READS.load(std::sync::atomic::Ordering::Relaxed),
        "hide_dirs_listed": DIRS_LISTED.load(std::sync::atomic::Ordering::Relaxed),
        "hide_key": key_kind().name(),
        "hide_changetime_keys": CHANGETIME_KEYS.load(std::sync::atomic::Ordering::Relaxed),
        "hide_dir_listed": DIR_LISTED.load(std::sync::atomic::Ordering::Relaxed),
        "hide_walk_prefiltered": WALK_PREFILTERED.load(std::sync::atomic::Ordering::SeqCst),
        "hide_view_same": VIEW_SAME.load(std::sync::atomic::Ordering::SeqCst),
        "hide_stamp_panics": STAMP_PANICS.load(std::sync::atomic::Ordering::Relaxed),
        "hide_req": req_stats::json(),
        "hide_lock_hold": lock_hold::json(),
        "hide_key_failures": KEY_FAILURES.load(std::sync::atomic::Ordering::Relaxed),
        "hide_same_tick_ms": RECENT_MS.load(std::sync::atomic::Ordering::Relaxed),
        "hide_fs": FS_NAME.lock().unwrap().clone(),
        "hide_writer_untrusted": WRITER_UNTRUSTED.load(std::sync::atomic::Ordering::Relaxed),
        "hide_pending_dirs": PENDING_DIRS.load(std::sync::atomic::Ordering::Relaxed),
        "hide_withheld_dirs": WITHHELD_DIRS.load(std::sync::atomic::Ordering::Relaxed),
        "hide_withheld_max_ms": WITHHELD_MAX_US.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0,
        "hide_withheld_last_ms": WITHHELD_LAST_US.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0,
        "hide_withheld_p95_ms": withheld_p95_ms(),
        "hide_withheld_samples": WITHHELD_SAMPLES.lock().unwrap().len(),
        "hide_version": HIDE_VERSION.load(std::sync::atomic::Ordering::Relaxed),
        "hide_keep_stats": KEEP_STATS.load(std::sync::atomic::Ordering::Relaxed),
        "hide_keep_last_ms": KEEP_STAT_LAST_US.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0,
        "hide_keep_max_ms": KEEP_STAT_MAX_US.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0,
        "hide_worker_panics": WORKER_PANICS.load(std::sync::atomic::Ordering::Relaxed),
        "hide_redispatched": REDISPATCHED.load(std::sync::atomic::Ordering::Relaxed),
        "walk_failures": WALK_FAILURES.load(std::sync::atomic::Ordering::Relaxed),
        "walk_retries": WALK_RETRIES.load(std::sync::atomic::Ordering::Relaxed),
        "hide_exhausted": EXHAUSTED.load(std::sync::atomic::Ordering::Relaxed),
        "hide_grew": GREW.load(std::sync::atomic::Ordering::Relaxed),
        "hide_rewalk_causes": REWALK_CAUSES.lock().unwrap().clone(),
        "hide_build_last_ms": BUILD_LAST_US.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0,
        "hide_build_max_ms": BUILD_MAX_US.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0,
        "hide_inline": inline_t::json(),
        "lib_req_last": LIB_REQ_LAST.lock().unwrap().clone(),
    });
    out["hide_offlock"] = offlock_json();
    out["lib_req_skipped"] = LIB_REQ_SKIPPED
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["keep_detail_skipped"] = KEEP_DETAIL_SKIPPED
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_found_note"] = found_note_t::json();
    out["hide_found_notify"] = found_watch::json();
    out["hide_preread"] = preread_json();
    out["hide_dirst"] = dirst_t::json();
    out["hide_stat_byname"] = byname::json();
    out["hide_req_retake_stale"] = REQ_RETAKE_STALE
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["lib_body_hits"] = LIB_BODY_HITS
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["lib_body_builds"] = LIB_BODY_BUILDS
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_age_rereads"] = HID_AGE_REREADS
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_reverified"] = HID_REVERIFIED
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_prestamp_calls"] = PRESTAMP_CALLS
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_prestamp_us"] =
        (PRESTAMP_NS.load(std::sync::atomic::Ordering::Relaxed) / 1000).into();
    out["hide_prestamp_folder_stats"] = PRESTAMP_FOLDER_STATS
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_prestamp_stats"] = PRESTAMP_STATS
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_prestamp_reused"] = PRESTAMP_REUSED
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_gen_backwards"] = GEN_BACKWARDS
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_prestamp_req_stale"] = PRESTAMP_REQ_STALE
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_prestamp_req_redone"] = PRESTAMP_REQ_REDONE
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_prekeep_used"] = PREKEEP_USED
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_prekeep_missed"] = PREKEEP_MISSED
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_apply_stale"] = APPLY_STALE
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out["hide_apply_gave_up"] = APPLY_GAVE_UP
        .load(std::sync::atomic::Ordering::Relaxed)
        .into();
    out
}

/// [`library_files_indexed`] with an explicit index directory.
fn library_files_indexed_in(
    library: &Path,
    dir: Option<&Path>,
    found: &std::sync::atomic::AtomicUsize,
    found_paths: &Mutex<Vec<String>>,
    note: &Mutex<Option<String>>,
) -> Vec<String> {
    use std::sync::atomic::Ordering;
    let mut n = 0usize;
    found.store(0, Ordering::Relaxed);
    found_paths.lock().unwrap().clear();
    let opened =
        albumen_ingest::index::LibraryIndex::open_with_progress(library, dir, &mut |rel| {
            // A first build streams tiles before the listing exists, so a
            // photo whose tombstone says hidden (or can't be read: fail
            // closed) is never counted or shown here either.
            if is_photo(rel) {
                match albumen_ingest::hides::receiver_hidden(library, rel) {
                    Ok(false) => {}
                    Ok(true) => return,
                    Err(err) => {
                        HIDE_NOTE
                            .lock()
                            .unwrap()
                            .get_or_insert_with(|| hide_note(std::slice::from_ref(&err)).unwrap());
                        return;
                    }
                }
                n += 1;
                if n <= FOUND_SHOWN {
                    found_paths.lock().unwrap().push(rel.to_string());
                }
                found.store(n, Ordering::Relaxed);
            }
        });
    match opened {
        Ok(index) => {
            *note.lock().unwrap() = index.save_error.clone();
            let mut paths = index.into_paths();
            paths.sort();
            let paths = without_hidden(library, paths);
            let photos = paths.iter().filter(|p| is_photo(p)).count();
            // The visible count, not the larger walk count: hidden photos
            // never inflate the header.
            found.store(photos, Ordering::Relaxed);
            paths
        }
        Err(_) => library_files(library),
    }
}

fn ext(rel: &str) -> Option<String> {
    rel.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())
}

/// A format the browser can show, so `/img` serves it.
fn is_image(rel: &str) -> bool {
    ext(rel).is_some_and(|e| IMAGE_EXT.contains(&e.as_str()))
}

/// Any photo in the library, previewable or not.
fn is_photo(rel: &str) -> bool {
    is_image(rel) || ext(rel).is_some_and(|e| PLACEHOLDER_EXT.contains(&e.as_str()))
}

#[cfg(test)]
pub fn library_json(library: &Path) -> serde_json::Value {
    let cache = live::cache_dir(library);
    library_json_with(library, cache.as_deref())
}

/// The newest `scan-*.jsonl` in the state folder, if any.
fn newest_scan(state: &Path) -> Option<PathBuf> {
    std::fs::read_dir(state)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("scan-") && n.ends_with(".jsonl")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max()
        .map(|(_, p)| p)
}

/// `library_json` with an explicit preview cache folder (None: no cache).
#[cfg(test)]
pub fn library_json_with(library: &Path, cache: Option<&Path>) -> serde_json::Value {
    library_json_scan(library, cache, &Default::default())
}

#[cfg(test)]
/// `library_json_with`, with the HEIC paths that the last background
/// thumbnail-index refresh found cached. The index itself is not read here.
pub fn library_json_scan(
    library: &Path,
    cache: Option<&Path>,
    thumbs_cached: &std::collections::HashSet<String>,
) -> serde_json::Value {
    let mut items = Vec::new();
    let (files, bytes) = library_items(
        library,
        library_files(library),
        cache,
        thumbs_cached,
        &mut |_, i| items.push(i),
    );
    serde_json::json!({
        "library": library.display().to_string(),
        "files": files,
        "events": events(&items),
        "images": items,
        "image_bytes": bytes,
    })
}

/// Every image record of `library_json_scan`, in path order, handed to
/// `sink` one at a time (with the file count) so no caller has to hold
/// them all. Returns (files, image bytes).
fn library_items(
    library: &Path,
    files: Vec<String>,
    cache: Option<&Path>,
    thumbs_cached: &std::collections::HashSet<String>,
    sink: &mut dyn FnMut(usize, serde_json::Value),
) -> (usize, u64) {
    // Live Photos: a still and a movie with the same folder and stem AND the
    // same ContentIdentifier are one photo. Same stem without a matching ID
    // stays two items, each with an Info line saying why.
    let mut mov_of: std::collections::HashMap<String, String> = Default::default();
    for rel in files.iter().filter(|r| live::is_video(r)) {
        if let Some(k) = pair_key(rel) {
            mov_of.entry(k).or_insert_with(|| rel.clone());
        }
    }
    let candidates: Vec<(&String, &String)> = files
        .iter()
        .filter(|r| live::is_still(r))
        .filter_map(|r| pair_key(r).and_then(|k| mov_of.get(&k)).map(|m| (r, m)))
        .collect();
    let mut probe: Vec<&str> = candidates
        .iter()
        .flat_map(|(s, m)| [s.as_str(), m.as_str()])
        .collect();
    probe.sort();
    probe.dedup();
    let ids = live::identifiers(library, &probe, cache);
    let mut live_of: std::collections::HashMap<String, String> = Default::default();
    let mut info: std::collections::HashMap<String, String> = Default::default();
    let mut merged_mov: std::collections::HashSet<String> = Default::default();
    let name = |rel: &str| rel.rsplit('/').next().unwrap_or(rel).to_string();
    for (still, mov) in candidates {
        let a = ids.get(still.as_str()).cloned().flatten();
        let b = ids.get(mov.as_str()).cloned().flatten();
        if a.is_some() && a == b && !merged_mov.contains(mov) {
            live_of.insert(still.clone(), mov.clone());
            merged_mov.insert(mov.clone());
        } else {
            let line = match (&a, &b) {
                (Some(_), Some(_)) => format!(
                    "Not joined as a Live Photo: {} and {} have different Live Photo IDs.",
                    name(still),
                    name(mov)
                ),
                (None, _) => format!(
                    "Not joined as a Live Photo with {}: {} has no Live Photo ID.",
                    name(mov),
                    name(still)
                ),
                (Some(_), None) => format!(
                    "Not joined as a Live Photo with {}: {} has no Live Photo ID.",
                    name(still),
                    name(mov)
                ),
            };
            info.insert(still.clone(), line.clone());
            info.entry(mov.clone()).or_insert(line);
        }
    }
    let mut bytes = 0u64;
    // RAW + JPEG pairs (same folder, same stem): one photo, shown as the JPEG.
    let mut raw_of: std::collections::HashMap<String, String> = Default::default();
    for rel in files.iter().filter(|r| is_raw(r)) {
        if let Some(k) = pair_key(rel) {
            raw_of.entry(k).or_insert_with(|| rel.clone());
        }
    }
    let mut paired_raw: std::collections::HashSet<String> = Default::default();
    for rel in files.iter().filter(|r| is_jpeg(r)) {
        if let Some(raw) = pair_key(rel).and_then(|k| raw_of.get(&k)) {
            paired_raw.insert(raw.clone());
        }
    }
    let size = |rel: &str| {
        std::fs::metadata(library.join(rel))
            .map(|m| m.len())
            .unwrap_or(0)
    };
    let nfiles = files.len();
    for rel in files.iter().filter(|rel| {
        (is_photo(rel) || live::is_video(rel))
            && !paired_raw.contains(*rel)
            && !merged_mov.contains(*rel)
    }) {
        let len = size(rel);
        bytes += len;
        let mut when = taken::taken(library, rel);
        let raw = is_jpeg(rel)
            .then(|| pair_key(rel).and_then(|k| raw_of.get(&k)))
            .flatten();
        // A pair's date: the JPEG's metadata, else the RAW's metadata,
        // then a date in the file name. Never a made-up date.
        if let Some(raw) = raw {
            let jpeg_meta = when.as_ref().is_some_and(|t| t.source == "photo metadata");
            if !jpeg_meta {
                if let Some(t) = taken::taken(library, raw).filter(|t| t.source == "photo metadata")
                {
                    when = Some(taken::Taken {
                        when: t.when,
                        source: "RAW photo metadata",
                    });
                }
            }
        }
        let mut item = serde_json::json!({
            "path": rel,
            "bytes": len,
            "taken": when.as_ref().map(|t| t.when.clone()),
            "taken_from": when.as_ref().map(|t| t.source),
            "preview": is_image(rel),
            "format": ext(rel).unwrap_or_default().to_ascii_uppercase(),
        });
        if let Some(raw) = raw {
            let raw_len = size(raw);
            bytes += raw_len;
            item["raw_bytes"] = raw_len.into();
            item["format"] = "RAW + JPEG".into();
            item["raw"] = raw.as_str().into();
        }
        if thumbs::is_heic(rel) {
            // No decoder: the tile is the honest placeholder.
            item["thumb"] = if thumbs_cached.contains(rel.as_str()) {
                "cached"
            } else {
                "none"
            }
            .into();
        }
        if live::is_video(rel) {
            item["video"] = true.into();
            // A lone H.264 movie gets a browser-drawn poster tile; HEVC
            // keeps the plain can't-preview copy (no decoder, no transcode).
            let (ok, codec) = live::playable(&library.join(rel));
            item["playable"] = ok.into();
            item["codec"] = codec.into();
        }
        if let Some(mov) = live_of.get(rel.as_str()) {
            let mov_len = size(mov);
            bytes += mov_len;
            item["live"] = mov.as_str().into();
            item["live_bytes"] = mov_len.into();
            // Only H.264 plays in the browser; HEVC gets the AC3 copy.
            let (ok, codec) = live::playable(&library.join(mov));
            item["live_playable"] = ok.into();
            item["live_codec"] = codec.into();
        }
        if let Some(line) = info.get(rel.as_str()) {
            item["info"] = line.as_str().into();
        }
        sink(nfiles, item);
    }
    (nfiles, bytes)
}

/// Events: photos grouped by the day they were taken, oldest first, each
/// sorted by time. Photos with no known date go last under "No date".
#[cfg(test)]
pub fn events(images: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let mut by_day: std::collections::BTreeMap<String, Vec<(String, String)>> =
        std::collections::BTreeMap::new();
    let mut undated = Vec::new();
    let viewable: std::collections::HashSet<&str> = images
        .iter()
        .filter(|i| i["preview"] != false)
        .filter_map(|i| i["path"].as_str())
        .collect();
    // The cover is the first photo a browser can show; a placeholder only
    // when the event has none.
    let cover = |paths: &[String]| {
        paths
            .iter()
            .find(|p| viewable.contains(p.as_str()))
            .unwrap_or(&paths[0])
            .clone()
    };
    for img in images {
        let path = img["path"].as_str().unwrap_or_default().to_string();
        match img["taken"].as_str() {
            Some(when) if when.len() >= 10 => by_day
                .entry(when[..10].to_string())
                .or_default()
                .push((when.to_string(), path)),
            _ => undated.push(path),
        }
    }
    let mut out: Vec<serde_json::Value> = by_day
        .into_iter()
        .map(|(day, mut photos)| {
            photos.sort();
            let paths: Vec<String> = photos.into_iter().map(|(_, p)| p).collect();
            serde_json::json!({
                "title": taken::day_title(&day),
                "day": day,
                "count": paths.len(),
                "key": cover(&paths),
                "photos": paths,
            })
        })
        .collect();
    if !undated.is_empty() {
        undated.sort();
        out.push(serde_json::json!({
            "title": "No date",
            "day": null,
            "count": undated.len(),
            "key": cover(&undated),
            "photos": undated,
        }));
    }
    out
}

/// A library image by its relative path. `..`, absolute paths, and anything
/// that resolves outside the library are refused.
pub fn read_image(library: &Path, rel: &str) -> Option<(Vec<u8>, &'static str)> {
    let rel_path = Path::new(rel);
    if rel.is_empty()
        || rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        || !is_image(rel)
    {
        return None;
    }
    let root = library.canonicalize().ok()?;
    let full = root.join(rel_path).canonicalize().ok()?;
    if !full.starts_with(&root) {
        return None;
    }
    let mime = match rel.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        _ => "image/jpeg",
    };
    let mut bytes = Vec::new();
    std::fs::File::open(full)
        .ok()?
        .read_to_end(&mut bytes)
        .ok()?;
    Some((bytes, mime))
}

/// The GUI's word for a status state.
pub fn state_word(state: crate::status::State) -> &'static str {
    use crate::status::State;
    match state {
        State::Ok => "ok",
        State::Stale => "stale",
        State::Damaged => "damaged",
        State::NotBackedUp => "not backed up",
        State::Unreadable => "unreadable",
    }
}

pub fn status_json(config: &Config, now: SystemTime) -> serde_json::Value {
    let reports: Vec<crate::status::Report> = config
        .backups
        .iter()
        .map(|d| crate::status::check(d, config.max_age_secs, now))
        .collect();
    let dests: Vec<serde_json::Value> = config
        .backups
        .iter()
        .zip(&reports)
        .map(|(dest, report)| {
            serde_json::json!({
                "dest": dest,
                "state": state_word(report.state),
                "text": report.text,
                "next": report.next,
            })
        })
        .collect();
    let exit = if reports.is_empty() {
        0
    } else {
        crate::status::render(&reports).1
    };
    let (summary, summary_next) = match crate::status::summary(&reports) {
        Some((line, next)) => (Some(line), next),
        None => (None, None),
    };
    serde_json::json!({
        "max_age_secs": config.max_age_secs,
        "destinations": dests,
        "summary": summary,
        "summary_next": summary_next,
        "exit": exit,
        "library": config.library.display().to_string(),
    })
}

/// Arguments for one job, run as this binary. Only these four kinds exist.
fn job_args(
    config: &Config,
    kind: &str,
    dest: Option<&str>,
    previous: Option<&Path>,
) -> Result<Vec<String>, String> {
    let stamp: String = crate::proof::utc(SystemTime::now())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let lib = config.library.display().to_string();
    let pick_dest = || -> Result<String, String> {
        let d = dest.ok_or("this action needs a backup folder")?;
        if config.backups.iter().any(|b| b == d) {
            Ok(d.to_string())
        } else {
            Err(format!("{d} is not one of this GUI's backup folders"))
        }
    };
    match kind {
        "scan" => {
            let mut n = 1;
            let mut manifest = config.state.join(format!("scan-{stamp}.jsonl"));
            while manifest.exists() {
                n += 1;
                manifest = config.state.join(format!("scan-{stamp}-{n}.jsonl"));
            }
            let mut args = vec![
                "scan".into(),
                lib,
                "--manifest".into(),
                manifest.display().to_string(),
            ];
            if let Some(prev) = previous {
                args.push("--previous".into());
                args.push(prev.display().to_string());
            }
            Ok(args)
        }
        "import" => {
            let card = config.card.as_ref().ok_or("no --card folder was given")?;
            Ok(vec![
                "import-card".into(),
                "--from".into(),
                card.display().to_string(),
                "--to".into(),
                lib,
            ])
        }
        "backup" => Ok(vec![
            "backup".into(),
            "--from".into(),
            lib,
            "--to".into(),
            pick_dest()?,
            "--state".into(),
            config.state.join("backup").display().to_string(),
        ]),
        "verify" => {
            let d = pick_dest()?;
            let manifest = Path::new(&d).join(crate::status::RECORD_NAME);
            let proofs = Path::new(&d).join(crate::backup::PROOF_DIR);
            let mut proof = proofs.join(format!("verify-{stamp}"));
            let mut n = 1;
            while proof.with_extension("md").exists() || proof.with_extension("json").exists() {
                n += 1;
                proof = proofs.join(format!("verify-{stamp}-{n}"));
            }
            Ok(vec![
                "verify-manifest".into(),
                "--manifest".into(),
                manifest.display().to_string(),
                "--against".into(),
                d,
                "--proof".into(),
                proof.display().to_string(),
            ])
        }
        _ => Err(format!("unknown action {kind:?}")),
    }
}
fn start_job(server: &Arc<Server>, kind: &str, dest: Option<&str>) -> Result<usize, String> {
    let previous = server.last_scan.lock().unwrap().clone();
    let args = job_args(&server.config, kind, dest, previous.as_deref())?;
    let total = match kind {
        "scan" => library_files(&server.config.library).len() as u64,
        _ => 0,
    };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let id = {
        let mut jobs = server.jobs.lock().unwrap();
        jobs.push(Job {
            kind: kind.to_string(),
            lines: vec![format!("$ albumen {}", args.join(" "))],
            total,
            ..Job::default()
        });
        jobs.len() - 1
    };
    let manifest = (kind == "scan").then(|| PathBuf::from(&args[3]));
    let scan_manifest = manifest.clone();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let s = Arc::clone(server);
    let err_reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(e) = stderr {
            out.extend(BufReader::new(e).lines().map_while(Result::ok));
        }
        out
    });
    let s2 = Arc::clone(server);
    let poller = manifest.map(|m| {
        std::thread::spawn(move || loop {
            let lines = std::fs::read_to_string(&m)
                .map(|t| t.lines().count() as u64)
                .unwrap_or(0);
            let finished = {
                let mut jobs = s2.jobs.lock().unwrap();
                jobs[id].done = lines.min(jobs[id].total);
                jobs[id].exit.is_some()
            };
            if finished {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        })
    });
    std::thread::spawn(move || {
        if let Some(o) = stdout {
            for line in BufReader::new(o).lines().map_while(Result::ok) {
                let mut jobs = s.jobs.lock().unwrap();
                jobs[id].lines.push(line);
                if jobs[id].total == 0 {
                    jobs[id].done += 1;
                }
            }
        }
        let errs = err_reader.join().unwrap_or_default();
        let code = child.wait().ok().and_then(|st| st.code()).unwrap_or(-1);
        if code == 0 {
            if let Some(m) = scan_manifest {
                *s.last_scan.lock().unwrap() = Some(m);
                refresh_thumbs(&s);
            }
        }
        let mut jobs = s.jobs.lock().unwrap();
        jobs[id].lines.extend(errs);
        if jobs[id].total > 0 && code == 0 {
            jobs[id].done = jobs[id].total;
        }
        jobs[id].exit = Some(code);
        drop(jobs);
        if let Some(p) = poller {
            let _ = p.join();
        }
    });
    Ok(id)
}

pub(crate) fn io_err(path: &Path, source: std::io::Error) -> IngestError {
    IngestError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// XO 03:22Z (2): what NTFS shows while a writer still holds a
    /// tombstone open. MS docs only promise a file's times are right once
    /// the writing handle is closed (and NTFS up to Server 2016 set them at
    /// close). Prints ChangeTime / LastWriteTime before, while open (read
    /// through another handle) and after close, and asserts the parts the
    /// design rests on: the bytes are visible at once, and the times after
    /// close differ from the ones before the write, so a stamp taken while
    /// the writer was open never matches again and the file is read again.
    #[cfg(windows)]
    #[test]
    fn ntfs_changetime_while_a_writer_is_open() {
        use std::io::Write;
        use std::os::windows::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("IMG_0001.JPG.albumen-tombstone");
        let showing = br#"{"hidden":false,"reason":"hide"}"#;
        let hiding = br#"{"hidden":true ,"reason":"hide"}"#;
        assert_eq!(showing.len(), hiding.len());
        std::fs::write(&p, showing).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let times = |p: &Path| {
            (
                change_time(p).unwrap(),
                std::fs::metadata(p).unwrap().last_write_time(),
            )
        };
        let before = times(&p);
        let (st_before, v_before) = stamp_and_read_windows(&p).unwrap();
        assert_eq!(v_before, Ok(false));
        std::thread::sleep(std::time::Duration::from_millis(200));
        let mut w = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        w.write_all(hiding).unwrap();
        w.flush().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let open = times(&p);
        let (st_open, v_open) = stamp_and_read_windows(&p).unwrap();
        let bn_open = byname::stamp(&p);
        drop(w);
        let after = times(&p);
        let (st_after, v_after) = stamp_and_read_windows(&p).unwrap();
        println!(
            "M7 NTFS_CHANGETIME before={before:?} open={open:?} after={after:?} \
             changetime_lag_while_open={} lastwrite_lag_while_open={} \
             stamp_before={st_before:?} stamp_open={st_open:?} stamp_after={st_after:?}",
            open.0 == before.0,
            open.1 == before.1,
        );
        // XO 11:02Z (B option 1): the by-name stamp (when the OS has it)
        // equals the handle path's after close and moves on from before.
        if byname::available() {
            let bn_after = byname::stamp(&p);
            println!(
                "M7 NTFS_BYNAME available=true before_handle={st_before:?} open_byname={bn_open:?} \
                 open_handle={st_open:?} after_byname={bn_after:?} after_handle={st_after:?}"
            );
            assert_eq!(
                bn_after, st_after,
                "by-name stamp differs from the handle's"
            );
            assert_ne!(bn_after, st_before, "by-name stamp never moved");
        } else {
            println!("M7 NTFS_BYNAME available=false (handle path only)");
        }
        // The new bytes are read at once, writer open or not.
        assert_eq!(v_open, Ok(true), "the open writer's bytes were not seen");
        assert_eq!(v_after, Ok(true));
        // After close the times moved, so no earlier stamp matches again.
        assert_ne!(after.0, before.0, "ChangeTime never changed after close");
        assert_ne!(
            st_after, st_before,
            "the stamp after close equals the one before the write"
        );
        if open.0 == before.0 {
            // ChangeTime lagged while open: the stamp taken then equals the
            // old one, but the verdict read with it was the new one, and the
            // close moved the stamp on, so the next check reads again.
            assert_ne!(st_after, st_open);
        }
    }

    /// XO 03:36Z (6): would deny-write sharing (FILE_SHARE_READ only) in
    /// change_time() be safe? The probe opens a tombstone as change_time()
    /// would with it (read, share read only). It does see an open writer
    /// (sharing violation, which would count as untrusted), and a writer
    /// opening after the check is fine; but a writer opening WHILE the
    /// check holds its handle is refused (ERROR_SHARING_VIOLATION, 32), which
    /// is a failed write for a sync tool. So change_time() keeps sharing
    /// read/write/delete (docs/m7-hide-limits.md: a hidden photo can show).
    /// This test prints how many such writes failed here.
    #[cfg(windows)]
    #[test]
    fn deny_write_sharing_would_refuse_a_sync_tools_write() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        const SHARING_VIOLATION: i32 = 32;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("IMG_0001.JPG.albumen-tombstone");
        std::fs::write(&p, br#"{"hidden":false,"reason":"hide"}"#).unwrap();
        let probe = |p: &Path| {
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(p)
        };
        let writer = |p: &Path| std::fs::OpenOptions::new().write(true).open(p);
        // A writer already open: the probe is refused (would be untrusted).
        let w = writer(&p).unwrap();
        let seen = probe(&p).err().and_then(|e| e.raw_os_error());
        drop(w);
        assert_eq!(seen, Some(SHARING_VIOLATION), "an open writer went unseen");
        // A writer opening after the check: fine.
        drop(probe(&p).unwrap());
        writer(&p).unwrap();
        // A writer opening during checks: count the refused writes.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let checker = {
            let (p, stop) = (p.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut n = 0u32;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    if let Ok(h) = probe(&p) {
                        std::thread::sleep(std::time::Duration::from_micros(200));
                        drop(h);
                    }
                    n += 1;
                }
                n
            })
        };
        let (mut ok, mut refused) = (0u32, 0u32);
        for _ in 0..2000 {
            match writer(&p) {
                Ok(_) => ok += 1,
                Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) => refused += 1,
                Err(e) => panic!("writer: {e}"),
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let checks = checker.join().unwrap();
        println!("M7 DENY_WRITE checks={checks} writer_ok={ok} writer_refused={refused}");
        // change_time() itself must never refuse a writer: it shares all.
        let w = writer(&p).unwrap();
        assert!(change_time(&p).is_some());
        drop(w);
    }

    /// F1: the compact listing streams the same images and events as the
    /// per-request listing did, and a page is a slice of it.
    /// /api/found: a first walk (no saved index) records the photos it
    /// finds, at most one page, never other files; a second open from the
    /// saved index lists the same files.
    #[test]
    fn an_ext_stamp_is_fine_only_with_a_sub_second_ctime() {
        use std::time::{Duration, UNIX_EPOCH};
        let two = Duration::from_secs(2);
        let m = UNIX_EPOCH + Duration::from_secs(1_000);
        // ext, ctime with ns: the fine window, from the later ctime.
        let (t, w) = stamp_window(m, 1_005_000_000_123, KeyKind::Ctime, true, two);
        assert_eq!(w, Duration::from_millis(50));
        assert_eq!(t, UNIX_EPOCH + Duration::from_nanos(1_005_000_000_123));
        // ext, whole-second ctime (maybe a 1 s inode): 2 s.
        assert_eq!(
            stamp_window(m, 1_005_000_000_000, KeyKind::Ctime, true, two).1,
            two
        );
        // not ext (nfs, unknown...): the filesystem's window even with ns.
        assert_eq!(
            stamp_window(m, 1_005_000_000_123, KeyKind::Ctime, false, two).1,
            two
        );
        // no ctime key (portable, ChangeTime): mtime and the fs window.
        assert_eq!(stamp_window(m, 7, KeyKind::Portable, true, two), (m, two));
        // Windows ChangeTime (100 ns ticks from 1601): a sub-second part
        // gets the fine window from the later of mtime and ChangeTime; a
        // whole second, or one before 1970, keeps 2 s.
        let to_unix = 116_444_736_000_000_000u64;
        let ct = to_unix + 1_005 * 10_000_000 + 7;
        let (t, w) = stamp_window(m, ct, KeyKind::ChangeTime, false, two);
        assert_eq!(w, RECENT_FINE);
        assert_eq!(
            t,
            SystemTime::UNIX_EPOCH + std::time::Duration::from_nanos(1_005_000_000_700)
        );
        assert_eq!(
            stamp_window(
                m,
                to_unix + 1_005 * 10_000_000,
                KeyKind::ChangeTime,
                false,
                two
            )
            .1,
            two
        );
        assert_eq!(
            stamp_window(m, 5, KeyKind::ChangeTime, false, two),
            (m, two)
        );
        // rsync -t set the mtime back: measured from the ctime.
        let old = UNIX_EPOCH + Duration::from_secs(10);
        assert_eq!(
            stamp_window(old, 1_005_000_000_000, KeyKind::Ctime, true, two).0,
            UNIX_EPOCH + Duration::from_secs(1_005)
        );
    }

    #[test]
    fn the_same_tick_window_is_fine_only_on_known_fine_ctime_filesystems() {
        use std::time::Duration;
        for m in [
            0x5846_5342u64,
            0x9123_683E,
            0x0102_1994,
            0xF2F5_2010,
            0x2FC1_2FC1,
        ] {
            assert_eq!(
                window_for_magic(Some(m)).0,
                Duration::from_millis(50),
                "{m:#x}"
            );
        }
        // ext2/3/4 share 0xEF53 and may have 1 s timestamps: coarse.
        assert_eq!(window_for_magic(Some(0xEF53)).0, Duration::from_secs(2));
        assert_eq!(window_for_magic(Some(0xEF53)).1, "ext2/3/4");
        for m in [
            0xEF53u64,
            0x6969,
            0x517B,
            0xFF53_4D42,
            0xFE53_4D42,
            0x6573_5546,
            0x4D44,
            0x2011_BAB0,
            0x4244,
            0x482B,
            0x794C_7630,
            0xDEAD,
        ] {
            assert_eq!(
                window_for_magic(Some(m)).0,
                Duration::from_secs(2),
                "{m:#x}"
            );
        }
        assert_eq!(window_for_magic(None).0, Duration::from_secs(2));
        assert_eq!(window_for_magic(Some(0x6969)).1, "nfs");
    }

    #[test]
    fn a_hide_problem_is_one_quiet_line_naming_the_file() {
        assert_eq!(hide_note(&[]), None);
        let one = hide_note(&["a.jpg.albumen-tombstone: not valid JSON (x); hiding it".into()]);
        assert_eq!(
            one.as_deref(),
            Some("Hidden because a hide file can't be read: a.jpg.albumen-tombstone: not valid JSON (x); hiding it")
        );
        let two = hide_note(&["a.jpg.albumen-tombstone: e".into(), "b: e".into()]).unwrap();
        assert!(two.starts_with("2 hide files can't be read"), "{two}");
        assert!(two.contains("a.jpg.albumen-tombstone"), "{two}");
        let fam = hide_note(&[
            "Family photos hidden: can't read the family log /l (x)/members\nio error".into(),
        ]);
        assert_eq!(
            fam.as_deref(),
            Some("Family photos hidden: can't read the family log /l (x)/members")
        );
    }

    #[test]
    fn api_found_lists_photos_found_by_a_first_walk() {
        let lib = tempfile::tempdir().unwrap();
        let idx = tempfile::tempdir().unwrap();
        let sub = lib.path().join("2024");
        std::fs::create_dir_all(&sub).unwrap();
        for k in 0..FOUND_SHOWN + 5 {
            std::fs::write(sub.join(format!("p{k:04}.jpg")), b"synthetic").unwrap();
        }
        std::fs::write(lib.path().join("notes.txt"), b"not a photo").unwrap();
        let found = std::sync::atomic::AtomicUsize::default();
        let found_paths = Mutex::new(Vec::new());
        let files = library_files_indexed_in(
            lib.path(),
            Some(idx.path()),
            &found,
            &found_paths,
            &Default::default(),
        );
        let server = Server {
            config: Config {
                library: lib.path().to_path_buf(),
                backups: Vec::new(),
                card: None,
                state: lib.path().to_path_buf(),
                max_age_secs: 0,
                demo: false,
            },
            jobs: Mutex::new(Vec::new()),
            last_scan: Mutex::new(None),
            thumbs: Mutex::new(ThumbView::default()),
            thumb_gen: Default::default(),
            library: Mutex::new(None),
            found,
            found_paths,
            index_note: Default::default(),
        };
        let v = found_json(&server);
        assert_eq!(v["found"], FOUND_SHOWN + 5);
        let paths: Vec<&str> = v["paths"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        assert_eq!(paths.len(), FOUND_SHOWN);
        assert!(paths
            .iter()
            .all(|p| p.starts_with("2024/") && p.ends_with(".jpg")));
        let unique: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), FOUND_SHOWN);
        assert!(paths.iter().all(|p| files.iter().any(|f| f == p)));
        // A second open from the saved index lists the same files.
        let again = library_files_indexed_in(
            lib.path(),
            Some(idx.path()),
            &Default::default(),
            &Mutex::new(Vec::new()),
            &Default::default(),
        );
        assert_eq!(again, files);
    }

    #[test]
    fn compact_listing_matches_library_json() {
        let work = tempfile::tempdir().unwrap();
        let built = demo::build(work.path()).unwrap();
        let server = Server {
            config: Config {
                library: built.library.clone(),
                backups: Vec::new(),
                card: None,
                state: built.state.clone(),
                max_age_secs: 0,
                demo: true,
            },
            jobs: Mutex::new(Vec::new()),
            last_scan: Mutex::new(None),
            thumbs: Mutex::new(ThumbView::default()),
            thumb_gen: Default::default(),
            library: Mutex::new(None),
            found: Default::default(),
            found_paths: Default::default(),
            index_note: Default::default(),
        };
        let mut early = 0;
        let files = library_files(&built.library);
        let view = LibraryView::build(&server, 7, files, &Default::default(), &mut |_| early += 1);
        let want = library_json(&built.library);
        let mut out = Vec::new();
        view.write_json(&mut out, None).unwrap();
        let got: serde_json::Value = serde_json::from_slice(&out).unwrap();
        for k in ["library", "files", "events", "images", "image_bytes"] {
            assert_eq!(got[k], want[k], "{k}");
        }
        assert_eq!(got["status"], "ready");
        assert_eq!(got["thumbs_generation"], 7);
        let n = want["images"].as_array().unwrap().len();
        assert!(n >= 3);
        let mut out = Vec::new();
        view.write_json(&mut out, Some((1, 2))).unwrap();
        let page: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            page["images"].as_array().unwrap()[..],
            want["images"].as_array().unwrap()[1..3]
        );
        assert_eq!(page["total_images"], n);
        assert!(page.get("events").is_none());
        assert_eq!(early, usize::from(n >= 200));
    }

    #[test]
    fn read_image_refuses_traversal_and_non_images() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        albumen_ingest::dest::create_dir_all(&lib).unwrap();
        let mut f = albumen_ingest::dest::create_file(&lib.join("a.png")).unwrap();
        f.write_all(b"png").unwrap();
        let mut f = albumen_ingest::dest::create_file(&dir.path().join("secret.png")).unwrap();
        f.write_all(b"secret").unwrap();
        assert_eq!(read_image(&lib, "a.png").unwrap().0, b"png");
        assert!(read_image(&lib, "../secret.png").is_none());
        assert!(read_image(&lib, "/etc/passwd").is_none());
        assert!(read_image(&lib, "a.txt").is_none());
        assert!(read_image(&lib, "").is_none());
    }

    #[test]
    fn job_args_only_known_kinds_and_folders() {
        let config = Config {
            library: "/lib".into(),
            backups: vec!["/b1".into()],
            card: None,
            state: "/state".into(),
            max_age_secs: 1,
            demo: false,
        };
        assert!(job_args(&config, "rm", None, None).is_err());
        assert!(job_args(&config, "backup", Some("/elsewhere"), None).is_err());
        assert!(job_args(&config, "import", None, None).is_err());
        let v = job_args(&config, "verify", Some("/b1"), None).unwrap();
        assert_eq!(v[0], "verify-manifest");
        assert_eq!(v[5], "--proof");
        // The proof path is built with Path::join, so compare as a path,
        // not as a '/'-separated string (Windows joins with '\\').
        let proof = Path::new(&v[6]);
        assert_eq!(
            proof.parent(),
            Some(Path::new("/b1").join("ALBUMEN-PROOFS").as_path())
        );
        assert!(proof
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("verify-")));
        let s = job_args(&config, "scan", None, Some(Path::new("/state/a.jsonl"))).unwrap();
        assert_eq!(&s[4..], ["--previous", "/state/a.jsonl"]);
        let b = job_args(&config, "backup", Some("/b1"), None).unwrap();
        assert_eq!(&b[..5], ["backup", "--from", "/lib", "--to", "/b1"]);
    }

    #[test]
    fn events_group_by_capture_day_and_put_undated_last() {
        let img = |p: &str, t: Option<&str>| serde_json::json!({ "path": p, "taken": t });
        let ev = events(&[
            img("b.png", Some("2026-10-04T08:00:00")),
            img("x.png", None),
            img("a2.png", Some("2026-10-03T12:00:00")),
            img("a1.png", Some("2026-10-03T09:00:00")),
        ]);
        let titles: Vec<&str> = ev.iter().map(|e| e["title"].as_str().unwrap()).collect();
        assert_eq!(titles, ["Oct 3, 2026", "Oct 4, 2026", "No date"]);
        assert_eq!(ev[0]["key"], "a1.png");
        assert_eq!(ev[0]["count"], 2);
    }

    #[test]
    fn heic_and_raw_are_listed_counted_and_dated_never_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
        let copy = |from: &str, to: &str| {
            let bytes = std::fs::read(fixtures.join(from)).unwrap();
            let mut f = albumen_ingest::dest::create_file(&lib.join(to)).unwrap();
            f.write_all(&bytes).unwrap();
        };
        copy("heic/IMG_0002.heic", "IMG_0002.HEIC");
        copy("raw-jpeg/IMG_0003.dng", "IMG_0003.dng");
        for name in [
            "a.cr2", "b.cr3", "c.nef", "d.arw", "e.orf", "f.rw2", "g.raf", "h.heif",
        ] {
            let mut f = albumen_ingest::dest::create_file(&lib.join(name)).unwrap();
            f.write_all(b"not a real raw").unwrap();
        }
        let v = library_json(lib);
        let images = v["images"].as_array().unwrap();
        assert_eq!(images.len(), 10, "{v}");
        assert!(images.iter().all(|i| i["preview"] == false), "{v}");
        let heic = images
            .iter()
            .find(|i| i["path"] == "IMG_0002.HEIC")
            .unwrap();
        assert_eq!(heic["taken"], "2018-04-01T12:00:00");
        assert_eq!(heic["format"], "HEIC");
        let dng = images.iter().find(|i| i["path"] == "IMG_0003.dng").unwrap();
        assert_eq!(dng["taken"], "2015-09-03T18:45:12");
        let ev = v["events"].as_array().unwrap();
        let total: u64 = ev.iter().map(|e| e["count"].as_u64().unwrap()).sum();
        assert_eq!(total, 10);
        let last = ev.last().unwrap();
        assert_eq!(
            (last["title"].as_str(), last["count"].as_u64()),
            (Some("No date"), Some(8))
        );
        // Listed, but /img still only serves what a browser can show.
        assert!(read_image(lib, "IMG_0002.HEIC").is_none());
    }

    #[test]
    fn raw_and_jpeg_with_the_same_stem_count_as_one_photo() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
        let copy = |from: &str, to: &str| {
            let bytes = std::fs::read(fixtures.join(from)).unwrap();
            let mut f = albumen_ingest::dest::create_file(&lib.join(to)).unwrap();
            f.write_all(&bytes).unwrap();
        };
        for sub in ["roll", "other"] {
            std::fs::create_dir(lib.join(sub)).unwrap();
        }
        copy("raw-jpeg/IMG_0003.dng", "roll/IMG_0003.dng");
        copy("raw-jpeg/IMG_0003.jpg", "roll/IMG_0003.JPG");
        // Same stem in another folder is not a pair; a lone RAW stays a RAW.
        copy("raw-jpeg/IMG_0003.dng", "other/IMG_0003.dng");
        copy("raw-jpeg/IMG_0003.jpg", "other/IMG_0004.jpg");
        let v = library_json(lib);
        let images = v["images"].as_array().unwrap();
        assert_eq!(images.len(), 3, "{v}");
        let total: u64 = v["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["count"].as_u64().unwrap())
            .sum();
        assert_eq!(total, 3, "{v}");
        let pair = images
            .iter()
            .find(|i| i["path"] == "roll/IMG_0003.JPG")
            .unwrap();
        assert_eq!(pair["format"], "RAW + JPEG");
        assert_eq!(pair["raw"], "roll/IMG_0003.dng");
        assert_eq!(pair["preview"], true);
        assert!(!images.iter().any(|i| i["path"] == "roll/IMG_0003.dng"));
        let lone = images
            .iter()
            .find(|i| i["path"] == "other/IMG_0003.dng")
            .unwrap();
        assert_eq!(lone["format"], "DNG");
        assert!(PAGE.contains("im.raw?' \\u00b7 RAW + JPEG'"));
    }

    #[test]
    fn pairs_need_the_exact_folder_and_take_jpeg_too() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
        let copy = |from: &str, to: &str| {
            let bytes = std::fs::read(fixtures.join(from)).unwrap();
            let mut f = albumen_ingest::dest::create_file(&lib.join(to)).unwrap();
            f.write_all(&bytes).unwrap();
        };
        std::fs::create_dir(lib.join("a")).unwrap();
        std::fs::create_dir(lib.join("Roll")).unwrap();
        // NTFS and APFS are case-insensitive by default: "roll" is then the
        // same folder as "Roll", so the case-only half cannot be built.
        let case_sensitive = !lib.join("roll").exists();
        if case_sensitive {
            std::fs::create_dir(lib.join("roll")).unwrap();
        }
        // .jpeg pairs; the JPEG has no date, so the RAW's metadata dates it.
        copy("raw-jpeg/IMG_0003.dng", "a/IMG_0003.DNG");
        let mut f = albumen_ingest::dest::create_file(&lib.join("a/img_0003.jpeg")).unwrap();
        f.write_all(b"no exif here").unwrap();
        // Folder names differ only in case: two folders, no pair.
        if case_sensitive {
            copy("raw-jpeg/IMG_0003.dng", "Roll/IMG_1.dng");
            copy("raw-jpeg/IMG_0003.jpg", "roll/IMG_1.jpg");
        }
        let v = library_json(lib);
        let images = v["images"].as_array().unwrap();
        let paths: Vec<&str> = images.iter().map(|i| i["path"].as_str().unwrap()).collect();
        let want: &[&str] = if case_sensitive {
            &["Roll/IMG_1.dng", "a/img_0003.jpeg", "roll/IMG_1.jpg"]
        } else {
            &["a/img_0003.jpeg"]
        };
        assert_eq!(paths, want, "{v}");
        let pair = &images[usize::from(case_sensitive)];
        assert_eq!(pair["format"], "RAW + JPEG");
        assert_eq!(pair["raw"], "a/IMG_0003.DNG");
        assert_eq!(pair["taken"], "2015-09-03T18:45:12");
        assert_eq!(pair["taken_from"], "RAW photo metadata");
        assert!(pair["raw_bytes"].as_u64().unwrap() > 0);
        if case_sensitive {
            assert!(images[2].get("raw").is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn job_args_take_windows_drive_paths() {
        let config = Config {
            library: r"C:\Photos\Library".into(),
            backups: vec![r"D:\Backup 1".into()],
            card: None,
            state: r"C:\Albumen\state".into(),
            max_age_secs: 1,
            demo: false,
        };
        let v = job_args(&config, "verify", Some(r"D:\Backup 1"), None).unwrap();
        assert_eq!(
            v[2],
            r"D:\Backup 1\".to_string() + crate::status::RECORD_NAME
        );
        let proof = Path::new(&v[6]);
        assert_eq!(
            proof.parent(),
            Some(Path::new(r"D:\Backup 1\ALBUMEN-PROOFS"))
        );
        let b = job_args(&config, "backup", Some(r"D:\Backup 1"), None).unwrap();
        assert_eq!(
            &b[..5],
            [
                "backup",
                "--from",
                r"C:\Photos\Library",
                "--to",
                r"D:\Backup 1"
            ]
        );
        assert_eq!(b[6], r"C:\Albumen\state\backup");
        assert!(job_args(&config, "backup", Some(r"D:\Other"), None).is_err());
    }

    #[test]
    fn event_cover_is_a_viewable_photo_when_one_exists() {
        let ev = events(&[
            serde_json::json!({"path": "a.dng", "taken": "2015-09-03T10:00:00", "preview": false}),
            serde_json::json!({"path": "b.jpg", "taken": "2015-09-03T11:00:00", "preview": true}),
            serde_json::json!({"path": "c.nef", "taken": null, "preview": false}),
        ]);
        assert_eq!(ev[0]["key"], "b.jpg");
        assert_eq!(ev[0]["photos"][0], "a.dng");
        assert_eq!(ev[1]["key"], "c.nef", "placeholder only when none can show");
    }

    // ---- M5 Live viewing (spec 1AyJZOLnjRe-V0gQp9ll4lfgKV9Pv4bvs) ----

    fn live_library(lib: &Path) {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
        let copy = |from: &str, to: &str| {
            let bytes = std::fs::read(fixtures.join(from)).unwrap();
            if let Some(dir) = Path::new(to).parent() {
                std::fs::create_dir_all(lib.join(dir)).unwrap();
            }
            let mut f = albumen_ingest::dest::create_file(&lib.join(to)).unwrap();
            f.write_all(&bytes).unwrap();
        };
        copy("live-photo/IMG_0005.heic", "roll/IMG_0005.HEIC");
        copy("live-photo/IMG_0005.mov", "roll/IMG_0005.MOV");
        // Same stem, but the still carries no Live Photo ID: two items.
        copy("heic/IMG_0002.heic", "roll/IMG_0006.heic");
        copy("live-photo/IMG_0005.mov", "roll/IMG_0006.mov");
        // A movie with no still at all.
        copy("live-photo/IMG_0005.mov", "clips/IMG_0007.mov");
    }

    /// Path, length, mtime and SHA-256 of every file under `root`.
    fn snapshot(root: &Path) -> Vec<(String, u64, SystemTime, String)> {
        use sha2::Digest as _;
        let mut out = Vec::new();
        let mut todo = vec![root.to_path_buf()];
        while let Some(dir) = todo.pop() {
            for e in std::fs::read_dir(&dir).unwrap() {
                let e = e.unwrap();
                let p = e.path();
                let m = std::fs::symlink_metadata(&p).unwrap();
                if m.is_dir() {
                    todo.push(p);
                    continue;
                }
                let bytes = std::fs::read(&p).unwrap();
                out.push((
                    p.strip_prefix(root).unwrap().to_string_lossy().into_owned(),
                    m.len(),
                    m.modified().unwrap(),
                    format!("{:x}", sha2::Sha256::digest(&bytes)),
                ));
            }
        }
        out.sort();
        out
    }

    /// AC1: a matched still + movie is one item with a LIVE movie; a
    /// same-stem pair without a matching ID stays two items, both explained.
    #[test]
    fn live_photo_pairs_by_content_identifier_only() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        std::fs::create_dir(&lib).unwrap();
        live_library(&lib);
        let v = library_json_with(&lib, None);
        let images = v["images"].as_array().unwrap();
        let paths: Vec<&str> = images.iter().map(|i| i["path"].as_str().unwrap()).collect();
        assert_eq!(
            paths,
            [
                "clips/IMG_0007.mov",
                "roll/IMG_0005.HEIC",
                "roll/IMG_0006.heic",
                "roll/IMG_0006.mov"
            ],
            "{v}"
        );
        let find = |p: &str| images.iter().find(|i| i["path"] == p).unwrap();
        let pair = find("roll/IMG_0005.HEIC");
        assert_eq!(pair["live"], "roll/IMG_0005.MOV");
        assert_eq!(pair["live_bytes"], 12865);
        assert!(pair.get("info").is_none(), "{pair}");
        for p in ["roll/IMG_0006.heic", "roll/IMG_0006.mov"] {
            let it = find(p);
            assert!(it.get("live").is_none(), "{it}");
            assert_eq!(
                it["info"],
                "Not joined as a Live Photo with IMG_0006.mov: IMG_0006.heic has no Live Photo ID."
            );
        }
        let lone = find("clips/IMG_0007.mov");
        assert_eq!(lone["video"], true);
        assert_eq!(lone["preview"], false);
        assert_eq!(lone["format"], "MOV");
        assert!(lone.get("info").is_none());
        let total: u64 = v["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["count"].as_u64().unwrap())
            .sum();
        assert_eq!(total, 4, "the Live pair counts as one photo");
    }

    /// AC1: two movies whose IDs differ from the still are not joined.
    #[test]
    fn different_identifiers_stay_apart_with_an_info_line() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
        let still = std::fs::read(fixtures.join("live-photo/IMG_0005.heic")).unwrap();
        let mut movie = std::fs::read(fixtures.join("live-photo/IMG_0005.mov")).unwrap();
        // Synthetic edit of a copy: change one hex digit of the movie's ID.
        let key = b"com.apple.quicktime.content.identifier";
        let at = movie.windows(key.len()).position(|w| w == key).unwrap();
        let uuid = b"B4E3C1A0-7F2D-4C8A-9E11-0A1B2C3D4E5F";
        let u = at
            + movie[at..]
                .windows(uuid.len())
                .position(|w| w == uuid)
                .unwrap();
        movie[u] = b'C';
        for (name, bytes) in [("IMG_0009.heic", &still), ("IMG_0009.mov", &movie)] {
            let mut f = albumen_ingest::dest::create_file(&lib.join(name)).unwrap();
            f.write_all(bytes).unwrap();
        }
        let v = library_json_with(lib, None);
        let images = v["images"].as_array().unwrap();
        assert_eq!(images.len(), 2, "{v}");
        for i in images {
            assert!(i.get("live").is_none());
            assert_eq!(
                i["info"],
                "Not joined as a Live Photo: IMG_0009.heic and IMG_0009.mov have different Live Photo IDs."
            );
        }
    }

    /// AC2: the preview cache lives under ALBUMEN_HOME, is disposable, and
    /// rebuilds with the same result after it is moved away.
    #[test]
    fn preview_cache_is_outside_the_library_and_rebuilds() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        let home = dir.path().join("home");
        std::fs::create_dir(&lib).unwrap();
        live_library(&lib);
        let cache = live::cache_dir_in(&home, &lib).unwrap();
        assert!(cache.starts_with(&home));
        let first = library_json_with(&lib, Some(&cache));
        let file = cache.join("live-ids-v1.json");
        assert!(file.is_file(), "cache written under ALBUMEN_HOME");
        let warm = library_json_with(&lib, Some(&cache));
        assert_eq!(first["images"], warm["images"]);
        // Move the cache away (never deleted) and rebuild.
        std::fs::rename(&cache, dir.path().join("moved-away")).unwrap();
        let rebuilt = library_json_with(&lib, Some(&cache));
        assert_eq!(first["images"], rebuilt["images"]);
        assert!(file.is_file(), "cache rebuilt");
        // A cache inside the library is refused, and the listing still works.
        assert!(live::cache_dir_in(&lib.join(".albumen"), &lib).is_none());
    }

    /// AC4: listing, caching and serving leave every original bit-exact
    /// (same names, sizes, mtimes and SHA-256) and add nothing to the library.
    #[test]
    fn live_viewing_never_writes_to_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        let home = dir.path().join("home");
        std::fs::create_dir(&lib).unwrap();
        live_library(&lib);
        let before = snapshot(&lib);
        let cache = live::cache_dir_in(&home, &lib).unwrap();
        for _ in 0..2 {
            let _ = library_json_with(&lib, Some(&cache));
        }
        let _ = library_json_with(&lib, None);
        let (movie, _) = live::read_video(&lib, "roll/IMG_0005.MOV").unwrap();
        assert_eq!(movie.len(), 12865);
        assert!(read_image(&lib, "roll/IMG_0005.HEIC").is_none());
        assert_eq!(before, snapshot(&lib));
    }

    // ---- M5 AC2-AC4 HEIC extension (S-H4, S-H5) ----

    /// S-H4: /api/library says thumb "none" for HEIC and never offers a preview.
    #[test]
    fn sh4_heic_items_report_thumb_none_and_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        let home = dir.path().join("home");
        std::fs::create_dir(&lib).unwrap();
        live_library(&lib);
        let cache = live::cache_dir_in(&home, &lib).unwrap();
        for c in [None, Some(cache.as_path())] {
            let v = library_json_with(&lib, c);
            let heic: Vec<_> = v["images"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| thumbs::is_heic(i["path"].as_str().unwrap()))
                .collect();
            assert_eq!(heic.len(), 2);
            for i in heic {
                assert_eq!(i["thumb"], "none");
                assert_eq!(i["preview"], false);
                assert_eq!(i["format"], "HEIC");
            }
        }
        assert!(read_image(&lib, "roll/IMG_0005.HEIC").is_none());
        assert!(PAGE.contains("Can't preview this file here. Your original is kept unchanged."));
    }

    /// S-H5: scan, GUI listing, index build, invalidate and rebuild leave every
    /// original identical (SHA-256, size, mtime) and add nothing. Covers HEIC,
    /// a Live pair, RAW+JPEG and an HEVC movie.
    #[test]
    fn sh5_originals_never_touched_across_scan_index_invalidate_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        let home = dir.path().join("home");
        std::fs::create_dir(&lib).unwrap();
        live_library(&lib);
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
        // Synthetic HEVC stub: the fixture movie with its sample entry set to hvc1.
        let mut hevc = std::fs::read(fixtures.join("live-photo/IMG_0005.mov")).unwrap();
        let at = hevc.windows(4).position(|w| w == b"avc1").unwrap();
        hevc[at..at + 4].copy_from_slice(b"hvc1");
        let put = |rel: &str, bytes: &[u8]| {
            let p = lib.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            albumen_ingest::dest::create_file(&p)
                .unwrap()
                .write_all(bytes)
                .unwrap();
        };
        put("raw/DSC_0001.NEF", b"synthetic raw bytes");
        put("raw/DSC_0001.JPG", b"synthetic jpeg bytes");
        put("clips/hevc.mov", &hevc);
        let before = snapshot(&lib);
        let kinds = |s: &[(String, u64, SystemTime, String)], e: &str| {
            s.iter()
                .filter(|f| f.0.to_ascii_lowercase().ends_with(e))
                .count()
        };
        assert!(kinds(&before, ".heic") >= 2 && kinds(&before, ".nef") == 1);
        assert!(kinds(&before, ".mov") >= 3);
        let hevc_codec = live::playable(&lib.join("clips/hevc.mov"));
        assert_eq!(hevc_codec, (false, Some("HEVC")));
        let state = dir.path().join("state");
        // Scan (M3): the real scanner writes its manifest outside the library.
        let manifest = state.join("scan-1.jsonl");
        let root = SourceRoot::open(&lib).unwrap();
        let stats = albumen_ingest::scan_tree(&root, &manifest).unwrap();
        assert_eq!(stats.files as usize, before.len());
        assert_eq!(before, snapshot(&lib), "after scan");
        let cache = live::cache_dir_in(&home, &lib).unwrap();
        let troot = thumbs::thumbs_root(&cache);
        // GUI listing: never builds or reads the thumbnail index (F1).
        let v = library_json_with(&lib, Some(&cache));
        assert!(v["images"].as_array().unwrap().len() >= 5);
        assert!(
            !troot.join(thumbs::INDEX_FILE).exists(),
            "listing left the index alone"
        );
        let heics: Vec<&str> = before
            .iter()
            .map(|f| f.0.as_str())
            .filter(|r| thumbs::is_heic(r))
            .collect();
        let heics: Vec<String> = heics.iter().map(|r| r.replace('\\', "/")).collect();
        let refs: Vec<&str> = heics.iter().map(String::as_str).collect();
        // Index build, as the background refresh does it, reusing the scan's hashes.
        let cold = thumbs::refresh(&lib, &refs, &troot, Some(&manifest));
        assert_eq!((cold.hashed, cold.from_scan), (0, refs.len() as u64));
        let warm = thumbs::refresh(&lib, &refs, &troot, Some(&manifest));
        assert_eq!(warm.hashed, 0, "warm index build re-hashes nothing");
        assert_eq!(warm.entries as usize, refs.len());
        assert_eq!(before, snapshot(&lib), "after GUI open and index build");
        // Invalidate: move the cache away (never delete), then rebuild.
        std::fs::rename(&cache, dir.path().join("moved-away")).unwrap();
        let rebuilt = thumbs::refresh(&lib, &refs, &troot, Some(&manifest));
        assert_eq!((rebuilt.hashed, rebuilt.from_scan), (0, refs.len() as u64));
        let _ = library_json_with(&lib, Some(&cache));
        let _ = library_json_with(&lib, None);
        assert_eq!(before, snapshot(&lib), "after invalidate and rebuild");
        assert_eq!(hevc_codec, live::playable(&lib.join("clips/hevc.mov")));
    }

    /// AC5: /video serves the original movie bytes unchanged, and the page
    /// plays it only on request, muted, with controls.
    #[test]
    fn live_movie_is_served_as_is_and_played_muted_on_request() {
        let dir = tempfile::tempdir().unwrap();
        live_library(dir.path());
        let want = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/live-photo/IMG_0005.mov"),
        )
        .unwrap();
        let (bytes, mime) = live::read_video(dir.path(), "roll/IMG_0005.MOV").unwrap();
        assert_eq!(bytes, want, "no transcode");
        assert_eq!(mime, "video/quicktime");
        assert!(live::read_video(dir.path(), "roll/IMG_0005.HEIC").is_none());
        assert!(live::read_video(dir.path(), "roll/../roll/IMG_0005.MOV").is_none());
        assert!(PAGE.contains("'/video?p='"));
        assert!(PAGE.contains("v.muted=true;v.controls=true"));
        assert!(PAGE.contains("l.textContent='LIVE'"));
        assert!(!PAGE.contains("autoplay"));
    }

    /// AC3: one plain sentence for anything the browser cannot show, with the
    /// file name and type; the old "not available yet" copy is gone.
    #[test]
    fn cant_preview_copy_names_the_file_and_type() {
        assert!(PAGE.contains(
            "const CANT=\"Can't preview this file here. Your original is kept unchanged.\";"
        ));
        // G3: tiles stay quiet (the copy is the hover title); one banner
        // per view says it once.
        assert!(PAGE.contains("i.title=CANT;"));
        assert!(!PAGE.contains("m.textContent=CANT;"));
        assert!(PAGE.contains("\" can't be previewed here yet. Your original\""));
        assert!(!PAGE.contains("\\u2014 '+base(p)"));
        assert!(PAGE.contains("im.format+'. '+CANT"));
        assert!(!PAGE.contains("preview not available yet"));
    }
    /// Gate ask 3: an HEVC Live Photo movie is flagged not playable, so the
    /// page shows the can't-preview copy instead of a player.
    #[test]
    fn hevc_live_movie_is_not_offered_a_player() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path();
        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/live-photo");
        let still = std::fs::read(fx.join("IMG_0005.heic")).unwrap();
        let mut stub = std::fs::read(fx.join("IMG_0005.mov")).unwrap();
        let at = stub.windows(4).position(|w| w == b"avc1").unwrap();
        stub[at..at + 4].copy_from_slice(b"hvc1");
        for (name, bytes) in [
            ("IMG_0005.heic", &still),
            (
                "IMG_0005.mov",
                &std::fs::read(fx.join("IMG_0005.mov")).unwrap(),
            ),
            ("IMG_0010.heic", &still),
            ("IMG_0010.mov", &stub),
        ] {
            let mut f = albumen_ingest::dest::create_file(&lib.join(name)).unwrap();
            f.write_all(bytes).unwrap();
        }
        let v = library_json_with(lib, None);
        let find = |p: &str| {
            v["images"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["path"] == p)
                .unwrap()
                .clone()
        };
        let h264 = find("IMG_0005.heic");
        assert_eq!(h264["live_playable"], true);
        assert_eq!(h264["live_codec"], "H.264");
        let hevc = find("IMG_0010.heic");
        assert_eq!(hevc["live"], "IMG_0010.mov");
        assert_eq!(hevc["live_playable"], false);
        assert_eq!(hevc["live_codec"], "HEVC");
        assert!(PAGE.contains("if(im.live_playable===false){"));
    }
    /// G1/G2: a lone H.264 movie is marked playable (poster tile), a lone
    /// HEVC movie is not (quiet tile, can't-preview copy, no player).
    #[test]
    fn lone_movies_carry_their_codec() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path();
        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/live-photo");
        let movie = std::fs::read(fx.join("IMG_0005.mov")).unwrap();
        let mut stub = movie.clone();
        let at = stub.windows(4).position(|w| w == b"avc1").unwrap();
        stub[at..at + 4].copy_from_slice(b"hvc1");
        for (name, bytes) in [("IMG_0008.MOV", &movie), ("IMG_0009.MOV", &stub)] {
            let mut f = albumen_ingest::dest::create_file(&lib.join(name)).unwrap();
            f.write_all(bytes).unwrap();
        }
        let v = library_json_with(lib, None);
        let find = |p: &str| {
            v["images"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["path"] == p)
                .unwrap()
                .clone()
        };
        let h264 = find("IMG_0008.MOV");
        assert_eq!(h264["video"], true);
        assert_eq!(h264["playable"], true);
        assert_eq!(h264["codec"], "H.264");
        let hevc = find("IMG_0009.MOV");
        assert_eq!(hevc["playable"], false);
        assert_eq!(hevc["codec"], "HEVC");
        assert!(PAGE.contains("const POSTER_MAX=6;"));
    }
    /// Re-gate 2: header counts treat a Live pair (one item) as one photo
    /// and a lone movie as a video, with singular and plural wording.
    #[test]
    fn header_counts_photos_and_videos_honestly() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        std::fs::create_dir(&lib).unwrap();
        live_library(&lib);
        let v = library_json_with(&lib, None);
        let images = v["images"].as_array().unwrap();
        let videos = images.iter().filter(|i| i["video"] == true).count();
        // IMG_0005 pair = 1 item; IMG_0006 heic + mov unpaired; IMG_0007 lone.
        assert_eq!((images.len() - videos, videos), (2, 2), "{v}");
        for s in [
            "function countText(ps){",
            "if(ph||!v)t.push(ph+(ph==1?' photo':' photos'));",
            "if(v)t.push(v+(v==1?' video':' videos'));return t.join(', ');}",
            "$('photos-count').textContent=countText(",
            "$('lib-count').textContent=countText(",
            "countText(e.photos)",
        ] {
            assert!(PAGE.contains(s), "{s}");
        }
        assert!(!PAGE.contains("lib.images.length+' photos'"));
    }

    /// XO FRAGO 10:44Z (F): what the always-on /api/library step timers
    /// (92f33bd) cost per request: `hide_diag` start, eight marks, finish,
    /// `lib_req_record` (format + the LIB_REQ_LAST lock) and the keep_shown
    /// KEEP_DETAIL try_lock write (XO FRAGO 11:30Z (d)), on vs off,
    /// with and without a second thread reading LIB_REQ_LAST the way
    /// /api/found does. Diagnostic: `cargo test --release -p albumen --bin
    /// albumen step_timer_overhead -- --ignored --nocapture`.
    #[test]
    #[ignore = "measurement, prints only"]
    fn step_timer_overhead() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};
        const N: u32 = 200_000;
        let one = |on: bool| {
            let t = Instant::now();
            if on {
                hide_diag::start();
                for k in ["a", "b", "c", "d", "e", "f", "g", "h"] {
                    hide_diag::mark(k);
                }
                hide_diag::finish("done");
                lib_req_record(
                    Duration::from_micros(3),
                    Duration::from_micros(40),
                    Duration::from_micros(5),
                    Duration::from_micros(60),
                );
                keep_detail_set(|| format!("group_ms={:.2} threads=1 checks_ms={:.2}", 0.1, 0.2));
            }
            std::hint::black_box(t.elapsed())
        };
        let run = |on: bool| {
            let mut v: Vec<u64> = (0..N).map(|_| one(on).as_nanos() as u64).collect();
            v.sort_unstable();
            (v[v.len() / 2], v[v.len() * 99 / 100], *v.last().unwrap())
        };
        for contended in [false, true] {
            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let reader = contended.then(|| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        std::hint::black_box(LIB_REQ_LAST.lock().unwrap().clone());
                        std::hint::black_box(keep_detail_get());
                    }
                })
            });
            let off = run(false);
            let on = run(true);
            stop.store(true, Ordering::Relaxed);
            if let Some(r) = reader {
                r.join().unwrap();
            }
            println!(
                "M7 STEP_TIMER_OVERHEAD contended_reader={contended} n={N} off_ns p50={} p99={} max={} on_ns p50={} p99={} max={} lib_req_skipped={} keep_detail_skipped={}",
                off.0,
                off.1,
                off.2,
                on.0,
                on.1,
                on.2,
                LIB_REQ_SKIPPED.load(Ordering::Relaxed),
                KEEP_DETAIL_SKIPPED.load(Ordering::Relaxed)
            );
        }
    }
}
