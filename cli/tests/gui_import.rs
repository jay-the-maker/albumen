// SPDX-License-Identifier: Apache-2.0

//! The import page calls `import` and `provenance`. The source stays byte for byte.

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
fn the_page_imports_and_shows_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let source = dir.path().join("source");
    let staging = dir.path().join("staging");
    fs::create_dir(&home).unwrap();
    fs::create_dir_all(source.join("Album")).unwrap();
    fs::create_dir(&staging).unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/jpeg-gps/IMG_0001.jpg");
    fs::copy(&fixture, source.join("Album/photo.jpg")).unwrap();
    let library = dir.path().join("library");
    fs::create_dir(&library).unwrap();
    let before = format!(
        "{} {}",
        mtime(&source.join("Album/photo.jpg")),
        sha256_hex(&source.join("Album/photo.jpg")).unwrap()
    );

    let plain = start(&library, &home, false);
    let plan_path = format!(
        "/?view=import&from={}&kind=folder&contributor=contributor-a&to={}",
        encode(source.to_str().unwrap()),
        encode(staging.to_str().unwrap())
    );
    let plan = get(&plain.url, &plan_path);
    assert!(plan.contains(">Plan</p>"), "{plan}");
    assert!(plan.contains("Plan: 1 to copy"), "{plan}");
    assert!(!staging.join("Album/photo.jpg").exists());
    shoot(&plain.url, &plan_path, "import-plan.png");
    drop(plain);

    let open = start(&library, &home, true);
    let done = get(&open.url, &plan_path);
    assert!(done.contains(">Imported</p>"), "{done}");
    assert!(done.contains("Copied 1"), "{done}");
    assert_eq!(
        fs::read(staging.join("Album/photo.jpg")).unwrap(),
        fs::read(&fixture).unwrap()
    );
    let hash = sha256_hex(&staging.join("Album/photo.jpg")).unwrap();
    let prov_path = format!(
        "/?view=provenance&sha256={hash}&to={}",
        encode(staging.to_str().unwrap())
    );
    let prov = get(&open.url, &prov_path);
    assert!(prov.contains(">Provenance</p>"), "{prov}");
    assert!(prov.contains("contributor-a"), "{prov}");
    assert!(prov.contains("folder"), "{prov}");
    assert!(prov.contains("Album"), "{prov}");
    assert!(prov.contains("<article class=\"row\""), "{prov}");
    assert_eq!(prov.matches("<article class=\"row\"").count(), 1, "{prov}");
    assert!(prov.contains("<time datetime=\""), "{prov}");
    assert!(prov.contains("<img class=\"thumb\""), "{prov}");
    assert!(prov.contains("<details id=\"raw\">"), "{prov}");
    assert!(prov.contains(&hash), "{prov}");
    let preview = get_bytes(
        &open.url,
        &format!(
            "/preview?stored=Album/photo.jpg&to={}",
            encode(staging.to_str().unwrap())
        ),
    );
    assert!(preview.starts_with(&[0xFF, 0xD8]), "preview is a JPEG");
    assert_eq!(
        format!(
            "{} {}",
            mtime(&source.join("Album/photo.jpg")),
            sha256_hex(&source.join("Album/photo.jpg")).unwrap()
        ),
        before
    );

    fs::write(
        source.join("Album/second.txt"),
        b"synthetic-reunion-second\n",
    )
    .unwrap();
    shoot(&open.url, &plan_path, "import-copied.png");
    shoot(&open.url, &prov_path, "import-provenance.png");
    let again = get(&open.url, &prov_path);
    assert_eq!(
        again.matches("<article class=\"row\"").count(),
        1,
        "{again}"
    );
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

fn get_bytes(base: &str, path: &str) -> Vec<u8> {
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
                let mut buf = Vec::new();
                if stream.read_to_end(&mut buf).is_ok() {
                    if let Some(index) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                        return buf[index + 4..].to_vec();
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
    eprintln!("import screenshot {}", out.display());
}
