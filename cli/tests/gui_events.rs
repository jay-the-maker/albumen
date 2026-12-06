// SPDX-License-Identifier: Apache-2.0

//! The events window calls the same tools. Drag and split go through the
//! window token. The pictures stay byte for byte.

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
fn the_window_merges_and_splits_events() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::write(library.join("early.jpg"), dated_jpeg("2018:05:06 07:08:09")).unwrap();
    fs::write(library.join("later.jpg"), dated_jpeg("2020:09:13 12:26:40")).unwrap();
    let before = format!(
        "{} {}",
        sha256_hex(&library.join("early.jpg")).unwrap(),
        sha256_hex(&library.join("later.jpg")).unwrap()
    );
    let open = start(&library, &home);
    let page = get(&open.url, "/?view=events");
    assert!(page.contains(">Events</p>"), "{page}");
    assert!(page.contains("2018-05-06"), "{page}");
    assert!(page.contains("2020-09-13"), "{page}");
    assert!(
        page.contains("<h2>2018-05-06</h2><p class=\"span\">1 photo</p>"),
        "{page}"
    );
    assert!(
        page.contains("<h2>2020-09-13</h2><p class=\"span\">1 photo</p>"),
        "{page}"
    );
    assert!(page.contains("albumen-csrf"), "{page}");
    assert!(page.contains(">Library</h2>"), "{page}");
    assert!(page.contains("background: #000"), "{page}");
    assert!(!page.contains("border-radius"), "{page}");
    shoot(&open.url, "/?view=events", "events-days.png");

    let ids = event_ids(&page);
    assert_eq!(
        ids,
        ["day:2018-05-06", "day:2020-09-13"].as_slice(),
        "{page}"
    );
    let reversed = ["day:2020-09-13", "day:2018-05-06"];
    let ordered = post(
        &open.url,
        "/api/event",
        &format!(
            "{{\"tool\":\"event_order\",\"ids\":{}}}",
            serde_json::to_string(&reversed).unwrap()
        ),
    );
    assert!(ordered.contains("\"applied\":true"), "{ordered}");
    assert!(ordered.contains("\"gate\":\"window\""), "{ordered}");
    let reordered = get(&open.url, "/?view=events");
    assert_eq!(event_ids(&reordered), reversed.as_slice(), "{reordered}");
    let later = reordered.find("2020-09-13").unwrap();
    let earlier = reordered.find("2018-05-06").unwrap();
    assert!(later < earlier, "{reordered}");
    shoot(&open.url, "/?view=events", "events-reordered.png");

    let merged = post(
        &open.url,
        "/api/event",
        r#"{"tool":"event_merge","ids":["day:2018-05-06","day:2020-09-13"],"name":"Reunion"}"#,
    );
    assert!(merged.contains("\"applied\":true"), "{merged}");
    assert!(merged.contains("\"gate\":\"window\""), "{merged}");
    let after = get(&open.url, "/?view=events");
    assert!(after.contains("<h2>Reunion</h2>"), "{after}");
    assert!(
        after.contains("2018-05-06 – 2020-09-13 · 2 photos"),
        "{after}"
    );
    assert!(after.contains(">Split</button>"), "{after}");
    shoot(&open.url, "/?view=events", "events-merged.png");

    let later_hash = sha256_hex(&library.join("later.jpg")).unwrap();
    let id = merged
        .split("\"id\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap();
    let split = post(
        &open.url,
        "/api/event",
        &format!(
            "{{\"tool\":\"event_split\",\"id\":{},\"sha256s\":[{}],\"name\":\"2020-09-13\"}}",
            serde_json::Value::String(id.to_string()),
            serde_json::Value::String(later_hash)
        ),
    );
    assert!(split.contains("\"applied\":true"), "{split}");
    let restored = get(&open.url, "/?view=events");
    assert!(restored.contains("2018-05-06"), "{restored}");
    assert!(restored.contains("2020-09-13"), "{restored}");
    shoot(&open.url, "/?view=events", "events-split.png");

    assert_eq!(
        format!(
            "{} {}",
            sha256_hex(&library.join("early.jpg")).unwrap(),
            sha256_hex(&library.join("later.jpg")).unwrap()
        ),
        before
    );
    assert!(home.join("events.json").is_file());
    assert!(!library.join("events.json").exists());
}

fn event_ids(page: &str) -> Vec<&str> {
    page.split("data-id=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect()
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
    let (headers, page) = exchange(base, "GET", "/?view=events", "", "");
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
    eprintln!("events screenshot {}", out.display());
}

fn dated_jpeg(datetime: &str) -> Vec<u8> {
    let mut jpeg = exif_jpeg(datetime);
    jpeg.truncate(jpeg.len().saturating_sub(2));
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/jpeg-gps/IMG_0001.jpg");
    let bytes = fs::read(fixture).unwrap();
    jpeg.extend_from_slice(&bytes[2..]);
    jpeg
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
