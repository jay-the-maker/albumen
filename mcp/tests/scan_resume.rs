// SPDX-License-Identifier: Apache-2.0

//! A stopped scan keeps the library path and does not read finished directories.

use std::fs;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use albumen_ingest::sha256_hex;
use albumen_mcp::library_scan::{self, ScanPhoto};
use serde_json::Value;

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
    let checkpoint = home
        .join("scan")
        .join(library_scan::library_key(&library))
        .join("dirs.jsonl");
    let before = fs::metadata(&checkpoint).unwrap().len();
    let finished: Vec<_> = first.completed_dirs.clone();

    let added = library.join("added");
    fs::create_dir(&added).unwrap();
    fs::write(added.join("two.jpg"), b"y").unwrap();
    // Directory mtime is whole seconds. Move the root forward so the
    // checkpoint cannot match it in the same second as the first scan.
    // A read-only open cannot set that time on Windows.
    bump_dir_mtime(&library);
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

#[test]
fn scan_stream_writes_the_resumed_line_to_the_activity_log() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::write(library.join("one.jpg"), b"x").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    run_scan_stream(&home, &library);
    run_scan_stream(&home, &library);
    let log = fs::read_to_string(home.join("diagnostics/activity.jsonl")).unwrap();
    assert!(
        activity_resumed_count(&log) > 0,
        "no resumed line in the scan activity log: {log}"
    );
    std::env::remove_var("ALBUMEN_HOME");
}

fn run_scan_stream(home: &std::path::Path, library: &std::path::Path) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(library)
        .arg("--scan-stream")
        .env("ALBUMEN_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    let status = child.wait().unwrap();
    drop(stdin);
    assert!(status.success(), "{err}");
}

fn bump_dir_mtime(dir: &std::path::Path) {
    let when = SystemTime::now() + Duration::from_secs(30);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let handle = fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)
            .unwrap();
        handle
            .set_times(fs::FileTimes::new().set_modified(when))
            .unwrap();
    }
    #[cfg(not(windows))]
    {
        let handle = fs::File::open(dir).unwrap();
        handle.set_modified(when).unwrap();
    }
}

#[test]
fn a_finished_catalog_loads_without_opening_the_library() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("roll")).unwrap();
    fs::write(library.join("roll/one.jpg"), b"one").unwrap();
    fs::write(library.join("two.jpg"), b"two").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);

    let scanned = library_scan::scan(&library, None).unwrap();
    assert!(scanned.finished);
    let expected = names(&scanned.photos);
    assert_eq!(expected.len(), 2);
    let catalog = library_scan::catalog_file(&library);
    assert!(
        catalog.starts_with(&home),
        "catalog {} is outside the data folder",
        catalog.display()
    );
    assert!(
        !catalog.starts_with(&library),
        "catalog {} is inside the library",
        catalog.display()
    );

    fs::remove_dir_all(&library).unwrap();
    let loaded = library_scan::load_catalog(&library)
        .unwrap()
        .expect("catalog");
    assert_eq!(names(&loaded), expected);
    let log_before =
        fs::read_to_string(home.join("diagnostics/activity.jsonl")).unwrap_or_default();
    let again = library_scan::load_catalog(&library).unwrap().unwrap();
    assert_eq!(names(&again), expected);
    let log_after = fs::read_to_string(home.join("diagnostics/activity.jsonl")).unwrap_or_default();
    assert_eq!(
        log_before, log_after,
        "loading the catalog wrote a scan log"
    );

    let output = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(&library)
        .arg("--catalog")
        .env("ALBUMEN_HOME", &home)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{err}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("\"event\":\"photo\""), "{stdout}");
    assert!(stdout.contains("roll/one.jpg"), "{stdout}");
    assert!(stdout.contains("\"cached\":true"), "{stdout}");
    assert!(!stdout.contains("\"event\":\"absent\""), "{stdout}");
    assert!(!library.exists());
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn a_missing_catalog_reports_absent_without_creating_the_library() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    assert!(library_scan::load_catalog(&library).unwrap().is_none());
    let output = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(&library)
        .arg("--catalog")
        .env("ALBUMEN_HOME", &home)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{err}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("\"event\":\"absent\""), "{stdout}");
    assert!(!library.exists(), "catalog load created the library");
    assert!(!home.join("diagnostics").exists());
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn an_incomplete_catalog_stays_visible_without_skipping_the_next_scan() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("roll")).unwrap();
    fs::write(library.join("roll/one.jpg"), b"one").unwrap();
    fs::write(library.join("two.jpg"), b"two").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    std::env::set_var("ALBUMEN_CATALOG_FLUSH_PHOTOS", "1");

    let partial = library_scan::scan(&library, Some(1)).unwrap();
    assert!(!partial.finished);
    let text = fs::read_to_string(library_scan::catalog_file(&library)).unwrap();
    assert!(text.contains("\"complete\":false"), "{text}");
    assert!(text.contains("\"scanning\":true"), "{text}");
    assert!(
        text.contains("one.jpg") || text.contains("two.jpg"),
        "{text}"
    );
    assert!(library_scan::load_catalog(&library).unwrap().is_none());
    let (saved, complete) = library_scan::load_saved_catalog(&library).unwrap().unwrap();
    assert!(!complete);
    assert!(!saved.is_empty());

    std::env::remove_var("ALBUMEN_CATALOG_FLUSH_PHOTOS");
    let full = library_scan::scan(&library, None).unwrap();
    assert!(full.finished);
    let done = fs::read_to_string(library_scan::catalog_file(&library)).unwrap();
    assert!(done.contains("\"complete\":true"), "{done}");
    let loaded = library_scan::load_catalog(&library).unwrap().unwrap();
    assert_eq!(names(&loaded), names(&full.photos));

    let legacy = format!(
        "{}\n{}\n",
        serde_json::json!({
            "v": 1,
            "library": library_scan::library_identity(&library),
            "count": 1
        }),
        serde_json::json!({"path": "two.jpg", "name": "two.jpg", "day": "", "mtime": 1})
    );
    fs::write(library_scan::catalog_file(&library), legacy).unwrap();
    let legacy_loaded = library_scan::load_catalog(&library).unwrap().unwrap();
    assert_eq!(names(&legacy_loaded), vec!["two.jpg".to_string()]);
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn an_incomplete_catalog_loads_every_saved_photo() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let header = serde_json::json!({
        "v": 1,
        "library": library_scan::library_identity(&library),
        "count": 3,
        "complete": false,
        "scanning": true,
        "seen": 3,
    });
    let mut text = serde_json::to_string(&header).unwrap();
    text.push('\n');
    for name in ["one.jpg", "two.jpg", "three.jpg"] {
        text.push_str(
            &serde_json::to_string(&serde_json::json!({
                "path": format!("roll/{name}"),
                "name": name,
                "day": "2020-01-02",
                "mtime": 1,
            }))
            .unwrap(),
        );
        text.push('\n');
    }
    let file = library_scan::catalog_file(&library);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, &text).unwrap();

    assert!(library_scan::load_catalog(&library).unwrap().is_none());
    let (saved, complete) = library_scan::load_saved_catalog(&library).unwrap().unwrap();
    assert!(!complete);
    assert_eq!(
        names(&saved),
        vec![
            "roll/one.jpg".to_string(),
            "roll/three.jpg".to_string(),
            "roll/two.jpg".to_string(),
        ]
    );

    let output = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(&library)
        .arg("--catalog")
        .env("ALBUMEN_HOME", &home)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("roll/one.jpg"), "{stdout}");
    assert!(stdout.contains("roll/two.jpg"), "{stdout}");
    assert!(stdout.contains("roll/three.jpg"), "{stdout}");
    assert!(stdout.contains("\"complete\":false"), "{stdout}");
    assert!(!stdout.contains("\"event\":\"absent\""), "{stdout}");
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn an_unfinished_scan_does_not_publish_a_catalog() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(library.join("a")).unwrap();
    fs::create_dir_all(library.join("b")).unwrap();
    fs::write(library.join("a/one.jpg"), b"one").unwrap();
    fs::write(library.join("b/two.jpg"), b"two").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let partial = library_scan::scan(&library, Some(1)).unwrap();
    assert!(!partial.finished);
    assert!(library_scan::load_catalog(&library).unwrap().is_none());
    let full = library_scan::scan(&library, None).unwrap();
    assert!(full.finished);
    let loaded = library_scan::load_catalog(&library).unwrap().unwrap();
    assert_eq!(names(&loaded), names(&full.photos));
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn each_library_keeps_its_own_catalog() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    fs::write(first.join("a.jpg"), b"a").unwrap();
    fs::write(second.join("b.jpg"), b"b").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    library_scan::scan(&first, None).unwrap();
    library_scan::scan(&second, None).unwrap();
    let loaded_first = library_scan::load_catalog(&first).unwrap().unwrap();
    let loaded_second = library_scan::load_catalog(&second).unwrap().unwrap();
    assert_eq!(names(&loaded_first), vec!["a.jpg".to_string()]);
    assert_eq!(names(&loaded_second), vec!["b.jpg".to_string()]);
    assert_ne!(
        library_scan::catalog_file(&first),
        library_scan::catalog_file(&second)
    );
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn a_rescan_refreshes_one_library_catalog() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    let other = dir.path().join("other");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(library.join("one.jpg"), b"one").unwrap();
    fs::write(other.join("keep.jpg"), b"keep").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let first = library_scan::scan(&library, None).unwrap();
    assert!(first.finished);
    library_scan::scan(&other, None).unwrap();
    let other_before = names(&library_scan::load_catalog(&other).unwrap().unwrap());

    let added = library.join("added");
    fs::create_dir(&added).unwrap();
    fs::write(added.join("two.jpg"), b"two").unwrap();
    bump_dir_mtime(&library);
    let second = library_scan::scan(&library, None).unwrap();
    assert!(second.finished);
    assert!(
        second.listed_dirs.iter().any(|dir| dir == "added"),
        "{:?}",
        second.listed_dirs
    );
    assert!(
        second
            .listed_dirs
            .iter()
            .all(|dir| dir == "added" || dir.is_empty()),
        "rescan listed finished directories again: {:?}",
        second.listed_dirs
    );
    let loaded = library_scan::load_catalog(&library).unwrap().unwrap();
    assert_eq!(names(&loaded), names(&second.photos));
    assert!(names(&loaded).iter().any(|name| name == "added/two.jpg"));
    assert_eq!(
        names(&library_scan::load_catalog(&other).unwrap().unwrap()),
        other_before
    );
    std::env::remove_var("ALBUMEN_HOME");
}

fn activity_resumed_count(log: &str) -> u64 {
    let mut found = 0;
    for line in log.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value["job"] != "scan" || value["level"] != "info" {
            continue;
        }
        let Some(message) = value["message"].as_str() else {
            continue;
        };
        let Some(rest) = message.strip_prefix("resumed ") else {
            continue;
        };
        let Some(number) = rest.split_whitespace().next() else {
            continue;
        };
        found = found.max(number.parse::<u64>().unwrap_or(0));
    }
    found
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
