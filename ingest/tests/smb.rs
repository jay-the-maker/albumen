// SPDX-License-Identifier: Apache-2.0

//! SMB through rclone. CI has no samba server, so this returns unless
//! `ALBUMEN_SMB_HOST` is set. A mounted share is a filesystem directory and
//! is covered by the local store tests.

use std::fs::{self, FileTimes, OpenOptions};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use albumen_ingest::{sha256_hex, BlobStore, IngestError, RcloneStore};

#[test]
fn smb_round_trip_when_a_server_is_configured() {
    let Ok(host) = std::env::var("ALBUMEN_SMB_HOST") else {
        eprintln!(
            "skipping SMB: set ALBUMEN_SMB_HOST, ALBUMEN_SMB_SHARE, ALBUMEN_SMB_USER, and ALBUMEN_SMB_PASS to copy through rclone's smb backend"
        );
        return;
    };
    let share = env_required("ALBUMEN_SMB_SHARE");
    let user = env_required("ALBUMEN_SMB_USER");
    let password = env_required("ALBUMEN_SMB_PASS");
    let port = std::env::var("ALBUMEN_SMB_PORT")
        .ok()
        .filter(|text| !text.is_empty())
        .map(|text| {
            text.parse::<u16>()
                .unwrap_or_else(|_| panic!("ALBUMEN_SMB_PORT must be a port, got {text}"))
        })
        .unwrap_or(445);
    let domain = std::env::var("ALBUMEN_SMB_DOMAIN").unwrap_or_default();
    let bin = rclone_bin();

    let work = tempfile::tempdir().expect("work");
    let home = work.path().join("home");
    fs::create_dir(&home).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let name = format!("albumen-smb-probe-{}-{nanos}.bin", std::process::id());
    let source_dir = work.path().join("source");
    fs::create_dir(&source_dir).unwrap();
    let source = source_dir.join(&name);
    fs::write(&source, b"synthetic-smb-probe").unwrap();
    let file = OpenOptions::new().write(true).open(&source).unwrap();
    file.set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::new(1_700_000_000, 0)))
        .unwrap();
    drop(file);
    let digest = sha256_hex(&source).unwrap();

    let store = RcloneStore::smb(&bin, &host, port, &user, &password, &share, &domain)
        .unwrap_or_else(|err| panic!("SMB store: {err}"));
    let stored = store
        .put_verified(&source, &name)
        .unwrap_or_else(|err| panic!("SMB put: {err}"));
    assert_eq!(stored.sha256, digest);

    let again = store
        .put_verified(&source, &name)
        .expect_err("an existing object stays");
    assert!(
        matches!(again, IngestError::AlreadyExists { .. }),
        "{again}"
    );

    fs::remove_file(&source).unwrap();
    let restored = work.path().join("restored");
    fs::create_dir(&restored).unwrap();
    let back = store
        .get_verified(&name, &restored)
        .unwrap_or_else(|err| panic!("source removal leaves the stored object: {err}"));
    assert_eq!(back.sha256, digest);
    assert_eq!(
        fs::read(restored.join(&name)).unwrap(),
        b"synthetic-smb-probe"
    );

    store
        .delete(&name)
        .unwrap_or_else(|err| panic!("removing the probe this test stored: {err}"));
}

fn env_required(name: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| panic!("{name} is required when ALBUMEN_SMB_HOST is set"))
}

fn rclone_bin() -> PathBuf {
    if let Ok(path) = std::env::var("ALBUMEN_RCLONE") {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "ALBUMEN_RCLONE={path:?} is not the rclone binary"
        );
        return path;
    }
    let found = Command::new("rclone").arg("version").output();
    if found.map(|output| output.status.success()).unwrap_or(false) {
        return PathBuf::from("rclone");
    }
    panic!("rclone is not installed. scripts/install-rclone.sh installs the pinned release.");
}
