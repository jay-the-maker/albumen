// SPDX-License-Identifier: Apache-2.0

//! Acceptance coverage for `albumen archive`. Fixtures are synthetic bytes.

use std::fs::{self, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use albumen_ingest::import_dest::CivilDay;
use albumen_ingest::{
    run_archive, sha256_hex, ArchiveControl, ArchiveEvent, ArchiveOptions, ArchiveReport,
    ArchiveRules, DateProbe, FixedDates, FreeSpace, IngestError, Preset,
};

struct Limited {
    bytes: u64,
}

impl FreeSpace for Limited {
    fn available(&self, _path: &Path) -> Result<u64, IngestError> {
        Ok(self.bytes)
    }
}

struct WideOpen;

impl FreeSpace for WideOpen {
    fn available(&self, _path: &Path) -> Result<u64, IngestError> {
        Ok(u64::MAX / 4)
    }
}

fn day() -> CivilDay {
    CivilDay::new(2020, 5, 20)
}

fn dates(names: &[&str]) -> FixedDates {
    let mut by_name = std::collections::HashMap::new();
    for name in names {
        by_name.insert((*name).to_string(), day());
    }
    FixedDates { by_name }
}

fn write_at(dir: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, bytes).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000)))
        .unwrap();
    path
}

#[allow(clippy::result_large_err)]
fn run(
    source: &Path,
    dest: &Path,
    data: &Path,
    rules: ArchiveRules,
    dates: &dyn DateProbe,
    space: &dyn FreeSpace,
    control: Option<&ArchiveControl>,
) -> Result<ArchiveReport, IngestError> {
    let dest_text = dest.to_string_lossy().to_string();
    let opts = ArchiveOptions {
        source,
        dest: &dest_text,
        rules,
        dry_run: false,
        resume: true,
        reserve_bytes: 0,
        data_dir: data,
        user_meta_dir: None,
        dates,
        space,
        control,
        synthetic_bytes: None,
        eta_for: None,
    };
    run_archive(&opts, &mut |_| {})
}

fn jpeg() -> Vec<u8> {
    b"\xff\xd8\xff\xdb synthetic-archive-jpeg\xff\xd9".to_vec()
}

#[test]
fn default_preset_dedupes_keeps_both_names_and_skips_errata() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("Library Files");
    let dest = tmp.path().join("NAS share");
    let data = tmp.path().join("data");
    fs::create_dir_all(&source).unwrap();
    let body = jpeg();
    write_at(&source, "roll/IMG_0001.JPG", &body);
    write_at(&source, "other/copy.JPG", &body);
    write_at(&source, "a/SAME.JPG", b"\xff\xd8\xff\xdb left\xff\xd9");
    write_at(&source, "b/SAME.JPG", b"\xff\xd8\xff\xdb right\xff\xd9");
    write_at(&source, ".DS_Store", b"store");
    write_at(&source, "._IMG_0001.JPG", b"appledouble");
    write_at(&source, "empty.JPG", b"");
    write_at(&source, "clip.part", b"partial-bytes");
    write_at(&source, "notes.txt", b"not-media");
    write_at(&source, "pair/IMG_0002.HEIC", b"synthetic-heic");
    write_at(&source, "pair/IMG_0002.MOV", b"synthetic-live-mov");
    write_at(&source, "pair/IMG_0002.xmp", b"synthetic-xmp");
    write_at(&source, "edit/IMG_O1234.JPG", b"original-bytes");
    write_at(&source, "edit/IMG_E1234.HEIC", b"edit-bytes");
    let nfc = "caf\u{00e9}.JPG";
    let nfd = "cafe\u{0301}.JPG";
    write_at(&source, nfc, b"nfc-bytes");
    write_at(&source, nfd, b"nfd-bytes");

    let names = [
        "IMG_0001.JPG",
        "copy.JPG",
        "SAME.JPG",
        "IMG_0002.HEIC",
        "IMG_0002.MOV",
        "IMG_0002.xmp",
        "IMG_O1234.JPG",
        "IMG_E1234.HEIC",
        nfc,
        nfd,
    ];
    let mut fixed = dates(&names);
    fixed
        .by_name
        .insert("IMG_O1234.JPG".into(), CivilDay::new(2019, 1, 2));
    fixed
        .by_name
        .insert("IMG_E1234.HEIC".into(), CivilDay::new(2018, 3, 4));

    let before = snapshot(&source);
    let report = run(
        &source,
        &dest,
        &data,
        ArchiveRules::preset(Preset::Default),
        &fixed,
        &WideOpen,
        None,
    )
    .unwrap();
    assert_eq!(snapshot(&source), before, "source bytes and mtimes stay");
    assert_eq!(report.mismatches, 0);
    assert_eq!(report.duplicates, 1, "{report:?}");
    assert!(report.copied >= 1);

    let manifest = fs::read_to_string(dest.join("SHA256SUMS")).unwrap();
    let stored = manifest_paths(&manifest);
    let identical = ["IMG_0001.JPG", "copy.JPG"];
    let stored_identical = identical
        .iter()
        .filter(|name| stored.iter().any(|path| path.ends_with(*name)))
        .count();
    assert_eq!(
        stored_identical, 1,
        "identical bytes stay one object\n{manifest}"
    );
    assert!(stored.iter().any(|path| path.ends_with("SAME.JPG")));
    assert!(stored.iter().any(|path| path.contains("SAME_1.JPG")));
    assert!(stored
        .iter()
        .any(|path| path.contains("2020/2020-05-20/IMG_0002.HEIC")));
    assert!(stored
        .iter()
        .any(|path| path.contains("2020/2020-05-20/IMG_0002.MOV")));
    assert!(stored
        .iter()
        .any(|path| path.contains("2020/2020-05-20/IMG_0002.xmp")));
    assert!(stored
        .iter()
        .any(|path| path.contains("2019/2019-01-02/IMG_O1234.JPG")));
    assert!(stored
        .iter()
        .any(|path| path.contains("2019/2019-01-02/IMG_E1234.HEIC")));
    let cafe_lines = stored.iter().filter(|path| path.contains("caf")).count();
    assert_eq!(cafe_lines, 2, "both Unicode forms are kept\n{manifest}");
    for line in manifest.lines() {
        let (hash, rel) = line.split_once("  ").unwrap();
        let hashed = sha256_hex(&join(&dest, rel)).unwrap();
        assert_eq!(hashed, hash, "{rel}");
    }
    let duplicates = fs::read_to_string(dest.join("duplicates.jsonl")).unwrap();
    assert!(
        duplicates.contains("copy.JPG") || duplicates.contains("IMG_0001.JPG"),
        "{duplicates}"
    );
    let sources = fs::read_to_string(dest.join("SHA256SUMS.sources.jsonl")).unwrap();
    assert!(sources.contains("IMG_0001.JPG") && sources.contains("copy.JPG"));
    let log = fs::read_to_string(dest.join("archive.jsonl")).unwrap();
    for reason in ["dotfile", "appledouble", "zero-byte", "partial"] {
        assert!(log.contains(reason), "{reason} missing from {log}");
    }
    assert!(
        stored.iter().any(|path| path.ends_with("notes.txt")),
        "a non-media file is kept\n{manifest}"
    );
    assert!(!log.contains("not-media"), "{log}");
    assert!(!dest.join(".DS_Store").exists());
    let lines = log.lines().count();
    run(
        &source,
        &dest,
        &data,
        ArchiveRules::preset(Preset::Default),
        &fixed,
        &WideOpen,
        None,
    )
    .unwrap();
    let again = fs::read_to_string(dest.join("archive.jsonl")).unwrap();
    assert_eq!(
        again.lines().count(),
        lines,
        "skip lines stay one per source\n{again}"
    );
}

#[test]
fn dry_run_writes_nothing_and_counts_years() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("src");
    let dest = tmp.path().join("not-created");
    let data = tmp.path().join("data");
    write_at(&source, "2020-05-20-one.jpg", &jpeg());
    write_at(&source, "again.jpg", &jpeg());
    write_at(&source, ".DS_Store", b"x");
    let dest_text = dest.to_string_lossy().to_string();
    let fixed = dates(&["2020-05-20-one.jpg", "again.jpg"]);
    let opts = ArchiveOptions {
        source: &source,
        dest: &dest_text,
        rules: ArchiveRules::preset(Preset::Default),
        dry_run: true,
        resume: false,
        reserve_bytes: 0,
        data_dir: &data,
        user_meta_dir: None,
        dates: &fixed,
        space: &WideOpen,
        control: None,
        synthetic_bytes: None,
        eta_for: None,
    };
    let report = run_archive(&opts, &mut |_| {}).unwrap();
    assert!(report.dry_run);
    assert!(!dest.exists());
    assert!(!data.exists());
    assert_eq!(report.duplicates, 1);
    assert!(report.unique_bytes > 0);
    assert!(report.skipped.get("dotfile").copied().unwrap_or(0) >= 1);
    assert!(report.by_year.contains_key("2020"));
}

#[test]
fn resume_finishes_and_a_second_run_copies_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    write_at(&source, "a.JPG", b"\xff\xd8aaa");
    write_at(&source, "b.JPG", b"\xff\xd8bbb");
    let fixed = dates(&["a.JPG", "b.JPG"]);
    let control = ArchiveControl::new();
    let stop = control.clone();
    let dest_text = dest.to_string_lossy().to_string();
    let opts = ArchiveOptions {
        source: &source,
        dest: &dest_text,
        rules: ArchiveRules::preset(Preset::Default),
        dry_run: false,
        resume: true,
        reserve_bytes: 0,
        data_dir: &data,
        user_meta_dir: None,
        dates: &fixed,
        space: &WideOpen,
        control: Some(&control),
        synthetic_bytes: None,
        eta_for: None,
    };
    let first = run_archive(&opts, &mut |event| {
        if matches!(event, ArchiveEvent::Stored { .. }) {
            stop.stop();
        }
    })
    .unwrap();
    assert!(first.stopped);
    assert_eq!(first.copied, 1);

    fs::write(dest.join(".leftover.JPG.albumen-partial-abcd"), b"partial").unwrap();
    let second = run(
        &source,
        &dest,
        &data,
        ArchiveRules::preset(Preset::Default),
        &fixed,
        &WideOpen,
        None,
    )
    .unwrap();
    assert_eq!(second.copied, 1, "{second:?}");
    assert!(!dest.join(".leftover.JPG.albumen-partial-abcd").exists());
    assert!(fs::read_dir(&dest).unwrap().flatten().all(|entry| !entry
        .file_name()
        .to_string_lossy()
        .contains(".albumen-partial-")));
    let third = run(
        &source,
        &dest,
        &data,
        ArchiveRules::preset(Preset::Default),
        &fixed,
        &WideOpen,
        None,
    )
    .unwrap();
    assert_eq!(third.copied, 0, "{third:?}");
}

#[test]
fn low_space_stops_and_a_missing_share_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    write_at(&source, "big.JPG", &jpeg());
    let dest_text = dest.to_string_lossy().to_string();
    let fixed = dates(&["big.JPG"]);
    let opts = ArchiveOptions {
        source: &source,
        dest: &dest_text,
        rules: ArchiveRules::preset(Preset::Default),
        dry_run: false,
        resume: false,
        reserve_bytes: 100,
        data_dir: &data,
        user_meta_dir: None,
        dates: &fixed,
        space: &Limited { bytes: 32 },
        control: None,
        synthetic_bytes: None,
        eta_for: None,
    };
    let err = run_archive(&opts, &mut |_| {}).unwrap_err();
    assert!(err.to_string().contains("not enough space"), "{err}");

    let blocker = tmp.path().join("not-a-directory");
    fs::write(&blocker, b"file").unwrap();
    let nested = blocker.join("share");
    let err = run(
        &source,
        &nested,
        &data,
        ArchiveRules::preset(Preset::Default),
        &dates(&["big.JPG"]),
        &WideOpen,
        None,
    )
    .unwrap_err();
    assert!(err.to_string().contains("share not reachable"), "{err}");
}

#[test]
fn chronoframe_preset_uses_categories_and_keeps_same_bytes_under_two_names() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    write_at(&source, "IMG_0001.JPG", &jpeg());
    write_at(&source, "other.JPG", &jpeg());
    write_at(&source, "clip.MOV", b"synthetic-video");
    write_at(&source, "empty.JPG", b"");
    write_at(&source, "clip.part", b"partial");
    write_at(&source, "fetch.crdownload", b"partial");
    write_at(&source, ".DS_Store", b"store");
    let names = ["IMG_0001.JPG", "other.JPG", "clip.MOV", "empty.JPG"];
    let report = run(
        &source,
        &dest,
        &data,
        ArchiveRules::preset(Preset::Chronoframe),
        &dates(&names),
        &WideOpen,
        None,
    )
    .unwrap();
    assert_eq!(report.duplicates, 0, "{report:?}");
    assert!(dest.join("2020/20200520/Photo/IMG_0001.JPG").is_file());
    assert!(dest.join("2020/20200520/Photo/other.JPG").is_file());
    assert!(dest.join("2020/20200520/Video/clip.MOV").is_file());
    assert!(!dest.join("2020/20200520/Photo/empty.JPG").exists());
    assert!(!dest.join("2020/20200520/Other/clip.part").exists());
    assert!(!dest.join(".DS_Store").exists());
    let log = fs::read_to_string(dest.join("archive.jsonl")).unwrap();
    assert!(
        log.contains("zero-byte") && log.contains("partial"),
        "{log}"
    );
}

#[test]
fn collisions_ignore_case_and_unicode_form() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    write_at(&source, "a/SAME.jpg", b"upper-name");
    write_at(&source, "b/same.JPG", b"lower-name");
    let nfc = "caf\u{00e9}.jpg";
    let nfd = "cafe\u{0301}.jpg";
    write_at(&source, &format!("c/{nfc}"), b"nfc-bytes");
    write_at(&source, &format!("d/{nfd}"), b"nfd-bytes");
    let fixed = dates(&["SAME.jpg", "same.JPG", nfc, nfd]);
    run(
        &source,
        &dest,
        &data,
        ArchiveRules::preset(Preset::Default),
        &fixed,
        &WideOpen,
        None,
    )
    .unwrap();
    let manifest = fs::read_to_string(dest.join("SHA256SUMS")).unwrap();
    assert!(manifest.contains("SAME.jpg"), "{manifest}");
    assert!(manifest.contains("same_1.JPG"), "{manifest}");
    assert!(
        manifest.contains(nfc)
            && (manifest.contains("cafe\u{0301}_1.jpg") || manifest.contains("caf\u{00e9}_1.jpg")),
        "{manifest}"
    );
    let _ = nfd;
    let _ = fixed;
}

#[test]
fn a_custom_layout_is_not_tied_to_one_preset() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    write_at(&source, "IMG.JPG", &jpeg());
    let mut rules = ArchiveRules::preset(Preset::Default);
    rules.layout = "{YYYY}/{YYYYMMDD}".to_string();
    let report = run(
        &source,
        &dest,
        &data,
        rules,
        &dates(&["IMG.JPG"]),
        &WideOpen,
        None,
    )
    .unwrap();
    assert!(report.throughput_mib_s.is_some(), "{report:?}");
    let text = albumen_ingest::format_report(&report);
    assert!(text.contains("summary: copied"), "{text}");
    assert!(dest.join("2020/20200520/IMG.JPG").is_file());
    assert!(!dest.join("2020/2020-05-20/IMG.JPG").exists());
}

#[test]
fn paths_with_spaces_and_unicode_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("My Photos");
    let dest = tmp.path().join("照片库");
    let data = tmp.path().join("data dir");
    write_at(&source, "节日/照片.JPG", &jpeg());
    let report = run(
        &source,
        &dest,
        &data,
        ArchiveRules::preset(Preset::Default),
        &dates(&["照片.JPG"]),
        &WideOpen,
        None,
    )
    .unwrap();
    assert_eq!(report.copied, 1, "{report:?}");
    let manifest = fs::read_to_string(dest.join("SHA256SUMS")).unwrap();
    let (_, rel) = manifest.lines().next().unwrap().split_once("  ").unwrap();
    assert_eq!(
        sha256_hex(&join(&dest, rel)).unwrap(),
        sha256_hex(&source.join("节日/照片.JPG")).unwrap()
    );
}

#[test]
fn throughput_reports_a_rate_and_an_eta() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    let source = tmp.path().join("unused");
    fs::create_dir_all(&source).unwrap();
    let dest_text = dest.to_string_lossy().to_string();
    let rules = ArchiveRules::preset(Preset::Default);
    let dates = FixedDates::default();
    let opts = ArchiveOptions {
        source: &source,
        dest: &dest_text,
        rules,
        dry_run: false,
        resume: false,
        reserve_bytes: 0,
        data_dir: &data,
        user_meta_dir: None,
        dates: &dates,
        space: &WideOpen,
        control: None,
        synthetic_bytes: Some(1024 * 1024),
        eta_for: Some(2 * 1024 * 1024),
    };
    let report = run_archive(&opts, &mut |_| {}).unwrap();
    assert!(report.throughput_mib_s.is_some(), "{report:?}");
    assert!(
        report.eta.as_deref().is_some_and(|eta| eta.contains('h')),
        "{report:?}"
    );
    let stored = dest.join("throughput/STREAM.bin");
    assert_eq!(fs::metadata(&stored).unwrap().len(), 1024 * 1024);
    assert_eq!(sha256_hex(&stored).unwrap().len(), 64);
}

#[test]
fn filename_dates_fill_in_when_metadata_is_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("src");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    write_at(&source, "2021-08-09-holiday-view.jpg", b"\xff\xd8name-date");
    let opts_dates = albumen_ingest::MetadataDates {
        policy: albumen_ingest::DatePolicy::Metadata,
        zone_offset: Some(0),
    };
    let dest_text = dest.to_string_lossy().to_string();
    let opts = ArchiveOptions {
        source: &source,
        dest: &dest_text,
        rules: ArchiveRules::preset(Preset::Default),
        dry_run: false,
        resume: false,
        reserve_bytes: 0,
        data_dir: &data,
        user_meta_dir: None,
        dates: &opts_dates,
        space: &WideOpen,
        control: None,
        synthetic_bytes: None,
        eta_for: None,
    };
    run_archive(&opts, &mut |_| {}).unwrap();
    assert!(
        dest.join("2021/2021-08-09/2021-08-09-holiday-view.jpg")
            .is_file(),
        "{}",
        list_files(&dest)
    );
}

fn snapshot(root: &Path) -> Vec<(String, String, SystemTime)> {
    let mut out = Vec::new();
    snap_walk(root, root, &mut out);
    out.sort();
    out
}

fn snap_walk(root: &Path, dir: &Path, out: &mut Vec<(String, String, SystemTime)>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            snap_walk(root, &path, out);
        } else {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .to_string();
            let meta = fs::metadata(&path).unwrap();
            out.push((rel, sha256_hex(&path).unwrap(), meta.modified().unwrap()));
        }
    }
}

fn manifest_paths(manifest: &str) -> Vec<String> {
    manifest
        .lines()
        .filter_map(|line| line.split_once("  ").map(|(_, rel)| rel.to_string()))
        .collect()
}

fn join(root: &Path, relative: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        path.push(part);
    }
    path
}

fn list_files(root: &Path) -> String {
    let mut names = Vec::new();
    list_into(root, root, &mut names);
    names.join("\n")
}

fn list_into(root: &Path, dir: &Path, names: &mut Vec<String>) {
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            list_into(root, &path, names);
        } else {
            names.push(path.strip_prefix(root).unwrap().display().to_string());
        }
    }
}
