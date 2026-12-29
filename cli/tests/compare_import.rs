// SPDX-License-Identifier: Apache-2.0

//! `albumen compare-import` reads both trees and writes neither.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[test]
fn compare_import_reports_json_without_writing_either_tree() {
    if let Some(dir) = installed_exiftool_dir() {
        prepend_path(&dir);
    }
    assert!(
        exiftool_runs(),
        "compare-import reads capture days with ExifTool, and exiftool is not on PATH. Run: export PATH=\"$(bash scripts/install-exiftool.sh):$PATH\""
    );
    let tmp = tempfile::tempdir().unwrap();
    let reference = tmp.path().join("reference");
    let destination = tmp.path().join("destination");
    fs::create_dir_all(&reference).unwrap();
    fs::create_dir_all(destination.join("2020/2020-05-20")).unwrap();
    fs::write(reference.join("IMG_0001.JPG"), b"still-bytes").unwrap();
    fs::write(reference.join("IMG_0001.AAE"), b"sidecar").unwrap();
    fs::write(
        destination.join("2020/2020-05-20/IMG_0001.JPG"),
        b"still-bytes",
    )
    .unwrap();
    fs::write(destination.join("extra.bin"), b"extra").unwrap();
    let before_reference = snapshot(&reference);
    let before_destination = snapshot(&destination);

    let output = Command::new(env!("CARGO_BIN_EXE_albumen"))
        .args([
            "compare-import",
            "--reference",
            reference.to_str().unwrap(),
            "--destination",
            destination.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("identical: false"), "{text}");
    let json = text
        .find('{')
        .map(|index| &text[index..])
        .expect("json report");
    let report: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(report["identical"], false);
    assert_eq!(report["in_reference_only"][0]["name"], "IMG_0001.AAE");
    assert_eq!(report["in_reference_only"][0]["extension"], "AAE");
    assert_eq!(report["in_albumen_only"][0]["name"], "extra.bin");
    assert_eq!(snapshot(&reference), before_reference);
    assert_eq!(snapshot(&destination), before_destination);
}

/// The directory `scripts/install-exiftool.sh` extracts Image-ExifTool 13.59 into:
/// `$XDG_CACHE_HOME/albumen`, or `$HOME/.cache/albumen` when `XDG_CACHE_HOME` is unset.
fn installed_exiftool_dir() -> Option<PathBuf> {
    let cache = match std::env::var_os("XDG_CACHE_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".cache"),
    };
    let dir = cache.join("albumen/Image-ExifTool-13.59");
    dir.join("exiftool").is_file().then_some(dir)
}

fn prepend_path(dir: &Path) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if std::env::split_paths(&path).any(|entry| entry == dir) {
        return;
    }
    let mut entries = vec![dir.to_path_buf()];
    entries.extend(std::env::split_paths(&path));
    if let Ok(joined) = std::env::join_paths(entries) {
        std::env::set_var("PATH", joined);
    }
}

/// The lookup `albumen compare-import` uses: `exiftool` on `PATH`, or
/// `exiftool.cmd` on Windows.
fn exiftool_runs() -> bool {
    let program = if cfg!(windows) {
        "exiftool.cmd"
    } else {
        "exiftool"
    };
    Command::new(program)
        .arg("-ver")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut rows = Vec::new();
    walk(root, root, &mut rows);
    rows.sort();
    rows
}

fn walk(root: &Path, dir: &Path, rows: &mut Vec<(String, Vec<u8>)>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(root, &path, rows);
        } else {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            rows.push((relative, fs::read(&path).unwrap()));
        }
    }
}
