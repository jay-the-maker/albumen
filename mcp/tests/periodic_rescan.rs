// SPDX-License-Identifier: Apache-2.0

//! The real LAN server discovers new photos while it keeps running.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use albumen_mcp::library_scan::ScanLock;
use serde_json::{json, Value};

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

fn write_photo(path: &std::path::Path, shade: u8) {
    let image = image::RgbImage::from_pixel(8, 8, image::Rgb([shade, 80, 120]));
    image
        .save_with_format(path, image::ImageFormat::Jpeg)
        .unwrap();
}

impl Server {
    fn start(interval: &str, initial_catalog: bool) -> Self {
        Self::start_with(interval, initial_catalog, None)
    }

    fn start_with(interval: &str, initial_catalog: bool, watch: Option<&str>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let home = temp.path().join("data");
        fs::create_dir(&library).unwrap();
        fs::create_dir(&home).unwrap();
        write_photo(&library.join("first.jpg"), 10);
        if initial_catalog {
            let mut scan = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
                .arg("--library")
                .arg(&library)
                .arg("--scan-stream")
                .env("ALBUMEN_HOME", &home)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                if let Some(status) = scan.try_wait().unwrap() {
                    assert!(status.success());
                    break;
                }
                if Instant::now() > deadline {
                    let _ = scan.kill();
                    let _ = scan.wait();
                    panic!("initial scan did not finish");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(home
                .join("catalog")
                .join(albumen_mcp::library_scan::library_key(&library))
                .join("photos.jsonl")
                .is_file());
        }
        let child = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
            .arg("--library")
            .arg(&library)
            .arg("--serve-lan")
            .env("ALBUMEN_HOME", &home)
            .env("ALBUMEN_RESCAN_SECS", interval)
            .env("ALBUMEN_WATCH", watch.unwrap_or("1"))
            .env("ALBUMEN_MEDIA_PASS", "1")
            .env("ALBUMEN_FINGERPRINT", "0")
            .env("ALBUMEN_PREVIEWS", "0")
            .env("ALBUMEN_GEO_BACKFILL", "0")
            .env("ALBUMEN_NO_OPEN", "1")
            .env("ALBUMEN_LAN_ADVERTISE", "127.0.0.1")
            .env_remove("ALBUMEN_LAN_STAY_OPEN")
            .env_remove("ALBUMEN_LAN_PORT")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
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
        let deadline = Instant::now() + Duration::from_secs(15);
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
        server
    }

    fn get(&self, route: &str) -> String {
        request(self.port, "GET", route, &self.token, "")
    }

    fn wait_for(&mut self, route: &str, name: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let body = self.get(route);
            if body.contains(name) {
                return body;
            }
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "server exited before showing {name}"
            );
            assert!(
                Instant::now() < deadline,
                "{name} did not appear in {route}: {body}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn photo(&self, name: &str) -> Option<Value> {
        self.get("/v1/catalog")
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|row| row["path"].as_str() == Some(name))
    }

    fn wait_for_enriched(&mut self, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if self
                .photo(name)
                .is_some_and(|row| row["width"].as_u64() == Some(8))
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{name} was not enriched: {}",
                self.get("/v1/catalog")
            );
            assert!(self.child.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn new_photos_appear_without_restarting_the_lan_server() {
    let mut server = Server::start("1", true);
    server.wait_for_enriched("first.jpg");
    let first = fs::read(server.library.join("first.jpg")).unwrap();
    server.get("/v1/events?layout=1");
    let before: Value = serde_json::from_str(&server.get("/v1/library")).unwrap();
    assert_eq!(before["photo_count"], 1);

    fs::create_dir(server.library.join("new-roll")).unwrap();
    write_photo(&server.library.join("new-roll/second.jpg"), 20);
    server.wait_for("/v1/catalog", "new-roll/second.jpg");
    server.wait_for_enriched("new-roll/second.jpg");

    let layout: Value = serde_json::from_str(&server.get("/v1/events?layout=1")).unwrap();
    let count: u64 = layout["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["count"].as_u64().unwrap())
        .sum();
    assert_eq!(count, 2, "{layout}");
    server.wait_for("/v1/photos?scope=all", "new-roll/second.jpg");
    let info: Value = serde_json::from_str(&server.get("/v1/library")).unwrap();
    assert_eq!(info["photo_count"], 2);

    assert_eq!(fs::read(server.library.join("first.jpg")).unwrap(), first);
    let mut entries: Vec<String> = fs::read_dir(&server.library)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, ["first.jpg", "new-roll"]);

    drop(server.child.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < deadline, "server did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn server_without_a_catalog_builds_one_and_skips_busy_cycles() {
    let mut server = Server::start("1", false);
    server.wait_for_enriched("first.jpg");

    let lock = loop {
        match ScanLock::try_acquire(&server.home) {
            Ok(lock) => break lock,
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    write_photo(&server.library.join("later.jpg"), 30);
    std::thread::sleep(Duration::from_millis(2500));
    assert!(
        server.photo("later.jpg").is_none(),
        "a busy scan lock must skip the automatic cycle"
    );
    drop(lock);
    server.wait_for("/v1/catalog", "later.jpg");
    server.wait_for_enriched("later.jpg");
}

#[test]
fn zero_disables_automatic_rescans() {
    let mut server = Server::start_with("0", true, Some("0"));
    server.wait_for_enriched("first.jpg");
    write_photo(&server.library.join("later.jpg"), 30);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(server.photo("later.jpg").is_none());
    drop(server.child.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "server did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
}
