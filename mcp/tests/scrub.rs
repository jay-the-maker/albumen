// SPDX-License-Identifier: Apache-2.0

//! `albumen scrub` heals thumbnails and transcript sidecars in the data
//! folder, reports a damaged archive copy, resumes from its cursor, and
//! leaves the library folder unchanged. Every fixture is synthetic and lives
//! in a tempdir that is removed when the test ends.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use albumen_mcp::fingerprint::{self, Index, Progress};
use albumen_mcp::grid_previews::{self, PreviewHealth, Store};
use albumen_mcp::library_scan::library_key;
use albumen_mcp::scrub::{self, ScrubOptions};
use albumen_mcp::transcripts::{
    self, LibraryTranscriptEntry, LibraryTranscriptIndex, TranscriptRecord, TranscriptSegment,
};
use sha2::{Digest, Sha256};

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn jpeg(color: [u8; 3], width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(width, height, image::Rgb(color));
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
        .encode_image(&image)
        .unwrap();
    bytes
}

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    len: u64,
    mtime: Option<std::time::SystemTime>,
    sha: String,
}

fn snapshot(root: &Path) -> BTreeMap<String, Seen> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                stack.push(path);
                out.insert(
                    relative,
                    Seen {
                        len: 0,
                        mtime: meta.modified().ok(),
                        sha: "dir".to_string(),
                    },
                );
            } else {
                let bytes = fs::read(&path).unwrap();
                out.insert(
                    relative,
                    Seen {
                        len: meta.len(),
                        mtime: meta.modified().ok(),
                        sha: sha_hex(&bytes),
                    },
                );
            }
        }
    }
    out
}

const PHOTOS: [&str; 4] = [
    "2026/05/a.jpg",
    "2026/05/b.jpg",
    "2026/05/c.jpg",
    "2026/05/d.jpg",
];
const VIDEO: &str = "2026/05/clip.mp4";

struct Rig {
    _root: tempfile::TempDir,
    library: PathBuf,
    home: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("library");
        let home = root.path().join("home");
        fs::create_dir_all(library.join("2026/05")).unwrap();
        fs::create_dir_all(&home).unwrap();
        let colors = [[200, 30, 30], [30, 200, 30], [30, 30, 200], [200, 200, 30]];
        for (relative, color) in PHOTOS.iter().zip(colors) {
            fs::write(library.join(relative), jpeg(color, 800, 600)).unwrap();
        }
        let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/video/IMG_0006.mp4");
        fs::copy(&video, library.join(VIDEO)).unwrap();

        // Catalog, as the library scan saves it.
        let catalog_dir = home.join("catalog").join(library_key(&library));
        fs::create_dir_all(&catalog_dir).unwrap();
        let mut text = String::from("{\"complete\":true,\"count\":5,\"v\":1}\n");
        for relative in PHOTOS.iter().chain(std::iter::once(&VIDEO)) {
            let mtime = mtime_secs(&library.join(relative));
            text.push_str(&format!(
                "{{\"path\":\"{relative}\",\"name\":\"x\",\"mtime\":{mtime}}}\n"
            ));
        }
        fs::write(catalog_dir.join("photos.jsonl"), text).unwrap();

        // Fingerprints, as the library server records them.
        let db = fingerprint::db_path(&home, &library);
        let mut index = Index::open(&db, &library).unwrap();
        let progress = Progress::from_index(&db);
        let stop = AtomicBool::new(false);
        fingerprint::run_pass(
            &mut index,
            &library,
            &catalog_dir.join("photos.jsonl"),
            &progress,
            &stop,
            None,
        )
        .unwrap();
        index.commit().unwrap();
        drop(index);

        // Grid previews, built once.
        let stop = AtomicBool::new(false);
        grid_previews::run_pass(
            &library,
            &home,
            &catalog_dir.join("photos.jsonl"),
            1,
            &stop,
            &grid_previews::Progress::default(),
        )
        .unwrap();

        let rig = Self {
            _root: root,
            library,
            home,
        };
        rig.write_transcript();
        rig
    }

    fn video_fingerprint(&self) -> String {
        sha_hex(&fs::read(self.library.join(VIDEO)).unwrap())
    }

    fn sidecar(&self) -> PathBuf {
        transcripts::sidecar_path(&self.home, &self.library, &self.video_fingerprint()).unwrap()
    }

    fn write_transcript(&self) {
        let fp = self.video_fingerprint();
        let segments = vec![TranscriptSegment {
            start: 0.0,
            end: 1.5,
            text: "hello synthetic".to_string(),
        }];
        let record = TranscriptRecord {
            v: 1,
            fingerprint: fp.clone(),
            status: "ready".to_string(),
            text: "hello synthetic".to_string(),
            segments: segments.clone(),
            language: "en".to_string(),
            engine: "synthetic".to_string(),
            engine_version: "1".to_string(),
            updated_at_ms: 1,
            attempts: 1,
            next_retry_at_ms: 0,
            last_error: None,
            content_sha256: String::new(),
        };
        transcripts::save_sidecar(&self.home, &self.library, &record).unwrap();
        let mut index = LibraryTranscriptIndex {
            v: 1,
            items: BTreeMap::new(),
        };
        index.items.insert(
            VIDEO.to_string(),
            LibraryTranscriptEntry {
                fingerprint: fp,
                size: fs::metadata(self.library.join(VIDEO)).unwrap().len(),
                mtime_ms: 0,
                status: "ready".to_string(),
                text: "hello synthetic".to_string(),
                segments,
                language: "en".to_string(),
                updated_at_ms: 1,
            },
        );
        transcripts::save_library_index(&self.home, &self.library, &index).unwrap();
    }

    fn preview_blob(&self, relative: &str) -> PathBuf {
        let store = Store::open(&self.home).unwrap();
        let entry = store.entry_for(relative).expect("preview recorded");
        store.blob_path(&entry.hash)
    }

    fn health(&self, relative: &str) -> PreviewHealth {
        let store = Store::open(&self.home).unwrap();
        grid_previews::preview_health(&store, relative)
    }

    fn scrub(&self, limit: u64) -> scrub::ScrubOutcome {
        scrub::run(&ScrubOptions {
            home: self.home.clone(),
            library: Some(self.library.clone()),
            limit,
        })
        .unwrap()
    }
}

fn mtime_secs(path: &Path) -> i64 {
    fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[test]
fn scrub_heals_a_thumbnail_and_a_sidecar_and_reports_a_damaged_copy() {
    let rig = Rig::new();
    let healthy = rig.scrub(scrub::DEFAULT_LIMIT);
    assert_eq!(healthy.damaged, 0, "{}", healthy.report);
    assert!(healthy.cycle_complete);
    assert!(
        healthy
            .report
            .contains("Archive copies checked: 5, matching: 5"),
        "{}",
        healthy.report
    );
    assert!(
        healthy
            .report
            .contains("Transcript sidecars checked: 1, rebuilt: 0"),
        "{}",
        healthy.report
    );
    for photo in PHOTOS {
        assert_eq!(rig.health(photo), PreviewHealth::Healthy, "{photo}");
    }

    // Fault injection, all inside this test's tempdir.
    let blob = rig.preview_blob("2026/05/b.jpg");
    let good_blob = fs::read(&blob).unwrap();
    fs::write(&blob, b"not a preview").unwrap();
    assert_eq!(rig.health("2026/05/b.jpg"), PreviewHealth::Corrupt);
    let sidecar = rig.sidecar();
    fs::remove_file(&sidecar).unwrap();
    let damaged = rig.library.join("2026/05/c.jpg");
    let mut bytes = fs::read(&damaged).unwrap();
    bytes[4000] ^= 0xff;
    fs::write(&damaged, &bytes).unwrap();

    let before = snapshot(&rig.library);
    let outcome = rig.scrub(scrub::DEFAULT_LIMIT);
    let after = snapshot(&rig.library);
    assert_eq!(before, after, "scrub changed the library folder");

    assert_eq!(rig.health("2026/05/b.jpg"), PreviewHealth::Healthy);
    assert_eq!(
        fs::read(&blob).unwrap(),
        good_blob,
        "preview bytes restored"
    );
    assert!(sidecar.is_file(), "sidecar rebuilt");
    let restored = transcripts::load_sidecar(&rig.home, &rig.library, &rig.video_fingerprint())
        .unwrap()
        .expect("rebuilt sidecar passes its integrity check");
    assert_eq!(restored.text, "hello synthetic");

    assert_eq!(outcome.damaged, 1, "{}", outcome.report);
    assert!(
        outcome
            .report
            .contains("library copy 2026/05/c.jpg: bytes no longer match"),
        "{}",
        outcome.report
    );
    assert!(
        outcome.report.contains("Thumbnails checked: 5, rebuilt: 1"),
        "{}",
        outcome.report
    );
    assert!(
        outcome
            .report
            .contains("Transcript sidecars checked: 1, rebuilt: 1"),
        "{}",
        outcome.report
    );
    let report = fs::read_to_string(rig.home.join("scrub/report.txt")).unwrap();
    assert_eq!(report, outcome.report);

    // A second cycle still reports the damaged copy and finds nothing to heal.
    let again = rig.scrub(scrub::DEFAULT_LIMIT);
    assert_eq!(again.damaged, 1, "{}", again.report);
    assert!(again.report.contains("rebuilt: 0"), "{}", again.report);
    assert_eq!(snapshot(&rig.library), before);
}

#[test]
fn scrub_resumes_from_its_cursor_across_bounded_runs() {
    let rig = Rig::new();
    let blob = rig.preview_blob("2026/05/d.jpg");
    fs::write(&blob, b"broken").unwrap();
    fs::remove_file(rig.sidecar()).unwrap();

    let mut runs = 0;
    let last;
    loop {
        let outcome = rig.scrub(2);
        runs += 1;
        // The library server rewrites its catalog after every walk. Scrub
        // still continues from its cursor instead of starting again.
        let catalog = rig
            .home
            .join("catalog")
            .join(library_key(&rig.library))
            .join("photos.jsonl");
        let mut text = fs::read_to_string(&catalog).unwrap();
        if text.ends_with("\n\n") {
            text.pop();
        } else {
            text.push('\n');
        }
        fs::write(&catalog, text).unwrap();
        let cursor: serde_json::Value =
            serde_json::from_slice(&fs::read(rig.home.join("scrub/cursor.json")).unwrap()).unwrap();
        if cursor["cycle"].as_u64() == Some(2) {
            last = Some(outcome);
            break;
        }
        assert!(runs < 20, "scrub did not finish its cycle");
    }
    let outcome = last.unwrap();
    assert!(
        runs >= 4,
        "a limit of 2 should take several runs, took {runs}"
    );
    assert!(outcome.cycle_complete);
    assert_eq!(rig.health("2026/05/d.jpg"), PreviewHealth::Healthy);
    assert!(rig.sidecar().is_file());
    assert!(
        outcome.report.contains("Thumbnails checked: 5, rebuilt: 1"),
        "{}",
        outcome.report
    );
    assert!(
        outcome
            .report
            .contains("Transcript sidecars checked: 1, rebuilt: 1"),
        "{}",
        outcome.report
    );
}

#[test]
fn scrub_refuses_a_data_folder_inside_the_library() {
    let rig = Rig::new();
    let inside = rig.library.join("albumen-data");
    let err = scrub::run(&ScrubOptions {
        home: inside.clone(),
        library: Some(rig.library.clone()),
        limit: 10,
    })
    .unwrap_err();
    assert!(err.contains("outside the photo folder"), "{err}");
    assert!(!inside.exists());
}

fn cursor_of(rig: &Rig) -> serde_json::Value {
    serde_json::from_slice(&fs::read(rig.home.join("scrub/cursor.json")).unwrap()).unwrap()
}

#[test]
fn scrub_replaces_a_truncated_cached_thumbnail() {
    let rig = Rig::new();
    let thumbs = rig.home.join("thumbs");
    let relative = "2026/05/a.jpg";
    albumen_mcp::thumbnail::thumbnail(&rig.library, Some(&thumbs), relative, Some(480)).unwrap();
    let cached =
        albumen_mcp::thumbnail::cached_thumbnail_file(&rig.library, &thumbs, relative, 480)
            .unwrap();
    let good = fs::read(&cached).unwrap();

    // Keep the JPEG header so the dimensions can still be read.
    let sos = good
        .windows(2)
        .position(|pair| pair == [0xff, 0xda])
        .unwrap();
    let truncated = good[..sos + 2].to_vec();
    fs::write(&cached, &truncated).unwrap();
    assert!(!albumen_mcp::thumbnail::is_jpeg(&truncated));

    let before = snapshot(&rig.library);
    let outcome = rig.scrub(scrub::DEFAULT_LIMIT);
    assert_eq!(fs::read(&cached).unwrap(), good, "{}", outcome.report);
    assert!(
        outcome.report.contains("Thumbnails checked: 5, rebuilt: 1"),
        "{}",
        outcome.report
    );
    assert_eq!(snapshot(&rig.library), before);
}

#[test]
fn scrub_rechecks_the_original_before_rebuilding_a_preview() {
    let rig = Rig::new();
    let relative = "2026/05/a.jpg";
    let blob = rig.preview_blob(relative);
    fs::write(&blob, b"broken").unwrap();

    let stopped = rig.scrub(5);
    assert_eq!(stopped.damaged, 0, "{}", stopped.report);
    assert_eq!(cursor_of(&rig)["phase"], "thumbnails");

    let original = rig.library.join(relative);
    let mut bytes = fs::read(&original).unwrap();
    bytes[4000] ^= 0xff;
    fs::write(&original, bytes).unwrap();
    let before = snapshot(&rig.library);

    let outcome = rig.scrub(scrub::DEFAULT_LIMIT);
    assert_eq!(outcome.damaged, 1, "{}", outcome.report);
    assert!(
        outcome
            .report
            .contains("library copy 2026/05/a.jpg: bytes no longer match"),
        "{}",
        outcome.report
    );
    assert_eq!(rig.health(relative), PreviewHealth::Corrupt);
    assert_eq!(snapshot(&rig.library), before);
}

#[test]
fn scrub_stops_at_a_fingerprint_lookup_error_and_resumes() {
    let rig = Rig::new();
    let db = fingerprint::db_path(&rig.home, &rig.library);
    let saved = fs::read(&db).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute("UPDATE files SET sha = X'00'", []).unwrap();
    drop(conn);

    let options = ScrubOptions {
        home: rig.home.clone(),
        library: Some(rig.library.clone()),
        limit: scrub::DEFAULT_LIMIT,
    };
    let err = scrub::run(&options).unwrap_err();
    assert!(err.contains("reading the fingerprint"), "{err}");
    assert_eq!(cursor_of(&rig)["phase"], "library");
    assert_eq!(cursor_of(&rig)["position"], 0);

    // Put back the original index.
    for suffix in ["-wal", "-shm"] {
        let mut name = db.as_os_str().to_os_string();
        name.push(suffix);
        let path = PathBuf::from(name);
        if path.exists() {
            fs::remove_file(path).unwrap();
        }
    }
    fs::write(&db, saved).unwrap();
    let outcome = scrub::run(&options).unwrap();
    assert!(outcome.cycle_complete);
    assert_eq!(outcome.damaged, 0, "{}", outcome.report);
    assert!(
        outcome
            .report
            .contains("Archive copies checked: 5, matching: 5"),
        "{}",
        outcome.report
    );
}

#[cfg(unix)]
#[test]
fn scrub_refuses_new_data_folders_reached_through_aliases() {
    let rig = Rig::new();
    let root = rig._root.path();
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&rig.library, &alias).unwrap();
    let before = snapshot(&rig.library);
    for home in [
        alias.join("new-data"),
        root.join("home")
            .join("..")
            .join("library")
            .join("new-data"),
    ] {
        let err = scrub::run(&ScrubOptions {
            home: home.clone(),
            library: Some(rig.library.clone()),
            limit: 10,
        })
        .unwrap_err();
        assert!(err.contains("outside the photo folder"), "{err}");
        assert!(!rig.library.join("new-data").exists());
    }
    assert_eq!(snapshot(&rig.library), before);
}

#[test]
fn scrub_reports_a_bad_receipt_line_and_checks_later_imports() {
    use std::io::Write;
    let rig = Rig::new();
    fs::write(
        rig.home.join("destinations.json"),
        serde_json::to_vec(&serde_json::json!({
            "destinations": [{"id": "store", "root": rig.library}]
        }))
        .unwrap(),
    )
    .unwrap();
    let path = rig.home.join("import-receipts.jsonl");
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(&[0xff, 0xfe, b'\n']).unwrap();
    let relative = "2026/05/b.jpg";
    let record = serde_json::json!({
        "result": "stored",
        "sha256": sha_hex(&fs::read(rig.library.join(relative)).unwrap()),
        "relative_path": relative,
        "destination_id": "store",
    });
    writeln!(file, "{record}").unwrap();
    drop(file);

    let outcome = rig.scrub(scrub::DEFAULT_LIMIT);
    assert!(outcome.cycle_complete);
    assert_eq!(outcome.damaged, 1, "{}", outcome.report);
    assert!(
        outcome.report.contains("import-receipts.jsonl line 1"),
        "{}",
        outcome.report
    );
    assert!(
        outcome
            .report
            .contains("Archive copies checked: 6, matching: 6"),
        "{}",
        outcome.report
    );

    // A receipt path that cannot be read stops the run at that phase.
    fs::create_dir_all(rig.home.join("receipts")).unwrap();
    fs::write(
        rig.home.join("device-roles.json"),
        serde_json::to_vec(&serde_json::json!({"archive_directory": rig.library})).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(rig.home.join("receipts/originals.jsonl")).unwrap();
    let err = scrub::run(&ScrubOptions {
        home: rig.home.clone(),
        library: None,
        limit: 100,
    })
    .unwrap_err();
    assert!(err.contains("originals.jsonl"), "{err}");
    assert_eq!(cursor_of(&rig)["phase"], "receipts");
}
