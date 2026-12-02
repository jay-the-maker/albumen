// SPDX-License-Identifier: Apache-2.0

//! Ratings, flags, and favorites in the data folder, keyed by SHA-256.
//!
//! The photo and its sidecars are only read. A note follows every copy of
//! the same bytes. `note_set` writes nothing until `apply` is set.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use albumen_ingest::{dest, sha256_hex, SourceRoot};
use serde_json::{json, Map, Value};

use crate::import;

const NOTES: &str = "notes.json";

#[derive(Clone, Copy)]
pub enum RatingChange {
    Keep,
    Clear,
    Set(u8),
}

#[derive(Clone, Copy)]
pub enum FavoriteChange {
    Keep,
    Clear,
    Set(bool),
}

/// Read the note for a hash or a file path. Writes nothing.
pub fn get(process_library: &Path, arguments: &Value) -> Result<Value, String> {
    let (sha, path) = identity(arguments, &["sha256", "path"])?;
    let doc = load_notes(process_library)?;
    let note = stored_note(&doc, &sha);
    Ok(view(
        process_library,
        &sha,
        path.as_deref(),
        &note,
        false,
        false,
        "read",
    ))
}

/// Store a rating, flag, or favorite.
///
/// `apply` false returns the note that would be stored and writes nothing.
/// `gate` records whether this call is the process flag or the ratings window.
pub fn set(
    process_library: &Path,
    arguments: &Value,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let (sha, path) = identity(arguments, &["sha256", "path", "rating", "flag", "favorite"])?;
    let rating = rating_change(arguments)?;
    let flag = flag_change(arguments)?;
    let favorite = favorite_change(arguments)?;
    let file = notes_file(process_library)?;
    let mut doc = load_notes(process_library)?;
    let mut note = stored_note(&doc, &sha);
    if let Some(flag) = flag {
        note["flag"] = json!(flag);
    }
    match rating {
        RatingChange::Keep => {}
        RatingChange::Clear => note["rating"] = Value::Null,
        RatingChange::Set(value) => note["rating"] = json!(value),
    }
    match favorite {
        FavoriteChange::Keep => {}
        FavoriteChange::Clear => note["favorite"] = Value::Null,
        FavoriteChange::Set(value) => note["favorite"] = json!(value),
    }
    if note.get("flag").and_then(Value::as_str).is_none() {
        note["flag"] = json!("none");
    }
    if apply {
        let notes = doc
            .as_object_mut()
            .and_then(|map| map.get_mut("notes"))
            .and_then(Value::as_object_mut)
            .ok_or_else(|| "notes file has no notes object".to_string())?;
        notes.insert(sha.clone(), note.clone());
        write_notes(&file, &doc)?;
    }
    Ok(view(
        process_library,
        &sha,
        path.as_deref(),
        &note,
        !apply,
        apply,
        gate,
    ))
}

fn identity(arguments: &Value, allowed: &[&str]) -> Result<(String, Option<PathBuf>), String> {
    let map = arguments
        .as_object()
        .ok_or_else(|| "arguments must be an object".to_string())?;
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown note field {key}"));
        }
    }
    let sha = optional_text(map, "sha256")?;
    let path_text = optional_text(map, "path")?;
    if sha.is_none() && path_text.is_none() {
        return Err("a note needs sha256 or path".to_string());
    }
    let path = path_text.map(PathBuf::from);
    if let Some(path) = &path {
        if !path.is_file() {
            return Err(format!("path is not a file: {}", path.display()));
        }
    }
    let hashed = match &path {
        Some(path) => Some(sha256_hex(path).map_err(|err| err.to_string())?),
        None => None,
    };
    let sha = match (sha, hashed) {
        (Some(given), Some(hashed)) if given != hashed => {
            return Err("path does not match sha256".to_string());
        }
        (Some(given), _) => given,
        (None, Some(hashed)) => hashed,
        (None, None) => return Err("a note needs sha256 or path".to_string()),
    };
    Ok((sha, path))
}

fn optional_text(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Err(format!("{key} must not be empty")),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn rating_change(arguments: &Value) -> Result<RatingChange, String> {
    match arguments.get("rating") {
        None => Ok(RatingChange::Keep),
        Some(Value::Null) => Ok(RatingChange::Clear),
        Some(Value::Number(number)) => {
            let value = number
                .as_u64()
                .ok_or_else(|| "rating must be an integer from 0 to 5, or null".to_string())?;
            if value > 5 {
                return Err("rating must be an integer from 0 to 5, or null".to_string());
            }
            Ok(RatingChange::Set(value as u8))
        }
        Some(_) => Err("rating must be an integer from 0 to 5, or null".to_string()),
    }
}

fn flag_change(arguments: &Value) -> Result<Option<&'static str>, String> {
    match arguments.get("flag") {
        None => Ok(None),
        Some(Value::String(text)) => match text.as_str() {
            "none" => Ok(Some("none")),
            "pick" => Ok(Some("pick")),
            "reject" => Ok(Some("reject")),
            _ => Err("flag must be none, pick, or reject".to_string()),
        },
        Some(_) => Err("flag must be none, pick, or reject".to_string()),
    }
}

fn favorite_change(arguments: &Value) -> Result<FavoriteChange, String> {
    match arguments.get("favorite") {
        None => Ok(FavoriteChange::Keep),
        Some(Value::Null) => Ok(FavoriteChange::Clear),
        Some(Value::Bool(value)) => Ok(FavoriteChange::Set(*value)),
        Some(_) => Err("favorite must be true, false, or null".to_string()),
    }
}

fn notes_file(process_library: &Path) -> Result<PathBuf, String> {
    let folder = import::data_folder(process_library)?;
    let source = SourceRoot::open(process_library).map_err(|err| err.to_string())?;
    source
        .refuse_inside(&folder)
        .map_err(|err| err.to_string())?;
    Ok(folder.join(NOTES))
}

fn load_notes(process_library: &Path) -> Result<Value, String> {
    let file = notes_file(process_library)?;
    if !file.exists() {
        return Ok(json!({"version": 1, "notes": {}}));
    }
    let text = fs::read_to_string(&file).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("notes file version is not 1".to_string());
    }
    if value.get("notes").and_then(Value::as_object).is_none() {
        return Err("notes file has no notes object".to_string());
    }
    Ok(value)
}

fn stored_note(doc: &Value, sha: &str) -> Value {
    doc.get("notes")
        .and_then(|notes| notes.get(sha))
        .cloned()
        .unwrap_or_else(|| json!({"rating": null, "flag": "none", "favorite": null}))
}

fn view(
    process_library: &Path,
    sha: &str,
    path: Option<&Path>,
    note: &Value,
    dry_run: bool,
    applied: bool,
    gate: &str,
) -> Value {
    let mut value = json!({
        "sha256": sha,
        "path": path.map(|path| path.display().to_string()),
        "rating": note.get("rating").cloned().unwrap_or(Value::Null),
        "flag": note.get("flag").and_then(Value::as_str).unwrap_or("none"),
        "favorite": note.get("favorite").cloned().unwrap_or(Value::Null),
        "imported": path.map(imported_favorite).unwrap_or(false),
        "event_id": crate::events::id_for(process_library, sha, path),
    });
    if gate != "read" {
        value["dry_run"] = json!(dry_run);
        value["applied"] = json!(applied);
        value["gate"] = json!(gate);
    }
    value
}

fn imported_favorite(path: &Path) -> bool {
    let mut name = path.as_os_str().to_os_string();
    name.push(".albumen.json");
    let sidecar = PathBuf::from(name);
    let Ok(bytes) = fs::read(&sidecar) else {
        return false;
    };
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|value| value.get("favorite").and_then(Value::as_bool))
        == Some(true)
}

fn write_notes(path: &Path, doc: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec_pretty(doc).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let partial = path.with_extension(format!(
        "json.partial-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        file.write_all(&bytes).map_err(|err| err.to_string())?;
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
