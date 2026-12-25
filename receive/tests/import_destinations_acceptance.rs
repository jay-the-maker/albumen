// SPDX-License-Identifier: Apache-2.0

//! Synthetic §12.1 acceptance for import destinations.
//!
//! Every byte is a fixture derivative or a short literal in a temp directory.
//! The destination is add-only. Pre-existing files stay on their inode.

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use albumen_ingest::import_dest::{register, LiveVolumeProbe, NewDestination};
use albumen_receive::{listen, Settings};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

#[tokio::test]
async fn synthetic_acceptance_concurrency_and_family_layouts() {
    prepend_exiftool();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let library = tmp.path().join("library");
    let photos = tmp.path().join("photos");
    let zoned = tmp.path().join("zoned");
    let family = tmp.path().join("family");
    let shared = tmp.path().join("shared");
    let concurrent = tmp.path().join("concurrent");
    let scratch = tmp.path().join("scratch");
    for dir in [
        &home,
        &photos,
        &zoned,
        &family,
        &shared,
        &concurrent,
        &scratch,
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    std::env::set_var("ALBUMEN_HOME", &home);

    fs::write(photos.join("KEEP.txt"), b"keep-me").unwrap();
    fs::create_dir_all(photos.join("archive")).unwrap();
    fs::write(photos.join("archive/notes.txt"), b"notes").unwrap();
    fs::create_dir_all(photos.join("2020/2020-05-20")).unwrap();
    fs::write(photos.join("2020/2020-05-20/IMG_LIVE.HEIC"), b"old-live").unwrap();
    fs::write(photos.join("2020/2020-05-20/Photo.HEIC"), b"old-case").unwrap();
    fs::write(photos.join("2020/2020-05-20/Same.JPG"), b"same-bytes").unwrap();
    let preexisting = stamp_tree(&photos);

    let plain = register(
        &home,
        &spec(&photos, "Camera roll", None, None),
        &LiveVolumeProbe,
        false,
    )
    .unwrap();
    let offset = register(
        &home,
        &spec(&zoned, "Zoned", None, Some("-07:00".to_string())),
        &LiveVolumeProbe,
        false,
    )
    .unwrap();
    let family_dest = register(
        &home,
        &spec(
            &family,
            "Family",
            Some("{YYYY}/{YYYY-MM-DD}/{member}/{device}".to_string()),
            None,
        ),
        &LiveVolumeProbe,
        false,
    )
    .unwrap();
    let shared_dest = register(
        &home,
        &spec(&shared, "Shared days", None, None),
        &LiveVolumeProbe,
        false,
    )
    .unwrap();
    let race_dest = register(
        &home,
        &spec(&concurrent, "Phones", None, None),
        &LiveVolumeProbe,
        false,
    )
    .unwrap();
    fs::write(concurrent.join("KEEP.txt"), b"keep-race").unwrap();
    let race_keep = stamp_tree(&concurrent);

    let listening = listen(
        Settings {
            library,
            user: "camera".into(),
            password: "roll".into(),
            member: None,
        },
        Some("127.0.0.1:0".parse().unwrap()),
        None,
        None,
    )
    .await
    .unwrap();
    let addr = listening.webdav.unwrap();

    let mut sent = Vec::new();
    let with_offset = dated_jpeg(
        &scratch,
        "offset.jpg",
        "2018:04:01 12:00:00",
        Some("-07:00"),
    );
    expect_stored(
        addr,
        &plain.id,
        "IMG_OFFSET.JPG",
        "item-offset",
        None,
        None,
        &with_offset,
        "2018/2018-04-01/IMG_OFFSET.JPG",
        "stored",
        &mut sent,
    )
    .await;
    let no_offset = dated_jpeg(&scratch, "plain.jpg", "2016:07:04 09:15:00", None);
    expect_stored(
        addr,
        &plain.id,
        "IMG_PLAIN.JPG",
        "item-plain",
        None,
        None,
        &no_offset,
        "2016/2016-07-04/IMG_PLAIN.JPG",
        "stored",
        &mut sent,
    )
    .await;
    let late = dated_jpeg(&scratch, "late.jpg", "2020:05:20 23:30:00", Some("+02:00"));
    expect_stored(
        addr,
        &plain.id,
        "IMG_LATE.JPG",
        "item-late",
        None,
        Some("1999-01-01"),
        &late,
        "2020/2020-05-20/IMG_LATE.JPG",
        "stored",
        &mut sent,
    )
    .await;
    let early = dated_jpeg(&scratch, "early.jpg", "2020:05:21 00:30:00", Some("-05:00"));
    expect_stored(
        addr,
        &plain.id,
        "IMG_EARLY.JPG",
        "item-early",
        None,
        Some("1999-01-02"),
        &early,
        "2020/2020-05-21/IMG_EARLY.JPG",
        "stored",
        &mut sent,
    )
    .await;

    let video = fs::read(fixture("video/IMG_0006.mp4")).unwrap();
    expect_stored(
        addr,
        &plain.id,
        "VID_0006.mp4",
        "item-video",
        None,
        None,
        &video,
        "unsorted/VID_0006.mp4",
        "undated",
        &mut sent,
    )
    .await;
    expect_stored(
        addr,
        &offset.id,
        "VID_0006.mp4",
        "item-video-zoned",
        None,
        None,
        &video,
        "2019/2019-08-01/VID_0006.mp4",
        "stored",
        &mut sent,
    )
    .await;

    let missing = stripped_jpeg(&scratch, "missing.jpg");
    expect_stored(
        addr,
        &plain.id,
        "NODATE.JPG",
        "item-missing",
        None,
        None,
        &missing,
        "unsorted/NODATE.JPG",
        "undated",
        &mut sent,
    )
    .await;
    let zero = zero_date_jpeg(&scratch);
    expect_stored(
        addr,
        &plain.id,
        "ZERO.JPG",
        "item-zero",
        None,
        Some("2020-05-20"),
        &zero,
        "unsorted/ZERO.JPG",
        "undated",
        &mut sent,
    )
    .await;

    expect_stored(
        addr,
        &plain.id,
        "IMG_LIVE.HEIC",
        "live-1",
        None,
        Some("2020-05-20"),
        b"new-live-still",
        "2020/2020-05-20/IMG_LIVE__2.HEIC",
        "stored_suffixed",
        &mut sent,
    )
    .await;
    expect_stored(
        addr,
        &plain.id,
        "IMG_LIVE.MOV",
        "live-1",
        None,
        Some("2020-05-20"),
        b"new-live-movie",
        "2020/2020-05-20/IMG_LIVE__2.MOV",
        "stored_suffixed",
        &mut sent,
    )
    .await;
    expect_stored(
        addr,
        &plain.id,
        "IMG_LIVE.HEIC.adjustment",
        "live-1",
        None,
        Some("2020-05-20"),
        b"live-edits",
        "2020/2020-05-20/IMG_LIVE__2.AAE",
        "stored_suffixed",
        &mut sent,
    )
    .await;
    expect_stored(
        addr,
        &plain.id,
        "IMG_NOTE.AAE",
        "item-note",
        None,
        Some("2020-05-20"),
        b"direct-aae",
        "2020/2020-05-20/IMG_NOTE.AAE",
        "stored",
        &mut sent,
    )
    .await;
    assert_eq!(
        fs::read(photos.join("2020/2020-05-20/IMG_LIVE.HEIC")).unwrap(),
        b"old-live"
    );
    assert_eq!(
        fs::read(photos.join("2020/2020-05-20/IMG_LIVE__2.AAE")).unwrap(),
        b"live-edits"
    );

    expect_stored(
        addr,
        &plain.id,
        "IMG_DUP.JPG",
        "item-dup",
        None,
        Some("2020-05-20"),
        b"dup-bytes",
        "2020/2020-05-20/IMG_DUP.JPG",
        "stored",
        &mut sent,
    )
    .await;
    let again = put(
        addr,
        "/IMG_DUP.JPG",
        &import_headers(&plain.id, "item-dup", "phone", None, Some("2020-05-20")),
        b"dup-bytes",
    )
    .await;
    assert!(again.starts_with("HTTP/1.1 409 "), "{again}");
    assert_eq!(
        header(&again, "X-Albumen-Result").as_deref(),
        Some("already_present")
    );
    assert_eq!(
        header(&again, "X-Albumen-Stored-Path").as_deref(),
        Some("2020/2020-05-20/IMG_DUP.JPG")
    );
    sent.push(Sent {
        path: "/IMG_DUP.JPG".into(),
        headers: import_headers(&plain.id, "item-dup", "phone", None, Some("2020-05-20")),
        body: b"dup-bytes".to_vec(),
    });

    expect_stored(
        addr,
        &plain.id,
        "IMG_DUP.JPG",
        "item-dup-new",
        None,
        Some("2020-05-20"),
        b"dup-other",
        "2020/2020-05-20/IMG_DUP__2.JPG",
        "stored_suffixed",
        &mut sent,
    )
    .await;

    expect_stored(
        addr,
        &plain.id,
        "photo.heic",
        "item-case",
        None,
        Some("2020-05-20"),
        b"new-case",
        "2020/2020-05-20/photo__2.heic",
        "stored_suffixed",
        &mut sent,
    )
    .await;
    assert_eq!(
        fs::read(photos.join("2020/2020-05-20/Photo.HEIC")).unwrap(),
        b"old-case"
    );
    let same_case = put(
        addr,
        "/same.jpg",
        &import_headers(&plain.id, "item-same", "phone", None, Some("2020-05-20")),
        b"same-bytes",
    )
    .await;
    assert!(same_case.starts_with("HTTP/1.1 409 "), "{same_case}");
    assert_eq!(
        header(&same_case, "X-Albumen-Result").as_deref(),
        Some("already_present")
    );
    assert!(!photos.join("2020/2020-05-20/same__2.jpg").exists());
    sent.push(Sent {
        path: "/same.jpg".into(),
        headers: import_headers(&plain.id, "item-same", "phone", None, Some("2020-05-20")),
        body: b"same-bytes".to_vec(),
    });

    let before_refuse = stamp_tree(&photos);
    let climbed = put(
        addr,
        "/../secret.jpg",
        &import_headers(&plain.id, "x", "phone", None, None),
        b"nope",
    )
    .await;
    assert!(climbed.starts_with("HTTP/1.1 400 "), "{climbed}");
    let encoded = put(
        addr,
        "/%2e%2e/secret.jpg",
        &import_headers(&plain.id, "x", "phone", None, None),
        b"nope",
    )
    .await;
    assert!(encoded.starts_with("HTTP/1.1 400 "), "{encoded}");
    let member = put(
        addr,
        "/IMG_CLIMB.JPG",
        &import_headers(&plain.id, "x", "phone", Some("../ada"), Some("2020-05-20")),
        b"nope",
    )
    .await;
    assert!(member.starts_with("HTTP/1.1 400 "), "{member}");
    let device = put(
        addr,
        "/IMG_CON.JPG",
        &import_headers(&plain.id, "x", "COM1", None, Some("2020-05-20")),
        b"nope",
    )
    .await;
    assert!(device.starts_with("HTTP/1.1 400 "), "{device}");
    let reserved = put(
        addr,
        "/CON.jpg",
        &import_headers(&plain.id, "x", "phone", None, Some("2020-05-20")),
        b"nope",
    )
    .await;
    assert!(reserved.starts_with("HTTP/1.1 400 "), "{reserved}");
    let dest_id = put(
        addr,
        "/IMG_OK.JPG",
        &import_headers("../photos", "x", "phone", None, Some("2020-05-20")),
        b"nope",
    )
    .await;
    assert!(dest_id.starts_with("HTTP/1.1 400 "), "{dest_id}");
    assert!(!tmp.path().join("secret.jpg").exists());
    assert!(!photos.join("secret.jpg").exists());
    assert!(!photos.join("ada").exists());
    assert_eq!(stamp_tree(&photos), before_refuse);

    assert_eq!(stamp_tree_subset(&photos, &preexisting), preexisting);
    assert!(
        albumen_names(&photos).is_empty(),
        "{:?}",
        albumen_names(&photos)
    );
    assert!(
        albumen_names(&zoned).is_empty(),
        "{:?}",
        albumen_names(&zoned)
    );

    let after_import = stamp_tree(&photos);
    let after_zoned = stamp_tree(&zoned);
    for item in &sent {
        let response = put(addr, &item.path, &item.headers, &item.body).await;
        assert!(response.starts_with("HTTP/1.1 409 "), "{response}");
        assert_eq!(
            header(&response, "X-Albumen-Result").as_deref(),
            Some("already_present")
        );
    }
    assert_eq!(stamp_tree(&photos), after_import);
    assert_eq!(stamp_tree(&zoned), after_zoned);

    expect_stored(
        addr,
        &family_dest.id,
        "IMG_FAM.JPG",
        "item-fam",
        Some("ada"),
        Some("2020-05-20"),
        b"ada-phone",
        "2020/2020-05-20/ada/phone/IMG_FAM.JPG",
        "stored",
        &mut Vec::new(),
    )
    .await;
    let fam_device = put(
        addr,
        "/IMG_FAM.JPG",
        &import_headers(
            &family_dest.id,
            "item-fam-b",
            "pixel",
            Some("ada"),
            Some("2020-05-20"),
        ),
        b"ada-pixel",
    )
    .await;
    assert!(fam_device.starts_with("HTTP/1.1 201 "), "{fam_device}");
    assert_eq!(
        header(&fam_device, "X-Albumen-Stored-Path").as_deref(),
        Some("2020/2020-05-20/ada/pixel/IMG_FAM.JPG")
    );
    expect_stored(
        addr,
        &shared_dest.id,
        "IMG_ADA.JPG",
        "item-ada",
        Some("ada"),
        Some("2020-05-20"),
        b"ada-shared",
        "2020/2020-05-20/IMG_ADA.JPG",
        "stored",
        &mut Vec::new(),
    )
    .await;
    expect_stored(
        addr,
        &shared_dest.id,
        "IMG_BO.JPG",
        "item-bo",
        Some("bo"),
        Some("2020-05-20"),
        b"bo-shared",
        "2020/2020-05-20/IMG_BO.JPG",
        "stored",
        &mut Vec::new(),
    )
    .await;
    assert!(!shared.join("2020/2020-05-20/ada").exists());
    assert!(!shared.join("2020/2020-05-20/bo").exists());

    let mut jobs = Vec::new();
    for (device, item) in [("phone-a", "same-a"), ("phone-b", "same-b")] {
        jobs.push(Sent {
            path: "/SAME.JPG".into(),
            headers: import_headers(&race_dest.id, item, device, None, Some("2020-05-20")),
            body: b"identical-bytes".to_vec(),
        });
    }
    jobs.push(Sent {
        path: "/DIFF.JPG".into(),
        headers: import_headers(&race_dest.id, "diff-a", "phone-a", None, Some("2020-05-20")),
        body: b"payload-aaa".to_vec(),
    });
    jobs.push(Sent {
        path: "/DIFF.JPG".into(),
        headers: import_headers(&race_dest.id, "diff-b", "phone-b", None, Some("2020-05-20")),
        body: b"payload-bbb".to_vec(),
    });
    jobs.push(Sent {
        path: "/ONLY_A.JPG".into(),
        headers: import_headers(&race_dest.id, "only-a", "phone-a", None, Some("2020-05-20")),
        body: b"only-a".to_vec(),
    });
    jobs.push(Sent {
        path: "/ONLY_B.JPG".into(),
        headers: import_headers(&race_dest.id, "only-b", "phone-b", None, Some("2020-05-20")),
        body: b"only-b".to_vec(),
    });
    let mut tasks = Vec::new();
    for job in jobs {
        tasks.push(tokio::spawn(async move {
            put(addr, &job.path, &job.headers, &job.body).await
        }));
    }
    let mut responses = Vec::new();
    for task in tasks {
        responses.push(task.await.unwrap());
    }
    let mut stored = 0;
    let mut present = 0;
    for response in &responses {
        assert!(
            response.starts_with("HTTP/1.1 201 ") || response.starts_with("HTTP/1.1 409 "),
            "{response}"
        );
        match header(response, "X-Albumen-Result").as_deref() {
            Some("stored" | "stored_suffixed") => stored += 1,
            Some("already_present") => present += 1,
            other => panic!("unexpected result {other:?} in {response}"),
        }
    }
    assert_eq!(stored, 5, "{responses:?}");
    assert_eq!(present, 1, "{responses:?}");
    let day = concurrent.join("2020/2020-05-20");
    assert_eq!(fs::read(day.join("SAME.JPG")).unwrap(), b"identical-bytes");
    assert!(!day.join("SAME__2.JPG").exists());
    let diff_names = ["DIFF.JPG", "DIFF__2.JPG"];
    let mut payloads = Vec::new();
    for name in diff_names {
        payloads.push(fs::read(day.join(name)).unwrap());
    }
    payloads.sort();
    assert_eq!(
        payloads,
        vec![b"payload-aaa".to_vec(), b"payload-bbb".to_vec()]
    );
    assert!(!day.join("DIFF__3.JPG").exists());
    assert_eq!(fs::read(day.join("ONLY_A.JPG")).unwrap(), b"only-a");
    assert_eq!(fs::read(day.join("ONLY_B.JPG")).unwrap(), b"only-b");
    assert!(albumen_names(&concurrent).is_empty());
    assert_eq!(stamp_tree_subset(&concurrent, &race_keep), race_keep);

    let receipts = fs::read_to_string(home.join("import-receipts.jsonl")).unwrap();
    for sha in [
        sha256(b"identical-bytes"),
        sha256(b"payload-aaa"),
        sha256(b"payload-bbb"),
        sha256(b"only-a"),
        sha256(b"only-b"),
    ] {
        assert!(receipts.contains(&sha), "{sha}");
    }
    let index = fs::read_to_string(
        home.join("import-indexes")
            .join(format!("{}.json", race_dest.id)),
    )
    .unwrap();
    for name in [
        "SAME.JPG",
        "DIFF.JPG",
        "DIFF__2.JPG",
        "ONLY_A.JPG",
        "ONLY_B.JPG",
    ] {
        assert!(index.contains(name), "{index}");
    }
    for (name, bytes) in [
        ("SAME.JPG", &b"identical-bytes"[..]),
        ("ONLY_A.JPG", &b"only-a"[..]),
        ("ONLY_B.JPG", &b"only-b"[..]),
    ] {
        assert!(index.contains(&sha256(bytes)), "{name}");
    }
}

struct Sent {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    path: String,
    size: u64,
    mtime: SystemTime,
    inode: u64,
    sha256: String,
}

#[allow(clippy::too_many_arguments)]
async fn expect_stored(
    addr: SocketAddr,
    destination: &str,
    filename: &str,
    item: &str,
    member: Option<&str>,
    day: Option<&str>,
    body: &[u8],
    stored_path: &str,
    result: &str,
    sent: &mut Vec<Sent>,
) {
    let headers = import_headers(destination, item, "phone", member, day);
    let response = put(addr, &format!("/{filename}"), &headers, body).await;
    assert!(
        response.starts_with("HTTP/1.1 201 "),
        "{filename}: {response}"
    );
    assert_eq!(
        header(&response, "X-Albumen-Result").as_deref(),
        Some(result),
        "{response}"
    );
    assert_eq!(
        header(&response, "X-Albumen-Stored-Path").as_deref(),
        Some(stored_path),
        "{response}"
    );
    assert_eq!(
        header(&response, "X-Albumen-Sha256").as_deref(),
        Some(sha256(body).as_str()),
        "{response}"
    );
    sent.push(Sent {
        path: format!("/{filename}"),
        headers,
        body: body.to_vec(),
    });
}

fn import_headers(
    destination: &str,
    item: &str,
    device: &str,
    member: Option<&str>,
    day: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers = vec![
        ("X-Albumen-Destination".into(), destination.into()),
        ("X-Albumen-Item-Id".into(), item.into()),
        ("X-Albumen-Device".into(), device.into()),
    ];
    if let Some(member) = member {
        headers.push(("X-Albumen-Member".into(), member.into()));
    }
    if let Some(day) = day {
        headers.push(("X-Albumen-Capture-Day".into(), day.into()));
    }
    headers
}

fn spec(
    root: &Path,
    label: &str,
    layout: Option<String>,
    timezone: Option<String>,
) -> NewDestination {
    NewDestination {
        label: label.to_string(),
        root: root.to_path_buf(),
        layout,
        undated_folder: None,
        timezone,
        dedup_across_names: false,
        reserve_bytes: 0,
        reserve_percent: 0,
    }
}

fn dated_jpeg(scratch: &Path, name: &str, when: &str, offset: Option<&str>) -> Vec<u8> {
    let path = scratch.join(name);
    fs::copy(fixture("jpeg-gps/IMG_0001.jpg"), &path).unwrap();
    let mut args = vec![
        "-overwrite_original".to_string(),
        format!("-DateTimeOriginal={when}"),
        format!("-CreateDate={when}"),
    ];
    match offset {
        Some(offset) => args.push(format!("-OffsetTimeOriginal={offset}")),
        None => args.push("-OffsetTimeOriginal=".to_string()),
    }
    exiftool(&path, &args);
    fs::read(path).unwrap()
}

fn stripped_jpeg(scratch: &Path, name: &str) -> Vec<u8> {
    let path = scratch.join(name);
    fs::copy(fixture("jpeg-gps/IMG_0001.jpg"), &path).unwrap();
    exiftool(
        &path,
        &[
            "-overwrite_original".into(),
            "-DateTimeOriginal=".into(),
            "-CreateDate=".into(),
            "-OffsetTimeOriginal=".into(),
            "-ModifyDate=".into(),
        ],
    );
    fs::read(path).unwrap()
}

fn zero_date_jpeg(scratch: &Path) -> Vec<u8> {
    let bytes = fs::read(fixture("jpeg-gps/IMG_0001.jpg")).unwrap();
    let bytes = replace_bytes(&bytes, b"2012:06:15 10:30:00", b"0000:00:00 00:00:00");
    let path = scratch.join("zero.jpg");
    fs::write(&path, &bytes).unwrap();
    bytes
}

fn replace_bytes(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index..].starts_with(from) {
            out.extend_from_slice(to);
            index += from.len();
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    out
}

fn exiftool(path: &Path, args: &[String]) {
    // On Windows the pinned ExifTool is reached through exiftool.cmd, which a
    // bare "exiftool" lookup does not find.
    let output = albumen_ingest::exiftool_command()
        .args(args)
        .arg(path)
        .output()
        .expect("exiftool");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures")
        .join(relative)
}

fn prepend_exiftool() {
    let Some(home) = std::env::var("HOME").ok() else {
        return;
    };
    let dir = PathBuf::from(home).join(".cache/albumen/Image-ExifTool-13.59");
    if !dir.join("exiftool").is_file() {
        return;
    }
    let path = std::env::var("PATH").unwrap_or_default();
    let dir = dir.display().to_string();
    if path.split(':').any(|entry| entry == dir) {
        return;
    }
    let mut next = dir;
    if !path.is_empty() {
        next.push(':');
        next.push_str(&path);
    }
    std::env::set_var("PATH", next);
}

fn stamp_tree(root: &Path) -> Vec<Stamp> {
    let mut rows = Vec::new();
    stamp_into(root, root, &mut rows);
    rows.sort_by(|left, right| left.path.cmp(&right.path));
    rows
}

fn stamp_tree_subset(root: &Path, original: &[Stamp]) -> Vec<Stamp> {
    let now = stamp_tree(root);
    original
        .iter()
        .filter_map(|stamp| now.iter().find(|row| row.path == stamp.path).cloned())
        .collect()
}

fn stamp_into(root: &Path, dir: &Path, rows: &mut Vec<Stamp>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            stamp_into(root, &path, rows);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        rows.push(Stamp {
            path: relative,
            size: meta.len(),
            mtime: meta.modified().unwrap(),
            #[cfg(unix)]
            inode: meta.ino(),
            #[cfg(not(unix))]
            inode: 0,
            sha256: sha256(&fs::read(&path).unwrap()),
        });
    }
}

fn albumen_names(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    albumen_into(root, &mut found);
    found
}

fn albumen_into(dir: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            albumen_into(&path, found);
        }
        if name.contains("albumen")
            || name == "import-receipts.jsonl"
            || name == "destinations.json"
        {
            found.push(path.display().to_string());
        }
    }
}

fn sha256(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

async fn put(addr: SocketAddr, path: &str, headers: &[(String, String)], body: &[u8]) -> String {
    let pairs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut socket = TcpStream::connect(addr).await.unwrap();
    let token = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"camera:roll");
    let mut request =
        format!("PUT {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {token}\r\n");
    for (name, value) in pairs {
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    socket.write_all(request.as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
    let mut response = Vec::new();
    match socket.read_to_end(&mut response).await {
        Ok(_) => {}
        Err(err)
            if err.kind() == std::io::ErrorKind::ConnectionReset
                && response.starts_with(b"HTTP/1.1") => {}
        Err(err) => panic!("read response: {err}"),
    }
    String::from_utf8_lossy(&response).into_owned()
}

fn header(response: &str, name: &str) -> Option<String> {
    let head = response.split("\r\n\r\n").next().unwrap_or(response);
    for line in head.split("\r\n").skip(1) {
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case(name) {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}
