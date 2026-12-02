// SPDX-License-Identifier: Apache-2.0

//! A raw POST is not the person at the window. The shortcut applies nothing
//! without the launch token and a local Origin, and it never applies a
//! confirm-tier write.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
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
fn a_post_without_the_window_token_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::write(library.join("photo.jpg"), [0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
    let before = sha256_hex(&library.join("photo.jpg")).unwrap();
    let open = start(&library, &home);
    let photo = library.join("photo.jpg");
    let body = format!(
        "{{\"path\":{},\"rating\":5}}",
        serde_json::Value::String(photo.display().to_string())
    );

    let raw = post_raw(&open.url, "/api/note", &body, "");
    assert!(
        raw.contains("window token refused") || raw.contains("origin refused"),
        "{raw}"
    );
    assert!(!home.join("notes.json").exists());

    let (headers, page) = get_raw(&open.url, "/?view=ratings");
    let cookie = set_cookie(&headers);
    let csrf = csrf_token(&page);
    let bad = post_raw(
        &open.url,
        "/api/note",
        &body,
        &format!(
            "Origin: http://evil.example\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\n"
        ),
    );
    assert!(bad.contains("origin refused"), "{bad}");
    assert!(!home.join("notes.json").exists());

    let host = open.url.trim_start_matches("http://").trim_end_matches('/');
    let confirm = post_raw(
        &open.url,
        "/api/note",
        "{\"action\":\"person_confirm\",\"confirm\":true}",
        &format!(
            "Origin: http://{host}\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\n"
        ),
    );
    assert!(confirm.contains("not window shortcuts"), "{confirm}");
    let propagate = post_raw(
        &open.url,
        "/api/event",
        "{\"tool\":\"person_propagate\",\"confirm\":true}",
        &format!(
            "Origin: http://{host}\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\n"
        ),
    );
    assert!(propagate.contains("not window shortcuts"), "{propagate}");
    let birthdate = post_raw(
        &open.url,
        "/api/event",
        "{\"tool\":\"person_set_birthdate\",\"confirm\":true}",
        &format!(
            "Origin: http://{host}\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\n"
        ),
    );
    assert!(birthdate.contains("not window shortcuts"), "{birthdate}");
    assert!(!home.join("notes.json").exists());
    assert!(!home.join("events.json").exists());
    assert_eq!(sha256_hex(&library.join("photo.jpg")).unwrap(), before);
}

fn start(library: &Path, home: &Path) -> Gui {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.args(["gui", "--library", library.to_str().unwrap(), "--port", "0"])
        .env("ALBUMEN_HOME", home)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap();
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

fn get_raw(base: &str, path: &str) -> (String, String) {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    request(host, "GET", path, "", "")
}

fn post_raw(base: &str, path: &str, body: &str, extra: &str) -> String {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    request(host, "POST", path, extra, body).1
}

fn request(host: &str, method: &str, path: &str, extra: &str, body: &str) -> (String, String) {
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
                let mut buf = Vec::new();
                if stream.read_to_end(&mut buf).is_ok() {
                    let raw = String::from_utf8_lossy(&buf);
                    if let Some((headers, body)) = raw.split_once("\r\n\r\n") {
                        if !body.is_empty() {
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

fn set_cookie(headers: &str) -> String {
    headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("set-cookie")
                .then(|| value.trim().split(';').next().unwrap_or("").to_string())
        })
        .unwrap_or_default()
}

fn csrf_token(page: &str) -> String {
    page.split("name=\"albumen-csrf\" content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("")
        .to_string()
}
