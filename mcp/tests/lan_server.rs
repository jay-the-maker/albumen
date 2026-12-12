// SPDX-License-Identifier: Apache-2.0

//! The local library server pairs an iPhone, then serves the saved catalog,
//! thumbnails, and originals. The photo folder stays read-only.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use albumen_mcp::lan::{LanOptions, RunningLan};
use serde_json::{json, Value};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../fixtures/jpeg-gps/IMG_0001.jpg"
);

struct Fixture {
    library: tempfile::TempDir,
    home: tempfile::TempDir,
    server: RunningLan,
}

impl Fixture {
    fn boot(options: LanOptions) -> Self {
        let library = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let server = albumen_mcp::lan::start(library.path(), home.path(), options).unwrap();
        Self {
            library,
            home,
            server,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.shutdown();
    }
}

struct Reply {
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

fn connect(port: u16) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => {
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                return stream;
            }
            Err(err) if Instant::now() < deadline => {
                let _ = err;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("connect: {err}"),
        }
    }
}

fn exchange(port: u16, head: &str) -> Reply {
    let mut stream = connect(port);
    stream.write_all(head.as_bytes()).unwrap();
    read_reply(&mut stream)
}

fn request(port: u16, method: &str, path: &str, token: Option<&str>, body: &str) -> Reply {
    let auth = token
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    let length = if body.is_empty() && method == "GET" {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", body.len())
    };
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{auth}{length}\r\n{body}"
    );
    exchange(port, &head)
}

fn get(port: u16, path: &str, token: Option<&str>) -> Reply {
    request(port, "GET", path, token, "")
}

fn post(port: u16, path: &str, token: Option<&str>, body: &str) -> Reply {
    request(port, "POST", path, token, body)
}

fn read_reply(stream: &mut TcpStream) -> Reply {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        let n = stream.read(&mut tmp).unwrap_or(0);
        if n == 0 {
            break None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(end) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break Some(end);
        }
        assert!(buf.len() < 1024 * 1024, "headers too large");
    };
    let header_end = header_end.expect("response headers");
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut body = buf[header_end + 4..].to_vec();
    let status = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut content_type = String::new();
    let mut length = None;
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-type") {
            content_type = value.trim().to_string();
        } else if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().ok();
        }
    }
    if let Some(length) = length {
        while body.len() < length {
            let n = stream.read(&mut tmp).unwrap_or(0);
            if n == 0 {
                break;
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(length);
    }
    Reply {
        status,
        content_type,
        body,
    }
}

fn mint(fix: &Fixture) -> Value {
    let reply = post(
        fix.server.port,
        "/v1/admin/pairing",
        Some(&fix.server.admin_token),
        "{}",
    );
    assert_eq!(reply.status, 200, "{}", reply.text());
    let value = reply.json();
    assert!(!value["link"]
        .as_str()
        .unwrap()
        .contains(&fix.server.admin_token));
    value
}

fn pair_with(fix: &Fixture, code: &str) -> Reply {
    post(
        fix.server.port,
        "/v1/pair",
        None,
        &json!({"token": code, "device_name": "iPhone"}).to_string(),
    )
}

fn write_catalog(home: &Path, library: &Path, photos: &[(&str, &str, &str)]) -> Vec<u8> {
    let dir = home
        .join("catalog")
        .join(albumen_mcp::library_scan::library_key(library));
    fs::create_dir_all(&dir).unwrap();
    let header = json!({
        "v": 1,
        "library": albumen_mcp::library_scan::library_identity(library),
        "count": photos.len(),
    });
    let mut text = serde_json::to_string(&header).unwrap();
    text.push('\n');
    for (path, name, day) in photos {
        text.push_str(
            &serde_json::to_string(&json!({"path": path, "name": name, "day": day, "mtime": 1}))
                .unwrap(),
        );
        text.push('\n');
    }
    let bytes = text.into_bytes();
    fs::write(dir.join("photos.jsonl"), &bytes).unwrap();
    bytes
}

fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((path.display().to_string(), fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !root.exists() {
        return out;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
}

#[test]
fn pairing_is_single_use_and_a_bearer_can_be_revoked() {
    let fix = Fixture::boot(LanOptions::testing(vec!["198.51.100.8".parse().unwrap()]));
    let minted = mint(&fix);
    let code = minted["token"].as_str().unwrap();
    let link = minted["link"].as_str().unwrap();
    assert_eq!(
        link,
        albumen_mcp::lan::pairing_link(
            fix.library.path().file_name().unwrap().to_str().unwrap(),
            code,
            &[format!("http://198.51.100.8:{}", fix.server.port)]
        )
    );
    assert!(link.starts_with("albumen://pair?"));
    assert!(!minted["urls"]
        .as_array()
        .unwrap()
        .iter()
        .any(|url| url.as_str().unwrap().contains("127.0.0.1")));

    let paired = pair_with(&fix, code);
    assert_eq!(paired.status, 200, "{}", paired.text());
    let device_token = paired.json()["token"].as_str().unwrap().to_string();
    let device_id = paired.json()["device_id"].as_str().unwrap().to_string();
    assert_ne!(device_token, code);
    let again = pair_with(&fix, code);
    assert_eq!(again.status, 401, "{}", again.text());
    assert!(again.text().contains("already used"));

    let open = get(fix.server.port, "/v1/library", Some(&device_token));
    assert_eq!(open.status, 200, "{}", open.text());
    assert_eq!(open.json()["catalog_status"], "absent");
    assert_eq!(get(fix.server.port, "/v1/library", None).status, 401);
    assert_eq!(
        get(fix.server.port, "/v1/catalog", Some("not-the-token")).status,
        401
    );
    assert_eq!(
        get(fix.server.port, "/v1/media?path=../secret", None).status,
        401
    );

    let listed = get(
        fix.server.port,
        "/v1/admin/devices",
        Some(&fix.server.admin_token),
    );
    assert_eq!(listed.status, 200, "{}", listed.text());
    assert_eq!(listed.json()["devices"][0]["device_id"], device_id);
    assert_eq!(listed.json()["devices"][0]["name"], "iPhone");
    let stored = fs::read_to_string(fix.home.path().join("paired-devices.json")).unwrap();
    assert!(!stored.contains(&device_token), "{stored}");
    assert!(!stored.contains(code), "{stored}");
    assert!(stored.contains("token_hash"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(fix.home.path().join("paired-devices.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let status_mode = fs::metadata(fix.home.path().join("lan-server.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(status_mode, 0o600);
    }

    let removed = post(
        fix.server.port,
        "/v1/admin/revoke",
        Some(&fix.server.admin_token),
        &json!({"device_id": device_id}).to_string(),
    );
    assert_eq!(removed.status, 200, "{}", removed.text());
    assert_eq!(
        get(fix.server.port, "/v1/library", Some(&device_token)).status,
        401
    );
}

#[test]
fn an_expired_pairing_code_is_rejected() {
    let mut options = LanOptions::testing(vec![]);
    options.pair_ttl_secs = 0;
    let fix = Fixture::boot(options);
    let minted = mint(&fix);
    let reply = pair_with(&fix, minted["token"].as_str().unwrap());
    assert_eq!(reply.status, 401, "{}", reply.text());
    assert!(reply.text().contains("expired"));
}

#[test]
fn a_full_device_list_asks_the_mac_to_remove_one() {
    let mut options = LanOptions::testing(vec![]);
    options.max_devices = 1;
    let fix = Fixture::boot(options);
    let first = pair_with(&fix, mint(&fix)["token"].as_str().unwrap());
    assert_eq!(first.status, 200, "{}", first.text());
    let second = pair_with(&fix, mint(&fix)["token"].as_str().unwrap());
    assert_eq!(second.status, 403, "{}", second.text());
}

#[test]
fn the_catalog_is_served_without_opening_the_library() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    let expected = write_catalog(
        fix.home.path(),
        fix.library.path(),
        &[
            ("2020/a.jpg", "a.jpg", "2020-01-02"),
            ("2019/b.jpg", "b.jpg", "2019-05-01"),
        ],
    );
    let code = mint(&fix);
    let paired = pair_with(&fix, code["token"].as_str().unwrap());
    let token = paired.json()["token"].as_str().unwrap().to_string();

    #[cfg(unix)]
    let _restore = {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(fix.library.path())
            .unwrap()
            .permissions()
            .mode();
        let mut locked = fs::metadata(fix.library.path()).unwrap().permissions();
        locked.set_mode(0o0);
        fs::set_permissions(fix.library.path(), locked).unwrap();
        ModeRestore {
            path: fix.library.path().to_path_buf(),
            mode,
        }
    };

    let info = get(fix.server.port, "/v1/library", Some(&token));
    assert_eq!(info.status, 200, "{}", info.text());
    assert_eq!(info.json()["photo_count"], 2);
    assert_eq!(info.json()["catalog_status"], "ready");
    assert!(info.json()["catalog_updated"].is_string());
    let catalog = get(fix.server.port, "/v1/catalog", Some(&token));
    assert_eq!(catalog.status, 200, "{}", catalog.text());
    assert_eq!(catalog.content_type, "application/x-ndjson");
    assert_eq!(catalog.body, expected);
}

#[cfg(unix)]
struct ModeRestore {
    path: PathBuf,
    mode: u32,
}

#[cfg(unix)]
impl Drop for ModeRestore {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&self.path).unwrap().permissions();
        permissions.set_mode(self.mode);
        fs::set_permissions(&self.path, permissions).unwrap();
    }
}

#[test]
fn thumbnails_are_cached_in_the_data_folder_and_originals_stream() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    fs::create_dir_all(fix.library.path().join("2020/01")).unwrap();
    fs::copy(FIXTURE, fix.library.path().join("2020/01/IMG_0001.jpg")).unwrap();
    fs::write(fix.library.path().join("note.txt"), b"leave this file").unwrap();
    let before = snapshot(fix.library.path());
    let token = pair_with(&fix, mint(&fix)["token"].as_str().unwrap()).json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let path = "path=2020%2F01%2FIMG_0001.jpg";
    let thumb = get(fix.server.port, &format!("/v1/thumb?{path}"), Some(&token));
    assert_eq!(thumb.status, 200, "{}", thumb.text());
    assert_eq!(thumb.content_type, "image/jpeg");
    assert_eq!(&thumb.body[..2], b"\xff\xd8");
    let cached = files_under(&fix.home.path().join("thumbs"));
    assert!(!cached.is_empty(), "thumbnail was not cached");
    assert!(cached.iter().all(|path| path.starts_with(fix.home.path())));
    assert!(!fix.library.path().join("thumbs").exists());
    let media = get(fix.server.port, &format!("/v1/media?{path}"), Some(&token));
    assert_eq!(media.status, 200, "{}", media.text());
    assert_eq!(media.content_type, "image/jpeg");
    assert_eq!(media.body, fs::read(FIXTURE).unwrap());
    assert_eq!(snapshot(fix.library.path()), before);

    let missing = get(fix.server.port, "/v1/thumb?path=note.txt", Some(&token));
    assert_eq!(missing.status, 415, "{}", missing.text());
    assert_eq!(snapshot(fix.library.path()), before);
}

#[test]
fn escaped_paths_and_symlinks_are_refused() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    fs::write(fix.library.path().join("inside.jpg"), b"inside").unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), b"outside-secret").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            fix.library.path().join("escape.jpg"),
        )
        .unwrap();
        fs::create_dir(fix.library.path().join("sub")).unwrap();
        std::os::unix::fs::symlink(outside.path(), fix.library.path().join("sub/link")).unwrap();
    }
    let token = pair_with(&fix, mint(&fix)["token"].as_str().unwrap()).json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    for path in [
        "/v1/media?path=..%2Fsecret",
        "/v1/media?path=%2e%2e%2fsecret",
        "/v1/media?path=%2Fetc%2Fpasswd",
        "/v1/thumb?path=foo%2F..%2F..%2Fsecret",
        "/v1/media?path=",
    ] {
        let reply = get(fix.server.port, path, Some(&token));
        assert!(
            reply.status == 400 || reply.status == 403,
            "{path} -> {} {}",
            reply.status,
            reply.text()
        );
        assert!(!reply
            .body
            .windows(15)
            .any(|window| window == b"outside-secret"));
    }
    #[cfg(unix)]
    {
        for path in [
            "/v1/media?path=escape.jpg",
            "/v1/media?path=sub%2Flink%2Fsecret.txt",
        ] {
            let reply = get(fix.server.port, path, Some(&token));
            assert_eq!(reply.status, 403, "{path} -> {}", reply.text());
            assert!(!reply.text().contains("outside-secret"));
        }
    }
    let ok = get(fix.server.port, "/v1/media?path=inside.jpg", Some(&token));
    assert_eq!(ok.status, 200, "{}", ok.text());
    assert_eq!(ok.body, b"inside");
}

#[test]
fn a_data_folder_inside_the_library_is_refused() {
    let library = tempfile::tempdir().unwrap();
    let home = library.path().join("albumen-home");
    let err = match albumen_mcp::lan::start(library.path(), &home, LanOptions::testing(vec![])) {
        Err(err) => err,
        Ok(_) => panic!("a data folder inside the photo folder should be refused"),
    };
    assert!(err.contains("data folder"), "{err}");
    assert_eq!(fs::read_dir(library.path()).unwrap().count(), 0);
}

#[test]
fn a_live_scan_reports_the_photos_found_so_far() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    let dir = fix
        .home
        .path()
        .join("catalog")
        .join(albumen_mcp::library_scan::library_key(fix.library.path()));
    fs::create_dir_all(&dir).unwrap();
    let header = serde_json::json!({
        "v": 1,
        "library": albumen_mcp::library_scan::library_identity(fix.library.path()),
        "count": 1,
        "complete": false,
        "scanning": true,
        "seen": 1,
    });
    let mut text = serde_json::to_string(&header).unwrap();
    text.push('\n');
    text.push_str(
        &serde_json::to_string(
            &json!({"path": "a.jpg", "name": "a.jpg", "day": "2020-01-02", "mtime": 1}),
        )
        .unwrap(),
    );
    text.push('\n');
    fs::write(dir.join("photos.jsonl"), &text).unwrap();
    let token = pair_with(&fix, mint(&fix)["token"].as_str().unwrap()).json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let lock = albumen_mcp::library_scan::ScanLock::try_acquire(fix.home.path()).unwrap();
    let info = get(fix.server.port, "/v1/library", Some(&token));
    assert_eq!(info.status, 200, "{}", info.text());
    assert_eq!(info.json()["scanning"], true);
    assert_eq!(info.json()["catalog_status"], "scanning");
    assert_eq!(info.json()["seen"], 1);
    assert_eq!(info.json()["photo_count"], 1);
    let catalog = get(fix.server.port, "/v1/catalog", Some(&token));
    assert_eq!(catalog.status, 200, "{}", catalog.text());
    assert!(catalog.text().contains("a.jpg"));
    drop(lock);
    let after = get(fix.server.port, "/v1/library", Some(&token));
    assert_eq!(after.json()["scanning"], false, "{}", after.text());
    assert_eq!(after.json()["catalog_status"], "ready");
}

#[test]
fn the_published_port_can_be_used_again() {
    let home = tempfile::tempdir().unwrap();
    let library = tempfile::tempdir().unwrap();
    let first =
        albumen_mcp::lan::start(library.path(), home.path(), LanOptions::testing(vec![])).unwrap();
    let port = first.port;
    drop(first);
    let mut options = LanOptions::testing(vec![]);
    options.port = Some(port);
    let second = albumen_mcp::lan::start(library.path(), home.path(), options).unwrap();
    assert_eq!(second.port, port);
    assert_eq!(
        fs::read_to_string(home.path().join("lan-port.txt"))
            .unwrap()
            .trim()
            .parse::<u16>()
            .unwrap(),
        port
    );
}

#[test]
fn serve_lan_stops_when_stdin_closes() {
    let home = tempfile::tempdir().unwrap();
    let library = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_albumen-mcp"))
        .arg("--library")
        .arg(library.path())
        .arg("--serve-lan")
        .env("ALBUMEN_HOME", home.path())
        .env("ALBUMEN_LAN_ADVERTISE", "198.51.100.20,127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let status = home.path().join("lan-server.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !status.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(status.exists(), "lan-server.json was not written");
    let value: Value = serde_json::from_str(&fs::read_to_string(&status).unwrap()).unwrap();
    assert_eq!(value["status"], "running");
    assert!(value["port"].as_u64().unwrap() > 0);
    let urls = value["urls"].as_array().unwrap();
    assert_eq!(urls.len(), 1, "{value}");
    assert!(urls[0].as_str().unwrap().contains("198.51.100.20"));
    assert!(!urls
        .iter()
        .any(|url| url.as_str().unwrap().contains("127.0.0.1")));
    drop(child.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("--serve-lan did not exit after stdin closed");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let finished = child.wait().unwrap();
    assert!(finished.success(), "exit {finished}");
}
