// SPDX-License-Identifier: Apache-2.0

//! The sidebar lists Library, Albums, Smart Albums, and Places.
//! A window write still needs the launch token.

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
fn the_sidebar_lists_imported_and_user_albums() {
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
    fs::write(album.join("kept.jpg"), b"synthetic-sidebar-kept\n").unwrap();
    fs::write(album.join("metadata.json"), br#"{"title":"Summer"}"#).unwrap();
    fs::write(album.join("extra.jpg"), b"synthetic-sidebar-extra\n").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing
        .call(
            "import",
            &json!({
                "from": &export,
                "kind": "folder",
                "contributor": "contributor-a",
                "to": &staging,
            }),
        )
        .unwrap();
    fs::write(album.join("later.jpg"), b"synthetic-sidebar-later\n").unwrap();
    let before = sha256_hex(&album.join("kept.jpg")).unwrap();
    std::env::remove_var("ALBUMEN_HOME");

    let open = start(&library, &home);
    let raw = post_raw(
        &open.url,
        "/api/album",
        r#"{"tool":"album_add","name":"Picks","sha256s":["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]}"#,
        "",
    );
    assert!(
        raw.contains("window token refused") || raw.contains("origin refused"),
        "{raw}"
    );

    let imported = post(
        &open.url,
        "/api/album",
        &format!(
            "{{\"tool\":\"album_import\",\"from\":{},\"kind\":\"account-export\"}}",
            serde_json::Value::String(export.display().to_string())
        ),
    );
    assert!(imported.contains("\"applied\":true"), "{imported}");
    assert!(imported.contains("no provenance row"), "{imported}");
    let hash = sha256_hex(&staging.join("Trip/kept.jpg")).unwrap();
    let added = post(
        &open.url,
        "/api/album",
        &format!(
            "{{\"tool\":\"album_add\",\"name\":\"Picks\",\"sha256s\":[{}]}}",
            serde_json::Value::String(hash)
        ),
    );
    assert!(added.contains("\"applied\":true"), "{added}");

    let page = get(&open.url, "/?view=albums");
    assert!(page.contains(">Library</h2>"), "{page}");
    assert!(page.contains("Events"), "{page}");
    assert!(page.contains("Photos"), "{page}");
    assert!(page.contains(">Albums</h2>"), "{page}");
    assert!(page.contains("Smart Albums"), "{page}");
    assert!(page.contains("Places"), "{page}");
    assert!(page.contains("Summer"), "{page}");
    assert!(page.contains("Picks"), "{page}");
    let id = page
        .split("id=")
        .nth(1)
        .and_then(|part| part.split('"').next())
        .unwrap_or("");
    let detail = get(&open.url, &format!("/?view=albums&id={id}"));
    assert!(
        detail.contains("no provenance row") || detail.contains("Trip/later.jpg"),
        "{detail}"
    );
    shoot(
        &open.url,
        &format!("/?view=albums&id={id}"),
        "albums-sidebar.png",
    );
    assert_eq!(sha256_hex(&album.join("kept.jpg")).unwrap(), before);
}

fn start(library: &Path, home: &Path) -> Gui {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.args([
        "gui",
        "--library",
        library.to_str().unwrap(),
        "--port",
        "0",
        "--apply",
    ])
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
    let (headers, page) = exchange(base, "GET", "/?view=albums", "", "");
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
    assert!(bytes.starts_with(b"\x89PNG"));
    assert!(bytes.len() > 2000);
    eprintln!("albums screenshot {}", out.display());
}
