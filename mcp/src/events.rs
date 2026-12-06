// SPDX-License-Identifier: Apache-2.0

//! Events are capture days until someone reorders, merges, or splits them.
//!
//! The grouping lives in the data folder. Source files stay where they are.
//! Merge keeps the earlier groups as parts, so a split on that boundary
//! restores them.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use albumen_ingest::{dest, sha256_hex, SourceRoot};
use serde_json::{json, Value};

use crate::import;

const EVENTS: &str = "events.json";

#[derive(Clone)]
struct Part {
    name: String,
    members: Vec<String>,
}

#[derive(Clone)]
struct Event {
    id: String,
    name: String,
    members: Vec<String>,
    parts: Vec<Part>,
}

struct Book {
    saved: bool,
    next: u64,
    events: Vec<Event>,
}

struct Photo {
    sha: String,
    relative: String,
    day: Option<String>,
}

/// Page of events. Writes nothing.
pub fn list(process_library: &Path, arguments: &Value) -> Result<Value, String> {
    let (cursor, limit) = page_args(arguments)?;
    let photos = scan(process_library)?;
    let book = effective(process_library, &photos)?;
    Ok(page(
        &book,
        &photos,
        cursor.as_deref(),
        limit,
        false,
        false,
        "read",
    ))
}

pub fn order(
    process_library: &Path,
    arguments: &Value,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let map = object(arguments, &["ids"])?;
    let ids = string_list(map, "ids")?;
    let photos = scan(process_library)?;
    let mut book = effective(process_library, &photos)?;
    let mut index = HashMap::new();
    for (place, event) in book.events.iter().enumerate() {
        index.insert(event.id.clone(), place);
    }
    if ids.len() != book.events.len()
        || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
    {
        return Err("event_order needs each event id once".to_string());
    }
    let mut next = Vec::with_capacity(ids.len());
    for id in &ids {
        let Some(place) = index.get(id) else {
            return Err(format!("unknown event {id}"));
        };
        next.push(book.events[*place].clone());
    }
    book.events = next;
    book.saved = true;
    finish(process_library, &photos, &book, apply, gate)
}

pub fn merge(
    process_library: &Path,
    arguments: &Value,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let map = object(arguments, &["ids", "name"])?;
    let ids = string_list(map, "ids")?;
    let name = required_name(map)?;
    if ids.len() < 2 || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len() {
        return Err("event_merge needs two or more distinct events".to_string());
    }
    let photos = scan(process_library)?;
    let mut book = effective(process_library, &photos)?;
    let mut chosen = Vec::new();
    for id in &ids {
        let Some(event) = book.events.iter().find(|event| event.id == *id) else {
            return Err(format!("unknown event {id}"));
        };
        chosen.push(event.clone());
    }
    let first = book
        .events
        .iter()
        .position(|event| event.id == ids[0])
        .ok_or_else(|| format!("unknown event {}", ids[0]))?;
    let mut members = Vec::new();
    let mut parts = Vec::new();
    for event in &chosen {
        members.extend(event.members.iter().cloned());
        parts.extend(event.parts.iter().cloned());
    }
    let id = format!("merged-{}", book.next);
    book.next += 1;
    let merged = Event {
        id,
        name,
        members,
        parts,
    };
    book.events
        .retain(|event| !ids.iter().any(|id| id == &event.id));
    let insert_at = first.min(book.events.len());
    book.events.insert(insert_at, merged);
    book.saved = true;
    finish(process_library, &photos, &book, apply, gate)
}

pub fn split(
    process_library: &Path,
    arguments: &Value,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let map = object(arguments, &["id", "sha256s", "name"])?;
    let id = required_text(map, "id")?;
    let sha256s = string_list(map, "sha256s")?;
    let name = required_name(map)?;
    if sha256s.is_empty() {
        return Err("event_split needs one or more hashes".to_string());
    }
    let photos = scan(process_library)?;
    let mut book = effective(process_library, &photos)?;
    let place = book
        .events
        .iter()
        .position(|event| event.id == id)
        .ok_or_else(|| format!("unknown event {id}"))?;
    let event = book.events[place].clone();
    if sha256s.len() >= event.members.len()
        || sha256s
            .iter()
            .any(|sha| !event.members.iter().any(|member| member == sha))
        || sha256s
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            != sha256s.len()
    {
        return Err("event_split needs a real subset of that event".to_string());
    }
    let moving: std::collections::HashSet<&str> = sha256s.iter().map(String::as_str).collect();
    let stay: Vec<String> = event
        .members
        .iter()
        .filter(|member| !moving.contains(member.as_str()))
        .cloned()
        .collect();
    let (stay_parts, move_parts) = divide_parts(&event.parts, &moving);
    let stay_name = if stay_parts.len() == 1 {
        stay_parts[0].name.clone()
    } else {
        event.name
    };
    let move_name = name;
    let new_id = format!("split-{}", book.next);
    book.next += 1;
    book.events[place] = Event {
        id: event.id,
        name: stay_name,
        members: stay,
        parts: stay_parts,
    };
    book.events.insert(
        place + 1,
        Event {
            id: new_id,
            name: move_name,
            members: sha256s,
            parts: move_parts,
        },
    );
    book.saved = true;
    finish(process_library, &photos, &book, apply, gate)
}

/// Event id for a hash already grouped, or the capture day of `path`.
pub(crate) fn id_for(process_library: &Path, sha: &str, path: Option<&Path>) -> Option<String> {
    if let Some(book) = load_saved(process_library) {
        if let Some(event) = book
            .events
            .iter()
            .find(|event| event.members.iter().any(|member| member == sha))
        {
            return Some(event.id.clone());
        }
    }
    let path = path?;
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(
        extension.as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "tif" | "tiff"
    ) {
        return None;
    }
    Some(match import::capture_day(path) {
        Some(day) => format!("day:{day}"),
        None => "undated".to_string(),
    })
}

fn divide_parts(
    parts: &[Part],
    moving: &std::collections::HashSet<&str>,
) -> (Vec<Part>, Vec<Part>) {
    let mut stay = Vec::new();
    let mut leave = Vec::new();
    for part in parts {
        let go: Vec<String> = part
            .members
            .iter()
            .filter(|member| moving.contains(member.as_str()))
            .cloned()
            .collect();
        let keep: Vec<String> = part
            .members
            .iter()
            .filter(|member| !moving.contains(member.as_str()))
            .cloned()
            .collect();
        if !keep.is_empty() {
            stay.push(Part {
                name: part.name.clone(),
                members: keep,
            });
        }
        if !go.is_empty() {
            leave.push(Part {
                name: part.name.clone(),
                members: go,
            });
        }
    }
    (stay, leave)
}

fn finish(
    process_library: &Path,
    photos: &[Photo],
    book: &Book,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    if apply {
        write_book(process_library, book)?;
    }
    Ok(page(book, photos, None, usize::MAX, !apply, apply, gate))
}

fn page(
    book: &Book,
    photos: &[Photo],
    cursor: Option<&str>,
    limit: usize,
    dry_run: bool,
    applied: bool,
    gate: &str,
) -> Value {
    let paths = path_map(photos);
    let days = day_map(photos);
    let start = match cursor {
        Some(cursor) => book
            .events
            .iter()
            .position(|event| event.id == cursor)
            .map(|index| index + 1)
            .unwrap_or(0),
        None => 0,
    };
    let slice: Vec<&Event> = book.events.iter().skip(start).take(limit).collect();
    let next = if start + slice.len() < book.events.len() {
        slice.last().map(|event| event.id.clone())
    } else {
        None
    };
    let events: Vec<Value> = slice
        .iter()
        .enumerate()
        .map(|(offset, event)| event_value(event, start + offset, &paths, &days))
        .collect();
    let mut value = json!({
        "events": events,
        "next_cursor": next,
    });
    if gate != "read" {
        value["dry_run"] = json!(dry_run);
        value["applied"] = json!(applied);
        value["gate"] = json!(gate);
    }
    value
}

fn event_value(
    event: &Event,
    order: usize,
    paths: &HashMap<String, String>,
    days: &HashMap<String, String>,
) -> Value {
    let member_days: Vec<&str> = event
        .members
        .iter()
        .filter_map(|sha| days.get(sha).map(String::as_str))
        .collect();
    let start = member_days.iter().min().copied();
    let end = member_days.iter().max().copied();
    let key = event
        .members
        .iter()
        .find(|sha| paths.contains_key(sha.as_str()))
        .or_else(|| event.members.first());
    let photos: Vec<Value> = event
        .members
        .iter()
        .filter_map(|sha| {
            let path = paths.get(sha)?;
            Some(json!({ "sha256": sha, "path": path }))
        })
        .collect();
    json!({
        "id": event.id,
        "name": event.name,
        "start": start,
        "end": end,
        "count": event.members.len(),
        "order": order,
        "key": key,
        "path": key.and_then(|sha| paths.get(sha)),
        "members": event.members,
        "photos": photos,
    })
}

fn effective(process_library: &Path, photos: &[Photo]) -> Result<Book, String> {
    let mut book = match load_saved(process_library) {
        Some(book) => book,
        None => derive(photos),
    };
    let mut extra: BTreeMap<String, Vec<String>> = BTreeMap::new();
    {
        let known: std::collections::HashSet<&str> = book
            .events
            .iter()
            .flat_map(|event| event.members.iter().map(String::as_str))
            .collect();
        for photo in photos {
            if known.contains(photo.sha.as_str()) {
                continue;
            }
            let key = photo.day.clone().unwrap_or_else(|| "undated".to_string());
            let members = extra.entry(key).or_default();
            if !members.iter().any(|sha| sha == &photo.sha) {
                members.push(photo.sha.clone());
            }
        }
    }
    for (day, members) in extra {
        book.events.push(derived_event(&day, members));
    }
    Ok(book)
}

fn derive(photos: &[Photo]) -> Book {
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for photo in photos {
        let key = photo.day.clone().unwrap_or_else(|| "undated".to_string());
        let members = groups.entry(key).or_default();
        if !members.iter().any(|sha| sha == &photo.sha) {
            members.push(photo.sha.clone());
        }
    }
    let mut undated = None;
    let mut events = Vec::new();
    for (day, members) in groups {
        let event = derived_event(&day, members);
        if day == "undated" {
            undated = Some(event);
        } else {
            events.push(event);
        }
    }
    if let Some(event) = undated {
        events.push(event);
    }
    Book {
        saved: false,
        next: 1,
        events,
    }
}

fn derived_event(day: &str, members: Vec<String>) -> Event {
    let (id, name) = if day == "undated" {
        ("undated".to_string(), "Undated".to_string())
    } else {
        (format!("day:{day}"), day.to_string())
    };
    Event {
        id,
        name: name.clone(),
        members: members.clone(),
        parts: vec![Part { name, members }],
    }
}

fn scan(process_library: &Path) -> Result<Vec<Photo>, String> {
    let mut photos = Vec::new();
    walk_images(process_library, process_library, &mut photos)?;
    photos.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(photos)
}

fn walk_images(root: &Path, dir: &Path, photos: &mut Vec<Photo>) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => return Err(format!("reading {}: {err}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk_images(root, &path, photos)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(
            extension.as_str(),
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "tif" | "tiff"
        ) {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| format!("path escaped the library: {}", path.display()))?;
        let relative = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if relative
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(format!("refusing library path {relative}"));
        }
        let sha = sha256_hex(&path).map_err(|err| err.to_string())?;
        let day = import::capture_day(&path);
        if let Some(photo) = photos.iter_mut().find(|photo| photo.sha == sha) {
            if photo.day.is_none() {
                photo.day = day;
            }
            continue;
        }
        photos.push(Photo { sha, relative, day });
    }
    Ok(())
}

fn path_map(photos: &[Photo]) -> HashMap<String, String> {
    let mut paths = HashMap::new();
    for photo in photos {
        paths
            .entry(photo.sha.clone())
            .or_insert_with(|| photo.relative.clone());
    }
    paths
}

fn day_map(photos: &[Photo]) -> HashMap<String, String> {
    let mut days = HashMap::new();
    for photo in photos {
        if let Some(day) = &photo.day {
            days.entry(photo.sha.clone()).or_insert_with(|| day.clone());
        }
    }
    days
}

fn events_file(process_library: &Path) -> Result<PathBuf, String> {
    let folder = import::data_folder(process_library)?;
    let source = SourceRoot::open(process_library).map_err(|err| err.to_string())?;
    source
        .refuse_inside(&folder)
        .map_err(|err| err.to_string())?;
    Ok(folder.join(EVENTS))
}

fn load_saved(process_library: &Path) -> Option<Book> {
    let file = events_file(process_library).ok()?;
    if !file.is_file() {
        return None;
    }
    let text = fs::read_to_string(file).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let next = value.get("next").and_then(Value::as_u64).unwrap_or(1);
    let mut events = Vec::new();
    for item in value.get("events").and_then(Value::as_array)? {
        events.push(event_from(item)?);
    }
    Some(Book {
        saved: true,
        next,
        events,
    })
}

fn event_from(value: &Value) -> Option<Event> {
    let id = value.get("id").and_then(Value::as_str)?.to_string();
    let name = value.get("name").and_then(Value::as_str)?.to_string();
    let members: Vec<String> = value
        .get("members")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|item| item.as_str().map(str::to_string))
        .collect();
    let parts = value
        .get("parts")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| {
                    Some(Part {
                        name: part.get("name").and_then(Value::as_str)?.to_string(),
                        members: part
                            .get("members")
                            .and_then(Value::as_array)?
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_string))
                            .collect(),
                    })
                })
                .collect()
        })
        .unwrap_or_else(|| {
            vec![Part {
                name: name.clone(),
                members: members.clone(),
            }]
        });
    Some(Event {
        id,
        name,
        members,
        parts,
    })
}

fn write_book(process_library: &Path, book: &Book) -> Result<(), String> {
    let file = events_file(process_library)?;
    let events: Vec<Value> = book.events.iter().map(stored_event).collect();
    let doc = json!({
        "version": 1,
        "next": book.next,
        "events": events,
    });
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let partial = file.with_extension(format!(
        "json.partial-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    {
        let mut output = dest::create_file(&partial).map_err(|err| err.to_string())?;
        output.write_all(&bytes).map_err(|err| err.to_string())?;
        output.sync_all().map_err(|err| err.to_string())?;
    }
    dest::rename(&partial, &file).map_err(|err| err.to_string())?;
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            dest::sync_dir(parent).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

fn stored_event(event: &Event) -> Value {
    json!({
        "id": event.id,
        "name": event.name,
        "members": event.members,
        "parts": event.parts.iter().map(|part| json!({
            "name": part.name,
            "members": part.members,
        })).collect::<Vec<_>>(),
    })
}

fn object<'a>(
    arguments: &'a Value,
    allowed: &[&str],
) -> Result<&'a serde_json::Map<String, Value>, String> {
    let map = arguments
        .as_object()
        .ok_or_else(|| "arguments must be an object".to_string())?;
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown event field {key}"));
        }
    }
    Ok(map)
}

fn page_args(arguments: &Value) -> Result<(Option<String>, usize), String> {
    let map = object(arguments, &["cursor", "limit"])?;
    let cursor = match map.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => {
            return Err("cursor must not be empty".to_string())
        }
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err("cursor must be a string".to_string()),
    };
    let limit = match map.get("limit") {
        None | Some(Value::Null) => 100,
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or_else(|| "limit must be a non-negative integer".to_string())?
            as usize,
        Some(_) => return Err("limit must be a non-negative integer".to_string()),
    };
    Ok((cursor, limit))
}

fn string_list(map: &serde_json::Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    let items = map
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{key} must be an array of strings"))?;
    let mut out = Vec::new();
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(format!("{key} must be an array of strings"));
        };
        if text.is_empty() {
            return Err(format!("{key} must not contain an empty string"));
        }
        out.push(text.to_string());
    }
    Ok(out)
}

fn required_text(map: &serde_json::Map<String, Value>, key: &str) -> Result<String, String> {
    match map.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.clone()),
        Some(Value::String(_)) => Err(format!("{key} must not be empty")),
        _ => Err(format!("{key} must be a string")),
    }
}

fn required_name(map: &serde_json::Map<String, Value>) -> Result<String, String> {
    let name = required_text(map, "name")?;
    if name.chars().any(|ch| ch.is_control()) {
        return Err("name must not contain control characters".to_string());
    }
    Ok(name)
}
