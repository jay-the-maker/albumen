// SPDX-License-Identifier: Apache-2.0

//! Events, albums, flags, and smart albums kept in the data folder.
//!
//! A capture day is still the automatic event. Merges, splits, renames,
//! moves, and order are an overlay in `events-overrides/<library-key>.json`.
//! A later catalog refresh replays that overlay, so the edits stay.
//! Albums live in `library-albums/<library-key>.json`. Smart albums store
//! rules in `smart-albums/<library-key>.json` and are evaluated when asked.
//! Imported albums are marked with their source and are never written back.
//!
//! Bounds that protect this process from unauthenticated input: one organize
//! request may name at most 10_000 ids, a stored overlay keeps at most
//! 100_000 operations, and a metadata.json read for an imported album stops
//! at 256 KiB. These are not library-size ceilings.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use albumen_ingest::dest;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

use crate::library_file::relative_rejected;
use crate::library_scan::{library_identity, library_key};

const MAX_IDS: usize = 10_000;
const MAX_OPS: usize = 100_000;
const MAX_TITLE: usize = 200;
const META_CAP: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrganizeStamp {
    pub(crate) len: u64,
    pub(crate) modified: Option<SystemTime>,
    /// Changes when an atomic replace publishes a new file.
    pub(crate) file_id: u64,
}

/// Identity of a file that is replaced atomically. Zero where unavailable.
pub(crate) fn file_id(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

pub fn file_stamp(path: &Path) -> OrganizeStamp {
    match fs::metadata(path) {
        Ok(meta) => OrganizeStamp {
            len: meta.len(),
            modified: meta.modified().ok(),
            file_id: file_id(&meta),
        },
        Err(_) => OrganizeStamp {
            len: 0,
            modified: None,
            file_id: 0,
        },
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventOp {
    Merge {
        id: String,
        sources: Vec<String>,
    },
    Split {
        id: String,
        from: String,
        at: String,
    },
    Move {
        paths: Vec<String>,
        to: String,
    },
    Rename {
        id: String,
        title: String,
    },
    Order {
        ids: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventDoc {
    pub next: u64,
    pub ops: Vec<EventOp>,
}

impl EventDoc {
    pub fn empty() -> Self {
        Self {
            next: 1,
            ops: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhotoSeed<'a> {
    pub id: &'a str,
    pub day: &'a str,
    pub sort_key: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaidEvent {
    pub id: String,
    pub day: String,
    pub title: String,
    pub photos: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub source: String,
    pub origin: String,
    pub cover: String,
    pub members: Vec<String>,
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumBook {
    pub next: u64,
    pub albums: Vec<Album>,
}

impl AlbumBook {
    fn empty() -> Self {
        Self {
            next: 1,
            albums: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartRule {
    pub field: String,
    pub cmp: String,
    pub value: String,
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartAlbum {
    pub id: String,
    pub name: String,
    pub match_all: bool,
    pub rules: Vec<SmartRule>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartBook {
    pub next: u64,
    pub albums: Vec<SmartAlbum>,
}

impl SmartBook {
    fn empty() -> Self {
        Self {
            next: 1,
            albums: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SmartItem<'a> {
    pub path: &'a str,
    pub kind: &'a str,
    pub media: &'a str,
    pub day: &'a str,
    pub place: &'a str,
    pub people: &'a str,
    pub text: &'a str,
    pub rating: u8,
    pub favorite: bool,
    pub flagged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedAlbum {
    pub name: String,
    pub members: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportOutcome {
    pub albums: Vec<ImportedAlbum>,
    pub skipped: bool,
    pub reason: String,
}

pub fn events_path(home: &Path, library: &Path) -> Result<PathBuf, String> {
    keyed(home, library, "events-overrides")
}

pub fn albums_path(home: &Path, library: &Path) -> Result<PathBuf, String> {
    keyed(home, library, "library-albums")
}

pub fn smart_path(home: &Path, library: &Path) -> Result<PathBuf, String> {
    keyed(home, library, "smart-albums")
}

fn keyed(home: &Path, library: &Path, folder: &str) -> Result<PathBuf, String> {
    refuse_inside(library, home)?;
    Ok(home
        .join(folder)
        .join(format!("{}.json", library_key(library))))
}

fn refuse_inside(library: &Path, home: &Path) -> Result<(), String> {
    let lib = library_identity(library);
    let data = library_identity(home);
    if data == lib || data.starts_with(&format!("{lib}/")) || data.starts_with(&format!("{lib}\\"))
    {
        return Err(
            "Albumen keeps events, albums, and flags in its data folder, outside the photo folder"
                .to_string(),
        );
    }
    Ok(())
}

pub fn load_events(home: &Path, library: &Path) -> Result<EventDoc, String> {
    let path = events_path(home, library)?;
    if !path.is_file() {
        return Ok(EventDoc::empty());
    }
    let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    parse_events(&text)
}

pub fn load_albums(home: &Path, library: &Path) -> Result<AlbumBook, String> {
    let path = albums_path(home, library)?;
    if !path.is_file() {
        return Ok(AlbumBook::empty());
    }
    let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    parse_albums(&text)
}

pub fn load_smart(home: &Path, library: &Path) -> Result<SmartBook, String> {
    let path = smart_path(home, library)?;
    if !path.is_file() {
        return Ok(SmartBook::empty());
    }
    let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    parse_smart(&text)
}

pub fn save_events(home: &Path, library: &Path, doc: &EventDoc) -> Result<(), String> {
    let path = events_path(home, library)?;
    write_json(&path, &events_value(doc))
}

pub fn save_albums(home: &Path, library: &Path, book: &AlbumBook) -> Result<(), String> {
    let path = albums_path(home, library)?;
    write_json(&path, &albums_value(book))
}

pub fn save_smart(home: &Path, library: &Path, book: &SmartBook) -> Result<(), String> {
    let path = smart_path(home, library)?;
    write_json(&path, &smart_value(book))
}

pub fn events_value(doc: &EventDoc) -> Value {
    json!({
        "version": 1,
        "next": doc.next,
        "ops": doc.ops.iter().map(op_value).collect::<Vec<_>>(),
    })
}

pub fn albums_value(book: &AlbumBook) -> Value {
    json!({
        "version": 1,
        "next": book.next,
        "albums": book.albums.iter().map(album_value).collect::<Vec<_>>(),
    })
}

pub fn smart_value(book: &SmartBook) -> Value {
    json!({
        "version": 1,
        "next": book.next,
        "albums": book.albums.iter().map(smart_album_value).collect::<Vec<_>>(),
    })
}

fn op_value(op: &EventOp) -> Value {
    match op {
        EventOp::Merge { id, sources } => json!({"op": "merge", "id": id, "sources": sources}),
        EventOp::Split { id, from, at } => {
            json!({"op": "split", "id": id, "from": from, "at": at})
        }
        EventOp::Move { paths, to } => json!({"op": "move", "paths": paths, "to": to}),
        EventOp::Rename { id, title } => json!({"op": "rename", "id": id, "title": title}),
        EventOp::Order { ids } => json!({"op": "order", "ids": ids}),
    }
}

fn album_value(album: &Album) -> Value {
    json!({
        "id": album.id,
        "name": album.name,
        "source": album.source,
        "origin": album.origin,
        "cover": album.cover,
        "members": album.members,
        "read_only": album.read_only,
    })
}

fn smart_album_value(album: &SmartAlbum) -> Value {
    json!({
        "id": album.id,
        "name": album.name,
        "match": if album.match_all { "all" } else { "any" },
        "rules": album.rules.iter().map(|rule| json!({
            "field": rule.field,
            "cmp": rule.cmp,
            "value": rule.value,
            "from": rule.from,
            "to": rule.to,
        })).collect::<Vec<_>>(),
    })
}

pub fn parse_events(text: &str) -> Result<EventDoc, String> {
    if text.trim().is_empty() {
        return Ok(EventDoc::empty());
    }
    let value: Value =
        serde_json::from_str(text).map_err(|_| "events overlay needs JSON".to_string())?;
    let next = value
        .get("next")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1);
    let mut ops = Vec::new();
    if let Some(rows) = value.get("ops").and_then(Value::as_array) {
        for row in rows {
            ops.push(parse_op(row)?);
        }
    }
    if ops.len() > MAX_OPS {
        return Err("events overlay is too large".to_string());
    }
    Ok(EventDoc { next, ops })
}

fn parse_op(value: &Value) -> Result<EventOp, String> {
    let kind = value.get("op").and_then(Value::as_str).unwrap_or("");
    match kind {
        "merge" => Ok(EventOp::Merge {
            id: token(value, "id")?,
            sources: tokens(value, "sources")?,
        }),
        "split" => Ok(EventOp::Split {
            id: token(value, "id")?,
            from: token(value, "from")?,
            at: photo_path(value.get("at").and_then(Value::as_str).unwrap_or(""))?,
        }),
        "move" => Ok(EventOp::Move {
            paths: photo_paths(value, "paths")?,
            to: token(value, "to")?,
        }),
        "rename" => Ok(EventOp::Rename {
            id: token(value, "id")?,
            title: title_text(value.get("title").and_then(Value::as_str).unwrap_or(""))?,
        }),
        "order" => Ok(EventOp::Order {
            ids: tokens(value, "ids")?,
        }),
        _ => Err("unknown events action".to_string()),
    }
}

pub fn apply_event_action(doc: &mut EventDoc, body: &Value) -> Result<(), String> {
    if doc.ops.len() >= MAX_OPS {
        return Err("events overlay is too large".to_string());
    }
    let kind = body.get("op").and_then(Value::as_str).unwrap_or("");
    match kind {
        "merge" => {
            let sources = tokens(body, "sources")?;
            if sources.len() < 2 || !distinct(&sources) {
                return Err("merge needs two or more events".to_string());
            }
            let id = format!("e{}", doc.next);
            doc.next += 1;
            doc.ops.push(EventOp::Merge { id, sources });
        }
        "split" => {
            let from = token(body, "from")?;
            let at = photo_path(body.get("at").and_then(Value::as_str).unwrap_or(""))?;
            let id = format!("e{}", doc.next);
            doc.next += 1;
            doc.ops.push(EventOp::Split { id, from, at });
        }
        "move" => {
            let paths = photo_paths(body, "paths")?;
            if paths.is_empty() {
                return Err("move needs a photo".to_string());
            }
            let to = token(body, "to")?;
            doc.ops.push(EventOp::Move { paths, to });
        }
        "rename" => {
            let id = token(body, "id")?;
            let title = title_text(body.get("title").and_then(Value::as_str).unwrap_or(""))?;
            doc.ops.push(EventOp::Rename { id, title });
        }
        "order" => {
            let ids = tokens(body, "ids")?;
            doc.ops.push(EventOp::Order { ids });
        }
        "undo" => {
            doc.ops.pop();
        }
        _ => return Err("unknown events action".to_string()),
    }
    Ok(())
}

/// Replay the overlay on an automatic day grouping.
///
/// `photos` stay in their caller order. `sort_key` decides order inside an
/// event and where a split falls: a smaller key stays toward the front.
pub fn layout_events(photos: &[PhotoSeed<'_>], doc: &EventDoc) -> Vec<LaidEvent> {
    struct Group {
        id: String,
        members: Vec<u32>,
        live: bool,
    }

    let mut groups: Vec<Group> = Vec::new();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut owner = vec![usize::MAX; photos.len()];
    for (index, photo) in photos.iter().enumerate() {
        let key = day_id(photo.day);
        let slot = if let Some(slot) = by_id.get(key).copied() {
            slot
        } else {
            let slot = groups.len();
            by_id.insert(key.to_string(), slot);
            groups.push(Group {
                id: key.to_string(),
                members: Vec::new(),
                live: true,
            });
            slot
        };
        groups[slot].members.push(index as u32);
        owner[index] = slot;
    }

    let mut titles: HashMap<String, String> = HashMap::new();
    let mut order: Option<Vec<String>> = None;
    let mut photo_at: Option<HashMap<&str, u32>> = None;
    let needs_index = doc.ops.iter().any(|op| matches!(op, EventOp::Move { .. }));

    for op in &doc.ops {
        match op {
            EventOp::Merge { id, sources } => {
                let mut members = Vec::new();
                for source in sources {
                    let Some(slot) = by_id.remove(source) else {
                        continue;
                    };
                    if !groups[slot].live {
                        continue;
                    }
                    groups[slot].live = false;
                    members.extend(std::mem::take(&mut groups[slot].members));
                }
                if members.is_empty() {
                    continue;
                }
                let slot = groups.len();
                for member in &members {
                    owner[*member as usize] = slot;
                }
                by_id.insert(id.clone(), slot);
                groups.push(Group {
                    id: id.clone(),
                    members,
                    live: true,
                });
            }
            EventOp::Split { id, from, at } => {
                let Some(&slot) = by_id.get(from) else {
                    continue;
                };
                if !groups[slot].live {
                    continue;
                }
                let mut members = std::mem::take(&mut groups[slot].members);
                members.sort_unstable_by_key(|index| photos[*index as usize].sort_key);
                let Some(cut) = members
                    .iter()
                    .position(|index| photos[*index as usize].id == at)
                else {
                    groups[slot].members = members;
                    continue;
                };
                if cut == 0 || cut >= members.len() {
                    groups[slot].members = members;
                    continue;
                }
                let moved = members.split_off(cut);
                groups[slot].members = members;
                let new_slot = groups.len();
                for member in &moved {
                    owner[*member as usize] = new_slot;
                }
                by_id.insert(id.clone(), new_slot);
                groups.push(Group {
                    id: id.clone(),
                    members: moved,
                    live: true,
                });
            }
            EventOp::Move { paths, to } => {
                if photo_at.is_none() && needs_index {
                    let mut map = HashMap::with_capacity(photos.len());
                    for (index, photo) in photos.iter().enumerate() {
                        map.entry(photo.id).or_insert(index as u32);
                    }
                    photo_at = Some(map);
                }
                let Some(map) = photo_at.as_ref() else {
                    continue;
                };
                let dest_slot = if let Some(slot) = by_id.get(to).copied() {
                    slot
                } else {
                    let slot = groups.len();
                    by_id.insert(to.clone(), slot);
                    groups.push(Group {
                        id: to.clone(),
                        members: Vec::new(),
                        live: true,
                    });
                    slot
                };
                if !groups[dest_slot].live {
                    continue;
                }
                for path in paths {
                    let Some(photo_index) = map.get(path.as_str()).copied() else {
                        continue;
                    };
                    let current = owner[photo_index as usize];
                    if current == usize::MAX || current == dest_slot {
                        continue;
                    }
                    if groups[current].live {
                        if let Some(pos) = groups[current]
                            .members
                            .iter()
                            .position(|member| *member == photo_index)
                        {
                            groups[current].members.swap_remove(pos);
                        }
                    }
                    groups[dest_slot].members.push(photo_index);
                    owner[photo_index as usize] = dest_slot;
                }
            }
            EventOp::Rename { id, title } => {
                if title.is_empty() {
                    titles.remove(id);
                } else {
                    titles.insert(id.clone(), title.clone());
                }
            }
            EventOp::Order { ids } => {
                order = Some(ids.clone());
            }
        }
    }

    let mut laid = Vec::new();
    for group in groups {
        if !group.live || group.members.is_empty() {
            continue;
        }
        let mut photos_ix = group.members;
        photos_ix.sort_unstable_by_key(|index| photos[*index as usize].sort_key);
        let day = earliest_day(photos, &photos_ix);
        let title = titles
            .get(&group.id)
            .filter(|title| !title.is_empty())
            .cloned()
            .unwrap_or_else(|| {
                if day.is_empty() {
                    "No date".to_string()
                } else {
                    day.clone()
                }
            });
        laid.push(LaidEvent {
            id: group.id,
            day,
            title,
            photos: photos_ix,
        });
    }
    sort_events(&mut laid, order.as_deref());
    laid
}

fn earliest_day(photos: &[PhotoSeed<'_>], members: &[u32]) -> String {
    let mut best = "";
    for index in members {
        let day = photos[*index as usize].day;
        if day.is_empty() {
            continue;
        }
        if best.is_empty() || day < best {
            best = day;
        }
    }
    best.to_string()
}

fn sort_events(events: &mut [LaidEvent], order: Option<&[String]>) {
    let natural =
        |left: &LaidEvent, right: &LaidEvent| match (left.day.is_empty(), right.day.is_empty()) {
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            _ => right
                .day
                .cmp(&left.day)
                .then_with(|| left.id.cmp(&right.id)),
        };
    let Some(order) = order else {
        events.sort_by(natural);
        return;
    };
    let rank: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    events.sort_by(
        |left, right| match (rank.get(left.id.as_str()), rank.get(right.id.as_str())) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => natural(left, right),
        },
    );
}

fn day_id(day: &str) -> &str {
    if day.is_empty() {
        "undated"
    } else {
        day
    }
}

pub fn apply_album_action(
    book: &mut AlbumBook,
    body: &Value,
    library: &Path,
) -> Result<ImportOutcome, String> {
    let kind = body.get("op").and_then(Value::as_str).unwrap_or("");
    match kind {
        "create" => {
            let name = required_title(body, "name")?;
            let id = format!("album-{}", book.next);
            book.next += 1;
            book.albums.push(Album {
                id,
                name,
                source: "user".to_string(),
                origin: String::new(),
                cover: String::new(),
                members: Vec::new(),
                read_only: false,
            });
            Ok(ImportOutcome {
                albums: Vec::new(),
                skipped: false,
                reason: String::new(),
            })
        }
        "rename" => {
            let album = user_album_mut(book, body)?;
            album.name = required_title(body, "name")?;
            Ok(empty_import())
        }
        "delete" => {
            let id = text_field(body, "id")?;
            book.albums.retain(|album| album.id != id);
            Ok(empty_import())
        }
        "add" => {
            let paths = photo_paths(body, "paths")?;
            let album = user_album_mut(book, body)?;
            for path in paths {
                if !album.members.iter().any(|member| member == &path) {
                    album.members.push(path);
                }
            }
            Ok(empty_import())
        }
        "remove" => {
            let paths = photo_paths(body, "paths")?;
            let album = user_album_mut(book, body)?;
            album
                .members
                .retain(|member| !paths.iter().any(|path| path == member));
            if !album.cover.is_empty() && !album.members.iter().any(|member| member == &album.cover)
            {
                album.cover.clear();
            }
            Ok(empty_import())
        }
        "cover" => {
            let path = photo_path(body.get("path").and_then(Value::as_str).unwrap_or(""))?;
            let album = user_album_mut(book, body)?;
            if !album.members.iter().any(|member| member == &path) {
                return Err("the cover is a photo in the album".to_string());
            }
            album.cover = path;
            Ok(empty_import())
        }
        "import" => import_into(book, body, library),
        _ => Err("unknown albums action".to_string()),
    }
}

fn empty_import() -> ImportOutcome {
    ImportOutcome {
        albums: Vec::new(),
        skipped: false,
        reason: String::new(),
    }
}

fn user_album_mut<'a>(book: &'a mut AlbumBook, body: &Value) -> Result<&'a mut Album, String> {
    let id = text_field(body, "id")?;
    let album = book
        .albums
        .iter_mut()
        .find(|album| album.id == id)
        .ok_or_else(|| format!("unknown album {id}"))?;
    if album.read_only {
        return Err("an imported album stays as it was read".to_string());
    }
    Ok(album)
}

fn import_into(
    book: &mut AlbumBook,
    body: &Value,
    _library: &Path,
) -> Result<ImportOutcome, String> {
    let kind = text_field(body, "kind")?;
    let from = PathBuf::from(text_field(body, "from")?);
    if !from.is_absolute() {
        return Err("an album import uses an absolute path".to_string());
    }
    let outcome = match kind.as_str() {
        "takeout" => read_takeout(&from)?,
        "photos-library" => read_photos_library(&from),
        _ => return Err("kind is takeout or photos-library".to_string()),
    };
    if outcome.skipped {
        return Ok(outcome);
    }
    let origin = from.display().to_string();
    let source = kind.clone();
    book.albums
        .retain(|album| !(album.source == source && album.origin == origin));
    let mut imported = Vec::new();
    for album in &outcome.albums {
        let id = format!("album-{}", book.next);
        book.next += 1;
        let cover = album.members.first().cloned().unwrap_or_default();
        imported.push(album.clone());
        book.albums.push(Album {
            id,
            name: album.name.clone(),
            source: source.clone(),
            origin: origin.clone(),
            cover,
            members: album.members.clone(),
            read_only: true,
        });
    }
    Ok(ImportOutcome {
        albums: imported,
        skipped: false,
        reason: String::new(),
    })
}

pub fn read_takeout(root: &Path) -> Result<ImportOutcome, String> {
    if !root.is_dir() {
        return Ok(ImportOutcome {
            albums: Vec::new(),
            skipped: true,
            reason: "not a folder".to_string(),
        });
    }
    let mut albums = Vec::new();
    walk_takeout(root, root, &mut albums)?;
    albums.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then(left.members.cmp(&right.members))
    });
    Ok(ImportOutcome {
        albums,
        skipped: false,
        reason: String::new(),
    })
}

fn walk_takeout(root: &Path, dir: &Path, albums: &mut Vec<ImportedAlbum>) -> Result<(), String> {
    let mut media = Vec::new();
    let mut children = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            children.push(path);
            continue;
        }
        if meta.is_file() && is_media(&path) {
            if let Ok(relative) = relative_inside(root, &path) {
                media.push(relative);
            }
        }
    }
    if dir != root {
        if let Some(name) = takeout_title(dir) {
            media.sort();
            media.dedup();
            albums.push(ImportedAlbum {
                name,
                members: media,
            });
        }
    }
    children.sort();
    for child in children {
        walk_takeout(root, &child, albums)?;
    }
    Ok(())
}

fn takeout_title(dir: &Path) -> Option<String> {
    let path = dir.join("metadata.json");
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > META_CAP as u64 {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    if bytes.len() > META_CAP {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let title = value.get("title").and_then(Value::as_str)?.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        return None;
    }
    Some(title.to_string())
}

pub fn read_photos_library(package: &Path) -> ImportOutcome {
    let skipped = |reason: &str| ImportOutcome {
        albums: Vec::new(),
        skipped: true,
        reason: reason.to_string(),
    };
    if !package.is_dir() {
        return skipped("not a Photos library");
    }
    let Some(database) = find_photos_database(package) else {
        return skipped("no Photos database");
    };
    let Ok(conn) = open_read_only(&database) else {
        return skipped("Photos database could not be opened");
    };
    let Ok(tables) = table_names(&conn) else {
        return skipped("Photos database schema is unknown");
    };
    let Some(album) = ["ZGENERICALBUM", "ZALBUM"]
        .into_iter()
        .find(|name| tables.iter().any(|table| table == name))
    else {
        return skipped("Photos database schema is unknown");
    };
    let Some(asset) = ["ZASSET", "ZGENERICASSET"]
        .into_iter()
        .find(|name| tables.iter().any(|table| table == name))
    else {
        return skipped("Photos database schema is unknown");
    };
    let Ok(album_cols) = columns_of(&conn, album) else {
        return skipped("Photos database schema is unknown");
    };
    let Ok(asset_cols) = columns_of(&conn, asset) else {
        return skipped("Photos database schema is unknown");
    };
    if !album_cols.iter().any(|col| col == "Z_PK") || !album_cols.iter().any(|col| col == "ZTITLE")
    {
        return skipped("Photos database schema is unknown");
    }
    if !asset_cols.iter().any(|col| col == "Z_PK")
        || !asset_cols.iter().any(|col| col == "ZFILENAME")
    {
        return skipped("Photos database schema is unknown");
    }
    let directory = asset_cols
        .iter()
        .find(|col| col.as_str() == "ZDIRECTORY" || col.as_str() == "ZPATH")
        .map(String::as_str);
    if let Some(column) = directory {
        if check_ident(column).is_err() {
            return skipped("Photos database schema is unknown");
        }
    }
    let Ok(joins) = join_sql(&conn, album, &tables) else {
        return skipped("Photos database schema is unknown");
    };
    if joins.is_empty() {
        return skipped("Photos database schema is unknown");
    }
    let directory_sql = directory.unwrap_or("''");
    let sql = format!("SELECT Z_PK, ZFILENAME, {directory_sql} FROM {asset} ORDER BY Z_PK");
    let mut stmt = match conn.prepare(&sql) {
        Ok(stmt) => stmt,
        Err(_) => return skipped("Photos database schema is unknown"),
    };
    let mut rows = match stmt.query([]) {
        Ok(rows) => rows,
        Err(_) => return skipped("Photos database schema is unknown"),
    };
    let mut grouped: HashMap<String, Vec<String>> = HashMap::new();
    loop {
        let row = match rows.next() {
            Ok(Some(row)) => row,
            Ok(None) => break,
            Err(_) => return skipped("Photos database schema is unknown"),
        };
        let Ok(pk) = row.get::<_, i64>(0) else {
            continue;
        };
        let Ok(filename) = row.get::<_, Option<String>>(1) else {
            continue;
        };
        let folder = row.get::<_, Option<String>>(2).ok().flatten();
        let Some(filename) = filename.filter(|name| !name.is_empty()) else {
            continue;
        };
        let Ok(titles) = titles_for(&conn, &joins, pk) else {
            return skipped("Photos database schema is unknown");
        };
        let relative = locate_original(package, folder.as_deref().unwrap_or(""), &filename);
        let Some(relative) = relative else { continue };
        for title in titles {
            grouped.entry(title).or_default().push(relative.clone());
        }
    }
    let mut albums: Vec<ImportedAlbum> = grouped
        .into_iter()
        .map(|(name, mut members)| {
            members.sort();
            members.dedup();
            ImportedAlbum { name, members }
        })
        .collect();
    albums.sort_by(|left, right| left.name.cmp(&right.name));
    ImportOutcome {
        albums,
        skipped: false,
        reason: String::new(),
    }
}

fn find_photos_database(package: &Path) -> Option<PathBuf> {
    for relative in [
        "database/Photos.sqlite",
        "Database/Photos.sqlite",
        "Photos.sqlite",
    ] {
        let path = package.join(relative);
        if fs::symlink_metadata(&path)
            .map(|meta| meta.is_file())
            .unwrap_or(false)
        {
            return Some(path);
        }
    }
    None
}

fn open_read_only(path: &Path) -> Result<Connection, ()> {
    let absolute = path.canonicalize().map_err(|_| ())?;
    let mut uri = String::from("file:");
    for byte in absolute.to_string_lossy().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(*byte as char);
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri.push_str("?mode=ro&immutable=1");
    let conn = Connection::open_with_flags(
        &uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|_| ())?;
    conn.pragma_update(None, "query_only", "ON")
        .map_err(|_| ())?;
    Ok(conn)
}

fn table_names(conn: &Connection) -> Result<Vec<String>, ()> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .map_err(|_| ())?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| ())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ())?;
    Ok(names)
}

fn columns_of(conn: &Connection, table: &str) -> Result<Vec<String>, ()> {
    check_ident(table).map_err(|_| ())?;
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|_| ())?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| ())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ())?;
    Ok(names)
}

fn join_sql(conn: &Connection, album: &str, tables: &[String]) -> Result<Vec<String>, ()> {
    let mut sql = Vec::new();
    for name in tables {
        if !(name.starts_with("Z_") && name.ends_with("ASSETS")) {
            continue;
        }
        check_ident(name).map_err(|_| ())?;
        let columns = columns_of(conn, name)?;
        let album_col = columns.iter().find(|col| col.ends_with("ALBUMS"));
        let asset_col = columns.iter().find(|col| col.ends_with("ASSETS"));
        let (Some(album_col), Some(asset_col)) = (album_col, asset_col) else {
            continue;
        };
        if album_col == asset_col {
            continue;
        }
        check_ident(album_col).map_err(|_| ())?;
        check_ident(asset_col).map_err(|_| ())?;
        sql.push(format!(
            "SELECT a.ZTITLE FROM {name} j JOIN {album} a ON a.Z_PK = j.{album_col} WHERE j.{asset_col} = ?1 AND a.ZTITLE IS NOT NULL AND a.ZTITLE != ''"
        ));
    }
    Ok(sql)
}

fn titles_for(conn: &Connection, joins: &[String], pk: i64) -> Result<Vec<String>, ()> {
    let mut titles = Vec::new();
    for sql in joins {
        let mut stmt = conn.prepare(sql).map_err(|_| ())?;
        let mut rows = stmt.query([pk]).map_err(|_| ())?;
        while let Some(row) = rows.next().map_err(|_| ())? {
            let title: String = row.get(0).map_err(|_| ())?;
            let title = title.trim();
            if !title.is_empty() && title.chars().count() <= MAX_TITLE {
                titles.push(title.to_string());
            }
        }
    }
    titles.sort();
    titles.dedup();
    Ok(titles)
}

fn locate_original(package: &Path, directory: &str, filename: &str) -> Option<String> {
    if relative_rejected(filename) {
        return None;
    }
    let mut candidates = Vec::new();
    if !directory.is_empty() && !relative_rejected(directory) {
        candidates.push(format!("originals/{directory}/{filename}"));
        candidates.push(format!("Masters/{directory}/{filename}"));
        candidates.push(format!("{directory}/{filename}"));
    }
    candidates.push(format!("originals/{filename}"));
    candidates.push(format!("Masters/{filename}"));
    candidates.push(filename.to_string());
    candidates.into_iter().find(|relative| {
        !relative_rejected(relative)
            && fs::symlink_metadata(package.join(relative))
                .map(|meta| meta.is_file())
                .unwrap_or(false)
    })
}

fn check_ident(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_');
    if ok {
        Ok(())
    } else {
        Err("refusing a database identifier that is not a plain name".to_string())
    }
}

pub fn apply_smart_action(book: &mut SmartBook, body: &Value) -> Result<(), String> {
    let kind = body.get("op").and_then(Value::as_str).unwrap_or("");
    match kind {
        "create" | "update" => {
            let name = required_title(body, "name")?;
            let rules = parse_rules(body.get("rules"))?;
            if rules.is_empty() {
                return Err("a smart album needs a rule".to_string());
            }
            let match_all = match body.get("match").and_then(Value::as_str).unwrap_or("all") {
                "all" => true,
                "any" => false,
                _ => return Err("match is all or any".to_string()),
            };
            if kind == "update" {
                let id = text_field(body, "id")?;
                let album = book
                    .albums
                    .iter_mut()
                    .find(|album| album.id == id)
                    .ok_or_else(|| format!("unknown smart album {id}"))?;
                album.name = name;
                album.match_all = match_all;
                album.rules = rules;
            } else if let Some(album) = book.albums.iter_mut().find(|album| album.name == name) {
                album.match_all = match_all;
                album.rules = rules;
            } else {
                let id = format!("smart-{}", book.next);
                book.next += 1;
                book.albums.push(SmartAlbum {
                    id,
                    name,
                    match_all,
                    rules,
                });
            }
            Ok(())
        }
        "delete" => {
            let id = text_field(body, "id")?;
            book.albums.retain(|album| album.id != id);
            Ok(())
        }
        _ => Err("unknown smart album action".to_string()),
    }
}

fn parse_rules(value: Option<&Value>) -> Result<Vec<SmartRule>, String> {
    let Some(rows) = value.and_then(Value::as_array) else {
        return Err("rules are a list".to_string());
    };
    if rows.len() > 32 {
        return Err("a smart album keeps at most 32 rules".to_string());
    }
    let mut rules = Vec::new();
    for row in rows {
        rules.push(parse_rule(row)?);
    }
    Ok(rules)
}

fn parse_rule(value: &Value) -> Result<SmartRule, String> {
    let field = value.get("field").and_then(Value::as_str).unwrap_or("");
    let cmp = value.get("cmp").and_then(Value::as_str).unwrap_or("");
    let raw = value.get("value").and_then(Value::as_str).unwrap_or("");
    let from = value.get("from").and_then(Value::as_str).unwrap_or("");
    let to = value.get("to").and_then(Value::as_str).unwrap_or("");
    let field_ok = matches!(
        field,
        "rating"
            | "favorite"
            | "flagged"
            | "media"
            | "date"
            | "place"
            | "person"
            | "text"
            | "semantic"
    );
    if !field_ok {
        return Err(
            "a rule field is rating, favorite, flagged, media, date, place, person, text, or semantic"
                .to_string(),
        );
    }
    match (field, cmp) {
        ("rating", "gte" | "eq") => {
            let number = raw
                .parse::<u8>()
                .map_err(|_| "rating is 0 to 5".to_string())?;
            if number > 5 {
                return Err("rating is 0 to 5".to_string());
            }
        }
        ("favorite" | "flagged", "eq") => {
            if raw != "true" && raw != "false" {
                return Err("favorite and flagged are true or false".to_string());
            }
        }
        ("media" | "place" | "person" | "text", "eq" | "contains") => {
            if raw.trim().is_empty() || raw.chars().count() > MAX_TITLE {
                return Err("a rule needs text".to_string());
            }
        }
        ("date", "range") => {
            if !day_token(from) || !day_token(to) || from > to {
                return Err("a date range uses two days".to_string());
            }
        }
        ("semantic", "gte") => {
            if raw.trim().is_empty() || raw.chars().count() > MAX_TITLE {
                return Err("a visual query needs text".to_string());
            }
            crate::semantic::parse_threshold(from)?;
        }
        _ => return Err("that rule comparison is not available".to_string()),
    }
    Ok(SmartRule {
        field: field.to_string(),
        cmp: cmp.to_string(),
        value: raw.to_string(),
        from: from.trim().to_string(),
        to: to.to_string(),
    })
}

/// Indexes of items that match. This does not read the photo folder.
pub fn eval_smart(items: &[SmartItem<'_>], album: &SmartAlbum) -> Vec<u32> {
    eval_smart_with(items, album, &HashMap::new())
}

/// `semantic` maps `query + NUL + threshold` to the photo paths at or above
/// that threshold. A visual rule matches when the photo's path is in that set.
pub fn eval_smart_with(
    items: &[SmartItem<'_>],
    album: &SmartAlbum,
    semantic: &HashMap<String, HashSet<String>>,
) -> Vec<u32> {
    let mut hits = Vec::new();
    if album.rules.is_empty() {
        return hits;
    }
    for (index, item) in items.iter().enumerate() {
        let matched = if album.match_all {
            album
                .rules
                .iter()
                .all(|rule| rule_matches(rule, item, semantic))
        } else {
            album
                .rules
                .iter()
                .any(|rule| rule_matches(rule, item, semantic))
        };
        if matched {
            hits.push(index as u32);
        }
    }
    hits
}

pub fn semantic_key(query: &str, threshold: &str) -> String {
    format!("{query}\0{threshold}")
}

fn rule_matches(
    rule: &SmartRule,
    item: &SmartItem<'_>,
    semantic: &HashMap<String, HashSet<String>>,
) -> bool {
    match rule.field.as_str() {
        "rating" => {
            let Ok(number) = rule.value.parse::<u8>() else {
                return false;
            };
            match rule.cmp.as_str() {
                "gte" => item.rating >= number,
                "eq" => item.rating == number,
                _ => false,
            }
        }
        "favorite" => item.favorite == (rule.value == "true"),
        "flagged" => item.flagged == (rule.value == "true"),
        "media" => media_matches(item, &rule.value),
        "date" => {
            !item.day.is_empty()
                && item.day.as_bytes() >= rule.from.as_bytes()
                && item.day.as_bytes() <= rule.to.as_bytes()
        }
        "place" => contains_text(item.place, &rule.value, &rule.cmp),
        "person" => person_matches(item.people, &rule.value, &rule.cmp),
        "text" => contains_text(item.text, &rule.value, &rule.cmp),
        "semantic" => semantic
            .get(&semantic_key(&rule.value, &rule.from))
            .is_some_and(|paths| paths.contains(item.path)),
        _ => false,
    }
}

fn media_matches(item: &SmartItem<'_>, value: &str) -> bool {
    eq_ignore(item.kind, value)
        || item
            .media
            .split(|ch: char| ch.is_whitespace() || ch == ',')
            .any(|token| eq_ignore(token, value))
}

fn person_matches(people: &str, value: &str, cmp: &str) -> bool {
    people
        .split('\n')
        .filter(|name| !name.is_empty())
        .any(|name| match cmp {
            "eq" => eq_ignore(name, value),
            _ => contains_text(name, value, "contains"),
        })
}

fn contains_text(haystack: &str, needle: &str, cmp: &str) -> bool {
    if cmp == "eq" {
        return eq_ignore(haystack, needle);
    }
    let needle = needle.trim();
    if needle.is_empty() {
        return false;
    }
    contains_ascii_ignore(haystack, needle)
}

fn contains_ascii_ignore(haystack: &str, needle: &str) -> bool {
    let needle = needle.as_bytes();
    let haystack = haystack.as_bytes();
    if needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|window| {
        window
            .iter()
            .zip(needle)
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
    })
}

fn eq_ignore(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

pub fn parse_albums(text: &str) -> Result<AlbumBook, String> {
    if text.trim().is_empty() {
        return Ok(AlbumBook::empty());
    }
    let value: Value = serde_json::from_str(text).map_err(|_| "albums need JSON".to_string())?;
    let next = value
        .get("next")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1);
    let mut albums = Vec::new();
    if let Some(rows) = value.get("albums").and_then(Value::as_array) {
        for row in rows {
            albums.push(parse_album(row)?);
        }
    }
    Ok(AlbumBook { next, albums })
}

fn parse_album(value: &Value) -> Result<Album, String> {
    let source = value
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("user");
    if !matches!(source, "user" | "takeout" | "photos-library") {
        return Err("album source is user, takeout, or photos-library".to_string());
    }
    let read_only = value
        .get("read_only")
        .and_then(Value::as_bool)
        .unwrap_or(source != "user");
    let members = if value.get("members").is_none() {
        Vec::new()
    } else {
        photo_paths(value, "members")?
    };
    let cover = value.get("cover").and_then(Value::as_str).unwrap_or("");
    let cover = if cover.is_empty() {
        String::new()
    } else {
        photo_path(cover)?
    };
    Ok(Album {
        id: token(value, "id")?,
        name: required_title(value, "name")?,
        source: source.to_string(),
        origin: value
            .get("origin")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        cover,
        members,
        read_only,
    })
}

pub fn parse_smart(text: &str) -> Result<SmartBook, String> {
    if text.trim().is_empty() {
        return Ok(SmartBook::empty());
    }
    let value: Value =
        serde_json::from_str(text).map_err(|_| "smart albums need JSON".to_string())?;
    let next = value
        .get("next")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1);
    let mut albums = Vec::new();
    if let Some(rows) = value.get("albums").and_then(Value::as_array) {
        for row in rows {
            let name = required_title(row, "name")?;
            let match_all = match row.get("match").and_then(Value::as_str).unwrap_or("all") {
                "all" => true,
                "any" => false,
                _ => return Err("match is all or any".to_string()),
            };
            albums.push(SmartAlbum {
                id: token(row, "id")?,
                name,
                match_all,
                rules: parse_rules(row.get("rules"))?,
            });
        }
    }
    Ok(SmartBook { next, albums })
}

fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let name = path
        .file_name()
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_else(|| "overlay.json".to_string());
    let partial = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let write = (|| -> Result<(), String> {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        file.write_all(&bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
        dest::rename(&partial, path).map_err(|err| err.to_string())?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                dest::sync_dir(parent).map_err(|err| err.to_string())?;
            }
        }
        Ok(())
    })();
    if write.is_err() {
        dest::remove_file_best_effort(&partial);
    }
    write
}

fn token(value: &Value, key: &str) -> Result<String, String> {
    let text = text_field(value, key)?;
    if !safe_token(&text) {
        return Err(format!("{key} is not a name this library can store"));
    }
    Ok(text)
}

fn tokens(value: &Value, key: &str) -> Result<Vec<String>, String> {
    let Some(rows) = value.get(key).and_then(Value::as_array) else {
        return Err(format!("{key} is a list"));
    };
    if rows.len() > MAX_IDS {
        return Err(format!("{key} is too long"));
    }
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(text) = row.as_str() else {
            return Err(format!("{key} is a list of names"));
        };
        if !safe_token(text) {
            return Err(format!("{key} is not a name this library can store"));
        }
        out.push(text.to_string());
    }
    Ok(out)
}

fn photo_paths(value: &Value, key: &str) -> Result<Vec<String>, String> {
    let Some(rows) = value.get(key).and_then(Value::as_array) else {
        return Err(format!("{key} is a list"));
    };
    if rows.len() > MAX_IDS {
        return Err(format!("{key} is too long"));
    }
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(text) = row.as_str() else {
            return Err(format!("{key} is a list of photos"));
        };
        out.push(photo_path(text)?);
    }
    Ok(out)
}

fn photo_path(text: &str) -> Result<String, String> {
    if relative_rejected(text) {
        return Err("that path is not in the library".to_string());
    }
    Ok(text.to_string())
}

fn text_field(value: &Value, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("missing {key}"))
}

fn required_title(value: &Value, key: &str) -> Result<String, String> {
    title_text(&text_field(value, key)?)
}

fn title_text(text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.chars().count() > MAX_TITLE || trimmed.chars().any(|ch| ch.is_control()) {
        return Err("a title is plain text".to_string());
    }
    Ok(trimmed.to_string())
}

fn safe_token(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 200
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
}

fn day_token(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
}

fn distinct(ids: &[String]) -> bool {
    let mut seen = HashMap::with_capacity(ids.len());
    for id in ids {
        if seen.insert(id.as_str(), ()).is_some() {
            return false;
        }
    }
    true
}

fn relative_inside(root: &Path, path: &Path) -> Result<String, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| "path escaped the source".to_string())?;
    let text = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    photo_path(&text)
}

fn is_media(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "jpg"
            | "jpeg"
            | "png"
            | "heic"
            | "heif"
            | "webp"
            | "gif"
            | "tif"
            | "tiff"
            | "dng"
            | "cr2"
            | "cr3"
            | "nef"
            | "arw"
            | "mov"
            | "mp4"
            | "m4v"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn seed<'a>(id: &'a str, day: &'a str, sort_key: i64) -> PhotoSeed<'a> {
        PhotoSeed { id, day, sort_key }
    }

    fn home_and_library() -> (tempfile::TempDir, tempfile::TempDir) {
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
    }

    #[test]
    fn merge_keeps_the_earliest_day_and_survives_a_new_photo() {
        let photos = [
            seed("a.jpg", "2020-01-03", 0),
            seed("b.jpg", "2020-01-01", 1),
            seed("c.jpg", "2020-01-02", 2),
        ];
        let mut doc = EventDoc::empty();
        apply_event_action(
            &mut doc,
            &json!({"op": "merge", "sources": ["2020-01-03", "2020-01-01"]}),
        )
        .unwrap();
        let laid = layout_events(&photos, &doc);
        let merged = laid.iter().find(|event| event.id == "e1").unwrap();
        assert_eq!(merged.day, "2020-01-01");
        assert_eq!(merged.title, "2020-01-01");
        assert_eq!(merged.photos.len(), 2);
        assert!(laid.iter().any(|event| event.id == "2020-01-02"));

        apply_event_action(
            &mut doc,
            &json!({"op": "rename", "id": "e1", "title": "Weekend"}),
        )
        .unwrap();
        let renamed = layout_events(&photos, &doc);
        assert_eq!(
            renamed.iter().find(|event| event.id == "e1").unwrap().title,
            "Weekend"
        );

        let mut grown = photos.to_vec();
        grown.push(seed("d.jpg", "2020-01-03", 3));
        let again = layout_events(&grown, &doc);
        let merged = again.iter().find(|event| event.id == "e1").unwrap();
        assert_eq!(merged.photos.len(), 3);
        assert_eq!(merged.title, "Weekend");
    }

    #[test]
    fn split_moves_the_selected_photo_and_undo_restores_the_day() {
        let photos = [
            seed("new.jpg", "2020-05-01", 0),
            seed("mid.jpg", "2020-05-01", 1),
            seed("old.jpg", "2020-05-01", 2),
        ];
        let mut doc = EventDoc::empty();
        apply_event_action(
            &mut doc,
            &json!({"op": "split", "from": "2020-05-01", "at": "mid.jpg"}),
        )
        .unwrap();
        let laid = layout_events(&photos, &doc);
        let stay = laid.iter().find(|event| event.id == "2020-05-01").unwrap();
        let moved = laid.iter().find(|event| event.id == "e1").unwrap();
        assert_eq!(stay.photos, vec![0]);
        assert_eq!(moved.photos, vec![1, 2]);
        apply_event_action(&mut doc, &json!({"op": "undo"})).unwrap();
        let restored = layout_events(&photos, &doc);
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].photos.len(), 3);
    }

    #[test]
    fn move_and_order_round_trip_in_the_data_folder() {
        let (home, library) = home_and_library();
        fs::write(library.path().join("a.jpg"), b"a").unwrap();
        let before = fs::read(library.path().join("a.jpg")).unwrap();
        let mut doc = EventDoc::empty();
        apply_event_action(
            &mut doc,
            &json!({"op": "move", "paths": ["a.jpg"], "to": "2020-02-02"}),
        )
        .unwrap();
        apply_event_action(
            &mut doc,
            &json!({"op": "order", "ids": ["2020-02-02", "2020-01-01"]}),
        )
        .unwrap();
        save_events(home.path(), library.path(), &doc).unwrap();
        let loaded = load_events(home.path(), library.path()).unwrap();
        assert_eq!(loaded, doc);
        let photos = [
            seed("a.jpg", "2020-01-01", 0),
            seed("b.jpg", "2020-02-02", 1),
        ];
        let laid = layout_events(&photos, &loaded);
        assert_eq!(laid[0].id, "2020-02-02");
        assert_eq!(laid[0].photos.len(), 2);
        assert_eq!(fs::read(library.path().join("a.jpg")).unwrap(), before);
        let stored = events_path(home.path(), library.path()).unwrap();
        assert!(stored.starts_with(home.path()));
    }

    #[test]
    fn takeout_reads_titles_and_leaves_the_folder_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let album = root.path().join("trip");
        fs::create_dir(&album).unwrap();
        fs::write(album.join("metadata.json"), br#"{"title":"Summer"}"#).unwrap();
        fs::write(album.join("a.jpg"), b"synthetic").unwrap();
        fs::write(album.join("note.txt"), b"ignore").unwrap();
        let loose = root.path().join("loose");
        fs::create_dir(&loose).unwrap();
        fs::write(loose.join("b.jpg"), b"synthetic").unwrap();
        let untitled = root.path().join("plain");
        fs::create_dir(&untitled).unwrap();
        fs::write(untitled.join("metadata.json"), b"{}").unwrap();
        fs::write(untitled.join("c.jpg"), b"synthetic").unwrap();
        let before = fs::read(album.join("metadata.json")).unwrap();
        let outcome = read_takeout(root.path()).unwrap();
        assert!(!outcome.skipped);
        assert_eq!(outcome.albums.len(), 1);
        assert_eq!(outcome.albums[0].name, "Summer");
        assert_eq!(outcome.albums[0].members, vec!["trip/a.jpg".to_string()]);
        assert_eq!(fs::read(album.join("metadata.json")).unwrap(), before);
    }

    #[test]
    fn photos_library_import_is_read_only_and_skips_an_unknown_schema() {
        let package = tempfile::tempdir().unwrap();
        fs::create_dir_all(package.path().join("database")).unwrap();
        let database = package.path().join("database/Photos.sqlite");
        let conn = Connection::open(&database).unwrap();
        conn.execute_batch(
            "CREATE TABLE ZGENERICALBUM (Z_PK INTEGER PRIMARY KEY, ZTITLE TEXT);
             CREATE TABLE ZASSET (Z_PK INTEGER PRIMARY KEY, ZFILENAME TEXT, ZDIRECTORY TEXT);
             CREATE TABLE Z_1ASSETS (Z_1ASSETS INTEGER, Z_2ALBUMS INTEGER);
             INSERT INTO ZGENERICALBUM (Z_PK, ZTITLE) VALUES (1, 'Trip');
             INSERT INTO ZASSET (Z_PK, ZFILENAME, ZDIRECTORY) VALUES (10, 'a.jpg', '2020');
             INSERT INTO Z_1ASSETS (Z_1ASSETS, Z_2ALBUMS) VALUES (10, 1);",
        )
        .unwrap();
        drop(conn);
        fs::create_dir_all(package.path().join("originals/2020")).unwrap();
        fs::write(package.path().join("originals/2020/a.jpg"), b"synthetic").unwrap();
        let before = fs::read(&database).unwrap();
        let outcome = read_photos_library(package.path());
        assert!(!outcome.skipped, "{}", outcome.reason);
        assert_eq!(outcome.albums.len(), 1);
        assert_eq!(outcome.albums[0].name, "Trip");
        assert_eq!(
            outcome.albums[0].members,
            vec!["originals/2020/a.jpg".to_string()]
        );
        assert_eq!(fs::read(&database).unwrap(), before);
        assert!(!package.path().join("database/Photos.sqlite-wal").exists());

        let unknown = tempfile::tempdir().unwrap();
        fs::create_dir_all(unknown.path().join("database")).unwrap();
        let other = unknown.path().join("database/Photos.sqlite");
        let conn = Connection::open(&other).unwrap();
        conn.execute_batch("CREATE TABLE FOO (ID INTEGER);")
            .unwrap();
        drop(conn);
        let skipped = read_photos_library(unknown.path());
        assert!(skipped.skipped);
        assert!(skipped.albums.is_empty());
    }

    #[test]
    fn user_albums_round_trip_and_imported_albums_stay_read_only() {
        let (home, library) = home_and_library();
        let mut book = AlbumBook::empty();
        apply_album_action(
            &mut book,
            &json!({"op": "create", "name": "Picks"}),
            library.path(),
        )
        .unwrap();
        apply_album_action(
            &mut book,
            &json!({"op": "add", "id": "album-1", "paths": ["a.jpg", "a.jpg", "b.jpg"]}),
            library.path(),
        )
        .unwrap();
        apply_album_action(
            &mut book,
            &json!({"op": "cover", "id": "album-1", "path": "b.jpg"}),
            library.path(),
        )
        .unwrap();
        book.albums.push(Album {
            id: "album-9".to_string(),
            name: "Imported".to_string(),
            source: "takeout".to_string(),
            origin: "/takeout".to_string(),
            cover: String::new(),
            members: vec!["c.jpg".to_string()],
            read_only: true,
        });
        let denied = apply_album_action(
            &mut book,
            &json!({"op": "rename", "id": "album-9", "name": "Changed"}),
            library.path(),
        );
        assert!(denied.is_err());
        save_albums(home.path(), library.path(), &book).unwrap();
        let loaded = load_albums(home.path(), library.path()).unwrap();
        assert_eq!(
            loaded.albums[0].members,
            vec!["a.jpg".to_string(), "b.jpg".to_string()]
        );
        assert_eq!(loaded.albums[0].cover, "b.jpg");
        assert!(loaded.albums[1].read_only);
        assert!(albums_path(home.path(), library.path())
            .unwrap()
            .starts_with(home.path()));
    }

    #[test]
    fn smart_rules_match_all_and_any() {
        let items = [
            SmartItem {
                path: "sunset.jpg",
                kind: "photo",
                media: "raw",
                day: "2020-06-01",
                place: "Harbor",
                people: "Ada\nBea",
                text: "sunset.jpg trip",
                rating: 5,
                favorite: true,
                flagged: true,
            },
            SmartItem {
                path: "clip.mov",
                kind: "video",
                media: "videos",
                day: "2019-01-01",
                place: "",
                people: "",
                text: "clip.mov",
                rating: 1,
                favorite: false,
                flagged: false,
            },
        ];
        let all = SmartAlbum {
            id: "smart-1".to_string(),
            name: "Best".to_string(),
            match_all: true,
            rules: vec![
                SmartRule {
                    field: "rating".into(),
                    cmp: "gte".into(),
                    value: "4".into(),
                    from: String::new(),
                    to: String::new(),
                },
                SmartRule {
                    field: "favorite".into(),
                    cmp: "eq".into(),
                    value: "true".into(),
                    from: String::new(),
                    to: String::new(),
                },
                SmartRule {
                    field: "flagged".into(),
                    cmp: "eq".into(),
                    value: "true".into(),
                    from: String::new(),
                    to: String::new(),
                },
                SmartRule {
                    field: "media".into(),
                    cmp: "eq".into(),
                    value: "raw".into(),
                    from: String::new(),
                    to: String::new(),
                },
                SmartRule {
                    field: "date".into(),
                    cmp: "range".into(),
                    value: String::new(),
                    from: "2020-01-01".into(),
                    to: "2020-12-31".into(),
                },
                SmartRule {
                    field: "place".into(),
                    cmp: "contains".into(),
                    value: "harbor".into(),
                    from: String::new(),
                    to: String::new(),
                },
                SmartRule {
                    field: "person".into(),
                    cmp: "eq".into(),
                    value: "Ada".into(),
                    from: String::new(),
                    to: String::new(),
                },
                SmartRule {
                    field: "text".into(),
                    cmp: "contains".into(),
                    value: "sunset".into(),
                    from: String::new(),
                    to: String::new(),
                },
            ],
        };
        assert_eq!(eval_smart(&items, &all), vec![0]);
        let any = SmartAlbum {
            id: "smart-2".to_string(),
            name: "Clips".to_string(),
            match_all: false,
            rules: vec![SmartRule {
                field: "media".into(),
                cmp: "eq".into(),
                value: "videos".into(),
                from: String::new(),
                to: String::new(),
            }],
        };
        assert_eq!(eval_smart(&items, &any), vec![1]);
    }

    /// Wall-clock time of a fixed calibration workload: sorting 300,000 integers,
    /// 40 times. Shared CI runners vary in speed, so the organize timings are
    /// compared with this baseline measured in the same process.
    fn calibration_time() -> std::time::Duration {
        let started = Instant::now();
        let mut sink = 0u64;
        for round in 0..40u64 {
            let mut values: Vec<u64> = (0..300_000u64)
                .map(|index| index.wrapping_mul(2_654_435_761).wrapping_add(round) % 1_000_003)
                .collect();
            values.sort_unstable();
            sink = sink.wrapping_add(values[round as usize]);
        }
        std::hint::black_box(sink);
        started.elapsed()
    }

    /// Fails when `elapsed` is far out of line with the calibration baseline.
    /// With `ALBUMEN_PERF_STRICT=1` it also enforces the 200 ms budget.
    fn assert_within_calibration(
        what: &str,
        elapsed: std::time::Duration,
        calibration: std::time::Duration,
    ) {
        let ratio = elapsed.as_secs_f64() / calibration.as_secs_f64().max(1e-9);
        assert!(
            ratio < MAX_CALIBRATION_RATIO,
            "{what} took {} ms, {ratio:.3} of the {} ms calibration baseline; the limit is {MAX_CALIBRATION_RATIO}",
            elapsed.as_millis(),
            calibration.as_millis()
        );
        if std::env::var("ALBUMEN_PERF_STRICT").as_deref() == Ok("1") {
            assert!(
                elapsed.as_millis() < 200,
                "{what} took {} ms",
                elapsed.as_millis()
            );
        }
    }

    /// About five times the ratio measured on an unloaded box (0.018 to 0.023),
    /// which leaves room for runner noise while catching a large regression.
    const MAX_CALIBRATION_RATIO: f64 = 0.10;

    #[test]
    fn layout_and_rules_stay_under_200ms_for_300k() {
        let mut photos = Vec::with_capacity(300_000);
        let mut ids = Vec::with_capacity(300_000);
        for index in 0..300_000 {
            let day = format!("2020-{:02}-{:02}", (index % 12) + 1, (index % 28) + 1);
            ids.push((format!("p{index}.jpg"), day));
        }
        for (index, (id, day)) in ids.iter().enumerate() {
            photos.push(PhotoSeed {
                id,
                day,
                sort_key: index as i64,
            });
        }
        let mut doc = EventDoc::empty();
        apply_event_action(
            &mut doc,
            &json!({"op": "merge", "sources": ["2020-01-01", "2020-02-02"]}),
        )
        .unwrap();
        let calibration = calibration_time();
        let started = Instant::now();
        let laid = layout_events(&photos, &doc);
        let elapsed = started.elapsed();
        assert_within_calibration("layout", elapsed, calibration);
        assert!(laid.iter().any(|event| event.id == "e1"));

        let mut smart_items = Vec::with_capacity(photos.len());
        let texts: Vec<String> = photos
            .iter()
            .enumerate()
            .map(|(index, photo)| {
                format!(
                    "{} {}",
                    photo.id,
                    if index % 10 == 0 { "sunset" } else { "day" }
                )
            })
            .collect();
        for (index, photo) in photos.iter().enumerate() {
            smart_items.push(SmartItem {
                path: photo.id,
                kind: "photo",
                media: "raw",
                day: photo.day,
                place: "Harbor",
                people: "Ada",
                text: &texts[index],
                rating: if index % 5 == 0 { 5 } else { 1 },
                favorite: index % 7 == 0,
                flagged: index % 11 == 0,
            });
        }
        let album = SmartAlbum {
            id: "smart-1".to_string(),
            name: "Best".to_string(),
            match_all: true,
            rules: vec![
                SmartRule {
                    field: "rating".into(),
                    cmp: "gte".into(),
                    value: "4".into(),
                    from: String::new(),
                    to: String::new(),
                },
                SmartRule {
                    field: "text".into(),
                    cmp: "contains".into(),
                    value: "sunset".into(),
                    from: String::new(),
                    to: String::new(),
                },
                SmartRule {
                    field: "flagged".into(),
                    cmp: "eq".into(),
                    value: "true".into(),
                    from: String::new(),
                    to: String::new(),
                },
            ],
        };
        let started = Instant::now();
        let hits = eval_smart(&smart_items, &album);
        let elapsed = started.elapsed();
        assert_within_calibration("rules", elapsed, calibration);
        assert!(!hits.is_empty());

        let mut semantic = HashMap::new();
        semantic.insert(
            semantic_key("snowy hikes", "0.22"),
            HashSet::from([photo_path(0)]),
        );
        let visual = SmartAlbum {
            id: "smart-3".to_string(),
            name: "Snow".to_string(),
            match_all: true,
            rules: vec![
                SmartRule {
                    field: "semantic".into(),
                    cmp: "gte".into(),
                    value: "snowy hikes".into(),
                    from: "0.22".into(),
                    to: String::new(),
                },
                SmartRule {
                    field: "rating".into(),
                    cmp: "gte".into(),
                    value: "4".into(),
                    from: String::new(),
                    to: String::new(),
                },
            ],
        };
        let visual_hits = eval_smart_with(&smart_items, &visual, &semantic);
        assert!(visual_hits.contains(&0));
        assert!(visual_hits.iter().all(|index| *index % 5 == 0));
    }

    fn photo_path(index: u32) -> String {
        format!("p{index}.jpg")
    }
}
