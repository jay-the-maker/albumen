// SPDX-License-Identifier: Apache-2.0

//! The people page lists ranked candidates. It does not write a name.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use image::{Rgb, RgbImage};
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
fn the_people_page_lists_candidates_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    write_square(&library.join("a-red.jpg"), [255, 0, 0], 8);
    write_square(&library.join("b-red.jpg"), [255, 0, 0], 10);
    write_square(&library.join("c-blue.jpg"), [0, 0, 255], 8);
    write_square(&library.join("d-red.jpg"), [255, 0, 0], 12);
    for name in ["a-red.jpg", "b-red.jpg", "d-red.jpg"] {
        fs::write(
            library.join(format!("{name}.json")),
            r#"{"photoTakenTime":{"timestamp":"946684800"}}"#,
        )
        .unwrap();
    }
    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing.call("faces_run", &json!({})).unwrap();
    let sheet = writing.call("contact_sheet", &json!({})).unwrap();
    let id = |file: &str| {
        let sha = sha256_hex(&library.join(file)).unwrap();
        sheet["faces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|face| face["sha256"].as_str() == Some(sha.as_str()))
            .unwrap()["face_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    writing
        .call(
            "person_confirm",
            &json!({"face_ids": [id("a-red.jpg"), id("b-red.jpg")], "name": "table-one", "confirm": true}),
        )
        .unwrap();
    writing
        .call(
            "person_confirm",
            &json!({"face_ids": [id("c-blue.jpg")], "name": "table-two", "confirm": true}),
        )
        .unwrap();
    writing.call("faces_calibrate", &json!({})).unwrap();
    writing
        .call(
            "person_set_birthdate",
            &json!({"name": "table-one", "birthdate": "1990-01-01", "confirm": true}),
        )
        .unwrap();
    std::env::remove_var("ALBUMEN_HOME");
    let before = fs::read(home.join("faces/index.json")).unwrap();

    let open = start(&library, &home);
    let page = get(&open.url, "/?view=people");
    assert!(page.contains("does not save a name"), "{page}");
    assert!(page.contains("table-one"), "{page}");
    assert!(page.contains("ready"), "{page}");
    assert!(page.contains("Age 10"), "{page}");
    assert!(page.contains("Age unknown"), "{page}");
    let host = open.url.trim_start_matches("http://").trim_end_matches('/');
    let (headers, token_page) = exchange(&open.url, "GET", "/?view=people", "", "");
    let cookie = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("set-cookie")
                .then(|| value.trim().split(';').next().unwrap_or("").to_string())
        })
        .unwrap_or_default();
    let csrf = token_page
        .split("name=\"albumen-csrf\" content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("");
    let extra = format!(
        "Origin: http://{host}\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\n"
    );
    let refused = exchange(
        &open.url,
        "POST",
        "/api/faces",
        &extra,
        r#"{"tool":"person_confirm","face_ids":["x"],"name":"table-one","confirm":true}"#,
    )
    .1;
    assert!(refused.contains("not window shortcuts"), "{refused}");
    assert_eq!(fs::read(home.join("faces/index.json")).unwrap(), before);
    shoot(&open.url, "/?view=people", "faces-people.png");
    shoot(&open.url, "/?view=people", "faces-age.png");
    let captions = get(&open.url, "/?view=export&year=2000");
    assert!(captions.contains("table-one, 10"), "{captions}");
    assert!(
        captions.contains("no confirmed name")
            || captions.contains("1 files have no confirmed name"),
        "{captions}"
    );
    shoot(&open.url, "/?view=export&year=2000", "faces-export.png");
}

fn write_square(path: &Path, color: [u8; 3], span: u32) {
    let mut image = RgbImage::from_pixel(32, 32, Rgb([0, 0, 0]));
    for y in 4..4 + span {
        for x in 4..4 + span {
            image.put_pixel(x, y, Rgb(color));
        }
    }
    image.save(path).unwrap();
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
