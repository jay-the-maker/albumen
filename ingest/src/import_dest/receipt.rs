// SPDX-License-Identifier: Apache-2.0

//! Import receipts and session records. Both live in the data folder.
//!
//! A dead-session cleanup removes only a partial this process recorded, and
//! only when the name is `.{file}.albumen-partial-<hex>`. Anything else is
//! listed and left in place.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::state::{read_optional, write_atomic};
use super::{random_hex, rule, ImportDestError};
use crate::dest;

const RECEIPTS: &str = "import-receipts.jsonl";
const SESSIONS: &str = "import-sessions.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Receipt {
    pub item_id: String,
    pub device: String,
    pub destination_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub source_filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_source: Option<String>,
    pub result: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionFile {
    #[serde(default)]
    sessions: Vec<SessionRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionRecord {
    id: String,
    destination_id: String,
    state: String,
    #[serde(default)]
    partials: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    pub removed: Vec<String>,
    pub ambiguous: Vec<String>,
}

pub(crate) fn append_receipt(data_dir: &Path, receipt: &Receipt) -> Result<(), ImportDestError> {
    let line = serde_json::to_string(receipt).map_err(|err| rule(err.to_string()))?;
    dest::append_line(&data_dir.join(RECEIPTS), &line)?;
    Ok(())
}

/// A previous successful copy of this source filename and these bytes.
pub(crate) fn exact_retry(
    data_dir: &Path,
    destination_id: &str,
    source_filename: &str,
    sha256: &str,
) -> Result<Option<String>, ImportDestError> {
    find_receipt(data_dir, |receipt| {
        receipt.destination_id == destination_id
            && receipt.source_filename == source_filename
            && receipt.sha256.as_deref() == Some(sha256)
            && kept(&receipt.result)
    })
}

/// Any kept copy of these bytes in the destination, whatever the filename was.
pub(crate) fn stored_sha(
    data_dir: &Path,
    destination_id: &str,
    sha256: &str,
) -> Result<Option<String>, ImportDestError> {
    find_receipt(data_dir, |receipt| {
        receipt.destination_id == destination_id
            && receipt.sha256.as_deref() == Some(sha256)
            && kept(&receipt.result)
    })
}

fn kept(result: &str) -> bool {
    matches!(
        result,
        "stored" | "stored_suffixed" | "undated" | "already_present"
    )
}

fn find_receipt(
    data_dir: &Path,
    mut pred: impl FnMut(&Receipt) -> bool,
) -> Result<Option<String>, ImportDestError> {
    let path = data_dir.join(RECEIPTS);
    let Some(bytes) = read_optional(&path)? else {
        return Ok(None);
    };
    let text = String::from_utf8(bytes).map_err(|_| rule("import receipts are utf-8"))?;
    let mut found = None;
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let receipt: Receipt = serde_json::from_str(line).map_err(|err| {
            rule(format!(
                "import receipt line {} is unreadable: {err}",
                index + 1
            ))
        })?;
        if pred(&receipt) {
            found = receipt.relative_path;
        }
    }
    Ok(found)
}

/// Suffix already published for this item and filename stem.
///
/// A later companion of the same item uses that suffix, so a Live Photo
/// movie and its `.AAE` stay beside `stem__2` when the still took that name.
pub(crate) fn item_suffix(
    data_dir: &Path,
    destination_id: &str,
    item_id: &str,
    stem: &str,
) -> Result<u32, ImportDestError> {
    let path = data_dir.join(RECEIPTS);
    let Some(bytes) = read_optional(&path)? else {
        return Ok(1);
    };
    let text = String::from_utf8(bytes).map_err(|_| rule("import receipts are utf-8"))?;
    let mut floor = 1u32;
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let receipt: Receipt = serde_json::from_str(line).map_err(|err| {
            rule(format!(
                "import receipt line {} is unreadable: {err}",
                index + 1
            ))
        })?;
        if receipt.destination_id != destination_id
            || receipt.item_id != item_id
            || !kept(&receipt.result)
        {
            continue;
        }
        let Some(relative) = receipt.relative_path.as_deref() else {
            continue;
        };
        let name = relative.rsplit('/').next().unwrap_or(relative);
        if let Some(suffix) = suffix_number(name, stem) {
            floor = floor.max(suffix);
        }
    }
    Ok(floor)
}

fn suffix_number(filename: &str, stem: &str) -> Option<u32> {
    let stored = match filename.rsplit_once('.') {
        Some((stored, ext)) if !stored.is_empty() && !ext.is_empty() => stored,
        _ => filename,
    };
    if stored == stem {
        return Some(1);
    }
    let rest = stored.strip_prefix(stem)?.strip_prefix("__")?;
    rest.parse::<u32>().ok().filter(|suffix| *suffix >= 2)
}

pub(crate) fn open_session(
    data_dir: &Path,
    destination_id: &str,
) -> Result<String, ImportDestError> {
    let id = random_hex(16)?;
    let mut file = load_sessions(data_dir)?;
    file.sessions.push(SessionRecord {
        id: id.clone(),
        destination_id: destination_id.to_string(),
        state: "open".to_string(),
        partials: Vec::new(),
    });
    save_sessions(data_dir, &file)?;
    Ok(id)
}

pub(crate) fn remember_partial(
    data_dir: &Path,
    session_id: &str,
    relative: &str,
) -> Result<(), ImportDestError> {
    update_session(data_dir, session_id, |session| {
        session.partials.push(relative.to_string());
        Ok(())
    })
}

pub(crate) fn forget_partial(
    data_dir: &Path,
    session_id: &str,
    relative: &str,
) -> Result<(), ImportDestError> {
    update_session(data_dir, session_id, |session| {
        session.partials.retain(|path| path != relative);
        Ok(())
    })
}

/// Remove recorded partials for this session and mark it complete.
pub(crate) fn abort_session(
    data_dir: &Path,
    session_id: &str,
    destination_root: &Path,
) -> Result<(), ImportDestError> {
    let file = load_sessions(data_dir)?;
    let partials = file
        .sessions
        .iter()
        .find(|session| session.id == session_id)
        .map(|session| session.partials.clone())
        .unwrap_or_default();
    for relative in partials {
        if !is_strict_partial(file_name(&relative)) {
            continue;
        }
        if let Some(path) = safe_join(destination_root, &relative) {
            if fs::symlink_metadata(&path)
                .map(|meta| meta.is_file())
                .unwrap_or(false)
            {
                dest::remove_file(&path)?;
            }
        }
    }
    complete_session(data_dir, session_id)
}

pub(crate) fn complete_session(data_dir: &Path, session_id: &str) -> Result<(), ImportDestError> {
    update_session(data_dir, session_id, |session| {
        session.state = "complete".to_string();
        session.partials.clear();
        Ok(())
    })
}

/// Mark an open session dead so cleanup can remove the partials it recorded.
pub fn mark_session_dead(data_dir: &Path, session_id: &str) -> Result<(), ImportDestError> {
    update_session(data_dir, session_id, |session| {
        if session.state == "complete" {
            return Err(rule(format!("session {session_id} is already complete")));
        }
        session.state = "dead".to_string();
        Ok(())
    })
}

/// Remove partials recorded for dead sessions of `destination_id`.
///
/// A name that is not `.{file}.albumen-partial-<hex>`, a symlink, and a
/// partial that no dead session recorded are listed in `ambiguous` and kept.
pub fn cleanup_dead_partials(
    data_dir: &Path,
    destination_id: &str,
    destination_root: &Path,
) -> Result<CleanupReport, ImportDestError> {
    let root = fs::canonicalize(destination_root)
        .map_err(|err| crate::IngestError::io(destination_root, err))?;
    let file = load_sessions(data_dir)?;
    let mut recorded = Vec::new();
    for session in &file.sessions {
        if session.state == "dead" && session.destination_id == destination_id {
            recorded.extend(session.partials.iter().cloned());
        }
    }
    let mut removed = Vec::new();
    let mut ambiguous = Vec::new();
    for relative in &recorded {
        if !safe_relative(relative) || !is_strict_partial(file_name(relative)) {
            ambiguous.push(relative.clone());
            continue;
        }
        let Some(path) = safe_join(&root, relative) else {
            ambiguous.push(relative.clone());
            continue;
        };
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                ambiguous.push(relative.clone());
            }
            Ok(_) => {
                dest::remove_file(&path)?;
                if let Some(parent) = path.parent() {
                    dest::sync_dir(parent)?;
                }
                removed.push(relative.clone());
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(crate::IngestError::io(&path, err).into()),
        }
    }
    let mut on_disk = Vec::new();
    walk_partials(&root, &root, &mut on_disk)?;
    for relative in on_disk {
        if removed.iter().any(|done| done == &relative) {
            continue;
        }
        ambiguous.push(relative);
    }
    removed.sort();
    removed.dedup();
    ambiguous.sort();
    ambiguous.dedup();
    Ok(CleanupReport { removed, ambiguous })
}

pub(crate) fn is_strict_partial(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let Some((base, random)) = rest.rsplit_once(".albumen-partial-") else {
        return false;
    };
    !base.is_empty()
        && !base.contains('/')
        && !base.contains('\\')
        && (8..=64).contains(&random.len())
        && random.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn file_name(relative: &str) -> &str {
    relative.rsplit(['/', '\\']).next().unwrap_or(relative)
}

pub(crate) fn safe_relative(relative: &str) -> bool {
    if relative.is_empty() || relative.starts_with('/') || relative.contains('\0') {
        return false;
    }
    Path::new(relative).components().all(|component| {
        matches!(component, Component::Normal(_) | Component::CurDir)
            && !matches!(component, Component::ParentDir)
    }) && !relative
        .split(['/', '\\'])
        .any(|part| part.is_empty() || part == "..")
}

pub(crate) fn safe_join(root: &Path, relative: &str) -> Option<PathBuf> {
    if !safe_relative(relative) {
        return None;
    }
    let mut out = root.to_path_buf();
    for part in relative.split(['/', '\\']) {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        out.push(part);
    }
    Some(out)
}

fn walk_partials(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), ImportDestError> {
    let entries = fs::read_dir(dir).map_err(|err| crate::IngestError::io(dir, err))?;
    for entry in entries {
        let entry = entry.map_err(|err| crate::IngestError::io(dir, err))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| crate::IngestError::io(&path, err))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk_partials(root, &path, out)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !is_strict_partial(&name) && !name.contains("albumen-partial") {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| rule("a partial escaped the destination"))?;
        let text = relative
            .components()
            .filter_map(|component| match component {
                Component::Normal(part) => part.to_str(),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        out.push(text);
    }
    Ok(())
}

fn load_sessions(data_dir: &Path) -> Result<SessionFile, ImportDestError> {
    let Some(bytes) = read_optional(&data_dir.join(SESSIONS))? else {
        return Ok(SessionFile {
            sessions: Vec::new(),
        });
    };
    serde_json::from_slice(&bytes).map_err(|err| rule(format!("import sessions: {err}")))
}

fn save_sessions(data_dir: &Path, file: &SessionFile) -> Result<(), ImportDestError> {
    let bytes = serde_json::to_vec_pretty(file).map_err(|err| rule(err.to_string()))?;
    write_atomic(&data_dir.join(SESSIONS), &bytes)
}

fn update_session(
    data_dir: &Path,
    session_id: &str,
    change: impl FnOnce(&mut SessionRecord) -> Result<(), ImportDestError>,
) -> Result<(), ImportDestError> {
    let mut file = load_sessions(data_dir)?;
    let Some(session) = file
        .sessions
        .iter_mut()
        .find(|session| session.id == session_id)
    else {
        return Err(rule(format!("unknown import session {session_id}")));
    };
    change(session)?;
    save_sessions(data_dir, &file)
}

pub(crate) fn partial_name(filename: &str) -> Result<String, ImportDestError> {
    Ok(format!(".{filename}.albumen-partial-{}", random_hex(8)?))
}

/// True when `path` still hashes to `sha_hex`.
pub(crate) fn file_matches(path: &Path, sha_hex: &str) -> bool {
    crate::sha256_hex(path).ok().as_deref() == Some(sha_hex)
}
