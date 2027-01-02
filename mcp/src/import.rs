// SPDX-License-Identifier: Apache-2.0

//! Read-only import of four source kinds, with provenance in the data folder.
//!
//! Copies go through `copy_verify`. A SHA-256 already stored is one item.
//! The same source identity updates `last_seen` and does not add a row.
//! A different kind, album, contributor, or original path does. Sources are
//! only read. Capture time is EXIF `DateTimeOriginal` plus its offset, then
//! the sidecar `photoTakenTime`, and never the file mtime.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_ingest::{copy_verify_file, dest, sha256_hex, SourceRoot};
use serde_json::{json, Value};
use zip::ZipArchive;

use crate::paths;

pub(crate) const PROVENANCE: &str = "provenance.jsonl";

/// Two capture clocks within this many seconds are the same instant.
/// A wider gap is recorded and left unresolved for a person to review.
pub(crate) const CAPTURE_CONFLICT_SECS: i64 = 120;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Folder,
    SyncedFolder,
    AccountExport,
    SharedZip,
}

impl Kind {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "folder" => Some(Self::Folder),
            "synced-folder" => Some(Self::SyncedFolder),
            "account-export" => Some(Self::AccountExport),
            "shared-zip" => Some(Self::SharedZip),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::SyncedFolder => "synced-folder",
            Self::AccountExport => "account-export",
            Self::SharedZip => "shared-zip",
        }
    }
}

struct Member {
    original_path: String,
    readable: PathBuf,
    album: Option<String>,
}

/// Plan or perform an import. `apply` false writes nothing.
pub fn import(
    process_library: &Path,
    from: &Path,
    kind_text: &str,
    contributor: &str,
    album: Option<&str>,
    to: Option<&Path>,
    apply: bool,
) -> Result<Value, String> {
    let kind = Kind::parse(kind_text).ok_or_else(|| {
        "kind must be folder, synced-folder, account-export, or shared-zip".to_string()
    })?;
    if contributor.is_empty() {
        return Err("contributor must not be empty".to_string());
    }
    if !from.exists() {
        return Err(format!("source is missing: {}", from.display()));
    }
    let source = SourceRoot::open(from).map_err(|err| err.to_string())?;
    let resolved = paths::read(process_library)?;
    let dest = match to {
        Some(path) => path.to_path_buf(),
        None => resolved["staging"]["path"]
            .as_str()
            .map(PathBuf::from)
            .ok_or_else(|| "staging is unset; pass to or remember it with paths_set".to_string())?,
    };
    source.refuse_inside(&dest).map_err(|err| err.to_string())?;
    let data_dir = PathBuf::from(
        resolved["data_dir"]["path"]
            .as_str()
            .ok_or_else(|| "data folder is unset".to_string())?,
    );
    source
        .refuse_inside(&data_dir)
        .map_err(|err| err.to_string())?;
    let scratch =
        std::env::temp_dir().join(format!("albumen-import-{}-{}", std::process::id(), nanos()));
    crate::diag::begin(process_library, "import");
    let started = std::time::Instant::now();
    let members = match kind {
        Kind::SharedZip => zip_members(from, album, &scratch)?,
        Kind::Folder | Kind::SyncedFolder | Kind::AccountExport => walk_members(from, album)?,
    };
    let provenance_path = data_dir.join(PROVENANCE);
    let mut rows = load_rows(&provenance_path)?;
    let mut known = hashes_from(&rows);
    let imported_at = utc_now();
    let mut items = Vec::new();
    let mut next_id = next_row_id(&rows);
    let content_root: &Path = if kind == Kind::SharedZip {
        &scratch
    } else {
        from
    };
    for member in &members {
        let hash = sha256_hex(&member.readable).map_err(|err| err.to_string())?;
        let (status, stored_path) = if let Some(stored) = known.get(&hash) {
            ("verified_skip".to_string(), stored.clone())
        } else if !apply {
            known.insert(hash.clone(), member.original_path.clone());
            ("copy".to_string(), member.original_path.clone())
        } else {
            let placed = place_copy(&member.readable, &dest, &member.original_path)?;
            known.insert(hash.clone(), placed.stored_path.clone());
            (placed.status, placed.stored_path)
        };
        let capture = capture_for(content_root, &member.readable, &member.original_path);
        if apply {
            remember_row(
                &mut rows,
                &mut next_id,
                &Seen {
                    hash: &hash,
                    kind,
                    album: member.album.as_deref(),
                    contributor,
                    original_path: &member.original_path,
                    stored_path: &stored_path,
                    seen_at: &imported_at,
                    capture: &capture,
                },
            );
        }
        items.push(json!({
            "sha256": hash,
            "original_path": member.original_path,
            "album": member.album,
            "stored_path": stored_path,
            "status": status,
            "capture": capture,
        }));
    }
    if apply {
        write_rows(&provenance_path, &rows)?;
    }
    let mut sidecars = Vec::new();
    if kind == Kind::AccountExport && apply {
        sidecars = write_capture_sidecars(from, &dest, &items)?;
    }
    cleanup_scratch(&members, &scratch);
    crate::diag::finish(
        process_library,
        "import",
        members.len() as u64,
        members.len() as u64,
        started.elapsed().as_secs_f64(),
    );
    let copy_count = items.iter().filter(|item| item["status"] == "copy").count() as u64;
    let skip_count = items
        .iter()
        .filter(|item| item["status"] == "verified_skip")
        .count() as u64;
    Ok(json!({
        "dry_run": !apply,
        "applied": apply,
        "kind": kind.as_str(),
        "contributor": contributor,
        "from": source.canonical().display().to_string(),
        "to": dest.display().to_string(),
        "files": items.len(),
        "would_copy": copy_count,
        "verified_skip": skip_count,
        "copied": items.iter().filter(|item| item["status"] == "copied").count(),
        "sidecars": sidecars,
        "items": items,
    }))
}

struct Placed {
    status: String,
    stored_path: String,
}

fn place_copy(source: &Path, staging: &Path, original: &str) -> Result<Placed, String> {
    let filename = source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("source filename is not UTF-8: {}", source.display()))?;
    let parent = original
        .rsplit_once('/')
        .map(|(parent, _)| parent)
        .unwrap_or("");
    let mut stored = original.to_string();
    let mut dest_parent = if parent.is_empty() {
        staging.to_path_buf()
    } else {
        staging.join(parent)
    };
    let mut generation = 1u32;
    loop {
        dest::create_dir_all(&dest_parent).map_err(|err| err.to_string())?;
        let dest_file = dest_parent.join(filename);
        if dest_file.is_file() {
            let existing = sha256_hex(&dest_file).map_err(|err| err.to_string())?;
            let incoming = sha256_hex(source).map_err(|err| err.to_string())?;
            if existing == incoming {
                return Ok(Placed {
                    status: "verified_skip".to_string(),
                    stored_path: stored,
                });
            }
            generation += 1;
            let free = format!("_albumen/{generation}");
            dest_parent = if parent.is_empty() {
                staging.join(&free)
            } else {
                staging.join(parent).join(&free)
            };
            stored = if parent.is_empty() {
                format!("{free}/{filename}")
            } else {
                format!("{parent}/{free}/{filename}")
            };
            continue;
        }
        copy_verify_file(source, &dest_parent).map_err(|err| err.to_string())?;
        return Ok(Placed {
            status: "copied".to_string(),
            stored_path: stored,
        });
    }
}

fn write_capture_sidecars(
    source_root: &Path,
    staging: &Path,
    items: &[Value],
) -> Result<Vec<Value>, String> {
    let mut written = Vec::new();
    for item in items {
        let Some(original) = item["original_path"].as_str() else {
            continue;
        };
        let Some(partner) = json_partner(original) else {
            continue;
        };
        let Some(stored_partner) = items.iter().find_map(|other| {
            (other["original_path"].as_str() == Some(partner))
                .then(|| other["stored_path"].as_str().unwrap_or(partner).to_string())
        }) else {
            continue;
        };
        let bytes = fs::read(source_root.join(original)).map_err(|err| err.to_string())?;
        let value: Value = match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let capture = items
            .iter()
            .find(|other| other["original_path"].as_str() == Some(partner))
            .and_then(|other| other.get("capture"))
            .cloned()
            .unwrap_or(Value::Null);
        let Some(sidecar) = capture_sidecar(&value, partner, &capture) else {
            continue;
        };
        let dest = staging.join(&stored_partner);
        let sidecar_path = PathBuf::from(format!("{}.albumen.json", dest.display()));
        if sidecar_path.is_file() {
            let existing = sha256_hex(&sidecar_path).map_err(|err| err.to_string())?;
            let incoming = sha256_bytes(&sidecar);
            if existing != incoming {
                written.push(json!({
                    "path": sidecar_path.display().to_string(),
                    "status": "mismatch",
                }));
            }
            continue;
        }
        if let Some(parent) = sidecar_path.parent() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let partial = sidecar_path.with_extension(format!("json.partial-{}", std::process::id()));
        {
            let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
            file.write_all(&sidecar).map_err(|err| err.to_string())?;
            file.sync_all().map_err(|err| err.to_string())?;
        }
        dest::rename(&partial, &sidecar_path).map_err(|err| err.to_string())?;
        written.push(json!({
            "path": sidecar_path.display().to_string(),
            "sha256": sha256_bytes(&sidecar),
            "status": "albumen-sidecar",
            "photoTakenTime": value.pointer("/photoTakenTime/timestamp"),
        }));
    }
    Ok(written)
}

fn json_partner(original: &str) -> Option<&str> {
    original
        .strip_suffix(".supplemental-metadata.json")
        .or_else(|| original.strip_suffix(".json"))
        .filter(|partner| !partner.is_empty())
}

fn capture_sidecar(value: &Value, partner: &str, capture: &Value) -> Option<Vec<u8>> {
    let taken = value
        .pointer("/photoTakenTime/timestamp")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty());
    let geo = value.get("geoData").and_then(|geo| {
        let lat = geo.get("latitude")?.as_f64()?;
        let lon = geo.get("longitude")?.as_f64()?;
        if lat == 0.0 && lon == 0.0 {
            return None;
        }
        Some((lat, lon, geo.get("altitude").and_then(Value::as_f64)))
    });
    if taken.is_none() && geo.is_none() {
        return None;
    }
    let mut map = serde_json::Map::new();
    map.insert("partner".to_string(), json!(partner));
    if let Some(taken) = taken {
        map.insert("photoTakenTime".to_string(), json!(taken));
        if let Ok(secs) = taken.parse::<i64>() {
            map.insert("photoTakenTimeUtc".to_string(), json!(utc_from_secs(secs)));
        }
    }
    if let Some((lat, lon, alt)) = geo {
        map.insert("latitude".to_string(), json!(lat));
        map.insert("longitude".to_string(), json!(lon));
        if let Some(alt) = alt {
            map.insert("altitude".to_string(), json!(alt));
        }
    }
    if capture.as_object().is_some() {
        map.insert("capture".to_string(), capture.clone());
    }
    let mut bytes = serde_json::to_vec(&Value::Object(map)).ok()?;
    bytes.push(b'\n');
    Some(bytes)
}

fn sha256_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Provenance rows for one hash or original path. One page.
pub fn provenance(
    process_library: &Path,
    sha256: Option<&str>,
    path: Option<&str>,
    cursor: Option<&str>,
    limit: usize,
) -> Result<Value, String> {
    if sha256.is_none() && path.is_none() {
        return Err("provenance needs sha256 or path".to_string());
    }
    let resolved = paths::read(process_library)?;
    let file = PathBuf::from(
        resolved["data_dir"]["path"]
            .as_str()
            .ok_or_else(|| "data folder is unset".to_string())?,
    )
    .join(PROVENANCE);
    let text = if file.exists() {
        fs::read_to_string(&file).map_err(|err| err.to_string())?
    } else {
        String::new()
    };
    let mut rows = Vec::new();
    for line in text.lines().filter(|line| !line.is_empty()) {
        let value: Value = serde_json::from_str(line).map_err(|err| err.to_string())?;
        let hash_ok = sha256
            .map(|hash| value["sha256"].as_str() == Some(hash))
            .unwrap_or(true);
        let path_ok = path
            .map(|path| {
                value["original_path"].as_str() == Some(path)
                    || value["stored_path"].as_str() == Some(path)
            })
            .unwrap_or(true);
        if hash_ok && path_ok {
            rows.push(value);
        }
    }
    let start = match cursor {
        Some(cursor) => rows
            .iter()
            .position(|row| row["id"].as_str() == Some(cursor))
            .map(|index| index + 1)
            .unwrap_or(0),
        None => 0,
    };
    let page: Vec<_> = rows.iter().skip(start).take(limit).cloned().collect();
    let next = if start + page.len() < rows.len() {
        page.last()
            .and_then(|row| row["id"].as_str())
            .map(str::to_string)
    } else {
        None
    };
    Ok(json!({
        "rows": page,
        "next_cursor": next,
    }))
}

fn walk_members(root: &Path, album: Option<&str>) -> Result<Vec<Member>, String> {
    let mut out = Vec::new();
    walk(root, root, album, &mut out)?;
    out.sort_by(|left, right| left.original_path.cmp(&right.original_path));
    Ok(out)
}

fn walk(root: &Path, dir: &Path, album: Option<&str>, out: &mut Vec<Member>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk(root, &path, album, out)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| format!("path escaped the source: {}", path.display()))?;
        let original_path = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if original_path.split('/').any(unsafe_component) {
            return Err(format!("refusing source path {original_path}"));
        }
        out.push(Member {
            album: album
                .map(str::to_string)
                .or_else(|| album_from_relative(&original_path)),
            original_path,
            readable: path,
        });
    }
    Ok(())
}

fn zip_members(
    zip_path: &Path,
    album: Option<&str>,
    scratch: &Path,
) -> Result<Vec<Member>, String> {
    if !zip_path.is_file() {
        return Err(format!("shared zip is not a file: {}", zip_path.display()));
    }
    let file = File::open(zip_path).map_err(|err| err.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|err| format!("reading zip: {err}"))?;
    dest::create_dir_all(scratch).map_err(|err| err.to_string())?;
    let mut out = Vec::new();
    for index in 0..archive.len() {
        let mut member = archive
            .by_index(index)
            .map_err(|err| format!("reading zip member: {err}"))?;
        if member.is_dir() {
            continue;
        }
        let name = member
            .name()
            .map_err(|err| format!("zip member name: {err}"))?
            .replace('\\', "/");
        if name.split('/').any(unsafe_component) {
            return Err(format!("refusing zip member {name}"));
        }
        let readable = scratch.join(&name);
        if let Some(parent) = readable.parent() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        {
            let mut output = dest::create_file(&readable).map_err(|err| err.to_string())?;
            std::io::copy(&mut member, &mut output).map_err(|err| err.to_string())?;
            output.sync_all().map_err(|err| err.to_string())?;
        }
        out.push(Member {
            album: album
                .map(str::to_string)
                .or_else(|| album_from_relative(&name)),
            original_path: name,
            readable,
        });
    }
    out.sort_by(|left, right| left.original_path.cmp(&right.original_path));
    Ok(out)
}

fn cleanup_scratch(members: &[Member], scratch: &Path) {
    for member in members {
        if member.readable.starts_with(scratch) {
            let _ = dest::remove_file(&member.readable);
        }
    }
    let _ = dest::remove_dir(scratch);
}

fn album_from_relative(path: &str) -> Option<String> {
    let parent = path.rsplit_once('/')?.0;
    let first = parent.split('/').next().unwrap_or(parent);
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
}

fn unsafe_component(part: &str) -> bool {
    part.is_empty() || part == "." || part == ".." || part.contains('\0') || part.contains('\\')
}

pub(crate) fn data_folder(process_library: &Path) -> Result<PathBuf, String> {
    let resolved = paths::read(process_library)?;
    resolved["data_dir"]["path"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| "data folder is unset".to_string())
}

pub(crate) fn load_rows(path: &Path) -> Result<Vec<Value>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    let mut rows = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        rows.push(serde_json::from_str(line).map_err(|err| err.to_string())?);
    }
    Ok(rows)
}

fn hashes_from(rows: &[Value]) -> HashMap<String, String> {
    let mut known = HashMap::new();
    for row in rows {
        if let (Some(hash), Some(stored)) = (row["sha256"].as_str(), row["stored_path"].as_str()) {
            known
                .entry(hash.to_string())
                .or_insert_with(|| stored.to_string());
        }
    }
    known
}

fn next_row_id(rows: &[Value]) -> u64 {
    rows.iter()
        .filter_map(|row| row["id"].as_str())
        .filter_map(|id| id.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
        + 1
}

fn album_text(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or("")
}

struct Seen<'a> {
    hash: &'a str,
    kind: Kind,
    album: Option<&'a str>,
    contributor: &'a str,
    original_path: &'a str,
    stored_path: &'a str,
    seen_at: &'a str,
    capture: &'a Value,
}

fn remember_row(rows: &mut Vec<Value>, next_id: &mut u64, seen: &Seen<'_>) {
    let album_key = seen.album.unwrap_or("");
    if let Some(row) = rows.iter_mut().find(|row| {
        row["sha256"].as_str() == Some(seen.hash)
            && row["kind"].as_str() == Some(seen.kind.as_str())
            && album_text(row.get("album")) == album_key
            && row["contributor"].as_str() == Some(seen.contributor)
            && row["original_path"].as_str() == Some(seen.original_path)
    }) {
        row["last_seen"] = json!(seen.seen_at);
        row["capture"] = seen.capture.clone();
        return;
    }
    rows.push(json!({
        "id": next_id.to_string(),
        "sha256": seen.hash,
        "kind": seen.kind.as_str(),
        "album": seen.album,
        "contributor": seen.contributor,
        "original_path": seen.original_path,
        "stored_path": seen.stored_path,
        "imported_at": seen.seen_at,
        "last_seen": seen.seen_at,
        "capture": seen.capture,
    }));
    *next_id += 1;
}

fn write_rows(path: &Path, rows: &[Value]) -> Result<(), String> {
    if rows.is_empty() && !path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let partial = path.with_extension(format!("jsonl.partial-{}-{}", std::process::id(), nanos()));
    {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        for row in rows {
            writeln!(file, "{row}").map_err(|err| err.to_string())?;
        }
        file.sync_all().map_err(|err| err.to_string())?;
    }
    dest::rename(&partial, path).map_err(|err| err.to_string())?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::sync_dir(parent).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

fn capture_for(content_root: &Path, readable: &Path, original: &str) -> Value {
    if original.ends_with(".json") {
        return resolve_capture(None, None, None);
    }
    let (exif, offset) = exif_from_file(readable);
    let sidecar = sidecar_utc(content_root, original);
    resolve_capture(exif.as_deref(), offset.as_deref(), sidecar.as_deref())
}

fn sidecar_utc(content_root: &Path, original: &str) -> Option<String> {
    for suffix in [".supplemental-metadata.json", ".json"] {
        let path = content_root.join(format!("{original}{suffix}"));
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let Some(taken) = value
            .pointer("/photoTakenTime/timestamp")
            .and_then(Value::as_str)
        else {
            continue;
        };
        if let Ok(secs) = taken.parse::<i64>() {
            return Some(utc_from_secs(secs));
        }
    }
    None
}

fn resolve_capture(exif: Option<&str>, exif_offset: Option<&str>, sidecar: Option<&str>) -> Value {
    let exif_instant = exif.and_then(|text| instant_of_civil(text, exif_offset));
    let sidecar_instant = sidecar.and_then(instant_of_utc);
    let (from, resolved, conflict) = match (exif, sidecar, exif_instant, sidecar_instant) {
        (Some(_), Some(_), Some(exif_at), Some(sidecar_at))
            if (exif_at - sidecar_at).abs() > CAPTURE_CONFLICT_SECS =>
        {
            ("conflict", None, true)
        }
        (Some(exif), _, _, _) => ("exif", Some(display_exif(exif, exif_offset)), false),
        (None, Some(sidecar), _, _) => ("sidecar", Some(sidecar.to_string()), false),
        _ => ("none", None, false),
    };
    json!({
        "exif": exif,
        "exif_offset": exif_offset,
        "sidecar": sidecar,
        "resolved": resolved,
        "from": from,
        "conflict": conflict,
        "threshold_seconds": CAPTURE_CONFLICT_SECS,
    })
}

fn display_exif(civil: &str, offset: Option<&str>) -> String {
    match offset {
        Some(offset) => format!("{civil}{offset}"),
        None => civil.to_string(),
    }
}

/// The resolved capture instant, or nothing when it is missing or in conflict.
///
/// File mtime is not read.
pub(crate) fn capture_resolved(path: &Path) -> Option<String> {
    let (exif, offset) = exif_from_file(path);
    let sidecar = sidecar_beside(path);
    resolve_capture(exif.as_deref(), offset.as_deref(), sidecar.as_deref())
        .get("resolved")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Full capture time kept by the library catalog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CaptureStamp {
    /// `YYYY-MM-DD`, or empty when no capture day is known.
    pub day: String,
    /// Full capture time, with its UTC offset when the source recorded one.
    /// `None` when only a day is known, or nothing is known.
    pub captured: Option<String>,
}

/// Capture day and full capture time for one photo.
///
/// The time comes from the resolved EXIF or sidecar value, the same value
/// `capture_day` shortens to a day. When neither gives a time, a file name
/// that starts with `YYYY-MM-DD-HH-MM-SS` supplies it. A conflict between
/// EXIF and the sidecar keeps the day empty, as `capture_day` does, and
/// records no time. File mtime is not read.
pub(crate) fn capture_stamp(path: &Path) -> CaptureStamp {
    let video = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "mov" | "mp4" | "m4v"));
    let (exif, offset) = if video {
        (None, None)
    } else {
        exif_from_file(path)
    };
    let sidecar = sidecar_beside(path);
    let value = resolve_capture(exif.as_deref(), offset.as_deref(), sidecar.as_deref());
    if value.get("conflict").and_then(Value::as_bool) == Some(true) {
        return CaptureStamp::default();
    }
    if let Some(resolved) = value.get("resolved").and_then(Value::as_str) {
        if let Some(day) = day_prefix(resolved) {
            let captured = if has_clock(resolved) {
                Some(catalog_time(
                    resolved,
                    value.get("from").and_then(Value::as_str) == Some("exif"),
                ))
            } else {
                None
            };
            return CaptureStamp { day, captured };
        }
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if let Some(captured) = filename_stamp(name) {
        let day = captured.get(..10).unwrap_or("").to_string();
        return CaptureStamp {
            day,
            captured: Some(captured),
        };
    }
    CaptureStamp::default()
}

/// Catalog spelling of a capture time. An EXIF camera clock keeps an explicit
/// offset, including +00:00. A time without an offset remains floating.
pub(crate) fn catalog_time(text: &str, exif: bool) -> String {
    if exif {
        for suffix in ["Z", "-00:00"] {
            if let Some(clock) = text.strip_suffix(suffix) {
                if clock.len() >= 19 {
                    return format!("{clock}+00:00");
                }
            }
        }
    }
    text.to_string()
}

fn day_prefix(text: &str) -> Option<String> {
    let day = text.get(..10)?;
    let bytes = day.as_bytes();
    if bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        Some(day.to_string())
    } else {
        None
    }
}

fn has_clock(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 19
        && (bytes[10] == b'T' || bytes[10] == b' ')
        && bytes[13] == b':'
        && bytes[16] == b':'
        && [11, 12, 14, 15, 17, 18]
            .iter()
            .all(|&i| bytes[i].is_ascii_digit())
}

/// `2027-01-01-09-34-51-IMG_8650.JPG` gives `2027-01-01T09:34:51`.
fn filename_stamp(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let stamp = &bytes[..19];
    for i in [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18] {
        if !stamp[i].is_ascii_digit() {
            return None;
        }
    }
    if !(stamp[4] == b'-'
        && stamp[7] == b'-'
        && stamp[10] == b'-'
        && stamp[13] == b'-'
        && stamp[16] == b'-')
    {
        return None;
    }
    if bytes.len() > 19 && !matches!(bytes[19], b'-' | b'_' | b' ' | b'.') {
        return None;
    }
    let num = |a: usize| (stamp[a] - b'0') as u32 * 10 + (stamp[a + 1] - b'0') as u32;
    let (month, day, hour, minute, second) = (num(5), num(8), num(11), num(14), num(17));
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let text = std::str::from_utf8(stamp).ok()?;
    Some(format!(
        "{}T{}:{}:{}",
        &text[..10],
        &text[11..13],
        &text[14..16],
        &text[17..19]
    ))
}

/// Calendar day of the resolved capture time, `YYYY-MM-DD`.
///
/// A conflict or a missing capture time returns nothing. File mtime is not read.
pub(crate) fn capture_day(path: &Path) -> Option<String> {
    // A movie is not read into memory for a capture day. The sidecar beside
    // it still is. Still pictures keep the EXIF read.
    let video = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "mov" | "mp4" | "m4v"));
    let (exif, offset) = if video {
        (None, None)
    } else {
        exif_from_file(path)
    };
    let sidecar = sidecar_beside(path);
    let value = resolve_capture(exif.as_deref(), offset.as_deref(), sidecar.as_deref());
    if value.get("conflict").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let resolved = value.get("resolved").and_then(Value::as_str)?;
    let day = resolved.get(..10)?;
    let bytes = day.as_bytes();
    if bytes.len() == 10 && bytes[4] == b'-' && bytes[7] == b'-' {
        Some(day.to_string())
    } else {
        None
    }
}

fn sidecar_beside(path: &Path) -> Option<String> {
    for suffix in [".albumen.json", ".supplemental-metadata.json", ".json"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        let file = PathBuf::from(&name);
        let Ok(bytes) = fs::read(&file) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if let Some(text) = value
            .get("photoTakenTimeUtc")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            return Some(text.to_string());
        }
        if let Some(taken) = value
            .pointer("/photoTakenTime/timestamp")
            .and_then(Value::as_str)
        {
            if let Ok(secs) = taken.parse::<i64>() {
                return Some(utc_from_secs(secs));
            }
        }
    }
    None
}

/// GPS from EXIF, then from a sidecar. `(0, 0)` is not a location.
pub(crate) fn gps_fix(path: &Path) -> Option<(f64, f64, &'static str)> {
    if let Some(point) = exif_gps(path) {
        if usable_point(point) {
            return Some((point.0, point.1, "exif"));
        }
    }
    sidecar_gps(path)
        .filter(|point| usable_point(*point))
        .map(|point| (point.0, point.1, "sidecar"))
}

fn usable_point((latitude, longitude): (f64, f64)) -> bool {
    latitude.is_finite()
        && longitude.is_finite()
        && (-90.0..=90.0).contains(&latitude)
        && (-180.0..=180.0).contains(&longitude)
        && !(latitude == 0.0 && longitude == 0.0)
}

fn exif_gps(path: &Path) -> Option<(f64, f64)> {
    let bytes = fs::read(path).ok()?;
    let tiff = jpeg_exif(&bytes)?;
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if read_u16(tiff, 2, little)? != 42 {
        return None;
    }
    let ifd = read_u32(tiff, 4, little)? as usize;
    let gps = ifd_pointer(tiff, ifd, little, 0x8825)?;
    let count = read_u16(tiff, gps, little)? as usize;
    let mut latitude = None;
    let mut latitude_ref = None;
    let mut longitude = None;
    let mut longitude_ref = None;
    for index in 0..count {
        let entry = gps + 2 + index * 12;
        let tag = read_u16(tiff, entry, little)?;
        let kind = read_u16(tiff, entry + 2, little)?;
        let count = read_u32(tiff, entry + 4, little)? as usize;
        let value_field = entry + 8;
        match (tag, kind) {
            (1, 2) => latitude_ref = read_ascii(tiff, value_field, count, little),
            (3, 2) => longitude_ref = read_ascii(tiff, value_field, count, little),
            (2, 5) => latitude = read_dms(tiff, value_field, count, little),
            (4, 5) => longitude = read_dms(tiff, value_field, count, little),
            _ => {}
        }
    }
    let mut latitude = latitude?;
    let mut longitude = longitude?;
    if latitude_ref
        .as_deref()
        .is_some_and(|text| text.starts_with('S'))
    {
        latitude = -latitude.abs();
    }
    if longitude_ref
        .as_deref()
        .is_some_and(|text| text.starts_with('W'))
    {
        longitude = -longitude.abs();
    }
    Some((latitude, longitude))
}

fn ifd_pointer(tiff: &[u8], ifd: usize, little: bool, tag: u16) -> Option<usize> {
    let count = read_u16(tiff, ifd, little)? as usize;
    for index in 0..count {
        let entry = ifd + 2 + index * 12;
        if read_u16(tiff, entry, little)? == tag {
            return Some(read_u32(tiff, entry + 8, little)? as usize);
        }
    }
    None
}

fn read_dms(tiff: &[u8], value_field: usize, count: usize, little: bool) -> Option<f64> {
    if count < 3 {
        return None;
    }
    let offset = read_u32(tiff, value_field, little)? as usize;
    let mut parts = [0.0; 3];
    for (index, part) in parts.iter_mut().enumerate() {
        let at = offset + index * 8;
        let numerator = read_u32(tiff, at, little)? as f64;
        let denominator = read_u32(tiff, at + 4, little)? as f64;
        if denominator == 0.0 {
            return None;
        }
        *part = numerator / denominator;
    }
    Some(parts[0] + parts[1] / 60.0 + parts[2] / 3600.0)
}

fn sidecar_gps(path: &Path) -> Option<(f64, f64)> {
    for suffix in [".albumen.json", ".supplemental-metadata.json", ".json"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        let Ok(bytes) = fs::read(PathBuf::from(name)) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if let Some(point) = pair_from(&value, "latitude", "longitude") {
            return Some(point);
        }
        if let Some(geo) = value.get("geoData") {
            if let Some(point) = pair_from(geo, "latitude", "longitude") {
                return Some(point);
            }
        }
    }
    None
}

fn pair_from(value: &Value, lat_key: &str, lon_key: &str) -> Option<(f64, f64)> {
    Some((
        value.get(lat_key).and_then(Value::as_f64)?,
        value.get(lon_key).and_then(Value::as_f64)?,
    ))
}

fn exif_from_file(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(bytes) = fs::read(path) else {
        return (None, None);
    };
    let Some(tiff) = jpeg_exif(&bytes) else {
        return (None, None);
    };
    tiff_datetime(tiff).unwrap_or((None, None))
}

fn jpeg_exif(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2;
    while index + 4 < bytes.len() {
        if bytes[index] != 0xFF {
            return None;
        }
        while index < bytes.len() && bytes[index] == 0xFF {
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        let marker = bytes[index];
        index += 1;
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        if index + 2 > bytes.len() {
            return None;
        }
        let len = u16::from_be_bytes([bytes[index], bytes[index + 1]]) as usize;
        if len < 2 || index + len > bytes.len() {
            return None;
        }
        let payload = &bytes[index + 2..index + len];
        if marker == 0xE1 && payload.starts_with(b"Exif\0\0") {
            return Some(&payload[6..]);
        }
        index += len;
    }
    None
}

fn tiff_datetime(tiff: &[u8]) -> Option<(Option<String>, Option<String>)> {
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if read_u16(tiff, 2, little)? != 42 {
        return None;
    }
    let ifd = read_u32(tiff, 4, little)? as usize;
    let mut datetime = None;
    let mut offset_original = None;
    let mut offset_generic = None;
    read_ifd(
        tiff,
        ifd,
        little,
        true,
        &mut datetime,
        &mut offset_original,
        &mut offset_generic,
    )?;
    let offset = offset_original.or(offset_generic);
    let datetime = datetime.and_then(|text| normalize_exif_datetime(&text));
    Some((datetime, normalize_offset(offset.as_deref())))
}

fn read_ifd(
    tiff: &[u8],
    ifd: usize,
    little: bool,
    follow_exif: bool,
    datetime: &mut Option<String>,
    offset_original: &mut Option<String>,
    offset_generic: &mut Option<String>,
) -> Option<()> {
    let count = read_u16(tiff, ifd, little)? as usize;
    let mut exif_ptr = None;
    for entry_index in 0..count {
        let entry = ifd + 2 + entry_index * 12;
        let tag = read_u16(tiff, entry, little)?;
        let kind = read_u16(tiff, entry + 2, little)?;
        let count = read_u32(tiff, entry + 4, little)? as usize;
        let value_field = entry + 8;
        if tag == 0x8769 && follow_exif {
            exif_ptr = Some(read_u32(tiff, value_field, little)? as usize);
        }
        if kind == 2 {
            let text = read_ascii(tiff, value_field, count, little);
            match tag {
                0x9003 => datetime.clone_from(&text),
                0x9011 => offset_original.clone_from(&text),
                0x9010 => offset_generic.clone_from(&text),
                _ => {}
            }
        }
    }
    if let Some(ptr) = exif_ptr {
        read_ifd(
            tiff,
            ptr,
            little,
            false,
            datetime,
            offset_original,
            offset_generic,
        )?;
    }
    Some(())
}

fn read_ascii(tiff: &[u8], value_field: usize, count: usize, little: bool) -> Option<String> {
    if count == 0 {
        return None;
    }
    let bytes = if count <= 4 {
        tiff.get(value_field..value_field + count)?
    } else {
        let offset = read_u32(tiff, value_field, little)? as usize;
        tiff.get(offset..offset.checked_add(count)?)?
    };
    let text = std::str::from_utf8(bytes)
        .ok()?
        .trim_end_matches('\0')
        .trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

fn normalize_exif_datetime(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let text = &text[..19];
    let bytes = text.as_bytes();
    let digits =
        |range: std::ops::Range<usize>| bytes[range].iter().all(|byte| byte.is_ascii_digit());
    if !(digits(0..4)
        && bytes[4] == b':'
        && digits(5..7)
        && bytes[7] == b':'
        && digits(8..10)
        && bytes[10] == b' '
        && digits(11..13)
        && bytes[13] == b':'
        && digits(14..16)
        && bytes[16] == b':'
        && digits(17..19))
    {
        return None;
    }
    Some(format!(
        "{}-{}-{}T{}",
        &text[0..4],
        &text[5..7],
        &text[8..10],
        &text[11..19]
    ))
}

fn normalize_offset(text: Option<&str>) -> Option<String> {
    let text = text?.trim();
    if text == "Z" || text == "+00:00" || text == "-00:00" {
        return Some("Z".to_string());
    }
    let bytes = text.as_bytes();
    let ok = (bytes.len() == 6 || bytes.len() == 9)
        && (bytes[0] == b'+' || bytes[0] == b'-')
        && bytes[1..3].iter().all(|byte| byte.is_ascii_digit())
        && bytes[3] == b':'
        && bytes[4..6].iter().all(|byte| byte.is_ascii_digit())
        && (bytes.len() == 6
            || (bytes[6] == b':' && bytes[7..9].iter().all(|byte| byte.is_ascii_digit())));
    if ok {
        Some(text.to_string())
    } else {
        None
    }
}

fn instant_of_civil(civil: &str, offset: Option<&str>) -> Option<i64> {
    let civil = civil.get(..19)?;
    let utc = unix_from_civil(civil)?;
    match offset {
        Some(offset) => Some(utc - offset_seconds(offset)?),
        None => Some(utc),
    }
}

fn read_u16(bytes: &[u8], offset: usize, little: bool) -> Option<u16> {
    let chunk = bytes.get(offset..offset + 2)?;
    Some(if little {
        u16::from_le_bytes([chunk[0], chunk[1]])
    } else {
        u16::from_be_bytes([chunk[0], chunk[1]])
    })
}

fn read_u32(bytes: &[u8], offset: usize, little: bool) -> Option<u32> {
    let chunk = bytes.get(offset..offset + 4)?;
    Some(if little {
        u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
    } else {
        u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
    })
}

fn instant_of_utc(text: &str) -> Option<i64> {
    let civil = text.strip_suffix('Z')?.get(..19)?;
    unix_from_civil(civil)
}

fn offset_seconds(offset: &str) -> Option<i64> {
    if offset == "Z" {
        return Some(0);
    }
    let sign: i64 = if offset.starts_with('+') {
        1
    } else if offset.starts_with('-') {
        -1
    } else {
        return None;
    };
    let hours: i64 = offset.get(1..3)?.parse().ok()?;
    let mins: i64 = offset.get(4..6)?.parse().ok()?;
    let secs: i64 = if offset.len() > 6 {
        offset.get(7..9)?.parse().ok()?
    } else {
        0
    };
    Some(sign * (hours * 3600 + mins * 60 + secs))
}

fn unix_from_civil(civil: &str) -> Option<i64> {
    let year: i32 = civil.get(0..4)?.parse().ok()?;
    let month: u32 = civil.get(5..7)?.parse().ok()?;
    let day: u32 = civil.get(8..10)?.parse().ok()?;
    let hour: u32 = civil.get(11..13)?.parse().ok()?;
    let minute: u32 = civil.get(14..16)?.parse().ok()?;
    let second: u32 = civil.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let year64 = year as i64;
    let y = if month <= 2 { year64 - 1 } else { year64 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy as u64;
    let days = era * 146_097 + doe as i64 - 719_468;
    Some(days * 86_400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64)
}

fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    utc_from_secs(secs)
}

fn utc_from_secs(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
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

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_uses_exif_then_sidecar_and_flags_a_wide_gap() {
        let exif = "2018-05-06T07:08:09";
        let sidecar = "2020-09-13T12:26:40Z";
        let conflict = resolve_capture(Some(exif), None, Some(sidecar));
        assert_eq!(conflict["from"], "conflict");
        assert_eq!(conflict["conflict"], true);
        assert!(conflict["resolved"].is_null());
        assert_eq!(conflict["exif"], exif);
        assert_eq!(conflict["sidecar"], sidecar);
        assert!(conflict.get("mtime").is_none());
        assert_eq!(conflict["threshold_seconds"], CAPTURE_CONFLICT_SECS);

        let only_exif = resolve_capture(Some(exif), Some("+02:00"), None);
        assert_eq!(only_exif["from"], "exif");
        assert_eq!(only_exif["conflict"], false);
        assert_eq!(only_exif["resolved"], "2018-05-06T07:08:09+02:00");

        let only_sidecar = resolve_capture(None, None, Some(sidecar));
        assert_eq!(only_sidecar["from"], "sidecar");
        assert_eq!(only_sidecar["resolved"], sidecar);

        let close = "2018-05-06T07:10:09Z";
        let agreed = resolve_capture(Some(exif), Some("Z"), Some(close));
        assert_eq!(agreed["from"], "exif");
        assert_eq!(agreed["conflict"], false);
        assert_eq!(agreed["resolved"], "2018-05-06T07:08:09Z");
        assert_eq!(agreed["sidecar"], close);

        let apart = "2018-05-06T07:10:10Z";
        let flagged = resolve_capture(Some(exif), Some("Z"), Some(apart));
        assert_eq!(flagged["from"], "conflict");
        assert!(flagged["resolved"].is_null());
        assert_eq!(flagged["exif"], exif);
        assert_eq!(flagged["sidecar"], apart);

        let none = resolve_capture(None, None, None);
        assert_eq!(none["from"], "none");
        assert!(none["resolved"].is_null());
        assert_eq!(none["conflict"], false);

        assert_eq!(
            unix_from_civil("2020-09-13T12:26:40").unwrap(),
            1_600_000_000
        );
    }

    #[test]
    fn reads_datetime_original_from_a_minimal_jpeg() {
        let exif = "2018:05:06 07:08:09";
        let jpeg = minimal_exif_jpeg(exif);
        let tiff = jpeg_exif(&jpeg).expect("app1");
        let (datetime, offset) = tiff_datetime(tiff).expect("tiff");
        assert_eq!(datetime.as_deref(), Some("2018-05-06T07:08:09"));
        assert!(offset.is_none());
    }

    fn minimal_exif_jpeg(datetime: &str) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(b"II");
        payload.extend_from_slice(&42u16.to_le_bytes());
        payload.extend_from_slice(&8u32.to_le_bytes());
        payload.extend_from_slice(&1u16.to_le_bytes());
        payload.extend_from_slice(&0x8769u16.to_le_bytes());
        payload.extend_from_slice(&4u16.to_le_bytes());
        payload.extend_from_slice(&1u32.to_le_bytes());
        let exif_ifd = 8u32 + 2 + 12 + 4;
        payload.extend_from_slice(&exif_ifd.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&1u16.to_le_bytes());
        payload.extend_from_slice(&0x9003u16.to_le_bytes());
        payload.extend_from_slice(&2u16.to_le_bytes());
        payload.extend_from_slice(&20u32.to_le_bytes());
        let value_off = exif_ifd + 2 + 12 + 4;
        payload.extend_from_slice(&value_off.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(datetime.as_bytes());
        payload.push(0);
        let mut app = Vec::new();
        app.extend_from_slice(b"Exif\0\0");
        app.extend_from_slice(&payload);
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpeg.extend_from_slice(&((app.len() + 2) as u16).to_be_bytes());
        jpeg.extend_from_slice(&app);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        jpeg
    }

    #[test]
    fn capture_stamp_keeps_the_full_time_from_exif_sidecar_and_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain.jpg");
        fs::write(&plain, minimal_exif_jpeg("2018:05:06 07:08:09")).unwrap();
        let stamp = capture_stamp(&plain);
        assert_eq!(stamp.day, "2018-05-06");
        assert_eq!(stamp.captured.as_deref(), Some("2018-05-06T07:08:09"));

        let sidecar_photo = dir.path().join("taken.jpg");
        fs::write(&sidecar_photo, b"no exif").unwrap();
        fs::write(
            dir.path().join("taken.jpg.supplemental-metadata.json"),
            br#"{"photoTakenTime":{"timestamp":"1600000000"}}"#,
        )
        .unwrap();
        let stamp = capture_stamp(&sidecar_photo);
        assert_eq!(stamp.captured.as_deref(), Some("2020-09-13T12:26:40Z"));
        assert_eq!(stamp.day, "2020-09-13");

        let named = dir.path().join("2027-01-01-09-34-51-IMG_8650.JPG");
        fs::write(&named, b"no exif").unwrap();
        let stamp = capture_stamp(&named);
        assert_eq!(stamp.captured.as_deref(), Some("2027-01-01T09:34:51"));
        assert_eq!(stamp.day, "2027-01-01");

        let unknown = dir.path().join("IMG_0002.jpg");
        fs::write(&unknown, b"no exif").unwrap();
        let stamp = capture_stamp(&unknown);
        assert_eq!(stamp, CaptureStamp::default());

        assert_eq!(
            filename_stamp("2027-01-01-09-34-51.jpg").as_deref(),
            Some("2027-01-01T09:34:51")
        );
        assert!(filename_stamp("IMG_2027-01-01-09-34-51.jpg").is_none());
        assert!(filename_stamp("2027-01-01-29-34-51-x.jpg").is_none());
    }
}
