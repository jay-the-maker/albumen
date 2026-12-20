// SPDX-License-Identifier: Apache-2.0

//! The gate page calls `apply_check`. The synthetic library stays byte for byte.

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
fn the_page_calls_apply_check_and_the_library_stays() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("reunion");
    fs::create_dir(&library).unwrap();
    fs::write(library.join("contributor-a.txt"), b"synthetic-reunion-a\n").unwrap();
    let before = fingerprint(&library);

    let plan_home = dir.path().join("plan-home");
    let open_home = dir.path().join("open-home");
    fs::create_dir(&plan_home).unwrap();
    fs::create_dir(&open_home).unwrap();

    let plan = start(&library, &plan_home, false);
    let plan_html = get(&plan.url, "/?confirm=1");
    assert!(plan_html.contains("Writes stay a plan."), "{plan_html}");
    assert!(plan_html
        .contains("This stays a plan until albumen-mcp is started with --apply or --execute."));
    assert!(plan_html.contains(">Plan</p>"));
    assert!(plan_html.contains("The library is unchanged."));

    let open = start(&library, &open_home, true);
    let waiting = get(&open.url, "/");
    assert!(waiting.contains("Waiting for you"), "{waiting}");
    assert!(waiting.contains("A name stays a plan until you pass confirm true."));
    assert!(waiting.contains("Gate open"));
    let confirmed = get(&open.url, "/?confirm=1");
    assert!(confirmed.contains("The gate is open. This check writes nothing in the library."));
    assert!(!confirmed.contains("Waiting for you"), "{confirmed}");

    let posted = post(&open.url, r#"{"action":"confirm_name","confirm":true}"#);
    assert!(posted.contains("\"applied\":true"), "{posted}");
    assert!(posted.contains("\"library_changed\":false"), "{posted}");

    assert_eq!(fingerprint(&library), before);
    shoot(&plan.url, "/?confirm=1", "gate-plan.png");
    shoot(&open.url, "/", "gate-needs-confirm.png");
    shoot(&open.url, "/?confirm=1", "gate-confirmed.png");
}

fn start(library: &Path, home: &Path, apply: bool) -> Gui {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.args(["gui", "--library", library.to_str().unwrap(), "--port", "0"])
        .env("ALBUMEN_HOME", home);
    if apply {
        cmd.arg("--apply");
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let url = read_url(&mut stdout);
    Gui { child, url }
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
    let mut stream = TcpStream::connect(host).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    read_body(stream)
}

fn post(base: &str, body: &str) -> String {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    let mut stream = TcpStream::connect(host).unwrap();
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut page = Vec::new();
    stream.read_to_end(&mut page).unwrap();
    let raw = String::from_utf8_lossy(&page);
    let (headers, html) = raw.split_once("\r\n\r\n").unwrap_or(("", ""));
    let cookie = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("set-cookie")
                .then(|| value.trim().split(';').next().unwrap_or("").to_string())
        })
        .unwrap_or_default();
    let csrf = html
        .split("name=\"albumen-csrf\" content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("")
        .to_string();
    let mut stream = TcpStream::connect(host).unwrap();
    write!(
        stream,
        "POST /api/apply-check HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    read_body(stream)
}

fn read_body(mut stream: TcpStream) -> String {
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf);
    text.split("\r\n\r\n").nth(1).unwrap_or("").to_string()
}

fn fingerprint(root: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    names.sort();
    names
        .iter()
        .map(|path| {
            format!(
                "{}  {}",
                sha256_hex(path).unwrap(),
                path.file_name().unwrap().to_string_lossy()
            )
        })
        .collect()
}

fn shoot(base: &str, path: &str, name: &str) {
    let chrome = PathBuf::from("/usr/bin/google-chrome");
    if !chrome.exists() {
        eprintln!("gate screenshot skipped: google-chrome is not installed");
        return;
    }
    let shots = PathBuf::from("/opt/cursor/artifacts");
    if !shots.is_dir() {
        eprintln!("gate screenshot skipped: /opt/cursor/artifacts is missing");
        return;
    }
    let out = shots.join(name);
    let url = format!("{}{}", base.trim_end_matches('/'), path);
    let status = Command::new(&chrome)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--hide-scrollbars",
            "--window-size=1000,720",
            "--virtual-time-budget=4000",
            &format!("--screenshot={}", out.display()),
            &url,
        ])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "chrome {:?}: {}",
        status.status,
        String::from_utf8_lossy(&status.stderr)
    );
    let bytes = fs::read(&out).unwrap();
    assert!(bytes.starts_with(b"\x89PNG"), "{name} is not a png");
    assert!(bytes.len() > 2000, "{name} is {} bytes", bytes.len());
    eprintln!("gate screenshot {}", out.display());
}
