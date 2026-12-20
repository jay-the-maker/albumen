// SPDX-License-Identifier: Apache-2.0

//! `albumen browse` listens on 127.0.0.1, requires the session token, serves
//! the page embedded in the binary, and leaves the photo folder unchanged.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv6Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

use albumen_ingest::sha256_hex;
use image::{ImageBuffer, Rgb};

struct Browse {
    child: std::process::Child,
    url: String,
    drain: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Browse {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(drain) = self.drain.take() {
            let _ = drain.join();
        }
    }
}

fn drain_stdout(mut stdout: std::process::ChildStdout) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while stdout.read(&mut buf).ok().is_some_and(|n| n > 0) {}
    })
}

#[test]
fn browse_help_lists_bind_and_the_loopback_default() {
    let output = Command::new(env!("CARGO_BIN_EXE_albumen"))
        .args(["browse", "--help"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "browse --help failed: {stderr}");
    assert!(stdout.contains("--bind"), "{stdout}");
    assert!(stdout.contains("127.0.0.1"), "{stdout}");
}

#[test]
fn browse_rejects_a_bind_address_that_is_not_an_ip() {
    let output = Command::new(env!("CARGO_BIN_EXE_albumen"))
        .args(["browse", "--bind", "not-an-ip", "--no-open", "--port", "0"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid") || stderr.contains("not-an-ip") || stderr.contains("IpAddr"),
        "{stderr}"
    );
}

#[test]
fn browse_bind_flag_listens_on_loopback_and_unspecified() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    fs::create_dir(&library).unwrap();
    save_jpeg(&library.join("frame-1.jpg"), [12, 24, 36]);

    for (index, bind) in [None, Some("127.0.0.1"), Some("0.0.0.0")]
        .into_iter()
        .enumerate()
    {
        let home = dir.path().join(format!("home-{index}"));
        fs::create_dir(&home).unwrap();
        let session = start_with_bind(&library, &home, bind);
        let port = port_of(&session.url);
        let html = get(&session.url, "/").1;
        assert!(
            html.contains("albumen-browse"),
            "bind {bind:?} page: {html}"
        );
        if bind == Some("0.0.0.0") {
            let probe = TcpStream::connect(("127.0.0.1", port));
            assert!(
                probe.is_ok(),
                "0.0.0.0 bind did not accept loopback: {probe:?}"
            );
        } else {
            let other = TcpListener::bind(("127.0.0.2", port));
            assert!(
                other.is_ok(),
                "loopback browse held more than 127.0.0.1: {other:?}"
            );
        }
        drop(session);
    }
}

#[test]
fn browse_binds_loopback_requires_a_token_and_leaves_the_library_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    let photo = library.join("frame-1.jpg");
    save_jpeg(&photo, [32, 64, 128]);
    fs::write(
        library.join("frame-1.albumen.json"),
        b"{\"caption\":\"Synthetic caption\",\"keywords\":[\"fixture\"],\"rating\":4}\n",
    )
    .unwrap();
    let before = snapshot(&library);

    let session = start(&library, &home);
    let port = port_of(&session.url);
    let html = get(&session.url, "/").1;
    assert!(html.contains("albumen-browse"), "{html}");
    assert!(html.contains("LIBRARY"));
    assert!(html.contains("ALBUMS"));
    assert!(html.contains("People"));
    assert!(!html.contains("://"));
    let token = token_from(&html);
    assert_eq!(token.len(), 64);
    assert!(!html.contains("__ALBUMEN_TOKEN__"));

    let css = get(&session.url, "/browse.css").1;
    assert_eq!(css, albumen_mcp::browser::STYLES);
    let script = get(&session.url, "/browse.js").1;
    assert_eq!(script, albumen_mcp::browser::SCRIPT);
    assert!(script.contains("function visibleRange"));

    let (denied_headers, _) = get(&session.url, "/v1/library");
    assert!(
        denied_headers.starts_with("HTTP/1.1 401"),
        "{denied_headers}"
    );
    let (wrong_headers, _) = request(
        host_of(&session.url),
        "GET",
        "/v1/photos?scope=all",
        "Authorization: Bearer 0000\r\n",
        "",
    );
    assert!(wrong_headers.starts_with("HTTP/1.1 401"), "{wrong_headers}");

    let auth = format!("Authorization: Bearer {token}\r\n");
    let (ok_headers, ok_body) = request(host_of(&session.url), "GET", "/v1/library", &auth, "");
    let ok_body = text(&ok_body);
    assert!(
        ok_headers.starts_with("HTTP/1.1 200"),
        "{ok_headers} {ok_body}"
    );
    assert!(ok_body.contains("\"name\""));

    let (query_headers, _) = get(&session.url, &format!("/v1/library?access_token={token}"));
    assert!(query_headers.starts_with("HTTP/1.1 200"), "{query_headers}");

    let ready = poll_photos(&session.url, &auth);
    assert!(ready.contains("frame-1.jpg"), "{ready}");

    let (range_headers, range_body) = request(
        host_of(&session.url),
        "GET",
        "/v1/media?path=frame-1.jpg",
        &format!("{auth}Range: bytes=0-3\r\n"),
        "",
    );
    assert!(range_headers.starts_with("HTTP/1.1 206"), "{range_headers}");
    assert!(range_headers.contains("Content-Range: bytes 0-3/"));
    assert_eq!(range_body.len(), 4);

    let (thumb_headers, thumb_body) = request(
        host_of(&session.url),
        "GET",
        "/v1/thumb?path=frame-1.jpg",
        &auth,
        "",
    );
    assert!(thumb_headers.starts_with("HTTP/1.1 200"), "{thumb_headers}");
    assert!(thumb_headers.to_ascii_lowercase().contains("image/jpeg"));
    assert!(thumb_body.len() > 4);

    let (side_headers, side_body) = request(
        host_of(&session.url),
        "GET",
        "/v1/sidecars?path=frame-1.jpg",
        &auth,
        "",
    );
    let side_body = text(&side_body);
    assert!(side_headers.starts_with("HTTP/1.1 200"), "{side_headers}");
    assert!(side_body.contains("Synthetic caption"), "{side_body}");
    assert!(side_body.contains("sha256"), "{side_body}");

    let probe = TcpListener::bind(("127.0.0.2", port));
    assert!(probe.is_ok(), "browse held more than 127.0.0.1: {probe:?}");
    let v6 = TcpStream::connect((Ipv6Addr::LOCALHOST, port));
    assert!(v6.is_err(), "browse accepted an IPv6 connection");

    let status: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join("lan-server.json")).unwrap()).unwrap();
    assert_eq!(status["bind"], "127.0.0.1");

    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(snapshot(&library), before);
    assert!(home.join("library-path.txt").is_file());
    assert!(!library.join("library-path.txt").exists());
}

#[test]
fn browse_refuses_a_data_folder_inside_the_photo_folder() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("photos");
    let home = library.join("albumen-data");
    fs::create_dir_all(&home).unwrap();
    let photo = library.join("frame-1.jpg");
    save_jpeg(&photo, [8, 16, 24]);
    let before = snapshot(&library);

    let mut child = Command::new(env!("CARGO_BIN_EXE_albumen"))
        .args([
            "browse",
            "--library",
            library.to_str().unwrap(),
            "--no-open",
            "--port",
            "0",
        ])
        .env("ALBUMEN_HOME", &home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            panic!("browse kept running for a folder that contains the data folder");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(!status.success(), "{stderr}");
    assert!(
        stderr.contains("That folder contains Albumen's data folder"),
        "{stderr}"
    );
    assert!(!home.join("library-path.txt").exists());
    assert_eq!(snapshot(&library), before);
}

#[test]
fn browse_asks_for_a_folder_and_remembers_it() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    save_jpeg(&library.join("frame-1.jpg"), [90, 20, 40]);
    let before = snapshot(&library);

    let session = start_without_library(&home);
    let html = get(&session.url, "/").1;
    let token = token_from(&html);
    let auth = format!("Authorization: Bearer {token}\r\n");
    let (status_headers, status_body) =
        request(host_of(&session.url), "GET", "/browse/status", &auth, "");
    let status_body = text(&status_body);
    assert!(
        status_headers.starts_with("HTTP/1.1 200"),
        "{status_headers}"
    );
    assert!(status_body.contains("\"ready\":false"), "{status_body}");
    let (open_headers, _) = request(
        host_of(&session.url),
        "POST",
        "/browse/library",
        &format!("{auth}Content-Type: application/json\r\n"),
        &format!(
            "{{\"path\":{}}}",
            serde_json::to_string(library.to_str().unwrap()).unwrap()
        ),
    );
    assert!(open_headers.starts_with("HTTP/1.1 200"), "{open_headers}");

    let mut ready = String::new();
    let start_at = Instant::now();
    while start_at.elapsed() < Duration::from_secs(5) {
        let (headers, body) = request(host_of(&session.url), "GET", "/v1/library", &auth, "");
        if headers.starts_with("HTTP/1.1 200") {
            ready = text(&body);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ready.contains("library"), "{ready}");
    let saved = fs::read_to_string(home.join("library-path.txt")).unwrap();
    assert!(saved.contains("library"));
    assert_eq!(snapshot(&library), before);
    drop(session);

    let again = start_without_library(&home);
    let again_html = get(&again.url, "/").1;
    let again_token = token_from(&again_html);
    let (headers, body) = request(
        host_of(&again.url),
        "GET",
        "/browse/status",
        &format!("Authorization: Bearer {again_token}\r\n"),
        "",
    );
    let body = text(&body);
    assert!(headers.starts_with("HTTP/1.1 200"), "{headers} {body}");
    assert!(body.contains("\"ready\":true"), "{body}");
}

#[test]
fn browse_without_a_library_serves_the_setup_page() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir(&home).unwrap();
    let session = start_without_library(&home);
    let (headers, html) = get(&session.url, "/");
    assert!(headers.starts_with("HTTP/1.1 200"), "{headers}");
    assert!(
        html.contains("Choose the folder that holds the photos"),
        "{html}"
    );
    assert!(html.contains("albumen-token"), "{html}");
    let token = token_from(&html);
    let (status_headers, status_body) = request(
        host_of(&session.url),
        "GET",
        "/browse/status",
        &format!("Authorization: Bearer {token}\r\n"),
        "",
    );
    let status_body = text(&status_body);
    assert!(
        status_headers.starts_with("HTTP/1.1 200"),
        "{status_headers}"
    );
    assert!(status_body.contains("\"ready\":false"), "{status_body}");
}

#[test]
fn browse_setup_saves_a_library_and_serves_it() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    save_jpeg(&library.join("frame-1.jpg"), [40, 80, 120]);
    let before = snapshot(&library);

    let session = start_without_library(&home);
    let html = get(&session.url, "/").1;
    let token = token_from(&html);
    let auth = format!("Authorization: Bearer {token}\r\n");
    let (open_headers, open_body) = request(
        host_of(&session.url),
        "POST",
        "/api/setup/library",
        &format!("{auth}Content-Type: application/json\r\n"),
        &format!(
            "{{\"path\":{}}}",
            serde_json::to_string(library.to_str().unwrap()).unwrap()
        ),
    );
    let open_body = text(&open_body);
    assert!(
        open_headers.starts_with("HTTP/1.1 200"),
        "{open_headers} {open_body}"
    );
    let saved = fs::read_to_string(home.join("browse.json")).unwrap();
    assert!(saved.contains("library"), "{saved}");
    let page = get(&session.url, "/").1;
    assert!(page.contains("albumen-browse"), "{page}");
    assert!(page.contains("LIBRARY"), "{page}");
    let ready = poll_photos(&session.url, &auth);
    assert!(ready.contains("frame-1.jpg"), "{ready}");
    assert_eq!(snapshot(&library), before);
}

#[test]
fn browse_setup_rejects_a_folder_that_contains_the_data_folder() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("photos");
    let home = library.join("albumen-data");
    fs::create_dir_all(&home).unwrap();
    let photo = library.join("frame-1.jpg");
    save_jpeg(&photo, [8, 16, 24]);
    let before = sha256_hex(&photo).unwrap();

    let session = start_without_library(&home);
    let html = get(&session.url, "/").1;
    let token = token_from(&html);
    let (headers, body) = request(
        host_of(&session.url),
        "POST",
        "/api/setup/library",
        &format!("Authorization: Bearer {token}\r\nContent-Type: application/json\r\n"),
        &format!(
            "{{\"path\":{}}}",
            serde_json::to_string(library.to_str().unwrap()).unwrap()
        ),
    );
    let body = text(&body);
    assert!(headers.starts_with("HTTP/1.1 400"), "{headers} {body}");
    assert!(
        body.contains("That folder contains Albumen's data folder"),
        "{body}"
    );
    assert!(!home.join("browse.json").exists());
    assert_eq!(sha256_hex(&photo).unwrap(), before);
}

#[test]
fn browse_setup_accepts_a_library_path_with_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("photo library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    save_jpeg(&library.join("frame-1.jpg"), [12, 48, 96]);
    let before = snapshot(&library);

    let session = start_without_library(&home);
    let html = get(&session.url, "/").1;
    let token = token_from(&html);
    let auth = format!("Authorization: Bearer {token}\r\n");
    let (headers, body) = request(
        host_of(&session.url),
        "POST",
        "/api/setup/library",
        &format!("{auth}Content-Type: application/json\r\n"),
        &format!(
            "{{\"path\":{}}}",
            serde_json::to_string(library.to_str().unwrap()).unwrap()
        ),
    );
    let body = text(&body);
    assert!(headers.starts_with("HTTP/1.1 200"), "{headers} {body}");
    let saved = fs::read_to_string(home.join("browse.json")).unwrap();
    assert!(saved.contains("photo library"), "{saved}");
    let ready = poll_photos(&session.url, &auth);
    assert!(ready.contains("frame-1.jpg"), "{ready}");
    let page = get(&session.url, "/").1;
    assert!(page.contains("LIBRARY"), "{page}");
    assert_eq!(snapshot(&library), before);
}

fn start(library: &Path, home: &Path) -> Browse {
    start_with_bind(library, home, None)
}

fn start_with_bind(library: &Path, home: &Path, bind: Option<&str>) -> Browse {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.args([
        "browse",
        "--library",
        library.to_str().unwrap(),
        "--no-open",
        "--port",
        "0",
    ]);
    if let Some(bind) = bind {
        cmd.args(["--bind", bind]);
    }
    cmd.env("ALBUMEN_HOME", home)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let url = read_url(&mut stdout);
    Browse {
        child,
        url,
        drain: Some(drain_stdout(stdout)),
    }
}

fn start_without_library(home: &Path) -> Browse {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.args(["browse", "--no-open", "--port", "0"])
        .env("ALBUMEN_HOME", home)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let url = read_url(&mut stdout);
    Browse {
        child,
        url,
        drain: Some(drain_stdout(stdout)),
    }
}

fn read_url(stdout: &mut impl Read) -> String {
    let mut buf = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let mut byte = [0u8; 1];
        if stdout.read(&mut byte).unwrap() == 0 {
            break;
        }
        buf.push(byte[0]);
        let text = String::from_utf8_lossy(&buf);
        if let Some(rest) = text.split("albumen browse: ").nth(1) {
            if let Some(url) = rest.split_whitespace().next() {
                if url.ends_with('/') && url.contains("127.0.0.1") {
                    return url.to_string();
                }
            }
        }
    }
    panic!(
        "browse did not print a url: {}",
        String::from_utf8_lossy(&buf)
    );
}

fn host_of(url: &str) -> &str {
    url.trim_start_matches("http://").trim_end_matches('/')
}

fn port_of(url: &str) -> u16 {
    host_of(url).rsplit(':').next().unwrap().parse().unwrap()
}

fn token_from(html: &str) -> String {
    html.split("name=\"albumen-token\" content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("")
        .to_string()
}

fn get(base: &str, path: &str) -> (String, String) {
    let (headers, body) = request(host_of(base), "GET", path, "", "");
    (headers, text(&body))
}

fn text(body: &[u8]) -> String {
    String::from_utf8_lossy(body).into_owned()
}

fn request(host: &str, method: &str, path: &str, extra: &str, body: &str) -> (String, Vec<u8>) {
    for _ in 0..40 {
        if let Ok(mut stream) = TcpStream::connect(host) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let length = if method == "POST" {
                format!("Content-Length: {}\r\n", body.len())
            } else {
                String::new()
            };
            if write!(
                stream,
                "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{length}{extra}Connection: close\r\n\r\n{body}"
            )
            .is_ok()
            {
                let mut buf = Vec::new();
                if stream.read_to_end(&mut buf).is_ok() {
                    if let Some(split) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&buf[..split]).to_string();
                        let payload = buf[split + 4..].to_vec();
                        if headers.contains("200")
                            || headers.contains("401")
                            || headers.contains("206")
                            || headers.contains("400")
                            || headers.contains("403")
                        {
                            return (headers, payload);
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("{method} {path} failed");
}

fn poll_photos(base: &str, auth: &str) -> String {
    let start = Instant::now();
    let mut last = String::new();
    while start.elapsed() < Duration::from_secs(15) {
        let (headers, body) = request(
            host_of(base),
            "GET",
            "/v1/photos?scope=all&limit=20",
            auth,
            "",
        );
        last = text(&body);
        if headers.starts_with("HTTP/1.1 200") && last.contains("frame-1.jpg") {
            return last;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    last
}

fn save_jpeg(path: &Path, color: [u8; 3]) {
    let image: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_pixel(24, 24, Rgb(color));
    image.save(path).unwrap();
}

fn snapshot(root: &Path) -> BTreeMap<String, (u64, u128, String)> {
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, (u64, u128, String)>) {
    let entries = fs::read_dir(dir).unwrap();
    let mut paths: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
    paths.sort();
    for path in paths {
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.file_type().is_symlink() {
            out.insert(rel, (0, 0, "symlink".to_string()));
            continue;
        }
        if meta.is_dir() {
            walk(root, &path, out);
            continue;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let hash = sha256_hex(&path).unwrap_or_else(|_| "unreadable".to_string());
        out.insert(rel, (meta.len(), modified, hash));
    }
}
