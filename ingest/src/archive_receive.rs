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
}
