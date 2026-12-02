// SPDX-License-Identifier: Apache-2.0

//! Duplicate groups by SHA-256. The index lives in the data folder.
//!
//! Refresh rewrites that index. It does not unlink a source or a stored file.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;

use albumen_ingest::dest;
use serde_json::{json, Value};

use crate::import::{self, PROVENANCE};

const INDEX: &str = "duplicates.json";

/// Page of hashes that have more than one stored path or provenance row.
///
/// Reads the index when it exists. Otherwise groups the provenance log in
/// memory and writes nothing.
pub fn duplicates(
    process_library: &Path,
    cursor: Option<&str>,
    limit: usize,
) -> Result<Value, String> {
    let folder = import::data_folder(process_library)?;
    let index = folder.join(INDEX);
    let (groups, indexed) = if index.is_file() {
        (read_index(&index)?, true)
    } else {
        let rows = import::load_rows(&folder.join(PROVENANCE))?;
        (group_rows(&rows), false)
    };
    let start = match cursor {
        Some(cursor) => groups
            .iter()
            .position(|group| group["sha256"].as_str() == Some(cursor))
            .map(|index| index + 1)
            .unwrap_or(0),
        None => 0,
    };
    let page: Vec<_> = groups.iter().skip(start).take(limit).cloned().collect();
    let next = if start + page.len() < groups.len() {
        page.last()
            .and_then(|group| group["sha256"].as_str())
            .map(str::to_string)
    } else {
        None
    };
    Ok(json!({
        "indexed": indexed,
        "groups": page,
        "next_cursor": next,
    }))
}

/// Rewrite the duplicate index in the data folder.
///
/// Without `apply`, return the counts and write nothing.
pub fn refresh(process_library: &Path, apply: bool) -> Result<Value, String> {
    let folder = import::data_folder(process_library)?;
    let rows = import::load_rows(&folder.join(PROVENANCE))?;
    let groups = group_rows(&rows);
    let items = distinct_hashes(&rows);
    let index = folder.join(INDEX);
    if !apply {
        return Ok(json!({
            "dry_run": true,
            "applied": false,
            "items": items,
            "groups": groups.len(),
            "index": index.display().to_string(),
        }));
    }
    let mut body =
        serde_json::to_vec_pretty(&json!({"groups": groups})).map_err(|err| err.to_string())?;
    body.push(b'\n');
    replace_file(&index, &body)?;
    Ok(json!({
        "dry_run": false,
        "applied": true,
        "items": items,
        "groups": groups.len(),
        "index": index.display().to_string(),
    }))
}

fn distinct_hashes(rows: &[Value]) -> usize {
    let mut hashes = HashSet::new();
    for row in rows {
        if let Some(hash) = row["sha256"].as_str() {
            hashes.insert(hash.to_string());
        }
    }
    hashes.len()
}

fn group_rows(rows: &[Value]) -> Vec<Value> {
    let mut order = Vec::new();
    let mut grouped: HashMap<String, Vec<&Value>> = HashMap::new();
    for row in rows {
        let Some(hash) = row["sha256"].as_str() else {
            continue;
        };
        if !grouped.contains_key(hash) {
            order.push(hash.to_string());
        }
        grouped.entry(hash.to_string()).or_default().push(row);
    }
    let mut groups = Vec::new();
    for hash in order {
        let members = &grouped[&hash];
        let mut paths = Vec::new();
        let mut sources = Vec::new();
        for row in members {
            if let Some(path) = row["stored_path"].as_str() {
                if !paths.iter().any(|kept: &String| kept == path) {
                    paths.push(path.to_string());
                }
            }
            sources.push(json!({
                "kind": row["kind"],
                "album": row["album"],
                "contributor": row["contributor"],
                "original_path": row["original_path"],
            }));
        }
        if paths.len() > 1 || sources.len() > 1 {
            groups.push(json!({
                "sha256": hash,
                "paths": paths,
                "sources": sources,
            }));
        }
    }
    groups.sort_by(|left, right| left["sha256"].as_str().cmp(&right["sha256"].as_str()));
    groups
}

fn read_index(path: &Path) -> Result<Vec<Value>, String> {
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    value
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| "duplicates index has no groups".to_string())
}

fn replace_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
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
        file.write_all(bytes).map_err(|err| err.to_string())?;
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
