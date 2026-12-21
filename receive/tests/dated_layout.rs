// SPDX-License-Identifier: Apache-2.0

//! Received originals land in `YYYY/YYYY-MM-DD/` from the embedded capture
//! day, or in `_undated/` when that day is missing. Bytes stay bit-exact.
//! A colliding name never overwrites an existing original. An identical
//! retry is idempotent.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use albumen_ingest::sha256_hex;
use base64::Engine;

const PASSWORD: &str = "dated-layout-password";

struct Running {
    child: Child,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn dated_jpeg_lands_in_year_day_folder_bit_exact() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let library = tmp.path().join("library");
    fs::create_dir_all(&home).unwrap();
    let jpeg = dated_jpeg(tmp.path(), "IMG_0200.JPG", "2020:05:20 12:00:00");
    let source = tmp.path().join("IMG_0200.JPG");
    fs::write(&source, &jpeg).unwrap();
    let sha = sha256_hex(&source).unwrap();

    let port = free_port();
    let _running = start(&library, &home, port);
    wait_for_health(port);
    let response = put(port, "/IMG_0200.JPG", &jpeg);
    assert!(response.starts_with("HTTP/1.1 201"), "{response}");
    assert_eq!(
        header(&response, "X-Albumen-Sha256").as_deref(),
        Some(sha.as_str())
    );

    let stored = library.join("2020/2020-05-20/IMG_0200.JPG");
    assert_eq!(fs::read(&stored).unwrap(), jpeg);
    assert_eq!(sha256_hex(&stored).unwrap(), sha);
    assert_eq!(fs::read(&source).unwrap(), jpeg);
    assert_photo_folder_clean(stored.parent().unwrap());
}

#[test]
fn undated_file_lands_in_undated_folder_bit_exact() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let library = tmp.path().join("library");
    fs::create_dir_all(&home).unwrap();
    let bytes = b"synthetic-undated-original";
    let sha = hash_bytes(bytes);

    let port = free_port();
    let _running = start(&library, &home, port);
    wait_for_health(port);
    let response = put(port, "/NOTE.TXT", bytes);
    assert!(response.starts_with("HTTP/1.1 201"), "{response}");

    let stored = library.join("_undated/NOTE.TXT");
    assert_eq!(fs::read(&stored).unwrap(), bytes);
    assert_eq!(sha256_hex(&stored).unwrap(), sha);
    assert_photo_folder_clean(stored.parent().unwrap());
}

#[test]
fn colliding_name_keeps_the_existing_original() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let library = tmp.path().join("library");
    fs::create_dir_all(&home).unwrap();
    let first = dated_jpeg(tmp.path(), "first.jpg", "2020:05:20 12:00:00");
    let second = dated_jpeg(tmp.path(), "second.jpg", "2020:05:20 13:00:00");
    assert_ne!(first, second);

    let port = free_port();
    let _running = start(&library, &home, port);
    wait_for_health(port);
    let created = put(port, "/IMG_0201.JPG", &first);
    assert!(created.starts_with("HTTP/1.1 201"), "{created}");
    let kept = fs::read(library.join("2020/2020-05-20/IMG_0201.JPG")).unwrap();
    let other = put(port, "/IMG_0201.JPG", &second);
    assert!(other.starts_with("HTTP/1.1 201"), "{other}");
    assert_eq!(
        fs::read(library.join("2020/2020-05-20/IMG_0201.JPG")).unwrap(),
        kept
    );
    assert_eq!(
        fs::read(library.join("2020/2020-05-20/IMG_0201__2.JPG")).unwrap(),
        second
    );
}

#[test]
fn identical_retry_is_idempotent() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let library = tmp.path().join("library");
    fs::create_dir_all(&home).unwrap();
    let jpeg = dated_jpeg(tmp.path(), "IMG_0202.JPG", "2021:06:15 08:09:10");
    let sha = hash_bytes(&jpeg);

    let port = free_port();
    let _running = start(&library, &home, port);
    wait_for_health(port);
    let created = put(port, "/IMG_0202.JPG", &jpeg);
    assert!(created.starts_with("HTTP/1.1 201"), "{created}");
    let stored = library.join("2021/2021-06-15/IMG_0202.JPG");
    let before = fs::read(&stored).unwrap();
    let again = put(port, "/IMG_0202.JPG", &jpeg);
    assert!(again.starts_with("HTTP/1.1 409"), "{again}");
    assert_eq!(
        header(&again, "X-Albumen-Sha256").as_deref(),
        Some(sha.as_str())
    );
    assert_eq!(fs::read(&stored).unwrap(), before);
    assert!(!library.join("2021/2021-06-15/IMG_0202__2.JPG").exists());
}

fn start(library: &Path, home: &Path, port: u16) -> Running {
    let child = Command::new(env!("CARGO_BIN_EXE_albumen-receive"))
        .env("ALBUMEN_HOME", home)
        .env("ALBUMEN_RECEIVE_PASSWORD", PASSWORD)
        .args([
            "--to",
            library.to_str().unwrap(),
            "--user",
            "camera",
            "--webdav",
            &format!("127.0.0.1:{port}"),
            "--apply",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start albumen-receive");
    Running { child }
}

fn dated_jpeg(scratch: &Path, name: &str, when: &str) -> Vec<u8> {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/jpeg-gps/IMG_0001.jpg");
    let path = scratch.join(name);
    fs::copy(&fixture, &path).unwrap();
    let status = Command::new("exiftool")
        .args([
            "-overwrite_original",
            &format!("-DateTimeOriginal={when}"),
            &format!("-CreateDate={when}"),
        ])
        .arg(&path)
        .status()
        .expect("exiftool");
    assert!(status.success(), "exiftool failed for {name}");
    fs::read(path).unwrap()
}

fn put(port: u16, path: &str, body: &[u8]) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let token = base64::engine::general_purpose::STANDARD.encode(format!("camera:{PASSWORD}"));
    let request = format!(
        "PUT {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    String::from_utf8_lossy(&response).into_owned()
}

fn header(response: &str, name: &str) -> Option<String> {
    response.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name)
            .then(|| value.trim().to_string())
    })
}

fn hash_bytes(bytes: &[u8]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("blob");
    fs::write(&path, bytes).unwrap();
    sha256_hex(&path).unwrap()
}

fn assert_photo_folder_clean(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.ends_with(".albumen.json") && !name.ends_with(".albumen-tombstone"),
            "{name} cluttered the photo folder"
        );
    }
}

fn wait_for_health(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if health_ok(port) {
            return;
        }
        if Instant::now() >= deadline {
            panic!("health check did not succeed");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn health_ok(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut raw = String::new();
    stream.read_to_string(&mut raw).is_ok() && raw.starts_with("HTTP/1.1 200")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}
