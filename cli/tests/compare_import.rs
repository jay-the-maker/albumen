// SPDX-License-Identifier: Apache-2.0

//! `albumen compare-import` reads both trees and writes neither.

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn compare_import_reports_json_without_writing_either_tree() {
    if let Some(dir) = exiftool_dir() {
        let path = std::env::var("PATH").unwrap_or_default();
        let dir = dir.display().to_string();
        if !path.split(':').any(|entry| entry == dir) {
            let mut next = dir;
            if !path.is_empty() {
                next.push(':');
                next.push_str(&path);
            }
            std::env::set_var("PATH", next);
        }
    }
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

fn exiftool_dir() -> Option<std::path::PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let dir = std::path::PathBuf::from(home).join(".cache/albumen/Image-ExifTool-13.59");
    dir.join("exiftool").is_file().then_some(dir)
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
