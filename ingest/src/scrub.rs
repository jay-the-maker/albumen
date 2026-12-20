// SPDX-License-Identifier: Apache-2.0

//! Read-only library scrub against a GNU `SHA256SUMS` manifest.
//!
//! The library is opened through [`crate::source::SourceRoot`]. Each stored
//! file is hashed once, in relative-path order, and compared with the
//! manifest by merging the two sorted streams. Bytes, mtime, and mode stay
//! as they are. The JSONL report and `latest.json` are written outside the
//! library so a later repair can read the same records.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::dest;
use crate::error::IngestError;
use crate::manifest::{default_manifest_path, hash_relative, Sha256SumsReader, SHA256SUMS_NAME};
use crate::source::SourceRoot;

/// Schema name written to `latest.json`.
pub const SCRUB_SCHEMA: &str = "albumen-scrub/1";

/// Outcome of one scrub pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScrubSummary {
    pub schema: String,
    pub started_at: String,
    pub finished_at: String,
    pub library: String,
    pub manifest: String,
    pub report: String,
    pub ok: u64,
    pub corrupted: u64,
    pub missing: u64,
    pub untracked: u64,
    pub bytes_checked: u64,
}

impl ScrubSummary {
    /// systemd, cron, and scripts treat a corrupted or missing file as a failure.
    pub fn exit_code(&self) -> u8 {
        if self.corrupted == 0 && self.missing == 0 {
            0
        } else {
            2
        }
    }
}

#[derive(Debug, Serialize)]
struct ScrubRecord {
    status: &'static str,
    path: String,
    expected_sha256: String,
    actual_sha256: String,
    bytes: u64,
}

/// Choose the manifest: `--manifest`, then `<library>/SHA256SUMS`, then the
/// default file under the data folder.
pub fn resolve_manifest(
    library: &Path,
    explicit: Option<&Path>,
    data_dir: &Path,
) -> Result<PathBuf, IngestError> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(IngestError::io(
            path,
            std::io::Error::new(std::io::ErrorKind::NotFound, "manifest does not exist"),
        ));
    }
    let beside = library.join(SHA256SUMS_NAME);
    if beside.is_file() {
        return Ok(beside);
    }
    let fallback = default_manifest_path(data_dir, library);
    if fallback.is_file() {
        return Ok(fallback);
    }
    Err(IngestError::store(
        "scrub",
        library.display().to_string(),
        format!(
            "no SHA256SUMS at {} or {}",
            beside.display(),
            fallback.display()
        ),
    ))
}

/// Default report directory: `<data>/scrub`.
pub fn default_report_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("scrub")
}

/// Re-hash `library` and write the shared scrub report.
///
/// `report_dir` is refused when it resolves inside the library. Every file
/// in the library is left as it is.
pub fn scrub_library(
    library: &SourceRoot,
    manifest: &Path,
    report_dir: &Path,
) -> Result<ScrubSummary, IngestError> {
    library.refuse_destination(report_dir)?;
    dest::create_dir_all(report_dir)?;

    let started = SystemTime::now();
    let started_at = iso8601_utc(started);
    let stamp = report_stamp(started);
    let report_path = report_dir.join(format!("{stamp}.jsonl"));
    let latest_path = report_dir.join("latest.json");

    let skip_manifest = manifest_relative(library, manifest);
    let mut report = dest::create_file(&report_path)?;
    let mut reader = Sha256SumsReader::open(manifest)?;
    let mut next_manifest = reader.next_entry()?;

    let mut summary = ScrubSummary {
        schema: SCRUB_SCHEMA.to_string(),
        started_at: started_at.clone(),
        finished_at: started_at,
        library: library.canonical().display().to_string(),
        manifest: manifest.display().to_string(),
        report: report_path.display().to_string(),
        ok: 0,
        corrupted: 0,
        missing: 0,
        untracked: 0,
        bytes_checked: 0,
    };

    let mut walk_error = None;
    library.walk(None, &mut |relative| {
        if skip_manifest.as_deref() == Some(relative) {
            return true;
        }
        loop {
            match next_manifest.as_ref() {
                Some(entry) if entry.relative_path.as_str() < relative => {
                    if let Err(err) = write_missing(&mut report, entry, &mut summary) {
                        walk_error = Some(err);
                        return false;
                    }
                    match reader.next_entry() {
                        Ok(next) => next_manifest = next,
                        Err(err) => {
                            walk_error = Some(err);
                            return false;
                        }
                    }
                }
                Some(entry) if entry.relative_path.as_str() == relative => {
                    match hash_relative(library, relative) {
                        Ok((actual, bytes)) => {
                            summary.bytes_checked += bytes;
                            let status = if actual == entry.sha256 {
                                summary.ok += 1;
                                "ok"
                            } else {
                                summary.corrupted += 1;
                                "corrupted"
                            };
                            let record = ScrubRecord {
                                status,
                                path: relative.to_string(),
                                expected_sha256: entry.sha256.clone(),
                                actual_sha256: actual,
                                bytes,
                            };
                            if let Err(err) = write_record(&mut report, &report_path, &record) {
                                walk_error = Some(err);
                                return false;
                            }
                        }
                        Err(err) => {
                            walk_error = Some(err);
                            return false;
                        }
                    }
                    match reader.next_entry() {
                        Ok(next) => next_manifest = next,
                        Err(err) => {
                            walk_error = Some(err);
                            return false;
                        }
                    }
                    break;
                }
                _ => {
                    match hash_relative(library, relative) {
                        Ok((actual, bytes)) => {
                            summary.bytes_checked += bytes;
                            summary.untracked += 1;
                            let record = ScrubRecord {
                                status: "untracked",
                                path: relative.to_string(),
                                expected_sha256: String::new(),
                                actual_sha256: actual,
                                bytes,
                            };
                            if let Err(err) = write_record(&mut report, &report_path, &record) {
                                walk_error = Some(err);
                                return false;
                            }
                        }
                        Err(err) => {
                            walk_error = Some(err);
                            return false;
                        }
                    }
                    break;
                }
            }
        }
        true
    })?;
    if let Some(err) = walk_error {
        dest::remove_file_best_effort(&report_path);
        return Err(err);
    }

    while let Some(entry) = next_manifest {
        write_missing(&mut report, &entry, &mut summary)?;
        next_manifest = reader.next_entry()?;
    }

    report
        .sync_all()
        .map_err(|err| IngestError::io(&report_path, err))?;
    drop(report);

    summary.finished_at = iso8601_utc(SystemTime::now());
    let latest = serde_json::to_vec_pretty(&summary).map_err(|err| {
        IngestError::store("scrub", latest_path.display().to_string(), err.to_string())
    })?;
    dest::write_atomic(&latest_path, &latest)?;
    dest::sync_dir(report_dir)?;
    Ok(summary)
}

fn write_missing(
    report: &mut fs::File,
    entry: &crate::manifest::Sha256SumEntry,
    summary: &mut ScrubSummary,
) -> Result<(), IngestError> {
    summary.missing += 1;
    let record = ScrubRecord {
        status: "missing",
        path: entry.relative_path.clone(),
        expected_sha256: entry.sha256.clone(),
        actual_sha256: String::new(),
        bytes: 0,
    };
    write_record(report, Path::new(&summary.report), &record)
}

fn write_record(
    report: &mut fs::File,
    path: &Path,
    record: &ScrubRecord,
) -> Result<(), IngestError> {
    let mut line = serde_json::to_string(record)
        .map_err(|err| IngestError::store("scrub", path.display().to_string(), err.to_string()))?;
    line.push('\n');
    report
        .write_all(line.as_bytes())
        .map_err(|err| IngestError::io(path, err))
}

fn manifest_relative(library: &SourceRoot, manifest: &Path) -> Option<String> {
    let canonical = manifest.canonicalize().ok()?;
    let relative = canonical.strip_prefix(library.canonical()).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_str()?.to_string()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn iso8601_utc(time: SystemTime) -> String {
    let secs = unix_secs(time);
    let (year, month, day, hour, minute, second) = civil_from_unix(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn report_stamp(time: SystemTime) -> String {
    let secs = unix_secs(time);
    let (year, month, day, hour, minute, second) = civil_from_unix(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}-{minute:02}-{second:02}Z")
}

fn unix_secs(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::write_library_sha256sums;
    use crate::test_support::{write_file, Tmp};
    use std::time::Duration;

    fn mtime() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_600_000_000)
    }

    fn plant_library(root: &Path) -> PathBuf {
        let library = root.join("library");
        fs::create_dir_all(library.join("2024").join("2024-06-01")).unwrap();
        write_file(
            &library.join("2024").join("2024-06-01"),
            "IMG 0001.jpg",
            b"jpeg-bytes",
            mtime(),
        );
        write_file(&library, "note with spaces.txt", b"note-bytes", mtime());
        library
    }

    fn snapshot(path: &Path) -> (Vec<u8>, SystemTime, u32) {
        let bytes = fs::read(path).unwrap();
        let meta = fs::metadata(path).unwrap();
        let mtime = meta.modified().unwrap();
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::MetadataExt;
            meta.mode()
        };
        #[cfg(not(unix))]
        let mode = 0;
        (bytes, mtime, mode)
    }

    #[test]
    fn clean_library_scrub_exits_zero_and_leaves_files() {
        let tmp = Tmp::new();
        let library = plant_library(tmp.path());
        let photo = library.join("2024/2024-06-01/IMG 0001.jpg");
        let before = snapshot(&photo);
        let source = SourceRoot::open(&library).unwrap();
        let manifest = tmp.path().join("library.sha256");
        write_library_sha256sums(&source, &manifest).unwrap();
        let report_dir = tmp.path().join("scrub");
        let summary = scrub_library(&source, &manifest, &report_dir).unwrap();
        assert_eq!(summary.ok, 2);
        assert_eq!(summary.corrupted, 0);
        assert_eq!(summary.missing, 0);
        assert_eq!(summary.untracked, 0);
        assert_eq!(summary.exit_code(), 0);
        assert_eq!(snapshot(&photo), before);
        let latest: serde_json::Value =
            serde_json::from_slice(&fs::read(report_dir.join("latest.json")).unwrap()).unwrap();
        assert_eq!(latest["schema"], SCRUB_SCHEMA);
        assert_eq!(latest["ok"], 2);
    }

    #[test]
    fn flipped_byte_is_corrupted_and_file_stays() {
        let tmp = Tmp::new();
        let library = plant_library(tmp.path());
        let photo = library.join("note with spaces.txt");
        let source = SourceRoot::open(&library).unwrap();
        let manifest = tmp.path().join("library.sha256");
        write_library_sha256sums(&source, &manifest).unwrap();
        let mut bytes = fs::read(&photo).unwrap();
        bytes[0] ^= 0xff;
        fs::write(&photo, &bytes).unwrap();
        crate::mtime::set_mtime(&photo, mtime()).unwrap();
        let before = snapshot(&photo);
        let report_dir = tmp.path().join("scrub");
        let summary = scrub_library(&source, &manifest, &report_dir).unwrap();
        assert_eq!(summary.corrupted, 1);
        assert_eq!(summary.exit_code(), 2);
        assert_eq!(snapshot(&photo), before);
        let report = fs::read_to_string(&summary.report).unwrap();
        let line = report
            .lines()
            .find(|line| line.contains("\"status\":\"corrupted\""))
            .expect("corrupted record");
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["path"], "note with spaces.txt");
        assert_eq!(value["expected_sha256"].as_str().unwrap().len(), 64);
        assert_eq!(value["actual_sha256"].as_str().unwrap().len(), 64);
        assert_ne!(value["expected_sha256"], value["actual_sha256"]);
    }

    #[test]
    fn missing_and_untracked_files_are_named() {
        let tmp = Tmp::new();
        let library = plant_library(tmp.path());
        let source = SourceRoot::open(&library).unwrap();
        let manifest = tmp.path().join("library.sha256");
        write_library_sha256sums(&source, &manifest).unwrap();
        fs::remove_file(library.join("note with spaces.txt")).unwrap();
        write_file(&library, "extra.txt", b"new-bytes", mtime());
        let report_dir = tmp.path().join("scrub");
        let summary = scrub_library(&source, &manifest, &report_dir).unwrap();
        assert_eq!(summary.missing, 1);
        assert_eq!(summary.untracked, 1);
        assert_eq!(summary.ok, 1);
        assert_eq!(summary.exit_code(), 2);
        let report = fs::read_to_string(&summary.report).unwrap();
        assert!(report.contains("\"status\":\"missing\""), "{report}");
        assert!(report.contains("\"status\":\"untracked\""), "{report}");
        let missing: serde_json::Value = report
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .find(|value: &serde_json::Value| value["status"] == "missing")
            .unwrap();
        assert_eq!(missing["path"], "note with spaces.txt");
        assert_eq!(missing["expected_sha256"].as_str().unwrap().len(), 64);
        let untracked: serde_json::Value = report
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .find(|value: &serde_json::Value| value["status"] == "untracked")
            .unwrap();
        assert_eq!(untracked["path"], "extra.txt");
        assert_eq!(untracked["actual_sha256"].as_str().unwrap().len(), 64);
    }

    #[test]
    fn report_dir_inside_library_is_refused() {
        let tmp = Tmp::new();
        let library = plant_library(tmp.path());
        let source = SourceRoot::open(&library).unwrap();
        let manifest = tmp.path().join("library.sha256");
        write_library_sha256sums(&source, &manifest).unwrap();
        let inside = library.join("scrub");
        let err = scrub_library(&source, &manifest, &inside).unwrap_err();
        assert!(matches!(err, IngestError::DestinationInsideSource { .. }));
        assert!(!inside.exists());
    }
}
