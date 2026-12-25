// SPDX-License-Identifier: Apache-2.0

//! The paths page calls `paths` and `paths_set`. The photo folder stays.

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
fn the_page_calls_paths_and_shows_a_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("reunion");
    let staging = dir.path().join("staging");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&staging).unwrap();
    fs::write(library.join("contributor-a.txt"), b"synthetic-reunion-a\n").unwrap();
    let before = fingerprint(&library);

    let plain = start(&library, &home, false);
    let defaults = get(&plain.url, "/?view=paths");
    assert!(
        defaults.contains(&format!("default: {}", home.display())),
        "{defaults}"
    );
    assert!(defaults.contains(&home.display().to_string()), "{defaults}");
    assert!(defaults.contains("Unset"), "{defaults}");
    assert!(defaults.contains(">Paths</p>"), "{defaults}");
    assert!(!home.join("paths.json").exists());

    let plan = get(
        &plain.url,
        &format!("/?view=paths&staging={}", encode(staging.to_str().unwrap())),
    );
    assert!(plan.contains(">Plan</p>"), "{plan}");
    assert!(plan.contains("This is a plan."), "{plan}");
    assert!(!home.join("paths.json").exists());
    shoot(&plain.url, "/?view=paths", "paths-defaults.png");
    shoot(
        &plain.url,
        &format!("/?view=paths&staging={}", encode(staging.to_str().unwrap())),
        "paths-plan.png",
    );

    let open = start(&library, &home, true);
    let saved = get(
        &open.url,
        &format!("/?view=paths&staging={}", encode(staging.to_str().unwrap())),
    );
    assert!(saved.contains(">Saved</p>"), "{saved}");
    assert!(saved.contains("saved"), "{saved}");
    assert!(saved.contains(&shown_path(&staging)));
    assert!(home.join("paths.json").is_file());

    let inside = library.join("nested");
    fs::create_dir(&inside).unwrap();
    let refused = get(
        &open.url,
        &format!("/?view=paths&data_dir={}", encode(inside.to_str().unwrap())),
    );
    assert!(refused.contains(">Refused</p>"), "{refused}");
    assert!(refused.contains("inside source"), "{refused}");
    assert!(
        refused.contains(&format!("default: {}", home.display())),
        "{refused}"
    );
    assert!(
        refused.contains(&shown_path(&library)),
        "{refused}"
    );
    assert!(refused.contains("The photo folder is unchanged."));

    let posted = post(
        &plain.url,
        &format!(
            "{{\"data_dir\":\"{}\"}}",
            inside
                .display()
                .to_string()
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
        ),
    );
    assert!(posted.contains("inside source"), "{posted}");

    assert_eq!(fingerprint(&library), before);
    assert!(!library.join("paths.json").exists());
    shoot(
        &open.url,
        &format!("/?view=paths&staging={}", encode(staging.to_str().unwrap())),
        "paths-saved.png",
    );
    shoot(
        &open.url,
        &format!("/?view=paths&data_dir={}", encode(inside.to_str().unwrap())),
        "paths-refused.png",
    );
}

/// The path as the page shows it. On Windows, canonicalize adds a `\\?\` prefix
/// that Albumen removes before it shows or remembers a path.
fn shown_path(path: &Path) -> String {
    albumen_mcp::browser::simplified_path(&path.canonicalize().unwrap().display().to_string())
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
    let mut last = None;
    for _ in 0..20 {
        match TcpStream::connect(host) {
            Ok(mut stream) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                if write!(
                    stream,
                    "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
                )
                .is_err()
                {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                match read_body(stream) {
                    Ok(body) if !body.is_empty() => return body,
                    Ok(_) => {}
                    Err(err) => last = Some(err),
                }
            }
            Err(err) => last = Some(err),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("GET {path} failed: {last:?}");
}

fn post(base: &str, body: &str) -> String {
    let host = base.trim_start_matches("http://").trim_end_matches('/');
    let mut stream = TcpStream::connect(host).unwrap();
    write!(
        stream,
        "GET /?view=paths HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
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
        "POST /api/paths-set HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: {cookie}\r\nx-albumen: 1\r\nx-albumen-csrf: {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    read_body(stream).unwrap()
}

fn read_body(mut stream: TcpStream) -> std::io::Result<String> {
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    Ok(text.split("\r\n\r\n").nth(1).unwrap_or("").to_string())
}

fn fingerprint(root: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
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

fn encode(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn shoot(base: &str, path: &str, name: &str) {
    let chrome = PathBuf::from("/usr/bin/google-chrome");
    if !chrome.exists() {
        eprintln!("paths screenshot skipped: google-chrome is not installed");
        return;
    }
    let shots = PathBuf::from("/opt/cursor/artifacts");
    if !shots.is_dir() {
        eprintln!("paths screenshot skipped: /opt/cursor/artifacts is missing");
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
            "--window-size=1000,780",
            "--virtual-time-budget=3000",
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
    eprintln!("paths screenshot {}", out.display());
}
