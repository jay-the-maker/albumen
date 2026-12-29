// SPDX-License-Identifier: Apache-2.0

//! Library views and organizing writes for the stdio tools.
//!
//! Reads come from the data folder: the saved catalog, the event overlay,
//! albums, flags, smart albums, places, and people. Writes are the same
//! files. A write returns a plan until the process was started with
//! `--apply` or `--execute`. The photo folder is only read, and only to
//! confirm a path stays inside it.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde_json::{json, Value};

use crate::annotations::{self, AnnoError};
use crate::organize::{self, PhotoSeed, SmartItem};

const PAGE: u64 = 200;

pub fn read_defs() -> Vec<Value> {
    vec![
        tool(
            "library_events",
            "Read events with saved renames, merges, splits, moves, and order applied. A capture day is the automatic event. Photos with no capture day are grouped as No date. Reads the saved catalog and the event overlay in the data folder. One page. Writes nothing.",
            page_props(),
            &[],
            true,
        ),
        tool(
            "library_albums",
            "Read user albums and imported albums from the data folder. An imported album is marked with its source and stays read-only. One page. Writes nothing.",
            page_props(),
            &[],
            true,
        ),
        tool(
            "library_flags",
            "Read flags, ratings, and favorites stored in the data folder, one page of library paths. Writes nothing.",
            page_props(),
            &[],
            true,
        ),
        tool(
            "library_smart_albums",
            "Read smart album rules from the data folder. One page. Writes nothing.",
            page_props(),
            &[],
            true,
        ),
        tool(
            "library_smart_matches",
            "Read the photos that match one smart album. The match is evaluated from the saved catalog, flags, and people in the data folder. One page. Writes nothing.",
            with_page(json!({
                "id": {"type": "string", "description": "Smart album id from library_smart_albums."}
            })),
            &["id"],
            true,
        ),
        tool(
            "library_places",
            "Read places from the saved catalog and geo cache in the data folder. Photos without a location are left out of the page. One page. Writes nothing.",
            page_props(),
            &[],
            true,
        ),
        tool(
            "library_people",
            "Read People and Pets albums from the data folder. Each item is a person or a pet, with its name and member paths. One page. Writes nothing.",
            page_props(),
            &[],
            true,
        ),
        tool(
            "library_media_types",
            "Read media type counts from the saved catalog. Pass media_type to list one collection: videos, panoramas, slomo, live_photos, spatial, spatial_3d, raw, screenshots, or animated. One page. Writes nothing.",
            with_page(json!({
                "media_type": {"type": "string"}
            })),
            &[],
            true,
        ),
    ]
}

pub fn write_defs() -> Vec<Value> {
    vec![
        tool(
            "organize_create_album",
            "Write tool. Creates a user album in Albumen's data folder. Off unless albumen-mcp was started with --enable-organize. Returns a plan and writes nothing unless --apply or --execute is also set. Photo files stay in the library.",
            json!({"name": {"type": "string"}}),
            &["name"],
            false,
        ),
        tool(
            "organize_add_photos",
            "Write tool. Adds library paths to a user album in the data folder. An imported album stays as it was read. Off unless albumen-mcp was started with --enable-organize. Returns a plan and writes nothing unless --apply or --execute is also set. Photo files stay in the library.",
            json!({
                "id": {"type": "string"},
                "paths": {"type": "array", "items": {"type": "string"}}
            }),
            &["id", "paths"],
            false,
        ),
        tool(
            "organize_drop_photos",
            "Write tool. Drops library paths from a user album in the data folder. The membership list changes. The photo files stay in the library. Off unless albumen-mcp was started with --enable-organize. Returns a plan and writes nothing unless --apply or --execute is also set.",
            json!({
                "id": {"type": "string"},
                "paths": {"type": "array", "items": {"type": "string"}}
            }),
            &["id", "paths"],
            false,
        ),
        tool(
            "organize_set_mark",
            "Write tool. Stores a flag, a rating from 0 to 5, or a favorite for one library path in the data folder. Omitted fields stay as they are. Off unless albumen-mcp was started with --enable-organize. Returns a plan and writes nothing unless --apply or --execute is also set. The photo file stays as it is.",
            json!({
                "path": {"type": "string"},
                "favorite": {"type": "boolean"},
                "rating": {"type": "integer", "minimum": 0, "maximum": 5},
                "flagged": {"type": "boolean"}
            }),
            &["path"],
            false,
        ),
        tool(
            "organize_create_smart_album",
            "Write tool. Saves a smart album rule in the data folder. rules is a list of comparisons. Fields are rating, favorite, flagged, media, date, place, person, and text. match is all or any. Off unless albumen-mcp was started with --enable-organize. Returns a plan and writes nothing unless --apply or --execute is also set. Photo files stay in the library.",
            json!({
                "name": {"type": "string"},
                "match": {"type": "string", "enum": ["all", "any"]},
                "rules": {"type": "array"}
            }),
            &["name", "rules"],
            false,
        ),
        tool(
            "organize_rename_event",
            "Write tool. Renames an event in the data folder. id is the event id from library_events. The capture day underneath stays. Off unless albumen-mcp was started with --enable-organize. Returns a plan and writes nothing unless --apply or --execute is also set. Photo files stay in the library.",
            json!({
                "id": {"type": "string"},
                "title": {"type": "string"}
            }),
            &["id", "title"],
            false,
        ),
    ]
}

pub fn events(library: &Path, arguments: &Value) -> Result<Value, String> {
    allow(arguments, &["cursor", "limit"])?;
    let (cursor, limit) = page_args(arguments)?;
    let home = data_home();
    let doc = organize::load_events(&home, library)?;
    let photos = crate::library_scan::load_catalog(library)?.unwrap_or_default();
    let owned: Vec<(String, String, i64)> = photos
        .iter()
        .map(|photo| (photo.relative.clone(), photo.day.clone(), photo.mtime))
        .collect();
    let seeds: Vec<PhotoSeed<'_>> = owned
        .iter()
        .map(|(path, day, mtime)| PhotoSeed {
            id: path,
            day,
            sort_key: *mtime,
        })
        .collect();
    let laid = organize::layout_events(&seeds, &doc);
    let (start, end) = window(
        laid.len(),
        |index| laid[index].id.as_str(),
        cursor.as_deref(),
        limit,
    )?;
    let rows = laid[start..end]
        .iter()
        .map(|event| {
            let paths: Vec<&str> = event
                .photos
                .iter()
                .map(|index| seeds[*index as usize].id)
                .collect();
            json!({
                "id": event.id,
                "title": event.title,
                "day": event.day,
                "count": paths.len(),
                "photos": paths,
            })
        })
        .collect();
    Ok(paged("events", rows, next_id(&laid, start, end)))
}

pub fn albums(library: &Path, arguments: &Value) -> Result<Value, String> {
    allow(arguments, &["cursor", "limit"])?;
    let (cursor, limit) = page_args(arguments)?;
    let book = organize::load_albums(&data_home(), library)?;
    let (start, end) = window(
        book.albums.len(),
        |index| book.albums[index].id.as_str(),
        cursor.as_deref(),
        limit,
    )?;
    let rows = book.albums[start..end]
        .iter()
        .map(|album| {
            let kind = if album.read_only || album.source != "user" {
                "imported"
            } else {
                "user"
            };
            json!({
                "id": album.id,
                "name": album.name,
                "source": album.source,
                "origin": album.origin,
                "kind": kind,
                "read_only": album.read_only,
                "cover": album.cover,
                "count": album.members.len(),
                "members": album.members,
            })
        })
        .collect();
    Ok(paged(
        "albums",
        rows,
        next_id_str(&book.albums, start, end, |album| &album.id),
    ))
}

pub fn flags(library: &Path, arguments: &Value) -> Result<Value, String> {
    allow(arguments, &["cursor", "limit"])?;
    let (cursor, limit) = page_args(arguments)?;
    let listed = annotations::list(&data_home(), library).map_err(show_anno)?;
    let mut paths = Vec::new();
    if let Some(items) = listed.get("items").and_then(Value::as_object) {
        paths.extend(items.keys().cloned());
    }
    paths.sort();
    let (start, end) = window(
        paths.len(),
        |index| paths[index].as_str(),
        cursor.as_deref(),
        limit,
    )?;
    let items = listed.get("items").cloned().unwrap_or_else(|| json!({}));
    let rows = paths[start..end]
        .iter()
        .map(|path| {
            let record = items.get(path).cloned().unwrap_or_else(|| json!({}));
            json!({
                "path": path,
                "favorite": record.get("favorite").and_then(Value::as_bool).unwrap_or(false),
                "rating": record.get("rating").cloned().unwrap_or(Value::Null),
                "flagged": record.get("flagged").and_then(Value::as_bool).unwrap_or(false),
                "updated": record.get("updated").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    let next = if end > start && end < paths.len() {
        Some(paths[end - 1].clone())
    } else {
        None
    };
    Ok(paged("flags", rows, next))
}

pub fn smart_albums(library: &Path, arguments: &Value) -> Result<Value, String> {
    allow(arguments, &["cursor", "limit"])?;
    let (cursor, limit) = page_args(arguments)?;
    let book = organize::load_smart(&data_home(), library)?;
    let (start, end) = window(
        book.albums.len(),
        |index| book.albums[index].id.as_str(),
        cursor.as_deref(),
        limit,
    )?;
    let rows = book.albums[start..end]
        .iter()
        .map(|album| {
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
        })
        .collect();
    Ok(paged(
        "albums",
        rows,
        next_id_str(&book.albums, start, end, |album| &album.id),
    ))
}

pub fn smart_matches(library: &Path, arguments: &Value) -> Result<Value, String> {
    allow(arguments, &["id", "cursor", "limit"])?;
    let id = required(arguments, "id")?;
    let (cursor, limit) = page_args(arguments)?;
    let home = data_home();
    let book = organize::load_smart(&home, library)?;
    let album = book
        .albums
        .into_iter()
        .find(|album| album.id == id)
        .ok_or_else(|| format!("unknown smart album {id}"))?;
    let matched = matching_paths(&home, library, &album)?;
    let (start, end) = window(
        matched.len(),
        |index| matched[index].as_str(),
        cursor.as_deref(),
        limit,
    )?;
    let rows: Vec<Value> = matched[start..end].iter().map(|path| json!(path)).collect();
    let mut value = paged("matches", rows, next_owned(&matched, start, end));
    value["id"] = json!(album.id);
    value["count"] = json!(matched.len());
    Ok(value)
}

pub fn places(library: &Path, arguments: &Value) -> Result<Value, String> {
    allow(arguments, &["cursor", "limit"])?;
    let (cursor, limit) = page_args(arguments)?;
    let mut hits = crate::geo::places(&data_home(), library);
    hits.sort_by(|left, right| left.path.cmp(&right.path).then(left.name.cmp(&right.name)));
    let (start, end) = window(
        hits.len(),
        |index| hits[index].path.as_str(),
        cursor.as_deref(),
        limit,
    )?;
    let rows = hits[start..end]
        .iter()
        .map(|hit| {
            json!({
                "path": hit.path,
                "name": hit.name,
                "latitude": hit.latitude,
                "longitude": hit.longitude,
            })
        })
        .collect();
    Ok(paged(
        "places",
        rows,
        next_id_str(&hits, start, end, |hit| &hit.path),
    ))
}

pub fn people(library: &Path, arguments: &Value) -> Result<Value, String> {
    allow(arguments, &["cursor", "limit"])?;
    let (cursor, limit) = page_args(arguments)?;
    let view = crate::vision_album::view(&data_home(), library);
    let mut rows = person_rows(&view);
    rows.sort_by(|left, right| {
        left["id"]
            .as_str()
            .unwrap_or("")
            .cmp(right["id"].as_str().unwrap_or(""))
    });
    let (start, end) = window(
        rows.len(),
        |index| rows[index]["id"].as_str().unwrap_or(""),
        cursor.as_deref(),
        limit,
    )?;
    let page = rows[start..end].to_vec();
    Ok(paged(
        "people_and_pets",
        page,
        next_id_str(&rows, start, end, |row| row["id"].as_str().unwrap_or("")),
    ))
}

pub fn media_types(library: &Path, arguments: &Value) -> Result<Value, String> {
    allow(arguments, &["media_type", "cursor", "limit"])?;
    let catalog = crate::library_scan::catalog_file(library);
    let mut value = json!({
        "counts": crate::media_kind::counts(&catalog)?,
    });
    let Some(slug) = optional_string(arguments, "media_type")? else {
        return Ok(value);
    };
    let (cursor, limit) = page_args(arguments)?;
    let offset = match cursor {
        None => 0,
        Some(text) => text
            .parse::<usize>()
            .map_err(|_| "cursor is a page offset".to_string())?,
    };
    let (photos, total, next) = media_page(&catalog, slug, offset, limit)?;
    value["media_type"] = json!(slug);
    value["photos"] = json!(photos);
    value["count"] = json!(total);
    if let Some(next) = next {
        value["next_cursor"] = json!(next);
    }
    Ok(value)
}

pub fn write(library: &Path, name: &str, arguments: &Value, apply: bool) -> Result<Value, String> {
    match name {
        "organize_create_album" => create_album(library, arguments, apply),
        "organize_add_photos" => album_paths(library, arguments, apply, "add", name),
        "organize_drop_photos" => album_paths(library, arguments, apply, "remove", name),
        "organize_set_mark" => set_mark(library, arguments, apply),
        "organize_create_smart_album" => create_smart(library, arguments, apply),
        "organize_rename_event" => rename_event(library, arguments, apply),
        other => Err(format!("unknown tool {other}")),
    }
}

fn create_album(library: &Path, arguments: &Value, apply: bool) -> Result<Value, String> {
    allow(arguments, &["name"])?;
    let name = required(arguments, "name")?;
    album_body(
        library,
        &json!({"op": "create", "name": name}),
        apply,
        "organize_create_album",
    )
}

fn album_paths(
    library: &Path,
    arguments: &Value,
    apply: bool,
    op: &str,
    tool: &str,
) -> Result<Value, String> {
    allow(arguments, &["id", "paths"])?;
    let id = required(arguments, "id")?;
    let paths = string_list(arguments, "paths")?;
    album_body(
        library,
        &json!({"op": op, "id": id, "paths": paths}),
        apply,
        tool,
    )
}

fn album_body(library: &Path, body: &Value, apply: bool, tool: &str) -> Result<Value, String> {
    let home = data_home();
    let mut book = organize::load_albums(&home, library)?;
    organize::apply_album_action(&mut book, body, library)?;
    if apply {
        organize::save_albums(&home, library, &book)?;
    }
    Ok(planned(tool, apply, organize::albums_value(&book)))
}

fn create_smart(library: &Path, arguments: &Value, apply: bool) -> Result<Value, String> {
    allow(arguments, &["name", "match", "rules"])?;
    let name = required(arguments, "name")?;
    let match_mode = optional_string(arguments, "match")?.unwrap_or("all");
    let rules = arguments
        .get("rules")
        .cloned()
        .ok_or_else(|| "missing rules".to_string())?;
    let home = data_home();
    let mut book = organize::load_smart(&home, library)?;
    organize::apply_smart_action(
        &mut book,
        &json!({"op": "create", "name": name, "match": match_mode, "rules": rules}),
    )?;
    if apply {
        organize::save_smart(&home, library, &book)?;
    }
    Ok(planned(
        "organize_create_smart_album",
        apply,
        organize::smart_value(&book),
    ))
}

fn rename_event(library: &Path, arguments: &Value, apply: bool) -> Result<Value, String> {
    allow(arguments, &["id", "title"])?;
    let id = required(arguments, "id")?;
    let title = required(arguments, "title")?;
    let home = data_home();
    let mut doc = organize::load_events(&home, library)?;
    organize::apply_event_action(&mut doc, &json!({"op": "rename", "id": id, "title": title}))?;
    if apply {
        organize::save_events(&home, library, &doc)?;
    }
    Ok(planned(
        "organize_rename_event",
        apply,
        organize::events_value(&doc),
    ))
}

fn set_mark(library: &Path, arguments: &Value, apply: bool) -> Result<Value, String> {
    allow(arguments, &["path", "favorite", "rating", "flagged"])?;
    let path = required(arguments, "path")?;
    let favorite = annotations::favorite_value(arguments.get("favorite")).map_err(show_anno)?;
    let rating = annotations::rating_value(arguments.get("rating")).map_err(show_anno)?;
    let flagged = annotations::flagged_value(arguments.get("flagged")).map_err(show_anno)?;
    if favorite.is_none() && rating.is_none() && flagged.is_none() {
        return Err("pass a favorite, a rating, or a flagged value".to_string());
    }
    crate::library_file::open_library_file(library, path)
        .map_err(|_| "that path is not in the library".to_string())?;
    let home = data_home();
    if !apply {
        let record = preview_mark(&home, library, path, favorite, rating, flagged)?;
        return Ok(planned("organize_set_mark", false, record));
    }
    let saved = annotations::update(
        &home,
        library,
        path,
        annotations::Change {
            favorite,
            rating,
            flagged,
        },
        &crate::lan::rfc3339(crate::lan::now_secs()),
    )
    .map_err(show_anno)?;
    Ok(planned("organize_set_mark", true, saved))
}

fn preview_mark(
    home: &Path,
    library: &Path,
    path: &str,
    favorite: Option<bool>,
    rating: Option<u8>,
    flagged: Option<bool>,
) -> Result<Value, String> {
    let listed = annotations::list(home, library).map_err(show_anno)?;
    let current = listed.get("items").and_then(|items| items.get(path));
    let favorite = favorite.unwrap_or_else(|| {
        current
            .and_then(|record| record.get("favorite"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    });
    let rating = match rating {
        Some(rating) => Value::from(rating),
        None => current
            .and_then(|record| record.get("rating"))
            .cloned()
            .unwrap_or(Value::Null),
    };
    let flagged = flagged.unwrap_or_else(|| {
        current
            .and_then(|record| record.get("flagged"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    });
    Ok(json!({
        "path": path,
        "favorite": favorite,
        "rating": rating,
        "flagged": flagged,
    }))
}

struct MatchRow {
    path: String,
    kind: String,
    media: String,
    day: String,
    place: String,
    people: String,
    text: String,
    rating: u8,
    favorite: bool,
    flagged: bool,
}

fn matching_paths(
    home: &Path,
    library: &Path,
    album: &organize::SmartAlbum,
) -> Result<Vec<String>, String> {
    let marks = flag_marks(home, library)?;
    let people = crate::vision_album::load(home, library);
    let path = crate::library_scan::catalog_file(library);
    let mut rows = Vec::new();
    if path.is_file() {
        let file = File::open(&path).map_err(|err| err.to_string())?;
        for line in BufReader::new(file).lines() {
            let line = line.map_err(|err| err.to_string())?;
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(photo) = value.get("path").and_then(Value::as_str) else {
                continue;
            };
            if crate::library_file::relative_rejected(photo) {
                continue;
            }
            let (favorite, rating, flagged) =
                marks.get(photo).copied().unwrap_or((false, 0, false));
            let name = value.get("name").and_then(Value::as_str).unwrap_or(photo);
            let keywords = keyword_text(value.get("keywords"));
            rows.push(MatchRow {
                path: photo.to_string(),
                kind: value
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                media: media_list(value.get("media_types")),
                day: value
                    .get("day")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                place: value
                    .get("place")
                    .and_then(Value::as_str)
                    .or_else(|| value.get("place_name").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string(),
                people: people_line(&people, photo),
                text: format!("{name} {keywords}"),
                rating,
                favorite,
                flagged,
            });
        }
    }
    let specs: Vec<(String, String)> = album
        .rules
        .iter()
        .filter(|rule| rule.field == "semantic")
        .map(|rule| (rule.value.clone(), rule.from.clone()))
        .collect();
    let mut semantic: HashMap<String, HashSet<String>> = HashMap::new();
    for group in crate::semantic::groups_at(library, home, &specs) {
        semantic.insert(
            organize::semantic_key(&group.query, &group.threshold),
            group.paths.into_iter().collect(),
        );
    }
    let items: Vec<SmartItem<'_>> = rows
        .iter()
        .map(|row| SmartItem {
            path: &row.path,
            kind: &row.kind,
            media: &row.media,
            day: &row.day,
            place: &row.place,
            people: &row.people,
            text: &row.text,
            rating: row.rating,
            favorite: row.favorite,
            flagged: row.flagged,
        })
        .collect();
    let mut matched = organize::eval_smart_with(&items, album, &semantic)
        .into_iter()
        .map(|index| rows[index as usize].path.clone())
        .collect::<Vec<_>>();
    matched.sort();
    matched.dedup();
    Ok(matched)
}

fn flag_marks(
    home: &Path,
    library: &Path,
) -> Result<std::collections::HashMap<String, (bool, u8, bool)>, String> {
    let listed = annotations::list(home, library).map_err(show_anno)?;
    let mut marks = std::collections::HashMap::new();
    let Some(items) = listed.get("items").and_then(Value::as_object) else {
        return Ok(marks);
    };
    for (path, record) in items {
        let favorite = record
            .get("favorite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rating = record
            .get("rating")
            .and_then(Value::as_u64)
            .and_then(|number| u8::try_from(number).ok())
            .unwrap_or(0);
        let flagged = record
            .get("flagged")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        marks.insert(path.clone(), (favorite, rating, flagged));
    }
    Ok(marks)
}

fn people_line(doc: &Value, path: &str) -> String {
    let Some(clusters) = doc.get("clusters").and_then(Value::as_array) else {
        return String::new();
    };
    let mut names = Vec::new();
    for cluster in clusters {
        let name = cluster.get("name").and_then(Value::as_str).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let Some(members) = cluster.get("members").and_then(Value::as_array) else {
            continue;
        };
        if members.iter().any(|item| item.as_str() == Some(path)) {
            names.push(name);
        }
    }
    names.join("\n")
}

fn person_rows(view: &Value) -> Vec<Value> {
    let Some(clusters) = view.get("clusters").and_then(Value::as_array) else {
        return Vec::new();
    };
    clusters
        .iter()
        .filter_map(|cluster| {
            let id = cluster.get("id").and_then(Value::as_str).unwrap_or("");
            if id.is_empty() {
                return None;
            }
            let kind = cluster
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("person");
            Some(json!({
                "group": if kind == "pet" { "pet" } else { "person" },
                "id": id,
                "name": cluster.get("name").and_then(Value::as_str).unwrap_or(""),
                "members": cluster.get("members").cloned().unwrap_or_else(|| json!([])),
                "hidden": cluster.get("hidden").and_then(Value::as_bool).unwrap_or(false),
                "favorite": cluster.get("favorite").and_then(Value::as_bool).unwrap_or(false),
            }))
        })
        .collect()
}

fn media_list(value: Option<&Value>) -> String {
    let Some(rows) = value.and_then(Value::as_array) else {
        return String::new();
    };
    rows.iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

fn keyword_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(rows)) => rows
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

fn media_page(
    catalog: &Path,
    slug: &str,
    offset: usize,
    limit: u64,
) -> Result<(Vec<Value>, u64, Option<String>), String> {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let mut photos = Vec::new();
    let mut at = offset;
    let mut total = 0u64;
    while photos.len() < limit {
        let want = (limit - photos.len()).clamp(1, 2000);
        let page = crate::media_kind::collection(catalog, slug, at, want)?;
        total = page.get("count").and_then(Value::as_u64).unwrap_or(0);
        let batch = page
            .get("photos")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if batch.is_empty() {
            break;
        }
        at += batch.len();
        photos.extend(batch);
        if at as u64 >= total {
            break;
        }
    }
    let next = if (at as u64) < total {
        Some(at.to_string())
    } else {
        None
    };
    Ok((photos, total, next))
}

fn data_home() -> std::path::PathBuf {
    crate::paths::default_data_dir().0
}

fn planned(tool: &str, apply: bool, result: Value) -> Value {
    json!({
        "tool": tool,
        "dry_run": !apply,
        "applied": apply,
        "writes": "data folder",
        "result": result,
    })
}

fn paged(key: &str, rows: Vec<Value>, next: Option<String>) -> Value {
    let mut value = json!({ key: rows });
    if let Some(cursor) = next {
        value["next_cursor"] = json!(cursor);
    }
    value
}

fn next_id(laid: &[organize::LaidEvent], start: usize, end: usize) -> Option<String> {
    if end > start && end < laid.len() {
        Some(laid[end - 1].id.clone())
    } else {
        None
    }
}

fn next_owned(ids: &[String], start: usize, end: usize) -> Option<String> {
    if end > start && end < ids.len() {
        Some(ids[end - 1].clone())
    } else {
        None
    }
}

fn next_id_str<T>(
    rows: &[T],
    start: usize,
    end: usize,
    id_of: impl Fn(&T) -> &str,
) -> Option<String> {
    if end > start && end < rows.len() {
        Some(id_of(&rows[end - 1]).to_string())
    } else {
        None
    }
}

fn window<'a>(
    len: usize,
    id_at: impl Fn(usize) -> &'a str,
    cursor: Option<&str>,
    limit: u64,
) -> Result<(usize, usize), String> {
    let start = match cursor {
        None => 0,
        Some(id) => (0..len)
            .find(|index| id_at(*index) == id)
            .map(|index| index + 1)
            .ok_or_else(|| format!("unknown cursor {id}"))?,
    };
    let take = usize::try_from(limit).unwrap_or(usize::MAX);
    Ok((start, start.saturating_add(take).min(len)))
}

fn page_args(arguments: &Value) -> Result<(Option<String>, u64), String> {
    let cursor = match arguments.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        Some(Value::String(_)) => return Err("cursor must not be empty".to_string()),
        Some(_) => return Err("cursor must be a string".to_string()),
    };
    let limit = match arguments.get("limit") {
        None | Some(Value::Null) => PAGE,
        Some(Value::Number(number)) => {
            let number = number
                .as_u64()
                .ok_or_else(|| "limit must be a positive integer".to_string())?;
            if number == 0 {
                return Err("limit must be a positive integer".to_string());
            }
            number
        }
        Some(_) => return Err("limit must be a positive integer".to_string()),
    };
    Ok((cursor, limit))
}

fn allow(arguments: &Value, keys: &[&str]) -> Result<(), String> {
    let Value::Object(map) = arguments else {
        return Err("arguments must be an object".to_string());
    };
    for key in map.keys() {
        if !keys.contains(&key.as_str()) {
            return Err(format!("unknown field {key}"));
        }
    }
    Ok(())
}

fn required<'a>(arguments: &'a Value, key: &str) -> Result<&'a str, String> {
    match arguments.get(key) {
        Some(Value::String(value)) if !value.is_empty() => Ok(value),
        Some(Value::String(_)) => Err(format!("{key} must not be empty")),
        Some(_) => Err(format!("{key} must be a string")),
        None => Err(format!("missing {key}")),
    }
}

fn optional_string<'a>(arguments: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.is_empty() => Ok(Some(value)),
        Some(Value::String(_)) => Err(format!("{key} must not be empty")),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn string_list(arguments: &Value, key: &str) -> Result<Vec<String>, String> {
    let Some(rows) = arguments.get(key).and_then(Value::as_array) else {
        return Err(format!("{key} is a list"));
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(text) = row.as_str() else {
            return Err(format!("{key} is a list of strings"));
        };
        out.push(text.to_string());
    }
    Ok(out)
}

fn show_anno(err: AnnoError) -> String {
    match err {
        AnnoError::Status(_, message) => message.to_string(),
        AnnoError::Store => "the data folder could not store that mark".to_string(),
    }
}

fn tool(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    read_only: bool,
) -> Value {
    json!({
        "name": name,
        "description": description,
        "annotations": {
            "title": if read_only { "Read" } else { "Write tool" },
            "readOnlyHint": read_only,
            "destructiveHint": false,
        },
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }
    })
}

fn page_props() -> Value {
    json!({
        "cursor": {"type": "string"},
        "limit": {"type": "integer", "minimum": 1},
    })
}

fn with_page(mut extra: Value) -> Value {
    let page = page_props();
    if let (Some(extra), Some(page)) = (extra.as_object_mut(), page.as_object()) {
        for (key, value) in page {
            extra.insert(key.clone(), value.clone());
        }
    }
    extra
}
