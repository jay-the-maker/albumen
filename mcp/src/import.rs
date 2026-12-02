// SPDX-License-Identifier: Apache-2.0

//! Read-only import of four source kinds, with one provenance row per copy.
//!
//! Copies go through `copy_verify`. A SHA-256 already stored is one item and
//! another provenance row. Sources are only read.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_ingest::{copy_verify_file, dest, sha256_hex, SourceRoot};
use serde_json::{json, Value};
use zip::ZipArchive;

use crate::paths;

const PROVENANCE: &str = "provenance.jsonl";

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
    let members = match kind {
        Kind::SharedZip => zip_members(from, album, &scratch)?,
        Kind::Folder | Kind::SyncedFolder | Kind::AccountExport => walk_members(from, album)?,
    };
    let provenance_path = data_dir.join(PROVENANCE);
    let mut known = load_hashes(&provenance_path)?;
    let imported_at = utc_now();
    let mut items = Vec::new();
    let mut next_id = next_id(&provenance_path)?;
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
        if apply && status != "copy" {
            let row = json!({
                "id": next_id.to_string(),
                "sha256": hash,
                "kind": kind.as_str(),
                "album": member.album,
                "contributor": contributor,
                "original_path": member.original_path,
                "stored_path": stored_path,
                "imported_at": imported_at,
            });
            next_id += 1;
            dest::append_line(&provenance_path, &row.to_string()).map_err(|err| err.to_string())?;
        }
        items.push(json!({
            "sha256": hash,
            "original_path": member.original_path,
            "album": member.album,
            "stored_path": stored_path,
            "status": status,
        }));
    }
    let mut sidecars = Vec::new();
    if kind == Kind::AccountExport && apply {
        sidecars = write_capture_sidecars(from, &dest, &items)?;
    }
    cleanup_scratch(&members, &scratch);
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
        let Some(sidecar) = capture_sidecar(&value, partner) else {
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

fn capture_sidecar(value: &Value, partner: &str) -> Option<Vec<u8>> {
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
    let _ = fs::remove_dir(scratch);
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

fn load_hashes(path: &Path) -> Result<HashMap<String, String>, String> {
    let mut known = HashMap::new();
    if !path.exists() {
        return Ok(known);
    }
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line).map_err(|err| err.to_string())?;
        if let (Some(hash), Some(stored)) = (
            value.get("sha256").and_then(Value::as_str),
            value.get("stored_path").and_then(Value::as_str),
        ) {
            known.insert(hash.to_string(), stored.to_string());
        }
    }
    Ok(known)
}

fn next_id(path: &Path) -> Result<u64, String> {
    if !path.exists() {
        return Ok(1);
    }
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    let mut max = 0u64;
    for line in text.lines() {
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            if let Some(id) = value.get("id").and_then(Value::as_str) {
                max = max.max(id.parse().unwrap_or(0));
            }
        }
    }
    Ok(max + 1)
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
