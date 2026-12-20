// SPDX-License-Identifier: Apache-2.0

//! End-to-end CLI tests for `albumen archive configure|list|show` and selective sync.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "albumen-cli-selective-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn isolated_home() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("albumen-cli-home-{}-{}", std::process::id(), n));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn albumen() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.env("ALBUMEN_HOME", isolated_home());
    cmd
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn cli_configure_list_show_and_sync_by_name_and_inline_year() {
    let tmp = TmpDir::new("e2e");
    let src = tmp.path().join("source");
    let dest = tmp.path().join("nas-dest");
    let adhoc_dest = tmp.path().join("adhoc-dest");
    let data = tmp.path().join("data");

    // Filenames carry ISO dates so MetadataDates resolves capture day without exiftool.
    write_file(&src.join("20150704_pic.jpg"), b"synthetic-2015-cli");
    write_file(&src.join("20160518_pic.jpg"), b"synthetic-2016-may-cli");
    write_file(
        &src.join("Events/20160622_pic.jpg"),
        b"synthetic-2016-jun-cli",
    );
    write_file(&src.join("20170901_pic.jpg"), b"synthetic-2017-cli");

    // 1. Configure named archive location with year 2016
    let out = albumen()
        .args([
            "archive",
            "configure",
            "--name",
            "home-nas",
            "--dest",
            dest.to_str().unwrap(),
            "--year",
            "2016",
            "--reserve",
            "0",
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "configure failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(data.join("archives/home-nas.json").is_file());

    // 2. List configured archive locations
    let list_out = albumen()
        .args(["archive", "list", "--data-dir", data.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_text = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_text.contains("home-nas"), "{list_text}");
    assert!(list_text.contains("year:2016"), "{list_text}");

    // 3. Show configured archive location
    let show_out = albumen()
        .args([
            "archive",
            "show",
            "--name",
            "home-nas",
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(show_out.status.success());
    let show_text = String::from_utf8_lossy(&show_out.stdout);
    assert!(show_text.contains("name: home-nas"), "{show_text}");
    assert!(show_text.contains("selection: year:2016"), "{show_text}");

    // 4. Run archive sync by saved name
    let run_out = albumen()
        .args([
            "archive",
            "--name",
            "home-nas",
            "--source",
            src.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let run_text = String::from_utf8_lossy(&run_out.stdout);
    assert!(run_text.contains("copied: 2"), "{run_text}");
    assert!(run_text.contains("skipped unselected: 2"), "{run_text}");
    assert!(dest.join("2016/2016-05-18/20160518_pic.jpg").is_file());
    assert!(dest.join("2016/2016-06-22/20160622_pic.jpg").is_file());
    assert!(!dest.join("2015").exists());
    assert!(!dest.join("2017").exists());

    // 5. Ad-hoc inline --range sync (backwards-compatible direct --source/--dest)
    let adhoc_out = albumen()
        .args([
            "archive",
            "--source",
            src.to_str().unwrap(),
            "--dest",
            adhoc_dest.to_str().unwrap(),
            "--range",
            "2016-06-01..2016-06-30",
            "--reserve",
            "0",
            "--data-dir",
            tmp.path().join("adhoc-data").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        adhoc_out.status.success(),
        "adhoc failed: {}",
        String::from_utf8_lossy(&adhoc_out.stderr)
    );
    assert!(adhoc_dest
        .join("2016/2016-06-22/20160622_pic.jpg")
        .is_file());
    assert!(!adhoc_dest.join("2016/2016-05-18/20160518_pic.jpg").exists());
}
