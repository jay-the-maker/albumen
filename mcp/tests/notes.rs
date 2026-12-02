// SPDX-License-Identifier: Apache-2.0

//! A rating is stored by SHA-256 in the data folder. The other copy of the
//! same bytes reads that rating. The files themselves stay as they were.

use std::fs;
use std::path::{Path, PathBuf};

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

#[test]
fn a_rating_on_one_copy_is_the_rating_of_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);

    let left = dir.path().join("left");
    let right = dir.path().join("right");
    fs::create_dir(&left).unwrap();
    fs::create_dir(&right).unwrap();
    let bytes = b"synthetic-reunion-note\n";
    let left_file = left.join("note.txt");
    let right_file = right.join("note.txt");
    fs::write(&left_file, bytes).unwrap();
    fs::write(&right_file, bytes).unwrap();
    let mut sidecar_name = left_file.as_os_str().to_os_string();
    sidecar_name.push(".albumen.json");
    let sidecar = PathBuf::from(sidecar_name);
    fs::write(&sidecar, b"{\"favorite\":true}\n").unwrap();
    let before = [
        fingerprint(&left_file),
        fingerprint(&right_file),
        fingerprint(&sidecar),
    ];

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    let plan = open
        .call(
            "note_set",
            &json!({"path": left_file, "rating": 4, "flag": "pick", "favorite": true}),
        )
        .unwrap();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["applied"], false);
    assert_eq!(plan["gate"], "process");
    assert_eq!(plan["rating"], 4);
    assert!(!home.join("notes.json").exists());

    let writing = Library::new(library, false, false, true, None).unwrap();
    let stored = writing
        .call(
            "note_set",
            &json!({"path": left_file, "rating": 4, "flag": "pick", "favorite": true}),
        )
        .unwrap();
    assert_eq!(stored["applied"], true);
    assert_eq!(stored["gate"], "process");
    let from_right = writing
        .call("note_get", &json!({"path": right_file}))
        .unwrap();
    assert_eq!(from_right["sha256"], stored["sha256"]);
    assert_eq!(from_right["rating"], 4);
    assert_eq!(from_right["flag"], "pick");
    assert_eq!(from_right["favorite"], true);
    assert_eq!(from_right["imported"], false);
    assert!(from_right["event_id"].is_null());
    let from_left = writing
        .call(
            "note_get",
            &json!({"sha256": stored["sha256"], "path": left_file}),
        )
        .unwrap();
    assert_eq!(from_left["rating"], 4);
    assert_eq!(from_left["imported"], true);

    let unchanged = open
        .call("note_set", &json!({"path": right_file, "rating": 1}))
        .unwrap();
    assert_eq!(unchanged["dry_run"], true);
    assert_eq!(
        writing
            .call("note_get", &json!({"path": right_file}))
            .unwrap()["rating"],
        4
    );
    assert!(writing
        .call("note_set", &json!({"path": right_file, "rating": 6}))
        .is_err());
    assert!(writing
        .call("note_set", &json!({"path": right_file, "flag": "delete"}))
        .is_err());

    assert_eq!(fingerprint(&left_file), before[0]);
    assert_eq!(fingerprint(&right_file), before[1]);
    assert_eq!(fingerprint(&sidecar), before[2]);
    assert!(!right.join("note.txt.albumen.json").exists());
    let notes: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join("notes.json")).unwrap()).unwrap();
    let hash = stored["sha256"].as_str().unwrap();
    assert_eq!(notes["notes"][hash]["rating"], 4);
    assert!(notes["notes"].get(left_file.to_str().unwrap()).is_none());
    std::env::remove_var("ALBUMEN_HOME");
}

fn fingerprint(path: &Path) -> String {
    let meta = fs::metadata(path).unwrap();
    format!(
        "{} {}",
        meta.modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
        sha256_hex(path).unwrap()
    )
}
