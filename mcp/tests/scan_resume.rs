// SPDX-License-Identifier: Apache-2.0

//! A stopped scan keeps the library path and does not read finished directories.

use std::fs;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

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

#[test]
fn a_large_checkpoint_is_not_listed_again() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    for index in 0..3000 {
        let sub = library.join(format!("d{index:04}"));
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("a.jpg"), b"x").unwrap();
    }
    std::env::set_var("ALBUMEN_HOME", &home);
    let first = library_scan::scan(&library, None).unwrap();
    assert!(first.finished);
    assert!(first.read_dirs > 3000, "{}", first.read_dirs);

    let started = Instant::now();
    let second = library_scan::scan(&library, None).unwrap();
    let elapsed = started.elapsed();
    assert!(second.finished);
    assert_eq!(second.read_dirs, 0, "listed again {:?}", second.listed_dirs);
    assert!(
        second.listed_dirs.is_empty(),
        "finished directories were read again: {:?}",
        second.listed_dirs
    );
    assert!(elapsed < Duration::from_secs(15), "resume took {elapsed:?}");
    let log = fs::read_to_string(home.join("diagnostics/activity.jsonl")).unwrap();
    assert!(log.contains("resumed 3001 finished directories"), "{log}");
    assert_eq!(names(&second.photos), names(&first.photos));
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn a_relaunch_appends_directories_after_the_checkpoint() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    for name in ["a", "b", "c"] {
        let sub = library.join(name);
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("one.jpg"), b"x").unwrap();
    }
    std::env::set_var("ALBUMEN_HOME", &home);
    let first = library_scan::scan(&library, None).unwrap();
    assert!(first.finished);
    let checkpoint = home.join("scan/dirs.jsonl");
    let before = fs::metadata(&checkpoint).unwrap().len();
    let finished: Vec<_> = first.completed_dirs.clone();

    let added = library.join("added");
    fs::create_dir(&added).unwrap();
    fs::write(added.join("two.jpg"), b"y").unwrap();
    // Directory mtime is whole seconds. Move the root forward so the
    // checkpoint cannot match it in the same second as the first scan.
    let root = fs::File::open(&library).unwrap();
    root.set_modified(SystemTime::now() + Duration::from_secs(30))
        .unwrap();
    let second = library_scan::scan(&library, None).unwrap();
    assert!(second.finished);
    assert!(
        second.listed_dirs.iter().any(|dir| dir == "added"),
        "{:?}",
        second.listed_dirs
    );
    for dir in &finished {
        if dir.is_empty() {
            continue;
        }
        assert!(
            !second.listed_dirs.iter().any(|listed| listed == dir),
            "read finished {dir} again: {:?}",
            second.listed_dirs
        );
    }
    let text = fs::read_to_string(&checkpoint).unwrap();
    assert!(text.contains("\"dir\":\"added\""), "{text}");
    assert!(fs::metadata(&checkpoint).unwrap().len() >= before);
    let log = fs::read_to_string(home.join("diagnostics/activity.jsonl")).unwrap();
    assert!(log.contains("resumed "), "{log}");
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
