// SPDX-License-Identifier: Apache-2.0

//! The duplicates page calls `dedup_refresh` and `duplicates`. Files stay in place.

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
fn the_page_groups_duplicates_without_removing_files() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let staging = dir.path().join("staging");
    let library = dir.path().join("library");
    let folder = dir.path().join("folder");
    let synced = dir.path().join("synced");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&staging).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir_all(folder.join("Album")).unwrap();
    fs::create_dir_all(synced.join("Album")).unwrap();
    let shared = b"synthetic-reunion-duplicate\n";
    fs::write(folder.join("Album/note.txt"), shared).unwrap();
    fs::write(synced.join("Album/note.txt"), shared).unwrap();
    fs::write(folder.join("Album/only.txt"), b"synthetic-reunion-only\n").unwrap();
    let before = format!(
        "{} {}",
        mtime(&folder.join("Album/note.txt")),
        sha256_hex(&folder.join("Album/note.txt")).unwrap()
    );

    let open = start(&library, &home, true);
    let staging_q = encode(staging.to_str().unwrap());
    let import = |from: &Path, kind: &str, contributor: &str| {
        format!(
            "/?view=import&from={}&kind={kind}&contributor={contributor}&album=Album&to={staging_q}",
            encode(from.to_str().unwrap())
        )
    };
    let first = get(&open.url, &import(&folder, "folder", "contributor-a"));
    assert!(first.contains(">Imported</p>"), "{first}");
    let second = get(
        &open.url,
        &import(&synced, "synced-folder", "contributor-b"),
    );
    assert!(second.contains("verified skip 1"), "{second}");
    let stored = fs::read(staging.join("Album/note.txt")).unwrap();
    drop(open);

    let plain = start(&library, &home, false);
    let plan_path = format!("/?view=duplicates&refresh=1&to={staging_q}");
    let plan = get(&plain.url, &plan_path);
    assert!(plan.contains(">Plan</p>"), "{plan}");
    assert!(plan.contains("No file is removed."), "{plan}");
    assert!(plan.contains("contributor-a"), "{plan}");
    assert!(plan.contains("contributor-b"), "{plan}");
    assert!(!home.join("duplicates.json").exists());
    shoot(&plain.url, &plan_path, "duplicates-plan.png");
    drop(plain);

    let open = start(&library, &home, true);
    let indexed = get(&open.url, &plan_path);
    assert!(indexed.contains(">Indexed</p>"), "{indexed}");
    assert!(indexed.contains("No file is removed."), "{indexed}");
    assert!(indexed.contains("<article class=\"row\""), "{indexed}");
    assert!(indexed.contains("<details id=\"raw\">"), "{indexed}");
    assert!(home.join("duplicates.json").is_file());
    shoot(&open.url, &plan_path, "duplicates-groups.png");

    assert_eq!(fs::read(staging.join("Album/note.txt")).unwrap(), stored);
    assert_eq!(fs::read(staging.join("Album/note.txt")).unwrap(), shared);
    assert!(staging.join("Album/only.txt").is_file());
    assert_eq!(
        format!(
            "{} {}",
            mtime(&folder.join("Album/note.txt")),
            sha256_hex(&folder.join("Album/note.txt")).unwrap()
        ),
        before
    );
    assert_eq!(fs::read(synced.join("Album/note.txt")).unwrap(), shared);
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

fn read_body(mut stream: TcpStream) -> std::io::Result<String> {
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    Ok(text.split("\r\n\r\n").nth(1).unwrap_or("").to_string())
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
    eprintln!("duplicates screenshot {}", out.display());
}
