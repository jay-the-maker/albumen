// SPDX-License-Identifier: Apache-2.0

//! Four read-only source kinds. Every source tree's fingerprint matches
//! before and after. The same import identity updates last_seen. A different
//! source kind or album adds a row. A wide EXIF and sidecar gap stays unresolved.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[test]
fn import_keeps_sources_and_records_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let staging = dir.path().join("staging");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&staging).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);

    let folder = dir.path().join("folder");
    let synced = dir.path().join("synced");
    let account = dir.path().join("account");
    fs::create_dir_all(folder.join("Album")).unwrap();
    fs::create_dir_all(synced.join("Album")).unwrap();
    fs::create_dir_all(account.join("Trip")).unwrap();

    let shared = b"synthetic-reunion-shared\n";
    fs::write(folder.join("Album/note.txt"), shared).unwrap();
    fs::write(synced.join("Album/note.txt"), shared).unwrap();

    let exif = "2018:05:06 07:08:09";
    let jpeg = exif_jpeg(exif);
    let photo = account.join("Trip/photo.jpg");
    fs::write(&photo, &jpeg).unwrap();
    set_mtime(&photo, 1_622_548_800);
    let sidecar = account.join("Trip/photo.jpg.json");
    fs::write(
        &sidecar,
        br#"{"photoTakenTime":{"timestamp":"1600000000"},"geoData":{"latitude":37.5,"longitude":-122.2,"altitude":12.0}}"#,
    )
    .unwrap();
    set_mtime(&sidecar, 1_580_000_000);

    let zip_path = dir.path().join("shared.zip");
    write_zip(&zip_path, &[("Album/card.txt", b"synthetic-reunion-zip\n")]);

    let sources = [&folder, &synced, &account];
    let before: Vec<_> = sources.iter().map(|path| tree_fingerprint(path)).collect();
    let zip_before = file_fingerprint(&zip_path);

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    let plan = open
        .call(
            "import",
            &json!({
                "from": folder,
                "kind": "folder",
                "contributor": "contributor-a",
                "to": staging,
            }),
        )
        .unwrap();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["would_copy"], 1);
    assert!(!staging.join("Album/note.txt").exists());
    assert_eq!(tree_fingerprint(&folder), before[0]);

    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    let first = writing
        .call(
            "import",
            &json!({
                "from": folder,
                "kind": "folder",
                "contributor": "contributor-a",
                "album": "Album",
                "to": staging,
            }),
        )
        .unwrap();
    assert_eq!(first["copied"], 1);
    assert_eq!(first["items"][0]["status"], "copied");
    let hash = first["items"][0]["sha256"].as_str().unwrap().to_string();

    let second = writing
        .call(
            "import",
            &json!({
                "from": synced,
                "kind": "synced-folder",
                "contributor": "contributor-b",
                "to": staging,
            }),
        )
        .unwrap();
    assert_eq!(second["verified_skip"], 1);
    assert_eq!(second["copied"], 0);
    assert_eq!(second["items"][0]["sha256"], hash);

    let rows = writing
        .call("provenance", &json!({"sha256": hash}))
        .unwrap();
    assert_eq!(rows["rows"].as_array().unwrap().len(), 2, "{rows}");
    let contributors: Vec<_> = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["contributor"].as_str().unwrap())
        .collect();
    assert_eq!(contributors, ["contributor-a", "contributor-b"]);
    let imported_at = rows["rows"][0]["imported_at"].as_str().unwrap().to_string();
    assert!(imported_at.ends_with('Z'), "{imported_at}");
    assert_eq!(rows["rows"][0]["last_seen"].as_str().unwrap(), imported_at);

    let again = writing
        .call(
            "import",
            &json!({
                "from": folder,
                "kind": "folder",
                "contributor": "contributor-a",
                "album": "Album",
                "to": staging,
            }),
        )
        .unwrap();
    assert_eq!(again["verified_skip"], 1);
    assert_eq!(again["copied"], 0);
    let rows = writing
        .call("provenance", &json!({"sha256": hash}))
        .unwrap();
    assert_eq!(rows["rows"].as_array().unwrap().len(), 2, "{rows}");
    assert_eq!(
        rows["rows"][0]["imported_at"].as_str().unwrap(),
        imported_at
    );
    let last_seen = rows["rows"][0]["last_seen"].as_str().unwrap();
    assert!(last_seen.ends_with('Z'), "{last_seen}");
    assert!(
        last_seen >= imported_at.as_str(),
        "{last_seen} {imported_at}"
    );

    let other_album = writing
        .call(
            "import",
            &json!({
                "from": folder,
                "kind": "folder",
                "contributor": "contributor-a",
                "album": "Other",
                "to": staging,
            }),
        )
        .unwrap();
    assert_eq!(other_album["copied"], 0, "{other_album}");
    let rows = writing
        .call("provenance", &json!({"sha256": hash}))
        .unwrap();
    assert_eq!(rows["rows"].as_array().unwrap().len(), 3, "{rows}");
    let albums: Vec<_> = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["album"].as_str().unwrap_or(""))
        .collect();
    assert!(albums.contains(&"Other"), "{albums:?}");

    let exported = writing
        .call(
            "import",
            &json!({
                "from": account,
                "kind": "account-export",
                "contributor": "contributor-a",
                "to": staging,
            }),
        )
        .unwrap();
    assert!(
        !exported["sidecars"].as_array().unwrap().is_empty(),
        "{exported}"
    );
    let copied_jpeg = fs::read(staging.join("Trip/photo.jpg")).unwrap();
    assert_eq!(copied_jpeg, jpeg);
    assert!(copied_jpeg
        .windows(exif.len())
        .any(|window| window == exif.as_bytes()));
    let copied_json = fs::read(staging.join("Trip/photo.jpg.json")).unwrap();
    assert_eq!(copied_json, fs::read(&sidecar).unwrap());
    let albumen = fs::read_to_string(staging.join("Trip/photo.jpg.albumen.json")).unwrap();
    assert!(albumen.contains("1600000000"), "{albumen}");
    assert!(albumen.contains("2020-09-13T12:26:40Z"), "{albumen}");
    assert!(albumen.contains("37.5"), "{albumen}");
    assert!(!albumen.contains(exif), "{albumen}");
    let albumen_json: serde_json::Value = serde_json::from_str(&albumen).unwrap();
    assert_eq!(albumen_json["capture"]["from"], "conflict");
    assert_eq!(albumen_json["capture"]["conflict"], true);
    assert!(albumen_json["capture"]["resolved"].is_null());
    assert_eq!(albumen_json["capture"]["exif"], "2018-05-06T07:08:09");
    assert_eq!(albumen_json["capture"]["sidecar"], "2020-09-13T12:26:40Z");
    assert!(albumen_json["capture"].get("mtime").is_none(), "{albumen}");
    let photo_hash = exported["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["original_path"] == "Trip/photo.jpg")
        .unwrap()["sha256"]
        .as_str()
        .unwrap();
    let photo_rows = writing
        .call("provenance", &json!({"sha256": photo_hash}))
        .unwrap();
    assert_eq!(photo_rows["rows"][0]["capture"]["from"], "conflict");
    assert!(photo_rows["rows"][0]["capture"]["resolved"].is_null());
    let source_mtime = mtime_secs(&photo);
    let copy_mtime = mtime_secs(&staging.join("Trip/photo.jpg"));
    assert_eq!(copy_mtime, source_mtime);
    assert_ne!(source_mtime, 1_600_000_000);

    let zipped = writing
        .call(
            "import",
            &json!({
                "from": zip_path,
                "kind": "shared-zip",
                "contributor": "contributor-c",
                "to": staging,
            }),
        )
        .unwrap();
    assert_eq!(zipped["copied"], 1, "{zipped}");
    assert_eq!(
        fs::read(staging.join("Album/card.txt")).unwrap(),
        b"synthetic-reunion-zip\n"
    );

    assert_eq!(tree_fingerprint(&folder), before[0]);
    assert_eq!(tree_fingerprint(&synced), before[1]);
    assert_eq!(tree_fingerprint(&account), before[2]);
    assert_eq!(file_fingerprint(&zip_path), zip_before);
    std::env::remove_var("ALBUMEN_HOME");
}

fn exif_jpeg(datetime: &str) -> Vec<u8> {
    assert_eq!(datetime.len(), 19);
    let mut payload = Vec::new();
    payload.extend_from_slice(b"II");
    payload.extend_from_slice(&42u16.to_le_bytes());
    payload.extend_from_slice(&8u32.to_le_bytes());
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.extend_from_slice(&0x8769u16.to_le_bytes());
    payload.extend_from_slice(&4u16.to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    let exif_ifd = 8u32 + 2 + 12 + 4;
    payload.extend_from_slice(&exif_ifd.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.extend_from_slice(&0x9003u16.to_le_bytes());
    payload.extend_from_slice(&2u16.to_le_bytes());
    payload.extend_from_slice(&20u32.to_le_bytes());
    let value_off = exif_ifd + 2 + 12 + 4;
    payload.extend_from_slice(&value_off.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(datetime.as_bytes());
    payload.push(0);
    let mut app = Vec::new();
    app.extend_from_slice(b"Exif\0\0");
    app.extend_from_slice(&payload);
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpeg.extend_from_slice(&((app.len() + 2) as u16).to_be_bytes());
    jpeg.extend_from_slice(&app);
    jpeg.extend_from_slice(&[0xFF, 0xD9]);
    jpeg
}

fn set_mtime(path: &Path, secs: u64) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

fn mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, bytes) in files {
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn tree_fingerprint(root: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    walk_fp(root, root, &mut lines);
    lines.sort();
    lines
}

fn walk_fp(root: &Path, dir: &Path, lines: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            walk_fp(root, &path, lines);
            continue;
        }
        let relative = path.strip_prefix(root).unwrap().display().to_string();
        lines.push(format!(
            "{relative} {} {}",
            mtime_secs(&path),
            sha256_hex(&path).unwrap()
        ));
    }
}

fn file_fingerprint(path: &Path) -> String {
    format!("{} {}", mtime_secs(path), sha256_hex(path).unwrap())
}
