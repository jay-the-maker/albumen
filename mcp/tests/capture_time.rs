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
