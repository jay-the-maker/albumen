// SPDX-License-Identifier: Apache-2.0

//! Snapshot invariance: receive, scan, manifest, scrub, and user metadata
//! leave every previously stored original on the same inode, with the same
//! bytes, mtime, and SHA-256. Newly received files land in YYYY/YYYY-MM-DD/.
//!
//! Unix only: the inventory records inode identity.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::SystemTime;

use albumen_ingest::{sha256_hex, PhotoOverrideRecord, UserMetaStore};
use albumen_receive::{Arrival, Commit, Library, MtimeProtocol, Spool};

static HOME_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Eq)]
struct Original {
    rel: String,
    ino: u64,
    len: u64,
    mtime: SystemTime,
    sha256: String,
}

struct HomeGuard {
    previous: Option<String>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl HomeGuard {
    fn set(home: &Path) -> Self {
        let lock = HOME_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let previous = std::env::var("ALBUMEN_HOME").ok();
        std::env::set_var("ALBUMEN_HOME", home);
        Self {
            previous,
            _lock: lock,
        }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var("ALBUMEN_HOME", value),
            None => std::env::remove_var("ALBUMEN_HOME"),
        }
    }
}

fn inventory(root: &Path) -> BTreeMap<String, Original> {
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Original>) {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    for path in paths {
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            walk(root, &path, out);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        out.insert(
            rel.clone(),
            Original {
                rel,
                ino: meta.ino(),
                len: meta.len(),
                mtime: meta.modified().unwrap(),
                sha256: sha256_hex(&path).unwrap(),
            },
        );
    }
}

fn albumen(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.env("ALBUMEN_HOME", home);
    cmd
}

fn run(home: &Path, args: &[&str]) -> (bool, String) {
    let output = albumen(home).args(args).output().expect("run albumen");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.success(), text)
}

fn stamp_capture_day(path: &Path, when: &str) {
    let status = Command::new("exiftool")
        .args([
            "-overwrite_original",
            &format!("-DateTimeOriginal={when}"),
            &format!("-CreateDate={when}"),
        ])
        .arg(path)
        .status()
        .expect("exiftool");
    assert!(status.success(), "exiftool failed for {}", path.display());
}

fn receive_file(library: &Library, name: &str, bytes: &[u8]) -> PathBuf {
    let mut spool = Spool::create(name).expect("spool");
    spool.write_at(0, bytes).expect("spool write");
    spool.finish().expect("spool finish");
    let arrival = Arrival::parse(name).expect("arrival");
    match library
        .commit(&mut spool, &arrival, MtimeProtocol::WebDav)
        .expect("commit")
    {
        Commit::Stored { stored_name, .. } => library
            .stored_file(&stored_name)
            .unwrap_or_else(|| panic!("stored file missing for {stored_name}")),
        Commit::Deduped { stored_name, .. } => {
            panic!("unexpected dedup of {name} as {stored_name}")
        }
    }
}

fn plant_original(library: &Path, rel: &str, bytes: &[u8]) {
    let path = library.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, bytes).unwrap();
}

#[test]
fn snapshot_originals_stay_bit_exact_when_albumen_adds_files() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let library_root = tmp.path().join("library");
    let source = tmp.path().join("incoming");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&library_root).unwrap();
    fs::create_dir_all(&source).unwrap();

    plant_original(
        &library_root,
        "2024/2024-06-01/IMG_KEEP.jpg",
        b"synthetic-original-keep",
    );
    plant_original(
        &library_root,
        "2024/2024-06-01/NOTE.txt",
        b"synthetic-sidecar-note",
    );

    let before = inventory(&library_root);
    assert_eq!(before.len(), 2);

    let _home = HomeGuard::set(&home);
    let library = Library::open(&library_root).expect("open library");

    let incoming = source.join("IMG_NEW.jpg");
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/jpeg-gps/IMG_0001.jpg"),
        &incoming,
    )
    .unwrap();
    stamp_capture_day(&incoming, "2021:06:15 08:09:10");
    let jpeg = fs::read(&incoming).unwrap();
    let stored = receive_file(&library, "IMG_NEW.jpg", &jpeg);
    assert_eq!(
        stored,
        library_root.join("2021/2021-06-15/IMG_NEW.jpg"),
        "received original lands in YYYY/YYYY-MM-DD/"
    );
    assert_eq!(fs::read(&stored).unwrap(), jpeg);

    let scan_manifest = tmp.path().join("scan.jsonl");
    let (ok, text) = run(
        &home,
        &[
            "scan",
            library_root.to_str().unwrap(),
            "--manifest",
            scan_manifest.to_str().unwrap(),
        ],
    );
    assert!(ok, "{text}");

    let sums = home.join("SHA256SUMS");
    let (ok, text) = run(
        &home,
        &[
            "manifest",
            library_root.to_str().unwrap(),
            "--out",
            sums.to_str().unwrap(),
        ],
    );
    assert!(ok, "{text}");
    assert!(sums.is_file(), "{text}");

    let report_dir = home.join("scrub");
    let output = albumen(&home)
        .args([
            "scrub",
            library_root.to_str().unwrap(),
            "--manifest",
            sums.to_str().unwrap(),
            "--report-dir",
            report_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let scrub_text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(0), "{scrub_text}");

    let keep = library_root.join("2024/2024-06-01/IMG_KEEP.jpg");
    let keep_hash = sha256_hex(&keep).unwrap();
    let store = UserMetaStore::for_data_dir(&home, "dev-snap", Some(&library_root)).unwrap();
    let mut record = PhotoOverrideRecord::new(&keep_hash, "2026-12-21T00:00:00Z", "dev-snap");
    record.rating = Some(4);
    record.note = Some("synthetic rating".into());
    let shard = store
        .append_photo(record, Some((2024, 6, 1)))
        .expect("user_meta");
    assert!(shard.starts_with(home.join("meta")), "{}", shard.display());
    assert!(!shard.starts_with(&library_root), "{}", shard.display());

    let after = inventory(&library_root);
    for (rel, original) in &before {
        let now = after
            .get(rel)
            .unwrap_or_else(|| panic!("original {rel} disappeared"));
        assert_eq!(now.ino, original.ino, "{rel} inode changed");
        assert_eq!(now.len, original.len, "{rel} length changed");
        assert_eq!(now.mtime, original.mtime, "{rel} mtime changed");
        assert_eq!(now.sha256, original.sha256, "{rel} SHA-256 changed");
        assert_eq!(now.rel, original.rel);
    }

    let added = after
        .get("2021/2021-06-15/IMG_NEW.jpg")
        .expect("newly received file");
    assert_eq!(added.sha256, sha256_hex(&stored).unwrap());
    assert!(
        after.len() > before.len(),
        "receive adds files and leaves stored originals in place"
    );
    assert!(
        !library_root.join("SHA256SUMS").exists(),
        "manifest stays in ALBUMEN_HOME"
    );
    assert!(home.join("meta").is_dir());
}
