// SPDX-License-Identifier: Apache-2.0

//! The agents page shows the stdio config. Diagnostics stays on this computer.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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
fn agents_and_diagnostics_are_local() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::write(library.join("photo.txt"), b"synthetic\n").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let open_lib = Library::new(library.clone(), false, false, false, None).unwrap();
    open_lib.call("browse", &json!({})).unwrap();
    std::env::remove_var("ALBUMEN_HOME");

    let open = start(&library, &home);
    let agents = get(&open.url, "/?view=agents");
    assert!(agents.contains("mcpServers"), "{agents}");
    assert!(agents.contains("albumen-mcp"), "{agents}");
    assert!(agents.contains("ALBUMEN_HOME"), "{agents}");
    assert!(agents.contains("does not call person_confirm"), "{agents}");
    assert!(!agents.contains("action=\"person_confirm\""));
    let page = get(&open.url, "/?view=diagnostics");
    assert!(page.contains("Job: browse"), "{page}");
    assert!(page.contains("Save report"), "{page}");
    assert!(
        page.contains("Nothing") || page.contains("this computer") || page.contains("data folder"),
        "{page}"
    );
    let report = get(&open.url, "/diagnostics-report?redact=1");
    assert!(
        report.contains("<data>") || report.contains("\"data_folder\": \"<data>\""),
        "{report}"
    );
    shoot(&open.url, "/?view=agents", "agents-panel.png");
    shoot(&open.url, "/?view=diagnostics", "diagnostics-page.png");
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
                    let raw = String::from_utf8_lossy(&buf);
                    if let Some((_, body)) = raw.split_once("\r\n\r\n") {
                        if !body.is_empty() {
                            return body.to_string();
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("GET {path} failed");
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
