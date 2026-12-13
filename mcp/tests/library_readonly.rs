// SPDX-License-Identifier: Apache-2.0

//! Scanning, places, people indexing, and the media-type pass only read the
//! library folder. Their records stay in the data folder.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use albumen_mcp::{faces, geo, library_scan, media_kind};
use serde_json::json;
use sha2::{Digest, Sha256};

struct HomeGuard(Option<String>);

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => std::env::set_var("ALBUMEN_HOME", value),
            None => std::env::remove_var("ALBUMEN_HOME"),
        }
    }
}

fn snapshot(root: &Path) -> BTreeMap<String, (u64, Option<SystemTime>, String)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path).unwrap();
            let mtime = meta.modified().ok();
            if meta.is_dir() {
                out.insert(rel, (meta.len(), mtime, "directory".to_string()));
                stack.push(path);
            } else {
                out.insert(rel, (meta.len(), mtime, sha256_file(&path)));
            }
        }
    }
    out
}

fn sha256_file(path: &Path) -> String {
    let mut file = File::open(path).unwrap();
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn unchanged(
    before: &BTreeMap<String, (u64, Option<SystemTime>, String)>,
    library: &Path,
    pass: &str,
) {
    let after = snapshot(library);
    assert_eq!(after.len(), before.len(), "{pass} changed the library tree");
    for (path, prior) in before {
        let Some(now) = after.get(path) else {
            panic!("{pass} removed {path}");
        };
        assert_eq!(now.0, prior.0, "{pass} changed the size of {path}");
        assert_eq!(now.1, prior.1, "{pass} changed the mtime of {path}");
        assert_eq!(now.2, prior.2, "{pass} changed the SHA-256 of {path}");
    }
}

#[test]
fn scan_places_people_and_media_leave_the_library_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir_all(library.join("roll")).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(library.join("roll/one.jpg"), b"synthetic-jpeg-bytes").unwrap();
    fs::write(
        library.join("roll/one.jpg.albumen.json"),
        b"{\"caption\":\"synthetic sidecar\"}\n",
    )
    .unwrap();
    fs::write(library.join("clip.mov"), b"synthetic-video").unwrap();
    fs::write(library.join("note.txt"), b"synthetic note").unwrap();
    let before = snapshot(&library);

    let previous = std::env::var("ALBUMEN_HOME").ok();
    std::env::set_var("ALBUMEN_HOME", &home);
    let _guard = HomeGuard(previous);

    library_scan::scan(&library, None).expect("scan");
    unchanged(&before, &library, "scan");

    geo::backfill(&home, &library, 8).expect("places backfill");
    let _places = geo::places(&home, &library);
    unchanged(&before, &library, "places");

    faces::run(
        &library,
        &json!({"backend": "synthetic"}),
        true,
        "library-readonly",
    )
    .expect("people index");
    unchanged(&before, &library, "people indexing");

    let shutdown = AtomicBool::new(false);
    media_kind::enrich(&library, &library_scan::catalog_file(&library), &shutdown)
        .expect("media-type pass");
    let _counts = media_kind::counts(&library_scan::catalog_file(&library)).expect("counts");
    unchanged(&before, &library, "media-type pass");
}
