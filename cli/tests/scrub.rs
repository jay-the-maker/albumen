// SPDX-License-Identifier: Apache-2.0

//! `albumen scrub` is quiet by default, prints its report with --verbose,
//! and exits 2 when an archive copy no longer matches its recorded fingerprint.
//! Fixtures are synthetic and live in a tempdir.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use albumen_mcp::fingerprint::{self, Index, Progress};
use albumen_mcp::library_scan::library_key;

fn scrub(home: &Path, library: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_albumen"))
        .arg("scrub")
        .arg("--library")
        .arg(library)
        .arg("--data")
        .arg(home)
        .args(extra)
        .env("ALBUMEN_HOME", home)
        .output()
        .unwrap()
}

#[test]
fn scrub_is_quiet_by_default_and_reports_damage_with_exit_2() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("library");
    let home = root.path().join("home");
    fs::create_dir_all(&library).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(library.join("a.jpg"), b"synthetic bytes for a").unwrap();
    fs::write(library.join("b.jpg"), b"synthetic bytes for b").unwrap();

    let catalog_dir = home.join("catalog").join(library_key(&library));
    fs::create_dir_all(&catalog_dir).unwrap();
    let catalog = catalog_dir.join("photos.jsonl");
    fs::write(
        &catalog,
        "{\"complete\":true,\"count\":2,\"v\":1}\n{\"path\":\"a.jpg\",\"mtime\":1}\n{\"path\":\"b.jpg\",\"mtime\":1}\n",
    )
    .unwrap();
    let db = fingerprint::db_path(&home, &library);
    let mut index = Index::open(&db, &library).unwrap();
    let progress = Progress::from_index(&db);
    fingerprint::run_pass(
        &mut index,
        &library,
        &catalog,
        &progress,
        &AtomicBool::new(false),
        None,
    )
    .unwrap();
    index.commit().unwrap();
    drop(index);

    let quiet = scrub(&home, &library, &[]);
    assert!(quiet.status.success(), "{quiet:?}");
    assert!(
        quiet.stdout.is_empty(),
        "{:?}",
        String::from_utf8_lossy(&quiet.stdout)
    );
    assert!(
        quiet.stderr.is_empty(),
        "{:?}",
        String::from_utf8_lossy(&quiet.stderr)
    );
    let report = fs::read_to_string(home.join("scrub/report.txt")).unwrap();
    assert!(
        report.contains("Archive copies checked: 2, matching: 2, damaged or missing: 0"),
        "{report}"
    );

    let verbose = scrub(&home, &library, &["--verbose"]);
    assert!(verbose.status.success(), "{verbose:?}");
    let text = String::from_utf8_lossy(&verbose.stdout);
    assert!(text.contains("Albumen scrub"), "{text}");

    fs::write(library.join("b.jpg"), b"synthetic bytes for B").unwrap();
    let before = fs::read(library.join("b.jpg")).unwrap();
    let damaged = scrub(&home, &library, &[]);
    assert_eq!(damaged.status.code(), Some(2), "{damaged:?}");
    assert!(damaged.stdout.is_empty());
    let err = String::from_utf8_lossy(&damaged.stderr);
    assert!(
        err.contains("library copy b.jpg: bytes no longer match"),
        "{err}"
    );
    assert_eq!(fs::read(library.join("b.jpg")).unwrap(), before);
}

#[test]
fn scrub_help_names_the_command() {
    let output = Command::new(env!("CARGO_BIN_EXE_albumen"))
        .args(["scrub", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("--limit"), "{text}");
    assert!(text.contains("--verbose"), "{text}");
}
