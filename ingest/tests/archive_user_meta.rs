// SPDX-License-Identifier: Apache-2.0

//! Archive selection and destination layout follow user metadata.
//! All fixtures are synthetic bytes. Photo folders are never written to.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use albumen_ingest::{
    format_report, run_archive, sha256_hex, ArchiveOptions, ArchiveReport, ArchiveRules,
    ArchiveSelection, ArchiveSelector, BulkRuleRecord, DatePolicy, FreeSpace, IngestError,
    MetadataDates, PhotoOverrideRecord, Preset, UserMetaStore,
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
            "albumen-archive-user-meta-{tag}-{}-{}",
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

fn write_synthetic(dir: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, bytes).unwrap();
    path
}

fn snapshot(root: &Path) -> BTreeMap<String, (u64, String)> {
    let mut out = BTreeMap::new();
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, (u64, String)>) {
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
                let hash = sha256_hex(&path).unwrap();
                out.insert(rel, (path.metadata().unwrap().len(), hash));
            }
        }
    }
    walk(root, root, &mut out);
    out
}

fn collect_media(root: &Path) -> Vec<String> {
    snapshot(root)
        .into_keys()
        .filter(|path| path != "SHA256SUMS" && path != "SHA256SUMS.sources.jsonl")
        .collect()
}

fn run(source: &Path, dest: &Path, data_dir: &Path, dry_run: bool) -> ArchiveReport {
    let dest_text = dest.to_string_lossy().to_string();
    let dates = MetadataDates {
        policy: DatePolicy::Metadata,
        zone_offset: Some(0),
    };
    let mut rules = ArchiveRules::preset(Preset::Default);
    rules.selection =
        ArchiveSelection::selected(vec![ArchiveSelector::year(2016).unwrap()]).unwrap();
    let opts = ArchiveOptions {
        source,
        dest: &dest_text,
        rules,
        dry_run,
        resume: true,
        reserve_bytes: 0,
        data_dir,
        user_meta_dir: Some(data_dir),
        dates: &dates,
        space: &WideOpen,
        control: None,
        synthetic_bytes: None,
        eta_for: None,
    };
    run_archive(&opts, &mut |_| {}).unwrap()
}

#[test]
fn bulk_rule_and_later_photo_override_drive_year_filter_and_layout() {
    let tmp = TmpDir::new("year-2016");
    let src = tmp.path().join("source");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();

    // Filenames carry 2019 so MetadataDates resolves a capture day without
    // ExifTool. The bulk rule corrects the folder to 2016-12-06.
    write_synthetic(
        &src,
        "wrong-year/2019-12-06-a.jpg",
        b"synthetic-wrong-year-a",
    );
    write_synthetic(
        &src,
        "wrong-year/2019-12-06-b.jpg",
        b"synthetic-wrong-year-b",
    );
    write_synthetic(
        &src,
        "wrong-year/2019-12-06-c.jpg",
        b"synthetic-wrong-year-c",
    );
    write_synthetic(&src, "2019-12-06-outside.jpg", b"synthetic-outside-2019");
    write_synthetic(&src, "2017-03-01-keep.jpg", b"synthetic-keep-2017");
    let before = snapshot(&src);

    let store = UserMetaStore::for_data_dir(&data, "dev-archive1", Some(&src)).unwrap();
    let mut rule = BulkRuleRecord::new("folder-day", "2026-01-01T00:00:00Z", "dev-archive1");
    rule.relative_folder = Some("wrong-year".into());
    rule.capture_date = Some("2016-12-06".into());
    store.append_rule(rule).unwrap();

    let override_hash = sha256_hex(&src.join("wrong-year/2019-12-06-c.jpg")).unwrap();
    let mut photo =
        PhotoOverrideRecord::new(&override_hash, "2026-01-02T00:00:00Z", "dev-archive1");
    photo.capture_date = Some("2016-12-08".into());
    store.append_photo(photo, Some((2016, 12, 6))).unwrap();

    let dry = run(&src, &dest, &data, true);
    assert!(dry.dry_run);
    assert_eq!(dry.seen, 5);
    assert_eq!(dry.stored_total, 3);
    assert_eq!(dry.skipped_unselected, 2);
    assert!(!dest.exists(), "dry-run must not create destination");
    assert!(format_report(&dry).contains("skipped unselected: 2"));
    assert_eq!(snapshot(&src), before);

    let report = run(&src, &dest, &data, false);
    assert_eq!(report.seen, 5);
    assert_eq!(report.copied, 3);
    assert_eq!(report.stored_total, 3);
    assert_eq!(report.skipped_unselected, 2);
    assert_eq!(report.mismatches, 0);
    assert_eq!(
        collect_media(&dest),
        vec![
            "2016/2016-12-06/2019-12-06-a.jpg",
            "2016/2016-12-06/2019-12-06-b.jpg",
            "2016/2016-12-08/2019-12-06-c.jpg",
        ]
    );
    assert_eq!(
        sha256_hex(&dest.join("2016/2016-12-06/2019-12-06-a.jpg")).unwrap(),
        sha256_hex(&src.join("wrong-year/2019-12-06-a.jpg")).unwrap()
    );
    assert_eq!(
        sha256_hex(&dest.join("2016/2016-12-08/2019-12-06-c.jpg")).unwrap(),
        sha256_hex(&src.join("wrong-year/2019-12-06-c.jpg")).unwrap()
    );
    assert!(!dest.join("2019").exists());
    assert!(!dest.join("2017").exists());
    assert_eq!(snapshot(&src), before);
    assert!(data.join("meta").is_dir());
    assert!(!src.join("meta").exists());
}
