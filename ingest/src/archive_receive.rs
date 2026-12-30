// SPDX-License-Identifier: Apache-2.0

//! Place one original into an archive directory the person chose.
//!
//! Bytes are staged under the data folder, fingerprinted as they are written,
//! then linked or copied into `YYYY/YYYY-MM-DD` or `undated`. An existing
//! file is never replaced. Receipts stay out of the archive.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::checksum::{copy_hashed, sha256_hex};
use crate::dest;
use crate::discover::check_filename;
use crate::error::IngestError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedUpload {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug)]
pub enum StageError {
    Mismatch { expected: String, actual: String },
    Io(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceStatus {
    Stored,
    AlreadyPresent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedOriginal {
    pub status: PlaceStatus,
    pub sha256: String,
    pub relative: String,
    pub bytes: u64,
}

#[derive(Debug)]
pub enum PlaceError {
    DifferentBytes,
    BadName,
    Io(String),
}

/// Stream `reader` into a new file under `staging_dir` and check the fingerprint.
///
/// A mismatch removes that partial file.
pub fn stage_upload<R: Read>(
    reader: R,
    staging_dir: &Path,
    expected_sha256: &str,
) -> Result<StagedUpload, StageError> {
    dest::create_dir_all(staging_dir).map_err(|err| StageError::Io(err.to_string()))?;
    let name = format!(
        ".upload.{}.{}.partial",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    );
    let path = staging_dir.join(name);
    let file = dest::open_new(&path).map_err(|err| StageError::Io(err.to_string()))?;
    let written = copy_hashed(reader, &file, &path, &path).map_err(|err| {
        dest::remove_file_best_effort(&path);
        StageError::Io(err.to_string())
    })?;
    file.sync_all().map_err(|err| {
        dest::remove_file_best_effort(&path);
        StageError::Io(err.to_string())
    })?;
    drop(file);
    let actual = hex_of(&written);
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if actual != expected {
        dest::remove_file_best_effort(&path);
        return Err(StageError::Mismatch { expected, actual });
    }
    let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    Ok(StagedUpload {
        path,
        sha256: actual,
        bytes,
    })
}

/// Put a staged original at `relative` inside `archive`.
///
/// The same bytes under that name are already present. Different bytes keep
/// the file that is already there.
pub fn place_staged(
    staged: &StagedUpload,
    archive: &Path,
    relative: &str,
) -> Result<PlacedOriginal, PlaceError> {
    if !relative_is_inside(relative) {
        dest::remove_file_best_effort(&staged.path);
        return Err(PlaceError::BadName);
    }
    let dest = archive.join(relative);
    if std::fs::symlink_metadata(&dest).is_ok() {
        return finish_existing(staged, &dest, relative);
    }
    if let Some(parent) = dest.parent() {
        dest::create_dir_all(parent).map_err(|err| PlaceError::Io(err.to_string()))?;
    }
    match dest::hard_link_new(&staged.path, &dest) {
        Ok(()) => {
            let actual = sha256_hex(&dest).map_err(|err| PlaceError::Io(err.to_string()))?;
            if !same_hash(&actual, &staged.sha256) {
                dest::remove_file_best_effort(&dest);
                dest::remove_file_best_effort(&staged.path);
                return Err(PlaceError::Io("the archive copy did not match".to_string()));
            }
            if let Some(parent) = dest.parent() {
                let _ = dest::sync_dir(parent);
            }
            dest::remove_file_best_effort(&staged.path);
            Ok(PlacedOriginal {
                status: PlaceStatus::Stored,
                sha256: staged.sha256.clone(),
                relative: relative.to_string(),
                bytes: staged.bytes,
            })
        }
        Err(IngestError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            finish_existing(staged, &dest, relative)
        }
        Err(_) => copy_new(staged, &dest, relative),
    }
}

fn finish_existing(
    staged: &StagedUpload,
    dest: &Path,
    relative: &str,
) -> Result<PlacedOriginal, PlaceError> {
    let actual = sha256_hex(dest).map_err(|err| PlaceError::Io(err.to_string()))?;
    dest::remove_file_best_effort(&staged.path);
    if same_hash(&actual, &staged.sha256) {
        Ok(PlacedOriginal {
            status: PlaceStatus::AlreadyPresent,
            sha256: actual,
            relative: relative.to_string(),
            bytes: staged.bytes,
        })
    } else {
        Err(PlaceError::DifferentBytes)
    }
}

fn copy_new(
    staged: &StagedUpload,
    dest: &Path,
    relative: &str,
) -> Result<PlacedOriginal, PlaceError> {
    let output = match dest::open_new(dest) {
        Ok(file) => file,
        Err(IngestError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            return finish_existing(staged, dest, relative);
        }
        Err(err) => return Err(PlaceError::Io(err.to_string())),
    };
    let input = File::open(&staged.path).map_err(|err| PlaceError::Io(err.to_string()))?;
    let written = copy_hashed(input, &output, &staged.path, dest).map_err(|err| {
        dest::remove_file_best_effort(dest);
        PlaceError::Io(err.to_string())
    })?;
    output.sync_all().map_err(|err| {
        dest::remove_file_best_effort(dest);
        PlaceError::Io(err.to_string())
    })?;
    drop(output);
    let actual = sha256_hex(dest).map_err(|err| PlaceError::Io(err.to_string()))?;
    if !same_hash(&actual, &hex_of(&written)) {
        dest::remove_file_best_effort(dest);
        dest::remove_file_best_effort(&staged.path);
        return Err(PlaceError::Io("the archive copy did not match".to_string()));
    }
    if let Some(parent) = dest.parent() {
        let _ = dest::sync_dir(parent);
    }
    dest::remove_file_best_effort(&staged.path);
    Ok(PlacedOriginal {
        status: PlaceStatus::Stored,
        sha256: staged.sha256.clone(),
        relative: relative.to_string(),
        bytes: staged.bytes,
    })
}

fn relative_is_inside(relative: &str) -> bool {
    if relative.is_empty() || relative.starts_with('/') || relative.starts_with('\\') {
        return false;
    }
    let mut parts = 0usize;
    for part in relative.split(['/', '\\']) {
        if part.is_empty() || part == "." || part == ".." {
            return false;
        }
        if check_filename(part).is_err() {
            return false;
        }
        parts += 1;
    }
    parts >= 2
}

fn same_hash(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

fn hex_of(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Folder for an archive copy whose capture day cannot be resolved.
///
/// The archive on disk and the receipts already use this name, so it stays.
pub const UNDATED_FOLDER: &str = "undated";

/// Dates a person, a file, a device, or a folder offers for one archive copy.
///
/// Each value is a civil date or date-time whose first ten characters are
/// YYYY-MM-DD. An empty or malformed value is skipped.
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureHints<'a> {
    /// A date the person set for this photo.
    pub user_override: Option<&'a str>,
    /// The capture time recorded inside the file: EXIF, or QuickTime.
    pub embedded: Option<&'a str>,
    /// The capture time the sending device recorded, such as a phone's
    /// photo library creation date, with its UTC offset.
    pub device_supplied: Option<&'a str>,
    /// A date suggested by the folder the file came from.
    pub folder_hint: Option<&'a str>,
}

/// Capture day by precedence: user override, then EXIF/QuickTime, then the
/// device-supplied capture time, then the folder hint.
pub fn resolve_capture_day(hints: &CaptureHints<'_>) -> Option<String> {
    [
        hints.user_override,
        hints.embedded,
        hints.device_supplied,
        hints.folder_hint,
    ]
    .into_iter()
    .flatten()
    .find_map(civil_day)
}

fn civil_day(text: &str) -> Option<String> {
    let text = text.trim();
    let day = text.get(..10)?;
    let bytes = day.as_bytes();
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    if !(digits(0..4) && bytes[4] == b'-' && digits(5..7) && bytes[7] == b'-' && digits(8..10)) {
        return None;
    }
    if let Some(next) = text.as_bytes().get(10) {
        if !matches!(next, b'T' | b' ') {
            return None;
        }
    }
    let year: i32 = day[0..4].parse().ok()?;
    let month: u32 = day[5..7].parse().ok()?;
    let date: u32 = day[8..10].parse().ok()?;
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if year < 1900 || date < 1 || date > days {
        return None;
    }
    Some(day.to_string())
}

/// Archive path for one original: YYYY/YYYY-MM-DD/<name>, or undated/<name>.
pub fn archive_relative(day: Option<&str>, filename: &str) -> String {
    match day.and_then(civil_day) {
        Some(day) => format!("{}/{day}/{filename}", &day[..4]),
        None => format!("{UNDATED_FOLDER}/{filename}"),
    }
}

/// Place a staged original by its capture day, resolved from the hints.
///
/// The copy is written only through the dest module and checked by SHA-256.
pub fn place_staged_by_capture(
    staged: &StagedUpload,
    archive: &Path,
    filename: &str,
    hints: &CaptureHints<'_>,
) -> Result<PlacedOriginal, PlaceError> {
    place_staged_by_capture_checked(staged, archive, filename, hints, &|_| Ok(()))
}

/// Like the ordinary placement, but check the day folder before writing to it,
/// so a symbolic link or mount inside the archive cannot send the copy into a
/// folder the caller must not write.
pub fn place_staged_by_capture_checked(
    staged: &StagedUpload,
    archive: &Path,
    filename: &str,
    hints: &CaptureHints<'_>,
    check: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<PlacedOriginal, PlaceError> {
    // A file that resolves to its own capture day is filed on that day. A Live
    // Photo movie or .AAE sidecar can resolve to the day beside its still when
    // the two clocks fall on different sides of midnight, so a dated companion
    // joins its still when exactly one adjacent day holds it.
    let day = resolve_capture_day(hints);
    let relative = match day.as_deref() {
        Some(day) => {
            let filed = companion_day_beside_still(archive, filename, day)
                .unwrap_or_else(|| day.to_string());
            archive_relative(Some(&filed), filename)
        }
        // Only a companion with no date of its own looks for its still, and
        // only when exactly one folder holds a still with its name.
        None => match companion_folder(archive, filename) {
            Some(folder) => format!("{folder}/{filename}"),
            None => archive_relative(None, filename),
        },
    };
    let _guard = PLACE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if relative_is_inside(&relative) {
        if let Some((folder, _)) = relative.rsplit_once('/') {
            if let Err(reason) = check(&archive.join(folder)) {
                dest::remove_file_best_effort(&staged.path);
                return Err(PlaceError::Io(reason));
            }
        }
    }
    let placed = place_keeping_both(staged, archive, &relative, filename)?;
    if let Some((_, name)) = placed.relative.rsplit_once('/') {
        let (folder, _) = placed.relative.rsplit_once('/').unwrap_or(("", ""));
        remember_still(&archive.join(folder), filename, name);
    }
    Ok(placed)
}

/// Serializes archive placements in this process, so choosing a free name and
/// publishing the copy cannot interleave with another upload.
static PLACE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Place a staged original at the relative path, keeping both originals when a
/// different original already uses that name.
///
/// The same bytes at the name are already present. Different bytes are never
/// replaced and never refused: the incoming original is kept beside it under a
/// deterministic name, stem plus the first 8 hex digits of its SHA-256, then
/// stem plus the first 12 hex digits, then that name with -2, -3, and so on.
/// A retry of the same original finds the copy an earlier try stored under one
/// of those names and reports it as already present, so no duplicate is
/// written. A Live Photo movie or .AAE sidecar follows its still: when the
/// still was kept under a disambiguated name, the companion takes the same
/// name, so the pair keeps one stem.
fn place_keeping_both(
    staged: &StagedUpload,
    archive: &Path,
    relative: &str,
    filename: &str,
) -> Result<PlacedOriginal, PlaceError> {
    if !relative_is_inside(relative) {
        dest::remove_file_best_effort(&staged.path);
        return Err(PlaceError::BadName);
    }
    let (folder, _) = relative.rsplit_once('/').unwrap_or(("", relative));
    let dir = archive.join(folder);
    let sha = staged.sha256.trim().to_ascii_lowercase();

    let kind = companion_kind(filename);
    let mut wanted = filename.to_string();
    if let Some(kind) = kind.as_ref() {
        if let Some(still) = matching_still(&dir, staged, filename, kind) {
            wanted = companion_name_for_still(&still, filename, kind);
        }
    }

    // A retry of a companion can arrive after the clues that named it changed,
    // so every name it could have been kept under is checked for its bytes.
    if let Some(kind) = kind.as_ref() {
        for name in companion_family_names(&dir, filename, kind) {
            let candidate = join_relative(folder, &name);
            let path = archive.join(&candidate);
            if std::fs::symlink_metadata(&path)
                .map(|m| m.is_file())
                .unwrap_or(false)
                && sha256_hex(&path)
                    .map(|actual| same_hash(&actual, &sha))
                    .unwrap_or(false)
            {
                dest::remove_file_best_effort(&staged.path);
                return Ok(PlacedOriginal {
                    status: PlaceStatus::AlreadyPresent,
                    sha256: sha.clone(),
                    relative: candidate,
                    bytes: staged.bytes,
                });
            }
        }
    }

    let mut names = vec![wanted.clone()];
    names.extend(disambiguated_names(&wanted, &sha));
    for name in &names {
        let candidate = join_relative(folder, name);
        let path = archive.join(&candidate);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            return place_staged(staged, archive, &candidate);
        };
        if meta.is_file() {
            if let Ok(actual) = sha256_hex(&path) {
                if same_hash(&actual, &sha) {
                    dest::remove_file_best_effort(&staged.path);
                    return Ok(PlacedOriginal {
                        status: PlaceStatus::AlreadyPresent,
                        sha256: actual,
                        relative: candidate,
                        bytes: staged.bytes,
                    });
                }
            }
        }
    }
    // Every deterministic name is taken by different bytes, which cannot
    // happen in practice. The staged copy stays out of the archive.
    dest::remove_file_best_effort(&staged.path);
    Err(PlaceError::DifferentBytes)
}

/// Every name a companion could be kept under in dir: its own name and the
/// name beside each disambiguated still, each with its own alternate names.
fn companion_family_names(dir: &Path, filename: &str, kind: &CompanionKind) -> Vec<String> {
    let mut bases = vec![filename.to_string()];
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let originals: Vec<String> = match kind {
                CompanionKind::Adjustment(still) => vec![still.clone()],
                CompanionKind::Movie(stem) => STILL_EXTENSIONS
                    .iter()
                    .map(|ext| format!("{stem}.{ext}"))
                    .collect(),
            };
            if originals
                .iter()
                .any(|still| name != *still && is_same_or_disambiguated(&name, still))
            {
                bases.push(companion_name_for_still(&name, filename, kind));
            }
        }
    }
    let mut names = Vec::new();
    for base in bases {
        names.push(base.clone());
        names.extend(disambiguated_names(&base, &"0".repeat(64)));
    }
    names.retain(|name| !name.contains("-00000000"));
    names
}

/// Where each still that was kept under a disambiguated name went, keyed by
/// folder and original name. An .AAE sidecar carries no identifier, so it
/// follows the still that was placed most recently under that name. Kept in
/// memory only; nothing is written for it.
static RENAMED_STILLS: std::sync::Mutex<Vec<(PathBuf, String, String)>> =
    std::sync::Mutex::new(Vec::new());

fn remember_still(dir: &Path, filename: &str, stored: &str) {
    if companion_kind(filename).is_some() {
        return;
    }
    let mut list = RENAMED_STILLS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    list.retain(|(d, f, _)| !(d == dir && f == filename));
    if stored != filename {
        list.push((dir.to_path_buf(), filename.to_string(), stored.to_string()));
        if list.len() > 4096 {
            list.remove(0);
        }
    }
}

fn remembered_still(dir: &Path, still: &str) -> Option<String> {
    let list = RENAMED_STILLS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    list.iter()
        .rev()
        .find(|(d, f, _)| d == dir && f == still)
        .map(|(_, _, stored)| stored.clone())
}

fn join_relative(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

/// Split a name into stem and extension at the last dot. A leading dot or no
/// dot means no extension.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

/// Deterministic alternate names for a name, derived from its SHA-256.
fn disambiguated_names(name: &str, sha: &str) -> Vec<String> {
    let (stem, ext) = split_extension(name);
    let short8: String = sha.chars().take(8).collect();
    let short12: String = sha.chars().take(12).collect();
    let mut names = vec![
        format!("{stem}-{short8}{ext}"),
        format!("{stem}-{short12}{ext}"),
    ];
    for counter in 2..=1000 {
        names.push(format!("{stem}-{short12}-{counter}{ext}"));
    }
    names
}

enum CompanionKind {
    /// A sidecar named after the whole still name, such as IMG_0001.HEIC.AAE.
    Adjustment(String),
    /// A movie named after the still stem, such as IMG_0001.MOV.
    Movie(String),
}

fn companion_kind(filename: &str) -> Option<CompanionKind> {
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".aae") && filename.len() > 4 {
        return Some(CompanionKind::Adjustment(
            filename[..filename.len() - 4].to_string(),
        ));
    }
    if lower.ends_with(".mov") && filename.len() > 4 {
        return Some(CompanionKind::Movie(
            filename[..filename.len() - 4].to_string(),
        ));
    }
    None
}

const STILL_EXTENSIONS: &[&str] = &[
    "HEIC", "heic", "JPG", "jpg", "JPEG", "jpeg", "PNG", "png", "HEIF", "heif",
];

/// The companion file name that sits beside the still named still.
fn companion_name_for_still(still: &str, filename: &str, kind: &CompanionKind) -> String {
    let ext = &filename[filename.len() - 3..];
    match kind {
        CompanionKind::Adjustment(_) => format!("{still}.{ext}"),
        CompanionKind::Movie(_) => {
            let (stem, _) = split_extension(still);
            format!("{stem}.{ext}")
        }
    }
}

/// Whether candidate is original or a disambiguated form of it.
fn is_same_or_disambiguated(candidate: &str, original: &str) -> bool {
    if candidate == original {
        return true;
    }
    let (stem, ext) = split_extension(original);
    let Some(rest) = candidate.strip_prefix(stem) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix('-') else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(ext) else {
        return false;
    };
    let mut parts = rest.split('-');
    let Some(hex) = parts.next() else {
        return false;
    };
    if !(hex.len() == 8 || hex.len() == 12) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(counter) => {
            parts.next().is_none()
                && !counter.is_empty()
                && counter.bytes().all(|b| b.is_ascii_digit())
        }
    }
}

/// The still in dir this companion belongs to, when it can be told and when
/// that still was kept under a disambiguated name.
///
/// A Live Photo movie and its still share an Apple content identifier, so a
/// movie joins the still with its identifier. Without identifiers, and for an
/// .AAE sidecar, the companion joins a disambiguated still only when the still
/// under the original name is missing, or when the companion's own name is
/// already taken by different bytes and exactly one disambiguated still
/// exists. Otherwise it keeps its own name, as before.
fn matching_still(
    dir: &Path,
    staged: &StagedUpload,
    filename: &str,
    kind: &CompanionKind,
) -> Option<String> {
    let entries: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    let (original_stills, family): (Vec<String>, Vec<String>) = match kind {
        CompanionKind::Adjustment(still) => {
            let family = entries
                .iter()
                .filter(|name| is_same_or_disambiguated(name, still))
                .cloned()
                .collect();
            (vec![still.clone()], family)
        }
        CompanionKind::Movie(stem) => {
            let originals: Vec<String> = STILL_EXTENSIONS
                .iter()
                .map(|ext| format!("{stem}.{ext}"))
                .collect();
            let family = entries
                .iter()
                .filter(|name| {
                    originals
                        .iter()
                        .any(|still| is_same_or_disambiguated(name, still))
                })
                .cloned()
                .collect();
            (originals, family)
        }
    };
    if family.is_empty() {
        return None;
    }
    if let CompanionKind::Adjustment(still) = kind {
        if let Some(stored) = remembered_still(dir, still) {
            if family.contains(&stored) {
                return Some(stored);
            }
        }
    }
    if matches!(kind, CompanionKind::Movie(_)) {
        if let Some(mine) = content_identifier(&staged.path) {
            let ids: Vec<(String, Option<String>)> = family
                .iter()
                .map(|name| (name.clone(), content_identifier(&dir.join(name))))
                .collect();
            let matched: Vec<&String> = ids
                .iter()
                .filter(|(_, id)| id.as_deref() == Some(mine.as_str()))
                .map(|(name, _)| name)
                .collect();
            if matched.len() == 1 {
                let still = matched[0].clone();
                return (!original_stills.contains(&still)).then_some(still);
            }
            if matched.len() > 1 || ids.iter().any(|(_, id)| id.is_some()) {
                // Its still is here under the original name, or is not here.
                return None;
            }
        }
    }
    let disambiguated: Vec<&String> = family
        .iter()
        .filter(|name| !original_stills.contains(name))
        .collect();
    if disambiguated.len() != 1 {
        return None;
    }
    let original_present = original_stills.iter().any(|still| entries.contains(still));
    let own = dir.join(filename);
    let own_taken = std::fs::symlink_metadata(&own)
        .map(|meta| meta.is_file())
        .unwrap_or(false)
        && sha256_hex(&own)
            .map(|actual| !same_hash(&actual, &staged.sha256))
            .unwrap_or(false);
    if !original_present || own_taken {
        return Some(disambiguated[0].clone());
    }
    None
}

/// Apple content identifier of a Live Photo still or movie, if it has one.
fn content_identifier(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head).ok()?;
    let brand = head.get(8..12).unwrap_or(&[]);
    let heif = [
        b"heic", b"heix", b"hevc", b"hevx", b"mif1", b"msf1", b"heim", b"heis",
    ];
    if &head[4..8] == b"ftyp" && !heif.iter().any(|known| brand == &known[..]) {
        return quicktime_content_identifier(&mut file);
    }
    let len = file.metadata().ok()?.len().min(32 * 1024 * 1024);
    let bytes = qt_read(&mut file, 0, len, 32 * 1024 * 1024)?;
    apple_maker_note_identifier(&bytes)
}

fn apple_maker_note_identifier(bytes: &[u8]) -> Option<String> {
    let signature: &[u8] = b"Apple iOS\x00\x00\x01";
    let mut from = 0usize;
    while let Some(found) = bytes
        .get(from..)?
        .windows(signature.len())
        .position(|window| window == signature)
    {
        let start = from + found;
        if let Some(id) = apple_note_at(bytes, start) {
            return Some(id);
        }
        from = start + signature.len();
    }
    None
}

fn apple_note_at(bytes: &[u8], start: usize) -> Option<String> {
    let base = start + 12;
    let little = match bytes.get(base..base + 2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let count = tiff_u16(bytes, base + 2, little)?;
    for index in 0..usize::from(count).min(512) {
        let entry = base + 4 + index * 12;
        let tag = tiff_u16(bytes, entry, little)?;
        let kind = tiff_u16(bytes, entry + 2, little)?;
        let length = tiff_u32(bytes, entry + 4, little)? as usize;
        if tag != 0x0011 || kind != 2 || length == 0 || length > 128 {
            continue;
        }
        let raw = if length <= 4 {
            bytes.get(entry + 8..entry + 8 + length)?
        } else {
            let offset = tiff_u32(bytes, entry + 8, little)? as usize;
            bytes.get(start + offset..start + offset + length)?
        };
        let text = String::from_utf8_lossy(raw)
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

fn quicktime_content_identifier(file: &mut File) -> Option<String> {
    let file_end = file.metadata().ok()?.len();
    let moov = qt_boxes(file, 0, file_end)
        .into_iter()
        .find(|item| &item.kind == b"moov")?;
    let children = qt_boxes(file, moov.body, moov.end);
    for meta in children.iter().filter(|item| &item.kind == b"meta") {
        for skip in [0u64, 4] {
            let parts = qt_boxes(file, meta.body + skip, meta.end);
            let Some(keys) = parts.iter().find(|item| &item.kind == b"keys") else {
                continue;
            };
            let Some(ilst) = parts.iter().find(|item| &item.kind == b"ilst") else {
                continue;
            };
            let Some(keys_body) = qt_read(file, keys.body, keys.end - keys.body, 1024 * 1024)
            else {
                continue;
            };
            let count = u32::from_be_bytes(keys_body.get(4..8)?.try_into().ok()?);
            let mut want = None;
            let mut at = 8usize;
            for index in 1..=count {
                let size = u32::from_be_bytes(keys_body.get(at..at + 4)?.try_into().ok()?) as usize;
                if size < 8 {
                    break;
                }
                if keys_body.get(at + 8..at + size)
                    == Some(&b"com.apple.quicktime.content.identifier"[..])
                {
                    want = Some(index);
                    break;
                }
                at += size;
            }
            let Some(want) = want else {
                continue;
            };
            for item in qt_boxes(file, ilst.body, ilst.end) {
                if u32::from_be_bytes(item.kind) != want {
                    continue;
                }
                let Some(data) = qt_boxes(file, item.body, item.end)
                    .into_iter()
                    .find(|part| &part.kind == b"data")
                else {
                    continue;
                };
                if data.end < data.body + 8 {
                    continue;
                }
                let bytes = qt_read(file, data.body + 8, data.end - data.body - 8, 256)?;
                let text = String::from_utf8_lossy(&bytes)
                    .trim_end_matches('\0')
                    .trim()
                    .to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
    }
    None
}

/// The day a dated companion is filed on when that differs from its own day.
///
/// When the companion's own day folder already holds its still, or the file
/// is not a companion, this returns `None` and the companion keeps its day.
/// Otherwise only the day before and the day after are checked. When exactly
/// one of those two folders holds a matching still, that day is returned, so
/// a Live Photo movie or `.AAE` whose clock crossed midnight lands beside its
/// still. A still farther away never pulls the companion off its own day, and
/// neither do two adjacent matches. Nothing is written.
fn companion_day_beside_still(archive: &Path, filename: &str, day: &str) -> Option<String> {
    if companion_still_names(filename).is_empty() {
        return None;
    }
    if day_folder_holds_still(archive, day, filename) {
        return None;
    }
    let mut hits: Vec<String> = [-1, 1]
        .into_iter()
        .filter_map(|delta| shift_civil_day(day, delta))
        .filter(|adjacent| day_folder_holds_still(archive, adjacent, filename))
        .collect();
    match hits.len() {
        1 => hits.pop(),
        _ => None,
    }
}

/// Whether `YYYY/YYYY-MM-DD` already holds a still this companion belongs to.
fn day_folder_holds_still(archive: &Path, day: &str, filename: &str) -> bool {
    let Some(year) = day.get(..4) else {
        return false;
    };
    let folder = archive.join(year).join(day);
    companion_still_names(filename).iter().any(|still| {
        std::fs::symlink_metadata(folder.join(still))
            .map(|meta| meta.is_file())
            .unwrap_or(false)
    })
}

/// The civil day `delta` days from `day` (`YYYY-MM-DD`), across month and year ends.
fn shift_civil_day(day: &str, delta: i64) -> Option<String> {
    let day = civil_day(day)?;
    let year: i64 = day[0..4].parse().ok()?;
    let month: u32 = day[5..7].parse().ok()?;
    let date: u32 = day[8..10].parse().ok()?;
    let (year, month, date, _, _, _) =
        civil_from_unix((days_from_civil(year, month, date) + delta).checked_mul(86_400)?);
    civil_day(&format!("{year:04}-{month:02}-{date:02}"))
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The still a companion belongs to, by filename.
///
/// An `.AAE` adjustment sidecar is named `<still name>.AAE`. A Live Photo
/// movie shares the still's stem, such as `IMG_0001.MOV` beside
/// `IMG_0001.HEIC`. Any other file is not a companion.
fn companion_still_names(filename: &str) -> Vec<String> {
    let lower = filename.to_ascii_lowercase();
    if let Some(still) = filename.get(..filename.len().saturating_sub(4)) {
        if lower.ends_with(".aae") && !still.is_empty() {
            return vec![still.to_string()];
        }
    }
    if lower.ends_with(".mov") {
        if let Some(stem) = filename.get(..filename.len() - 4) {
            if !stem.is_empty() {
                return ["HEIC", "heic", "JPG", "jpg", "JPEG", "jpeg", "PNG", "png"]
                    .iter()
                    .map(|ext| format!("{stem}.{ext}"))
                    .collect();
            }
        }
    }
    Vec::new()
}

/// The folder (`YYYY/YYYY-MM-DD` or `undated`) that already holds the still
/// this companion belongs to, if exactly one folder in the archive has it.
///
/// Used only for a companion whose capture day cannot be resolved. When no
/// folder, or more than one folder, holds a still with its name, this returns
/// `None` rather than guessing, and the companion is filed in `undated`.
/// Only folders directly under the archive are read; nothing is written.
pub fn companion_folder(archive: &Path, filename: &str) -> Option<String> {
    let stills = companion_still_names(filename);
    if stills.is_empty() {
        return None;
    }
    let mut folders: Vec<String> = Vec::new();
    let undated = archive.join(UNDATED_FOLDER);
    if undated.is_dir() {
        folders.push(UNDATED_FOLDER.to_string());
    }
    let mut years: Vec<String> = std::fs::read_dir(archive)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_year = name.len() == 4 && name.bytes().all(|b| b.is_ascii_digit());
            (is_year && entry.path().is_dir()).then_some(name)
        })
        .collect();
    years.sort();
    for year in years {
        let mut days: Vec<String> = std::fs::read_dir(archive.join(&year))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (civil_day(&name).as_deref() == Some(name.as_str()) && entry.path().is_dir())
                    .then_some(name)
            })
            .collect();
        days.sort();
        folders.extend(days.into_iter().map(|day| format!("{year}/{day}")));
    }
    let mut matches: Vec<String> = Vec::new();
    for folder in folders {
        let holds_still = stills.iter().any(|still| {
            let path = archive.join(&folder).join(still);
            std::fs::symlink_metadata(&path)
                .map(|m| m.is_file())
                .unwrap_or(false)
        });
        if holds_still {
            matches.push(folder);
        }
    }
    match matches.len() {
        1 => matches.pop(),
        _ => None,
    }
}

/// The capture time recorded inside a staged original, as YYYY-MM-DDTHH:MM:SS.
///
/// Reads EXIF DateTimeOriginal, then DateTimeDigitized, then DateTime, from
/// JPEG and PNG, and for QuickTime movies the creationdate key with its
/// offset, then the movie header. A movie header time is UTC: it is moved to
/// the offset in the device-supplied time when the device sent one, and
/// otherwise gives no day. The file is only read.
pub fn embedded_capture_time(path: &Path, device_supplied: Option<&str>) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head).ok()?;
    if head.starts_with(&[0xFF, 0xD8]) {
        let bytes = std::fs::read(path).ok()?;
        return jpeg_exif_time(&bytes);
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png_exif_time(&mut file);
    }
    if &head[4..8] == b"ftyp" {
        return quicktime_capture_time(&mut file, device_supplied);
    }
    None
}

fn jpeg_exif_time(bytes: &[u8]) -> Option<String> {
    let mut index = 2;
    while index + 4 <= bytes.len() {
        if bytes[index] != 0xFF {
            return None;
        }
        while index < bytes.len() && bytes[index] == 0xFF {
            index += 1;
        }
        let marker = *bytes.get(index)?;
        index += 1;
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        let len = usize::from(u16::from_be_bytes([
            *bytes.get(index)?,
            *bytes.get(index + 1)?,
        ]));
        if len < 2 {
            return None;
        }
        let payload = bytes.get(index + 2..index + len)?;
        if marker == 0xE1 && payload.starts_with(b"Exif\0\0") {
            return tiff_capture_time(&payload[6..]);
        }
        index += len;
    }
    None
}

fn png_exif_time(file: &mut File) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    let mut at = 8u64;
    loop {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header).ok()?;
        let len = u64::from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ]));
        if &header[4..8] == b"eXIf" {
            if len > 16 * 1024 * 1024 {
                return None;
            }
            let mut tiff = vec![0u8; len as usize];
            file.read_exact(&mut tiff).ok()?;
            let tiff = tiff.strip_prefix(b"Exif\0\0").unwrap_or(&tiff);
            return tiff_capture_time(tiff);
        }
        if &header[4..8] == b"IEND" {
            return None;
        }
        at = at.checked_add(12)?.checked_add(len)?;
    }
}

fn tiff_capture_time(tiff: &[u8]) -> Option<String> {
    let little = match tiff.get(0..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if tiff_u16(tiff, 2, little)? != 42 {
        return None;
    }
    let ifd0 = tiff_u32(tiff, 4, little)? as usize;
    let mut original = None;
    let mut digitized = None;
    let mut datetime = None;
    let mut exif_ptr = None;
    for (tag, kind, count, field) in tiff_entries(tiff, ifd0, little) {
        match tag {
            0x8769 => exif_ptr = tiff_u32(tiff, field, little).map(|value| value as usize),
            0x0132 if kind == 2 => datetime = tiff_ascii(tiff, field, count, little),
            _ => {}
        }
    }
    if let Some(ptr) = exif_ptr {
        for (tag, kind, count, field) in tiff_entries(tiff, ptr, little) {
            if kind != 2 {
                continue;
            }
            match tag {
                0x9003 => original = tiff_ascii(tiff, field, count, little),
                0x9004 => digitized = tiff_ascii(tiff, field, count, little),
                _ => {}
            }
        }
    }
    original
        .or(digitized)
        .or(datetime)
        .and_then(|text| exif_civil(&text))
}

fn tiff_entries(tiff: &[u8], ifd: usize, little: bool) -> Vec<(u16, u16, usize, usize)> {
    let Some(count) = tiff_u16(tiff, ifd, little) else {
        return Vec::new();
    };
    (0..usize::from(count))
        .filter_map(|index| {
            let entry = ifd.checked_add(2 + index * 12)?;
            Some((
                tiff_u16(tiff, entry, little)?,
                tiff_u16(tiff, entry + 2, little)?,
                tiff_u32(tiff, entry + 4, little)? as usize,
                entry + 8,
            ))
        })
        .collect()
}

fn tiff_u16(bytes: &[u8], at: usize, little: bool) -> Option<u16> {
    let raw: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
    Some(if little {
        u16::from_le_bytes(raw)
    } else {
        u16::from_be_bytes(raw)
    })
}

fn tiff_u32(bytes: &[u8], at: usize, little: bool) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if little {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    })
}

fn tiff_ascii(tiff: &[u8], field: usize, count: usize, little: bool) -> Option<String> {
    if count == 0 || count > 64 {
        return None;
    }
    let bytes = if count <= 4 {
        tiff.get(field..field + count)?
    } else {
        let offset = tiff_u32(tiff, field, little)? as usize;
        tiff.get(offset..offset.checked_add(count)?)?
    };
    Some(
        String::from_utf8_lossy(bytes)
            .trim_end_matches('\0')
            .trim()
            .to_string(),
    )
}

/// YYYY:MM:DD HH:MM:SS to YYYY-MM-DDTHH:MM:SS.
fn exif_civil(text: &str) -> Option<String> {
    let text = text.get(..19)?;
    let bytes = text.as_bytes();
    if bytes[4] != b':' || bytes[7] != b':' || !matches!(bytes[10], b' ' | b'T') {
        return None;
    }
    let iso = format!(
        "{}-{}-{}T{}",
        &text[0..4],
        &text[5..7],
        &text[8..10],
        &text[11..19]
    );
    civil_day(&iso)?;
    Some(iso)
}

struct QtBox {
    kind: [u8; 4],
    body: u64,
    end: u64,
}

fn qt_boxes(file: &mut File, start: u64, end: u64) -> Vec<QtBox> {
    use std::io::{Seek, SeekFrom};
    let mut out = Vec::new();
    let mut at = start;
    while at + 8 <= end && out.len() < 4096 {
        if file.seek(SeekFrom::Start(at)).is_err() {
            break;
        }
        let mut header = [0u8; 8];
        if file.read_exact(&mut header).is_err() {
            break;
        }
        let mut size = u64::from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ]));
        let mut body = at + 8;
        if size == 1 {
            let mut large = [0u8; 8];
            if file.read_exact(&mut large).is_err() {
                break;
            }
            size = u64::from_be_bytes(large);
            body = at + 16;
        } else if size == 0 {
            size = end - at;
        }
        if size < body - at || at + size > end {
            break;
        }
        out.push(QtBox {
            kind: [header[4], header[5], header[6], header[7]],
            body,
            end: at + size,
        });
        at += size;
    }
    out
}

fn qt_read(file: &mut File, start: u64, len: u64, cap: u64) -> Option<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    if len > cap {
        return None;
    }
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = vec![0u8; len as usize];
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn quicktime_capture_time(file: &mut File, device_supplied: Option<&str>) -> Option<String> {
    let file_end = file.metadata().ok()?.len();
    let moov = qt_boxes(file, 0, file_end)
        .into_iter()
        .find(|item| &item.kind == b"moov")?;
    let children = qt_boxes(file, moov.body, moov.end);
    // The Apple creation date carries the local offset, so its civil day is
    // the day the person saw.
    for meta in children.iter().filter(|item| &item.kind == b"meta") {
        if let Some(text) = qt_meta_creation_date(file, meta) {
            if let Some(day) = iso_civil_with_offset(&text) {
                return Some(day);
            }
        }
    }
    let mvhd = children.iter().find(|item| &item.kind == b"mvhd")?;
    let body = qt_read(file, mvhd.body, mvhd.end - mvhd.body, 256)?;
    let seconds = match body.first()? {
        0 => u64::from(u32::from_be_bytes(body.get(4..8)?.try_into().ok()?)),
        1 => u64::from_be_bytes(body.get(4..12)?.try_into().ok()?),
        _ => return None,
    };
    // QuickTime movie header times count from 1904-01-01 in UTC, and 0 means unset.
    if seconds == 0 {
        return None;
    }
    let unix = i64::try_from(seconds).ok()?.checked_sub(2_082_844_800)?;
    let offset = device_supplied.and_then(offset_seconds)?;
    let (year, month, day, hour, minute, second) = civil_from_unix(unix.checked_add(offset)?);
    let iso = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
    civil_day(&iso)?;
    Some(iso)
}

fn qt_meta_creation_date(file: &mut File, meta: &QtBox) -> Option<String> {
    // A QuickTime meta box has no version and flags; an ISO one has them.
    for skip in [0u64, 4] {
        let children = qt_boxes(file, meta.body + skip, meta.end);
        let Some(keys) = children.iter().find(|item| &item.kind == b"keys") else {
            continue;
        };
        let Some(ilst) = children.iter().find(|item| &item.kind == b"ilst") else {
            continue;
        };
        let keys_body = qt_read(file, keys.body, keys.end - keys.body, 1024 * 1024)?;
        let count = u32::from_be_bytes(keys_body.get(4..8)?.try_into().ok()?);
        let mut want = None;
        let mut at = 8usize;
        for index in 1..=count {
            let size = u32::from_be_bytes(keys_body.get(at..at + 4)?.try_into().ok()?) as usize;
            if size < 8 {
                return None;
            }
            if keys_body.get(at + 8..at + size)? == b"com.apple.quicktime.creationdate" {
                want = Some(index);
                break;
            }
            at += size;
        }
        let want = want?;
        for item in qt_boxes(file, ilst.body, ilst.end) {
            if u32::from_be_bytes(item.kind) != want {
                continue;
            }
            let data = qt_boxes(file, item.body, item.end)
                .into_iter()
                .find(|part| &part.kind == b"data")?;
            if data.end < data.body + 8 {
                return None;
            }
            let bytes = qt_read(file, data.body + 8, data.end - data.body - 8, 64)?;
            return String::from_utf8(bytes).ok();
        }
        return None;
    }
    None
}

/// Civil date-time of an ISO 8601 value that carries its own offset.
fn iso_civil_with_offset(text: &str) -> Option<String> {
    let text = text.trim();
    offset_seconds(text)?;
    let civil = text.get(..19)?.replacen(' ', "T", 1);
    civil_day(&civil)?;
    Some(civil)
}

/// Seconds east of UTC from the offset at the end of an ISO 8601 value.
fn offset_seconds(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.len() < 20 {
        return None;
    }
    if text.ends_with('Z') || text.ends_with('z') {
        return Some(0);
    }
    // Byte 19 can fall inside a multi-byte character in a malformed value.
    let tail = text.get(19..)?;
    let sign_at = tail.rfind(['+', '-'])?;
    let sign = if tail.as_bytes()[sign_at] == b'-' {
        -1
    } else {
        1
    };
    let digits: String = tail[sign_at + 1..]
        .chars()
        .filter(|ch| *ch != ':')
        .collect();
    if digits.len() != 4 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let hours: i64 = digits[..2].parse().ok()?;
    let minutes: i64 = digits[2..].parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * 3600 + minutes * 60))
}

fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_copy_is_already_present_and_different_bytes_stay_put() {
        let root = std::env::temp_dir().join(format!(
            "albumen-archive-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let archive = root.join("archive");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&archive).unwrap();
        let bytes = b"original-bytes";
        let sha = hex_of(&crate::checksum::sha256_slice(bytes));
        let staged = stage_upload(bytes.as_slice(), &home.join("incoming"), &sha).unwrap();
        let placed = place_staged(&staged, &archive, "2018/2018-05-06/note.jpg").unwrap();
        assert_eq!(placed.status, PlaceStatus::Stored);
        assert_eq!(
            std::fs::read(archive.join("2018/2018-05-06/note.jpg")).unwrap(),
            bytes
        );
        let again = stage_upload(bytes.as_slice(), &home.join("incoming"), &sha).unwrap();
        let repeat = place_staged(&again, &archive, "2018/2018-05-06/note.jpg").unwrap();
        assert_eq!(repeat.status, PlaceStatus::AlreadyPresent);
        let other = b"different-bytes";
        let other_sha = hex_of(&crate::checksum::sha256_slice(other));
        let clash = stage_upload(other.as_slice(), &home.join("incoming"), &other_sha).unwrap();
        let blocked = place_staged(&clash, &archive, "2018/2018-05-06/note.jpg");
        assert!(matches!(blocked, Err(PlaceError::DifferentBytes)));
        assert_eq!(
            std::fs::read(archive.join("2018/2018-05-06/note.jpg")).unwrap(),
            bytes
        );
        let bad = stage_upload(bytes.as_slice(), &home.join("incoming"), "00").unwrap_err();
        assert!(matches!(bad, StageError::Mismatch { .. }));
        assert!(!home.join("incoming").read_dir().unwrap().any(|entry| {
            entry
                .ok()
                .and_then(|item| item.file_name().into_string().ok())
                .is_some_and(|name| name.contains("partial"))
        }));
        let _ = std::fs::remove_dir_all(&root);
    }
    fn scratch(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "albumen-capture-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("archive")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        root
    }

    fn place(root: &Path, name: &str, bytes: &[u8], hints: &CaptureHints<'_>) -> String {
        let sha = hex_of(&crate::checksum::sha256_slice(bytes));
        let staged = stage_upload(bytes, &root.join("home").join("incoming"), &sha).unwrap();
        let placed = place_staged_by_capture(&staged, &root.join("archive"), name, hints).unwrap();
        assert_eq!(placed.sha256, sha);
        assert_eq!(
            sha256_hex(&root.join("archive").join(&placed.relative)).unwrap(),
            sha,
            "the archive copy is fingerprint-verified"
        );
        placed.relative
    }

    /// Little-endian TIFF with DateTimeOriginal in the EXIF IFD.
    fn tiff_with_original(stamp: &str) -> Vec<u8> {
        let mut text = stamp.as_bytes().to_vec();
        text.push(0);
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        // IFD0 at 8: one entry pointing at the EXIF IFD at 26.
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x8769u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&26u32.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        // EXIF IFD at 26: DateTimeOriginal stored at 44.
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x9003u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(text.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&44u32.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(tiff.len(), 44);
        tiff.extend_from_slice(&text);
        tiff
    }

    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0, 0, 0, 0]);
        out
    }

    fn png_with_exif(stamp: Option<&str>) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(png_chunk(b"IHDR", &[0; 13]));
        if let Some(stamp) = stamp {
            png.extend(png_chunk(b"eXIf", &tiff_with_original(stamp)));
        }
        png.extend(png_chunk(b"IDAT", &[0; 4]));
        png.extend(png_chunk(b"IEND", &[]));
        png
    }

    fn qt_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    /// A QuickTime movie with an optional Apple creationdate key and a movie header time.
    fn mov_with(creation_date: Option<&str>, mvhd_unix: Option<i64>) -> Vec<u8> {
        let mut moov = Vec::new();
        if let Some(seconds) = mvhd_unix {
            let mut mvhd = vec![0u8; 4];
            mvhd.extend_from_slice(&((seconds + 2_082_844_800) as u32).to_be_bytes());
            mvhd.extend_from_slice(&[0; 16]);
            moov.extend(qt_box(b"mvhd", &mvhd));
        }
        if let Some(date) = creation_date {
            let mut keys = vec![0, 0, 0, 0];
            keys.extend_from_slice(&1u32.to_be_bytes());
            let key = b"com.apple.quicktime.creationdate";
            keys.extend_from_slice(&((key.len() + 8) as u32).to_be_bytes());
            keys.extend_from_slice(b"mdta");
            keys.extend_from_slice(key);
            let mut data = vec![0, 0, 0, 1, 0, 0, 0, 0];
            data.extend_from_slice(date.as_bytes());
            let item_body = qt_box(b"data", &data);
            let mut item = ((item_body.len() + 8) as u32).to_be_bytes().to_vec();
            item.extend_from_slice(&1u32.to_be_bytes());
            item.extend_from_slice(&item_body);
            let mut meta = qt_box(b"keys", &keys);
            meta.extend(qt_box(b"ilst", &item));
            moov.extend(qt_box(b"meta", &meta));
        }
        let mut file = qt_box(b"ftyp", b"qt  \0\0\0\0");
        file.extend(qt_box(b"mdat", &[0; 32]));
        file.extend(qt_box(b"moov", &moov));
        file
    }

    #[test]
    fn dest_placement_uses_the_device_supplied_capture_time() {
        let root = scratch("hint");
        let hints = CaptureHints {
            device_supplied: Some("2026-12-24T20:45:10-08:00"),
            ..CaptureHints::default()
        };
        let relative = place(&root, "IMG_0001.PNG", b"synthetic-screenshot", &hints);
        assert_eq!(relative, "2026/2026-12-24/IMG_0001.PNG");
        assert!(root.join("archive/2026/2026-12-24/IMG_0001.PNG").is_file());
        let none = place(
            &root,
            "IMG_0002.PNG",
            b"no-date-anywhere",
            &CaptureHints::default(),
        );
        assert_eq!(none, "undated/IMG_0002.PNG");
        let bad = CaptureHints {
            device_supplied: Some("2026-02-30T10:00:00-08:00"),
            ..CaptureHints::default()
        };
        assert_eq!(
            place(&root, "IMG_0003.PNG", b"bad-date", &bad),
            "undated/IMG_0003.PNG"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn capture_day_precedence_is_override_then_embedded_then_device_then_folder() {
        let all = CaptureHints {
            user_override: Some("2020-01-02"),
            embedded: Some("2021-02-03T04:05:06"),
            device_supplied: Some("2022-03-04T05:06:07-08:00"),
            folder_hint: Some("2023-04-05"),
        };
        assert_eq!(resolve_capture_day(&all).as_deref(), Some("2020-01-02"));
        let no_override = CaptureHints {
            user_override: None,
            ..all
        };
        assert_eq!(
            resolve_capture_day(&no_override).as_deref(),
            Some("2021-02-03")
        );
        let device = CaptureHints {
            embedded: Some("not a date"),
            ..no_override
        };
        assert_eq!(resolve_capture_day(&device).as_deref(), Some("2022-03-04"));
        let folder = CaptureHints {
            device_supplied: None,
            ..device
        };
        assert_eq!(resolve_capture_day(&folder).as_deref(), Some("2023-04-05"));
        assert_eq!(
            archive_relative(Some("2023-04-05"), "a.jpg"),
            "2023/2023-04-05/a.jpg"
        );
        assert_eq!(UNDATED_FOLDER, "undated");
    }

    #[test]
    fn embedded_exif_and_quicktime_dates_are_read_and_win_over_the_device_time() {
        let root = scratch("embedded");
        let png = png_with_exif(Some("2026:12:25 08:25:29"));
        let png_path = root.join("shot.png");
        std::fs::write(&png_path, &png).unwrap();
        assert_eq!(
            embedded_capture_time(&png_path, None).as_deref(),
            Some("2026-12-25T08:25:29")
        );
        let device = "2026-12-20T01:02:03-08:00";
        let embedded = embedded_capture_time(&png_path, Some(device));
        let hints = CaptureHints {
            embedded: embedded.as_deref(),
            device_supplied: Some(device),
            ..CaptureHints::default()
        };
        assert_eq!(
            place(&root, "shot.png", &png, &hints),
            "2026/2026-12-25/shot.png"
        );

        let bare = png_with_exif(None);
        let bare_path = root.join("bare.png");
        std::fs::write(&bare_path, &bare).unwrap();
        assert_eq!(embedded_capture_time(&bare_path, Some(device)), None);
        let hints = CaptureHints {
            device_supplied: Some(device),
            ..CaptureHints::default()
        };
        assert_eq!(
            place(&root, "bare.png", &bare, &hints),
            "2026/2026-12-20/bare.png"
        );

        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        let tiff = tiff_with_original("2019:07:04 18:30:00");
        jpeg.extend_from_slice(&((tiff.len() + 8) as u16).to_be_bytes());
        jpeg.extend_from_slice(b"Exif\0\0");
        jpeg.extend_from_slice(&tiff);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        let jpeg_path = root.join("photo.jpg");
        std::fs::write(&jpeg_path, &jpeg).unwrap();
        assert_eq!(
            embedded_capture_time(&jpeg_path, None).as_deref(),
            Some("2019-07-04T18:30:00")
        );

        let mov = mov_with(Some("2026-02-28T16:43:55-0500"), Some(1_772_318_636));
        let mov_path = root.join("clip.mov");
        std::fs::write(&mov_path, &mov).unwrap();
        assert_eq!(
            embedded_capture_time(&mov_path, None).as_deref(),
            Some("2026-02-28T16:43:55")
        );

        // 2026-12-25 03:50 UTC is still 2026-12-24 in UTC-8.
        let utc_evening = 1_798_170_600;
        let plain = mov_with(None, Some(utc_evening));
        let plain_path = root.join("plain.mov");
        std::fs::write(&plain_path, &plain).unwrap();
        assert_eq!(
            embedded_capture_time(&plain_path, Some("2026-12-24T19:50:00-08:00")).as_deref(),
            Some("2026-12-24T19:50:00")
        );
        assert_eq!(embedded_capture_time(&plain_path, None), None);
        let hints = CaptureHints {
            device_supplied: Some("2026-12-24T19:50:00-08:00"),
            ..CaptureHints::default()
        };
        assert_eq!(
            embedded_capture_time(&plain_path, hints.device_supplied),
            Some("2026-12-24T19:50:00".to_string())
        );
        let embedded = embedded_capture_time(&plain_path, None);
        let hints = CaptureHints {
            embedded: embedded.as_deref(),
            device_supplied: hints.device_supplied,
            ..CaptureHints::default()
        };
        assert_eq!(
            place(&root, "plain.mov", &plain, &hints),
            "2026/2026-12-24/plain.mov"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_malformed_capture_offset_inside_a_character_is_ignored() {
        // Byte 19 falls inside the multi-byte character, which used to panic.
        assert_eq!(offset_seconds("2026-12-24T19:50:0é+1"), None);
        assert_eq!(offset_seconds("2026-12-24T19:50:00é"), None);
        assert_eq!(iso_civil_with_offset("2026-12-24T19:50:0é:00Z"), None);
        assert_eq!(offset_seconds("2026-12-24T19:50:00-08:00"), Some(-8 * 3600));
        assert_eq!(offset_seconds("2026-12-24T19:50:00Z"), Some(0));
    }

    #[test]
    fn companions_are_filed_beside_their_still() {
        let root = std::env::temp_dir().join(format!("albumen-companion-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let archive = root.join("archive");
        std::fs::create_dir_all(archive.join("2026/2026-12-20")).unwrap();
        std::fs::write(archive.join("2026/2026-12-20/IMG_0001.HEIC"), b"still").unwrap();
        assert_eq!(
            companion_folder(&archive, "IMG_0001.MOV").as_deref(),
            Some("2026/2026-12-20")
        );
        assert_eq!(
            companion_folder(&archive, "IMG_0001.HEIC.AAE").as_deref(),
            Some("2026/2026-12-20")
        );
        // Not a companion, or its still is not in the archive yet.
        assert_eq!(companion_folder(&archive, "IMG_0001.HEIC"), None);
        assert_eq!(companion_folder(&archive, "IMG_0002.MOV"), None);

        // A movie with no date of its own lands beside its still.
        let staged_path = root.join("movie.part");
        std::fs::write(&staged_path, b"movie").unwrap();
        let staged = StagedUpload {
            path: staged_path.clone(),
            sha256: sha256_hex(&staged_path).unwrap(),
            bytes: 5,
        };
        let placed =
            place_staged_by_capture(&staged, &archive, "IMG_0001.MOV", &CaptureHints::default())
                .unwrap();
        assert_eq!(placed.relative, "2026/2026-12-20/IMG_0001.MOV");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_dated_companion_one_day_off_lands_beside_its_still() {
        let root = scratch("adjacent-companion");
        let archive = root.join("archive");
        std::fs::create_dir_all(archive.join("2026/2026-12-25")).unwrap();
        std::fs::write(archive.join("2026/2026-12-25/IMG_0001.HEIC"), b"still").unwrap();
        std::fs::write(archive.join("2026/2026-12-25/IMG_0002.JPG"), b"still").unwrap();
        // The movie clock reads just after midnight, one day after the still.
        let next_day = CaptureHints {
            device_supplied: Some("2026-12-26T00:10:00-08:00"),
            ..CaptureHints::default()
        };
        assert_eq!(
            place(&root, "IMG_0001.MOV", b"live movie", &next_day),
            "2026/2026-12-25/IMG_0001.MOV"
        );
        // The sidecar clock reads just before midnight, one day before the still.
        std::fs::create_dir_all(archive.join("2026/2026-12-26")).unwrap();
        std::fs::write(archive.join("2026/2026-12-26/IMG_0003.HEIC"), b"still").unwrap();
        let day_before = CaptureHints {
            embedded: Some("2026-12-25T23:50:00"),
            ..CaptureHints::default()
        };
        assert_eq!(
            place(&root, "IMG_0003.HEIC.AAE", b"adjustments", &day_before),
            "2026/2026-12-26/IMG_0003.HEIC.AAE"
        );
        // Across a year end: 2027-01-01 is one day after 2026-12-31.
        std::fs::create_dir_all(archive.join("2026/2026-12-31")).unwrap();
        std::fs::write(archive.join("2026/2026-12-31/IMG_0004.JPG"), b"still").unwrap();
        let new_year = CaptureHints {
            device_supplied: Some("2027-01-01T00:05:00+00:00"),
            ..CaptureHints::default()
        };
        assert_eq!(
            place(&root, "IMG_0004.MOV", b"live movie", &new_year),
            "2026/2026-12-31/IMG_0004.MOV"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_dated_companion_keeps_its_own_day_when_its_still_is_there_or_farther_away() {
        let root = scratch("dated-companion-own-day");
        let archive = root.join("archive");
        // Its own day holds the still, so an adjacent still does not move it.
        std::fs::create_dir_all(archive.join("2026/2026-12-25")).unwrap();
        std::fs::create_dir_all(archive.join("2026/2026-12-26")).unwrap();
        std::fs::write(archive.join("2026/2026-12-25/IMG_0001.HEIC"), b"still").unwrap();
        std::fs::write(
            archive.join("2026/2026-12-26/IMG_0001.HEIC"),
            b"other still",
        )
        .unwrap();
        let own = CaptureHints {
            device_supplied: Some("2026-12-25T21:00:00-08:00"),
            ..CaptureHints::default()
        };
        assert_eq!(
            place(&root, "IMG_0001.MOV", b"live movie", &own),
            "2026/2026-12-25/IMG_0001.MOV"
        );
        // A still five days away, or years away, never pulls a dated movie.
        std::fs::create_dir_all(archive.join("2026/2026-12-20")).unwrap();
        std::fs::create_dir_all(archive.join("2016/2016-05-01")).unwrap();
        std::fs::write(archive.join("2026/2026-12-20/IMG_0002.JPG"), b"still").unwrap();
        std::fs::write(archive.join("2016/2016-05-01/IMG_0003.JPG"), b"older still").unwrap();
        assert_eq!(
            place(&root, "IMG_0002.MOV", b"ordinary video", &own),
            "2026/2026-12-25/IMG_0002.MOV"
        );
        assert_eq!(
            place(&root, "IMG_0003.MOV", b"ordinary video", &own),
            "2026/2026-12-25/IMG_0003.MOV"
        );
        // Both adjacent days hold a still with its name: do not guess.
        std::fs::create_dir_all(archive.join("2026/2026-12-24")).unwrap();
        std::fs::write(archive.join("2026/2026-12-24/IMG_0005.JPG"), b"still").unwrap();
        std::fs::write(archive.join("2026/2026-12-26/IMG_0005.JPG"), b"still").unwrap();
        assert_eq!(
            place(&root, "IMG_0005.MOV", b"ordinary video", &own),
            "2026/2026-12-25/IMG_0005.MOV"
        );
        assert_eq!(
            shift_civil_day("2026-03-01", -1).as_deref(),
            Some("2026-02-28")
        );
        assert_eq!(
            shift_civil_day("2024-03-01", -1).as_deref(),
            Some("2024-02-29")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_dated_movie_keeps_its_own_day_beside_an_older_still_of_the_same_name() {
        let root = scratch("dated-movie");
        let archive = root.join("archive");
        std::fs::create_dir_all(archive.join("2016/2016-05-01")).unwrap();
        std::fs::write(archive.join("2016/2016-05-01/IMG_0001.JPG"), b"older still").unwrap();
        let hints = CaptureHints {
            device_supplied: Some("2026-12-25T09:59:00-08:00"),
            ..CaptureHints::default()
        };
        assert_eq!(
            place(&root, "IMG_0001.MOV", b"ordinary video", &hints),
            "2026/2026-12-25/IMG_0001.MOV"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_undated_companion_joins_its_still_when_exactly_one_folder_holds_it() {
        let root = scratch("undated-companion");
        let archive = root.join("archive");
        std::fs::create_dir_all(archive.join("2026/2026-12-25")).unwrap();
        std::fs::create_dir_all(archive.join("undated")).unwrap();
        std::fs::write(archive.join("2026/2026-12-25/IMG_0001.HEIC"), b"still").unwrap();
        let none = CaptureHints::default();
        assert_eq!(
            place(&root, "IMG_0001.HEIC.AAE", b"adjustments", &none),
            "2026/2026-12-25/IMG_0001.HEIC.AAE"
        );
        assert_eq!(
            place(&root, "IMG_0001.MOV", b"live movie", &none),
            "2026/2026-12-25/IMG_0001.MOV"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_undated_companion_is_not_guessed_when_two_folders_hold_its_still() {
        let root = scratch("ambiguous-companion");
        let archive = root.join("archive");
        std::fs::create_dir_all(archive.join("2016/2016-05-01")).unwrap();
        std::fs::create_dir_all(archive.join("2026/2026-12-25")).unwrap();
        std::fs::write(archive.join("2016/2016-05-01/IMG_0001.JPG"), b"older still").unwrap();
        std::fs::write(archive.join("2026/2026-12-25/IMG_0001.JPG"), b"newer still").unwrap();
        assert_eq!(companion_folder(&archive, "IMG_0001.MOV"), None);
        assert_eq!(companion_folder(&archive, "IMG_0001.JPG.AAE"), None);
        let none = CaptureHints::default();
        assert_eq!(
            place(&root, "IMG_0001.JPG.AAE", b"adjustments", &none),
            "undated/IMG_0001.JPG.AAE"
        );
        assert_eq!(
            place(&root, "IMG_0001.MOV", b"live movie", &none),
            "undated/IMG_0001.MOV"
        );

        // undated counts as a folder too: a still there and a dated still is
        // still two folders.
        std::fs::create_dir_all(archive.join("undated")).unwrap();
        std::fs::write(archive.join("undated/IMG_0002.JPG"), b"undated still").unwrap();
        std::fs::write(archive.join("2026/2026-12-25/IMG_0002.JPG"), b"dated still").unwrap();
        assert_eq!(companion_folder(&archive, "IMG_0002.MOV"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn stage_bytes(root: &Path, bytes: &[u8]) -> StagedUpload {
        let sha = hex_of(&crate::checksum::sha256_slice(bytes));
        stage_upload(bytes, &root.join("home").join("incoming"), &sha).unwrap()
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("fixtures")
            .join("live-photo")
            .join(name);
        std::fs::read(path).unwrap()
    }

    #[test]
    fn content_identifiers_are_read_from_live_photo_fixtures() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("fixtures")
            .join("live-photo");
        let still = content_identifier(&root.join("IMG_0005.heic"));
        let movie = content_identifier(&root.join("IMG_0005.mov"));
        assert!(still.is_some());
        assert_eq!(still, movie);
    }

    #[test]
    fn a_name_collision_keeps_both_originals_and_retries_are_idempotent() {
        let root = scratch("collision");
        let archive = root.join("archive");
        let hints = CaptureHints {
            device_supplied: Some("2018-05-06T07:08:09"),
            ..CaptureHints::default()
        };
        let first = b"first-original".to_vec();
        let second = b"second-original".to_vec();
        let placed = place_staged_by_capture(
            &stage_bytes(&root, &first),
            &archive,
            "IMG_0001.JPG",
            &hints,
        )
        .unwrap();
        assert_eq!(placed.relative, "2018/2018-05-06/IMG_0001.JPG");
        let repeat = place_staged_by_capture(
            &stage_bytes(&root, &first),
            &archive,
            "IMG_0001.JPG",
            &hints,
        )
        .unwrap();
        assert_eq!(repeat.status, PlaceStatus::AlreadyPresent);
        assert_eq!(repeat.relative, "2018/2018-05-06/IMG_0001.JPG");

        let other = place_staged_by_capture(
            &stage_bytes(&root, &second),
            &archive,
            "IMG_0001.JPG",
            &hints,
        )
        .unwrap();
        assert_eq!(other.status, PlaceStatus::Stored);
        let sha2 = hex_of(&crate::checksum::sha256_slice(&second));
        let expected = format!("2018/2018-05-06/IMG_0001-{}.JPG", &sha2[..8]);
        assert_eq!(other.relative, expected);
        assert_eq!(
            std::fs::read(archive.join("2018/2018-05-06/IMG_0001.JPG")).unwrap(),
            first
        );
        assert_eq!(std::fs::read(archive.join(&expected)).unwrap(), second);
        assert_eq!(sha256_hex(&archive.join(&expected)).unwrap(), sha2);

        let again = place_staged_by_capture(
            &stage_bytes(&root, &second),
            &archive,
            "IMG_0001.JPG",
            &hints,
        )
        .unwrap();
        assert_eq!(again.status, PlaceStatus::AlreadyPresent);
        assert_eq!(again.relative, expected);
        let count = std::fs::read_dir(archive.join("2018/2018-05-06"))
            .unwrap()
            .count();
        assert_eq!(count, 2);

        // A third different original whose 8-hex name is free gets its own name.
        let third = b"third-original".to_vec();
        let third_placed = place_staged_by_capture(
            &stage_bytes(&root, &third),
            &archive,
            "IMG_0001.JPG",
            &hints,
        )
        .unwrap();
        let sha3 = hex_of(&crate::checksum::sha256_slice(&third));
        assert_eq!(
            third_placed.relative,
            format!("2018/2018-05-06/IMG_0001-{}.JPG", &sha3[..8])
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_taken_short_name_falls_back_to_twelve_hex_digits_then_a_counter() {
        let root = scratch("collision-fallback");
        let archive = root.join("archive");
        let dir = archive.join("undated");
        std::fs::create_dir_all(&dir).unwrap();
        let incoming = b"incoming".to_vec();
        let sha = hex_of(&crate::checksum::sha256_slice(&incoming));
        std::fs::write(dir.join("note.txt"), b"occupant").unwrap();
        std::fs::write(
            dir.join(format!("note-{}.txt", &sha[..8])),
            b"other occupant",
        )
        .unwrap();
        let hints = CaptureHints::default();
        let placed =
            place_staged_by_capture(&stage_bytes(&root, &incoming), &archive, "note.txt", &hints)
                .unwrap();
        assert_eq!(placed.relative, format!("undated/note-{}.txt", &sha[..12]));
        // The earlier copy is found again by its fingerprint before any new name.
        let repeat =
            place_staged_by_capture(&stage_bytes(&root, &incoming), &archive, "note.txt", &hints)
                .unwrap();
        assert_eq!(repeat.status, PlaceStatus::AlreadyPresent);
        let fresh = b"fresh".to_vec();
        let fresh_sha = hex_of(&crate::checksum::sha256_slice(&fresh));
        std::fs::write(dir.join("fresh.txt"), b"x").unwrap();
        std::fs::write(dir.join(format!("fresh-{}.txt", &fresh_sha[..8])), b"y").unwrap();
        std::fs::write(dir.join(format!("fresh-{}.txt", &fresh_sha[..12])), b"z").unwrap();
        let placed =
            place_staged_by_capture(&stage_bytes(&root, &fresh), &archive, "fresh.txt", &hints)
                .unwrap();
        assert_eq!(
            placed.relative,
            format!("undated/fresh-{}-2.txt", &fresh_sha[..12])
        );
        let repeat =
            place_staged_by_capture(&stage_bytes(&root, &fresh), &archive, "fresh.txt", &hints)
                .unwrap();
        assert_eq!(repeat.status, PlaceStatus::AlreadyPresent);
        assert_eq!(repeat.relative, placed.relative);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_live_photo_movie_follows_its_still_to_the_disambiguated_name() {
        let root = scratch("collision-live");
        let archive = root.join("archive");
        let hints = CaptureHints {
            device_supplied: Some("2020-01-02T03:04:05"),
            ..CaptureHints::default()
        };
        let still = fixture("IMG_0005.heic");
        let movie = fixture("IMG_0005.mov");
        // Another phone's different photo already uses the same names that day.
        let day = resolve_capture_day(&CaptureHints {
            embedded: embedded_capture_time(&stage_bytes(&root, &still).path, None).as_deref(),
            ..hints
        });
        let folder = archive_relative(day.as_deref(), "x");
        let folder = folder.rsplit_once('/').unwrap().0.to_string();
        std::fs::create_dir_all(archive.join(&folder)).unwrap();
        std::fs::write(
            archive.join(&folder).join("IMG_0005.heic"),
            b"someone else's still",
        )
        .unwrap();
        std::fs::write(
            archive.join(&folder).join("IMG_0005.mov"),
            b"someone else's movie",
        )
        .unwrap();

        let placed = place_staged_by_capture(
            &stage_bytes(&root, &still),
            &archive,
            "IMG_0005.heic",
            &hints,
        )
        .unwrap();
        let sha = hex_of(&crate::checksum::sha256_slice(&still));
        let still_name = format!("IMG_0005-{}.heic", &sha[..8]);
        assert_eq!(placed.relative, format!("{folder}/{still_name}"));

        let moved = place_staged_by_capture(
            &stage_bytes(&root, &movie),
            &archive,
            "IMG_0005.mov",
            &hints,
        )
        .unwrap();
        let (stem, _) = split_extension(&still_name);
        assert_eq!(moved.relative, format!("{folder}/{stem}.mov"));
        assert_eq!(
            std::fs::read(archive.join(&folder).join("IMG_0005.mov")).unwrap(),
            b"someone else's movie"
        );

        let again = place_staged_by_capture(
            &stage_bytes(&root, &movie),
            &archive,
            "IMG_0005.mov",
            &hints,
        )
        .unwrap();
        assert_eq!(again.status, PlaceStatus::AlreadyPresent);
        assert_eq!(again.relative, moved.relative);

        // The .AAE sidecar follows the renamed still too.
        let aae = b"adjustments".to_vec();
        let side = place_staged_by_capture(
            &stage_bytes(&root, &aae),
            &archive,
            "IMG_0005.heic.AAE",
            &hints,
        )
        .unwrap();
        assert_eq!(side.relative, format!("{folder}/{still_name}.AAE"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
