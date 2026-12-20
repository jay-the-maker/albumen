// SPDX-License-Identifier: Apache-2.0

//! `albumen manifest` and `albumen scrub` leave the library as they found it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn isolated_home() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("albumen-cli-manifest-{}-{}", std::process::id(), n));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn albumen(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.env("ALBUMEN_HOME", home);
    cmd
}

fn plant(root: &Path) -> PathBuf {
    let library = root.join("library");
    let day = library.join("2024").join("2024-06-01");
    fs::create_dir_all(&day).unwrap();
    let mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    write_named(&day, "IMG 0001.jpg", b"jpeg-bytes", mtime);
    write_named(&library, "note with spaces.txt", b"note-bytes", mtime);
    library
}

fn write_named(dir: &Path, name: &str, bytes: &[u8], mtime: SystemTime) {
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    fs::File::open(&path).unwrap().set_modified(mtime).unwrap();
}

fn snapshot(path: &Path) -> (Vec<u8>, SystemTime, u32) {
    let bytes = fs::read(path).unwrap();
    let meta = fs::metadata(path).unwrap();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::MetadataExt;
        meta.mode()
    };
    #[cfg(not(unix))]
    let mode = 0;
    (bytes, meta.modified().unwrap(), mode)
}

fn run(home: &Path, args: &[&str]) -> (std::process::ExitStatus, String) {
    let output = albumen(home).args(args).output().expect("run albumen");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status, text)
}

#[test]
fn manifest_writes_gnu_sums_and_refuses_an_output_inside_the_library() {
    let home = isolated_home();
    let root = tempfile::tempdir().unwrap();
    let library = plant(root.path());
    let photo = library.join("2024/2024-06-01/IMG 0001.jpg");
    let before = snapshot(&photo);

    let inside = library.join("SHA256SUMS");
    let (status, text) = run(
        &home,
        &[
            "manifest",
            library.to_str().unwrap(),
            "--out",
            inside.to_str().unwrap(),
        ],
    );
    assert!(!status.success(), "{text}");
    assert!(text.contains("inside"), "{text}");
    assert!(!inside.exists());

    let out = root.path().join("library.sha256");
    let (status, text) = run(
        &home,
        &[
            "manifest",
            library.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert!(status.success(), "{text}");
    let sums = fs::read_to_string(&out).unwrap();
    assert!(sums.contains("  2024/2024-06-01/IMG 0001.jpg\n"), "{sums}");
    assert!(sums.contains("  note with spaces.txt\n"), "{sums}");
    assert_eq!(snapshot(&photo), before);

    #[cfg(target_os = "linux")]
    {
        let check = Command::new("sha256sum")
            .arg("-c")
            .arg(&out)
            .current_dir(&library)
            .status()
            .unwrap();
        assert_eq!(check.code(), Some(0));
    }
}

#[test]
fn export_writes_sha256sums_beside_albumen_manifest() {
    let home = isolated_home();
    let root = tempfile::tempdir().unwrap();
    let library = plant(root.path());
    let dest = root.path().join("export");
    let (status, text) = run(
        &home,
        &[
            "export",
            "--from",
            library.to_str().unwrap(),
            "--to",
            dest.to_str().unwrap(),
            "--apply",
        ],
    );
    assert!(status.success(), "{text}");
    assert!(dest.join("ALBUMEN-MANIFEST.txt").is_file());
    let sums = dest.join("SHA256SUMS");
    assert!(sums.is_file());
    let text_sums = fs::read_to_string(&sums).unwrap();
    assert!(
        text_sums.contains("  2024/2024-06-01/IMG 0001.jpg\n"),
        "{text_sums}"
    );
    let (status, text) = run(
        &home,
        &[
            "verify-manifest",
            "--manifest",
            dest.join("ALBUMEN-MANIFEST.txt").to_str().unwrap(),
            "--against",
            dest.to_str().unwrap(),
        ],
    );
    assert!(status.success(), "{text}");

    #[cfg(target_os = "linux")]
    {
        let check = Command::new("sha256sum")
            .arg("-c")
            .arg("SHA256SUMS")
            .current_dir(&dest)
            .status()
            .unwrap();
        assert_eq!(check.code(), Some(0));
    }
}

#[test]
fn scrub_clean_library_exits_zero_and_leaves_files() {
    let home = isolated_home();
    let root = tempfile::tempdir().unwrap();
    let library = plant(root.path());
    let photo = library.join("note with spaces.txt");
    let before = snapshot(&photo);
    let manifest = root.path().join("library.sha256");
    let (status, text) = run(
        &home,
        &[
            "manifest",
            library.to_str().unwrap(),
            "--out",
            manifest.to_str().unwrap(),
        ],
    );
    assert!(status.success(), "{text}");
    let report_dir = root.path().join("scrub");
    let output = albumen(&home)
        .args([
            "scrub",
            library.to_str().unwrap(),
            "--manifest",
            manifest.to_str().unwrap(),
            "--report-dir",
            report_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(0), "{text}");
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["schema"], "albumen-scrub/1");
    assert_eq!(summary["ok"], 2);
    assert_eq!(summary["corrupted"], 0);
    assert_eq!(summary["missing"], 0);
    assert_eq!(snapshot(&photo), before);
    assert!(report_dir.join("latest.json").is_file());
}

#[test]
fn scrub_reports_corruption_missing_and_untracked() {
    let home = isolated_home();
    let root = tempfile::tempdir().unwrap();
    let library = plant(root.path());
    let photo = library.join("note with spaces.txt");
    let manifest = root.path().join("library.sha256");
    let (status, text) = run(
        &home,
        &[
            "manifest",
            library.to_str().unwrap(),
            "--out",
            manifest.to_str().unwrap(),
        ],
    );
    assert!(status.success(), "{text}");

    let mut bytes = fs::read(&photo).unwrap();
    bytes[0] ^= 0xff;
    fs::write(&photo, &bytes).unwrap();
    let before = snapshot(&photo);
    let report_dir = root.path().join("scrub-corrupt");
    let output = albumen(&home)
        .args([
            "scrub",
            library.to_str().unwrap(),
            "--manifest",
            manifest.to_str().unwrap(),
            "--report-dir",
            report_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(snapshot(&photo), before);
    let latest: serde_json::Value =
        serde_json::from_slice(&fs::read(report_dir.join("latest.json")).unwrap()).unwrap();
    assert_eq!(latest["corrupted"], 1);
    let report_path = latest["report"].as_str().unwrap();
    let report = fs::read_to_string(report_path).unwrap();
    let corrupted: serde_json::Value = report
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .find(|value: &serde_json::Value| value["status"] == "corrupted")
        .expect("corrupted record");
    assert_eq!(corrupted["path"], "note with spaces.txt");
    assert_eq!(corrupted["expected_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(corrupted["actual_sha256"].as_str().unwrap().len(), 64);
    assert_ne!(corrupted["expected_sha256"], corrupted["actual_sha256"]);

    fs::write(&photo, b"note-bytes").unwrap();
    fs::remove_file(library.join("2024/2024-06-01/IMG 0001.jpg")).unwrap();
    fs::write(library.join("extra.txt"), b"new-bytes").unwrap();
    let report_dir = root.path().join("scrub-missing");
    let output = albumen(&home)
        .args([
            "scrub",
            library.to_str().unwrap(),
            "--manifest",
            manifest.to_str().unwrap(),
            "--report-dir",
            report_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["missing"], 1);
    assert_eq!(summary["untracked"], 1);
    let report = fs::read_to_string(summary["report"].as_str().unwrap()).unwrap();
    assert!(report.contains("\"status\":\"missing\""), "{report}");
    assert!(report.contains("\"status\":\"untracked\""), "{report}");
}

#[test]
fn scrub_refuses_a_report_dir_inside_the_library() {
    let home = isolated_home();
    let root = tempfile::tempdir().unwrap();
    let library = plant(root.path());
    let manifest = root.path().join("library.sha256");
    let (status, text) = run(
        &home,
        &[
            "manifest",
            library.to_str().unwrap(),
            "--out",
            manifest.to_str().unwrap(),
        ],
    );
    assert!(status.success(), "{text}");
    let inside = library.join("scrub");
    let (status, text) = run(
        &home,
        &[
            "scrub",
            library.to_str().unwrap(),
            "--manifest",
            manifest.to_str().unwrap(),
            "--report-dir",
            inside.to_str().unwrap(),
        ],
    );
    assert!(!status.success(), "{text}");
    assert!(text.contains("inside"), "{text}");
    assert!(!inside.exists());
}
