// SPDX-License-Identifier: Apache-2.0

//! Single-instance enforcement for a library data folder.
//!
//! A held `LibraryLock` makes a mutating CLI command fail fast. Read-only
//! commands still run, and the same command succeeds after the lock is dropped.
//! Fixtures are synthetic. The lock file lives only in the temp data folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::UNIX_EPOCH;

use albumen_ingest::library_lock::{LibraryLock, LOCK_FILE};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "albumen-cli-lock-{tag}-{}-{}",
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

fn albumen() -> Command {
    Command::new(env!("CARGO_BIN_EXE_albumen"))
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn archive_run(source: &Path, dest: &Path, data: &Path) -> Output {
    albumen()
        .args([
            "archive",
            "--source",
            source.to_str().unwrap(),
            "--dest",
            dest.to_str().unwrap(),
            "--reserve",
            "0",
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap()
}

#[test]
fn mutating_archive_fails_while_the_library_lock_is_held() {
    let tmp = TmpDir::new("held");
    let source = tmp.path().join("source");
    let dest = tmp.path().join("dest");
    let data = tmp.path().join("data");
    write_file(&source.join("20160622_pic.jpg"), b"synthetic-lock-cli");
    fs::create_dir_all(&dest).unwrap();

    let configured = albumen()
        .args([
            "archive",
            "configure",
            "--name",
            "home-nas",
            "--dest",
            dest.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        configured.status.success(),
        "configure failed: {}",
        text(&configured)
    );

    let lock = LibraryLock::acquire(&data).unwrap();
    let holder = std::process::id();

    let blocked = archive_run(&source, &dest, &data);
    let blocked_text = text(&blocked);
    assert!(
        !blocked.status.success(),
        "archive ran while the lock was held: {blocked_text}"
    );
    assert!(
        blocked_text.contains("another Albumen instance"),
        "{blocked_text}"
    );
    assert!(
        blocked_text.contains(&format!("process {holder}")),
        "{blocked_text}"
    );
    assert!(
        blocked_text.contains(&data.display().to_string()),
        "{blocked_text}"
    );
    assert!(
        !dest.join("2016").exists(),
        "a refused archive wrote into the destination"
    );
    assert!(data.join(LOCK_FILE).is_file());

    let listed = albumen()
        .args(["archive", "list", "--data-dir", data.to_str().unwrap()])
        .output()
        .unwrap();
    let listed_text = text(&listed);
    assert!(
        listed.status.success(),
        "archive list blocked while the lock was held: {listed_text}"
    );

    let shown = albumen()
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
    let shown_text = text(&shown);
    assert!(
        shown.status.success(),
        "archive show blocked while the lock was held: {shown_text}"
    );
    assert!(shown_text.contains("name: home-nas"), "{shown_text}");

    let version = albumen().arg("--version").output().unwrap();
    let version_text = text(&version);
    assert!(
        version.status.success(),
        "--version blocked while the lock was held: {version_text}"
    );
    assert!(version_text.contains("albumen"), "{version_text}");

    drop(lock);

    let ran = archive_run(&source, &dest, &data);
    let ran_text = text(&ran);
    assert!(
        ran.status.success(),
        "archive failed after unlock: {ran_text}"
    );
    assert!(dest.join("2016/2016-06-22/20160622_pic.jpg").is_file());
}

#[test]
fn archive_configure_fails_while_the_library_lock_is_held() {
    let tmp = TmpDir::new("configure");
    let dest = tmp.path().join("nas");
    let data = tmp.path().join("data");
    fs::create_dir_all(&dest).unwrap();

    let lock = LibraryLock::acquire(&data).unwrap();
    let blocked = albumen()
        .args([
            "archive",
            "configure",
            "--name",
            "home-nas",
            "--dest",
            dest.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let blocked_text = text(&blocked);
    assert!(!blocked.status.success(), "{blocked_text}");
    assert!(
        blocked_text.contains("another Albumen instance"),
        "{blocked_text}"
    );
    assert!(
        !data.join("archives/home-nas.json").exists(),
        "configure wrote while the lock was held"
    );

    drop(lock);

    let configured = albumen()
        .args([
            "archive",
            "configure",
            "--name",
            "home-nas",
            "--dest",
            dest.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let configured_text = text(&configured);
    assert!(configured.status.success(), "{configured_text}");
    assert!(data.join("archives/home-nas.json").is_file());
}
