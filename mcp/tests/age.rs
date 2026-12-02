// SPDX-License-Identifier: Apache-2.0

//! Age uses capture.resolved. A file with only mtime stays blank.

use std::fs;
use std::sync::Mutex;

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn age_uses_the_resolved_capture_time() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let photo = library.join("day.jpg");
    fs::write(&photo, b"not-a-real-photo").unwrap();
    fs::write(
        library.join("day.jpg.json"),
        r#"{"photoTakenTime":{"timestamp":"946684800"}}"#,
    )
    .unwrap();
    let undated = library.join("undated.jpg");
    fs::write(&undated, b"also-not-a-photo").unwrap();
    let sha = sha256_hex(&photo).unwrap();
    let undated_sha = sha256_hex(&undated).unwrap();
    let before = sha.clone();

    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    let planned = writing
        .call(
            "person_set_birthdate",
            &json!({"name": "table-one", "birthdate": "1990-01-01", "confirm": false}),
        )
        .unwrap();
    assert_eq!(planned["dry_run"], true);
    assert!(!home.join("people.json").exists());
    let bad = writing
        .call(
            "person_set_birthdate",
            &json!({"name": "table-one", "birthdate": "1990-02-31", "confirm": true}),
        )
        .unwrap_err();
    assert!(bad.contains("YYYY-MM-DD"), "{bad}");

    writing
        .call(
            "person_set_birthdate",
            &json!({"name": "table-one", "birthdate": "1990-01-01", "confirm": true}),
        )
        .unwrap();
    let aged = writing
        .call("person_age", &json!({"name": "table-one", "sha256": sha}))
        .unwrap();
    assert_eq!(aged["captured"], "2000-01-01T00:00:00Z");
    assert_eq!(aged["age_years"], 10, "{aged}");
    let blank = writing
        .call(
            "person_age",
            &json!({"name": "table-one", "sha256": undated_sha}),
        )
        .unwrap();
    assert!(blank["captured"].is_null(), "{blank}");
    assert!(blank["age_years"].is_null(), "{blank}");
    let missing = writing
        .call("person_age", &json!({"name": "table-two", "sha256": sha}))
        .unwrap();
    assert!(missing["age_years"].is_null(), "{missing}");
    assert_eq!(sha256_hex(&photo).unwrap(), before);
    std::env::remove_var("ALBUMEN_HOME");
}
