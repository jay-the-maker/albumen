// SPDX-License-Identifier: Apache-2.0

//! Local video transcript sidecars stored only in Albumen's data folder.
//!
//! Layout under `<ALBUMEN_HOME>/transcripts/`:
//! - `by-sha/<hh>/<sha256>.json`: content-addressed transcript sidecar keyed by
//!   full SHA-256 fingerprint of the video bytes.
//! - `libraries/<library-key>.json`: per-library relative path -> fingerprint
//!   and searchable transcript summary.
//!
//! Nothing here writes inside the user's photo folders. All filesystem writes
//! go through `albumen_ingest::dest`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use albumen_ingest::dest;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::library_file::relative_rejected;
use crate::library_scan::library_key;

/// Pluggable local transcription engine interface.
///
/// On macOS, the native app uses Apple's built-in on-device Speech framework
/// and writes the same sidecar format under `<ALBUMEN_HOME>/transcripts/`.
/// A future Linux/NAS engine (such as `whisper.cpp`) can implement this trait
/// without changing storage, LAN sync, or iPhone search.
pub trait TranscriptionEngine: Send + Sync {
    fn engine_id(&self) -> &str;
    fn engine_version(&self) -> &str;
    fn is_available(&self) -> bool;
    fn transcribe(
        &self,
        video_path: &Path,
        language_hint: Option<&str>,
    ) -> Result<TranscriptionOutput, String>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptionOutput {
    pub text: String,
    pub segments: Vec<TranscriptSegment>,
    pub language: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptSegment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptRecord {
    pub v: u32,
    pub fingerprint: String,
    pub status: String,
    pub text: String,
    pub segments: Vec<TranscriptSegment>,
    pub language: String,
    pub engine: String,
    pub engine_version: String,
    pub updated_at_ms: u64,
    pub attempts: u32,
    pub next_retry_at_ms: u64,
    pub last_error: Option<String>,
    pub content_sha256: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LibraryTranscriptEntry {
    pub fingerprint: String,
    pub size: u64,
    pub mtime_ms: i64,
    pub status: String,
    pub text: String,
    pub segments: Vec<TranscriptSegment>,
    pub language: String,
    pub updated_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LibraryTranscriptIndex {
    pub v: u32,
    pub items: BTreeMap<String, LibraryTranscriptEntry>,
}

#[derive(Debug)]
pub enum TranscriptError {
    InsideLibrary,
    InvalidFingerprint,
    Store,
}

impl TranscriptSegment {
    fn to_json(&self) -> Value {
        json!({
            "start": self.start,
            "end": self.end,
            "text": self.text,
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let start = value.get("start").and_then(Value::as_f64)?;
        let end = value.get("end").and_then(Value::as_f64)?;
        let text = value.get("text").and_then(Value::as_str)?.to_string();
        Some(Self { start, end, text })
    }
}

fn segments_to_json(segments: &[TranscriptSegment]) -> Value {
    Value::Array(segments.iter().map(TranscriptSegment::to_json).collect())
}

fn segments_from_json(value: Option<&Value>) -> Vec<TranscriptSegment> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(TranscriptSegment::from_json)
        .collect()
}

impl TranscriptRecord {
    fn to_json(&self) -> Value {
        json!({
            "v": self.v,
            "fingerprint": self.fingerprint,
            "status": self.status,
            "text": self.text,
            "segments": segments_to_json(&self.segments),
            "language": self.language,
            "engine": self.engine,
            "engine_version": self.engine_version,
            "updated_at_ms": self.updated_at_ms,
            "attempts": self.attempts,
            "next_retry_at_ms": self.next_retry_at_ms,
            "last_error": self.last_error,
            "content_sha256": self.content_sha256,
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let v = value.get("v").and_then(Value::as_u64)? as u32;
        let fingerprint = value
            .get("fingerprint")
            .and_then(Value::as_str)?
            .to_string();
        let status = value.get("status").and_then(Value::as_str)?.to_string();
        let text = value.get("text").and_then(Value::as_str)?.to_string();
        let segments = segments_from_json(value.get("segments"));
        let language = value.get("language").and_then(Value::as_str)?.to_string();
        let engine = value.get("engine").and_then(Value::as_str)?.to_string();
        let engine_version = value
            .get("engine_version")
            .and_then(Value::as_str)?
            .to_string();
        let updated_at_ms = value.get("updated_at_ms").and_then(Value::as_u64)?;
        let attempts = value.get("attempts").and_then(Value::as_u64).unwrap_or(0) as u32;
        let next_retry_at_ms = value
            .get("next_retry_at_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let last_error = value
            .get("last_error")
            .and_then(Value::as_str)
            .map(String::from);
        let content_sha256 = value
            .get("content_sha256")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Some(Self {
            v,
            fingerprint,
            status,
            text,
            segments,
            language,
            engine,
            engine_version,
            updated_at_ms,
            attempts,
            next_retry_at_ms,
            last_error,
            content_sha256,
        })
    }
}

impl LibraryTranscriptEntry {
    fn to_json(&self) -> Value {
        json!({
            "fingerprint": self.fingerprint,
            "size": self.size,
            "mtime_ms": self.mtime_ms,
            "status": self.status,
            "text": self.text,
            "segments": segments_to_json(&self.segments),
            "language": self.language,
            "updated_at_ms": self.updated_at_ms,
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let fingerprint = value
            .get("fingerprint")
            .and_then(Value::as_str)?
            .to_string();
        let size = value.get("size").and_then(Value::as_u64).unwrap_or(0);
        let mtime_ms = value.get("mtime_ms").and_then(Value::as_i64).unwrap_or(0);
        let status = value.get("status").and_then(Value::as_str)?.to_string();
        let text = value
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let segments = segments_from_json(value.get("segments"));
        let language = value
            .get("language")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let updated_at_ms = value
            .get("updated_at_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        Some(Self {
            fingerprint,
            size,
            mtime_ms,
            status,
            text,
            segments,
            language,
            updated_at_ms,
        })
    }
}

impl LibraryTranscriptIndex {
    fn to_json(&self) -> Value {
        let mut map = Map::new();
        for (path, entry) in &self.items {
            map.insert(path.clone(), entry.to_json());
        }
        json!({
            "v": self.v,
            "items": Value::Object(map),
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let v = value.get("v").and_then(Value::as_u64)? as u32;
        if v != 1 {
            return None;
        }
        let obj = value.get("items").and_then(Value::as_object)?;
        let mut items = BTreeMap::new();
        for (path, entry_val) in obj {
            if let Some(entry) = LibraryTranscriptEntry::from_json(entry_val) {
                items.insert(path.clone(), entry);
            }
        }
        Some(Self { v, items })
    }
}

/// Canonical integrity digest shared with the Swift client.
/// Timestamps are rounded to integer milliseconds so Rust and Swift match byte-for-byte.
pub fn compute_content_sha256(record: &TranscriptRecord) -> String {
    let mut canonical = format!(
        "{}|{}|{}|{}|{}|{}|{}",
        record.fingerprint,
        record.status,
        record.language,
        record.engine,
        record.engine_version,
        record.text,
        record.segments.len()
    );
    for seg in &record.segments {
        let start_ms = (seg.start * 1000.0).round() as i64;
        let end_ms = (seg.end * 1000.0).round() as i64;
        canonical.push('\n');
        canonical.push_str(&format!("{start_ms}:{end_ms}:{}", seg.text));
    }
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

pub fn valid_fingerprint(fingerprint: &str) -> bool {
    fingerprint.len() == 64
        && fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_record_valid(record: &TranscriptRecord, expected_fingerprint: &str) -> bool {
    if record.v != 1 {
        return false;
    }
    if !valid_fingerprint(expected_fingerprint) || record.fingerprint != expected_fingerprint {
        return false;
    }
    if !matches!(record.status.as_str(), "ready" | "no_speech" | "failed") {
        return false;
    }
    if record.content_sha256.is_empty() {
        return false;
    }
    record.content_sha256 == compute_content_sha256(record)
}

fn transcripts_root(home: &Path, library: &Path) -> Result<PathBuf, TranscriptError> {
    if home_is_inside_library(home, library) {
        return Err(TranscriptError::InsideLibrary);
    }
    Ok(home.join("transcripts"))
}

fn resolve_path_for_prefix(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let mut missing = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        missing.push(name.to_os_string());
        match cur.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => {
                if let Ok(mut canon) = fs::canonicalize(parent) {
                    for part in missing.into_iter().rev() {
                        canon.push(part);
                    }
                    return canon;
                }
                cur = parent;
            }
            _ => break,
        }
    }
    path.to_path_buf()
}

fn home_is_inside_library(home: &Path, library: &Path) -> bool {
    let lib = resolve_path_for_prefix(library);
    let dat = resolve_path_for_prefix(home);
    dat == lib || dat.starts_with(&lib)
}

pub fn sidecar_path(
    home: &Path,
    library: &Path,
    fingerprint: &str,
) -> Result<PathBuf, TranscriptError> {
    if !valid_fingerprint(fingerprint) {
        return Err(TranscriptError::InvalidFingerprint);
    }
    let root = transcripts_root(home, library)?;
    let prefix = &fingerprint[..2];
    Ok(root
        .join("by-sha")
        .join(prefix)
        .join(format!("{fingerprint}.json")))
}

pub fn library_index_path(home: &Path, library: &Path) -> Result<PathBuf, TranscriptError> {
    let root = transcripts_root(home, library)?;
    Ok(root
        .join("libraries")
        .join(format!("{}.json", library_key(library))))
}

pub fn load_sidecar(
    home: &Path,
    library: &Path,
    fingerprint: &str,
) -> Result<Option<TranscriptRecord>, TranscriptError> {
    let path = sidecar_path(home, library, fingerprint)?;
    if !path.is_file() {
        return Ok(None);
    }
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Ok(None);
    };
    let Some(record) = TranscriptRecord::from_json(&value) else {
        return Ok(None);
    };
    if !is_record_valid(&record, fingerprint) {
        return Ok(None);
    }
    Ok(Some(record))
}

pub fn save_sidecar(
    home: &Path,
    library: &Path,
    record: &TranscriptRecord,
) -> Result<PathBuf, TranscriptError> {
    let path = sidecar_path(home, library, &record.fingerprint)?;
    let mut stamped = record.clone();
    stamped.v = 1;
    stamped.content_sha256 = compute_content_sha256(&stamped);
    write_json_atomic(&path, &stamped.to_json())?;
    Ok(path)
}

pub fn load_library_index(
    home: &Path,
    library: &Path,
) -> Result<LibraryTranscriptIndex, TranscriptError> {
    let path = library_index_path(home, library)?;
    if !path.is_file() {
        return Ok(LibraryTranscriptIndex {
            v: 1,
            items: BTreeMap::new(),
        });
    }
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(LibraryTranscriptIndex {
            v: 1,
            items: BTreeMap::new(),
        });
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Ok(LibraryTranscriptIndex {
            v: 1,
            items: BTreeMap::new(),
        });
    };
    Ok(
        LibraryTranscriptIndex::from_json(&value).unwrap_or(LibraryTranscriptIndex {
            v: 1,
            items: BTreeMap::new(),
        }),
    )
}

pub fn save_library_index(
    home: &Path,
    library: &Path,
    index: &LibraryTranscriptIndex,
) -> Result<PathBuf, TranscriptError> {
    let path = library_index_path(home, library)?;
    write_json_atomic(&path, &index.to_json())?;
    Ok(path)
}

/// List ready transcripts for a library, optionally filtered by a phrase query.
pub fn list(home: &Path, library: &Path, query: Option<&str>) -> Result<Value, TranscriptError> {
    let index = load_library_index(home, library)?;
    let terms: Vec<String> = query
        .unwrap_or("")
        .split_whitespace()
        .map(|s| s.to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut out = Vec::new();
    for (rel_path, entry) in &index.items {
        if relative_rejected(rel_path) || !valid_fingerprint(&entry.fingerprint) {
            continue;
        }
        let sidecar_file = sidecar_path(home, library, &entry.fingerprint)?;
        let (status, text, segments, language) = if sidecar_file.is_file() {
            match load_sidecar(home, library, &entry.fingerprint)? {
                Some(rec) => (rec.status, rec.text, rec.segments, rec.language),
                None => continue,
            }
        } else {
            (
                entry.status.clone(),
                entry.text.clone(),
                entry.segments.clone(),
                entry.language.clone(),
            )
        };

        if status != "ready" || text.trim().is_empty() {
            continue;
        }
        let mut segments = segments;
        fill_missing_segments(&status, &text, &mut segments);
        if !terms.is_empty() {
            let lower = text.to_lowercase();
            if !terms.iter().all(|term| lower.contains(term)) {
                continue;
            }
        }
        out.push(json!({
            "path": rel_path,
            "fingerprint": entry.fingerprint,
            "text": text,
            "segments": segments_to_json(&segments),
            "language": language,
        }));
    }

    Ok(json!({
        "v": 1,
        "items": out,
    }))
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<(), TranscriptError> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|_| TranscriptError::Store)?;
    bytes.push(b'\n');
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|_| TranscriptError::Store)?;
        }
    }
    let name = path
        .file_name()
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_else(|| "transcript.json".to_string());
    let partial = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let write = (|| -> Result<(), ()> {
        let mut file = dest::create_file(&partial).map_err(|_| ())?;
        file.write_all(&bytes).map_err(|_| ())?;
        file.sync_all().map_err(|_| ())?;
        dest::rename(&partial, path).map_err(|_| ())?;
        Ok(())
    })();
    if write.is_err() {
        dest::remove_file_best_effort(&partial);
        return Err(TranscriptError::Store);
    }
    Ok(())
}


/// Gives a ready transcript that has text but no timed segments one segment
/// covering the whole text from the start. Returns true when it changed.
/// Transcripts written by earlier versions always carried segments, so this
/// only repairs records that stored plain text. Running it again changes nothing.
fn fill_missing_segments(status: &str, text: &str, segments: &mut Vec<TranscriptSegment>) -> bool {
    if status != "ready" || !segments.is_empty() || text.trim().is_empty() {
        return false;
    }
    segments.push(TranscriptSegment {
        start: 0.0,
        end: 0.0,
        text: text.trim().to_string(),
    });
    true
}

/// Adds segment times to stored transcripts that have none, in the sidecars
/// and the per-library index under `<home>/transcripts/`. Idempotent: a second
/// run rewrites nothing. Returns how many records were updated.
pub fn migrate_segments(home: &Path, library: &Path) -> Result<usize, TranscriptError> {
    let root = transcripts_root(home, library)?;
    let mut changed = 0;
    let by_sha = root.join("by-sha");
    if let Ok(shards) = fs::read_dir(&by_sha) {
        for shard in shards.flatten() {
            let Ok(files) = fs::read_dir(shard.path()) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().is_none_or(|ext| ext != "json") {
                    continue;
                }
                let Some(fingerprint) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !valid_fingerprint(fingerprint) {
                    continue;
                }
                let Ok(text) = fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(value) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                let Some(mut record) = TranscriptRecord::from_json(&value) else {
                    continue;
                };
                if !is_record_valid(&record, fingerprint) {
                    continue;
                }
                if fill_missing_segments(&record.status, &record.text, &mut record.segments) {
                    record.content_sha256 = compute_content_sha256(&record);
                    write_json_atomic(&path, &record.to_json())?;
                    changed += 1;
                }
            }
        }
    }
    let index_path = library_index_path(home, library)?;
    if index_path.is_file() {
        let mut index = load_library_index(home, library)?;
        let mut index_changed = false;
        for entry in index.items.values_mut() {
            if fill_missing_segments(&entry.status, &entry.text, &mut entry.segments) {
                index_changed = true;
                changed += 1;
            }
        }
        if index_changed {
            write_json_atomic(&index_path, &index.to_json())?;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn sample_fingerprint(byte: u8) -> String {
        format!("{byte:02x}").repeat(32)
    }

    fn sample_record(fp: &str, status: &str, text: &str) -> TranscriptRecord {
        TranscriptRecord {
            v: 1,
            fingerprint: fp.to_string(),
            status: status.to_string(),
            text: text.to_string(),
            segments: vec![TranscriptSegment {
                start: 0.25,
                end: 1.75,
                text: text.to_string(),
            }],
            language: "en_US".to_string(),
            engine: "apple-speech-analyzer".to_string(),
            engine_version: "1".to_string(),
            updated_at_ms: 1_766_970_000_000,
            attempts: 1,
            next_retry_at_ms: 0,
            last_error: None,
            content_sha256: String::new(),
        }
    }

    #[test]
    fn saves_and_lists_transcript_and_matches_phrase() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("data");
        let library = dir.path().join("library");
        fs::create_dir_all(&library).unwrap();

        let fp = sample_fingerprint(0xab);
        let rec = sample_record(&fp, "ready", "The orange kayak crossed the quiet river.");
        save_sidecar(&home, &library, &rec).unwrap();

        let mut items = BTreeMap::new();
        items.insert(
            "2026/05/kayak.mp4".to_string(),
            LibraryTranscriptEntry {
                fingerprint: fp.clone(),
                size: 1234,
                mtime_ms: 5678,
                status: "ready".to_string(),
                text: rec.text.clone(),
                segments: rec.segments.clone(),
                language: "en_US".to_string(),
                updated_at_ms: rec.updated_at_ms,
            },
        );
        save_library_index(&home, &library, &LibraryTranscriptIndex { v: 1, items }).unwrap();

        let all = list(&home, &library, None).unwrap();
        assert_eq!(all["items"].as_array().unwrap().len(), 1);
        assert_eq!(all["items"][0]["path"], "2026/05/kayak.mp4");

        let matched = list(&home, &library, Some("orange kayak")).unwrap();
        assert_eq!(matched["items"].as_array().unwrap().len(), 1);

        let missed = list(&home, &library, Some("purple submarine")).unwrap();
        assert_eq!(missed["items"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn refuses_data_folder_inside_library() {
        let dir = tempdir().unwrap();
        let library = dir.path().join("library");
        let bad_home = library.join("albumen-data");
        fs::create_dir_all(&bad_home).unwrap();

        let fp = sample_fingerprint(0x11);
        let rec = sample_record(&fp, "ready", "hello");
        assert!(matches!(
            save_sidecar(&bad_home, &library, &rec),
            Err(TranscriptError::InsideLibrary)
        ));
    }

    #[test]
    fn corrupted_sidecar_is_rejected_on_load_and_list() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("data");
        let library = dir.path().join("library");
        fs::create_dir_all(&library).unwrap();

        let fp = sample_fingerprint(0xcd);
        let rec = sample_record(&fp, "ready", "original speech");
        let path = save_sidecar(&home, &library, &rec).unwrap();

        let tampered = fs::read_to_string(&path)
            .unwrap()
            .replace("original speech", "tampered speech");
        fs::write(&path, tampered).unwrap();

        assert!(load_sidecar(&home, &library, &fp).unwrap().is_none());

        let mut items = BTreeMap::new();
        items.insert(
            "clip.mp4".to_string(),
            LibraryTranscriptEntry {
                fingerprint: fp,
                size: 100,
                mtime_ms: 200,
                status: "ready".to_string(),
                text: "original speech".to_string(),
                segments: vec![],
                language: "en_US".to_string(),
                updated_at_ms: 1,
            },
        );
        save_library_index(&home, &library, &LibraryTranscriptIndex { v: 1, items }).unwrap();
        let listed = list(&home, &library, None).unwrap();
        assert_eq!(listed["items"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn no_speech_marker_is_not_returned_as_searchable_match() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("data");
        let library = dir.path().join("library");
        fs::create_dir_all(&library).unwrap();

        let fp = sample_fingerprint(0xef);
        let rec = sample_record(&fp, "no_speech", "");
        save_sidecar(&home, &library, &rec).unwrap();

        let mut items = BTreeMap::new();
        items.insert(
            "silent.mp4".to_string(),
            LibraryTranscriptEntry {
                fingerprint: fp,
                size: 100,
                mtime_ms: 200,
                status: "no_speech".to_string(),
                text: String::new(),
                segments: vec![],
                language: "en_US".to_string(),
                updated_at_ms: 1,
            },
        );
        save_library_index(&home, &library, &LibraryTranscriptIndex { v: 1, items }).unwrap();
        let listed = list(&home, &library, None).unwrap();
        assert_eq!(listed["items"].as_array().unwrap().len(), 0);
    }
}

#[cfg(test)]
mod migration_tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn plain_text_transcript_gains_a_segment_once() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("data");
        let library = dir.path().join("library");
        fs::create_dir_all(&library).unwrap();
        let fp = "c".repeat(64);
        let mut rec = TranscriptRecord {
            v: 1,
            fingerprint: fp.clone(),
            status: "ready".to_string(),
            text: "The orange kayak crossed the quiet river.".to_string(),
            segments: vec![],
            language: "en_US".to_string(),
            engine: "legacy".to_string(),
            engine_version: "0".to_string(),
            updated_at_ms: 1,
            attempts: 1,
            next_retry_at_ms: 0,
            last_error: None,
            content_sha256: String::new(),
        };
        rec.content_sha256 = compute_content_sha256(&rec);
        let path = sidecar_path(&home, &library, &fp).unwrap();
        write_json_atomic(&path, &rec.to_json()).unwrap();
        let mut items = BTreeMap::new();
        items.insert(
            "kayak.mp4".to_string(),
            LibraryTranscriptEntry {
                fingerprint: fp.clone(),
                size: 1,
                mtime_ms: 1,
                status: "ready".to_string(),
                text: rec.text.clone(),
                segments: vec![],
                language: "en_US".to_string(),
                updated_at_ms: 1,
            },
        );
        save_library_index(&home, &library, &LibraryTranscriptIndex { v: 1, items }).unwrap();

        // The API returns segment times even before the stored file is migrated.
        let listed = list(&home, &library, None).unwrap();
        assert_eq!(listed["items"][0]["segments"][0]["start"], 0.0);
        assert_eq!(
            listed["items"][0]["segments"][0]["text"],
            "The orange kayak crossed the quiet river."
        );

        assert_eq!(migrate_segments(&home, &library).unwrap(), 2);
        let loaded = load_sidecar(&home, &library, &fp).unwrap().unwrap();
        assert_eq!(loaded.segments.len(), 1);
        assert!(is_record_valid(&loaded, &fp));
        let index = load_library_index(&home, &library).unwrap();
        assert_eq!(index.items["kayak.mp4"].segments.len(), 1);

        // Idempotent: a second run rewrites nothing.
        let before = fs::read(&path).unwrap();
        assert_eq!(migrate_segments(&home, &library).unwrap(), 0);
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn timed_segments_are_left_alone() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("data");
        let library = dir.path().join("library");
        fs::create_dir_all(&library).unwrap();
        let fp = "d".repeat(64);
        let mut rec = TranscriptRecord {
            v: 1,
            fingerprint: fp.clone(),
            status: "ready".to_string(),
            text: "hello".to_string(),
            segments: vec![TranscriptSegment {
                start: 4.0,
                end: 6.0,
                text: "hello".to_string(),
            }],
            language: "en".to_string(),
            engine: "e".to_string(),
            engine_version: "1".to_string(),
            updated_at_ms: 1,
            attempts: 1,
            next_retry_at_ms: 0,
            last_error: None,
            content_sha256: String::new(),
        };
        rec.content_sha256 = compute_content_sha256(&rec);
        save_sidecar(&home, &library, &rec).unwrap();
        assert_eq!(migrate_segments(&home, &library).unwrap(), 0);
        let loaded = load_sidecar(&home, &library, &fp).unwrap().unwrap();
        assert_eq!(loaded.segments[0].start, 4.0);
    }
}
