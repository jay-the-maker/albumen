// SPDX-License-Identifier: Apache-2.0

//! Activity stays in the data folder. A redacted report hides paths.

use std::fs;
use std::sync::Mutex;

use albumen_mcp::Library;
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn a_report_stays_local_and_can_hide_paths() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::write(library.join("photo.txt"), b"synthetic\n").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    std::env::set_var("ALBUMEN_DIAG_CAP", "80");

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    open.call("browse", &json!({})).unwrap();
    let report = open.call("diagnostics", &json!({})).unwrap();
    assert_eq!(report["job"], "browse");
    assert_eq!(report["telemetry"], false);
    assert!(report["data_folder_bytes"].as_u64().unwrap() > 0);
    assert!(report["data_folder"]
        .as_str()
        .unwrap()
        .contains(home.to_str().unwrap()));
    let hidden = open.call("diagnostics", &json!({"redact": true})).unwrap();
    let folder = hidden["data_folder"].as_str().unwrap();
    assert_eq!(folder, "<data>", "{hidden}");
    assert!(!folder.contains(home.to_str().unwrap()));
    assert!(home.join("diagnostics/activity.jsonl").is_file());
    std::env::remove_var("ALBUMEN_DIAG_CAP");
    std::env::remove_var("ALBUMEN_HOME");
}
