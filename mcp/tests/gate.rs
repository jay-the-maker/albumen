// SPDX-License-Identifier: Apache-2.0

//! `apply_check` is the write gate. A refused name still fails. The library
//! bytes stay as they were.

use std::fs;
use std::path::Path;

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

#[test]
fn apply_check_and_a_refused_name_leave_the_library_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("reunion");
    fs::create_dir(&library).unwrap();
    fs::write(library.join("contributor-a.txt"), b"synthetic-reunion-a\n").unwrap();
    fs::write(library.join("contributor-b.txt"), b"synthetic-reunion-b\n").unwrap();
    let before = fingerprint(&library);

    let planned = Library::new(library.clone(), false, false, false, None).unwrap();
    let plan = planned
        .call(
            "apply_check",
            &json!({"action": "confirm_name", "confirm": true}),
        )
        .unwrap();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["applied"], false);
    assert_eq!(plan["library_changed"], false);
    assert!(plan["detail"].as_str().unwrap().contains("--apply"));

    let open = Library::new(library.clone(), false, false, true, None).unwrap();
    let waiting = open
        .call(
            "apply_check",
            &json!({"action": "confirm_name", "confirm": false}),
        )
        .unwrap();
    assert_eq!(waiting["needs_confirm"], true);
    assert_eq!(waiting["applied"], false);

    let ready = open
        .call(
            "apply_check",
            &json!({"action": "confirm_name", "confirm": true}),
        )
        .unwrap();
    assert_eq!(ready["applied"], true);
    assert_eq!(ready["dry_run"], false);
    assert_eq!(ready["library_changed"], false);

    let note = open
        .call("apply_check", &json!({"action": "note"}))
        .unwrap();
    assert_eq!(note["applied"], true);

    let refused = open.call("delete", &json!({}));
    assert!(refused.unwrap_err().contains("no delete tool"));
    assert!(open.call("remove", &json!({})).is_err());
    assert!(open.call("unlink", &json!({})).is_err());
    assert!(open.call("move", &json!({})).is_err());
    assert!(open.call("quarantine", &json!({})).is_err());

    let names: Vec<String> = planned
        .tool_defs()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    assert!(names.contains(&"apply_check".to_string()), "{names:?}");
    assert!(!names.iter().any(|name| name == "delete"));

    assert_eq!(fingerprint(&library), before);
}

#[test]
fn apply_check_is_one_decision_not_a_page() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("lib")).unwrap();
    let library = Library::new(dir.path().join("lib"), false, false, false, None).unwrap();
    let err = library
        .call("apply_check", &json!({"action": "note", "cursor": "next"}))
        .unwrap_err();
    assert!(err.contains("unknown apply_check field"), "{err}");
}

fn fingerprint(root: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    let mut names: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    names.sort();
    for path in names {
        let hash = sha256_hex(&path).unwrap();
        lines.push(format!(
            "{hash}  {}",
            path.file_name().unwrap().to_string_lossy()
        ));
    }
    lines
}
