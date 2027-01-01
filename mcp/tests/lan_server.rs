// SPDX-License-Identifier: Apache-2.0

//! The local library server pairs an iPhone, then serves the saved catalog,
//! thumbnails, and originals. The photo folder stays read-only.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use albumen_mcp::lan::{LanOptions, RunningLan};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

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
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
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

fn request(port: u16, method: &str, path: &str, token: Option<&str>, body: &str) -> Reply {
    request_extra(port, method, path, token, &[], body, true)
}

fn request_extra(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    extra: &[(&str, &str)],
    body: &str,
    read_body: bool,
) -> Reply {
    let auth = token
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    let length = if body.is_empty() && (method == "GET" || method == "HEAD") {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", body.len())
    };
    let mut more = String::new();
    for (name, value) in extra {
        more.push_str(name);
        more.push_str(": ");
        more.push_str(value);
        more.push_str("\r\n");
    }
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{auth}{more}{length}\r\n{body}"
    );
    let mut stream = connect(port);
    stream.write_all(head.as_bytes()).unwrap();
    read_reply(&mut stream, read_body)
}

fn get(port: u16, path: &str, token: Option<&str>) -> Reply {
    request(port, "GET", path, token, "")
}

fn post(port: u16, path: &str, token: Option<&str>, body: &str) -> Reply {
    request(port, "POST", path, token, body)
}

fn read_reply(stream: &mut TcpStream, read_body: bool) -> Reply {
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
    let mut headers = Vec::new();
    let mut length = None;
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_string();
        let value = value.trim().to_string();
        if name.eq_ignore_ascii_case("content-type") {
            content_type.clone_from(&value);
        } else if name.eq_ignore_ascii_case("content-length") {
            length = value.parse().ok();
        }
        headers.push((name, value));
    }
    if read_body {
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
    } else {
        body.clear();
    }
    Reply {
        status,
        content_type,
        headers,
        body,
    }
}

fn host_id(fix: &Fixture) -> String {
    get(
        fix.server.port,
        "/v1/devices",
        Some(&fix.server.admin_token),
    )
    .json()["device"]["device_id"]
        .as_str()
        .unwrap()
        .to_string()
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
fn a_fresh_library_prefers_the_saved_port_and_falls_back_when_it_is_busy() {
    assert_eq!(
        albumen_mcp::lan::choose_listen_port(None, None),
        Some(albumen_mcp::lan::PREFERRED_LAN_PORT)
    );
    assert_eq!(
        albumen_mcp::lan::choose_listen_port(Some(9), Some(8)),
        Some(9)
    );
    assert_eq!(albumen_mcp::lan::choose_listen_port(None, Some(9)), Some(9));
    assert_eq!(
        albumen_mcp::lan::choose_listen_port(Some(0), Some(9)),
        Some(9)
    );
    assert_eq!(
        albumen_mcp::lan::choose_listen_port(Some(0), None),
        Some(albumen_mcp::lan::PREFERRED_LAN_PORT)
    );

    let home = tempfile::tempdir().unwrap();
    let library = tempfile::tempdir().unwrap();
    let held = TcpListener::bind("0.0.0.0:0").unwrap();
    let busy = held.local_addr().unwrap().port();
    let mut options = LanOptions::testing(vec![]);
    options.port = Some(busy);
    let running = albumen_mcp::lan::start(library.path(), home.path(), options).unwrap();
    assert_ne!(running.port, busy);
    assert_eq!(
        fs::read_to_string(home.path().join("lan-port.txt"))
            .unwrap()
            .trim()
            .parse::<u16>()
            .unwrap(),
        running.port
    );
    let status: Value =
        serde_json::from_str(&fs::read_to_string(home.path().join("lan-server.json")).unwrap())
            .unwrap();
    assert_eq!(status["port"].as_u64().unwrap(), u64::from(running.port));
    let device = fs::read_to_string(home.path().join("device-id")).unwrap();
    assert_eq!(status["device_id"].as_str().unwrap(), device.trim());
    assert!(!device.trim().is_empty());

    let command = albumen_mcp::lan::bonjour_register_command("Family", running.port, device.trim());
    assert_eq!(command[0], "dns-sd");
    assert_eq!(command[3], "_albumen._tcp");
    assert!(command
        .iter()
        .any(|arg| arg == &format!("id={}", device.trim())));
    assert!(command.iter().any(|arg| arg == &running.port.to_string()));
    assert_eq!(
        albumen_mcp::lan::bonjour_instance("Family Photos"),
        "Family Photos"
    );
    assert_eq!(albumen_mcp::lan::bonjour_instance("***"), "Albumen");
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

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn device_token(fix: &Fixture) -> String {
    pair_with(fix, mint(fix)["token"].as_str().unwrap()).json()["token"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn media_serves_byte_ranges_and_video_types() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    let bytes: Vec<u8> = (0..100).map(|index| index as u8).collect();
    fs::write(fix.library.path().join("clip.mov"), &bytes).unwrap();
    fs::write(fix.library.path().join("clip.mp4"), b"mp4").unwrap();
    fs::write(fix.library.path().join("clip.m4v"), b"m4v").unwrap();
    fs::write(fix.library.path().join("photo.heic"), b"heic").unwrap();
    fs::write(fix.library.path().join("photo.png"), b"png").unwrap();
    fs::write(fix.library.path().join("photo.dng"), b"dng").unwrap();
    let before = snapshot(fix.library.path());
    let token = device_token(&fix);

    let full = get(fix.server.port, "/v1/media?path=clip.mov", Some(&token));
    assert_eq!(full.status, 200, "{}", full.text());
    assert_eq!(full.content_type, "video/quicktime");
    assert_eq!(full.header("Accept-Ranges"), Some("bytes"));
    assert_eq!(full.header("Content-Length"), Some("100"));
    assert_eq!(full.body, bytes);

    let head = request_extra(
        fix.server.port,
        "HEAD",
        "/v1/media?path=clip.mov",
        Some(&token),
        &[],
        "",
        false,
    );
    assert_eq!(head.status, 200, "{}", head.text());
    assert_eq!(head.header("Content-Length"), Some("100"));
    assert_eq!(head.header("Accept-Ranges"), Some("bytes"));
    assert_eq!(head.content_type, "video/quicktime");
    assert!(head.body.is_empty());

    let partial = request_extra(
        fix.server.port,
        "GET",
        "/v1/media?path=clip.mov",
        Some(&token),
        &[("Range", "bytes=0-9")],
        "",
        true,
    );
    assert_eq!(partial.status, 206, "{}", partial.text());
    assert_eq!(partial.body, bytes[..10]);
    assert_eq!(partial.header("Content-Range"), Some("bytes 0-9/100"));
    assert_eq!(partial.header("Content-Length"), Some("10"));
    assert_eq!(partial.header("Accept-Ranges"), Some("bytes"));

    let open = request_extra(
        fix.server.port,
        "GET",
        "/v1/media?path=clip.mov",
        Some(&token),
        &[("Range", "bytes=10-")],
        "",
        true,
    );
    assert_eq!(open.status, 206, "{}", open.text());
    assert_eq!(open.body, bytes[10..]);
    assert_eq!(open.header("Content-Range"), Some("bytes 10-99/100"));
    assert_eq!(open.header("Content-Length"), Some("90"));

    let invalid = request_extra(
        fix.server.port,
        "GET",
        "/v1/media?path=clip.mov",
        Some(&token),
        &[("Range", "bytes=100-120")],
        "",
        true,
    );
    assert_eq!(invalid.status, 416, "{}", invalid.text());
    assert_eq!(invalid.header("Content-Range"), Some("bytes */100"));
    assert_eq!(invalid.header("Accept-Ranges"), Some("bytes"));

    let backwards = request_extra(
        fix.server.port,
        "GET",
        "/v1/media?path=clip.mov",
        Some(&token),
        &[("Range", "bytes=50-10")],
        "",
        true,
    );
    assert_eq!(backwards.status, 416, "{}", backwards.text());

    assert_eq!(
        get(fix.server.port, "/v1/media?path=clip.mp4", Some(&token)).content_type,
        "video/mp4"
    );
    assert_eq!(
        get(fix.server.port, "/v1/media?path=clip.m4v", Some(&token)).content_type,
        "video/mp4"
    );
    assert_eq!(
        get(fix.server.port, "/v1/media?path=photo.heic", Some(&token)).content_type,
        "image/heic"
    );
    assert_eq!(
        get(fix.server.port, "/v1/media?path=photo.png", Some(&token)).content_type,
        "image/png"
    );
    assert_eq!(
        get(fix.server.port, "/v1/media?path=photo.dng", Some(&token)).content_type,
        "application/octet-stream"
    );
    assert_eq!(snapshot(fix.library.path()), before);
}

#[test]
fn sidecars_merge_metadata_and_leave_the_library_unchanged() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    let photo = b"not-a-real-photo";
    fs::create_dir(fix.library.path().join("2020")).unwrap();
    fs::write(fix.library.path().join("2020/IMG_0001.jpg"), photo).unwrap();
    let albumen = br#"{"caption":"Dawn at the river","keywords":["trip","dawn"],"rating":4,"restored_date":"2020-05-20","gps":{"lat":37.5,"lon":-122.25}}"#;
    let xmp = br#"<?xml version="1.0"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/">
  <dc:description><rdf:Alt><rdf:li xml:lang="x-default">From xmp</rdf:li></rdf:Alt></dc:description>
  <dc:subject><rdf:Bag><rdf:li>river</rdf:li><rdf:li>dawn</rdf:li></rdf:Bag></dc:subject>
  <xmp:Rating>5</xmp:Rating>
 </rdf:Description>
</x:xmpmeta>"#;
    let aae =
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist><string>adjustment</string></plist>";
    fs::write(
        fix.library.path().join("2020/IMG_0001.jpg.albumen.json"),
        albumen,
    )
    .unwrap();
    fs::write(fix.library.path().join("2020/IMG_0001.xmp"), xmp).unwrap();
    let takeout = br#"{"title":"IMG_0001.jpg","photoTakenTime":{"timestamp":"1590000000"},"geoData":{"latitude":1.0,"longitude":2.0}}"#;
    fs::write(fix.library.path().join("2020/IMG_0001.AAE"), aae).unwrap();
    fs::write(fix.library.path().join("2020/IMG_0001.jpg.json"), takeout).unwrap();
    let before = snapshot(fix.library.path());
    let token = device_token(&fix);
    let reply = get(
        fix.server.port,
        "/v1/sidecars?path=2020%2FIMG_0001.jpg",
        Some(&token),
    );
    assert_eq!(reply.status, 200, "{}", reply.text());
    let value = reply.json();
    assert_eq!(value["relative_path"], "2020/IMG_0001.jpg");
    assert_eq!(value["size"], photo.len() as u64);
    assert_eq!(value["sha256"], sha256_hex(photo));
    assert_eq!(value["caption"], "Dawn at the river");
    assert_eq!(value["rating"], 4);
    assert_eq!(value["restored_date"], "2020-05-20");
    assert_eq!(value["gps"]["lat"], 37.5);
    assert_eq!(value["gps"]["lon"], -122.25);
    let keywords = value["keywords"].as_array().unwrap();
    assert!(keywords.iter().any(|item| item.as_str() == Some("trip")));
    assert!(keywords.iter().any(|item| item.as_str() == Some("river")));
    let sidecars = value["sidecars"].as_array().unwrap();
    let kinds: Vec<&str> = sidecars
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"albumen_json"), "{kinds:?}");
    assert!(kinds.contains(&"xmp"), "{kinds:?}");
    assert!(kinds.contains(&"aae"), "{kinds:?}");
    assert!(kinds.contains(&"takeout_json"), "{kinds:?}");
    let albumen_row = sidecars
        .iter()
        .find(|item| item["kind"] == "albumen_json")
        .unwrap();
    assert_eq!(albumen_row["filename"], "IMG_0001.jpg.albumen.json");
    assert_eq!(albumen_row["size_bytes"], albumen.len() as u64);
    assert_eq!(albumen_row["sha256"], sha256_hex(albumen));
    assert!(albumen_row["preview"]
        .as_str()
        .unwrap()
        .contains("Dawn at the river"));
    let aae_row = sidecars.iter().find(|item| item["kind"] == "aae").unwrap();
    assert_eq!(aae_row["filename"], "IMG_0001.AAE");
    assert_eq!(aae_row["sha256"], sha256_hex(aae));
    assert_eq!(snapshot(fix.library.path()), before);

    for path in [
        "/v1/sidecars?path=..%2Fsecret",
        "/v1/sidecars?path=%2Fetc%2Fpasswd",
        "/v1/sidecars?path=2020%2F..%2Fsecret",
    ] {
        let reply = get(fix.server.port, path, Some(&token));
        assert!(
            reply.status == 400 || reply.status == 403,
            "{path} -> {} {}",
            reply.status,
            reply.text()
        );
    }
    assert_eq!(snapshot(fix.library.path()), before);
}

#[test]
fn annotations_round_trip_in_the_data_folder() {
    let library = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    fs::write(library.path().join("a.jpg"), b"photo-a").unwrap();
    let before = snapshot(library.path());
    let key = albumen_mcp::library_scan::library_key(library.path());
    let stored = home.path().join("annotations").join(format!("{key}.json"));

    let token = {
        let server =
            albumen_mcp::lan::start(library.path(), home.path(), LanOptions::testing(vec![]))
                .unwrap();
        let fix = Fixture {
            library: tempfile::tempdir().unwrap(),
            home: tempfile::tempdir().unwrap(),
            server,
        };
        // Pair against the server that owns `library`, not the unused temps.
        let token = device_token(&fix);
        let missing = post(
            fix.server.port,
            "/v1/annotations",
            Some(&token),
            &json!({"path": "a.jpg", "rating": 6}).to_string(),
        );
        assert_eq!(missing.status, 400, "{}", missing.text());
        assert!(!stored.exists());
        let climbed = post(
            fix.server.port,
            "/v1/annotations",
            Some(&token),
            &json!({"path": "../secret", "favorite": true}).to_string(),
        );
        assert!(
            climbed.status == 400 || climbed.status == 403,
            "{}",
            climbed.text()
        );
        assert!(!stored.exists());
        let saved = post(
            fix.server.port,
            "/v1/annotations",
            Some(&token),
            &json!({"path": "a.jpg", "favorite": true}).to_string(),
        );
        assert_eq!(saved.status, 200, "{}", saved.text());
        assert_eq!(saved.json()["favorite"], true);
        assert!(saved.json()["updated"].as_str().unwrap().ends_with('Z'));
        let rated = post(
            fix.server.port,
            "/v1/annotations",
            Some(&token),
            &json!({"path": "a.jpg", "rating": 4}).to_string(),
        );
        assert_eq!(rated.status, 200, "{}", rated.text());
        assert_eq!(rated.json()["favorite"], true);
        assert_eq!(rated.json()["rating"], 4);
        let listed = get(fix.server.port, "/v1/annotations", Some(&token));
        assert_eq!(listed.status, 200, "{}", listed.text());
        assert_eq!(listed.json()["items"]["a.jpg"]["favorite"], true);
        assert_eq!(listed.json()["items"]["a.jpg"]["rating"], 4);
        assert!(
            stored.is_file(),
            "annotations were not stored in the data folder"
        );
        assert!(stored.starts_with(home.path()));
        let on_disk: Value = serde_json::from_slice(&fs::read(&stored).unwrap()).unwrap();
        assert_eq!(on_disk["items"]["a.jpg"]["favorite"], true);
        assert_eq!(on_disk["items"]["a.jpg"]["rating"], 4);
        assert_eq!(snapshot(library.path()), before);
        token
    };

    let server =
        albumen_mcp::lan::start(library.path(), home.path(), LanOptions::testing(vec![])).unwrap();
    let listed = get(server.port, "/v1/annotations", Some(&token));
    assert_eq!(listed.status, 200, "{}", listed.text());
    assert_eq!(listed.json()["items"]["a.jpg"]["favorite"], true);
    assert_eq!(listed.json()["items"]["a.jpg"]["rating"], 4);
    assert_eq!(snapshot(library.path()), before);
    drop(server);
}

#[test]
fn places_come_from_a_read_only_backfill_in_the_data_folder() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    let jpeg = albumen_mcp::geo::sample_gps_jpeg();
    fs::create_dir(fix.library.path().join("2020")).unwrap();
    fs::write(fix.library.path().join("2020/IMG_0001.jpg"), &jpeg).unwrap();
    fs::write(
        fix.library.path().join("2020/note.jpg.albumen.json"),
        br#"{"latitude":48.1,"longitude":2.3}"#,
    )
    .unwrap();
    fs::write(fix.library.path().join("2020/note.jpg"), b"not-a-jpeg").unwrap();
    let key = albumen_mcp::library_scan::library_key(fix.library.path());
    let catalog = fix.home.path().join("catalog").join(&key);
    fs::create_dir_all(&catalog).unwrap();
    let header = json!({
        "v": 1,
        "library": albumen_mcp::library_scan::library_identity(fix.library.path()),
        "count": 2,
        "complete": true,
    });
    let mut text = serde_json::to_string(&header).unwrap();
    text.push('\n');
    text.push_str(
        &serde_json::to_string(
            &json!({"path":"2020/IMG_0001.jpg","name":"IMG_0001.jpg","day":"2020-01-02","mtime":1}),
        )
        .unwrap(),
    );
    text.push('\n');
    text.push_str(
        &serde_json::to_string(
            &json!({"path":"2020/note.jpg","name":"note.jpg","day":"2020-01-03","mtime":1}),
        )
        .unwrap(),
    );
    text.push('\n');
    fs::write(catalog.join("photos.jsonl"), text).unwrap();
    let before = snapshot(fix.library.path());
    let token = device_token(&fix);
    let filled = post(
        fix.server.port,
        "/v1/places",
        Some(&token),
        &json!({"limit": 8}).to_string(),
    );
    assert_eq!(filled.status, 200, "{}", filled.text());
    assert_eq!(filled.json()["located"], 2, "{}", filled.text());
    let cache = fix.home.path().join("geo").join(format!("{key}.jsonl"));
    assert!(cache.is_file());
    assert!(cache.starts_with(fix.home.path()));
    let places = get(fix.server.port, "/v1/places", Some(&token));
    assert_eq!(places.status, 200, "{}", places.text());
    assert_eq!(places.json()["count"], 2);
    let rows = places.json()["places"].as_array().unwrap().clone();
    let jpeg_row = rows
        .iter()
        .find(|row| row["path"] == "2020/IMG_0001.jpg")
        .unwrap();
    assert!((jpeg_row["latitude"].as_f64().unwrap() - 37.5).abs() < 0.001);
    assert!((jpeg_row["longitude"].as_f64().unwrap() + 122.25).abs() < 0.001);
    let note = rows
        .iter()
        .find(|row| row["path"] == "2020/note.jpg")
        .unwrap();
    assert_eq!(note["latitude"], 48.1);
    assert_eq!(note["longitude"], 2.3);
    assert_eq!(snapshot(fix.library.path()), before);
    let again = post(
        fix.server.port,
        "/v1/places",
        Some(&token),
        &json!({"limit": 8}).to_string(),
    );
    assert_eq!(again.json()["checked"], 0, "{}", again.text());
    assert_eq!(snapshot(fix.library.path()), before);
}

#[test]
fn people_rename_merge_and_hide_stay_in_the_data_folder() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    fs::write(fix.library.path().join("a.jpg"), b"a").unwrap();
    let before = snapshot(fix.library.path());
    let key = albumen_mcp::library_scan::library_key(fix.library.path());
    let dir = fix.home.path().join("vision").join(&key);
    fs::create_dir_all(&dir).unwrap();
    let doc = json!({
        "version": 1,
        "processed": ["a.jpg"],
        "clusters": [
            {"id":"p1","kind":"person","name":"","hidden":false,"cover_path":"a.jpg","crop_x":0.1,"crop_y":0.2,"crop_w":0.3,"crop_h":0.3,"members":["a.jpg"],"centroid":[1.0,0.0]},
            {"id":"p2","kind":"person","name":"Sam","hidden":false,"cover_path":"a.jpg","crop_x":0.1,"crop_y":0.2,"crop_w":0.3,"crop_h":0.3,"members":["b.jpg"],"centroid":[0.9,0.1]},
            {"id":"pet","kind":"pet","species":"dog","name":"","hidden":false,"cover_path":"a.jpg","crop_x":0.0,"crop_y":0.0,"crop_w":0.2,"crop_h":0.2,"members":["c.jpg"],"centroid":[0.0,1.0]}
        ]
    });
    fs::write(
        dir.join("people-pets.json"),
        serde_json::to_vec_pretty(&doc).unwrap(),
    )
    .unwrap();
    let token = device_token(&fix);
    let renamed = post(
        fix.server.port,
        "/v1/people",
        Some(&token),
        &json!({"action":"rename","id":"p1","name":"Ada"}).to_string(),
    );
    assert_eq!(renamed.status, 200, "{}", renamed.text());
    assert_eq!(renamed.json()["clusters"][0]["name"], "Ada");
    let mixed = post(
        fix.server.port,
        "/v1/people",
        Some(&token),
        &json!({"action":"merge","source":"pet","into":"p1"}).to_string(),
    );
    assert_eq!(mixed.status, 400, "{}", mixed.text());
    let merged = post(
        fix.server.port,
        "/v1/people",
        Some(&token),
        &json!({"action":"merge","source":"p2","into":"p1"}).to_string(),
    );
    assert_eq!(merged.status, 200, "{}", merged.text());
    let merged_json = merged.json();
    let clusters = merged_json["clusters"].as_array().unwrap();
    assert_eq!(clusters.len(), 2);
    let ada = clusters.iter().find(|row| row["id"] == "p1").unwrap();
    assert!(ada["members"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item == "b.jpg"));
    let hidden = post(
        fix.server.port,
        "/v1/people",
        Some(&token),
        &json!({"action":"hide","id":"pet","hidden":true}).to_string(),
    );
    assert_eq!(hidden.status, 200, "{}", hidden.text());
    let hidden_json = hidden.json();
    let pet = hidden_json["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "pet")
        .unwrap();
    assert_eq!(pet["hidden"], true);
    let stored = dir.join("people-pets.json");
    assert!(stored.is_file());
    assert!(stored.starts_with(fix.home.path()));
    assert_eq!(snapshot(fix.library.path()), before);
}

#[test]
fn device_roles_gate_the_library_and_stay_in_the_data_folder() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    fs::write(fix.library.path().join("a.jpg"), b"a").unwrap();
    let before = snapshot(fix.library.path());
    let legacy = json!({
        "device_id": "legacy",
        "name": "iPhone",
        "created": "2020-01-01T00:00:00Z",
        "token_hash": "abc"
    });
    assert_eq!(
        albumen_mcp::roles::from_device_row(&legacy),
        albumen_mcp::roles::DeviceRoles::phone()
    );
    let minted = mint(&fix);
    let paired = post(
        fix.server.port,
        "/v1/pair/claim",
        None,
        &json!({"token": minted["token"], "device_name": "iPhone"}).to_string(),
    );
    assert_eq!(paired.status, 200, "{}", paired.text());
    let paired_json = paired.json();
    assert_eq!(paired_json["roles"]["archive"], false);
    assert_eq!(paired_json["roles"]["source"], true);
    assert_eq!(paired_json["roles"]["viewer"], true);
    assert_eq!(paired_json["host_roles"]["archive"], true);
    assert_eq!(paired_json["host_roles"]["viewer"], true);
    let token = paired_json["token"].as_str().unwrap().to_string();
    let device_id = paired_json["device_id"].as_str().unwrap().to_string();

    let listed = get(fix.server.port, "/v1/devices", Some(&token));
    assert_eq!(listed.status, 200, "{}", listed.text());
    let listed_json = listed.json();
    let machine = albumen_mcp::roles::local_device_id(fix.home.path());
    assert_eq!(listed_json["device"]["device_id"], machine);
    assert_ne!(machine, "this");
    assert_eq!(
        albumen_mcp::roles::local_device_id(fix.home.path()),
        machine
    );
    assert_eq!(listed_json["device"]["roles"]["archive"], true);
    let folder = fix
        .library
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_ne!(listed_json["device"]["device_name"], folder);
    assert_eq!(
        listed_json["device"]["device_name"],
        albumen_mcp::roles::host_name()
    );
    assert_eq!(
        listed_json["device"]["device_type"],
        albumen_mcp::roles::host_type()
    );
    assert!(listed_json["device"]["archive_directory"].is_null());
    assert_eq!(listed_json["devices"][0]["device_id"], device_id);
    assert_eq!(listed_json["devices"][0]["roles"]["source"], true);
    assert_eq!(listed_json["devices"][0]["device_type"], "iphone");
    assert_eq!(
        listed_json["devices"][0]["source_directory"],
        "Photos library"
    );

    let unset = post(fix.server.port, "/v1/originals", Some(&token), "{}");
    assert_eq!(unset.status, 409, "{}", unset.text());
    assert!(
        unset.text().contains("archive directory"),
        "{}",
        unset.text()
    );
    assert_eq!(snapshot(fix.library.path()), before);

    let named = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&fix.server.admin_token),
        &json!({
            "device_id": host_id(&fix),
            "device_name": "Studio Mac",
            "device_type": "mac",
            "archive_directory": "/archives/photos",
            "roles": {"archive": true, "source": false, "viewer": true}
        })
        .to_string(),
    );
    assert_eq!(named.status, 200, "{}", named.text());
    let named_json = named.json();
    assert_eq!(named_json["device"]["device_name"], "Studio Mac");
    assert_eq!(named_json["device"]["device_type"], "mac");
    assert_eq!(
        named_json["device"]["archive_directory"],
        "/archives/photos"
    );
    assert_ne!(named_json["device"]["device_name"], folder);

    let hidden = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"device_id": device_id, "roles": {"viewer": false}}).to_string(),
    );
    assert_eq!(hidden.status, 200, "{}", hidden.text());
    let catalog = get(fix.server.port, "/v1/catalog", Some(&token));
    assert_eq!(catalog.status, 403, "{}", catalog.text());
    assert!(catalog.text().contains("Viewer"), "{}", catalog.text());

    let closed = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&fix.server.admin_token),
        &json!({"device_id": host_id(&fix), "roles": {"archive": false}}).to_string(),
    );
    assert_eq!(closed.status, 200, "{}", closed.text());
    let blocked = post(fix.server.port, "/v1/originals", Some(&token), "{}");
    assert_eq!(blocked.status, 403, "{}", blocked.text());
    assert!(blocked.text().contains("archive"), "{}", blocked.text());

    let reopened = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&fix.server.admin_token),
        &json!({"device_id": host_id(&fix), "roles": {"archive": true}}).to_string(),
    );
    assert_eq!(reopened.status, 200, "{}", reopened.text());
    let quiet = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"device_id": device_id, "roles": {"source": false}}).to_string(),
    );
    assert_eq!(quiet.status, 200, "{}", quiet.text());
    let stopped = post(fix.server.port, "/v1/originals", Some(&token), "{}");
    assert_eq!(stopped.status, 403, "{}", stopped.text());
    assert!(stopped.text().contains("source"), "{}", stopped.text());

    let roles_file = fix.home.path().join("device-roles.json");
    assert!(roles_file.is_file());
    assert!(roles_file.starts_with(fix.home.path()));
    let paired_file = fs::read_to_string(fix.home.path().join("paired-devices.json")).unwrap();
    assert!(paired_file.contains("\"source\""));
    assert_eq!(snapshot(fix.library.path()), before);
}

#[test]
fn originals_land_in_the_chosen_archive_and_keep_their_fingerprint() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    fs::write(fix.library.path().join("keep.jpg"), b"library").unwrap();
    let before = snapshot(fix.library.path());
    let minted = mint(&fix);
    let paired = pair_with(&fix, minted["token"].as_str().unwrap());
    assert_eq!(paired.status, 200, "{}", paired.text());
    let token = paired.json()["token"].as_str().unwrap().to_string();
    let device_id = paired.json()["device_id"].as_str().unwrap().to_string();
    let unset = post_original(&fix, &token, "IMG_0001.jpg", "ab", b"nope");
    assert_eq!(unset.status, 409, "{}", unset.text());
    assert!(
        unset.text().contains("archive directory"),
        "{}",
        unset.text()
    );

    post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&fix.server.admin_token),
        &json!({"device_id": host_id(&fix), "roles": {"archive": false}}).to_string(),
    );
    let closed = post_original(&fix, &token, "IMG_0001.jpg", "ab", b"nope");
    assert_eq!(closed.status, 403, "{}", closed.text());

    post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&fix.server.admin_token),
        &json!({"device_id": host_id(&fix), "roles": {"archive": true}}).to_string(),
    );
    post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"device_id": device_id, "roles": {"source": false}}).to_string(),
    );
    let quiet = post_original(&fix, &token, "IMG_0001.jpg", "ab", b"nope");
    assert_eq!(quiet.status, 403, "{}", quiet.text());
    assert!(quiet.text().contains("source"), "{}", quiet.text());
    post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"device_id": device_id, "roles": {"source": true, "viewer": true, "archive": false}}).to_string(),
    );

    let archive = std::env::temp_dir().join(format!(
        "albumen-recv-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    fs::create_dir_all(&archive).unwrap();
    let chosen = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&fix.server.admin_token),
        &json!({
            "device_id": host_id(&fix),
            "roles": {"archive": true, "viewer": true, "source": false},
            "archive_directory": archive.display().to_string()
        })
        .to_string(),
    );
    assert_eq!(chosen.status, 200, "{}", chosen.text());

    let jpeg = dated_jpeg();
    let sha = sha256_hex(&jpeg);
    let mismatch = post_original(&fix, &token, "IMG_0001.jpg", "0000", &jpeg);
    assert_eq!(mismatch.status, 422, "{}", mismatch.text());
    assert!(!archive.join("2018/2018-05-06/IMG_0001.jpg").exists());

    let stored = post_original(&fix, &token, "IMG_0001.jpg", &sha, &jpeg);
    assert_eq!(stored.status, 201, "{}", stored.text());
    let stored_json = stored.json();
    assert_eq!(stored_json["status"], "stored");
    assert_eq!(stored_json["sha256"], sha);
    assert_eq!(stored.header("X-Albumen-Sha256"), Some(sha.as_str()));
    assert_eq!(stored_json["stored_path"], "2018/2018-05-06/IMG_0001.jpg");
    assert_eq!(
        fs::read(archive.join("2018/2018-05-06/IMG_0001.jpg")).unwrap(),
        jpeg
    );
    let receipt = fix.home.path().join("receipts").join("originals.jsonl");
    assert!(receipt.starts_with(fix.home.path()));
    assert!(fs::read_to_string(&receipt).unwrap().contains(&sha));

    let again = post_original(&fix, &token, "IMG_0001.jpg", &sha, &jpeg);
    assert_eq!(again.status, 200, "{}", again.text());
    assert_eq!(again.json()["status"], "already_present");
    assert_eq!(again.json()["sha256"], sha);
    assert_eq!(again.header("X-Albumen-Sha256"), Some(sha.as_str()));
    // Sending the same original again keeps one copy.
    assert_eq!(
        fs::read_dir(archive.join("2018/2018-05-06"))
            .unwrap()
            .count(),
        1
    );

    let mut other = jpeg.clone();
    let last = other.len() - 1;
    other[last] ^= 0x01;
    let other_sha = sha256_hex(&other);
    // A different original with the same name is kept beside it under a
    // deterministic name, and the original already there is untouched.
    let kept = post_original(&fix, &token, "IMG_0001.jpg", &other_sha, &other);
    assert_eq!(kept.status, 201, "{}", kept.text());
    let kept_path = format!("2018/2018-05-06/IMG_0001-{}.jpg", &other_sha[..8]);
    assert_eq!(kept.json()["status"], "stored");
    assert_eq!(kept.json()["sha256"], other_sha);
    assert_eq!(kept.json()["stored_path"], kept_path);
    assert_eq!(
        fs::read(archive.join("2018/2018-05-06/IMG_0001.jpg")).unwrap(),
        jpeg
    );
    assert_eq!(fs::read(archive.join(&kept_path)).unwrap(), other);
    // Sending it again matches the copy already kept under that name.
    let kept_again = post_original(&fix, &token, "IMG_0001.jpg", &other_sha, &other);
    assert_eq!(kept_again.status, 200, "{}", kept_again.text());
    assert_eq!(kept_again.json()["status"], "already_present");
    assert_eq!(kept_again.json()["stored_path"], kept_path);
    assert_eq!(
        fs::read_dir(archive.join("2018/2018-05-06"))
            .unwrap()
            .count(),
        2
    );

    let check = post(
        fix.server.port,
        "/v1/originals/check",
        Some(&token),
        &json!({"sha256": [sha, other_sha, "missing"]}).to_string(),
    );
    assert_eq!(check.status, 200, "{}", check.text());
    let present = check.json()["present"].as_array().unwrap().clone();
    assert_eq!(present.len(), 2);
    assert!(present.contains(&json!(sha)));
    assert!(present.contains(&json!(other_sha)));
    assert_eq!(snapshot(fix.library.path()), before);
    let _ = fs::remove_dir_all(&archive);
}

fn post_original(fix: &Fixture, token: &str, filename: &str, sha: &str, body: &[u8]) -> Reply {
    request_bytes(
        fix.server.port,
        "POST",
        "/v1/originals",
        Some(token),
        &[("X-Albumen-Filename", filename), ("X-Albumen-Sha256", sha)],
        body,
    )
}

fn request_bytes(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    extra: &[(&str, &str)],
    body: &[u8],
) -> Reply {
    let auth = token
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    let mut more = String::new();
    for (name, value) in extra {
        more.push_str(name);
        more.push_str(": ");
        more.push_str(value);
        more.push_str("\r\n");
    }
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{auth}{more}Content-Length: {}\r\n\r\n",
        body.len()
    );
    let mut stream = connect(port);
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    read_reply(&mut stream, true)
}

fn dated_jpeg() -> Vec<u8> {
    let datetime = "2018:05:06 07:08:09";
    let mut payload = Vec::new();
    payload.extend_from_slice(b"II");
    payload.extend_from_slice(&42u16.to_le_bytes());
    payload.extend_from_slice(&8u32.to_le_bytes());
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.extend_from_slice(&0x8769u16.to_le_bytes());
    payload.extend_from_slice(&4u16.to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    let exif_ifd = 8u32 + 2 + 12 + 4;
    payload.extend_from_slice(&exif_ifd.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.extend_from_slice(&0x9003u16.to_le_bytes());
    payload.extend_from_slice(&2u16.to_le_bytes());
    payload.extend_from_slice(&20u32.to_le_bytes());
    let value_off = exif_ifd + 2 + 12 + 4;
    payload.extend_from_slice(&value_off.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(datetime.as_bytes());
    payload.push(0);
    let mut app = Vec::new();
    app.extend_from_slice(b"Exif\0\0");
    app.extend_from_slice(&payload);
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpeg.extend_from_slice(&((app.len() + 2) as u16).to_be_bytes());
    jpeg.extend_from_slice(&app);
    jpeg.extend_from_slice(&[0xFF, 0xD9]);
    jpeg
}

#[test]
fn legacy_duplicate_phones_collapse_to_the_newest_row() {
    let library = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let body = json!({
        "devices": [
            {
                "device_id": "old",
                "name": "iPhone",
                "device_name": "iPhone",
                "device_type": "iphone",
                "created": "2024-01-01T00:00:00Z",
                "last_seen": "2024-01-01T00:00:00Z",
                "token_hash": "old-hash",
                "roles": {"archive": false, "source": true, "viewer": true}
            },
            {
                "device_id": "kept",
                "name": "iPhone",
                "device_name": "iPhone",
                "device_type": "iphone",
                "created": "2025-01-01T00:00:00Z",
                "last_seen": "2025-01-01T00:00:00Z",
                "token_hash": "kept-hash",
                "client_id": "phone-real",
                "roles": {"archive": false, "source": true, "viewer": true}
            },
            {
                "device_id": "new",
                "name": "iPhone",
                "device_name": "iPhone",
                "device_type": "iphone",
                "created": "2026-06-01T00:00:00Z",
                "last_seen": "2026-06-01T00:00:00Z",
                "token_hash": "new-hash",
                "roles": {"archive": false, "source": true, "viewer": true}
            }
        ]
    });
    fs::write(
        home.path().join("paired-devices.json"),
        serde_json::to_vec_pretty(&body).unwrap(),
    )
    .unwrap();
    let server =
        albumen_mcp::lan::start(library.path(), home.path(), LanOptions::testing(vec![])).unwrap();
    let listed = get(server.port, "/v1/devices", Some(&server.admin_token));
    assert_eq!(listed.status, 200, "{}", listed.text());
    let rows = listed.json()["devices"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 2, "{}", listed.text());
    let ids: Vec<_> = rows
        .iter()
        .filter_map(|row| row["device_id"].as_str())
        .collect();
    assert!(ids.contains(&"new"), "{ids:?}");
    assert!(ids.contains(&"kept"), "{ids:?}");
    assert!(!ids.contains(&"old"), "{ids:?}");
    let machine = albumen_mcp::roles::local_device_id(home.path());
    assert_eq!(listed.json()["device"]["device_id"], machine);
    let stored: Value =
        serde_json::from_str(&fs::read_to_string(home.path().join("paired-devices.json")).unwrap())
            .unwrap();
    assert_eq!(stored["devices"].as_array().unwrap().len(), 2);
    assert!(home.path().join("device-id").starts_with(home.path()));
    drop(server);
}

#[test]
fn pairing_the_same_phone_updates_one_row_and_a_name_can_change() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    let first_code = mint(&fix);
    let first = post(
        fix.server.port,
        "/v1/pair",
        None,
        &json!({
            "token": first_code["token"],
            "device_name": "iPhone",
            "device_type": "iphone",
            "client_id": "phone-ada"
        })
        .to_string(),
    );
    assert_eq!(first.status, 200, "{}", first.text());
    let device_id = first.json()["device_id"].as_str().unwrap().to_string();
    let token = first.json()["token"].as_str().unwrap().to_string();

    let second_code = mint(&fix);
    let second = post(
        fix.server.port,
        "/v1/pair/claim",
        None,
        &json!({
            "token": second_code["token"],
            "device_name": "Ada's iPhone",
            "device_type": "iphone",
            "client_id": "phone-ada"
        })
        .to_string(),
    );
    assert_eq!(second.status, 200, "{}", second.text());
    assert_eq!(second.json()["device_id"], device_id);

    let listed = get(fix.server.port, "/v1/devices", Some(&token));
    assert_eq!(listed.status, 401, "{}", listed.text());
    let fresh = second.json()["token"].as_str().unwrap().to_string();
    let listed = get(fix.server.port, "/v1/devices", Some(&fresh));
    assert_eq!(listed.status, 200, "{}", listed.text());
    let rows = listed.json()["devices"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["device_id"], device_id);
    assert_eq!(rows[0]["device_name"], "Ada's iPhone");
    assert_eq!(rows[0]["client_id"], "phone-ada");

    let renamed = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&fresh),
        &json!({
            "device_id": device_id,
            "device_name": "Ada",
            "roles": {"archive": false, "source": true, "viewer": true}
        })
        .to_string(),
    );
    assert_eq!(renamed.status, 200, "{}", renamed.text());
    assert_eq!(renamed.json()["devices"][0]["device_name"], "Ada");

    let host = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&fix.server.admin_token),
        &json!({
            "device_id": host_id(&fix),
            "device_name": "Studio Mac",
            "roles": {"archive": true, "source": false, "viewer": true}
        })
        .to_string(),
    );
    assert_eq!(host.status, 200, "{}", host.text());
    assert_eq!(host.json()["device"]["device_name"], "Studio Mac");

    let removed = post(
        fix.server.port,
        "/v1/devices/remove",
        Some(&fix.server.admin_token),
        &json!({"device_id": device_id}).to_string(),
    );
    assert_eq!(removed.status, 200, "{}", removed.text());
    assert!(removed.json()["devices"].as_array().unwrap().is_empty());
}

#[test]
fn media_types_count_and_filter_an_older_catalog() {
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
        "count": 4,
    });
    let mut text = serde_json::to_string(&header).unwrap();
    text.push('\n');
    for line in [
        json!({"path": "2020/a.jpg", "name": "a.jpg", "day": "2020-05-20", "mtime": 1}),
        json!({"path": "clip.mov", "name": "clip.mov", "day": "2020-05-21", "mtime": 2, "kind": "video", "media_types": ["videos"]}),
        json!({"path": "shot.dng", "name": "shot.dng", "day": "2020-05-21", "mtime": 3}),
        json!({"path": "Screenshot.png", "name": "Screenshot.png", "day": "2020-05-22", "mtime": 4}),
    ] {
        text.push_str(&serde_json::to_string(&line).unwrap());
        text.push('\n');
    }
    fs::write(dir.join("photos.jsonl"), text).unwrap();
    let token = pair_with(&fix, mint(&fix)["token"].as_str().unwrap()).json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let counts = get(fix.server.port, "/v1/media-types", Some(&token));
    assert_eq!(counts.status, 200, "{}", counts.text());
    assert_eq!(counts.json()["videos"], 1);
    assert_eq!(counts.json()["raw"], 1);
    assert_eq!(counts.json()["screenshots"], 1);
    assert_eq!(counts.json()["panoramas"], 0);
    let raw = get(fix.server.port, "/v1/photos?media_type=raw", Some(&token));
    assert_eq!(raw.status, 200, "{}", raw.text());
    assert_eq!(raw.json()["count"], 1);
    assert_eq!(raw.json()["photos"][0]["path"], "shot.dng");
    assert_eq!(raw.json()["photos"][0]["kind"], "photo");
    assert_eq!(raw.json()["photos"][0]["media_types"][0], "raw");
    let videos = get(
        fix.server.port,
        "/v1/photos?media_type=videos",
        Some(&token),
    );
    assert_eq!(videos.json()["photos"][0]["kind"], "video");
    let missing = get(fix.server.port, "/v1/photos", Some(&token));
    assert_eq!(missing.status, 400, "{}", missing.text());
}

#[test]
fn organize_routes_require_a_token_and_round_trip_in_the_data_folder() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    fs::write(fix.library.path().join("a.jpg"), b"synthetic").unwrap();
    fs::write(fix.library.path().join("b.jpg"), b"synthetic").unwrap();
    let before = snapshot(fix.library.path());
    for path in [
        "/v1/events",
        "/v1/albums",
        "/v1/smart-albums",
        "/v1/smart-albums/matches?id=smart-1",
    ] {
        let open = get(fix.server.port, path, None);
        assert_eq!(open.status, 401, "{path} {}", open.text());
    }
    let denied = post(
        fix.server.port,
        "/v1/events",
        None,
        &json!({"op": "merge", "sources": ["2020-01-01", "2020-01-02"]}).to_string(),
    );
    assert_eq!(denied.status, 401, "{}", denied.text());
    let token = device_token(&fix);

    let merged = post(
        fix.server.port,
        "/v1/events",
        Some(&token),
        &json!({"op": "merge", "sources": ["2020-01-02", "2020-01-01"]}).to_string(),
    );
    assert_eq!(merged.status, 200, "{}", merged.text());
    assert_eq!(merged.json()["ops"][0]["op"], "merge");
    assert_eq!(merged.json()["ops"][0]["id"], "e1");
    let listed = get(fix.server.port, "/v1/events", Some(&token));
    assert_eq!(listed.status, 200, "{}", listed.text());
    assert_eq!(listed.json()["ops"][0]["sources"][0], "2020-01-02");
    let again = get(fix.server.port, "/v1/events", Some(&token));
    assert_eq!(again.body, listed.body);
    let undone = post(
        fix.server.port,
        "/v1/events",
        Some(&token),
        &json!({"op": "undo"}).to_string(),
    );
    assert_eq!(undone.status, 200, "{}", undone.text());
    assert!(undone.json()["ops"].as_array().unwrap().is_empty());

    let created = post(
        fix.server.port,
        "/v1/albums",
        Some(&token),
        &json!({"op": "create", "name": "Picks"}).to_string(),
    );
    assert_eq!(created.status, 200, "{}", created.text());
    let added = post(
        fix.server.port,
        "/v1/albums",
        Some(&token),
        &json!({"op": "add", "id": "album-1", "paths": ["a.jpg"]}).to_string(),
    );
    assert_eq!(added.status, 200, "{}", added.text());
    assert_eq!(added.json()["albums"][0]["members"][0], "a.jpg");
    assert_eq!(added.json()["albums"][0]["read_only"], false);
    let albums = get(fix.server.port, "/v1/albums", Some(&token));
    assert_eq!(albums.status, 200, "{}", albums.text());
    assert_eq!(albums.json()["albums"][0]["name"], "Picks");

    let flagged = post(
        fix.server.port,
        "/v1/annotations",
        Some(&token),
        &json!({"path": "a.jpg", "flagged": true}).to_string(),
    );
    assert_eq!(flagged.status, 200, "{}", flagged.text());
    assert_eq!(flagged.json()["flagged"], true);
    assert_eq!(flagged.json()["favorite"], false);

    let smart = post(
        fix.server.port,
        "/v1/smart-albums",
        Some(&token),
        &json!({
            "op": "create",
            "name": "Flagged photos",
            "match": "all",
            "rules": [{"field": "flagged", "cmp": "eq", "value": "true"}]
        })
        .to_string(),
    );
    assert_eq!(smart.status, 200, "{}", smart.text());
    assert_eq!(smart.json()["albums"][0]["id"], "smart-1");
    let key = albumen_mcp::library_scan::library_key(fix.library.path());
    let catalog = fix.home.path().join("catalog").join(&key);
    fs::create_dir_all(&catalog).unwrap();
    fs::write(
        catalog.join("photos.jsonl"),
        "{\"v\":1,\"count\":2,\"complete\":true}\n{\"path\":\"a.jpg\",\"name\":\"a.jpg\",\"day\":\"2020-01-01\",\"kind\":\"photo\"}\n{\"path\":\"b.jpg\",\"name\":\"b.jpg\",\"day\":\"2020-01-02\",\"kind\":\"photo\"}\n",
    )
    .unwrap();
    let matches = get(
        fix.server.port,
        "/v1/smart-albums/matches?id=smart-1",
        Some(&token),
    );
    assert_eq!(matches.status, 200, "{}", matches.text());
    assert_eq!(matches.json()["matches"], json!(["a.jpg"]));
    let cached = get(
        fix.server.port,
        "/v1/smart-albums/matches?id=smart-1",
        Some(&token),
    );
    assert_eq!(cached.body, matches.body);

    let events_file = fix
        .home
        .path()
        .join("events-overrides")
        .join(format!("{key}.json"));
    let albums_file = fix
        .home
        .path()
        .join("library-albums")
        .join(format!("{key}.json"));
    let smart_file = fix
        .home
        .path()
        .join("smart-albums")
        .join(format!("{key}.json"));
    assert!(events_file.starts_with(fix.home.path()));
    assert!(albums_file.is_file());
    assert!(smart_file.is_file());
    assert_eq!(snapshot(fix.library.path()), before);
}

fn contract_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/lan-contract")
}

fn contract_json(name: &str) -> Value {
    let path = contract_dir().join(name);
    let text =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|err| panic!("json {name}: {err}"))
}

fn contract_bytes(name: &str) -> Vec<u8> {
    fs::read(contract_dir().join(name)).unwrap()
}

fn bind_contract_paths(value: &mut Value, library: &str, archive: &str) {
    match value {
        Value::Object(map) => {
            for item in map.values_mut() {
                bind_contract_paths(item, library, archive);
            }
        }
        Value::Array(items) => {
            for item in items {
                bind_contract_paths(item, library, archive);
            }
        }
        Value::String(text) => {
            if text == "ALBUMEN_LIBRARY_PATH" {
                *text = library.to_string();
            } else if text == "ALBUMEN_ARCHIVE_PATH" {
                *text = archive.to_string();
            }
        }
        _ => {}
    }
}

fn without_issued_secrets(value: &Value) -> Value {
    let mut copy = value.clone();
    if let Some(map) = copy.as_object_mut() {
        map.remove("device_id");
        map.remove("token");
    }
    copy
}

/// The shared fixtures are the LAN contract. The server's JSON matches them,
/// and the phone decoders read the same files.
#[test]
fn lan_contract_fixtures_match_the_server() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("Family");
    let home = root.path().join("home");
    let archive = root.path().join("archive");
    fs::create_dir_all(library.join("2020")).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&archive).unwrap();
    fs::write(library.join("keep.txt"), b"synthetic-library-file").unwrap();
    fs::write(library.join("clip.mov"), b"synthetic-video").unwrap();
    let library_text = library.display().to_string();
    let archive_text = archive.display().to_string();

    let key = albumen_mcp::library_scan::library_key(&library);
    let catalog_dir = home.join("catalog").join(&key);
    fs::create_dir_all(&catalog_dir).unwrap();
    fs::write(
        catalog_dir.join("photos.jsonl"),
        contract_bytes("catalog.jsonl"),
    )
    .unwrap();
    let geo = albumen_mcp::geo::cache_file(&home, &library);
    fs::create_dir_all(geo.parent().unwrap()).unwrap();
    fs::write(&geo, contract_bytes("geo.jsonl")).unwrap();
    let people = home.join("vision").join(&key);
    fs::create_dir_all(&people).unwrap();
    fs::write(
        people.join("people-pets.json"),
        contract_bytes("people.response.json"),
    )
    .unwrap();
    fs::create_dir_all(home.join("annotations")).unwrap();
    fs::write(
        home.join("annotations").join(format!("{key}.json")),
        contract_bytes("annotations.response.json"),
    )
    .unwrap();
    fs::write(home.join("device-id"), b"studio-mac\n").unwrap();
    fs::write(
        home.join("paired-devices.json"),
        contract_bytes("devices.seed.json"),
    )
    .unwrap();
    fs::write(
        home.join("device-roles.json"),
        serde_json::to_vec_pretty(&json!({
            "archive": true,
            "source": false,
            "viewer": true,
            "device_name": "Studio",
            "device_type": "mac",
            "archive_directory": archive_text,
            "source_directory": null,
        }))
        .unwrap(),
    )
    .unwrap();

    let server = albumen_mcp::lan::start(&library, &home, LanOptions::testing(vec![])).unwrap();
    let token = "contract-bearer";
    let photos = get(server.port, "/v1/photos?media_type=raw", Some(token));
    assert_eq!(photos.status, 200, "{}", photos.text());
    assert_eq!(photos.json(), contract_json("photos.raw.response.json"));
    let places = get(server.port, "/v1/places", Some(token));
    assert_eq!(places.status, 200, "{}", places.text());
    assert_eq!(places.json(), contract_json("places.response.json"));
    let people_body = get(server.port, "/v1/people", Some(token));
    assert_eq!(people_body.status, 200, "{}", people_body.text());
    assert_eq!(people_body.json(), contract_json("people.response.json"));
    let kinds = get(server.port, "/v1/media-types", Some(token));
    assert_eq!(kinds.status, 200, "{}", kinds.text());
    assert_eq!(kinds.json(), contract_json("media-types.response.json"));
    let marks = get(server.port, "/v1/annotations", Some(token));
    assert_eq!(marks.status, 200, "{}", marks.text());
    assert_eq!(marks.json(), contract_json("annotations.response.json"));

    let mut devices = contract_json("devices.response.json");
    bind_contract_paths(&mut devices, &library_text, &archive_text);
    let listed = get(server.port, "/v1/devices", Some(token));
    assert_eq!(listed.status, 200, "{}", listed.text());
    assert_eq!(listed.json(), devices);

    let request = contract_json("annotations.request.json");
    let saved = post(
        server.port,
        "/v1/annotations",
        Some(token),
        &request.to_string(),
    );
    assert_eq!(saved.status, 200, "{}", saved.text());
    assert_eq!(saved.json()["path"], request["path"]);
    assert_eq!(saved.json()["favorite"], request["favorite"]);
    assert_eq!(saved.json()["rating"], request["rating"]);
    assert!(saved.json()["updated"].as_str().unwrap().contains('T'));

    let original = contract_bytes("original.bin");
    let expected = contract_json("originals.response.json");
    let sha = expected["sha256"].as_str().unwrap();
    assert_eq!(sha256_hex(&original), sha);
    let stored = request_bytes(
        server.port,
        "POST",
        "/v1/originals",
        Some(token),
        &[
            ("X-Albumen-Filename", "note.bin"),
            ("X-Albumen-Sha256", sha),
        ],
        &original,
    );
    assert_eq!(stored.status, 201, "{}", stored.text());
    assert_eq!(stored.json(), expected);
    let check = post(
        server.port,
        "/v1/originals/check",
        Some(token),
        &contract_json("originals-check.request.json").to_string(),
    );
    assert_eq!(check.status, 200, "{}", check.text());
    let mut answer = check.json();
    assert!(answer["index"]["complete"].is_boolean(), "{answer}");
    answer.as_object_mut().unwrap().remove("index");
    assert_eq!(answer, contract_json("originals-check.response.json"));
    assert_eq!(
        fs::read(library.join("keep.txt")).unwrap(),
        b"synthetic-library-file"
    );

    let minted = post(
        server.port,
        "/v1/admin/pairing",
        Some(&server.admin_token),
        "{}",
    );
    assert_eq!(minted.status, 200, "{}", minted.text());
    let mut pair_body = contract_json("pair.request.json");
    pair_body["token"] = minted.json()["token"].clone();
    let paired = post(server.port, "/v1/pair", None, &pair_body.to_string());
    assert_eq!(paired.status, 200, "{}", paired.text());
    let expected_pair = contract_json("pair.response.json");
    assert_eq!(
        without_issued_secrets(&paired.json()),
        without_issued_secrets(&expected_pair)
    );
    assert!(!paired.json()["device_id"].as_str().unwrap_or("").is_empty());
    assert!(!paired.json()["token"].as_str().unwrap_or("").is_empty());
}

#[test]
fn places_answer_changes_when_the_geo_cache_or_catalog_changes() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    let library = fix.library.path();
    let home = fix.home.path();
    let key = albumen_mcp::library_scan::library_key(library);
    let catalog_dir = home.join("catalog").join(key);
    fs::create_dir_all(&catalog_dir).unwrap();
    let catalog = catalog_dir.join("photos.jsonl");
    let text = concat!(
        "{\"v\":1,\"count\":1}\n",
        "{\"path\":\"roll/a.txt\",\"name\":\"a.txt\",\"day\":\"2020-01-02\",\"mtime\":1,\"latitude\":37.5,\"longitude\":-122.25}\n",
    );
    fs::write(&catalog, text).unwrap();
    let token = pair_with(&fix, mint(&fix)["token"].as_str().unwrap()).json()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let first = get(fix.server.port, "/v1/places", Some(&token));
    assert_eq!(first.status, 200, "{}", first.text());
    assert_eq!(first.json()["count"], 1);
    assert_eq!(first.json()["places"][0]["latitude"], 37.5);
    let cached = get(fix.server.port, "/v1/places", Some(&token));
    assert_eq!(cached.body, first.body);

    let rewritten = text.replace("37.5", "36.5");
    assert_eq!(rewritten.len(), text.len());
    fs::write(&catalog, rewritten).unwrap();
    fs::File::options()
        .write(true)
        .open(&catalog)
        .unwrap()
        .set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000),
        )
        .unwrap();
    let after_catalog = get(fix.server.port, "/v1/places", Some(&token));
    assert_eq!(after_catalog.status, 200, "{}", after_catalog.text());
    assert_eq!(after_catalog.json()["places"][0]["latitude"], 36.5);
    assert_ne!(after_catalog.body, first.body);

    let cache = albumen_mcp::geo::cache_file(home, library);
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(
        &cache,
        "{\"path\":\"roll/b.txt\",\"name\":\"b.txt\",\"latitude\":10.5,\"longitude\":-115.25}\n",
    )
    .unwrap();
    let after_geo = get(fix.server.port, "/v1/places", Some(&token));
    assert_eq!(after_geo.json()["count"], 2, "{}", after_geo.text());
    assert_eq!(after_geo.json()["places"][0]["path"], "roll/b.txt");
    assert_eq!(after_geo.json()["places"][0]["latitude"], 10.5);

    let geo_text = fs::read_to_string(&cache).unwrap();
    let geo_rewritten = geo_text.replace("10.5", "11.5");
    assert_eq!(geo_rewritten.len(), geo_text.len());
    fs::write(&cache, geo_rewritten).unwrap();
    fs::File::options()
        .write(true)
        .open(&cache)
        .unwrap()
        .set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_100),
        )
        .unwrap();
    let after_mtime = get(fix.server.port, "/v1/places", Some(&token));
    assert_eq!(
        after_mtime.json()["places"][0]["latitude"],
        11.5,
        "{}",
        after_mtime.text()
    );
    assert_ne!(after_mtime.body, after_geo.body);
}

#[test]
fn semantic_search_requires_a_token_and_keeps_vectors_in_the_data_folder() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    write_jpeg(&fix.library.path().join("red.jpg"), [220, 10, 10]);
    write_jpeg(&fix.library.path().join("blue.jpg"), [10, 10, 220]);
    let before = snapshot(fix.library.path());
    let denied = get(fix.server.port, "/v1/semantic/search?q=red&limit=5", None);
    assert_eq!(denied.status, 401, "{}", denied.text());
    let blocked = post(fix.server.port, "/v1/semantic/index", None, "{}");
    assert_eq!(blocked.status, 401, "{}", blocked.text());
    let mut embedder = albumen_mcp::semantic::FakeEmbedder::new();
    albumen_mcp::semantic::index_with(
        fix.library.path(),
        fix.home.path(),
        &mut embedder,
        None,
        true,
    )
    .unwrap();
    let cache = albumen_mcp::semantic::cache_dir(fix.home.path(), fix.library.path());
    assert!(cache.starts_with(fix.home.path()));
    assert!(cache.join("vectors.bin").is_file());
    let token = device_token(&fix);
    let first = get(
        fix.server.port,
        "/v1/semantic/search?q=red&limit=5",
        Some(&token),
    );
    assert_eq!(first.status, 200, "{}", first.text());
    assert_eq!(first.json()["matches"][0]["path"], "red.jpg");
    let second = get(
        fix.server.port,
        "/v1/semantic/search?q=red&limit=5",
        Some(&token),
    );
    assert_eq!(second.body, first.body);
    let indexed = post(
        fix.server.port,
        "/v1/semantic/index",
        Some(&token),
        &json!({"download": false}).to_string(),
    );
    assert_eq!(indexed.status, 400, "{}", indexed.text());
    assert_eq!(snapshot(fix.library.path()), before);

    let key = albumen_mcp::library_scan::library_key(fix.library.path());
    let catalog = fix.home.path().join("catalog").join(key);
    fs::create_dir_all(&catalog).unwrap();
    let mut lines = serde_json::to_string(&json!({"v": 1, "count": 2, "complete": true})).unwrap();
    lines.push('\n');
    for name in ["red.jpg", "blue.jpg"] {
        lines.push_str(
            &serde_json::to_string(&json!({"path": name, "name": name, "day": "2020-01-02"}))
                .unwrap(),
        );
        lines.push('\n');
    }
    fs::write(catalog.join("photos.jsonl"), lines).unwrap();
    let saved = post(
        fix.server.port,
        "/v1/smart-albums",
        Some(&token),
        &json!({
            "op": "create",
            "name": "Looks red",
            "match": "all",
            "rules": [{"field": "semantic", "cmp": "gte", "value": "red", "from": "0.5", "to": ""}]
        })
        .to_string(),
    );
    assert_eq!(saved.status, 200, "{}", saved.text());
    let id = saved.json()["albums"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let matches = get(
        fix.server.port,
        &format!("/v1/smart-albums/matches?id={id}"),
        Some(&token),
    );
    assert_eq!(matches.status, 200, "{}", matches.text());
    assert_eq!(matches.json()["matches"], json!(["red.jpg"]));
    assert_eq!(snapshot(fix.library.path()), before);
}

fn write_jpeg(path: &Path, color: [u8; 3]) {
    let image = image::RgbImage::from_pixel(16, 16, image::Rgb(color));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn originals_check_merges_the_upload_ledger_and_the_fingerprint_index() {
    let library = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let archive = tempfile::tempdir().unwrap();
    let indexed = b"synthetic photo already in the library".to_vec();
    let uploaded = b"synthetic photo uploaded from a phone".to_vec();
    let both = b"synthetic photo in both places".to_vec();
    fs::create_dir_all(library.path().join("2019")).unwrap();
    fs::write(library.path().join("2019/in-library.jpg"), &indexed).unwrap();
    fs::write(library.path().join("2019/both.jpg"), &both).unwrap();
    let key = albumen_mcp::library_scan::library_key(library.path());
    let catalog = home.path().join("catalog").join(&key);
    fs::create_dir_all(&catalog).unwrap();
    fs::write(
        catalog.join("photos.jsonl"),
        concat!(
            "{\"complete\":true,\"count\":2,\"v\":1}\n",
            "{\"kind\":\"photo\",\"path\":\"2019/in-library.jpg\"}\n",
            "{\"kind\":\"photo\",\"path\":\"2019/both.jpg\"}\n"
        ),
    )
    .unwrap();
    let receipts = home.path().join("receipts");
    fs::create_dir_all(&receipts).unwrap();
    fs::write(
        receipts.join("originals.jsonl"),
        format!(
            "{{\"sha256\":\"{}\"}}\n{{\"sha256\":\"{}\"}}\n",
            sha256_hex(&uploaded),
            sha256_hex(&both)
        ),
    )
    .unwrap();
    let before = snapshot(library.path());

    // A test machine can be busy; the real worker runs at background priority.
    std::env::set_var("ALBUMEN_FINGERPRINT_NICE", "0");
    let mut options = LanOptions::testing(vec![]);
    options.fingerprint = true;
    let server = albumen_mcp::lan::start(library.path(), home.path(), options).unwrap();
    let fix = Fixture {
        library,
        home,
        server,
    };

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = fs::read_to_string(fix.home.path().join("fingerprints").join("status.json"))
            .unwrap_or_default();
        if status.contains("\"complete\":true") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the index did not finish: {status}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    let minted = mint(&fix);
    let paired = pair_with(&fix, minted["token"].as_str().unwrap());
    assert_eq!(paired.status, 200, "{}", paired.text());
    let token = paired.json()["token"].as_str().unwrap().to_string();
    let chosen = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&fix.server.admin_token),
        &json!({
            "device_id": host_id(&fix),
            "roles": {"archive": true, "viewer": true, "source": false},
            "archive_directory": archive.path().display().to_string()
        })
        .to_string(),
    );
    assert_eq!(chosen.status, 200, "{}", chosen.text());

    let missing = sha256_hex(b"synthetic photo that exists nowhere");
    let wanted = [
        sha256_hex(&indexed),
        sha256_hex(&uploaded),
        sha256_hex(&both),
        missing.clone(),
        "not-a-fingerprint".to_string(),
    ];
    let check = post(
        fix.server.port,
        "/v1/originals/check",
        Some(&token),
        &json!({ "sha256": wanted }).to_string(),
    );
    assert_eq!(check.status, 200, "{}", check.text());
    let answer = check.json();
    let present: Vec<String> = answer["present"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        present,
        vec![wanted[0].clone(), wanted[1].clone(), wanted[2].clone()]
    );
    assert_eq!(answer["sources"][&wanted[0]], json!(["index"]));
    assert_eq!(answer["sources"][&wanted[1]], json!(["ledger"]));
    assert_eq!(answer["sources"][&wanted[2]], json!(["ledger", "index"]));
    assert!(answer["sources"].get(&missing).is_none());
    assert_eq!(answer["index"]["complete"], json!(true));
    assert_eq!(answer["index"]["fingerprinted"], json!(2));
    assert_eq!(answer["index"]["total"], json!(2));
    assert!(answer["index"]["index_bytes"].as_u64().unwrap() > 0);

    let info = get(fix.server.port, "/v1/library", Some(&token));
    assert_eq!(info.status, 200, "{}", info.text());
    assert_eq!(info.json()["fingerprints"]["complete"], json!(true));

    assert_eq!(
        snapshot(fix.library.path()),
        before,
        "the library is unchanged"
    );
    assert!(fix.home.path().join("fingerprints").is_dir());
    assert!(
        files_under(archive.path()).is_empty(),
        "a check does not write to the archive"
    );
}

#[test]
fn place_pins_and_their_photos_come_from_the_mac_in_small_answers() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    let key = albumen_mcp::library_scan::library_key(fix.library.path());
    let catalog_dir = fix.home.path().join("catalog").join(key);
    fs::create_dir_all(&catalog_dir).unwrap();
    let mut text = String::from("{\"v\":1,\"count\":600,\"complete\":true}\n");
    for index in 0..500 {
        text.push_str(&format!(
            "{{\"path\":\"sf/{index}.jpg\",\"name\":\"{index}.jpg\",\"day\":\"2020-01-02\",\"mtime\":1,\"latitude\":{},\"longitude\":{}}}\n",
            37.7 + (index % 10) as f64 * 0.0005,
            -122.4 + (index % 7) as f64 * 0.0005,
        ));
    }
    for index in 0..100 {
        text.push_str(&format!(
            "{{\"path\":\"paris/{index}.jpg\",\"name\":\"{index}.jpg\",\"day\":\"2020-01-03\",\"mtime\":1,\"latitude\":48.85,\"longitude\":2.35}}\n"
        ));
    }
    fs::write(catalog_dir.join("photos.jsonl"), text).unwrap();
    let before = snapshot(fix.library.path());
    let token = device_token(&fix);

    let world = get(
        fix.server.port,
        "/v1/places/clusters?columns=8",
        Some(&token),
    );
    assert_eq!(world.status, 200, "{}", world.text());
    let body = world.json();
    assert_eq!(body["total"], 600);
    assert_eq!(body["in_view"], 600);
    let pins = body["clusters"].as_array().unwrap();
    assert_eq!(pins.len(), 2, "{body}");
    assert_eq!(
        pins.iter()
            .map(|pin| pin["count"].as_u64().unwrap())
            .sum::<u64>(),
        600
    );
    assert!(world.body.len() < 2_000, "{} bytes", world.body.len());

    let sf = pins.iter().find(|pin| pin["count"] == 500).unwrap();
    let path = format!(
        "/v1/places/photos?min_lat={}&max_lat={}&min_lon={}&max_lon={}&limit=50",
        sf["min_lat"], sf["max_lat"], sf["min_lon"], sf["max_lon"]
    );
    let opened = get(fix.server.port, &path, Some(&token));
    assert_eq!(opened.status, 200, "{}", opened.text());
    assert_eq!(opened.json()["count"], 500);
    assert_eq!(opened.json()["truncated"], true);
    assert_eq!(opened.json()["ids"].as_array().unwrap().len(), 50);

    let zoomed = get(
        fix.server.port,
        "/v1/places/clusters?min_lat=48&max_lat=49&min_lon=2&max_lon=3&columns=8",
        Some(&token),
    );
    assert_eq!(zoomed.json()["in_view"], 100);
    assert_eq!(
        get(fix.server.port, "/v1/places/clusters", None).status,
        401
    );
    assert_eq!(snapshot(fix.library.path()), before);
}

#[test]
fn the_people_summary_leaves_out_photo_lists_and_one_person_brings_theirs() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    fs::write(fix.library.path().join("a.jpg"), b"a").unwrap();
    let key = albumen_mcp::library_scan::library_key(fix.library.path());
    let dir = fix.home.path().join("vision").join(&key);
    fs::create_dir_all(&dir).unwrap();
    let doc = json!({
        "version": 1,
        "processed": ["a.jpg"],
        "clusters": [
            {"id":"p1","kind":"person","name":"Ada","hidden":false,"cover_path":"a.jpg","crop_x":0.1,"crop_y":0.2,"crop_w":0.3,"crop_h":0.3,"members":["a.jpg","b.jpg","c.jpg"],"centroid":[1.0,0.0]},
            {"id":"pet","kind":"pet","species":"dog","name":"","hidden":false,"cover_path":"a.jpg","crop_x":0.0,"crop_y":0.0,"crop_w":0.2,"crop_h":0.2,"members":["d.jpg"],"centroid":[0.0,1.0]}
        ]
    });
    fs::write(
        dir.join("people-pets.json"),
        serde_json::to_vec(&doc).unwrap(),
    )
    .unwrap();
    let token = device_token(&fix);

    let summary = get(fix.server.port, "/v1/people?summary=1", Some(&token));
    assert_eq!(summary.status, 200, "{}", summary.text());
    let body = summary.json();
    let ada = &body["clusters"][0];
    assert_eq!(ada["name"], "Ada");
    assert_eq!(ada["member_count"], 3);
    assert!(ada.get("members").is_none());
    assert_eq!(ada["cover_path"], "a.jpg");
    assert_eq!(ada["crop_w"], 0.3);

    let one = get(fix.server.port, "/v1/people?id=p1", Some(&token));
    assert_eq!(one.status, 200, "{}", one.text());
    let row = &one.json()["clusters"][0];
    assert_eq!(row["members"], json!(["a.jpg", "b.jpg", "c.jpg"]));
    assert!(row.get("centroid").is_none());
    assert_eq!(
        get(fix.server.port, "/v1/people?id=nobody", Some(&token)).status,
        404
    );

    assert_eq!(
        get(fix.server.port, "/v1/people/thumb?id=p1", Some(&token)).status,
        404
    );
    let faces = dir.join("thumbs");
    fs::create_dir_all(&faces).unwrap();
    fs::write(faces.join("p1.jpg"), b"face-bytes").unwrap();
    let face = get(fix.server.port, "/v1/people/thumb?id=p1", Some(&token));
    assert_eq!(face.status, 200, "{}", face.text());
    assert_eq!(face.content_type, "image/jpeg");
    assert_eq!(face.body, b"face-bytes");
    fs::write(faces.join("p1.v2.jpg"), b"square-face").unwrap();
    let square = get(fix.server.port, "/v1/people/thumb?id=p1", Some(&token));
    assert_eq!(square.status, 200, "{}", square.text());
    assert_eq!(square.body, b"square-face");
    assert_eq!(
        get(fix.server.port, "/v1/people/thumb?id=..%2Fp1", Some(&token)).status,
        404
    );
    let renamed = post(
        fix.server.port,
        "/v1/people",
        Some(&token),
        &json!({"action":"rename","id":"p1","name":"Ada L"}).to_string(),
    );
    assert_eq!(renamed.status, 200, "{}", renamed.text());
    let again = get(fix.server.port, "/v1/people?summary=1", Some(&token));
    assert_eq!(again.json()["clusters"][0]["name"], "Ada L");
}

#[test]
fn a_phone_keeps_its_own_previews_and_the_library_stays_untouched() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    fs::create_dir_all(fix.library.path().join("2026/a")).unwrap();
    for name in ["one.jpg", "two.jpg"] {
        fs::copy(FIXTURE, fix.library.path().join("2026/a").join(name)).unwrap();
    }
    fs::write(fix.library.path().join("2026/a/notes.txt"), b"not a photo").unwrap();
    write_catalog(
        fix.home.path(),
        fix.library.path(),
        &[
            ("2026/a/one.jpg", "one.jpg", "2026-01-01"),
            ("2026/a/two.jpg", "two.jpg", "2026-01-01"),
            ("2026/a/notes.txt", "notes.txt", "2026-01-01"),
        ],
    );
    let before = snapshot(fix.library.path());
    let stop = std::sync::atomic::AtomicBool::new(false);
    let progress = albumen_mcp::grid_previews::Progress::default();
    let catalog = fix
        .home
        .path()
        .join("catalog")
        .join(albumen_mcp::library_scan::library_key(fix.library.path()))
        .join("photos.jsonl");
    let status = albumen_mcp::grid_previews::run_pass(
        fix.library.path(),
        fix.home.path(),
        &catalog,
        2,
        &stop,
        &progress,
    )
    .unwrap();
    assert_eq!((status.built, status.skipped), (2, 1));
    let token = device_token(&fix);

    assert_eq!(get(fix.server.port, "/v1/previews/pack", None).status, 401);
    let pack = get(
        fix.server.port,
        "/v1/previews/pack?after=0&limit=10",
        Some(&token),
    );
    assert_eq!(pack.status, 200);
    assert_eq!(pack.header("x-albumen-done"), Some("1"));
    assert_eq!(pack.header("x-albumen-built"), Some("2"));
    assert_eq!(pack.header("x-albumen-target"), Some("3"));
    let cursor: i64 = pack.header("x-albumen-cursor").unwrap().parse().unwrap();
    assert_eq!(cursor, 2);
    let mut offset = 0usize;
    let mut seen = Vec::new();
    while offset < pack.body.len() {
        let end = pack.body[offset..]
            .iter()
            .position(|byte| *byte == b'\n')
            .unwrap()
            + offset;
        let head: Value = serde_json::from_slice(&pack.body[offset..end]).unwrap();
        let length = head["bytes"].as_u64().unwrap() as usize;
        let bytes = &pack.body[end + 1..end + 1 + length];
        assert_eq!(&bytes[..2], &[0xff, 0xd8]);
        assert_eq!(
            head["hash"].as_str().unwrap(),
            albumen_mcp::grid_previews::content_hash(bytes)
        );
        assert!(length < 20_000);
        seen.push(head["path"].as_str().unwrap().to_string());
        offset = end + 1 + length + 1;
    }
    seen.sort();
    assert_eq!(seen, vec!["2026/a/one.jpg", "2026/a/two.jpg"]);
    let resumed = get(
        fix.server.port,
        &format!("/v1/previews/pack?after={cursor}"),
        Some(&token),
    );
    assert!(resumed.body.is_empty());
    assert_eq!(resumed.header("x-albumen-done"), Some("1"));

    let blob = get(
        fix.server.port,
        "/v1/previews/blob?path=2026/a/one.jpg",
        Some(&token),
    );
    assert_eq!(blob.status, 200);
    assert_eq!(blob.content_type, "image/jpeg");
    assert_eq!(
        get(
            fix.server.port,
            "/v1/previews/blob?path=2026/a/notes.txt",
            Some(&token)
        )
        .status,
        404
    );

    let info = get(fix.server.port, "/v1/library", Some(&token)).json();
    assert_eq!(info["previews"]["built"], 2);
    assert_eq!(info["previews"]["complete"], true);
    assert!(info["legacy_host_ids"].as_array().unwrap().is_empty());

    let geo = get(fix.server.port, "/v1/previews/geo", Some(&token));
    assert_eq!(geo.status, 200);
    let etag = geo.header("etag").unwrap().to_string();
    let again = request_extra(
        fix.server.port,
        "GET",
        "/v1/previews/geo",
        Some(&token),
        &[("If-None-Match", &etag)],
        "",
        true,
    );
    assert_eq!(again.status, 304);

    assert_eq!(snapshot(fix.library.path()), before);
    assert!(fix
        .home
        .path()
        .join("previews")
        .join("grid.sqlite")
        .is_file());
}

#[test]
fn a_mac_with_a_bad_saved_id_gets_a_new_one_and_tells_phones_the_old_one() {
    let library = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("device-id"), "=\n").unwrap();
    let server =
        albumen_mcp::lan::start(library.path(), home.path(), LanOptions::testing(vec![])).unwrap();
    let fix = Fixture {
        library,
        home,
        server,
    };
    let token = device_token(&fix);
    let info = get(fix.server.port, "/v1/library", Some(&token)).json();
    let host = info["host_id"].as_str().unwrap();
    assert_ne!(host, "=");
    assert!(host.len() >= 8);
    assert_eq!(info["legacy_host_ids"], json!(["="]));
    let again = get(fix.server.port, "/v1/library", Some(&token)).json();
    assert_eq!(again["host_id"], info["host_id"]);
}

#[test]
fn ambiguous_device_ids_are_refused_and_an_edit_lands_only_on_its_target() {
    let fix = Fixture::boot(LanOptions::testing(vec![]));
    let minted = mint(&fix);
    let paired = post(
        fix.server.port,
        "/v1/pair/claim",
        None,
        &json!({"token": minted["token"], "device_name": "iPhone", "device_type": "iphone"})
            .to_string(),
    );
    assert_eq!(paired.status, 200, "{}", paired.text());
    let token = paired.json()["token"].as_str().unwrap().to_string();
    let device_id = paired.json()["device_id"].as_str().unwrap().to_string();
    let mac_id = host_id(&fix);

    let before = get(fix.server.port, "/v1/devices", Some(&token)).json();
    for alias in ["this", ""] {
        for caller in [token.as_str(), fix.server.admin_token.as_str()] {
            let reply = post(
                fix.server.port,
                "/v1/devices/roles",
                Some(caller),
                &json!({"device_id": alias, "roles": {"archive": true, "source": false, "viewer": true}})
                    .to_string(),
            );
            assert_eq!(reply.status, 400, "{}", reply.text());
        }
    }
    let missing = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"roles": {"source": false}}).to_string(),
    );
    assert_eq!(missing.status, 400, "{}", missing.text());
    let unknown = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"device_id": "no-such-device", "roles": {"source": false}}).to_string(),
    );
    assert_eq!(unknown.status, 404, "{}", unknown.text());
    let after_refusals = get(fix.server.port, "/v1/devices", Some(&token)).json();
    assert_eq!(after_refusals["device"]["roles"], before["device"]["roles"]);
    assert_eq!(after_refusals["devices"], before["devices"]);

    // The phone edits the Mac by the Mac's real id: only the Mac changes.
    let phone_before = before["devices"][0].clone();
    let edit_mac = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"device_id": mac_id, "roles": {"archive": true, "source": true, "viewer": true}})
            .to_string(),
    );
    assert_eq!(edit_mac.status, 200, "{}", edit_mac.text());
    let edited = edit_mac.json();
    assert_eq!(edited["device"]["roles"]["source"], true);
    assert_eq!(edited["devices"][0]["roles"], phone_before["roles"]);
    assert_eq!(
        edited["devices"][0]["device_name"],
        phone_before["device_name"]
    );
    assert_eq!(
        edited["devices"][0]["device_type"],
        phone_before["device_type"]
    );

    // The phone edits itself: only the phone changes.
    let mac_roles = edited["device"]["roles"].clone();
    let edit_phone = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"device_id": device_id, "roles": {"archive": false, "source": true, "viewer": true}})
            .to_string(),
    );
    assert_eq!(edit_phone.status, 200, "{}", edit_phone.text());
    assert_eq!(edit_phone.json()["device"]["roles"], mac_roles);
    assert_eq!(edit_phone.json()["devices"][0]["roles"]["source"], true);

    // A stale queued edit loses to the newer one and is reported as a conflict.
    let version = edit_phone.json()["devices"][0]["roles_version"]
        .as_u64()
        .unwrap();
    let newer = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"device_id": device_id, "base_version": version, "roles": {"viewer": false}})
            .to_string(),
    );
    assert_eq!(newer.status, 200, "{}", newer.text());
    let stale = post(
        fix.server.port,
        "/v1/devices/roles",
        Some(&token),
        &json!({"device_id": device_id, "base_version": version, "roles": {"viewer": true, "source": false}})
            .to_string(),
    );
    assert_eq!(stale.status, 409, "{}", stale.text());
    let kept = get(fix.server.port, "/v1/devices", Some(&token)).json();
    assert_eq!(kept["devices"][0]["roles"]["viewer"], false);
    assert_eq!(kept["devices"][0]["roles"]["source"], true);
}

#[test]
fn mint_pairing_link_reads_status_file_and_pairs_a_viewer() {
    let fix = Fixture::boot(LanOptions::testing(vec!["198.51.100.8".parse().unwrap()]));
    let minted = albumen_mcp::lan::mint_pairing_link(fix.home.path()).unwrap();
    let link = minted["link"].as_str().unwrap();
    assert!(link.starts_with("albumen://pair?v=1&"), "{link}");
    let code = minted["token"].as_str().unwrap();
    assert!(!code.is_empty());

    let paired = post(
        fix.server.port,
        "/v1/pair",
        None,
        &json!({
            "token": code,
            "device_name": "Remote iPhone",
            "device_type": "iphone",
            "roles": {"archive": false, "source": false, "viewer": true}
        })
        .to_string(),
    );
    assert_eq!(paired.status, 200, "{}", paired.text());
    let token = paired.json()["token"].as_str().unwrap().to_string();

    let lib = get(fix.server.port, "/v1/library", Some(&token));
    assert_eq!(lib.status, 200, "{}", lib.text());
    let lib_json = lib.json();
    assert!(lib_json["host_id"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(lib_json["endpoints"].is_array());
}

#[test]
fn avahi_register_command_publishes_albumen_service_and_device_id() {
    let cmd = albumen_mcp::lan::avahi_register_command("Home NAS", 47821, "dev-123");
    assert_eq!(
        cmd,
        vec![
            "avahi-publish-service",
            "Home NAS",
            "_albumen._tcp",
            "47821",
            "id=dev-123",
            "txtvers=1",
        ]
    );
}
