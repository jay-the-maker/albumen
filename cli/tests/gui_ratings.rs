// SPDX-License-Identifier: Apache-2.0

//! The ratings window calls note_get and, on a key or a click, note_set.
//! The click is the person, so it stores the note without --apply.
//! The picture stays byte for byte.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use albumen_ingest::sha256_hex;

struct Gui {
    child: std::process::Child,
    url: String,
}

impl Drop for Gui {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_window_rates_a_picture_without_the_process_flag() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/jpeg-gps/IMG_0001.jpg");
    fs::copy(&fixture, library.join("photo.jpg")).unwrap();
    let before = format!(
        "{} {}",
        mtime(&library.join("photo.jpg")),
        sha256_hex(&library.join("photo.jpg")).unwrap()
    );

    let open = start(&library, &home, false);
    let page = get(&open.url, "/?view=ratings");
    assert!(page.contains(">Ratings</p>"), "{page}");
    assert!(page.contains("Keys 0–5"), "{page}");
    assert!(page.contains("P marks a pick"), "{page}");
    assert!(!page.contains("note_set"), "{page}");
    assert!(!page.contains("--apply"), "{page}");
    assert!(page.contains("class=\"star\""), "{page}");
    assert!(!page.contains("class=\"star on\""), "{page}");
    assert!(page.contains("data-grid=\"dark\""), "{page}");
    assert!(page.contains(">Library</h2>"), "{page}");
    assert!(page.contains("background: #000"), "{page}");
    assert!(!page.contains("border-radius"), "{page}");
    assert!(!page.contains("#8ab4f8"), "{page}");
    assert!(!page.contains("#f0d7a0"), "{page}");
    assert!(!home.join("notes.json").exists());
    shoot(&open.url, "/?view=ratings", "ratings-grid.png");

    let photo = library.join("photo.jpg");
    let saved = post(
        &open.url,
        "/api/note",
        &format!(
            "{{\"path\":{},\"rating\":4,\"flag\":\"pick\",\"favorite\":true}}",
            json_string(photo.to_str().unwrap())
        ),
    );
    assert!(saved.contains("\"applied\":true"), "{saved}");
    assert!(saved.contains("\"gate\":\"window\""), "{saved}");
    assert!(saved.contains("\"rating\":4"), "{saved}");

    let rated = get(&open.url, "/?view=ratings");
    assert_eq!(rated.matches("class=\"star on\"").count(), 4, "{rated}");
    assert!(rated.contains("Pick"), "{rated}");
    assert!(rated.contains("Favorite"), "{rated}");
    shoot(&open.url, "/?view=ratings", "ratings-rated.png");

    assert_eq!(
        format!(
            "{} {}",
            mtime(&library.join("photo.jpg")),
            sha256_hex(&library.join("photo.jpg")).unwrap()
        ),
        before
    );
    assert!(!library.join("photo.jpg.albumen.json").exists());
    assert!(home.join("notes.json").is_file());
}

fn json_string(text: &str) -> String {
    serde_json::Value::String(text.to_string()).to_string()
}

fn mtime(path: &Path) -> u64 {
    fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn start(library: &Path, home: &Path, apply: bool) -> Gui {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.args(["gui", "--library", library.to_str().unwrap(), "--port", "0"]);
    if apply {
        cmd.arg("--apply");
    }
    cmd.env("ALBUMEN_HOME", home);
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    Gui {
        child,
        url: read_url(&mut stdout),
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
        if let Some(rest) = text.split("albumen gui: ").nth(1) {
            if let Some(url) = rest.split_whitespace().next() {
                if url.ends_with('/') && url.contains("127.0.0.1") {
                    return url.to_string();
                }
            }
        }
    }
    panic!("gui did not print a url: {}", String::from_utf8_lossy(&buf));
}

fn get(base: &str, path: &str) -> String {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    for _ in 0..20 {
        if let Ok(mut stream) = TcpStream::connect(host) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            if write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
            )
            .is_ok()
            {
                if let Ok(body) = read_body(stream) {
                    if !body.is_empty() {
                        return body;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("GET {path} failed");
}

fn post(base: &str, path: &str, body: &str) -> String {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    let (headers, page) = exchange(host, "GET", "/?view=ratings", "", "");
    let cookie = headers
        .lines()
        .find_map(|line| {
            line.split_once(':').and_then(|(name, value)| {
                (name.eq_ignore_ascii_case("set-cookie"))
                    .then(|| value.trim().split(';').next().unwrap_or("").to_string())
            })
        })
        .unwrap_or_default();
    let csrf = page
        .split("name=\"albumen-csrf\" content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("")
        .to_string();
    let origin = format!("http://{host}");
    let extra = format!(
        "Origin: {origin}\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\n"
    );
    let (_headers, text) = exchange(host, "POST", path, &extra, body);
    text
}

fn exchange(host: &str, method: &str, path: &str, extra: &str, body: &str) -> (String, String) {
    for _ in 0..20 {
        if let Ok(mut stream) = TcpStream::connect(host) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let length = if method == "POST" {
                format!(
                    "Content-Type: application/json\r\nContent-Length: {}\r\n",
                    body.len()
                )
            } else {
                String::new()
            };
            if write!(
                stream,
                "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{length}{extra}Connection: close\r\n\r\n{body}"
            )
            .is_ok()
            {
                if let Ok(raw) = read_raw(stream) {
                    if let Some((headers, body)) = raw.split_once("\r\n\r\n") {
                        if !body.is_empty() || method == "POST" {
                            return (headers.to_string(), body.to_string());
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{method} {path} failed");
}

fn read_raw(mut stream: TcpStream) -> std::io::Result<String> {
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn read_body(mut stream: TcpStream) -> std::io::Result<String> {
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    Ok(text.split("\r\n\r\n").nth(1).unwrap_or("").to_string())
}

fn shoot(base: &str, path: &str, name: &str) {
    let chrome = PathBuf::from("/usr/bin/google-chrome");
    if !chrome.exists() {
        return;
    }
    let shots = PathBuf::from("/opt/cursor/artifacts");
    if !shots.is_dir() {
        return;
    }
    let out = shots.join(name);
    let url = format!("{}{}", base.trim_end_matches('/'), path);
    let status = Command::new(chrome)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--hide-scrollbars",
            "--window-size=1000,780",
            "--virtual-time-budget=3000",
            &format!("--screenshot={}", out.display()),
            &url,
        ])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let bytes = fs::read(&out).unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    assert!(bytes.len() > 2000);
    eprintln!("ratings screenshot {}", out.display());
}
