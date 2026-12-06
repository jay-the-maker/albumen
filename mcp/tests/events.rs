// SPDX-License-Identifier: Apache-2.0

//! Events group capture days in the data folder. Merge and split restore
//! the earlier groups. The picture files stay as they were.

use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

#[test]
fn merge_and_split_restore_the_capture_days() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);

    let early = library.join("early.jpg");
    let later = library.join("later.jpg");
    let undated = library.join("plain.jpg");
    fs::write(&early, exif_jpeg("2018:05:06 07:08:09")).unwrap();
    fs::write(&later, exif_jpeg("2020:09:13 12:26:40")).unwrap();
    fs::write(&undated, [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
    set_mtime(&undated, 1_600_000_000);
    let before = [
        fingerprint(&early),
        fingerprint(&later),
        fingerprint(&undated),
    ];

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    let listed = open.call("events", &json!({})).unwrap();
    let names: Vec<_> = listed["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["2018-05-06", "2020-09-13", "Undated"], "{listed}");
    let early_event = listed["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["name"] == "2018-05-06")
        .unwrap();
    assert_eq!(early_event["photos"][0]["path"], "early.jpg");
    assert_eq!(
        early_event["photos"][0]["sha256"].as_str().unwrap(),
        sha256_hex(&early).unwrap()
    );
    assert!(!names.iter().any(|name| name.contains("2020-09-13T")));
    let plan = open
        .call(
            "event_merge",
            &json!({
                "ids": ["day:2018-05-06", "day:2020-09-13"],
                "name": "Reunion",
            }),
        )
        .unwrap();
    assert_eq!(plan["dry_run"], true);
    assert!(!home.join("events.json").exists());

    let writing = Library::new(library, false, false, true, None).unwrap();
    let merged = writing
        .call(
            "event_merge",
            &json!({
                "ids": ["day:2018-05-06", "day:2020-09-13"],
                "name": "Reunion",
            }),
        )
        .unwrap();
    assert_eq!(merged["applied"], true);
    let reunion = merged["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["name"] == "Reunion")
        .unwrap();
    assert_eq!(reunion["count"], 2);
    let early_hash = sha256_hex(&early).unwrap();
    let later_hash = sha256_hex(&later).unwrap();
    let members = reunion["members"].as_array().unwrap();
    assert!(members.iter().any(|item| item == &early_hash));
    assert!(members.iter().any(|item| item == &later_hash));

    let split = writing
        .call(
            "event_split",
            &json!({
                "id": reunion["id"],
                "sha256s": [later_hash],
                "name": "2020-09-13",
            }),
        )
        .unwrap();
    let names: Vec<_> = split["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"2018-05-06".to_string()), "{names:?}");
    assert!(names.contains(&"2020-09-13".to_string()), "{names:?}");
    assert!(!names.contains(&"Reunion".to_string()), "{names:?}");

    let again = writing.call("events", &json!({})).unwrap();
    let ids: Vec<_> = again["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["id"].as_str().unwrap().to_string())
        .collect();
    let mut reversed = ids.clone();
    reversed.reverse();
    let ordered = writing
        .call("event_order", &json!({"ids": reversed}))
        .unwrap();
    assert_eq!(ordered["events"][0]["id"], ids[ids.len() - 1]);
    let restored = writing.call("event_order", &json!({"ids": ids})).unwrap();
    let back: Vec<_> = restored["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["id"].as_str().unwrap())
        .collect();
    assert_eq!(back, ids.iter().map(String::as_str).collect::<Vec<_>>());

    assert_eq!(fingerprint(&early), before[0]);
    assert_eq!(fingerprint(&later), before[1]);
    assert_eq!(fingerprint(&undated), before[2]);
    assert!(home.join("events.json").is_file());
    assert!(!library_events_beside(&early));
    std::env::remove_var("ALBUMEN_HOME");
}

fn library_events_beside(path: &Path) -> bool {
    path.parent().unwrap().join("events.json").is_file()
}

fn fingerprint(path: &Path) -> String {
    format!(
        "{} {}",
        fs::metadata(path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
        sha256_hex(path).unwrap()
    )
}

fn set_mtime(path: &Path, secs: u64) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

fn exif_jpeg(datetime: &str) -> Vec<u8> {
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
