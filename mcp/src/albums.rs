// SPDX-License-Identifier: Apache-2.0

//! Albums in the data folder. Imported albums come from an account export
//! or from a Photos library package. User albums stay across an import.
//!
//! A Photos database is copied out of the package and checked by SHA-256
//! before it is opened. The package itself is never opened as a database.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use albumen_ingest::{copy_verify_file, dest, sha256_hex, SourceRoot};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};

use crate::import::{self, PROVENANCE};
use crate::paths;

const ALBUMS: &str = "albums.json";

#[derive(Clone)]
struct Gap {
    original_path: String,
    reason: String,
}

#[derive(Clone)]
struct Album {
    id: String,
    name: String,
    origin: String,
    from: Option<String>,
    members: Vec<String>,
    gaps: Vec<Gap>,
}

struct Book {
    next: u64,
    albums: Vec<Album>,
}

struct RawAlbum {
    name: String,
    files: Vec<String>,
    missing: Vec<String>,
}

/// One page of albums. Writes nothing.
pub fn list(process_library: &Path, arguments: &Value) -> Result<Value, String> {
    let (cursor, limit, id) = list_args(arguments)?;
    let book = load(process_library)?;
    if let Some(id) = id {
        let album = book
            .albums
            .iter()
            .find(|album| album.id == id)
            .ok_or_else(|| format!("unknown album {id}"))?;
        return Ok(json!({"albums": [album_value(album)], "next_cursor": null}));
    }
    let start = match cursor {
        Some(cursor) => book
            .albums
            .iter()
            .position(|album| album.id == cursor)
            .map(|index| index + 1)
            .unwrap_or(0),
        None => 0,
    };
    let slice: Vec<&Album> = book.albums.iter().skip(start).take(limit).collect();
    let next = if start + slice.len() < book.albums.len() {
        slice.last().map(|album| album.id.clone())
    } else {
        None
    };
    Ok(json!({
        "albums": slice.iter().map(|album| album_value(album)).collect::<Vec<_>>(),
        "next_cursor": next,
    }))
}

pub fn import(
    process_library: &Path,
    arguments: &Value,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let map = object(arguments, &["from", "kind", "to"])?;
    let from = PathBuf::from(required_text(map, "from")?);
    if !from.is_dir() {
        return Err(format!(
            "album source is not a directory: {}",
            from.display()
        ));
    }
    let kind = match optional_text(map, "kind")? {
        Some(kind) if kind == "account-export" || kind == "photos-library" => kind,
        Some(_) => {
            return Err("kind must be account-export or photos-library".to_string());
        }
        None if is_photos_package(&from) => "photos-library".to_string(),
        None => "account-export".to_string(),
    };
    let to = optional_text(map, "to")?.map(PathBuf::from);
    let source = SourceRoot::open(&from).map_err(|err| err.to_string())?;
    let source_path = source.canonical().display().to_string();
    let raw = if kind == "photos-library" {
        read_photos_library(process_library, &from, to.as_deref())?
    } else {
        read_account_export(&from)?
    };
    let index = provenance_index(process_library)?;
    let imported = bind_albums(&raw, &index, &source_path);
    let mut book = load(process_library)?;
    book.albums.retain(|album| {
        !(album.origin == "imported" && album.from.as_deref() == Some(source_path.as_str()))
    });
    let mut next = book.next;
    let mut stored = Vec::new();
    for mut album in imported {
        album.id = format!("imported-{next}");
        next += 1;
        stored.push(album);
    }
    book.next = next;
    book.albums.extend(stored.iter().cloned());
    if apply {
        write_book(process_library, &book)?;
    }
    let mut value = json!({
        "kind": kind,
        "from": source_path,
        "albums": stored.iter().map(album_value).collect::<Vec<_>>(),
        "dry_run": !apply,
        "applied": apply,
        "gate": gate,
    });
    value["gaps"] = json!(stored.iter().map(|album| album.gaps.len()).sum::<usize>());
    Ok(value)
}

pub fn add(
    process_library: &Path,
    arguments: &Value,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let map = object(arguments, &["name", "sha256s"])?;
    let name = required_name(map)?;
    let sha256s = string_list(map, "sha256s")?;
    if sha256s.is_empty() {
        return Err("album_add needs one or more sha256 values".to_string());
    }
    for sha in &sha256s {
        if sha.len() != 64 || !sha.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(format!("sha256 is not 64 hex characters: {sha}"));
        }
    }
    let mut book = load(process_library)?;
    if let Some(album) = book
        .albums
        .iter_mut()
        .find(|album| album.origin == "user" && album.name == name)
    {
        for sha in sha256s {
            if !album.members.iter().any(|member| member == &sha) {
                album.members.push(sha);
            }
        }
        let value = album_value(album);
        if apply {
            write_book(process_library, &book)?;
        }
        return Ok(json!({
            "album": value,
            "dry_run": !apply,
            "applied": apply,
            "gate": gate,
        }));
    }
    let album = Album {
        id: format!("user-{}", book.next),
        name,
        origin: "user".to_string(),
        from: None,
        members: sha256s,
        gaps: Vec::new(),
    };
    book.next += 1;
    let value = album_value(&album);
    book.albums.push(album);
    if apply {
        write_book(process_library, &book)?;
    }
    Ok(json!({
        "album": value,
        "dry_run": !apply,
        "applied": apply,
        "gate": gate,
    }))
}

fn bind_albums(raw: &[RawAlbum], index: &ProvIndex, source: &str) -> Vec<Album> {
    raw.iter()
        .map(|album| {
            let mut members = Vec::new();
            let mut gaps = album
                .missing
                .iter()
                .map(|path| Gap {
                    original_path: path.clone(),
                    reason: "missing file".to_string(),
                })
                .collect::<Vec<_>>();
            for path in &album.files {
                match index.lookup(path) {
                    Some(sha) => {
                        if !members.iter().any(|member| member == &sha) {
                            members.push(sha);
                        }
                    }
                    None => gaps.push(Gap {
                        original_path: path.clone(),
                        reason: "no provenance row".to_string(),
                    }),
                }
            }
            Album {
                id: String::new(),
                name: album.name.clone(),
                origin: "imported".to_string(),
                from: Some(source.to_string()),
                members,
                gaps,
            }
        })
        .collect()
}

struct ProvIndex {
    rows: Vec<(String, String)>,
}

impl ProvIndex {
    fn lookup(&self, path: &str) -> Option<String> {
        if let Some((_, sha)) = self.rows.iter().find(|(stored, _)| stored == path) {
            return Some(sha.clone());
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        let hits: Vec<&str> = self
            .rows
            .iter()
            .filter(|(stored, _)| stored.rsplit('/').next().unwrap_or(stored) == name)
            .map(|(_, sha)| sha.as_str())
            .collect();
        if hits.len() == 1 {
            return Some(hits[0].to_string());
        }
        None
    }
}

fn provenance_index(process_library: &Path) -> Result<ProvIndex, String> {
    let file = import::data_folder(process_library)?.join(PROVENANCE);
    let rows = import::load_rows(&file)?;
    let mut index = ProvIndex { rows: Vec::new() };
    for row in rows {
        let Some(path) = row["original_path"].as_str() else {
            continue;
        };
        let Some(sha) = row["sha256"].as_str() else {
            continue;
        };
        if !index.rows.iter().any(|(stored, _)| stored == path) {
            index.rows.push((path.to_string(), sha.to_string()));
        }
    }
    Ok(index)
}

fn read_account_export(root: &Path) -> Result<Vec<RawAlbum>, String> {
    let mut albums = Vec::new();
    walk_export(root, root, &mut albums)?;
    albums.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then(left.files.cmp(&right.files))
    });
    Ok(albums)
}

fn walk_export(root: &Path, dir: &Path, albums: &mut Vec<RawAlbum>) -> Result<(), String> {
    let mut media = Vec::new();
    let mut children = Vec::new();
    let entries = fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            children.push(path);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        if is_media(&path) {
            let relative = relative_path(root, &path)?;
            media.push(relative);
        }
    }
    if !media.is_empty() && dir != root {
        media.sort();
        let name = album_title(dir).unwrap_or_else(|| {
            dir.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Album")
                .to_string()
        });
        albums.push(RawAlbum {
            name,
            files: media,
            missing: Vec::new(),
        });
    }
    children.sort();
    for child in children {
        walk_export(root, &child, albums)?;
    }
    Ok(())
}

fn album_title(dir: &Path) -> Option<String> {
    let path = dir.join("metadata.json");
    let bytes = fs::read(&path).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get("title")
        .and_then(Value::as_str)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
}

fn read_photos_library(
    process_library: &Path,
    package: &Path,
    to: Option<&Path>,
) -> Result<Vec<RawAlbum>, String> {
    let database = find_database(package).ok_or_else(|| {
        "this library package has no Photos.sqlite. Refusing to guess another file.".to_string()
    })?;
    let dest_root = copy_dest(process_library, to, package)?;
    let copied = copy_database(&database, &dest_root)?;
    read_copied_database(&copied, package)
}

fn find_database(package: &Path) -> Option<PathBuf> {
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

fn is_photos_package(path: &Path) -> bool {
    find_database(path).is_some()
        || path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("photoslibrary"))
}

fn copy_dest(process_library: &Path, to: Option<&Path>, package: &Path) -> Result<PathBuf, String> {
    let dest = if let Some(to) = to {
        to.to_path_buf()
    } else {
        let resolved = paths::read(process_library)?;
        if let Some(staging) = resolved["staging"]["path"].as_str() {
            PathBuf::from(staging).join("album-import")
        } else {
            import::data_folder(process_library)?.join("album-import")
        }
    };
    let source = SourceRoot::open(package).map_err(|err| err.to_string())?;
    source.refuse_inside(&dest).map_err(|err| err.to_string())?;
    Ok(dest)
}

fn copy_database(database: &Path, dest_root: &Path) -> Result<PathBuf, String> {
    dest::create_dir_all(dest_root).map_err(|err| err.to_string())?;
    let mut copied = None;
    for suffix in ["", "-wal", "-shm"] {
        let source = PathBuf::from(format!("{}{suffix}", database.display()));
        if !source.is_file() {
            continue;
        }
        let before = sha256_hex(&source).map_err(|err| err.to_string())?;
        copy_verify_file(&source, dest_root).map_err(|err| err.to_string())?;
        let name = source
            .file_name()
            .ok_or_else(|| format!("database filename is missing: {}", source.display()))?;
        let dest = dest_root.join(name);
        let after = sha256_hex(&dest).map_err(|err| err.to_string())?;
        if before != after {
            return Err(format!(
                "database copy fingerprint does not match {}",
                source.display()
            ));
        }
        if suffix.is_empty() {
            copied = Some(dest);
        }
    }
    copied.ok_or_else(|| "Photos.sqlite was not copied".to_string())
}

fn read_copied_database(database: &Path, package: &Path) -> Result<Vec<RawAlbum>, String> {
    let conn = open_copy(database)?;
    let tables = table_names(&conn, database)?;
    let asset = if tables.iter().any(|name| name == "ZASSET") {
        "ZASSET"
    } else if tables.iter().any(|name| name == "ZGENERICASSET") {
        "ZGENERICASSET"
    } else {
        return Err(format!(
            "Photos database schema is not recognized (tables: {}). Expected ZASSET or ZGENERICASSET. Refusing to guess.",
            tables.join(", ")
        ));
    };
    require_column(&conn, database, asset, "Z_PK")?;
    require_column(&conn, database, asset, "ZFILENAME")?;
    let directory = if column_exists(&conn, asset, "ZDIRECTORY")? {
        "ZDIRECTORY"
    } else {
        "NULL"
    };
    let album = if tables.iter().any(|name| name == "ZGENERICALBUM") {
        "ZGENERICALBUM"
    } else if tables.iter().any(|name| name == "ZALBUM") {
        "ZALBUM"
    } else {
        return Err(format!(
            "Photos database schema is not recognized (tables: {}). Expected ZGENERICALBUM or ZALBUM. Refusing to guess album names.",
            tables.join(", ")
        ));
    };
    require_column(&conn, database, album, "Z_PK")?;
    require_column(&conn, database, album, "ZTITLE")?;
    let joins = join_sql(&conn, database, album, &tables)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT Z_PK, ZFILENAME, {directory} FROM {asset} ORDER BY Z_PK"
        ))
        .map_err(|err| err.to_string())?;
    let mut rows = stmt.query([]).map_err(|err| err.to_string())?;
    let mut grouped: HashMap<String, RawAlbum> = HashMap::new();
    while let Some(row) = rows.next().map_err(|err| err.to_string())? {
        let pk: i64 = row.get(0).map_err(|err| err.to_string())?;
        let filename: Option<String> = row.get(1).map_err(|err| err.to_string())?;
        let folder: Option<String> = row.get(2).map_err(|err| err.to_string())?;
        let Some(filename) = filename.filter(|name| !name.is_empty()) else {
            continue;
        };
        let titles = titles_for(&conn, &joins, pk)?;
        let located = locate(package, folder.as_deref().unwrap_or(""), &filename);
        for title in titles {
            let album = grouped.entry(title.clone()).or_insert_with(|| RawAlbum {
                name: title,
                files: Vec::new(),
                missing: Vec::new(),
            });
            match &located {
                Some(relative) => album.files.push(relative.clone()),
                None => album.missing.push(filename.clone()),
            }
        }
    }
    let mut albums: Vec<_> = grouped.into_values().collect();
    for album in &mut albums {
        album.files.sort();
        album.files.dedup();
        album.missing.sort();
        album.missing.dedup();
    }
    albums.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(albums)
}

fn titles_for(conn: &Connection, joins: &[String], pk: i64) -> Result<Vec<String>, String> {
    let mut titles = Vec::new();
    for sql in joins {
        let mut stmt = conn.prepare(sql).map_err(|err| err.to_string())?;
        let mut rows = stmt.query([pk]).map_err(|err| err.to_string())?;
        while let Some(row) = rows.next().map_err(|err| err.to_string())? {
            let title: String = row.get(0).map_err(|err| err.to_string())?;
            if !title.is_empty() {
                titles.push(title);
            }
        }
    }
    titles.sort();
    titles.dedup();
    Ok(titles)
}

fn join_sql(
    conn: &Connection,
    database: &Path,
    album: &str,
    tables: &[String],
) -> Result<Vec<String>, String> {
    let mut sql = Vec::new();
    for name in tables {
        if !(name.starts_with("Z_") && name.ends_with("ASSETS")) {
            continue;
        }
        check_ident(name)?;
        let columns = columns_of(conn, name)?;
        let album_col = columns.iter().find(|col| col.ends_with("ALBUMS"));
        let asset_col = columns.iter().find(|col| col.ends_with("ASSETS"));
        let (Some(album_col), Some(asset_col)) = (album_col, asset_col) else {
            return Err(format!(
                "Photos database table {name} is not a recognized album join. Refusing to guess its columns."
            ));
        };
        if album_col == asset_col {
            return Err(format!(
                "Photos database table {name} uses one column for albums and assets. Refusing to guess."
            ));
        }
        check_ident(album_col)?;
        check_ident(asset_col)?;
        sql.push(format!(
            "SELECT a.ZTITLE FROM {name} j JOIN {album} a ON a.Z_PK = j.{album_col} WHERE j.{asset_col} = ?1 AND a.ZTITLE IS NOT NULL AND a.ZTITLE != ''"
        ));
    }
    if sql.is_empty() {
        let found = table_names(conn, database).unwrap_or_default().join(", ");
        return Err(format!(
            "Photos database schema is not recognized (tables: {found}). Expected a Z_*ASSETS join. Refusing to guess membership."
        ));
    }
    Ok(sql)
}

fn require_column(
    conn: &Connection,
    database: &Path,
    table: &str,
    column: &str,
) -> Result<(), String> {
    if column_exists(conn, table, column)? {
        Ok(())
    } else {
        Err(format!(
            "Photos database table {table} has no {column} column (file {}). Refusing to guess.",
            database.display()
        ))
    }
}

fn locate(package: &Path, directory: &str, filename: &str) -> Option<String> {
    if filename.contains('/') || filename.contains('\\') || filename.contains("..") {
        return None;
    }
    let mut candidates = Vec::new();
    if !directory.is_empty()
        && !directory.contains("..")
        && !directory.contains('\\')
        && !directory.starts_with('/')
    {
        candidates.push(format!("originals/{directory}/{filename}"));
        candidates.push(format!("Masters/{directory}/{filename}"));
        candidates.push(format!("{directory}/{filename}"));
    }
    candidates.push(format!("originals/{filename}"));
    candidates.push(format!("Masters/{filename}"));
    candidates.push(filename.to_string());
    candidates.into_iter().find(|relative| {
        fs::symlink_metadata(package.join(relative))
            .map(|meta| meta.is_file())
            .unwrap_or(false)
    })
}

fn open_copy(path: &Path) -> Result<Connection, String> {
    let absolute = path.canonicalize().map_err(|err| err.to_string())?;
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
    .map_err(|err| err.to_string())?;
    conn.pragma_update(None, "query_only", "ON")
        .map_err(|err| err.to_string())?;
    Ok(conn)
}

fn table_names(conn: &Connection, database: &Path) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .map_err(|err| format!("{}: {err}", database.display()))?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|err| err.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| err.to_string())?;
    Ok(names)
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool, String> {
    Ok(columns_of(conn, table)?.iter().any(|name| name == column))
}

fn columns_of(conn: &Connection, table: &str) -> Result<Vec<String>, String> {
    check_ident(table)?;
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|err| err.to_string())?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|err| err.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| err.to_string())?;
    Ok(names)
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
        Err(format!(
            "refusing a database identifier that is not a plain name: {name}"
        ))
    }
}

fn is_media(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "tif" | "tiff" | "mov" | "mp4"
    )
}

fn relative_path(root: &Path, path: &Path) -> Result<String, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| format!("path escaped the source: {}", path.display()))?;
    let text = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    if text
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(format!("refusing source path {text}"));
    }
    Ok(text)
}

fn album_value(album: &Album) -> Value {
    json!({
        "id": album.id,
        "name": album.name,
        "origin": album.origin,
        "from": album.from,
        "count": album.members.len(),
        "gap_count": album.gaps.len(),
        "members": album.members,
        "gaps": album.gaps.iter().map(|gap| json!({
            "original_path": gap.original_path,
            "reason": gap.reason,
        })).collect::<Vec<_>>(),
    })
}

fn load(process_library: &Path) -> Result<Book, String> {
    let file = albums_file(process_library)?;
    if !file.is_file() {
        return Ok(Book {
            next: 1,
            albums: Vec::new(),
        });
    }
    let text = fs::read_to_string(&file).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("albums file version is not 1".to_string());
    }
    let next = value.get("next").and_then(Value::as_u64).unwrap_or(1);
    let mut albums = Vec::new();
    for item in value
        .get("albums")
        .and_then(Value::as_array)
        .ok_or_else(|| "albums file has no albums array".to_string())?
    {
        albums.push(album_from(item)?);
    }
    Ok(Book { next, albums })
}

fn album_from(value: &Value) -> Result<Album, String> {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "album id is missing".to_string())?
        .to_string();
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "album name is missing".to_string())?
        .to_string();
    let origin = value
        .get("origin")
        .and_then(Value::as_str)
        .unwrap_or("user")
        .to_string();
    let from = value
        .get("from")
        .and_then(Value::as_str)
        .map(str::to_string);
    let members = value
        .get("members")
        .and_then(Value::as_array)
        .ok_or_else(|| "album members are missing".to_string())?
        .iter()
        .filter_map(|item| item.as_str().map(str::to_string))
        .collect();
    let gaps = value
        .get("gaps")
        .and_then(Value::as_array)
        .map(|gaps| {
            gaps.iter()
                .filter_map(|gap| {
                    Some(Gap {
                        original_path: gap.get("original_path")?.as_str()?.to_string(),
                        reason: gap.get("reason")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Album {
        id,
        name,
        origin,
        from,
        members,
        gaps,
    })
}

fn write_book(process_library: &Path, book: &Book) -> Result<(), String> {
    let file = albums_file(process_library)?;
    let doc = json!({
        "version": 1,
        "next": book.next,
        "albums": book.albums.iter().map(album_value).collect::<Vec<_>>(),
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

fn albums_file(process_library: &Path) -> Result<PathBuf, String> {
    let folder = import::data_folder(process_library)?;
    let source = SourceRoot::open(process_library).map_err(|err| err.to_string())?;
    source
        .refuse_inside(&folder)
        .map_err(|err| err.to_string())?;
    Ok(folder.join(ALBUMS))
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
            return Err(format!("unknown album field {key}"));
        }
    }
    Ok(map)
}

fn list_args(arguments: &Value) -> Result<(Option<String>, usize, Option<String>), String> {
    let map = object(arguments, &["cursor", "limit", "id"])?;
    let cursor = match map.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        Some(Value::String(_)) => return Err("cursor must not be empty".to_string()),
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
    let id = optional_text(map, "id")?;
    Ok((cursor, limit, id))
}

fn optional_text(
    map: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Err(format!("{key} must not be empty")),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn required_text(map: &serde_json::Map<String, Value>, key: &str) -> Result<String, String> {
    optional_text(map, key)?.ok_or_else(|| format!("missing {key}"))
}

fn required_name(map: &serde_json::Map<String, Value>) -> Result<String, String> {
    let name = required_text(map, "name")?;
    if name.chars().any(|ch| ch.is_control()) {
        return Err("name must not contain control characters".to_string());
    }
    Ok(name)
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
