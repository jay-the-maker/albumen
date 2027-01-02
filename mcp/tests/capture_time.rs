// SPDX-License-Identifier: Apache-2.0

//! The library catalog keeps the full capture time, and older catalogs gain
//! it on the next scan. Synthetic photos only.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use albumen_mcp::library_scan;
use serde_json::Value;

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Minimal JPEG with DateTimeOriginal and, optionally, OffsetTimeOriginal.
pub fn exif_jpeg(datetime: &str, offset: Option<&str>) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(b"II");
    payload.extend_from_slice(&42u16.to_le_bytes());
    payload.extend_from_slice(&8u32.to_le_bytes());
    // IFD0: one entry, the Exif IFD pointer.
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.extend_from_slice(&0x8769u16.to_le_bytes());
    payload.extend_from_slice(&4u16.to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    let exif_ifd = 8u32 + 2 + 12 + 4;
    payload.extend_from_slice(&exif_ifd.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    let entries: u16 = if offset.is_some() { 2 } else { 1 };
    let exif_ifd_len = 2 + 12 * entries as u32 + 4;
    let dt_off = exif_ifd + exif_ifd_len;
    let off_off = dt_off + 20;
    payload.extend_from_slice(&entries.to_le_bytes());
    payload.extend_from_slice(&0x9003u16.to_le_bytes());
    payload.extend_from_slice(&2u16.to_le_bytes());
    payload.extend_from_slice(&20u32.to_le_bytes());
    payload.extend_from_slice(&dt_off.to_le_bytes());
    if let Some(offset) = offset {
        payload.extend_from_slice(&0x9011u16.to_le_bytes());
        payload.extend_from_slice(&2u16.to_le_bytes());
        payload.extend_from_slice(&((offset.len() + 1) as u32).to_le_bytes());
        payload.extend_from_slice(&off_off.to_le_bytes());
    }
    payload.extend_from_slice(&0u32.to_le_bytes());
    let mut dt = datetime.as_bytes().to_vec();
    dt.resize(19, b' ');
    payload.extend_from_slice(&dt);
    payload.push(0);
    if let Some(offset) = offset {
        payload.extend_from_slice(offset.as_bytes());
        payload.push(0);
    }
    let mut app = Vec::new();
    app.extend_from_slice(b"Exif\0\0");
    app.extend_from_slice(&payload);
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpeg.extend_from_slice(&((app.len() + 2) as u16).to_be_bytes());
    jpeg.extend_from_slice(&app);
    jpeg.extend_from_slice(&[0xFF, 0xD9]);
    jpeg
}

fn rows(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn row<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter()
        .find(|row| {
            row["name"].as_str() == Some(name)
                || row["path"].as_str().is_some_and(|p| p.ends_with(name))
        })
        .unwrap_or_else(|| panic!("no row for {name}: {rows:?}"))
}

fn checkpoint(home: &Path, library: &Path) -> PathBuf {
    library_scan::checkpoint_file(home, library)
}

/// Keep each photo in the library, but make it unreadable on every OS.
/// A later scan still lists the file, so its catalog row stays.
struct UnreadablePhotos {
    paths: Vec<PathBuf>,
    #[cfg(windows)]
    _locks: Vec<fs::File>,
}

impl UnreadablePhotos {
    fn hold(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let paths: Vec<PathBuf> = paths.into_iter().collect();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in &paths {
                fs::set_permissions(path, fs::Permissions::from_mode(0o0)).unwrap();
            }
        }
        #[cfg(windows)]
        let locks = {
            use std::os::windows::fs::OpenOptionsExt;
            paths
                .iter()
                .map(|path| {
                    fs::OpenOptions::new()
                        .read(true)
                        .share_mode(0)
                        .open(path)
                        .unwrap()
                })
                .collect()
        };
        Self {
            paths,
            #[cfg(windows)]
            _locks: locks,
        }
    }
}

impl Drop for UnreadablePhotos {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in &self.paths {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
            }
        }
        #[cfg(not(unix))]
        let _ = &self.paths;
    }
}

/// Turn a catalog and checkpoint back into the old day-only shape.
fn strip_times(path: &Path) {
    let mut out = String::new();
    for (index, mut value) in rows(path).into_iter().enumerate() {
        if index == 0 {
            if let Some(object) = value.as_object_mut() {
                object.remove("capture_time");
            }
        }
        if let Some(object) = value.as_object_mut() {
            object.remove("captured");
            object.remove("time_known");
            if let Some(files) = object.get_mut("files").and_then(Value::as_array_mut) {
                for file in files {
                    let file = file.as_object_mut().unwrap();
                    file.remove("captured");
                    file.remove("time_known");
                }
            }
        }
        out.push_str(&serde_json::to_string(&value).unwrap());
        out.push('\n');
    }
    fs::write(path, out).unwrap();
}

fn library_with_photos(library: &Path) {
    fs::create_dir_all(library).unwrap();
    fs::write(
        library.join("plain.jpg"),
        exif_jpeg("2027:01:01 09:34:51", None),
    )
    .unwrap();
    fs::write(
        library.join("offset.jpg"),
        exif_jpeg("2027:01:01 18:05:02", Some("+02:00")),
    )
    .unwrap();
    fs::write(library.join("taken.jpg"), b"no exif").unwrap();
    fs::write(
        library.join("taken.jpg.supplemental-metadata.json"),
        br#"{"photoTakenTime":{"timestamp":"1767312000"}}"#,
    )
    .unwrap();
    fs::write(library.join("2027-01-01-07-08-09-IMG_0001.JPG"), b"no exif").unwrap();
    fs::write(library.join("unknown.jpg"), b"no exif").unwrap();
}

#[test]
fn scan_stores_the_full_capture_time_from_each_source() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    library_with_photos(&library);
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();

    let catalog = rows(&library_scan::catalog_file(&library));
    assert_eq!(catalog[0]["capture_time"], 1);
    let plain = row(&catalog, "plain.jpg");
    assert_eq!(plain["day"], "2027-01-01");
    assert_eq!(plain["captured"], "2027-01-01T09:34:51");
    assert_eq!(plain["time_known"], true);
    let offset = row(&catalog, "offset.jpg");
    assert_eq!(offset["captured"], "2027-01-01T18:05:02+02:00");
    let taken = row(&catalog, "taken.jpg");
    assert_eq!(taken["captured"], "2026-01-02T00:00:00Z", "{taken}");
    let named = row(&catalog, "2027-01-01-07-08-09-IMG_0001.JPG");
    assert_eq!(named["captured"], "2027-01-01T07:08:09");
    assert_eq!(named["day"], "2027-01-01");
    let unknown = row(&catalog, "unknown.jpg");
    assert_eq!(unknown["time_known"], false);
    assert!(unknown.get("captured").is_none(), "{unknown}");
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn an_older_catalog_gains_the_full_time_and_a_rerun_changes_nothing() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    library_with_photos(&library);
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();
    let catalog = library_scan::catalog_file(&library);
    let check = checkpoint(&home, &library);
    strip_times(&catalog);
    strip_times(&check);
    let old = rows(&catalog);
    assert!(row(&old, "plain.jpg").get("time_known").is_none());

    // Interrupted: shutdown already requested, so nothing is rewritten.
    let stop = std::sync::atomic::AtomicBool::new(true);
    let before = fs::read(&catalog).unwrap();
    library_scan::backfill_capture_times(&library, &home, Some(&stop)).unwrap();
    assert_eq!(
        fs::read(&catalog).unwrap(),
        before,
        "stopped fill wrote the catalog"
    );

    // Next scan finishes the fill, even though no folder changed.
    library_scan::scan(&library, None).unwrap();
    let filled = fs::read(&catalog).unwrap();
    let catalog_rows = rows(&catalog);
    assert_eq!(catalog_rows[0]["capture_time"], 1);
    assert_eq!(
        row(&catalog_rows, "plain.jpg")["captured"],
        "2027-01-01T09:34:51"
    );
    assert_eq!(
        row(&catalog_rows, "offset.jpg")["captured"],
        "2027-01-01T18:05:02+02:00"
    );
    assert_eq!(row(&catalog_rows, "unknown.jpg")["time_known"], false);
    let check_rows = rows(&check);
    let files: Vec<Value> = check_rows
        .iter()
        .flat_map(|dir| dir["files"].as_array().cloned().unwrap_or_default())
        .collect();
    assert_eq!(row(&files, "plain.jpg")["captured"], "2027-01-01T09:34:51");

    // Rerun is a no-op.
    let again = library_scan::backfill_capture_times(&library, &home, None).unwrap();
    assert_eq!(again, 0);
    library_scan::scan(&library, None).unwrap();
    std::env::remove_var("ALBUMEN_HOME");
    assert_eq!(fs::read(&catalog).unwrap(), filled);
}

#[test]
fn a_fill_stopped_halfway_is_finished_by_the_next_scan() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    library_with_photos(&library);
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();
    let catalog = library_scan::catalog_file(&library);
    let check = checkpoint(&home, &library);
    let expected = rows(&catalog);
    strip_times(&catalog);
    strip_times(&check);

    let filled =
        library_scan::backfill_capture_times_limited(&library, &home, None, Some(2)).unwrap();
    assert_eq!(filled, 2);
    let needs = |row: &Value| row.get("captured").is_none() && row.get("time_known").is_none();
    let checkpoint_files = || -> Vec<Value> {
        // The checkpoint appends directories; the last record of each wins.
        let mut dirs = std::collections::BTreeMap::new();
        for dir in rows(&check) {
            dirs.insert(
                dir["dir"].as_str().unwrap_or("").to_string(),
                dir["files"].as_array().cloned().unwrap_or_default(),
            );
        }
        dirs.into_values().flatten().collect()
    };
    let partial = checkpoint_files();
    assert_eq!(partial.len(), 5);
    assert_eq!(partial.iter().filter(|file| !needs(file)).count(), 2);
    assert_eq!(partial.iter().filter(|file| needs(file)).count(), 3);
    assert!(rows(&catalog)[0].get("capture_time").is_none());

    // An earlier version could publish a completed header over unfilled rows.
    // The header must not hide those rows from the next scan.
    let mut misleading = rows(&catalog);
    misleading[0]["capture_time"] = serde_json::json!(1);
    let text: String = misleading
        .iter()
        .map(|value| serde_json::to_string(value).unwrap() + "\n")
        .collect();
    fs::write(&catalog, text).unwrap();

    library_scan::scan(&library, None).unwrap();
    std::env::remove_var("ALBUMEN_HOME");

    let catalog_rows = rows(&catalog);
    assert_eq!(catalog_rows.len(), expected.len());
    for (actual, wanted) in catalog_rows.iter().skip(1).zip(expected.iter().skip(1)) {
        assert!(!needs(actual), "unfilled catalog row: {actual}");
        assert_eq!(actual["captured"], wanted["captured"], "{actual}");
        assert_eq!(actual["time_known"], wanted["time_known"], "{actual}");
        assert_eq!(actual["day"], wanted["day"], "{actual}");
    }
    let files = checkpoint_files();
    assert_eq!(files.len(), 5);
    for file in &files {
        assert!(!needs(file), "unfilled checkpoint row: {file}");
        let name = file["name"].as_str().unwrap();
        let wanted = expected
            .iter()
            .skip(1)
            .find(|value| value["name"].as_str() == Some(name))
            .unwrap();
        assert_eq!(file["captured"], wanted["captured"], "{file}");
        assert_eq!(file["time_known"], wanted["time_known"], "{file}");
    }
    assert_eq!(catalog_rows[0]["capture_time"], 1);
}

#[test]
fn missing_photos_use_only_exact_provenance_and_old_rows_are_repaired() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("a")).unwrap();
    let names = [
        "a/IMG_0001.JPG",
        "a/exact.jpg",
        "a/moved.jpg",
        "a/ambiguous.jpg",
        "a/utc.jpg",
    ];
    for name in names {
        fs::write(library.join(name), b"no metadata").unwrap();
    }
    fs::write(
        library.join("a/utc.jpg"),
        exif_jpeg("2027:01:01 00:15:02", Some("+00:00")),
    )
    .unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();
    let catalog = library_scan::catalog_file(&library);
    let check = checkpoint(&home, &library);

    let provenance = [
        serde_json::json!({"stored_path":"other/IMG_0001.JPG","original_path":"other/IMG_0001.JPG","sha256":"11".repeat(32),"capture":{"from":"exif","resolved":"2020-02-02T02:02:02"}}),
        serde_json::json!({"stored_path":"a/exact.jpg","original_path":"a/exact.jpg","sha256":"22".repeat(32),"capture":{"from":"exif","resolved":"2021-03-04T05:06:07Z"}}),
        serde_json::json!({"stored_path":"archive/original.jpg","original_path":"archive/original.jpg","sha256":"ab".repeat(32),"capture":{"from":"exif","resolved":"2022-04-05T06:07:08"}}),
        serde_json::json!({"stored_path":"a/ambiguous.jpg","sha256":"33".repeat(32),"capture":{"from":"exif","resolved":"2023-01-01T01:01:01"}}),
        serde_json::json!({"stored_path":"a/ambiguous.jpg","sha256":"44".repeat(32),"capture":{"from":"exif","resolved":"2023-01-01T03:03:03"}}),
    ];
    fs::write(
        home.join("provenance.jsonl"),
        provenance
            .iter()
            .map(|v| v.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
    {
        let db = albumen_mcp::fingerprint::db_path(&home, &library);
        let mut index = albumen_mcp::fingerprint::Index::open(&db, &library).unwrap();
        index.put("a/moved.jpg", 11, 1, &[0xab; 32]).unwrap();
        index.commit().unwrap();
    }

    let _unreadable = UnreadablePhotos::hold(names.iter().take(4).map(|name| library.join(name)));
    strip_times(&catalog);
    strip_times(&check);
    library_scan::backfill_capture_times(&library, &home, None).unwrap();

    let by_path = |values: &[Value], path: &str| -> Value {
        values
            .iter()
            .find(|v| v["path"].as_str() == Some(path))
            .cloned()
            .unwrap_or_else(|| panic!("missing {path}: {values:?}"))
    };
    let first = rows(&catalog);
    let missing = by_path(&first, "a/IMG_0001.JPG");
    assert_eq!(missing["time_known"], false, "{missing}");
    assert!(missing.get("captured").is_none(), "{missing}");
    assert_eq!(
        by_path(&first, "a/exact.jpg")["captured"],
        "2021-03-04T05:06:07+00:00"
    );
    assert_eq!(
        by_path(&first, "a/moved.jpg")["captured"],
        "2022-04-05T06:07:08"
    );
    assert_eq!(by_path(&first, "a/ambiguous.jpg")["time_known"], false);
    assert_eq!(
        by_path(&first, "a/utc.jpg")["captured"],
        "2027-01-01T00:15:02+00:00"
    );

    // Simulate rows saved by the previous fill.
    for path in [&catalog, &check] {
        let mut values = rows(path);
        let update = |row: &mut Value, name: &str| {
            if name.ends_with("IMG_0001.JPG") {
                row["day"] = serde_json::json!("2020-02-02");
                row["captured"] = serde_json::json!("2020-02-02T02:02:02");
                row["time_known"] = serde_json::json!(true);
            } else if name.ends_with("utc.jpg") {
                row["captured"] = serde_json::json!("2027-01-01T00:15:02Z");
                row["time_known"] = serde_json::json!(true);
            }
        };
        for value in &mut values {
            if let Some(name) = value
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_string)
            {
                update(value, &name);
            }
            if let Some(files) = value.get_mut("files").and_then(Value::as_array_mut) {
                for file in files {
                    let name = file["name"].as_str().unwrap_or("").to_string();
                    update(file, &name);
                }
            }
        }
        fs::write(
            path,
            values
                .iter()
                .map(|v| v.to_string() + "\n")
                .collect::<String>(),
        )
        .unwrap();
    }
    let marker = catalog.with_file_name("capture-time-repair-v2");
    if marker.exists() {
        fs::rename(&marker, dir.path().join("previous-repair-marker")).unwrap();
    }

    library_scan::scan(&library, None).unwrap();
    let repaired = rows(&catalog);
    let wrong = by_path(&repaired, "a/IMG_0001.JPG");
    assert_eq!(wrong["time_known"], false, "{wrong}");
    assert!(wrong.get("captured").is_none(), "{wrong}");
    assert_eq!(
        by_path(&repaired, "a/utc.jpg")["captured"],
        "2027-01-01T00:15:02+00:00"
    );
    let saved: Vec<Value> = rows(&check)
        .into_iter()
        .flat_map(|d| d["files"].as_array().cloned().unwrap_or_default())
        .collect();
    let saved_wrong = saved
        .iter()
        .rev()
        .find(|v| v["name"].as_str() == Some("IMG_0001.JPG"))
        .unwrap();
    assert_eq!(saved_wrong["time_known"], false, "{saved_wrong}");
    assert!(marker.is_file());
    std::env::remove_var("ALBUMEN_HOME");
}

fn write_repair_rows(catalog: &Path, check: &Path, path: &str, captured: &str, day: &str) {
    for file in [catalog, check] {
        let mut values = rows(file);
        for value in &mut values {
            if value.get("path").and_then(Value::as_str) == Some(path) {
                value["captured"] = serde_json::json!(captured);
                value["time_known"] = serde_json::json!(true);
                value["day"] = serde_json::json!(day);
            }
            if let Some(files) = value.get_mut("files").and_then(Value::as_array_mut) {
                for row in files {
                    let name = path.rsplit('/').next().unwrap_or(path);
                    if row["name"].as_str() == Some(name) {
                        row["captured"] = serde_json::json!(captured);
                        row["time_known"] = serde_json::json!(true);
                        row["day"] = serde_json::json!(day);
                    }
                }
            }
        }
        fs::write(
            file,
            values
                .iter()
                .map(|value| value.to_string() + "\n")
                .collect::<String>(),
        )
        .unwrap();
    }
}

fn reset_repair_marker(catalog: &Path, stash: &Path) {
    let marker = catalog.with_file_name("capture-time-repair-v2");
    if marker.exists() {
        fs::rename(&marker, stash).unwrap();
    }
}

#[test]
fn repair_keeps_a_correct_time_that_matches_another_basename() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("a")).unwrap();
    fs::write(
        library.join("a/keep.jpg"),
        exif_jpeg("2027:01:01 09:34:51", None),
    )
    .unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();
    let catalog = library_scan::catalog_file(&library);
    let check = checkpoint(&home, &library);
    let provenance = [
        serde_json::json!({"stored_path":"a/keep.jpg","original_path":"a/keep.jpg","sha256":"aa".repeat(32),"capture":{"from":"exif","resolved":"2027-01-01T09:34:51"}}),
        serde_json::json!({"stored_path":"a/keep.jpg","original_path":"a/keep.jpg","sha256":"aa".repeat(32)}),
        serde_json::json!({"stored_path":"other/keep.jpg","original_path":"other/keep.jpg","sha256":"bb".repeat(32),"capture":{"from":"exif","resolved":"2027-01-01T09:34:51"}}),
    ];
    fs::write(
        home.join("provenance.jsonl"),
        provenance
            .iter()
            .map(|value| value.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
    let _unreadable = UnreadablePhotos::hold([library.join("a/keep.jpg")]);
    write_repair_rows(
        &catalog,
        &check,
        "a/keep.jpg",
        "2027-01-01T09:34:51",
        "2027-01-01",
    );
    reset_repair_marker(&catalog, &dir.path().join("previous-repair-marker"));
    library_scan::backfill_capture_times(&library, &home, None).unwrap();
    std::env::remove_var("ALBUMEN_HOME");
    let kept = rows(&catalog)
        .into_iter()
        .find(|row| row["path"].as_str() == Some("a/keep.jpg"))
        .unwrap();
    assert_eq!(kept["captured"], "2027-01-01T09:34:51", "{kept}");
    assert_eq!(kept["time_known"], true, "{kept}");
    assert_eq!(kept["day"], "2027-01-01", "{kept}");
}

#[test]
fn a_missing_provenance_time_does_not_block_an_agreed_match() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("a")).unwrap();
    fs::write(library.join("a/agreed.jpg"), b"no metadata").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();
    let catalog = library_scan::catalog_file(&library);
    let check = checkpoint(&home, &library);
    let provenance = [
        serde_json::json!({"stored_path":"a/agreed.jpg","original_path":"a/agreed.jpg","sha256":"cc".repeat(32),"capture":{"from":"exif","resolved":"2024-05-06T07:08:09"}}),
        serde_json::json!({"stored_path":"a/agreed.jpg","original_path":"a/agreed.jpg","sha256":"cc".repeat(32)}),
    ];
    fs::write(
        home.join("provenance.jsonl"),
        provenance
            .iter()
            .map(|value| value.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
    let _unreadable = UnreadablePhotos::hold([library.join("a/agreed.jpg")]);
    strip_times(&catalog);
    strip_times(&check);
    library_scan::backfill_capture_times(&library, &home, None).unwrap();
    std::env::remove_var("ALBUMEN_HOME");
    let filled = rows(&catalog)
        .into_iter()
        .find(|row| row["path"].as_str() == Some("a/agreed.jpg"))
        .unwrap();
    assert_eq!(filled["captured"], "2024-05-06T07:08:09", "{filled}");
    assert_eq!(filled["time_known"], true, "{filled}");
}

#[test]
fn repair_clears_a_basename_fill_from_a_later_source_filename() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("a")).unwrap();
    fs::write(library.join("a/NEWNAME.JPG"), b"no metadata").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();
    let catalog = library_scan::catalog_file(&library);
    let check = checkpoint(&home, &library);
    // The same bytes were imported again under a new source filename. The
    // stored library filename stayed the first one.
    let provenance = [serde_json::json!({
        "stored_path":"album/IMG_0001.JPG",
        "original_path":"inbox/NEWNAME.JPG",
        "sha256":"ff".repeat(32),
        "capture":{"from":"exif","resolved":"2018-03-04T05:06:07"}
    })];
    fs::write(
        home.join("provenance.jsonl"),
        provenance
            .iter()
            .map(|value| value.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
    let _unreadable = UnreadablePhotos::hold([library.join("a/NEWNAME.JPG")]);
    write_repair_rows(
        &catalog,
        &check,
        "a/NEWNAME.JPG",
        "2018-03-04T05:06:07",
        "2018-03-04",
    );
    reset_repair_marker(&catalog, &dir.path().join("previous-repair-marker"));
    library_scan::backfill_capture_times(&library, &home, None).unwrap();
    std::env::remove_var("ALBUMEN_HOME");
    let repaired = rows(&catalog)
        .into_iter()
        .find(|row| row["path"].as_str() == Some("a/NEWNAME.JPG"))
        .unwrap();
    assert_eq!(repaired["time_known"], false, "{repaired}");
    assert!(repaired.get("captured").is_none(), "{repaired}");
}

#[test]
fn a_foreign_source_path_does_not_confirm_this_library_photo() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("a")).unwrap();
    fs::write(
        library.join("a/foreign.jpg"),
        exif_jpeg("2027:01:01 11:22:33", None),
    )
    .unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();
    let catalog = library_scan::catalog_file(&library);
    let check = checkpoint(&home, &library);
    // original_path is the import source path. It can equal this catalog path
    // while stored_path names a different library photo.
    let provenance = [serde_json::json!({
        "stored_path":"elsewhere/foreign.jpg",
        "original_path":"a/foreign.jpg",
        "sha256":"dd".repeat(32),
        "capture":{"from":"exif","resolved":"2019-08-07T06:05:04"}
    })];
    fs::write(
        home.join("provenance.jsonl"),
        provenance
            .iter()
            .map(|value| value.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
    write_repair_rows(
        &catalog,
        &check,
        "a/foreign.jpg",
        "2019-08-07T06:05:04",
        "2019-08-07",
    );
    reset_repair_marker(&catalog, &dir.path().join("previous-repair-marker"));
    library_scan::backfill_capture_times(&library, &home, None).unwrap();
    std::env::remove_var("ALBUMEN_HOME");
    let repaired = rows(&catalog)
        .into_iter()
        .find(|row| row["path"].as_str() == Some("a/foreign.jpg"))
        .unwrap();
    assert_eq!(repaired["captured"], "2027-01-01T11:22:33", "{repaired}");
    assert_eq!(repaired["day"], "2027-01-01", "{repaired}");
    assert_eq!(repaired["time_known"], true, "{repaired}");
}

#[test]
fn a_floating_time_is_not_cleared_by_a_utc_basename_spelling() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("a")).unwrap();
    fs::write(library.join("a/float.jpg"), b"no metadata").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();
    let catalog = library_scan::catalog_file(&library);
    let check = checkpoint(&home, &library);
    let provenance = [serde_json::json!({
        "stored_path":"other/float.jpg",
        "original_path":"other/float.jpg",
        "sha256":"ee".repeat(32),
        "capture":{"from":"exif","resolved":"2027-01-01T09:34:51Z"}
    })];
    fs::write(
        home.join("provenance.jsonl"),
        provenance
            .iter()
            .map(|value| value.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
    let _unreadable = UnreadablePhotos::hold([library.join("a/float.jpg")]);
    write_repair_rows(
        &catalog,
        &check,
        "a/float.jpg",
        "2027-01-01T09:34:51",
        "2027-01-01",
    );
    reset_repair_marker(&catalog, &dir.path().join("previous-repair-marker"));
    library_scan::backfill_capture_times(&library, &home, None).unwrap();
    std::env::remove_var("ALBUMEN_HOME");
    let kept = rows(&catalog)
        .into_iter()
        .find(|row| row["path"].as_str() == Some("a/float.jpg"))
        .unwrap();
    assert_eq!(kept["captured"], "2027-01-01T09:34:51", "{kept}");
    assert_eq!(kept["time_known"], true, "{kept}");
    assert_eq!(kept["day"], "2027-01-01", "{kept}");
}

#[test]
fn exif_utc_offset_is_stored_as_an_offset_and_no_offset_stays_floating() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::write(
        library.join("plus.jpg"),
        exif_jpeg("2027:01:01 00:15:02", Some("+00:00")),
    )
    .unwrap();
    fs::write(
        library.join("minus.jpg"),
        exif_jpeg("2027:01:01 23:55:02", Some("-00:00")),
    )
    .unwrap();
    fs::write(
        library.join("floating.jpg"),
        exif_jpeg("2027:01:01 00:00:00", None),
    )
    .unwrap();
    fs::write(library.join("sidecar.jpg"), b"no exif").unwrap();
    fs::write(
        library.join("sidecar.jpg.albumen.json"),
        br#"{"photoTakenTimeUtc":"2027-01-01T00:15:02Z"}"#,
    )
    .unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();
    let catalog = rows(&library_scan::catalog_file(&library));
    std::env::remove_var("ALBUMEN_HOME");
    for (name, expected) in [
        ("plus.jpg", "2027-01-01T00:15:02+00:00"),
        ("minus.jpg", "2027-01-01T23:55:02+00:00"),
        ("floating.jpg", "2027-01-01T00:00:00"),
        ("sidecar.jpg", "2027-01-01T00:15:02Z"),
    ] {
        let found = catalog
            .iter()
            .find(|v| v["name"].as_str() == Some(name))
            .unwrap();
        assert_eq!(found["captured"], expected, "{name}");
        assert_eq!(found["day"], "2027-01-01", "{name}");
        assert_eq!(found["time_known"], true, "{name}");
    }
}

fn http(port: u16, method: &str, path: &str, token: Option<&str>, body: &str) -> (u16, String) {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let auth = token
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    let length = if body.is_empty() && method == "GET" {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", body.len())
    };
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{auth}{length}\r\n{body}"
    );
    stream.write_all(head.as_bytes()).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let status = reply
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let body = reply
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    (status, body)
}

#[test]
fn the_catalog_api_delivers_the_full_capture_time() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    library_with_photos(&library);
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&library, None).unwrap();

    let mut server = albumen_mcp::lan::start(
        &library,
        &home,
        albumen_mcp::lan::LanOptions::testing(vec![]),
    )
    .unwrap();
    let (status, minted) = http(
        server.port,
        "POST",
        "/v1/admin/pairing",
        Some(&server.admin_token),
        "{}",
    );
    assert_eq!(status, 200, "{minted}");
    let code = serde_json::from_str::<Value>(&minted).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, paired) = http(
        server.port,
        "POST",
        "/v1/pair",
        None,
        &serde_json::json!({"token": code, "device_name": "iPhone"}).to_string(),
    );
    assert_eq!(status, 200, "{paired}");
    let token = serde_json::from_str::<Value>(&paired).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = http(server.port, "GET", "/v1/catalog", Some(&token), "");
    server.shutdown();
    std::env::remove_var("ALBUMEN_HOME");
    assert_eq!(status, 200, "{body}");
    let lines: Vec<Value> = body
        .lines()
        .filter(|line| line.starts_with('{'))
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let plain = row(&lines, "plain.jpg");
    assert_eq!(plain["captured"], "2027-01-01T09:34:51", "{body}");
    assert_eq!(plain["day"], "2027-01-01");
    let unknown = row(&lines, "unknown.jpg");
    assert_eq!(unknown["time_known"], false, "{body}");
}
