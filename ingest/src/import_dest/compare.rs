// SPDX-License-Identifier: Apache-2.0

//! Read-only SHA-256 multiset comparison of a reference tree and an import.
//!
//! Both trees are opened for reading. This module does not create, rename,
//! or remove anything in either tree. Folder layout is not part of the
//! multiset: the same bytes in a flat reference and in `{YYYY}/{YYYY-MM-DD}`
//! still compare as identical.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::capture::{CaptureClocksSource, CaptureResolution, CivilDay};
use super::{rule, ImportDestError};

/// Options for one comparison. `since_unix_secs` limits the reference side
/// to files whose mtime is at or after that instant.
#[derive(Debug, Clone)]
pub struct CompareOptions {
    pub undated_folder: String,
    pub since_unix_secs: Option<i64>,
    pub dest_offset_seconds: Option<i32>,
    pub today: CivilDay,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            undated_folder: super::registry::DEFAULT_UNDATED_FOLDER.to_string(),
            since_unix_secs: None,
            dest_offset_seconds: None,
            today: CivilDay::today_utc(),
        }
    }
}

/// One file in a comparison report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComparedFile {
    pub name: String,
    pub relative_path: String,
    pub size: u64,
    pub sha256: String,
    pub extension: String,
}

/// The same filename on both sides, with different SHA-256 values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NameHashDifference {
    pub name: String,
    pub reference_sha256: Vec<String>,
    pub albumen_sha256: Vec<String>,
    pub reference: Vec<ComparedFile>,
    pub albumen: Vec<ComparedFile>,
}

/// A file whose day folder does not match its resolved capture day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DayMismatch {
    pub name: String,
    pub relative_path: String,
    pub placed_day: String,
    pub capture_day: String,
}

/// Day-folder check for the Albumen tree, plus every undated item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SortingCheck {
    pub mismatches: Vec<DayMismatch>,
    pub undated: Vec<ComparedFile>,
}

/// The comparison. `identical` is the SHA-256 multiset, independent of paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompareReport {
    pub identical: bool,
    pub in_reference_only: Vec<ComparedFile>,
    pub in_albumen_only: Vec<ComparedFile>,
    pub same_name_different_hash: Vec<NameHashDifference>,
    pub sorting_check: SortingCheck,
}

/// A short text account of `report`. The JSON form is [`CompareReport`].
pub fn summary(report: &CompareReport) -> String {
    let mut text = format!(
        "identical: {}\nin_reference_only: {}\nin_albumen_only: {}\nsame_name_different_hash: {}\nsorting_check:\n  undated: {}\n  mismatches: {}\n",
        report.identical,
        report.in_reference_only.len(),
        report.in_albumen_only.len(),
        report.same_name_different_hash.len(),
        report.sorting_check.undated.len(),
        report.sorting_check.mismatches.len(),
    );
    for file in &report.in_reference_only {
        text.push_str(&format!(
            "reference-only: {} {} {}\n",
            file.relative_path, file.size, file.sha256
        ));
    }
    for file in &report.in_albumen_only {
        text.push_str(&format!(
            "albumen-only: {} {} {}\n",
            file.relative_path, file.size, file.sha256
        ));
    }
    for clash in &report.same_name_different_hash {
        text.push_str(&format!(
            "different-hash: {} reference={} albumen={}\n",
            clash.name,
            clash.reference_sha256.join(","),
            clash.albumen_sha256.join(",")
        ));
    }
    for file in &report.sorting_check.undated {
        text.push_str(&format!("undated: {}\n", file.relative_path));
    }
    for mismatch in &report.sorting_check.mismatches {
        text.push_str(&format!(
            "day-mismatch: {} placed={} capture={}\n",
            mismatch.relative_path, mismatch.placed_day, mismatch.capture_day
        ));
    }
    text
}

/// Hash both trees and compare them. Neither tree is written.
pub fn compare_trees(
    reference: &Path,
    destination: &Path,
    options: &CompareOptions,
    clocks: &dyn CaptureClocksSource,
) -> Result<CompareReport, ImportDestError> {
    let reference_files = walk_files(reference, options.since_unix_secs)?;
    let albumen_files = walk_files(destination, None)?;
    let reference_counts = counts(&reference_files);
    let albumen_counts = counts(&albumen_files);
    let in_reference_only = extras(&reference_files, &albumen_counts);
    let in_albumen_only = extras(&albumen_files, &reference_counts);
    let same_name_different_hash = name_clashes(&reference_files, &albumen_files);
    let sorting_check = sorting(destination, &albumen_files, options, clocks)?;
    Ok(CompareReport {
        identical: reference_counts == albumen_counts,
        in_reference_only,
        in_albumen_only,
        same_name_different_hash,
        sorting_check,
    })
}

fn counts(files: &[ComparedFile]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for file in files {
        *counts.entry(file.sha256.clone()).or_insert(0) += 1;
    }
    counts
}

fn extras(files: &[ComparedFile], other: &BTreeMap<String, usize>) -> Vec<ComparedFile> {
    let mut remaining = other.clone();
    let mut extra = Vec::new();
    for file in files {
        let left = remaining.get(file.sha256.as_str()).copied().unwrap_or(0);
        if left == 0 {
            extra.push(file.clone());
        } else {
            remaining.insert(file.sha256.clone(), left - 1);
        }
    }
    extra
}

fn name_clashes(reference: &[ComparedFile], albumen: &[ComparedFile]) -> Vec<NameHashDifference> {
    let mut names = BTreeMap::<String, (Vec<ComparedFile>, Vec<ComparedFile>)>::new();
    for file in reference {
        names
            .entry(file.name.clone())
            .or_default()
            .0
            .push(file.clone());
    }
    for file in albumen {
        names
            .entry(file.name.clone())
            .or_default()
            .1
            .push(file.clone());
    }
    let mut clashes = Vec::new();
    for (name, (reference_files, albumen_files)) in names {
        if reference_files.is_empty() || albumen_files.is_empty() {
            continue;
        }
        let reference_sha256 = unique_hashes(&reference_files);
        let albumen_sha256 = unique_hashes(&albumen_files);
        if reference_sha256 != albumen_sha256 {
            clashes.push(NameHashDifference {
                name,
                reference_sha256,
                albumen_sha256,
                reference: reference_files,
                albumen: albumen_files,
            });
        }
    }
    clashes
}

fn unique_hashes(files: &[ComparedFile]) -> Vec<String> {
    let mut hashes: Vec<String> = files.iter().map(|file| file.sha256.clone()).collect();
    hashes.sort();
    hashes.dedup();
    hashes
}

fn sorting(
    destination: &Path,
    files: &[ComparedFile],
    options: &CompareOptions,
    clocks: &dyn CaptureClocksSource,
) -> Result<SortingCheck, ImportDestError> {
    let mut mismatches = Vec::new();
    let mut undated = Vec::new();
    for file in files {
        let placed = placed_day(&file.relative_path, &options.undated_folder);
        let full = destination.join(relative_path(&file.relative_path));
        let read = clocks.clocks(&full)?;
        let resolution =
            super::capture::resolve_capture_day(&read, options.today, options.dest_offset_seconds);
        let capture = match &resolution {
            CaptureResolution::Day { day, .. } => day.format(),
            CaptureResolution::Undated { .. } => String::new(),
        };
        let capture_undated = matches!(resolution, CaptureResolution::Undated { .. });
        if placed == Placed::Undated || capture_undated {
            undated.push(file.clone());
        }
        let placed_label = match &placed {
            Placed::Day(day) => day.clone(),
            Placed::Undated => "undated".to_string(),
            Placed::Unknown => String::new(),
        };
        let agrees = match &placed {
            Placed::Day(day) => !capture_undated && day == &capture,
            Placed::Undated => capture_undated,
            Placed::Unknown => capture_undated,
        };
        if !agrees {
            mismatches.push(DayMismatch {
                name: file.name.clone(),
                relative_path: file.relative_path.clone(),
                placed_day: placed_label,
                capture_day: if capture_undated {
                    "undated".to_string()
                } else {
                    capture
                },
            });
        }
    }
    Ok(SortingCheck {
        mismatches,
        undated,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Placed {
    Day(String),
    Undated,
    Unknown,
}

fn placed_day(relative: &str, undated_folder: &str) -> Placed {
    let parts: Vec<&str> = relative
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.contains(&undated_folder) {
        return Placed::Undated;
    }
    let folders = parts
        .split_last()
        .map(|(_, folders)| folders)
        .unwrap_or(&[]);
    for part in folders {
        if let Some(day) = day_folder(part) {
            return Placed::Day(day);
        }
    }
    Placed::Unknown
}

fn day_folder(part: &str) -> Option<String> {
    let bytes = part.as_bytes();
    if bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        return Some(part.to_string());
    }
    if bytes.len() == 8 && bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return Some(format!("{}-{}-{}", &part[0..4], &part[4..6], &part[6..8]));
    }
    None
}

fn walk_files(
    root: &Path,
    since_unix_secs: Option<i64>,
) -> Result<Vec<ComparedFile>, ImportDestError> {
    if !root.is_dir() {
        return Err(rule(format!(
            "comparison folder {} is not a directory",
            root.display()
        )));
    }
    let mut files = Vec::new();
    walk_into(root, root, since_unix_secs, &mut files)?;
    files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    Ok(files)
}

fn walk_into(
    root: &Path,
    dir: &Path,
    since_unix_secs: Option<i64>,
    files: &mut Vec<ComparedFile>,
) -> Result<(), ImportDestError> {
    let entries = fs::read_dir(dir).map_err(|err| crate::IngestError::io(dir, err))?;
    for entry in entries {
        let entry = entry.map_err(|err| crate::IngestError::io(dir, err))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| crate::IngestError::io(&path, err))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk_into(root, &path, since_unix_secs, files)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        if let Some(since) = since_unix_secs {
            let modified = meta
                .modified()
                .map_err(|err| crate::IngestError::io(&path, err))?;
            if unix_secs(modified) < since {
                continue;
            }
        }
        files.push(describe(root, &path, meta.len())?);
    }
    Ok(())
}

fn describe(root: &Path, path: &Path, size: u64) -> Result<ComparedFile, ImportDestError> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| rule(format!("path {} left {}", path.display(), root.display())))?;
    let relative_path = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| rule(format!("filename {} is not utf-8", path.display())))?
        .to_string();
    let extension = name
        .rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(_, ext)| ext.to_string())
        .unwrap_or_default();
    let sha256 = crate::sha256_hex(path)?;
    Ok(ComparedFile {
        name,
        relative_path,
        size,
        sha256,
        extension,
    })
}

fn relative_path(text: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for part in text.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

fn unix_secs(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        Err(err) => -i64::try_from(err.duration().as_secs()).unwrap_or(i64::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_dest::capture::{CaptureClocks, ClockStamp};
    use crate::test_support::Tmp;
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn dated(year: i32, month: u32, day: u32) -> CaptureClocks {
        CaptureClocks {
            date_time_original: Some(ClockStamp::civil(year, month, day, 12, 0, 0)),
            create_date: None,
            video: false,
        }
    }

    fn clock_map(entries: &[(&str, CaptureClocks)]) -> BTreeMap<String, CaptureClocks> {
        entries
            .iter()
            .map(|(name, clocks)| ((*name).to_string(), clocks.clone()))
            .collect()
    }

    fn reader(
        map: &BTreeMap<String, CaptureClocks>,
    ) -> impl Fn(&Path) -> Result<CaptureClocks, ImportDestError> + '_ {
        move |path: &Path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            Ok(map.get(name).cloned().unwrap_or_else(CaptureClocks::empty))
        }
    }

    fn snapshot(root: &Path) -> Vec<(String, u64, String)> {
        let mut rows = Vec::new();
        walk_snap(root, root, &mut rows);
        rows.sort();
        rows
    }

    fn walk_snap(root: &Path, dir: &Path, rows: &mut Vec<(String, u64, String)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                walk_snap(root, &path, rows);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let bytes = fs::read(&path).unwrap();
                rows.push((
                    relative,
                    bytes.len() as u64,
                    crate::checksum::to_hex(&crate::sha256_file(&path).unwrap()),
                ));
            }
        }
    }

    #[test]
    fn identical_multisets_ignore_layout_and_leave_both_trees() {
        let tmp = Tmp::new();
        let reference = tmp.path().join("reference");
        let destination = tmp.path().join("destination");
        fs::create_dir_all(&reference).unwrap();
        fs::create_dir_all(destination.join("2020/2020-05-20")).unwrap();
        fs::write(reference.join("IMG_0001.JPG"), b"still-bytes").unwrap();
        fs::write(reference.join("IMG_0001.AAE"), b"sidecar").unwrap();
        fs::write(
            destination.join("2020/2020-05-20/IMG_0001.JPG"),
            b"still-bytes",
        )
        .unwrap();
        fs::write(destination.join("2020/2020-05-20/IMG_0001.AAE"), b"sidecar").unwrap();
        let before_reference = snapshot(&reference);
        let before_destination = snapshot(&destination);
        let map = clock_map(&[
            ("IMG_0001.JPG", dated(2020, 5, 20)),
            ("IMG_0001.AAE", dated(2020, 5, 20)),
        ]);
        let report = compare_trees(
            &reference,
            &destination,
            &CompareOptions::default(),
            &reader(&map),
        )
        .unwrap();
        assert!(report.identical);
        assert!(report.in_reference_only.is_empty());
        assert!(report.in_albumen_only.is_empty());
        assert!(report.same_name_different_hash.is_empty());
        assert!(report.sorting_check.mismatches.is_empty());
        assert!(report.sorting_check.undated.is_empty());
        assert_eq!(snapshot(&reference), before_reference);
        assert_eq!(snapshot(&destination), before_destination);
        let text = summary(&report);
        assert!(text.contains("identical: true"));
    }

    #[test]
    fn reports_a_missing_companion_an_extra_file_and_a_hash_clash() {
        let tmp = Tmp::new();
        let reference = tmp.path().join("reference");
        let destination = tmp.path().join("destination");
        fs::create_dir_all(destination.join("2020/2020-05-20")).unwrap();
        fs::create_dir_all(&reference).unwrap();
        fs::write(reference.join("IMG_0001.JPG"), b"still").unwrap();
        fs::write(reference.join("IMG_0001.AAE"), b"missing-sidecar").unwrap();
        fs::write(reference.join("note.jpg"), b"reference-note").unwrap();
        fs::write(destination.join("2020/2020-05-20/IMG_0001.JPG"), b"still").unwrap();
        fs::write(
            destination.join("2020/2020-05-20/note.jpg"),
            b"albumen-note",
        )
        .unwrap();
        fs::write(destination.join("2020/2020-05-20/extra.txt"), b"extra").unwrap();
        let before_reference = snapshot(&reference);
        let before_destination = snapshot(&destination);
        let map = clock_map(&[
            ("IMG_0001.JPG", dated(2020, 5, 20)),
            ("note.jpg", dated(2020, 5, 20)),
            ("extra.txt", dated(2020, 5, 20)),
        ]);
        let report = compare_trees(
            &reference,
            &destination,
            &CompareOptions::default(),
            &reader(&map),
        )
        .unwrap();
        assert!(!report.identical);
        let missing = report
            .in_reference_only
            .iter()
            .find(|file| file.name == "IMG_0001.AAE")
            .expect("missing companion");
        assert_eq!(missing.extension, "AAE");
        assert_eq!(missing.size, b"missing-sidecar".len() as u64);
        assert!(report
            .in_reference_only
            .iter()
            .any(|file| file.name == "note.jpg"));
        assert!(report
            .in_albumen_only
            .iter()
            .any(|file| file.name == "extra.txt"));
        assert!(report
            .in_albumen_only
            .iter()
            .any(|file| file.name == "note.jpg"));
        assert_eq!(report.same_name_different_hash.len(), 1);
        let clash = &report.same_name_different_hash[0];
        assert_eq!(clash.name, "note.jpg");
        assert_ne!(clash.reference_sha256, clash.albumen_sha256);
        assert_eq!(clash.reference_sha256.len(), 1);
        assert_eq!(clash.albumen_sha256.len(), 1);
        assert_eq!(snapshot(&reference), before_reference);
        assert_eq!(snapshot(&destination), before_destination);
    }

    #[test]
    fn lists_an_undated_item_and_a_day_mismatch() {
        let tmp = Tmp::new();
        let reference = tmp.path().join("reference");
        let destination = tmp.path().join("destination");
        fs::create_dir_all(destination.join("unsorted")).unwrap();
        fs::create_dir_all(destination.join("2020/2020-05-21")).unwrap();
        fs::create_dir_all(&reference).unwrap();
        fs::write(reference.join("plain.jpg"), b"plain").unwrap();
        fs::write(reference.join("shifted.jpg"), b"shifted").unwrap();
        fs::write(destination.join("unsorted/plain.jpg"), b"plain").unwrap();
        fs::write(destination.join("2020/2020-05-21/shifted.jpg"), b"shifted").unwrap();
        let map = clock_map(&[
            ("plain.jpg", CaptureClocks::empty()),
            ("shifted.jpg", dated(2020, 5, 20)),
        ]);
        let report = compare_trees(
            &reference,
            &destination,
            &CompareOptions::default(),
            &reader(&map),
        )
        .unwrap();
        assert!(report.identical);
        assert_eq!(report.sorting_check.undated.len(), 1);
        assert_eq!(
            report.sorting_check.undated[0].relative_path,
            "unsorted/plain.jpg"
        );
        assert_eq!(report.sorting_check.mismatches.len(), 1);
        assert_eq!(
            report.sorting_check.mismatches[0].relative_path,
            "2020/2020-05-21/shifted.jpg"
        );
        assert_eq!(report.sorting_check.mismatches[0].placed_day, "2020-05-21");
        assert_eq!(report.sorting_check.mismatches[0].capture_day, "2020-05-20");
    }

    #[test]
    fn since_keeps_only_reference_files_added_after_the_timestamp() {
        let tmp = Tmp::new();
        let reference = tmp.path().join("reference");
        let destination = tmp.path().join("destination");
        fs::create_dir_all(&reference).unwrap();
        fs::create_dir_all(destination.join("2020/2020-05-20")).unwrap();
        let older = reference.join("old.jpg");
        let newer = reference.join("new.jpg");
        fs::write(&older, b"old").unwrap();
        fs::write(&newer, b"new").unwrap();
        fs::write(destination.join("2020/2020-05-20/new.jpg"), b"new").unwrap();
        let old_time = UNIX_EPOCH + Duration::from_secs(1_000);
        let new_time = UNIX_EPOCH + Duration::from_secs(5_000);
        crate::dest::set_mtime(&older, old_time).unwrap();
        crate::dest::set_mtime(&newer, new_time).unwrap();
        let map = clock_map(&[("new.jpg", dated(2020, 5, 20))]);
        let options = CompareOptions {
            since_unix_secs: Some(4_000),
            ..CompareOptions::default()
        };
        let before = snapshot(&reference);
        let report = compare_trees(&reference, &destination, &options, &reader(&map)).unwrap();
        assert!(report.identical);
        assert!(report.in_reference_only.is_empty());
        assert_eq!(snapshot(&reference), before);
    }
}
