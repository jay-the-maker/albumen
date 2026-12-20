// SPDX-License-Identifier: Apache-2.0

//! Archive self-test for a mounted filesystem share and an S3-compatible bucket.
//!
//! Each part runs only when its environment is set. A run writes under
//! `albumen-selftest/<ISO 8601 basic timestamp>/` and leaves that prefix in
//! place. Synthetic fixtures only: generated JPEG, HEIC, RAW, and video
//! bytes, an XMP sidecar, a unicode name, a long name, a duplicate-content
//! pair, and an optional 1 GiB stream when `ALBUMEN_TEST_LARGE=1`.

use std::fs::{self, FileTimes, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use albumen_ingest::{
    sha256_hex, BlobStore, DirectoryTree, ExportDest, IngestError, Placed, S3Config, S3Store,
};

const LARGE_BYTES: u64 = 1024 * 1024 * 1024;
const SOURCE_MTIME: u64 = 1_700_000_000;

struct Fixture {
    name: String,
    path: PathBuf,
    kind: &'static str,
    sha256: String,
    len: u64,
    mtime: SystemTime,
}

enum EnvValue {
    Absent,
    Empty,
    Set(String),
}

fn env_value(name: &str) -> EnvValue {
    match std::env::var(name) {
        Err(_) => EnvValue::Absent,
        Ok(value) => {
            let value = value.trim().to_string();
            if value.is_empty() {
                EnvValue::Empty
            } else {
                EnvValue::Set(value)
            }
        }
    }
}

fn redact_error(text: &str, access: &str, secret: &str) -> String {
    let mut out = text.to_string();
    for value in [secret, access] {
        if value.len() >= 4 {
            out = out.replace(value, "<redacted>");
        }
    }
    out
}

fn public_endpoint(endpoint: &str, access: &str, secret: &str) -> String {
    let embeds = endpoint.contains('@')
        || (secret.len() >= 4 && endpoint.contains(secret))
        || (access.len() >= 4 && endpoint.contains(access));
    if embeds {
        "<redacted>".to_string()
    } else {
        endpoint.to_string()
    }
}

fn show_store_err(err: &IngestError, access: &str, secret: &str) -> String {
    redact_error(&err.to_string(), access, secret)
}

/// ISO 8601 basic UTC: `YYYYMMDDThhmmss.nnnnnnnnnZ`.
///
/// The basic form keeps the prefix a single path segment on a share that
/// stores the timestamp as a directory name.
fn iso8601_basic(now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs() as i64;
    let nanos = dur.subsec_nanos();
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}T{hour:02}{min:02}{sec:02}.{nanos:09}Z",
        hour = rem / 3600,
        min = (rem % 3600) / 60,
        sec = rem % 60,
    )
}

fn civil_from_days(mut z: i64) -> (i32, u32, u32) {
    z += 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year as i32, month as u32, day as u32)
}

fn selftest_prefix(now: SystemTime) -> String {
    format!("albumen-selftest/{}", iso8601_basic(now))
}

fn jpeg_bytes() -> Vec<u8> {
    b"\xff\xd8\xff\xdb synthetic-albumen-selftest-jpeg\xff\xd9".to_vec()
}

fn heic_bytes() -> Vec<u8> {
    b"\0\0\0\x18ftypheic\0\0\0\0heicmif1synthetic-heic".to_vec()
}

fn raw_bytes() -> Vec<u8> {
    b"II*\0synthetic-raw-not-a-photograph".to_vec()
}

fn video_bytes() -> Vec<u8> {
    b"\0\0\0\x18ftypqt  \0\0\0\0synthetic-video".to_vec()
}

fn xmp_bytes() -> Vec<u8> {
    b"<?xpacket begin=\"\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
      <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
       <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
        <rdf:Description xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
         <dc:description>synthetic albumen self-test sidecar</dc:description>\n\
        </rdf:Description>\n\
       </rdf:RDF>\n\
      </x:xmpmeta>\n\
      <?xpacket end=\"w\"?>\n"
        .to_vec()
}

fn duplicate_bytes() -> Vec<u8> {
    b"\xff\xd8\xff\xdb synthetic-albumen-selftest-duplicate\xff\xd9".to_vec()
}

fn unicode_name() -> String {
    "café-照片.JPG".to_string()
}

fn long_name() -> String {
    format!("{}.jpg", "n".repeat(200))
}

fn source_mtime() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(SOURCE_MTIME)
}

fn stamp_mtime(path: &Path, mtime: SystemTime) -> Result<(), String> {
    let file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|err| err.to_string())?;
    file.set_times(FileTimes::new().set_modified(mtime))
        .map_err(|err| err.to_string())?;
    Ok(())
}

fn finish_fixture(path: PathBuf, kind: &'static str, mtime: SystemTime) -> Result<Fixture, String> {
    stamp_mtime(&path, mtime)?;
    let stored = fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .map_err(|err| err.to_string())?;
    if stored != mtime {
        return Err(format!(
            "the source filesystem changed the mtime of {}",
            path.display()
        ));
    }
    let sha256 = sha256_hex(&path).map_err(|err| err.to_string())?;
    let len = fs::metadata(&path).map_err(|err| err.to_string())?.len();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("fixture name is not utf-8: {}", path.display()))?
        .to_string();
    Ok(Fixture {
        name,
        path,
        kind,
        sha256,
        len,
        mtime: stored,
    })
}

fn write_bytes(
    dir: &Path,
    name: &str,
    kind: &'static str,
    bytes: &[u8],
    mtime: SystemTime,
) -> Result<Fixture, String> {
    let path = dir.join(name);
    fs::write(&path, bytes).map_err(|err| err.to_string())?;
    finish_fixture(path, kind, mtime)
}

fn write_large(dir: &Path, mtime: SystemTime) -> Result<Fixture, String> {
    let path = dir.join("STREAM_1GB.bin");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|err| err.to_string())?;
    file.set_len(LARGE_BYTES).map_err(|err| err.to_string())?;
    file.write_all(b"albumen-selftest-head")
        .map_err(|err| err.to_string())?;
    let tail = b"albumen-selftest";
    file.seek(SeekFrom::End(-(tail.len() as i64)))
        .map_err(|err| err.to_string())?;
    file.write_all(tail).map_err(|err| err.to_string())?;
    file.sync_all().map_err(|err| err.to_string())?;
    drop(file);
    finish_fixture(path, "1 GiB stream", mtime)
}

fn build_fixtures(dir: &Path) -> Result<Vec<Fixture>, String> {
    let mtime = source_mtime();
    let mut fixtures = vec![
        write_bytes(dir, "IMG_0001.JPG", "jpeg", &jpeg_bytes(), mtime)?,
        write_bytes(dir, "IMG_0001.JPG.xmp", "xmp sidecar", &xmp_bytes(), mtime)?,
        write_bytes(dir, "IMG_0002.HEIC", "heic", &heic_bytes(), mtime)?,
        write_bytes(dir, "IMG_0003.CR2", "raw", &raw_bytes(), mtime)?,
        write_bytes(dir, "CLIP_0001.MOV", "video", &video_bytes(), mtime)?,
        write_bytes(dir, &unicode_name(), "unicode name", &jpeg_bytes(), mtime)?,
        write_bytes(dir, &long_name(), "long name", &jpeg_bytes(), mtime)?,
        write_bytes(dir, "DUP_A.JPG", "duplicate", &duplicate_bytes(), mtime)?,
        write_bytes(dir, "DUP_B.JPG", "duplicate", &duplicate_bytes(), mtime)?,
    ];
    match env_value("ALBUMEN_TEST_LARGE") {
        EnvValue::Set(value) if value == "1" => fixtures.push(write_large(dir, mtime)?),
        EnvValue::Empty => {
            return Err(
                "ALBUMEN_TEST_LARGE is empty; set it to 1 to include the 1 GiB stream".to_string(),
            );
        }
        _ => {}
    }
    Ok(fixtures)
}

fn failed(mut lines: Vec<String>, message: String) -> Result<String, String> {
    lines.push("result: failed".to_string());
    lines.push(message);
    Err(lines.join("\n"))
}

fn exercise<P, R>(
    header: Vec<String>,
    fixtures: &[Fixture],
    mut place: P,
    mut read_back: R,
) -> Result<String, String>
where
    P: FnMut(&Path, &str) -> Result<Placed, String>,
    R: FnMut(&Fixture) -> Result<(), String>,
{
    let mut lines = header;
    if fixtures.is_empty() {
        return failed(lines, "no fixtures were built".to_string());
    }

    for fixture in fixtures {
        let placed = match place(&fixture.path, &fixture.name) {
            Ok(placed) => placed,
            Err(err) => {
                return failed(lines, format!("copy {} failed: {err}", fixture.name));
            }
        };
        if !placed.copied {
            return failed(
                lines,
                format!(
                    "{} was already stored under a new prefix; the prefix is shared with an earlier run",
                    fixture.name
                ),
            );
        }
        if placed.object.sha256 != fixture.sha256 || placed.object.byte_len != fixture.len {
            return failed(
                lines,
                format!(
                    "copy {} reported sha256 {} ({} bytes), source is {} ({} bytes)",
                    fixture.name,
                    placed.object.sha256,
                    placed.object.byte_len,
                    fixture.sha256,
                    fixture.len
                ),
            );
        }
        if let Err(err) = read_back(fixture) {
            return failed(lines, format!("read-back {} failed: {err}", fixture.name));
        }
        let mtime_ns = fixture
            .mtime
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_nanos())
            .unwrap_or(0);
        lines.push(format!(
            "copied {} ({}) sha256={} bytes={} mtime_ns={mtime_ns} preserved",
            fixture.name, fixture.kind, fixture.sha256, fixture.len
        ));
    }

    let dup_a = fixtures.iter().find(|fixture| fixture.name == "DUP_A.JPG");
    let dup_b = fixtures.iter().find(|fixture| fixture.name == "DUP_B.JPG");
    match (dup_a, dup_b) {
        (Some(left), Some(right)) if left.sha256 == right.sha256 && left.len == right.len => {
            lines.push(format!(
                "duplicate pair DUP_A.JPG and DUP_B.JPG share sha256 {}",
                left.sha256
            ));
        }
        _ => {
            return failed(
                lines,
                "duplicate pair was not stored as two names for one byte string".to_string(),
            );
        }
    }

    let original = fixtures
        .iter()
        .find(|fixture| fixture.name == "IMG_0001.JPG")
        .ok_or_else(|| "IMG_0001.JPG was not in the fixture set".to_string())?;
    let replacement_dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let replacement = replacement_dir.path().join("IMG_0001.JPG");
    fs::write(
        &replacement,
        b"\xff\xd8\xff\xdb synthetic-albumen-selftest-jpeg-replaced\xff\xd9",
    )
    .map_err(|err| err.to_string())?;
    stamp_mtime(&replacement, source_mtime())?;
    match place(&replacement, "IMG_0001.JPG") {
        Err(err) if err.contains("refusing to overwrite") => {
            lines.push("overwrite IMG_0001.JPG: refused; the stored sha256 stays".to_string());
        }
        Ok(_) => {
            return failed(lines, "overwrite of IMG_0001.JPG was stored".to_string());
        }
        Err(err) => {
            return failed(
                lines,
                format!("overwrite of IMG_0001.JPG returned an unexpected error: {err}"),
            );
        }
    }
    if let Err(err) = read_back(original) {
        return failed(
            lines,
            format!("stored IMG_0001.JPG changed after a refused overwrite: {err}"),
        );
    }

    for fixture in fixtures {
        let placed = match place(&fixture.path, &fixture.name) {
            Ok(placed) => placed,
            Err(err) => {
                return failed(lines, format!("re-run {} failed: {err}", fixture.name));
            }
        };
        if placed.copied {
            return failed(lines, format!("re-run wrote {} again", fixture.name));
        }
        if placed.object.sha256 != fixture.sha256 || placed.object.byte_len != fixture.len {
            return failed(
                lines,
                format!("re-run hash for {} differs from the source", fixture.name),
            );
        }
        lines.push(format!("re-run {}: skipped", fixture.name));
    }

    lines.push(format!(
        "result: passed ({} files, stored objects stay in place)",
        fixtures.len()
    ));
    Ok(lines.join("\n"))
}

fn check_share_root(path: &Path) -> Result<(), String> {
    if path == Path::new("/") || path.as_os_str().is_empty() {
        return Err(
            "ALBUMEN_TEST_SMB_PATH must be the mounted share, not the filesystem root".to_string(),
        );
    }
    if !path.is_dir() {
        return Err(format!(
            "ALBUMEN_TEST_SMB_PATH is not a directory: {}",
            path.display()
        ));
    }
    Ok(())
}

fn run_filesystem(share: &Path) -> Result<String, String> {
    check_share_root(share)?;
    let prefix = selftest_prefix(SystemTime::now());
    let root = share.join(&prefix);
    let stage = tempfile::tempdir().map_err(|err| err.to_string())?;
    let fixtures = build_fixtures(stage.path())?;
    let tree = DirectoryTree::new(&root);
    let mut header = vec![
        "Albumen archive self-test".to_string(),
        "destination: filesystem".to_string(),
        format!("root: {}", share.display()),
        format!("prefix: {prefix}/"),
    ];
    if env_value("ALBUMEN_TEST_LARGE").is_set_to_one() {
        header.push("large stream: included".to_string());
    } else {
        header.push("large stream: not requested (set ALBUMEN_TEST_LARGE=1)".to_string());
    }
    exercise(
        header,
        &fixtures,
        |path, name| tree.place(path, name).map_err(|err| err.to_string()),
        |fixture| read_back_file(&root, fixture),
    )
}

fn read_back_file(root: &Path, fixture: &Fixture) -> Result<(), String> {
    let dest = root.join(&fixture.name);
    let actual = sha256_hex(&dest).map_err(|err| err.to_string())?;
    if actual != fixture.sha256 {
        return Err(format!("sha256 {actual}, source {}", fixture.sha256));
    }
    let meta = fs::metadata(&dest).map_err(|err| err.to_string())?;
    if meta.len() != fixture.len {
        return Err(format!("length {}, source {}", meta.len(), fixture.len));
    }
    let modified = meta.modified().map_err(|err| err.to_string())?;
    if modified != fixture.mtime {
        return Err(format!("mtime {modified:?}, source {:?}", fixture.mtime));
    }
    Ok(())
}

fn run_s3() -> Result<String, String> {
    let endpoint = require_s3("ALBUMEN_TEST_S3_ENDPOINT")?;
    let bucket = require_s3("ALBUMEN_TEST_S3_BUCKET")?;
    let access = require_s3("ALBUMEN_TEST_S3_ACCESS_KEY")?;
    let secret = require_s3("ALBUMEN_TEST_S3_SECRET_KEY")?;
    let region = match env_value("ALBUMEN_TEST_S3_REGION") {
        EnvValue::Set(value) => value,
        _ => "us-east-1".to_string(),
    };
    let prefix = selftest_prefix(SystemTime::now());
    let config = S3Config {
        endpoint: endpoint.clone(),
        bucket: bucket.clone(),
        region,
        access_key: access.clone(),
        secret_key: secret.clone(),
        prefix: prefix.clone(),
        path_style: albumen_ingest::path_style_from_env().map_err(|err| err.to_string())?,
    };
    let store = S3Store::connect(config).map_err(|err| {
        format!(
            "Albumen archive self-test\ndestination: S3\nendpoint: {}\nbucket: {bucket}\nprefix: {prefix}/\nresult: failed\nconnect failed: {}",
            public_endpoint(&endpoint, &access, &secret),
            show_store_err(&err, &access, &secret)
        )
    })?;
    let stage = tempfile::tempdir().map_err(|err| err.to_string())?;
    let fixtures =
        build_fixtures(stage.path()).map_err(|err| redact_error(&err, &access, &secret))?;
    let shown_endpoint = public_endpoint(&endpoint, &access, &secret);
    let mut header = vec![
        "Albumen archive self-test".to_string(),
        "destination: S3".to_string(),
        format!("endpoint: {shown_endpoint}"),
        format!("bucket: {bucket}"),
        format!("prefix: {prefix}/"),
        "addressing: path-style".to_string(),
    ];
    if env_value("ALBUMEN_TEST_LARGE").is_set_to_one() {
        header.push("large stream: included".to_string());
    } else {
        header.push("large stream: not requested (set ALBUMEN_TEST_LARGE=1)".to_string());
    }
    exercise(
        header,
        &fixtures,
        |path, name| {
            store
                .place(path, name)
                .map_err(|err| show_store_err(&err, &access, &secret))
        },
        |fixture| read_back_s3(&store, fixture, &access, &secret),
    )
}

fn read_back_s3(
    store: &S3Store,
    fixture: &Fixture,
    access: &str,
    secret: &str,
) -> Result<(), String> {
    let restored = tempfile::tempdir().map_err(|err| err.to_string())?;
    let record = store
        .get_verified(&fixture.name, restored.path())
        .map_err(|err| show_store_err(&err, access, secret))?;
    if record.sha256 != fixture.sha256 {
        return Err(format!(
            "sha256 {}, source {}",
            record.sha256, fixture.sha256
        ));
    }
    if record.byte_len != fixture.len {
        return Err(format!(
            "length {}, source {}",
            record.byte_len, fixture.len
        ));
    }
    if record.mtime != fixture.mtime {
        return Err(format!(
            "metadata mtime {:?}, source {:?}",
            record.mtime, fixture.mtime
        ));
    }
    let on_disk =
        sha256_hex(&restored.path().join(&fixture.name)).map_err(|err| err.to_string())?;
    if on_disk != fixture.sha256 {
        return Err(format!(
            "restored bytes hash {on_disk}, source {}",
            fixture.sha256
        ));
    }
    Ok(())
}

fn require_s3(name: &str) -> Result<String, String> {
    match env_value(name) {
        EnvValue::Set(value) => Ok(value),
        EnvValue::Empty => Err(format!("{name} is empty")),
        EnvValue::Absent => Err(format!("{name} is not set")),
    }
}

impl EnvValue {
    fn is_set_to_one(&self) -> bool {
        matches!(self, Self::Set(value) if value == "1")
    }
}

fn s3_any_present() -> bool {
    [
        "ALBUMEN_TEST_S3_ENDPOINT",
        "ALBUMEN_TEST_S3_BUCKET",
        "ALBUMEN_TEST_S3_ACCESS_KEY",
        "ALBUMEN_TEST_S3_SECRET_KEY",
    ]
    .into_iter()
    .any(|name| !matches!(env_value(name), EnvValue::Absent))
}

fn publish(result: Result<String, String>) {
    match result {
        Ok(report) => println!("{report}"),
        Err(report) => panic!("archive self-test failed\n{report}"),
    }
}

#[test]
fn filesystem_archive_selftest_when_a_share_is_configured() {
    match env_value("ALBUMEN_TEST_SMB_PATH") {
        EnvValue::Absent => {
            eprintln!("skipping filesystem archive self-test: ALBUMEN_TEST_SMB_PATH is not set");
        }
        EnvValue::Empty => panic!("ALBUMEN_TEST_SMB_PATH is empty"),
        EnvValue::Set(path) => publish(run_filesystem(Path::new(&path))),
    }
}

#[test]
fn s3_archive_selftest_when_configured() {
    if !s3_any_present() {
        eprintln!(
            "skipping S3 archive self-test: ALBUMEN_TEST_S3_ENDPOINT, ALBUMEN_TEST_S3_BUCKET, ALBUMEN_TEST_S3_ACCESS_KEY, and ALBUMEN_TEST_S3_SECRET_KEY are not set"
        );
        return;
    }
    publish(run_s3());
}

#[test]
fn prefix_uses_iso8601_basic_utc() {
    let stamp = iso8601_basic(UNIX_EPOCH + Duration::from_secs(SOURCE_MTIME));
    assert_eq!(stamp, "20231114T221320.000000000Z");
    let prefix = selftest_prefix(UNIX_EPOCH + Duration::from_secs(SOURCE_MTIME));
    assert_eq!(prefix, "albumen-selftest/20231114T221320.000000000Z");
    assert!(!prefix.contains(':'));
}

#[test]
fn synthetic_fixtures_carry_type_markers_and_no_real_photo() {
    let jpeg = jpeg_bytes();
    assert!(jpeg.starts_with(&[0xff, 0xd8, 0xff]));
    assert!(jpeg.windows(9).any(|window| window == b"synthetic"));
    let heic = heic_bytes();
    assert!(heic.windows(4).any(|window| window == b"ftyp"));
    assert!(heic.windows(4).any(|window| window == b"heic"));
    let raw = raw_bytes();
    assert!(raw.starts_with(b"II*\0"));
    let video = video_bytes();
    assert!(video.windows(4).any(|window| window == b"ftyp"));
    let xmp = xmp_bytes();
    assert!(
        xmp.windows(8).any(|window| window == b"<x:xmpme")
            || std::str::from_utf8(&xmp).unwrap().contains("x:xmpmeta")
    );
    let xmp_text = std::str::from_utf8(&xmp).unwrap();
    assert!(xmp_text.contains("synthetic albumen self-test sidecar"));
    assert!(!xmp_text.to_ascii_lowercase().contains("gps"));
    assert_eq!(duplicate_bytes(), duplicate_bytes());
    assert_ne!(jpeg, duplicate_bytes());
    let unicode = unicode_name();
    assert!(!unicode.is_ascii());
    assert!(!unicode.contains('/'));
    let long = long_name();
    assert!(long.len() > 180 && long.len() < 255, "{}", long.len());
    assert!(long.is_ascii());
    assert_eq!(LARGE_BYTES, 1024 * 1024 * 1024);
}

#[test]
fn shown_errors_omit_credentials() {
    let shown = redact_error(
        "storage put failed: access-value-12345678 secret-value-12345678",
        "access-value-12345678",
        "secret-value-12345678",
    );
    assert!(!shown.contains("access-value-12345678"), "{shown}");
    assert!(!shown.contains("secret-value-12345678"), "{shown}");
    assert!(shown.contains("<redacted>"), "{shown}");
    assert_eq!(
        public_endpoint(
            "http://access-value-12345678:secret-value-12345678@127.0.0.1:9000",
            "access-value-12345678",
            "secret-value-12345678"
        ),
        "<redacted>"
    );
}

#[test]
fn harness_leaves_destination_objects_in_place() {
    let src = include_str!("archive_selftest.rs");
    for kind in ["file", "dir", "dir_all", "placed"] {
        let needle = format!("remove_{kind}");
        assert!(!src.contains(&needle), "{needle} is in the harness");
    }
    let call = format!(".{}(", "delete");
    assert!(!src.contains(&call), "{call} is in the harness");
}
