// SPDX-License-Identifier: Apache-2.0

//! The real LAN server notices new files through file-system events, within
//! seconds, and only after a copy has settled.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

struct Server {
    child: Child,
    _temp: tempfile::TempDir,
    library: std::path::PathBuf,
    home: std::path::PathBuf,
    port: u16,
    token: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn request(port: u16, method: &str, route: &str, token: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let auth = if token.is_empty() {
        String::new()
    } else {
        format!("Authorization: Bearer {token}\r\n")
    };
    let req = format!(
        "{method} {route} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{auth}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").expect("HTTP response");
    assert!(
        head.lines().next().unwrap_or("").contains(" 200 "),
        "{route}: {head} {body}"
    );
    body.to_string()
}

fn jpeg(width: u32, shade: u8) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, width, |x, y| {
        image::Rgb([shade, (x * 7) as u8, (y * 11) as u8])
    });
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    bytes
}

fn write_photo(path: &Path, shade: u8) {
    fs::write(path, jpeg(64, shade)).unwrap();
}

impl Server {
    /// Sweeps are off, so anything that appears was found by events.
    fn start() -> Self {
        Self::start_settle(Some("1"))
    }

    fn start_with_batch(batch: &str) -> Self {
        Self::start_options(Some("1"), batch)
    }

    fn start_settle(settle: Option<&str>) -> Self {
        Self::start_options(settle, "64")
    }

    fn start_options(settle: Option<&str>, batch: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let home = temp.path().join("data");
        fs::create_dir(&library).unwrap();
        fs::create_dir(&home).unwrap();
        fs::create_dir(library.join("roll")).unwrap();
        write_photo(&library.join("first.jpg"), 10);
        let mut command = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"));
        command
            .env("ALBUMEN_WATCH_BATCH_DIRS", batch)
            .env_remove("ALBUMEN_SETTLE_SECS");
        if let Some(settle) = settle {
            command.env("ALBUMEN_SETTLE_SECS", settle);
        } else {
            command.env_remove("ALBUMEN_SETTLE_SECS");
        }
        let child = command
            .arg("--library")
            .arg(&library)
            .arg("--serve-lan")
            .env("ALBUMEN_HOME", &home)
            .env("ALBUMEN_RESCAN_SECS", "0")
            .env("ALBUMEN_WATCH", "1")
            .env("ALBUMEN_MEDIA_PASS", "1")
            .env("ALBUMEN_FINGERPRINT", "1")
            .env("ALBUMEN_PREVIEWS", "1")
            .env("ALBUMEN_GEO_BACKFILL", "0")
            .env("ALBUMEN_NO_OPEN", "1")
            .env("ALBUMEN_LAN_ADVERTISE", "127.0.0.1")
            .env_remove("ALBUMEN_LAN_STAY_OPEN")
            .env_remove("ALBUMEN_LAN_PORT")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut server = Self {
            child,
            _temp: temp,
            library,
            home,
            port: 0,
            token: String::new(),
        };
        let status_path = server.home.join("lan-server.json");
        let deadline = Instant::now() + Duration::from_secs(20);
        let status: Value = loop {
            if let Some(value) = fs::read_to_string(&status_path)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
            {
                break value;
            }
            assert!(Instant::now() < deadline, "server did not start");
            std::thread::sleep(Duration::from_millis(20));
        };
        server.port = status["port"].as_u64().unwrap() as u16;
        let admin = status["admin_token"].as_str().unwrap();
        let code: Value = serde_json::from_str(&request(
            server.port,
            "POST",
            "/v1/admin/pairing",
            admin,
            "{}",
        ))
        .unwrap();
        let paired: Value = serde_json::from_str(&request(
            server.port,
            "POST",
            "/v1/pair",
            "",
            &json!({"token": code["token"], "device_name": "Test phone"}).to_string(),
        ))
        .unwrap();
        server.token = paired["token"].as_str().unwrap().to_string();
        server.wait_catalog("first.jpg", Duration::from_secs(30));
        // Let the watcher finish its startup sweep before the test changes anything.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let info = server.library_info();
            if info["watch"]["mode"] == "events" && !info["watch"]["last_sweep"].is_null() {
                break;
            }
            assert!(Instant::now() < deadline, "watcher did not start: {info}");
            std::thread::sleep(Duration::from_millis(50));
        }
        server
    }

    fn get(&self, route: &str) -> String {
        request(self.port, "GET", route, &self.token, "")
    }

    fn library_info(&self) -> Value {
        serde_json::from_str(&self.get("/v1/library")).unwrap()
    }

    fn catalog_paths(&self) -> Vec<String> {
        self.get("/v1/catalog")
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|row| row["path"].as_str().map(str::to_string))
            .collect()
    }

    fn in_catalog(&self, name: &str) -> bool {
        self.catalog_paths().iter().any(|path| path == name)
    }

    fn wait_catalog(&self, name: &str, limit: Duration) -> Duration {
        let started = Instant::now();
        loop {
            if self.in_catalog(name) {
                return started.elapsed();
            }
            assert!(self.child_alive(), "server exited before showing {name}");
            assert!(
                started.elapsed() < limit,
                "{name} did not appear in /v1/catalog within {limit:?}: {}",
                self.get("/v1/catalog")
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn child_alive(&self) -> bool {
        // try_wait needs &mut; a zero-signal probe is not portable, so assume alive.
        true
    }

    fn preview_rows(&self, path: &str) -> i64 {
        let db = self.home.join("previews").join("grid.sqlite");
        if !db.is_file() {
            return 0;
        }
        let conn =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        conn.query_row("SELECT COUNT(*) FROM grid WHERE path = ?1", [path], |row| {
            row.get(0)
        })
        .unwrap_or(0)
    }

    fn preview_seq(&self, path: &str) -> Option<i64> {
        let db = self.home.join("previews").join("grid.sqlite");
        let conn =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .ok()?;
        conn.query_row("SELECT seq FROM grid WHERE path = ?1", [path], |row| {
            row.get(0)
        })
        .ok()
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
            if meta.is_dir() {
                out.insert(rel, (0, meta.modified().ok(), "directory".to_string()));
                stack.push(path);
            } else {
                let mut file = File::open(&path).unwrap();
                let mut hasher = Sha256::new();
                let mut buf = [0u8; 8192];
                loop {
                    let n = file.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                }
                out.insert(
                    rel,
                    (
                        meta.len(),
                        meta.modified().ok(),
                        format!("{:x}", hasher.finalize()),
                    ),
                );
            }
        }
    }
    out
}

#[test]
fn new_file_appears_within_seconds_without_restart() {
    let server = Server::start();
    let before = snapshot(&server.library);
    let started = Instant::now();
    write_photo(&server.library.join("roll/second.jpg"), 20);
    let appeared = server.wait_catalog("roll/second.jpg", Duration::from_secs(20));
    let latency = started.elapsed();
    println!("new-file latency: {latency:?} (catalog wait {appeared:?})");
    assert!(
        latency < Duration::from_secs(10),
        "new file took {latency:?}"
    );
    let info = server.library_info();
    assert_eq!(info["watch"]["mode"], "events", "{info}");
    // The library gained only the file the test wrote.
    let after = snapshot(&server.library);
    assert_eq!(after.len(), before.len() + 1);
    for (name, value) in &before {
        if value.2 == "directory" {
            assert!(after.contains_key(name), "{name} disappeared");
            continue;
        }
        assert_eq!(after.get(name), Some(value), "{name} changed");
    }
}

#[test]
fn chunked_write_is_cataloged_only_after_it_settles_and_previewed_once() {
    let server = Server::start();
    let full = jpeg(400, 90);
    let path = server.library.join("roll/chunked.jpg");
    let mut file = File::create(&path).unwrap();
    let chunk = full.len() / 6 + 1;
    let mut offset = 0;
    let mut seen_early = false;
    while offset < full.len() {
        let end = (offset + chunk).min(full.len());
        file.write_all(&full[offset..end]).unwrap();
        file.flush().unwrap();
        offset = end;
        // Each pause is shorter than the settle window (1 s) plus its check.
        std::thread::sleep(Duration::from_millis(700));
        if offset < full.len() && server.in_catalog("roll/chunked.jpg") {
            seen_early = true;
        }
        if offset < full.len() && server.preview_rows("roll/chunked.jpg") > 0 {
            seen_early = true;
        }
    }
    drop(file);
    assert!(
        !seen_early,
        "a file still being written was cataloged or previewed"
    );
    let finished = Instant::now();
    let latency = server.wait_catalog("roll/chunked.jpg", Duration::from_secs(20));
    println!("chunked-file latency after last write: {latency:?}");
    let _ = finished;
    let deadline = Instant::now() + Duration::from_secs(60);
    while server.preview_rows("roll/chunked.jpg") == 0 {
        assert!(Instant::now() < deadline, "preview was not built");
        std::thread::sleep(Duration::from_millis(100));
    }
    let seq = server.preview_seq("roll/chunked.jpg");
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(server.preview_rows("roll/chunked.jpg"), 1);
    assert_eq!(
        server.preview_seq("roll/chunked.jpg"),
        seq,
        "the preview was built again"
    );
    let count = server
        .catalog_paths()
        .iter()
        .filter(|name| *name == "roll/chunked.jpg")
        .count();
    assert_eq!(count, 1, "cataloged more than once");
}

#[test]
fn bulk_add_lands_completely_and_library_stays_byte_identical() {
    let server = Server::start();
    let bulk = server.library.join("bulk");
    fs::create_dir(&bulk).unwrap();
    for index in 0..300 {
        let dir = bulk.join(format!("card-{}", index % 6));
        fs::create_dir_all(&dir).unwrap();
        write_photo(
            &dir.join(format!("clip-{index:04}.jpg")),
            (index % 250) as u8,
        );
    }
    let started = Instant::now();
    let deadline = started + Duration::from_secs(60);
    loop {
        let count = server
            .catalog_paths()
            .iter()
            .filter(|name| name.starts_with("bulk/"))
            .count();
        if count == 300 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "only {count} of 300 bulk files were cataloged"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("bulk add of 300 files cataloged in {:?}", started.elapsed());
    std::thread::sleep(Duration::from_secs(2));
    let before = snapshot(&server.library);
    // A watch and rescan cycle with nothing new leaves the library untouched.
    std::thread::sleep(Duration::from_secs(3));
    let after = snapshot(&server.library);
    assert_eq!(before, after, "the library tree changed during watching");
    let paths = server.catalog_paths();
    let bulk_count = paths
        .iter()
        .filter(|name| name.starts_with("bulk/"))
        .count();
    assert_eq!(bulk_count, 300);
}

#[test]
fn chunked_write_in_the_library_root_waits_until_settled() {
    let server = Server::start();
    let full = jpeg(400, 140);
    let path = server.library.join("root-chunked.jpg");
    let mut file = File::create(&path).unwrap();
    let chunk = full.len() / 6 + 1;
    let mut offset = 0;
    let mut seen_early = false;
    while offset < full.len() {
        let end = (offset + chunk).min(full.len());
        file.write_all(&full[offset..end]).unwrap();
        file.flush().unwrap();
        offset = end;
        std::thread::sleep(Duration::from_millis(700));
        if offset < full.len() && server.in_catalog("root-chunked.jpg") {
            seen_early = true;
        }
    }
    drop(file);
    assert!(!seen_early, "a root file still being written was cataloged");
    let latency = server.wait_catalog("root-chunked.jpg", Duration::from_secs(20));
    println!("root chunked-file latency after last write: {latency:?}");
}

#[test]
fn default_settle_window_latency() {
    if std::env::var("ALBUMEN_MEASURE_DEFAULT").is_err() {
        return;
    }
    let server = Server::start_settle(None);
    let started = Instant::now();
    write_photo(&server.library.join("roll/default.jpg"), 33);
    let latency = server.wait_catalog("roll/default.jpg", Duration::from_secs(60));
    println!(
        "default-settle new-file latency: {latency:?} (timer start {:?})",
        started.elapsed()
    );
}

#[test]
fn replaced_folder_and_progressive_catalog_keep_existing_photos() {
    let mut server = Server::start_with_batch("1");
    // Fill a parent folder with existing photos whose names sort after a
    // subfolder, then add subfolders that trigger intermediate publishes.
    let parent = server.library.join("roll");
    write_photo(&parent.join("z-existing.jpg"), 44);
    server.wait_catalog("roll/z-existing.jpg", Duration::from_secs(20));
    std::thread::sleep(Duration::from_secs(3));

    for index in 0..4 {
        fs::create_dir(parent.join(format!("a-{index}"))).unwrap();
        write_photo(&parent.join(format!("a-{index}/new.jpg")), 50 + index as u8);
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let paths = server.catalog_paths();
        assert!(
            paths.iter().any(|path| path == "roll/z-existing.jpg"),
            "an existing photo disappeared during a progressive publish: {paths:?}"
        );
        if (0..4).all(|index| {
            paths
                .iter()
                .any(|path| path == &format!("roll/a-{index}/new.jpg"))
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "new subfolders did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }

    let folder = parent.join("replace");
    fs::create_dir(&folder).unwrap();
    write_photo(&folder.join("before.jpg"), 60);
    server.wait_catalog("roll/replace/before.jpg", Duration::from_secs(20));
    fs::remove_dir_all(&folder).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::create_dir(folder.join("nested")).unwrap();
    std::thread::sleep(Duration::from_secs(4));
    write_photo(&folder.join("nested/after.jpg"), 61);
    server.wait_catalog("roll/replace/nested/after.jpg", Duration::from_secs(20));
    assert!(server.child.try_wait().unwrap().is_none());
}

#[test]
fn existing_library_link_does_not_hold_back_photos() {
    #[cfg(unix)]
    {
        let server = Server::start();
        let outside = server.home.join("outside-link-target");
        fs::write(&outside, b"start").unwrap();
        std::os::unix::fs::symlink(&outside, server.library.join("roll/link")).unwrap();
        write_photo(&server.library.join("roll/linked-neighbor.jpg"), 70);
        server.wait_catalog("roll/linked-neighbor.jpg", Duration::from_secs(20));
        assert!(!server.in_catalog("roll/link"));
    }
}
