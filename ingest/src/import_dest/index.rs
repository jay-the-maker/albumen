// SPDX-License-Identifier: Apache-2.0

//! Per-destination fingerprint index.
//!
//! The index lives in the data folder. A walk of the destination only reads.
//! Modification time decides whether a stored SHA-256 can be reused. It is
//! not a capture day. Albumen partials are left out of the index.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::receipt::is_strict_partial;
use super::registry::ImportDestination;
use super::state::{read_optional, write_atomic};
use super::{rule, ImportDestError};

/// One file already in a destination, wherever it was placed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub relative_path: String,
    pub size: u64,
    /// Decimal Unix nanoseconds. Change detection only.
    pub mtime_ns: String,
    pub sha256: String,
}

/// The fingerprints for one destination, ordered by relative path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintIndex {
    pub destination_id: String,
    pub entries: Vec<Fingerprint>,
}

/// Refresh the index. Unchanged size and mtime keep the stored SHA-256.
pub fn update_index(
    data_dir: &Path,
    dest: &ImportDestination,
) -> Result<FingerprintIndex, ImportDestError> {
    let previous = load(data_dir, &dest.id)?;
    let index = scan(&dest.root_path(), &dest.id, previous.as_ref(), false)?;
    save(data_dir, &index)?;
    Ok(index)
}

/// Hash every file again and write that index.
///
/// On a tree that has not changed, this matches [`update_index`].
pub fn rebuild_index(
    data_dir: &Path,
    dest: &ImportDestination,
) -> Result<FingerprintIndex, ImportDestError> {
    let index = scan(&dest.root_path(), &dest.id, None, true)?;
    save(data_dir, &index)?;
    Ok(index)
}

/// Remember a file this placement just published.
pub(crate) fn note_stored(
    data_dir: &Path,
    destination_id: &str,
    root: &Path,
    relative: &str,
) -> Result<(), ImportDestError> {
    let path = super::receipt::safe_join(root, relative)
        .ok_or_else(|| rule(format!("refusing index path {relative}")))?;
    let found = fingerprint_of(root, &path)?;
    let mut index = load(data_dir, destination_id)?.unwrap_or(FingerprintIndex {
        destination_id: destination_id.to_string(),
        entries: Vec::new(),
    });
    if let Some(existing) = index
        .entries
        .iter_mut()
        .find(|entry| entry.relative_path == found.relative_path)
    {
        *existing = found;
    } else {
        index.entries.push(found);
    }
    index
        .entries
        .sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    save(data_dir, &index)
}

pub(crate) fn find_sha<'a>(index: &'a FingerprintIndex, sha256: &str) -> Option<&'a Fingerprint> {
    index.entries.iter().find(|entry| entry.sha256 == sha256)
}

fn scan(
    root: &Path,
    destination_id: &str,
    previous: Option<&FingerprintIndex>,
    full: bool,
) -> Result<FingerprintIndex, ImportDestError> {
    let mut paths = Vec::new();
    if root.is_dir() {
        collect(root, root, &mut paths)?;
    }
    paths.sort();
    let prior: BTreeMap<&str, &Fingerprint> = previous
        .map(|index| {
            index
                .entries
                .iter()
                .map(|entry| (entry.relative_path.as_str(), entry))
                .collect()
        })
        .unwrap_or_default();
    let mut entries = Vec::with_capacity(paths.len());
    for relative in paths {
        let path = root.join(Path::new(&relative));
        let meta = fs::symlink_metadata(&path).map_err(|err| crate::IngestError::io(&path, err))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let size = meta.len();
        let mtime_ns = mtime_ns(&path)?;
        let sha256 = if !full {
            prior.get(relative.as_str()).and_then(|prior| {
                if prior.size == size && prior.mtime_ns == mtime_ns {
                    Some(prior.sha256.clone())
                } else {
                    None
                }
            })
        } else {
            None
        };
        let sha256 = match sha256 {
            Some(sha) => sha,
            None => crate::sha256_hex(&path)?,
        };
        entries.push(Fingerprint {
            relative_path: relative,
            size,
            mtime_ns,
            sha256,
        });
    }
    Ok(FingerprintIndex {
        destination_id: destination_id.to_string(),
        entries,
    })
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), ImportDestError> {
    let entries = fs::read_dir(dir).map_err(|err| crate::IngestError::io(dir, err))?;
    for entry in entries {
        let entry = entry.map_err(|err| crate::IngestError::io(dir, err))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if is_strict_partial(name) {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| crate::IngestError::io(&path, err))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect(root, &path, out)?;
            continue;
        }
        if meta.is_file() {
            out.push(relative_path(root, &path)?);
        }
    }
    Ok(())
}

fn fingerprint_of(root: &Path, path: &Path) -> Result<Fingerprint, ImportDestError> {
    let meta = fs::symlink_metadata(path).map_err(|err| crate::IngestError::io(path, err))?;
    if !meta.is_file() {
        return Err(rule(format!(
            "index entry is not a file: {}",
            path.display()
        )));
    }
    Ok(Fingerprint {
        relative_path: relative_path(root, path)?,
        size: meta.len(),
        mtime_ns: mtime_ns(path)?,
        sha256: crate::sha256_hex(path)?,
    })
}

fn mtime_ns(path: &Path) -> Result<String, ImportDestError> {
    let mtime = crate::mtime::mtime_of(path)?;
    Ok(crate::mtime::to_unix_nanos(mtime).to_string())
}

fn relative_path(root: &Path, path: &Path) -> Result<String, ImportDestError> {
    let relative = path.strip_prefix(root).map_err(|_| {
        rule(format!(
            "a file escaped the destination: {}",
            path.display()
        ))
    })?;
    let text = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if text.is_empty() {
        return Err(rule("refusing an empty index path"));
    }
    Ok(text)
}

fn index_file(data_dir: &Path, destination_id: &str) -> Result<PathBuf, ImportDestError> {
    if destination_id.is_empty()
        || destination_id.contains('/')
        || destination_id.contains('\\')
        || destination_id.contains("..")
    {
        return Err(rule("refusing a destination id in the index path"));
    }
    Ok(data_dir
        .join("import-indexes")
        .join(format!("{destination_id}.json")))
}

fn load(
    data_dir: &Path,
    destination_id: &str,
) -> Result<Option<FingerprintIndex>, ImportDestError> {
    let path = index_file(data_dir, destination_id)?;
    let Some(bytes) = read_optional(&path)? else {
        return Ok(None);
    };
    let index: FingerprintIndex = serde_json::from_slice(&bytes)
        .map_err(|err| rule(format!("import index {}: {err}", path.display())))?;
    Ok(Some(index))
}

fn save(data_dir: &Path, index: &FingerprintIndex) -> Result<(), ImportDestError> {
    let path = index_file(data_dir, &index.destination_id)?;
    let bytes = serde_json::to_vec_pretty(index).map_err(|err| rule(err.to_string()))?;
    write_atomic(&path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Tmp;
    use std::collections::BTreeMap;

    fn dest(root: &Path, id: &str) -> ImportDestination {
        ImportDestination {
            id: id.to_string(),
            label: "Camera roll".to_string(),
            root: root.display().to_string(),
            layout: "{YYYY}/{YYYY-MM-DD}".to_string(),
            undated_folder: "unsorted".to_string(),
            timezone: None,
            dedup_across_names: false,
            reserve_bytes: 0,
            reserve_percent: 0,
            volume: super::super::volume::VolumeIdentity::default(),
        }
    }

    fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        if !root.exists() {
            return out;
        }
        walk(root, root, &mut out);
        out
    }

    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                walk(root, &path, out);
            } else if meta.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }

    #[test]
    fn incremental_update_matches_a_full_rebuild() {
        let tmp = Tmp::new();
        let home = tmp.path().join("home");
        let photos = tmp.path().join("photos");
        fs::create_dir_all(photos.join("2020/2020-05-20")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(photos.join("2020/2020-05-20/a.jpg"), b"alpha").unwrap();
        fs::write(photos.join("unsorted-note.txt"), b"note").unwrap();
        fs::write(
            photos.join(".keep.jpg.albumen-partial-abcdef01"),
            b"partial",
        )
        .unwrap();
        let before = tree(&photos);
        let record = dest(&photos, "dest-index");
        let updated = update_index(&home, &record).unwrap();
        let rebuilt = rebuild_index(&home, &record).unwrap();
        assert_eq!(updated.entries, rebuilt.entries);
        assert_eq!(updated.entries.len(), 2);
        assert!(updated
            .entries
            .iter()
            .all(|entry| !entry.relative_path.contains("albumen-partial")));
        assert_eq!(tree(&photos), before);
        assert!(home.join("import-indexes/dest-index.json").is_file());
        assert!(!photos.join("import-indexes").exists());

        fs::write(photos.join("2020/2020-05-20/a.jpg"), b"alpha-2").unwrap();
        fs::write(photos.join("2020/2020-05-20/b.jpg"), b"bravo").unwrap();
        fs::remove_file(photos.join("unsorted-note.txt")).unwrap();
        let incremental = update_index(&home, &record).unwrap();
        let bytes = fs::read(home.join("import-indexes/dest-index.json")).unwrap();
        let full = rebuild_index(&home, &record).unwrap();
        let again = fs::read(home.join("import-indexes/dest-index.json")).unwrap();
        assert_eq!(incremental.entries, full.entries);
        assert_eq!(bytes, again);
        let names: Vec<_> = full
            .entries
            .iter()
            .map(|entry| entry.relative_path.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["2020/2020-05-20/a.jpg", "2020/2020-05-20/b.jpg"]
        );
        assert_eq!(
            full.entries[0].sha256,
            crate::sha256_hex(&photos.join("2020/2020-05-20/a.jpg")).unwrap()
        );
    }
}
