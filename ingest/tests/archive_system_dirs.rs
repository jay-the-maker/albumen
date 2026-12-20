// SPDX-License-Identifier: Apache-2.0

//! Archive source walks skip operating-system volume folders such as
//! `.Trashes`, and unreadable dot-folders, instead of aborting the run.
//! All fixtures are synthetic bytes.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use albumen_ingest::{
    run_archive, ArchiveOptions, ArchiveReport, ArchiveRules, DatePolicy, FreeSpace, IngestError,
    MetadataDates, Preset,
};

struct WideOpen;

impl FreeSpace for WideOpen {
    fn available(&self, _path: &Path) -> Result<u64, IngestError> {
        Ok(u64::MAX / 4)
    }
}

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "albumen-sysdirs-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        restore_tree(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Give every folder back its permissions so cleanup can remove it, even when
/// a test failed half way.
fn restore_tree(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && !path.is_symlink() {
                    restore_tree(&path);
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

fn lock_dir(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o000)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

fn run(
    source: &Path,
    dest: &Path,
    data_dir: &Path,
    dry_run: bool,
) -> Result<ArchiveReport, Box<IngestError>> {
    let dest_str = dest.to_string_lossy().to_string();
    let dates = MetadataDates {
        policy: DatePolicy::Metadata,
        zone_offset: Some(0),
    };
    let opts = ArchiveOptions {
        source,
        dest: &dest_str,
        rules: ArchiveRules::preset(Preset::Default),
        dry_run,
        resume: true,
        reserve_bytes: 0,
        data_dir,
        user_meta_dir: None,
        dates: &dates,
        space: &WideOpen,
        control: None,
        synthetic_bytes: None,
        eta_for: None,
    };
    run_archive(&opts, &mut |_| {}).map_err(Box::new)
}

fn media_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                if !name.to_ascii_lowercase().ends_with(".jpg") {
                    continue;
                }
                out.push(
                    path.strip_prefix(base)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    walk(root, root, &mut out);
    out.sort();
    out
}

fn build_source(src: &Path) {
    fs::create_dir_all(src.join("2016/2016 12 06")).unwrap();
    fs::write(src.join("2016/IMG_0001.jpg"), b"synthetic-photo-one").unwrap();
    fs::write(
        src.join("2016/2016 12 06/IMG_0002.jpg"),
        b"synthetic-photo-two",
    )
    .unwrap();
    fs::write(src.join("IMG_0003.jpg"), b"synthetic-photo-three").unwrap();
    // Volume bookkeeping folders at the source root.
    for name in [".Trashes", ".Spotlight-V100", ".fseventsd", "$RECYCLE.BIN"] {
        fs::create_dir_all(src.join(name).join("501")).unwrap();
        fs::write(
            src.join(name).join("501").join("trashed.jpg"),
            b"not-a-library-photo",
        )
        .unwrap();
    }
    fs::create_dir_all(src.join("System Volume Information")).unwrap();
}

#[cfg(unix)]
#[test]
fn unreadable_trashes_at_source_root_is_skipped_by_dry_run_and_archive() {
    let tmp = TmpDir::new("trashes");
    let src = tmp.0.join("volume");
    let dest = tmp.0.join("archive");
    let data = tmp.0.join("data");
    build_source(&src);
    lock_dir(&src.join(".Trashes"));
    lock_dir(&src.join(".Spotlight-V100"));

    let dry = run(&src, &dest, &data, true).expect("dry-run must not fail on .Trashes");
    assert!(dry.dry_run);
    assert_eq!(
        dry.stored_total,
        3,
        "{}",
        albumen_ingest::format_report(&dry)
    );
    assert_eq!(
        dry.skipped.get("system-dir").copied(),
        Some(5),
        "{:?}",
        dry.skipped
    );
    assert!(!dest.exists(), "dry-run must not create the destination");

    let report = run(&src, &dest, &data, false).expect("archive must not fail on .Trashes");
    assert_eq!(
        report.copied,
        3,
        "{}",
        albumen_ingest::format_report(&report)
    );
    assert_eq!(report.mismatches, 0);
    assert_eq!(
        report.skipped.get("system-dir").copied(),
        Some(5),
        "{:?}",
        report.skipped
    );
    let files = media_files(&dest);
    assert_eq!(files.len(), 3, "{files:?}");
    assert!(files.iter().all(|f| !f.contains("trashed")), "{files:?}");
    assert!(
        files.iter().any(|f| f.ends_with("IMG_0003.jpg")),
        "{files:?}"
    );

    // The source volume folders are untouched.
    assert!(src.join(".Trashes").exists());
}

#[cfg(unix)]
#[test]
fn unreadable_unknown_dot_directory_is_recorded_not_fatal() {
    let tmp = TmpDir::new("dotdir");
    let src = tmp.0.join("volume");
    let dest = tmp.0.join("archive");
    let data = tmp.0.join("data");
    build_source(&src);
    fs::create_dir_all(src.join(".private-cache")).unwrap();
    fs::write(src.join(".private-cache/x.jpg"), b"hidden").unwrap();
    lock_dir(&src.join(".private-cache"));

    let dry = run(&src, &dest, &data, true).expect("dry-run must not fail on unreadable dot-dir");
    assert_eq!(dry.stored_total, 3);
    assert_eq!(
        dry.skipped.get("unreadable-dir").copied(),
        Some(1),
        "{:?}",
        dry.skipped
    );

    let report =
        run(&src, &dest, &data, false).expect("archive must not fail on unreadable dot-dir");
    assert_eq!(report.copied, 3);
    assert_eq!(
        report.skipped.get("unreadable-dir").copied(),
        Some(1),
        "{:?}",
        report.skipped
    );
}

#[cfg(unix)]
#[test]
fn unreadable_normal_directory_still_reports_an_error() {
    let tmp = TmpDir::new("normal");
    let src = tmp.0.join("volume");
    let dest = tmp.0.join("archive");
    let data = tmp.0.join("data");
    build_source(&src);
    lock_dir(&src.join("2016"));
    let err = run(&src, &dest, &data, true)
        .expect_err("a real photo folder we cannot read must not be skipped silently");
    assert!(err.to_string().contains("2016"), "{err}");
}

#[test]
fn readable_system_directories_are_never_descended() {
    let tmp = TmpDir::new("readable");
    let src = tmp.0.join("volume");
    let dest = tmp.0.join("archive");
    let data = tmp.0.join("data");
    build_source(&src);
    let report = run(&src, &dest, &data, false).unwrap();
    assert_eq!(report.copied, 3);
    let files = media_files(&dest);
    assert!(files.iter().all(|f| !f.contains("trashed")), "{files:?}");
}
