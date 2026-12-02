// SPDX-License-Identifier: Apache-2.0

//! A stopped scan keeps the library path and does not read finished directories.

use std::fs;
use std::sync::Mutex;

use albumen_ingest::sha256_hex;
use albumen_mcp::library_scan::{self, ScanPhoto};

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn a_relaunch_keeps_the_library_and_skips_finished_directories() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("a/nested")).unwrap();
    fs::create_dir(library.join("b")).unwrap();
    fs::write(library.join("a/nested/one.jpg"), b"one").unwrap();
    fs::write(library.join("a/two.jpg"), b"two").unwrap();
    fs::write(library.join("b/three.jpg"), b"three").unwrap();
    let before = fingerprint(&library);
    std::env::set_var("ALBUMEN_HOME", &home);

    library_scan::remember_library(&library).unwrap();
    let saved = library_scan::remembered_library(&library).unwrap().unwrap();
    assert_eq!(saved, library.display().to_string());

    let partial = library_scan::scan(&library, Some(1)).unwrap();
    assert!(!partial.finished);
    assert_eq!(
        partial.completed_dirs.len(),
        1,
        "{:?}",
        partial.completed_dirs
    );
    let done = partial.completed_dirs.clone();
    assert!(!partial.opened_files.is_empty());

    let resumed = library_scan::scan(&library, None).unwrap();
    assert!(resumed.finished);
    assert!(
        resumed.listed_dirs.iter().all(|dir| !done.contains(dir)),
        "listed again {:?}, finished {:?}",
        resumed.listed_dirs,
        done
    );
    for opened in &partial.opened_files {
        assert!(
            !resumed.opened_files.iter().any(|path| path == opened),
            "re-read {opened}"
        );
    }
    assert_eq!(
        saved,
        library_scan::remembered_library(&library).unwrap().unwrap()
    );

    std::env::set_var("ALBUMEN_HOME", dir.path().join("other-home"));
    fs::create_dir(dir.path().join("other-home")).unwrap();
    let full = library_scan::scan(&library, None).unwrap();
    assert!(full.finished);
    assert_eq!(names(&resumed.photos), names(&full.photos));
    assert_eq!(fingerprint(&library), before);
    assert!(!library.join("scan").exists());
    std::env::remove_var("ALBUMEN_HOME");
}

fn names(photos: &[ScanPhoto]) -> Vec<String> {
    let mut names: Vec<_> = photos.iter().map(|photo| photo.relative.clone()).collect();
    names.sort();
    names
}

fn fingerprint(root: &std::path::Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((
                    path.strip_prefix(root).unwrap().display().to_string(),
                    sha256_hex(&path).unwrap(),
                ));
            }
        }
    }
    out.sort();
    out
}
