// SPDX-License-Identifier: Apache-2.0

//! Scheduled scrub: re-fingerprint Albumen's archive copies, and heal its
//! thumbnails and transcript sidecars in the data folder.
//!
//! Photo folders, the archive directory, and import destinations are opened
//! read-only. Every write goes to the data folder through
//! [`albumen_ingest::dest`]. The design is in `docs/design/scrub.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_ingest::{dest, sha256_hex};
use serde_json::{json, Value};

use crate::grid_previews::{self, PreviewHealth, Store};
use crate::library_scan::library_key;
use crate::transcripts::{self, TranscriptRecord};

/// Default number of items one run examines.
pub const DEFAULT_LIMIT: u64 = 1_000_000;
/// Edge of the thumbnails the library server caches in `thumbs/`.
const LAN_THUMB_EDGE: u32 = 480;
const MAX_LISTED: usize = 200;

const PHASES: [&str; 6] = [
    "receipts",
    "imports",
    "library",
    "thumbnails",
    "sidecars",
    "done",
];

/// Options for one scrub run.
#[derive(Clone, Debug)]
pub struct ScrubOptions {
    pub home: PathBuf,
    pub library: Option<PathBuf>,
    pub limit: u64,
}

/// Result of one scrub run.
#[derive(Clone, Debug, Default)]
pub struct ScrubOutcome {
    pub report: String,
    pub damaged: u64,
    pub cycle_complete: bool,
}

#[derive(Clone, Debug)]
struct Cursor {
    phase: String,
    position: u64,
    stamp: String,
    cycle: u64,
}

#[derive(Clone, Debug, Default)]
struct Cycle {
    checked_copies: u64,
    matched_copies: u64,
    damaged: Vec<String>,
    damaged_count: u64,
    checked_thumbnails: u64,
    healed_thumbnails: u64,
    unhealed_thumbnails: Vec<String>,
    checked_sidecars: u64,
    healed_sidecars: u64,
    unhealed_sidecars: Vec<String>,
    damaged_paths: BTreeSet<String>,
}

fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn stamp_of(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            format!("{}:{mtime}", meta.len())
        }
        Err(_) => "absent".to_string(),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "scrub".to_string());
    let partial = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        file.write_all(bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
    }
    dest::rename(&partial, path).map_err(|err| err.to_string())
}

fn pretty(value: &Value) -> Vec<u8> {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.push('\n');
    text.into_bytes()
}

fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn inside(inner: &Path, outer: &Path) -> bool {
    let inner = resolved(inner);
    let outer = resolved(outer);
    inner == outer || inner.starts_with(&outer)
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn safe_relative(relative: &str) -> bool {
    !relative.is_empty()
        && !relative.starts_with('/')
        && !relative.starts_with('\\')
        && !relative
            .split(['/', '\\'])
            .any(|part| part.is_empty() || part == "." || part == "..")
}

fn next_phase(phase: &str) -> &'static str {
    let index = PHASES.iter().position(|p| *p == phase).unwrap_or(0);
    PHASES[(index + 1).min(PHASES.len() - 1)]
}

fn load_cursor(dir: &Path) -> Cursor {
    let value = read_json(&dir.join("cursor.json")).unwrap_or(Value::Null);
    let phase = value["phase"].as_str().unwrap_or("receipts").to_string();
    Cursor {
        phase: if PHASES.contains(&phase.as_str()) && phase != "done" {
            phase
        } else {
            "receipts".to_string()
        },
        position: value["position"].as_u64().unwrap_or(0),
        stamp: value["stamp"].as_str().unwrap_or("").to_string(),
        cycle: value["cycle"].as_u64().unwrap_or(1),
    }
}

fn save_cursor(dir: &Path, cursor: &Cursor) -> Result<(), String> {
    write_atomic(
        &dir.join("cursor.json"),
        &pretty(&json!({
            "phase": cursor.phase,
            "position": cursor.position,
            "stamp": cursor.stamp,
            "cycle": cursor.cycle,
            "updated_at": now_iso(),
        })),
    )
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn load_cycle(dir: &Path) -> Cycle {
    let Some(value) = read_json(&dir.join("cycle.json")) else {
        return Cycle::default();
    };
    Cycle {
        checked_copies: value["checked_copies"].as_u64().unwrap_or(0),
        matched_copies: value["matched_copies"].as_u64().unwrap_or(0),
        damaged: strings(&value["damaged"]),
        damaged_count: value["damaged_count"].as_u64().unwrap_or(0),
        checked_thumbnails: value["checked_thumbnails"].as_u64().unwrap_or(0),
        healed_thumbnails: value["healed_thumbnails"].as_u64().unwrap_or(0),
        unhealed_thumbnails: strings(&value["unhealed_thumbnails"]),
        checked_sidecars: value["checked_sidecars"].as_u64().unwrap_or(0),
        healed_sidecars: value["healed_sidecars"].as_u64().unwrap_or(0),
        unhealed_sidecars: strings(&value["unhealed_sidecars"]),
        damaged_paths: strings(&value["damaged_paths"]).into_iter().collect(),
    }
}

fn save_cycle(dir: &Path, cycle: &Cycle) -> Result<(), String> {
    write_atomic(
        &dir.join("cycle.json"),
        &pretty(&json!({
            "checked_copies": cycle.checked_copies,
            "matched_copies": cycle.matched_copies,
            "damaged": cycle.damaged,
            "damaged_count": cycle.damaged_count,
            "checked_thumbnails": cycle.checked_thumbnails,
            "healed_thumbnails": cycle.healed_thumbnails,
            "unhealed_thumbnails": cycle.unhealed_thumbnails,
            "checked_sidecars": cycle.checked_sidecars,
            "healed_sidecars": cycle.healed_sidecars,
            "unhealed_sidecars": cycle.unhealed_sidecars,
            "damaged_paths": cycle.damaged_paths.iter().collect::<Vec<_>>(),
        })),
    )
}

fn push_listed(list: &mut Vec<String>, item: String) {
    if list.len() < MAX_LISTED && !list.contains(&item) {
        list.push(item);
    }
}

fn archive_directory(home: &Path) -> Option<PathBuf> {
    let value = read_json(&home.join("device-roles.json"))?;
    let text = value.get("archive_directory").and_then(Value::as_str)?;
    let path = PathBuf::from(text);
    if text.is_empty() || !path.is_absolute() {
        None
    } else {
        Some(path)
    }
}

fn import_destinations(home: &Path) -> BTreeMap<String, PathBuf> {
    let mut map = BTreeMap::new();
    let Some(value) = read_json(&home.join("destinations.json")) else {
        return map;
    };
    if let Some(rows) = value.get("destinations").and_then(Value::as_array) {
        for row in rows {
            if let (Some(id), Some(root)) = (
                row.get("id").and_then(Value::as_str),
                row.get("root").and_then(Value::as_str),
            ) {
                map.insert(id.to_string(), PathBuf::from(root));
            }
        }
    }
    map
}

enum CopyState {
    Match,
    Damaged(String),
    Missing,
}

fn check_copy(path: &Path, expected: &str) -> CopyState {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => match sha256_hex(path) {
            Ok(actual) if actual.eq_ignore_ascii_case(expected) => CopyState::Match,
            Ok(actual) => CopyState::Damaged(actual),
            Err(err) => CopyState::Damaged(format!("unreadable: {err}")),
        },
        _ => CopyState::Missing,
    }
}

fn record_copy(cycle: &mut Cycle, label: &str, library_relative: Option<&str>, state: CopyState) {
    cycle.checked_copies += 1;
    match state {
        CopyState::Match => cycle.matched_copies += 1,
        CopyState::Damaged(actual) => {
            cycle.damaged_count += 1;
            push_listed(
                &mut cycle.damaged,
                format!("{label}: bytes no longer match the recorded fingerprint (now {actual})"),
            );
            if let Some(relative) = library_relative {
                cycle.damaged_paths.insert(relative.to_string());
            }
        }
        CopyState::Missing => {
            cycle.damaged_count += 1;
            push_listed(&mut cycle.damaged, format!("{label}: missing"));
            if let Some(relative) = library_relative {
                cycle.damaged_paths.insert(relative.to_string());
            }
        }
    }
}

fn catalog_path(home: &Path, library: &Path) -> PathBuf {
    home.join("catalog")
        .join(library_key(library))
        .join("photos.jsonl")
}

/// Calls `each` for every catalog row (relative path, mtime) after the first
/// `skip` rows, until `each` returns false. Returns true when the end was reached.
fn for_catalog_rows(catalog: &Path, skip: u64, mut each: impl FnMut(&str, i64) -> bool) -> bool {
    let Ok(file) = File::open(catalog) else {
        return true;
    };
    let mut seen = 0u64;
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let Ok(line) = line else { continue };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if index == 0 && value.get("path").is_none() {
            continue;
        }
        let Some(path) = value.get("path").and_then(Value::as_str) else {
            continue;
        };
        seen += 1;
        if seen <= skip {
            continue;
        }
        if crate::library_file::relative_rejected(path) {
            continue;
        }
        let mtime = value.get("mtime").and_then(Value::as_i64).unwrap_or(0);
        if !each(path, mtime) {
            return false;
        }
    }
    true
}

fn advance(cursor: &mut Cursor) {
    cursor.phase = next_phase(&cursor.phase).to_string();
    cursor.position = 0;
    cursor.stamp.clear();
}

/// Run one bounded scrub batch.
pub fn run(options: &ScrubOptions) -> Result<ScrubOutcome, String> {
    crate::fingerprint::lower_thread_priority();
    let home = options.home.clone();
    let library = options.library.clone().filter(|path| path.is_dir());
    if let Some(library) = library.as_deref() {
        if inside(&home, library) {
            return Err(
                "Albumen keeps scrub state in its data folder, outside the photo folder"
                    .to_string(),
            );
        }
    }
    let archive = archive_directory(&home);
    if let Some(archive) = archive.as_deref() {
        if inside(&home, archive) {
            return Err(
                "Albumen keeps scrub state in its data folder, outside the archive directory"
                    .to_string(),
            );
        }
    }
    let destinations = import_destinations(&home);
    for root in destinations.values() {
        if inside(&home, root) {
            return Err(
                "Albumen keeps scrub state in its data folder, outside import destinations"
                    .to_string(),
            );
        }
    }
    let scrub_dir = home.join("scrub");
    dest::create_dir_all(&scrub_dir).map_err(|err| err.to_string())?;
    let mut cursor = load_cursor(&scrub_dir);
    let mut cycle = load_cycle(&scrub_dir);
    let mut budget = options.limit.max(1);

    while budget > 0 && cursor.phase != "done" {
        match cursor.phase.as_str() {
            "receipts" => receipts_batch(
                &home,
                library.as_deref(),
                archive.as_deref(),
                &mut cursor,
                &mut cycle,
                &mut budget,
            ),
            "imports" => imports_batch(&home, &destinations, &mut cursor, &mut cycle, &mut budget),
            "library" => library_batch(
                &home,
                library.as_deref(),
                &mut cursor,
                &mut cycle,
                &mut budget,
            ),
            "thumbnails" => thumbnails_batch(
                &home,
                library.as_deref(),
                &mut cursor,
                &mut cycle,
                &mut budget,
            ),
            _ => sidecars_batch(
                &home,
                library.as_deref(),
                &mut cursor,
                &mut cycle,
                &mut budget,
            ),
        }
    }

    let cycle_complete = cursor.phase == "done";
    let damaged = cycle.damaged_count;
    let report = render_report(&cycle, &cursor, cycle_complete);
    write_atomic(&scrub_dir.join("report.txt"), report.as_bytes())?;
    if cycle_complete {
        write_atomic(
            &scrub_dir.join("report.json"),
            &pretty(&json!({
                "finished_at": now_iso(),
                "cycle": cursor.cycle,
                "checked_copies": cycle.checked_copies,
                "matched_copies": cycle.matched_copies,
                "damaged_count": cycle.damaged_count,
                "damaged": cycle.damaged,
                "checked_thumbnails": cycle.checked_thumbnails,
                "healed_thumbnails": cycle.healed_thumbnails,
                "unhealed_thumbnails": cycle.unhealed_thumbnails,
                "checked_sidecars": cycle.checked_sidecars,
                "healed_sidecars": cycle.healed_sidecars,
                "unhealed_sidecars": cycle.unhealed_sidecars,
            })),
        )?;
        let next = Cursor {
            phase: "receipts".to_string(),
            position: 0,
            stamp: String::new(),
            cycle: cursor.cycle + 1,
        };
        save_cursor(&scrub_dir, &next)?;
        save_cycle(&scrub_dir, &Cycle::default())?;
    } else {
        save_cursor(&scrub_dir, &cursor)?;
        save_cycle(&scrub_dir, &cycle)?;
    }
    Ok(ScrubOutcome {
        report,
        damaged,
        cycle_complete,
    })
}

fn receipts_batch(
    home: &Path,
    library: Option<&Path>,
    archive: Option<&Path>,
    cursor: &mut Cursor,
    cycle: &mut Cycle,
    budget: &mut u64,
) {
    let receipts = home.join("receipts").join("originals.jsonl");
    let stamp = stamp_of(&receipts);
    if cursor.stamp != stamp {
        cursor.position = 0;
        cursor.stamp = stamp;
    }
    let Some(archive) = archive else {
        advance(cursor);
        return;
    };
    let Ok(file) = File::open(&receipts) else {
        advance(cursor);
        return;
    };
    let library_is_archive = library.is_some_and(|library| resolved(library) == resolved(archive));
    let mut line_no = 0u64;
    let mut finished = true;
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { break };
        line_no += 1;
        if line_no <= cursor.position {
            continue;
        }
        if *budget == 0 {
            finished = false;
            break;
        }
        *budget -= 1;
        cursor.position = line_no;
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let (Some(sha), Some(relative)) = (
            value.get("sha256").and_then(Value::as_str),
            value.get("stored_path").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !safe_relative(relative) {
            continue;
        }
        let state = check_copy(&archive.join(relative), sha);
        let lib_rel = library_is_archive.then_some(relative);
        record_copy(cycle, &format!("archive copy {relative}"), lib_rel, state);
    }
    if finished {
        advance(cursor);
    }
}

fn imports_batch(
    home: &Path,
    destinations: &BTreeMap<String, PathBuf>,
    cursor: &mut Cursor,
    cycle: &mut Cycle,
    budget: &mut u64,
) {
    let receipts = home.join("import-receipts.jsonl");
    let stamp = stamp_of(&receipts);
    if cursor.stamp != stamp {
        cursor.position = 0;
        cursor.stamp = stamp;
    }
    let Ok(file) = File::open(&receipts) else {
        advance(cursor);
        return;
    };
    let mut line_no = 0u64;
    let mut finished = true;
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { break };
        line_no += 1;
        if line_no <= cursor.position {
            continue;
        }
        if *budget == 0 {
            finished = false;
            break;
        }
        *budget -= 1;
        cursor.position = line_no;
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let result = value.get("result").and_then(Value::as_str).unwrap_or("");
        if !matches!(
            result,
            "stored" | "already_present" | "stored_suffixed" | "undated"
        ) {
            continue;
        }
        let (Some(sha), Some(relative), Some(id)) = (
            value.get("sha256").and_then(Value::as_str),
            value.get("relative_path").and_then(Value::as_str),
            value.get("destination_id").and_then(Value::as_str),
        ) else {
            continue;
        };
        let Some(root) = destinations.get(id) else {
            continue;
        };
        if !safe_relative(relative) {
            continue;
        }
        let state = check_copy(&root.join(relative), sha);
        record_copy(cycle, &format!("archive copy {relative}"), None, state);
    }
    if finished {
        advance(cursor);
    }
}

fn library_batch(
    home: &Path,
    library: Option<&Path>,
    cursor: &mut Cursor,
    cycle: &mut Cycle,
    budget: &mut u64,
) {
    let Some(library) = library else {
        advance(cursor);
        return;
    };
    let catalog = catalog_path(home, library);
    let db = crate::fingerprint::db_path(home, library);
    let stamp = format!("{}|{}", stamp_of(&catalog), stamp_of(&db));
    if cursor.stamp != stamp {
        cursor.position = 0;
        cursor.stamp = stamp;
    }
    if !db.is_file() || !catalog.is_file() {
        advance(cursor);
        return;
    }
    let finished = for_catalog_rows(&catalog, cursor.position, |relative, _| {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        cursor.position += 1;
        let Some(expected) = crate::fingerprint::recorded_sha(&db, relative) else {
            return true;
        };
        let state = check_copy(&library.join(relative), &expected);
        record_copy(
            cycle,
            &format!("library copy {relative}"),
            Some(relative),
            state,
        );
        true
    });
    if finished {
        advance(cursor);
    }
}

fn jpeg_ok(path: &Path) -> bool {
    std::fs::read(path)
        .map(|bytes| crate::thumbnail::is_jpeg(&bytes))
        .unwrap_or(false)
}

fn thumbnails_batch(
    home: &Path,
    library: Option<&Path>,
    cursor: &mut Cursor,
    cycle: &mut Cycle,
    budget: &mut u64,
) {
    let Some(library) = library else {
        advance(cursor);
        return;
    };
    let catalog = catalog_path(home, library);
    let stamp = stamp_of(&catalog);
    if cursor.stamp != stamp {
        cursor.position = 0;
        cursor.stamp = stamp;
    }
    if !catalog.is_file() {
        advance(cursor);
        return;
    }
    let store = match Store::open(home) {
        Ok(store) => store,
        Err(_) => {
            advance(cursor);
            return;
        }
    };
    let thumbs = home.join("thumbs");
    let finished = for_catalog_rows(&catalog, cursor.position, |relative, mtime| {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        cursor.position += 1;
        cycle.checked_thumbnails += 1;
        let relative: &str = relative;
        let original_damaged = cycle.damaged_paths.contains(relative);
        let original_present = library.join(relative).is_file();

        // Grid preview.
        let health = grid_previews::preview_health(&store, relative);
        if matches!(
            health,
            PreviewHealth::Missing | PreviewHealth::Corrupt | PreviewHealth::Absent
        ) {
            if original_present && !original_damaged {
                match grid_previews::rebuild_preview(library, home, &store, relative, mtime) {
                    Ok(())
                        if matches!(
                            grid_previews::preview_health(&store, relative),
                            PreviewHealth::Healthy | PreviewHealth::Skipped
                        ) =>
                    {
                        if health != PreviewHealth::Absent {
                            cycle.healed_thumbnails += 1;
                        }
                    }
                    _ => {
                        if health != PreviewHealth::Absent {
                            push_listed(&mut cycle.unhealed_thumbnails, relative.to_string());
                        }
                    }
                }
            } else if health != PreviewHealth::Absent {
                push_listed(&mut cycle.unhealed_thumbnails, relative.to_string());
            }
        }

        // Screen preview, only when one was built before.
        let screen = grid_previews::screen_preview_file(home, relative);
        if screen.is_file() && !jpeg_ok(&screen) && original_present && !original_damaged {
            dest::remove_file_best_effort(&screen);
            match grid_previews::screen_preview(library, home, relative) {
                Ok(_) if jpeg_ok(&screen) => cycle.healed_thumbnails += 1,
                _ => push_listed(&mut cycle.unhealed_thumbnails, relative.to_string()),
            }
        }

        // Cached thumbnail served at /v1/thumb, only when one was cached before.
        if let Some(cached) =
            crate::thumbnail::cached_thumbnail_file(library, &thumbs, relative, LAN_THUMB_EDGE)
        {
            if cached.is_file() && !jpeg_ok(&cached) && !original_damaged {
                match crate::thumbnail::thumbnail(
                    library,
                    Some(&thumbs),
                    relative,
                    Some(u64::from(LAN_THUMB_EDGE)),
                ) {
                    Ok(_) if jpeg_ok(&cached) => cycle.healed_thumbnails += 1,
                    _ => push_listed(&mut cycle.unhealed_thumbnails, relative.to_string()),
                }
            }
        }
        true
    });
    if finished {
        advance(cursor);
    }
}

fn sidecars_batch(
    home: &Path,
    library: Option<&Path>,
    cursor: &mut Cursor,
    cycle: &mut Cycle,
    budget: &mut u64,
) {
    let Some(library) = library else {
        advance(cursor);
        return;
    };
    let Ok(index_path) = transcripts::library_index_path(home, library) else {
        advance(cursor);
        return;
    };
    let stamp = stamp_of(&index_path);
    if cursor.stamp != stamp {
        cursor.position = 0;
        cursor.stamp = stamp;
    }
    let Ok(index) = transcripts::load_library_index(home, library) else {
        advance(cursor);
        return;
    };
    let mut finished = true;
    for (position, (relative, entry)) in index.items.iter().enumerate() {
        let position = position as u64;
        if position < cursor.position {
            continue;
        }
        if *budget == 0 {
            finished = false;
            break;
        }
        *budget -= 1;
        cursor.position = position + 1;
        if !transcripts::valid_fingerprint(&entry.fingerprint) {
            continue;
        }
        cycle.checked_sidecars += 1;
        let healthy = matches!(
            transcripts::load_sidecar(home, library, &entry.fingerprint),
            Ok(Some(_))
        );
        if healthy {
            continue;
        }
        if !matches!(entry.status.as_str(), "ready" | "no_speech" | "failed") {
            push_listed(&mut cycle.unhealed_sidecars, relative.to_string());
            continue;
        }
        match restore_sidecar(home, library, &entry.fingerprint, entry) {
            Ok(()) => cycle.healed_sidecars += 1,
            Err(_) => push_listed(&mut cycle.unhealed_sidecars, relative.to_string()),
        }
    }
    if finished {
        advance(cursor);
    }
}

/// Rebuilds a transcript sidecar from the per-library index entry.
fn restore_sidecar(
    home: &Path,
    library: &Path,
    fingerprint: &str,
    entry: &transcripts::LibraryTranscriptEntry,
) -> Result<(), String> {
    let path =
        transcripts::sidecar_path(home, library, fingerprint).map_err(|e| format!("{e:?}"))?;
    // Keep the engine fields when the damaged file can still be read as JSON.
    let previous = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let field = |name: &str, fallback: &str| {
        previous
            .as_ref()
            .and_then(|value| value.get(name))
            .and_then(Value::as_str)
            .unwrap_or(fallback)
            .to_string()
    };
    let record = TranscriptRecord {
        v: 1,
        fingerprint: fingerprint.to_string(),
        status: entry.status.clone(),
        text: entry.text.clone(),
        segments: entry.segments.clone(),
        language: entry.language.clone(),
        engine: field("engine", "albumen-scrub"),
        engine_version: field("engine_version", "1"),
        updated_at_ms: entry.updated_at_ms,
        attempts: previous
            .as_ref()
            .and_then(|value| value.get("attempts"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        next_retry_at_ms: 0,
        last_error: None,
        content_sha256: String::new(),
    };
    transcripts::save_sidecar(home, library, &record).map_err(|e| format!("{e:?}"))?;
    match transcripts::load_sidecar(home, library, fingerprint) {
        Ok(Some(_)) => Ok(()),
        _ => Err("the rebuilt sidecar did not pass its integrity check".to_string()),
    }
}

fn render_report(cycle: &Cycle, cursor: &Cursor, complete: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!("Albumen scrub, {}\n", now_iso()));
    if complete {
        out.push_str(&format!("Cycle {} finished.\n", cursor.cycle));
    } else {
        out.push_str(&format!(
            "Cycle {} in progress: next batch starts in the {} phase.\n",
            cursor.cycle, cursor.phase
        ));
    }
    out.push_str(&format!(
        "Archive copies checked: {}, matching: {}, damaged or missing: {}\n",
        cycle.checked_copies, cycle.matched_copies, cycle.damaged_count
    ));
    for item in &cycle.damaged {
        out.push_str(&format!("  {item}\n"));
    }
    if cycle.damaged_count > 0 {
        out.push_str(
            "  Damaged copies are left in place. Albumen does not replace an existing copy.\n",
        );
    }
    out.push_str(&format!(
        "Thumbnails checked: {}, rebuilt: {}\n",
        cycle.checked_thumbnails, cycle.healed_thumbnails
    ));
    for item in &cycle.unhealed_thumbnails {
        out.push_str(&format!("  not rebuilt: {item}\n"));
    }
    out.push_str(&format!(
        "Transcript sidecars checked: {}, rebuilt: {}\n",
        cycle.checked_sidecars, cycle.healed_sidecars
    ));
    for item in &cycle.unhealed_sidecars {
        out.push_str(&format!("  not rebuilt: {item}\n"));
    }
    out
}
