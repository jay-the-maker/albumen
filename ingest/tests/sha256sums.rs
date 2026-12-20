// SPDX-License-Identifier: Apache-2.0

//! GNU `SHA256SUMS` for a synthetic library, checked with `sha256sum -c`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use albumen_ingest::{write_library_sha256sums, SourceRoot};

fn plant(root: &Path) -> PathBuf {
    let library = root.join("library");
    let day = library.join("2024").join("2024-06-01");
    fs::create_dir_all(&day).unwrap();
    let mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    write_named(&day, "IMG 0001.jpg", b"jpeg-bytes", mtime);
    write_named(&library, "note with spaces.txt", b"note-bytes", mtime);
    library
}

fn write_named(dir: &Path, name: &str, bytes: &[u8], mtime: SystemTime) {
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    let file = fs::File::open(&path).unwrap();
    file.set_modified(mtime).unwrap();
}

#[test]
fn sha256sums_matches_gnu_sha256sum_check() {
    let tmp = tempfile::tempdir().unwrap();
    let library = plant(tmp.path());
    let out = tmp.path().join("library.sha256");
    let source = SourceRoot::open(&library).unwrap();
    let count = write_library_sha256sums(&source, &out).unwrap();
    assert_eq!(count, 2);

    let text = fs::read_to_string(&out).unwrap();
    assert!(text.contains("  2024/2024-06-01/IMG 0001.jpg\n"), "{text}");
    assert!(text.contains("  note with spaces.txt\n"), "{text}");
    for line in text.lines() {
        let (hash, rest) = line.split_once("  ").expect("two spaces");
        assert_eq!(hash.len(), 64, "{line}");
        assert!(hash
            .chars()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
        assert!(!rest.contains('\\'), "{line}");
    }

    #[cfg(target_os = "linux")]
    {
        let status = Command::new("sha256sum")
            .arg("-c")
            .arg(&out)
            .current_dir(&library)
            .status()
            .expect("run sha256sum -c");
        assert_eq!(status.code(), Some(0), "sha256sum -c exited {status}");
    }
}
