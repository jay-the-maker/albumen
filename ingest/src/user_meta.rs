// SPDX-License-Identifier: Apache-2.0

//! Day-packed, device-sharded user metadata.
//!
//! Originals stay bit-exact. Ratings, tags, events, locations, notes, and
//! date corrections live in Albumen's own JSONL files:
//!
//! ```text
//! <data_dir>/meta/YYYY/YYYY-MM-DD.<device_id>.jsonl
//! <data_dir>/meta/_undated.<device_id>.jsonl
//! <data_dir>/meta/rules.<device_id>.jsonl
//! ```
//!
//! An archive Albumen manages mirrors the same names under
//! `<archive>/_albumen/meta/`. Albumen never writes these files into a
//! photo folder. The JSONL shards are the source of truth: wiping every
//! index loses nothing, because [`UserMetaStore::rebuild_from_shards`]
//! rebuilds the merged view from those files.
//!
//! Effective metadata follows one precedence chain: a user override (a
//! per-photo record or a matching bulk rule; the later
//! `(timestamp_utc, device_id)` wins per field), then embedded file
//! metadata, then a folder or filename hint only when the user has opted
//! in. A hint never silently overrides a valid embedded date.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::day_layout::{self, parse_date_name, UNDATED};
use crate::dest;
use crate::error::IngestError;
use crate::source::SourceRoot;

/// Schema version written on every record.
pub const SCHEMA_VERSION: u32 = 1;

const META_DIR: &str = "meta";
const ALBUMEN_DIR: &str = "_albumen";
const RULES_PREFIX: &str = "rules.";
const JSONL_EXT: &str = ".jsonl";

/// Where an effective capture date came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveDateSource {
    /// A per-photo record or a matching bulk rule.
    UserOverride,
    /// EXIF `DateTimeOriginal` / `CreateDate`, or a QuickTime creation date.
    Embedded,
    /// A folder or filename hint, used only after the user opted in.
    FolderHint,
    /// No date is known.
    None,
}

impl EffectiveDateSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserOverride => "user",
            Self::Embedded => "embedded",
            Self::FolderHint => "folder_hint",
            Self::None => "none",
        }
    }
}

/// One per-photo override, keyed by the original's SHA-256.
///
/// A field that is `None` is left unchanged by this record. A name listed
/// in `cleared` is removed, so clearing a rating merges the same way as
/// setting one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoOverrideRecord {
    #[serde(default = "default_schema")]
    pub schema_version: u32,
    #[serde(default = "kind_photo")]
    pub kind: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared: Vec<String>,
    pub timestamp_utc: String,
    pub device_id: String,
}

/// One rule-level override. A bulk correction is one rule, not one record
/// per photo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkRuleRecord {
    #[serde(default = "default_schema")]
    pub schema_version: u32,
    #[serde(default = "kind_rule")]
    pub kind: String,
    pub rule_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_folder_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256s: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_offset_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared: Vec<String>,
    pub timestamp_utc: String,
    pub device_id: String,
}

fn default_schema() -> u32 {
    SCHEMA_VERSION
}

fn kind_photo() -> String {
    "photo".to_string()
}

fn kind_rule() -> String {
    "rule".to_string()
}

impl PhotoOverrideRecord {
    pub fn new(
        sha256: impl Into<String>,
        timestamp_utc: impl Into<String>,
        device_id: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            kind: kind_photo(),
            sha256: sha256.into(),
            capture_date: None,
            rating: None,
            tags: None,
            event: None,
            location: None,
            note: None,
            cleared: Vec::new(),
            timestamp_utc: timestamp_utc.into(),
            device_id: device_id.into(),
        }
    }
}

impl BulkRuleRecord {
    pub fn new(
        rule_id: impl Into<String>,
        timestamp_utc: impl Into<String>,
        device_id: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            kind: kind_rule(),
            rule_id: rule_id.into(),
            source_folder_prefix: None,
            relative_folder: None,
            camera_model: None,
            filename_pattern: None,
            camera_serial: None,
            sha256s: None,
            capture_date: None,
            year: None,
            clock_offset_secs: None,
            event: None,
            tags: None,
            cleared: Vec::new(),
            timestamp_utc: timestamp_utc.into(),
            device_id: device_id.into(),
        }
    }
}

/// Embedded clocks and other fields read from the original. The original
/// is never written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmbeddedMetadata {
    pub capture_date: Option<String>,
    pub rating: Option<u8>,
    pub tags: Vec<String>,
    pub event: Option<String>,
    pub location: Option<String>,
    pub note: Option<String>,
}

/// Optional folder or filename hint. Used only when the user opted in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderHint {
    pub capture_date: Option<String>,
}

/// Identity of one original, used to match bulk rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhotoIdentity {
    pub sha256: String,
    pub source_folder: Option<String>,
    pub relative_folder: Option<String>,
    pub camera_model: Option<String>,
    pub camera_serial: Option<String>,
    pub filename: Option<String>,
}

/// Inputs to [`resolve_effective_metadata`].
#[derive(Debug, Clone)]
pub struct ResolveRequest<'a> {
    pub identity: &'a PhotoIdentity,
    pub embedded: &'a EmbeddedMetadata,
    pub folder_hint: Option<&'a FolderHint>,
    /// When false, a folder or filename hint is ignored even if present.
    pub allow_folder_hint: bool,
}

/// The metadata Albumen shows, files, and exports for one original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveMetadata {
    pub sha256: String,
    pub capture_date: Option<String>,
    pub date_source: EffectiveDateSource,
    pub rating: Option<u8>,
    pub tags: Vec<String>,
    pub event: Option<String>,
    pub location: Option<String>,
    pub note: Option<String>,
}

/// Merged view of every JSONL shard. Rebuilds from the files; never the
/// only copy of a caption or a date.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserMetaIndex {
    photos: BTreeMap<String, Vec<PhotoOverrideRecord>>,
    rules: BTreeMap<String, Vec<BulkRuleRecord>>,
}

impl UserMetaIndex {
    pub fn photo_records(&self, sha256: &str) -> &[PhotoOverrideRecord] {
        self.photos.get(sha256).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn rule_records(&self, rule_id: &str) -> &[BulkRuleRecord] {
        self.rules.get(rule_id).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn photo_count(&self) -> usize {
        self.photos.len()
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }
}

/// Append-only writer for one device's shards under a metadata root.
#[derive(Debug, Clone)]
pub struct UserMetaStore {
    meta_root: PathBuf,
    device_id: String,
}

impl UserMetaStore {
    /// Open `<data_dir>/meta` for `device_id`. When `photo_folder` is set,
    /// a data folder that resolves inside that photo folder is refused.
    pub fn for_data_dir(
        data_dir: &Path,
        device_id: &str,
        photo_folder: Option<&Path>,
    ) -> Result<Self, IngestError> {
        validate_device_id(device_id)?;
        let meta_root = data_meta_root(data_dir);
        refuse_photo_folder_writes(data_dir, &meta_root, photo_folder)?;
        Ok(Self {
            meta_root,
            device_id: device_id.to_string(),
        })
    }

    /// Open `<archive>/_albumen/meta` for an archive Albumen manages.
    pub fn for_archive(archive: &Path, device_id: &str) -> Result<Self, IngestError> {
        validate_device_id(device_id)?;
        Ok(Self {
            meta_root: archive_meta_root(archive),
            device_id: device_id.to_string(),
        })
    }

    /// Open an explicit metadata root. The path must end in `meta` and sit
    /// under a data folder or under `_albumen`. A root inside
    /// `photo_folder` is refused.
    pub fn open(
        meta_root: &Path,
        device_id: &str,
        photo_folder: Option<&Path>,
    ) -> Result<Self, IngestError> {
        validate_device_id(device_id)?;
        validate_meta_root_layout(meta_root)?;
        refuse_photo_folder_writes(meta_root, meta_root, photo_folder)?;
        Ok(Self {
            meta_root: meta_root.to_path_buf(),
            device_id: device_id.to_string(),
        })
    }

    pub fn meta_root(&self) -> &Path {
        &self.meta_root
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Append a per-photo record to the shard for `effective_day`.
    ///
    /// `effective_day` is the photo's effective day when the record is
    /// written. A later date correction does not move older records; the
    /// rebuild joins by SHA-256.
    pub fn append_photo(
        &self,
        mut record: PhotoOverrideRecord,
        effective_day: Option<(i64, u32, u32)>,
    ) -> Result<PathBuf, IngestError> {
        record.schema_version = SCHEMA_VERSION;
        record.kind = kind_photo();
        record.device_id = self.device_id.clone();
        validate_sha256(&record.sha256)?;
        validate_timestamp(&record.timestamp_utc)?;
        if let Some(rating) = record.rating {
            validate_rating(rating)?;
        }
        if let Some(date) = &record.capture_date {
            validate_capture_date(date)?;
        }
        let path = photo_shard_path(&self.meta_root, effective_day, &self.device_id);
        write_jsonl_line(&path, &record)?;
        Ok(path)
    }

    /// Append a bulk rule to `rules.<device_id>.jsonl`.
    pub fn append_rule(&self, mut record: BulkRuleRecord) -> Result<PathBuf, IngestError> {
        record.schema_version = SCHEMA_VERSION;
        record.kind = kind_rule();
        record.device_id = self.device_id.clone();
        if record.rule_id.trim().is_empty() {
            return Err(store_err("rule_id", "rule id must not be empty"));
        }
        validate_timestamp(&record.timestamp_utc)?;
        if let Some(date) = &record.capture_date {
            validate_capture_date(date)?;
        }
        if let Some(year) = record.year {
            if !(1..=9999).contains(&year) {
                return Err(store_err(
                    year.to_string(),
                    "year must be between 0001 and 9999",
                ));
            }
        }
        if !rule_has_scope(&record) {
            return Err(store_err(
                &record.rule_id,
                "a bulk rule must name a folder, camera, filename, or SHA-256 scope",
            ));
        }
        let path = rules_shard_path(&self.meta_root, &self.device_id);
        write_jsonl_line(&path, &record)?;
        Ok(path)
    }

    /// Rebuild the merged index from every `*.jsonl` shard under `meta_root`.
    ///
    /// Shard files are read in sorted path order. Merge is per field by
    /// `(timestamp_utc, device_id)`, so the result is the same whatever
    /// order the files arrived in. A truncated or corrupt trailing line is
    /// skipped.
    pub fn rebuild_from_shards(meta_root: &Path) -> Result<UserMetaIndex, IngestError> {
        rebuild_from_shard_paths(meta_root, None)
    }

    /// Rebuild from an explicit list of shard files. Used to prove that
    /// merge order does not change the result.
    pub fn rebuild_from_shard_files(
        meta_root: &Path,
        files: &[PathBuf],
    ) -> Result<UserMetaIndex, IngestError> {
        rebuild_from_shard_paths(meta_root, Some(files))
    }

    pub fn resolve(
        &self,
        index: &UserMetaIndex,
        request: &ResolveRequest<'_>,
    ) -> EffectiveMetadata {
        resolve_effective_metadata(index, request)
    }
}

/// `<data_dir>/meta`.
pub fn data_meta_root(data_dir: &Path) -> PathBuf {
    data_dir.join(META_DIR)
}

/// `<archive>/_albumen/meta`.
pub fn archive_meta_root(archive: &Path) -> PathBuf {
    archive.join(ALBUMEN_DIR).join(META_DIR)
}

/// Per-photo shard path for one day and device.
pub fn photo_shard_path(
    meta_root: &Path,
    day: Option<(i64, u32, u32)>,
    device_id: &str,
) -> PathBuf {
    match day {
        Some((year, month, date)) => meta_root.join(day_layout::year_name(year)).join(format!(
            "{}.{device_id}{JSONL_EXT}",
            day_layout::date_name(year, month, date)
        )),
        None => meta_root.join(format!("{UNDATED}.{device_id}{JSONL_EXT}")),
    }
}

/// Rule shard path for one device.
pub fn rules_shard_path(meta_root: &Path, device_id: &str) -> PathBuf {
    meta_root.join(format!("{RULES_PREFIX}{device_id}{JSONL_EXT}"))
}

/// Effective metadata: user override, then embedded, then an opted-in hint.
pub fn resolve_effective_metadata(
    index: &UserMetaIndex,
    request: &ResolveRequest<'_>,
) -> EffectiveMetadata {
    let sha = request.identity.sha256.as_str();
    let mut winners = FieldWinners::default();

    if let Some(records) = index.photos.get(sha) {
        for record in records {
            winners.apply_photo(record);
        }
    }
    for records in index.rules.values() {
        for rule in records {
            if rule_matches(rule, request.identity) {
                winners.apply_rule(rule, request.embedded.capture_date.as_deref());
            }
        }
    }

    let (capture_date, date_source) = resolve_date(request, &winners);
    EffectiveMetadata {
        sha256: sha.to_string(),
        capture_date,
        date_source,
        rating: winners
            .rating
            .as_ref()
            .and_then(|w| w.value)
            .or(request.embedded.rating),
        tags: winners
            .tags
            .as_ref()
            .and_then(|w| w.value.clone())
            .unwrap_or_else(|| request.embedded.tags.clone()),
        event: winners
            .event
            .as_ref()
            .and_then(|w| w.value.clone())
            .or_else(|| request.embedded.event.clone()),
        location: winners
            .location
            .as_ref()
            .and_then(|w| w.value.clone())
            .or_else(|| request.embedded.location.clone()),
        note: winners
            .note
            .as_ref()
            .and_then(|w| w.value.clone())
            .or_else(|| request.embedded.note.clone()),
    }
}

/// Render a standard Adobe XMP sidecar for export, share, or an opt-in
/// per-file write. The original's bytes are not part of this document.
pub fn render_xmp_sidecar(effective: &EffectiveMetadata) -> String {
    let mut attrs = String::new();
    if let Some(date) = &effective.capture_date {
        attrs.push_str(&format!("\n    xmp:CreateDate=\"{}\"", xml_escape(date)));
    }
    if let Some(rating) = effective.rating {
        attrs.push_str(&format!("\n    xmp:Rating=\"{rating}\""));
    }
    let mut body = String::new();
    if !effective.tags.is_empty() {
        body.push_str("\n    <dc:subject>\n     <rdf:Bag>\n");
        for tag in &effective.tags {
            body.push_str(&format!("      <rdf:li>{}</rdf:li>\n", xml_escape(tag)));
        }
        body.push_str("     </rdf:Bag>\n    </dc:subject>");
    }
    if let Some(note) = &effective.note {
        body.push_str(&format!(
            "\n    <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>",
            xml_escape(note)
        ));
    }
    if let Some(event) = &effective.event {
        body.push_str(&format!(
            "\n    <albumen:Event>{}</albumen:Event>",
            xml_escape(event)
        ));
    }
    if let Some(location) = &effective.location {
        body.push_str(&format!(
            "\n    <albumen:Location>{}</albumen:Location>",
            xml_escape(location)
        ));
    }
    body.push_str(&format!(
        "\n    <albumen:OriginalHash>{}</albumen:OriginalHash>",
        xml_escape(&effective.sha256)
    ));
    body.push_str(&format!(
        "\n    <albumen:DateSource>{}</albumen:DateSource>",
        xml_escape(effective.date_source.as_str())
    ));
    format!(
        "<?xpacket begin=\"\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
         <rdf:Description rdf:about=\"\"\n\
         xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n\
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
         xmlns:albumen=\"https://albumen.dev/ns/1.0/\"{attrs}>{body}\n\
         </rdf:Description>\n\
         </rdf:RDF>\n\
         </x:xmpmeta>\n\
         <?xpacket end=\"w\"?>\n"
    )
}

/// Merge photo and rule records independently of input order.
pub fn merge_records(
    photos: Vec<PhotoOverrideRecord>,
    rules: Vec<BulkRuleRecord>,
) -> UserMetaIndex {
    let mut index = UserMetaIndex::default();
    for record in photos {
        index
            .photos
            .entry(record.sha256.clone())
            .or_default()
            .push(record);
    }
    for record in rules {
        index
            .rules
            .entry(record.rule_id.clone())
            .or_default()
            .push(record);
    }
    for records in index.photos.values_mut() {
        records.sort_by(|a, b| {
            stamp_cmp(
                &a.timestamp_utc,
                &a.device_id,
                &b.timestamp_utc,
                &b.device_id,
            )
        });
    }
    for records in index.rules.values_mut() {
        records.sort_by(|a, b| {
            stamp_cmp(
                &a.timestamp_utc,
                &a.device_id,
                &b.timestamp_utc,
                &b.device_id,
            )
        });
    }
    index
}

fn rebuild_from_shard_paths(
    meta_root: &Path,
    files: Option<&[PathBuf]>,
) -> Result<UserMetaIndex, IngestError> {
    let owned;
    let paths = match files {
        Some(files) => files,
        None => {
            owned = list_jsonl_shards(meta_root)?;
            &owned
        }
    };
    let mut photos = Vec::new();
    let mut rules = Vec::new();
    for path in paths {
        read_shard(path, &mut photos, &mut rules)?;
    }
    Ok(merge_records(photos, rules))
}

fn list_jsonl_shards(meta_root: &Path) -> Result<Vec<PathBuf>, IngestError> {
    let mut out = Vec::new();
    if !meta_root.exists() {
        return Ok(out);
    }
    collect_jsonl(meta_root, &mut out)?;
    out.sort();
    Ok(out)
}

fn collect_jsonl(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), IngestError> {
    let entries = fs::read_dir(dir).map_err(|err| IngestError::io(dir, err))?;
    for entry in entries {
        let entry = entry.map_err(|err| IngestError::io(dir, err))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| IngestError::io(&path, err))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_jsonl(&path, out)?;
            continue;
        }
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.ends_with(JSONL_EXT))
        {
            out.push(path);
        }
    }
    Ok(())
}

fn read_shard(
    path: &Path,
    photos: &mut Vec<PhotoOverrideRecord>,
    rules: &mut Vec<BulkRuleRecord>,
) -> Result<(), IngestError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(IngestError::io(path, err)),
    };
    let text = String::from_utf8_lossy(&bytes);
    let ends_with_newline = bytes.last() == Some(&b'\n');
    let mut lines: Vec<&str> = text.split('\n').collect();
    if ends_with_newline {
        if lines.last() == Some(&"") {
            lines.pop();
        }
    } else if let Some(last) = lines.last() {
        // A crash can leave one torn last line. Readers ignore it.
        if serde_json::from_str::<serde_json::Value>(last).is_err() {
            lines.pop();
        }
    }
    let is_rules = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.starts_with(RULES_PREFIX));
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_rules {
            if let Ok(record) = serde_json::from_str::<BulkRuleRecord>(trimmed) {
                rules.push(record);
            }
            continue;
        }
        if let Ok(record) = serde_json::from_str::<PhotoOverrideRecord>(trimmed) {
            if record.kind == "rule" || record.sha256.is_empty() {
                if let Ok(rule) = serde_json::from_str::<BulkRuleRecord>(trimmed) {
                    rules.push(rule);
                }
            } else {
                photos.push(record);
            }
        } else if let Ok(rule) = serde_json::from_str::<BulkRuleRecord>(trimmed) {
            rules.push(rule);
        }
    }
    Ok(())
}

fn write_jsonl_line<T: Serialize>(path: &Path, record: &T) -> Result<(), IngestError> {
    let line = serde_json::to_string(record)
        .map_err(|err| store_err(path.display().to_string(), err.to_string()))?;
    dest::append_complete_line(path, &line)
}

fn resolve_date(
    request: &ResolveRequest<'_>,
    winners: &FieldWinners,
) -> (Option<String>, EffectiveDateSource) {
    if let Some(winner) = &winners.capture_date {
        return match &winner.value {
            Some(date) => (Some(date.clone()), EffectiveDateSource::UserOverride),
            None => fallback_date(request),
        };
    }
    if let Some(winner) = &winners.year {
        if let Some(year) = winner.value {
            if let Some(embedded) = request.embedded.capture_date.as_deref() {
                if let Some(rewritten) = replace_year(embedded, year) {
                    return (Some(rewritten), EffectiveDateSource::UserOverride);
                }
            }
            return (
                Some(format!("{year:04}-01-01")),
                EffectiveDateSource::UserOverride,
            );
        }
    }
    if let Some(winner) = &winners.clock_offset_secs {
        if let Some(offset) = winner.value {
            if let Some(embedded) = request.embedded.capture_date.as_deref() {
                if let Some(shifted) = apply_clock_offset(embedded, offset) {
                    return (Some(shifted), EffectiveDateSource::UserOverride);
                }
            }
        }
    }
    fallback_date(request)
}

fn fallback_date(request: &ResolveRequest<'_>) -> (Option<String>, EffectiveDateSource) {
    if let Some(embedded) = request.embedded.capture_date.as_deref() {
        if capture_date_is_valid(embedded) {
            return (Some(embedded.to_string()), EffectiveDateSource::Embedded);
        }
    }
    if request.allow_folder_hint {
        if let Some(hint) = request.folder_hint.and_then(|h| h.capture_date.as_deref()) {
            if capture_date_is_valid(hint) {
                return (Some(hint.to_string()), EffectiveDateSource::FolderHint);
            }
        }
    }
    (None, EffectiveDateSource::None)
}

#[derive(Debug, Clone)]
struct FieldWin<T> {
    timestamp_utc: String,
    device_id: String,
    value: Option<T>,
}

impl<T> FieldWin<T> {
    fn beats(&self, timestamp_utc: &str, device_id: &str) -> bool {
        stamp_cmp(
            timestamp_utc,
            device_id,
            &self.timestamp_utc,
            &self.device_id,
        ) != std::cmp::Ordering::Less
    }
}

#[derive(Default)]
struct FieldWinners {
    capture_date: Option<FieldWin<String>>,
    year: Option<FieldWin<u16>>,
    clock_offset_secs: Option<FieldWin<i64>>,
    rating: Option<FieldWin<u8>>,
    tags: Option<FieldWin<Vec<String>>>,
    event: Option<FieldWin<String>>,
    location: Option<FieldWin<String>>,
    note: Option<FieldWin<String>>,
}

impl FieldWinners {
    fn apply_photo(&mut self, record: &PhotoOverrideRecord) {
        apply_opt(
            &mut self.capture_date,
            record.capture_date.clone(),
            record.cleared.iter().any(|f| f == "capture_date"),
            &record.timestamp_utc,
            &record.device_id,
        );
        apply_opt(
            &mut self.rating,
            record.rating,
            record.cleared.iter().any(|f| f == "rating"),
            &record.timestamp_utc,
            &record.device_id,
        );
        apply_opt(
            &mut self.tags,
            record.tags.clone(),
            record.cleared.iter().any(|f| f == "tags"),
            &record.timestamp_utc,
            &record.device_id,
        );
        apply_opt(
            &mut self.event,
            record.event.clone(),
            record.cleared.iter().any(|f| f == "event"),
            &record.timestamp_utc,
            &record.device_id,
        );
        apply_opt(
            &mut self.location,
            record.location.clone(),
            record.cleared.iter().any(|f| f == "location"),
            &record.timestamp_utc,
            &record.device_id,
        );
        apply_opt(
            &mut self.note,
            record.note.clone(),
            record.cleared.iter().any(|f| f == "note"),
            &record.timestamp_utc,
            &record.device_id,
        );
    }

    fn apply_rule(&mut self, rule: &BulkRuleRecord, embedded_date: Option<&str>) {
        let mut capture = rule.capture_date.clone();
        if capture.is_none() {
            if let Some(year) = rule.year {
                if let Some(embedded) = embedded_date {
                    capture = replace_year(embedded, year);
                }
            }
        }
        if capture.is_none() {
            if let Some(offset) = rule.clock_offset_secs {
                if let Some(embedded) = embedded_date {
                    capture = apply_clock_offset(embedded, offset);
                }
            }
        }
        apply_opt(
            &mut self.capture_date,
            capture,
            rule.cleared.iter().any(|f| f == "capture_date"),
            &rule.timestamp_utc,
            &rule.device_id,
        );
        apply_opt(
            &mut self.year,
            rule.year,
            rule.cleared.iter().any(|f| f == "year"),
            &rule.timestamp_utc,
            &rule.device_id,
        );
        apply_opt(
            &mut self.clock_offset_secs,
            rule.clock_offset_secs,
            rule.cleared.iter().any(|f| f == "clock_offset_secs"),
            &rule.timestamp_utc,
            &rule.device_id,
        );
        apply_opt(
            &mut self.tags,
            rule.tags.clone(),
            rule.cleared.iter().any(|f| f == "tags"),
            &rule.timestamp_utc,
            &rule.device_id,
        );
        apply_opt(
            &mut self.event,
            rule.event.clone(),
            rule.cleared.iter().any(|f| f == "event"),
            &rule.timestamp_utc,
            &rule.device_id,
        );
    }
}

fn apply_opt<T: Clone>(
    slot: &mut Option<FieldWin<T>>,
    value: Option<T>,
    cleared: bool,
    timestamp_utc: &str,
    device_id: &str,
) {
    if value.is_none() && !cleared {
        return;
    }
    let win = FieldWin {
        timestamp_utc: timestamp_utc.to_string(),
        device_id: device_id.to_string(),
        value: if cleared { None } else { value },
    };
    match slot {
        Some(current) if !current.beats(timestamp_utc, device_id) => {}
        _ => *slot = Some(win),
    }
}

fn stamp_cmp(a_ts: &str, a_dev: &str, b_ts: &str, b_dev: &str) -> std::cmp::Ordering {
    a_ts.cmp(b_ts).then_with(|| a_dev.cmp(b_dev))
}

fn rule_matches(rule: &BulkRuleRecord, identity: &PhotoIdentity) -> bool {
    if let Some(hashes) = &rule.sha256s {
        if !hashes
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&identity.sha256))
        {
            return false;
        }
    }
    if let Some(prefix) = &rule.source_folder_prefix {
        let folder = identity
            .source_folder
            .as_deref()
            .or(identity.relative_folder.as_deref())
            .unwrap_or("");
        if !folder_matches_prefix(folder, prefix) {
            return false;
        }
    }
    if let Some(relative) = &rule.relative_folder {
        let folder = identity.relative_folder.as_deref().unwrap_or("");
        if !folder_matches_prefix(folder, relative) && folder != relative {
            return false;
        }
    }
    if let Some(model) = &rule.camera_model {
        match identity.camera_model.as_deref() {
            Some(got) if got.eq_ignore_ascii_case(model) => {}
            _ => return false,
        }
    }
    if let Some(serial) = &rule.camera_serial {
        match identity.camera_serial.as_deref() {
            Some(got) if got == serial => {}
            _ => return false,
        }
    }
    if let Some(pattern) = &rule.filename_pattern {
        match identity.filename.as_deref() {
            Some(name) if filename_matches(name, pattern) => {}
            _ => return false,
        }
    }
    rule_has_scope(rule)
}

fn rule_has_scope(rule: &BulkRuleRecord) -> bool {
    rule.source_folder_prefix.is_some()
        || rule.relative_folder.is_some()
        || rule.camera_model.is_some()
        || rule.filename_pattern.is_some()
        || rule.camera_serial.is_some()
        || rule.sha256s.as_ref().is_some_and(|v| !v.is_empty())
}

fn folder_matches_prefix(folder: &str, prefix: &str) -> bool {
    let folder = normalize_folder(folder);
    let prefix = normalize_folder(prefix);
    folder == prefix
        || folder.starts_with(&format!("{prefix}/"))
        || folder.ends_with(&format!("/{prefix}"))
        || folder.contains(&format!("/{prefix}/"))
        || folder.ends_with(&prefix)
}

fn normalize_folder(value: &str) -> String {
    value.replace('\\', "/").trim_matches('/').to_string()
}

fn filename_matches(name: &str, pattern: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(rest) = pattern.strip_prefix('*') {
        return name.ends_with(rest);
    }
    if let Some(rest) = pattern.strip_suffix('*') {
        return name.starts_with(rest);
    }
    name == pattern
}

fn replace_year(date: &str, year: u16) -> Option<String> {
    if date.len() < 4 {
        return None;
    }
    let rest = date.get(4..)?;
    Some(format!("{year:04}{rest}"))
}

fn apply_clock_offset(date: &str, offset_secs: i64) -> Option<String> {
    let (y, m, d, hh, mm, ss, has_time) = parse_capture_parts(date)?;
    let unix = unix_from_civil(y, m, d, hh, mm, ss)? + offset_secs;
    let (y, m, d, hh, mm, ss) = civil_from_unix(unix);
    if has_time {
        Some(format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}"))
    } else {
        Some(format!("{y:04}-{m:02}-{d:02}"))
    }
}

fn parse_capture_parts(date: &str) -> Option<(i32, u32, u32, u32, u32, u32, bool)> {
    let date = date.trim();
    if let Some((day, time)) = date.split_once('T').or_else(|| date.split_once(' ')) {
        let (y, m, d) = parse_ymd(day)?;
        let time = time.trim_end_matches('Z');
        let parts: Vec<&str> = time.split(':').collect();
        if parts.len() < 2 {
            return None;
        }
        let hh = parts[0].parse().ok()?;
        let mm = parts[1].parse().ok()?;
        let ss = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
        return Some((y, m, d, hh, mm, ss, true));
    }
    let (y, m, d) = parse_ymd(date)?;
    Some((y, m, d, 0, 0, 0, false))
}

fn parse_ymd(day: &str) -> Option<(i32, u32, u32)> {
    let parsed = parse_date_name(day)?;
    Some((parsed.0 as i32, parsed.1, parsed.2))
}

fn capture_date_is_valid(date: &str) -> bool {
    parse_capture_parts(date).is_some()
}

fn validate_capture_date(date: &str) -> Result<(), IngestError> {
    if capture_date_is_valid(date) {
        Ok(())
    } else {
        Err(store_err(
            date,
            "capture date must be YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS",
        ))
    }
}

fn unix_from_civil(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> Option<i64> {
    if month == 0 || month > 12 || day == 0 || day > 31 {
        return None;
    }
    let mut y = i64::from(year);
    let m = i64::from(month);
    let d = i64::from(day);
    y -= i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))
}

fn civil_from_unix(secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86400);
    let tod = secs.rem_euclid(86400) as u32;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = (y + i64::from(m <= 2)) as i32;
    (y, m, d, tod / 3600, (tod % 3600) / 60, tod % 60)
}

fn validate_device_id(device_id: &str) -> Result<(), IngestError> {
    if device_id.is_empty() || device_id.len() > 64 {
        return Err(store_err(
            device_id,
            "device id must be 1 to 64 filename-safe characters",
        ));
    }
    let ok = device_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !ok {
        return Err(store_err(
            device_id,
            "device id may contain only ASCII letters, digits, '-', and '_'",
        ));
    }
    Ok(())
}

fn validate_sha256(sha256: &str) -> Result<(), IngestError> {
    if sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(store_err(
            sha256,
            "sha256 must be 64 hexadecimal characters",
        ))
    }
}

fn validate_rating(rating: u8) -> Result<(), IngestError> {
    if rating <= 5 {
        Ok(())
    } else {
        Err(store_err(
            rating.to_string(),
            "rating must be between 0 and 5",
        ))
    }
}

fn validate_timestamp(timestamp: &str) -> Result<(), IngestError> {
    if timestamp.len() >= 20 && timestamp.contains('T') {
        Ok(())
    } else {
        Err(store_err(
            timestamp,
            "timestamp_utc must be an ISO-8601 UTC timestamp",
        ))
    }
}

fn validate_meta_root_layout(meta_root: &Path) -> Result<(), IngestError> {
    let name = meta_root.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name != META_DIR {
        return Err(store_err(
            meta_root.display().to_string(),
            "metadata shards live under a folder named meta",
        ));
    }
    if meta_root.parent().is_some() {
        Ok(())
    } else {
        Err(store_err(
            meta_root.display().to_string(),
            "metadata shards live under <data_dir>/meta or <archive>/_albumen/meta",
        ))
    }
}

fn refuse_photo_folder_writes(
    data_dir: &Path,
    meta_root: &Path,
    photo_folder: Option<&Path>,
) -> Result<(), IngestError> {
    let Some(photo_folder) = photo_folder else {
        return Ok(());
    };
    if !photo_folder.exists() {
        if path_starts_with(data_dir, photo_folder) || path_starts_with(meta_root, photo_folder) {
            return Err(IngestError::DestinationInsideSource {
                destination: meta_root.display().to_string(),
                source_tree: photo_folder.display().to_string(),
            });
        }
        return Ok(());
    }
    let source = SourceRoot::open(photo_folder)?;
    source.refuse_inside(data_dir)?;
    source.refuse_inside(meta_root)?;
    Ok(())
}

fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    path.starts_with(prefix)
}

fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn store_err(what: impl Into<String>, message: impl std::fmt::Display) -> IngestError {
    IngestError::store("user-meta", what, message)
}

/// Device ids that appear in shard file names under `meta_root`.
pub fn list_shard_devices(meta_root: &Path) -> Result<BTreeSet<String>, IngestError> {
    let mut devices = BTreeSet::new();
    for path in list_jsonl_shards(meta_root)? {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if let Some(device) = device_from_shard_name(name) {
                devices.insert(device);
            }
        }
    }
    Ok(devices)
}

fn device_from_shard_name(name: &str) -> Option<String> {
    let stem = name.strip_suffix(JSONL_EXT)?;
    if let Some(device) = stem.strip_prefix(RULES_PREFIX) {
        return Some(device.to_string());
    }
    if let Some(device) = stem.strip_prefix(&format!("{UNDATED}.")) {
        return Some(device.to_string());
    }
    let (_, device) = stem.rsplit_once('.')?;
    Some(device.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Tmp;

    fn sha(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }

    #[test]
    fn shard_paths_follow_day_and_device_layout() {
        let root = Path::new("/data/meta");
        assert_eq!(
            photo_shard_path(root, Some((2016, 12, 6)), "dev-aaaa"),
            PathBuf::from("/data/meta/2016/2016-12-06.dev-aaaa.jsonl")
        );
        assert_eq!(
            photo_shard_path(root, None, "dev-aaaa"),
            PathBuf::from("/data/meta/_undated.dev-aaaa.jsonl")
        );
        assert_eq!(
            rules_shard_path(root, "dev-aaaa"),
            PathBuf::from("/data/meta/rules.dev-aaaa.jsonl")
        );
    }

    #[test]
    fn later_photo_record_overrides_an_earlier_rule_for_one_field() {
        let hash = sha(1);
        let mut rule = BulkRuleRecord::new("folder-day", "2026-01-01T00:00:00Z", "dev-a");
        rule.relative_folder = Some("trip".into());
        rule.capture_date = Some("2016-12-06".into());
        let mut photo = PhotoOverrideRecord::new(&hash, "2026-01-02T00:00:00Z", "dev-b");
        photo.capture_date = Some("2016-12-07".into());
        let index = merge_records(vec![photo], vec![rule]);
        let identity = PhotoIdentity {
            sha256: hash.clone(),
            relative_folder: Some("trip".into()),
            ..PhotoIdentity::default()
        };
        let embedded = EmbeddedMetadata {
            capture_date: Some("2019-12-06".into()),
            ..EmbeddedMetadata::default()
        };
        let effective = resolve_effective_metadata(
            &index,
            &ResolveRequest {
                identity: &identity,
                embedded: &embedded,
                folder_hint: None,
                allow_folder_hint: false,
            },
        );
        assert_eq!(effective.capture_date.as_deref(), Some("2016-12-07"));
        assert_eq!(effective.date_source, EffectiveDateSource::UserOverride);
    }

    #[test]
    fn store_refuses_a_meta_root_inside_a_photo_folder() {
        let tmp = Tmp::new();
        let photos = tmp.path().join("photos");
        fs::create_dir_all(&photos).unwrap();
        let err = UserMetaStore::for_data_dir(&photos, "dev-aaaa", Some(&photos)).unwrap_err();
        assert!(
            matches!(err, IngestError::DestinationInsideSource { .. }),
            "{err}"
        );
        let data = tmp.path().join("data");
        fs::create_dir_all(&data).unwrap();
        UserMetaStore::for_data_dir(&data, "dev-aaaa", Some(&photos)).unwrap();
    }
}
