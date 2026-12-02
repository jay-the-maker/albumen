// SPDX-License-Identifier: Apache-2.0

//! Duplicate groups are an index in the data folder. No stored file is unlinked.

use std::fs;
use std::path::Path;

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

#[test]
fn dedup_records_groups_and_leaves_files_in_place() {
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
    fs::create_dir_all(folder.join("Album")).unwrap();
    fs::create_dir_all(synced.join("Album")).unwrap();
    let shared = b"synthetic-reunion-shared\n";
    fs::write(folder.join("Album/note.txt"), shared).unwrap();
    fs::write(synced.join("Album/note.txt"), shared).unwrap();
    fs::write(folder.join("Album/only.txt"), b"synthetic-reunion-only\n").unwrap();

    let before_sources = [tree_fingerprint(&folder), tree_fingerprint(&synced)];
    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing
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
    writing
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
    let stored_before = tree_fingerprint(&staging);

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    let plan = open.call("dedup_refresh", &json!({})).unwrap();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["groups"], 1);
    assert_eq!(plan["items"], 2);
    assert!(!home.join("duplicates.json").exists());

    let written = writing.call("dedup_refresh", &json!({})).unwrap();
    assert_eq!(written["applied"], true);
    assert_eq!(written["groups"], 1);
    let index = home.join("duplicates.json");
    assert!(index.is_file(), "{}", index.display());
    let listed = writing.call("duplicates", &json!({})).unwrap();
    assert_eq!(listed["indexed"], true);
    let groups = listed["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{listed}");
    assert_eq!(groups[0]["paths"].as_array().unwrap().len(), 1);
    let contributors: Vec<_> = groups[0]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|source| source["contributor"].as_str().unwrap())
        .collect();
    assert_eq!(contributors, ["contributor-a", "contributor-b"]);
    let only = sha256_hex(&staging.join("Album/only.txt")).unwrap();
    assert_ne!(groups[0]["sha256"].as_str().unwrap(), only);

    let page = writing.call("duplicates", &json!({"limit": 1})).unwrap();
    assert_eq!(page["groups"].as_array().unwrap().len(), 1);
    assert!(page["next_cursor"].is_null());

    writing.call("dedup_refresh", &json!({})).unwrap();
    assert_eq!(tree_fingerprint(&staging), stored_before);
    assert_eq!(tree_fingerprint(&folder), before_sources[0]);
    assert_eq!(tree_fingerprint(&synced), before_sources[1]);
    assert_eq!(fs::read(staging.join("Album/note.txt")).unwrap(), shared);
    assert!(staging.join("Album/only.txt").is_file());
    std::env::remove_var("ALBUMEN_HOME");
}

fn tree_fingerprint(root: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    walk(root, root, &mut lines);
    lines.sort();
    lines
}

fn walk(root: &Path, dir: &Path, lines: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            walk(root, &path, lines);
            continue;
        }
        let relative = path.strip_prefix(root).unwrap().display().to_string();
        lines.push(format!(
            "{relative} {} {}",
            meta.modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            sha256_hex(&path).unwrap()
        ));
    }
}
