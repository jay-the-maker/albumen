// SPDX-License-Identifier: Apache-2.0

//! Needs review is a built-in smart album. Saving another rule from the
//! window requires the launch token.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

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
fn the_sidebar_shows_needs_review() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    let staging = dir.path().join("staging");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&staging).unwrap();
    let export = dir.path().join("export");
    let album = export.join("Trip");
    fs::create_dir_all(&album).unwrap();
    fs::write(album.join("photo.jpg"), exif_jpeg("2018:05:06 07:08:09")).unwrap();
    fs::write(
        album.join("photo.jpg.json"),
        br#"{"photoTakenTime":{"timestamp":"1600000000"}}"#,
    )
    .unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing
        .call(
            "import",
            &json!({
                "from": &export,
                "kind": "account-export",
                "contributor": "contributor-a",
                "to": &staging,
            }),
        )
        .unwrap();
    fs::write(album.join("extra.jpg"), b"synthetic-review-extra\n").unwrap();
    writing
        .call(
            "album_import",
            &json!({"from": &export, "kind": "account-export"}),
        )
        .unwrap();
    std::env::remove_var("ALBUMEN_HOME");

    let open = start(&library, &home);
    let raw = post_raw(
        &open.url,
        "/api/smart",
        r#"{"tool":"smart_album_put","name":"Picks","rules":{"field":"flag","cmp":"eq","value":"pick"}}"#,
        "",
    );
    assert!(
        raw.contains("window token refused") || raw.contains("origin refused"),
        "{raw}"
    );
    assert!(!home.join("smart-albums.json").exists());

    let page = get(&open.url, "/?view=smart&id=needs-review");
    assert!(page.contains("Needs review"), "{page}");
    assert!(page.contains("Capture times differ"), "{page}");
    assert!(page.contains("Missing from the library"), "{page}");
    assert!(page.contains("Smart Albums"), "{page}");
    assert!(page.contains("id=\"smart-save\""), "{page}");
    assert!(page.contains("background: #000"), "{page}");
    assert!(!page.contains("border-radius"), "{page}");
    shoot(
        &open.url,
        "/?view=smart&id=needs-review",
        "smart-needs-review.png",
    );

    let staged = staging.join("Trip/photo.jpg");
    let before = sha256_hex(&album.join("photo.jpg")).unwrap();
    let noted = post(
        &open.url,
        "/api/note",
        &format!(
            "{{\"path\":{},\"flag\":\"pick\",\"rating\":5}}",
            serde_json::Value::String(staged.display().to_string())
        ),
    );
    assert!(noted.contains("\"applied\":true"), "{noted}");
    assert!(noted.contains("\"gate\":\"window\""), "{noted}");
    let saved = post(
        &open.url,
        "/api/smart",
        r#"{"tool":"smart_album_put","name":"Picks","rules":{"field":"flag","cmp":"eq","value":"pick"}}"#,
    );
    assert!(saved.contains("\"applied\":true"), "{saved}");
    assert!(saved.contains("\"gate\":\"window\""), "{saved}");
    let id = saved
        .split("\"id\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap();
    let picks = get(&open.url, &format!("/?view=smart&id={id}"));
    assert!(picks.contains("Picks"), "{picks}");
    assert!(picks.contains("Trip/photo.jpg"), "{picks}");
    assert!(
        picks.contains(">Picks</a>") || picks.contains("Picks</a>"),
        "{picks}"
    );
    shoot(
        &open.url,
        &format!("/?view=smart&id={id}"),
        "smart-picks.png",
    );
    assert_eq!(sha256_hex(&album.join("photo.jpg")).unwrap(), before);
    assert!(home.join("smart-albums.json").is_file());
    assert!(home.join("notes.json").is_file());
    assert!(!library.join("smart-albums.json").exists());
    assert!(!export.join("smart-albums.json").exists());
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

fn get(base: &str, path: &str) -> String {
    exchange(base, "GET", path, "", "").1
}

fn post(base: &str, path: &str, body: &str) -> String {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    let (headers, page) = exchange(base, "GET", "/?view=smart", "", "");
    let cookie = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("set-cookie")
                .then(|| value.trim().split(';').next().unwrap_or("").to_string())
        })
        .unwrap_or_default();
    let csrf = page
        .split("name=\"albumen-csrf\" content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("");
    let extra = format!(
        "Origin: http://{host}\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\n"
    );
    exchange(base, "POST", path, &extra, body).1
}

fn post_raw(base: &str, path: &str, body: &str, extra: &str) -> String {
    exchange(base, "POST", path, extra, body).1
}

fn exchange(base: &str, method: &str, path: &str, extra: &str, body: &str) -> (String, String) {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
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
    assert!(bytes.starts_with(b"\x89PNG") && bytes.len() > 2000);
}

fn exif_jpeg(datetime: &str) -> Vec<u8> {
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
