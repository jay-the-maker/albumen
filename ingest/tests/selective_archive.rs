// SPDX-License-Identifier: Apache-2.0

//! Integration tests for selective archive locations and capture-date filtering.
//! All fixtures are synthetic bytes; photo folders are never written to.

use std::collections::HashMap;
use std::fs::{self, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use albumen_ingest::import_dest::CivilDay;
use albumen_ingest::{
    format_report, list_archive_configs, load_archive_config, run_archive, save_archive_config,
    sha256_hex, ArchiveLocationConfig, ArchiveOptions, ArchiveReport, ArchiveRules,
    ArchiveSelection, ArchiveSelector, DateProbe, FixedDates, FreeSpace, IngestError, Preset,
};

struct WideOpen;

impl FreeSpace for WideOpen {
    fn available(&self, _path: &Path) -> Result<u64, IngestError> {
        Ok(u64::MAX / 4)
    }
}

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "albumen-selective-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_synthetic(dir: &Path, rel: &str, content: &[u8]) -> PathBuf {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, content).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000)))
        .unwrap();
    path
}

fn collect_media_files(root: &Path) -> Vec<String> {
    collect_files(root)
        .into_iter()
        .filter(|p| p != "SHA256SUMS" && p != "SHA256SUMS.sources.jsonl")
        .collect()
}

fn collect_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push(rel);
            }
        }
    }
    walk(root, root, &mut out);
    out.sort();
    out
}

/// Multi-year synthetic library: 2015, 2016 (loose + event subfolders across months),
/// 2017, and an undated file.
fn build_multi_year_library(src: &Path) -> FixedDates {
    write_synthetic(src, "IMG_2015_01.jpg", b"synthetic-2015-winter");
    write_synthetic(src, "Trips/2015_Paris/IMG_2015_02.jpg", b"synthetic-2015-paris");

    write_synthetic(src, "IMG_2016_loose.jpg", b"synthetic-2016-jan-loose");
    write_synthetic(src, "Events/Spring/IMG_2016_may.jpg", b"synthetic-2016-may-event");
    write_synthetic(src, "Events/Summer/IMG_2016_jun.jpg", b"synthetic-2016-jun-event");
    write_synthetic(src, "Events/Fall/IMG_2016_oct.jpg", b"synthetic-2016-oct-event");

    write_synthetic(src, "IMG_2017_01.jpg", b"synthetic-2017-march");
    write_synthetic(src, "Events/Holiday/IMG_2017_02.jpg", b"synthetic-2017-dec");

    write_synthetic(src, "Misc/scan_nodate.jpg", b"synthetic-undated-scan");

    let mut by_name = HashMap::new();
    by_name.insert("IMG_2015_01.jpg".into(), CivilDay::new(2015, 2, 14));
    by_name.insert("IMG_2015_02.jpg".into(), CivilDay::new(2015, 8, 9));
    by_name.insert("IMG_2016_loose.jpg".into(), CivilDay::new(2016, 1, 5));
    by_name.insert("IMG_2016_may.jpg".into(), CivilDay::new(2016, 5, 18));
    by_name.insert("IMG_2016_jun.jpg".into(), CivilDay::new(2016, 6, 22));
    by_name.insert("IMG_2016_oct.jpg".into(), CivilDay::new(2016, 10, 31));
    by_name.insert("IMG_2017_01.jpg".into(), CivilDay::new(2017, 3, 12));
    by_name.insert("IMG_2017_02.jpg".into(), CivilDay::new(2017, 12, 25));
    // scan_nodate.jpg intentionally omitted -> undated (None)
    FixedDates { by_name }
}

fn run_with_rules(
    source: &Path,
    dest: &Path,
    data_dir: &Path,
    rules: ArchiveRules,
    dates: &dyn DateProbe,
    dry_run: bool,
) -> ArchiveReport {
    let dest_str = dest.to_string_lossy().to_string();
    let opts = ArchiveOptions {
        source,
        dest: &dest_str,
        rules,
        dry_run,
        resume: true,
        reserve_bytes: 0,
        data_dir,
        user_meta_dir: None,
        dates,
        space: &WideOpen,
        control: None,
        synthetic_bytes: None,
        eta_for: None,
    };
    run_archive(&opts, &mut |_| {}).unwrap()
}

#[test]
fn selective_year_copies_only_selected_is_idempotent_and_expands_cleanly() {
    let tmp = TmpDir::new("year-expand");
    let src = tmp.path().join("source");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    let dates = build_multi_year_library(&src);
    let src_before = collect_files(&src);

    // Save config in data_dir (never in source photo folder)
    let mut cfg = ArchiveLocationConfig::new("local-nas", dest.to_string_lossy()).unwrap();
    cfg.selection = ArchiveSelection::selected(vec![ArchiveSelector::year(2016).unwrap()]).unwrap();
    let cfg_path = save_archive_config(&data, &cfg).unwrap();
    assert!(cfg_path.starts_with(&data));
    assert!(!cfg_path.starts_with(&src));

    let loaded = load_archive_config(&data, "local-nas").unwrap();
    assert_eq!(loaded, cfg);
    assert_eq!(list_archive_configs(&data).unwrap().len(), 1);

    // Dry-run first: writes nothing, reports skipped_unselected accurately
    let rules = loaded.to_rules(Preset::Default).unwrap();
    let dry = run_with_rules(&src, &dest, &data.join("journal"), rules.clone(), &dates, true);
    assert_eq!(dry.seen, 9);
    assert_eq!(dry.stored_total, 4);
    assert_eq!(dry.skipped_unselected, 5);
    assert!(!dest.exists(), "dry-run must not create destination");
    assert!(format_report(&dry).contains("skipped unselected: 5"));

    // Real run for 2016 only
    let report = run_with_rules(&src, &dest, &data.join("journal"), rules.clone(), &dates, false);
    assert_eq!(report.seen, 9);
    assert_eq!(report.copied, 4);
    assert_eq!(report.stored_total, 4);
    assert_eq!(report.skipped_unselected, 5);
    assert_eq!(report.mismatches, 0);

    let dest_files = collect_media_files(&dest);
    assert_eq!(
        dest_files,
        vec![
            "2016/2016-01-05/IMG_2016_loose.jpg",
            "2016/2016-05-18/IMG_2016_may.jpg",
            "2016/2016-06-22/IMG_2016_jun.jpg",
            "2016/2016-10-31/IMG_2016_oct.jpg",
        ]
    );

    // SHA-256 verify copied files match source byte-for-byte
    assert_eq!(
        sha256_hex(&dest.join("2016/2016-01-05/IMG_2016_loose.jpg")).unwrap(),
        sha256_hex(&src.join("IMG_2016_loose.jpg")).unwrap()
    );
    assert_eq!(
        sha256_hex(&dest.join("2016/2016-05-18/IMG_2016_may.jpg")).unwrap(),
        sha256_hex(&src.join("Events/Spring/IMG_2016_may.jpg")).unwrap()
    );

    // Rerun is idempotent: 0 recopies, same 5 skipped_unselected
    let rerun = run_with_rules(&src, &dest, &data.join("journal"), rules, &dates, false);
    assert_eq!(rerun.copied, 0);
    assert_eq!(rerun.skipped_unselected, 5);

    // Expand config to [2016, 2017] and save atomically
    cfg.selection = ArchiveSelection::selected(vec![
        ArchiveSelector::year(2016).unwrap(),
        ArchiveSelector::year(2017).unwrap(),
    ])
    .unwrap();
    save_archive_config(&data, &cfg).unwrap();
    let expanded_rules = load_archive_config(&data, "local-nas")
        .unwrap()
        .to_rules(Preset::Default)
        .unwrap();

    // Only 2017 (2 files) is copied; 2016 stays intact with 0 recopies; 2015 + undated (3 files) skipped
    let expanded = run_with_rules(&src, &dest, &data.join("journal"), expanded_rules, &dates, false);
    assert_eq!(expanded.seen, 9);
    assert_eq!(expanded.copied, 2);
    assert_eq!(expanded.skipped_unselected, 3);
    assert_eq!(
        collect_media_files(&dest),
        vec![
            "2016/2016-01-05/IMG_2016_loose.jpg",
            "2016/2016-05-18/IMG_2016_may.jpg",
            "2016/2016-06-22/IMG_2016_jun.jpg",
            "2016/2016-10-31/IMG_2016_oct.jpg",
            "2017/2017-03-12/IMG_2017_01.jpg",
            "2017/2017-12-25/IMG_2017_02.jpg",
        ]
    );

    // Source photo folder was never modified
    assert_eq!(collect_files(&src), src_before);
}

#[test]
fn selective_date_range_and_undated_filtering() {
    let tmp = TmpDir::new("date-range");
    let src = tmp.path().join("source");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    let dates = build_multi_year_library(&src);

    let mut rules = ArchiveRules::preset(Preset::Default);
    rules.selection = ArchiveSelection::selected(vec![
        ArchiveSelector::parse_range("2016-05-01..2016-06-30").unwrap(),
    ])
    .unwrap();

    let report = run_with_rules(&src, &dest, &data, rules, &dates, false);
    assert_eq!(report.seen, 9);
    assert_eq!(report.copied, 2);
    assert_eq!(report.skipped_unselected, 7);
    assert_eq!(
        collect_media_files(&dest),
        vec![
            "2016/2016-05-18/IMG_2016_may.jpg",
            "2016/2016-06-22/IMG_2016_jun.jpg",
        ]
    );

    // Adding Undated copies only the undated file into _undated/
    let mut rules_undated = ArchiveRules::preset(Preset::Default);
    rules_undated.selection = ArchiveSelection::selected(vec![
        ArchiveSelector::parse_range("2016-05-01..2016-06-30").unwrap(),
        ArchiveSelector::Undated,
    ])
    .unwrap();
    let report2 = run_with_rules(&src, &dest, &data, rules_undated, &dates, false);
    assert_eq!(report2.copied, 1);
    assert_eq!(report2.skipped_unselected, 6);
    assert_eq!(
        collect_media_files(&dest),
        vec![
            "2016/2016-05-18/IMG_2016_may.jpg",
            "2016/2016-06-22/IMG_2016_jun.jpg",
            "_undated/scan_nodate.jpg",
        ]
    );
}
