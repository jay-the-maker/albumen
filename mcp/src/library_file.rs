// SPDX-License-Identifier: Apache-2.0

//! Open one file inside a library. The file is only read.
//!
//! A relative path that climbs out, an absolute path, or a symlink is refused
//! before the bytes are read. The library directory is not modified.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use albumen_ingest::SourceRoot;

/// `true` when `relative` is not a path inside the library.
pub fn relative_rejected(relative: &str) -> bool {
    if relative.is_empty() || relative.len() > 4096 {
        return true;
    }
    if relative.starts_with('/') || relative.starts_with('\\') || relative.contains('\0') {
        return true;
    }
    let path = Path::new(relative);
    if path.is_absolute() {
        return true;
    }
    let mut parts = 0usize;
    for part in relative.split(['/', '\\']) {
        if part.is_empty() || part == "." || part == ".." {
            return true;
        }
        parts += 1;
    }
    parts == 0
}

/// The regular file at `relative`, or a status when the path is refused.
///
/// `400` is a path that is not inside the library. `403` is a symlink or a
/// path that leaves the library. `404` is a missing file.
pub fn open_library_file(library: &Path, relative: &str) -> Result<PathBuf, u16> {
    if relative_rejected(relative) {
        return Err(400);
    }
    let root = SourceRoot::open(library).map_err(|_| 404u16)?;
    let canonical = root.canonical().to_path_buf();
    let mut current = canonical.clone();
    for part in relative.split(['/', '\\']) {
        current.push(part);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(404),
            Err(_) => return Err(403),
        };
        if meta.file_type().is_symlink() {
            return Err(403);
        }
        if !current.starts_with(&canonical) {
            return Err(403);
        }
        if !meta.is_dir() && !meta.is_file() {
            return Err(403);
        }
    }
    let meta = fs::symlink_metadata(&current).map_err(|_| 404u16)?;
    if !meta.is_file() {
        return Err(404);
    }
    Ok(current)
}
