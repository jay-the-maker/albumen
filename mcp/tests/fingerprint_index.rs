// SPDX-License-Identifier: Apache-2.0

//! The fingerprint index reads the library and writes only the data folder.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use albumen_mcp::fingerprint::{self, Index, Progress};
use sha2::{Digest, Sha256};

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn write_library(root: &Path, files: &[(&str, &[u8])]) {
    for (relative, bytes) in files {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

fn write_catalog(path: &Path, paths: &[&str], complete: bool) {
    let mut text = format!(
        "{{\"complete\":{complete},\"count\":{},\"v\":1}}\n",
        paths.len()
    );
    for relative in paths {
        text.push_str(&format!(
            "{{\"day\":\"\",\"kind\":\"photo\",\"mtime\":1,\"name\":\"x\",\"path\":\"{relative}\"}}\n"
        ));
    }
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    len: u64,
    mtime: Option<SystemTime>,
    sha: String,
}

fn snapshot(root: &Path) -> BTreeMap<String, Seen> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().display().to_string();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                out.insert(
                    relative,
                    Seen {
                        len: 0,
                        mtime: meta.modified().ok(),
                        sha: "dir".to_string(),
                    },
                );
                stack.push(path);
            } else if meta.is_file() {
                let mut bytes = Vec::new();
                File::open(&path).unwrap().read_to_end(&mut bytes).unwrap();
                out.insert(
                    relative,
                    Seen {
                        len: meta.len(),
                        mtime: meta.modified().ok(),
                        sha: sha_hex(&bytes),
                    },
                );
            } else {
                out.insert(
                    relative,
                    Seen {
                        len: 0,
                        mtime: None,
                        sha: "link".to_string(),
                    },
                );
            }
        }
    }
    out
}

struct Rig {
    library: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        Self {
            library: tempfile::tempdir().unwrap(),
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn catalog(&self) -> std::path::PathBuf {
        self.home.path().join("catalog.jsonl")
    }

    fn db(&self) -> std::path::PathBuf {
        fingerprint::db_path(self.home.path(), self.library.path())
    }

    fn pass(&self, limit: Option<u64>) -> fingerprint::PassSummary {
        let mut index = Index::open(&self.db(), self.library.path()).unwrap();
        let progress = Progress::from_index(&self.db());
        let stop = AtomicBool::new(false);
        fingerprint::run_pass(
            &mut index,
            self.library.path(),
            &self.catalog(),
            &progress,
            &stop,
            limit,
        )
        .unwrap()
    }
}

const FILES: [(&str, &[u8]); 5] = [
    ("2020/a.jpg", b"first synthetic photo"),
    ("2020/b.jpg", b"second synthetic photo"),
    ("2021/c.mov", b"third synthetic video"),
    ("2021/d.jpg", b"fourth synthetic photo"),
    ("e.jpg", b"fifth synthetic photo"),
];

fn paths() -> Vec<&'static str> {
    FILES.iter().map(|(path, _)| *path).collect()
}

#[test]
fn an_interrupted_pass_resumes_without_reading_finished_files_again() {
    let rig = Rig::new();
    write_library(rig.library.path(), &FILES);
    write_catalog(&rig.catalog(), &paths(), true);

    let first = rig.pass(Some(2));
    assert!(first.stopped && !first.complete);
    assert_eq!(first.hashed, 2);

    let second = rig.pass(None);
    assert_eq!(second.hashed, 3, "{second:?}");
    assert_eq!(second.unchanged, 2, "{second:?}");
    assert!(second.complete);

    let third = rig.pass(None);
    assert_eq!((third.hashed, third.unchanged), (0, 5), "{third:?}");

    let wanted: Vec<String> = FILES.iter().map(|(_, bytes)| sha_hex(bytes)).collect();
    let found = fingerprint::lookup(&rig.db(), &wanted);
    assert_eq!(found.len(), 5);
    assert!(fingerprint::lookup(&rig.db(), &[sha_hex(b"not in the library")]).is_empty());
    assert_eq!(fingerprint::row_count(&rig.db()), Some(5));
}

#[test]
fn the_smallest_files_are_read_first_so_the_share_climbs_fast() {
    let rig = Rig::new();
    let big = vec![7u8; 300_000];
    let small = b"tiny".to_vec();
    let middle = vec![9u8; 5_000];
    write_library(
        rig.library.path(),
        &[
            ("2020/big.mov", &big),
            ("2020/small.jpg", &small),
            ("2020/middle.jpg", &middle),
        ],
    );
    write_catalog(
        &rig.catalog(),
        &["2020/big.mov", "2020/small.jpg", "2020/middle.jpg"],
        true,
    );
    let first = rig.pass(Some(2));
    assert_eq!(first.hashed, 2, "{first:?}");
    let found = fingerprint::lookup(
        &rig.db(),
        &[sha_hex(&small), sha_hex(&middle), sha_hex(&big)],
    );
    assert!(found.contains(&sha_hex(&small)) && found.contains(&sha_hex(&middle)));
    assert!(!found.contains(&sha_hex(&big)), "the largest file waits");
}

#[test]
fn a_changed_file_is_read_again_and_the_old_fingerprint_goes() {
    let rig = Rig::new();
    write_library(rig.library.path(), &FILES);
    write_catalog(&rig.catalog(), &paths(), true);
    rig.pass(None);

    let changed = rig.library.path().join("2020/a.jpg");
    fs::write(&changed, b"first synthetic photo, edited later").unwrap();
    let file = fs::OpenOptions::new().write(true).open(&changed).unwrap();
    file.set_modified(SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    drop(file);

    let again = rig.pass(None);
    assert_eq!(again.hashed, 1, "{again:?}");
    assert_eq!(again.unchanged, 4, "{again:?}");
    let present = fingerprint::lookup(
        &rig.db(),
        &[
            sha_hex(b"first synthetic photo, edited later"),
            sha_hex(b"first synthetic photo"),
        ],
    );
    assert!(present.contains(&sha_hex(b"first synthetic photo, edited later")));
    assert!(!present.contains(&sha_hex(b"first synthetic photo")));
}

#[test]
fn rows_leave_only_after_a_finished_pass_over_a_finished_catalog() {
    let rig = Rig::new();
    write_library(rig.library.path(), &FILES);
    write_catalog(&rig.catalog(), &paths(), true);
    rig.pass(None);

    let fewer = &paths()[..3];
    write_catalog(&rig.catalog(), fewer, false);
    let partial = rig.pass(None);
    assert_eq!(
        partial.pruned, 0,
        "a catalog still being walked removes nothing"
    );
    assert_eq!(fingerprint::row_count(&rig.db()), Some(5));

    write_catalog(&rig.catalog(), fewer, true);
    let done = rig.pass(None);
    assert_eq!(done.pruned, 2, "{done:?}");
    assert_eq!(fingerprint::row_count(&rig.db()), Some(3));
}

#[test]
fn an_unreadable_file_keeps_its_row_and_a_symlink_is_never_followed() {
    let rig = Rig::new();
    write_library(rig.library.path(), &FILES);
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), b"outside the library").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        rig.library.path().join("link.jpg"),
    )
    .unwrap();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut listed = paths();
    #[cfg(unix)]
    listed.push("link.jpg");
    write_catalog(&rig.catalog(), &listed, true);
    #[cfg(unix)]
    {
        let first = rig.pass(None);
        assert_eq!(first.skipped, 1, "{first:?}");
    }
    #[cfg(not(unix))]
    rig.pass(None);
    assert!(fingerprint::lookup(&rig.db(), &[sha_hex(b"outside the library")]).is_empty());

    fs::remove_file(rig.library.path().join("e.jpg")).unwrap();
    let after = rig.pass(None);
    assert_eq!(after.errors, 1, "{after:?}");
    assert_eq!(
        fingerprint::lookup(&rig.db(), &[sha_hex(b"fifth synthetic photo")]).len(),
        1,
        "a file that cannot be read this time keeps its row"
    );
}

#[test]
fn indexing_writes_nothing_into_the_library() {
    let rig = Rig::new();
    write_library(rig.library.path(), &FILES);
    write_catalog(&rig.catalog(), &paths(), true);
    let before = snapshot(rig.library.path());
    rig.pass(None);
    rig.pass(None);
    assert_eq!(
        snapshot(rig.library.path()),
        before,
        "bytes, sizes and times are unchanged"
    );
    assert!(rig.db().starts_with(rig.home.path()));
    assert!(rig.db().is_file());
    assert!(
        fs::read_dir(rig.library.path()).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("sqlite")),
        "no index file in the library"
    );
}

#[test]
fn the_index_refuses_to_live_inside_the_library() {
    let rig = Rig::new();
    let inside = rig.library.path().join("fingerprints").join("x.sqlite3");
    let err = match Index::open(&inside, rig.library.path()) {
        Ok(_) => panic!("must refuse"),
        Err(err) => err,
    };
    assert!(err.contains("outside the photo folder"), "{err}");
    assert!(!rig.library.path().join("fingerprints").exists());
}

#[test]
fn the_index_stays_small_per_file() {
    let rig = Rig::new();
    let many: Vec<(String, Vec<u8>)> = (0..2000)
        .map(|n| {
            (
                format!("2026/2026-03-{:02}/Photo/IMG_{n:05}.HEIC", n % 28 + 1),
                format!("synthetic {n}").into_bytes(),
            )
        })
        .collect();
    for (relative, bytes) in &many {
        write_library(rig.library.path(), &[(relative.as_str(), bytes.as_slice())]);
    }
    let listed: Vec<&str> = many.iter().map(|(path, _)| path.as_str()).collect();
    write_catalog(&rig.catalog(), &listed, true);
    let summary = rig.pass(None);
    assert_eq!(summary.hashed, 2000);
    let size = fingerprint::index_bytes(&rig.db());
    assert!(size < 2000 * 150, "{size} bytes for 2000 files");
}
