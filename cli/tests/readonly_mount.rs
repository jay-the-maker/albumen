// SPDX-License-Identifier: Apache-2.0

//! Scan, search, verify, manifest, scrub, and browse finish on a library
//! whose files and directories are read-only. Albumen state stays in
//! ALBUMEN_HOME. The library tree is unchanged.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use albumen_ingest::sha256_hex;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    is_dir: bool,
    bytes: Vec<u8>,
    mtime: SystemTime,
    sha256: String,
}

struct RestoreModes {
    saved: Vec<(PathBuf, u32)>,
}

impl RestoreModes {
    fn lock_tree(root: &Path) -> Self {
        let mut saved = Vec::new();
        lock_into(root, &mut saved);
        Self { saved }
    }
}

impl Drop for RestoreModes {
    fn drop(&mut self) {
        for (path, mode) in self.saved.iter().rev() {
            let Ok(meta) = fs::symlink_metadata(path) else {
                continue;
            };
            let mut perms = meta.permissions();
            perms.set_mode(*mode);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

fn lock_into(path: &Path, saved: &mut Vec<(PathBuf, u32)>) {
    let meta = fs::symlink_metadata(path).unwrap();
    saved.push((path.to_path_buf(), meta.permissions().mode()));
    if meta.is_dir() {
        let mut children: Vec<PathBuf> = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        children.sort();
        for child in children {
            lock_into(&child, saved);
        }
    }
    let mut perms = meta.permissions();
    perms.set_mode(meta.permissions().mode() & !0o222);
    fs::set_permissions(path, perms).unwrap();
}

fn snapshot(root: &Path) -> BTreeMap<String, Node> {
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Node>) {
    let rel_dir = dir
        .strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let dir_meta = fs::symlink_metadata(dir).unwrap();
    out.insert(
        if rel_dir.is_empty() {
            ".".to_string()
        } else {
            rel_dir
        },
        Node {
            is_dir: true,
            bytes: Vec::new(),
            mtime: dir_meta.modified().unwrap(),
            sha256: String::new(),
        },
    );
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    for path in paths {
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            walk(root, &path, out);
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let bytes = fs::read(&path).unwrap();
        out.insert(
            rel,
            Node {
                is_dir: false,
                bytes,
                mtime: meta.modified().unwrap(),
                sha256: sha256_hex(&path).unwrap(),
            },
        );
    }
}

fn albumen(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.env("ALBUMEN_HOME", home);
    cmd
}

fn run(home: &Path, args: &[&str]) -> (std::process::ExitStatus, String) {
    let output = albumen(home).args(args).output().expect("run albumen");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status, text)
}

struct Browse {
    child: std::process::Child,
    url: String,
}

impl Drop for Browse {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_browse(library: &Path, home: &Path) -> Browse {
    let mut child = albumen(home)
        .args([
            "browse",
            "--library",
            library.to_str().unwrap(),
            "--no-open",
            "--port",
            "0",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let url = read_url(&mut stdout);
    Browse { child, url }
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
        if let Some(rest) = text.split("albumen browse: ").nth(1) {
            if let Some(url) = rest.split_whitespace().next() {
                if url.ends_with('/') && url.contains("127.0.0.1") {
                    return url.to_string();
                }
            }
        }
    }
    panic!(
        "browse did not print a url: {}",
        String::from_utf8_lossy(&buf)
    );
}

fn host_of(url: &str) -> &str {
    url.trim_start_matches("http://").trim_end_matches('/')
}

fn request(host: &str, path: &str, extra: &str) -> (String, Vec<u8>) {
    for _ in 0..40 {
        if let Ok(mut stream) = TcpStream::connect(host) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            if write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: {host}\r\n{extra}Connection: close\r\n\r\n"
            )
            .is_ok()
            {
                let mut buf = Vec::new();
                if stream.read_to_end(&mut buf).is_ok() {
                    if let Some(split) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&buf[..split]).to_string();
                        let payload = buf[split + 4..].to_vec();
                        if headers.contains("200") || headers.contains("401") {
                            return (headers, payload);
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("GET {path} failed");
}

fn token_from(html: &str) -> String {
    html.split("name=\"albumen-token\" content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or("")
        .to_string()
}

fn library_has_albumen_files(root: &Path) -> bool {
    snapshot(root).keys().any(|rel| {
        rel.ends_with("SHA256SUMS")
            || rel.ends_with("library-path.txt")
            || rel.contains("albumen.lock")
            || rel.ends_with(".sha256")
    })
}

#[test]
fn scan_search_verify_and_browse_finish_on_a_read_only_library() {
    let tmp = tempfile::tempdir().unwrap();
    let library = tmp.path().join("library");
    let home = tmp.path().join("home");
    fs::create_dir_all(library.join("2024").join("2024-06-01")).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(
        library.join("2024/2024-06-01/frame-1.jpg"),
        b"synthetic-readonly-original",
    )
    .unwrap();
    fs::write(library.join("note.txt"), b"synthetic-readonly-note").unwrap();

    let _modes = RestoreModes::lock_tree(&library);
    let before = snapshot(&library);

    let scan_manifest = home.join("scan.jsonl");
    let (status, text) = run(
        &home,
        &[
            "scan",
            library.to_str().unwrap(),
            "--manifest",
            scan_manifest.to_str().unwrap(),
        ],
    );
    assert!(status.success(), "{text}");

    let (status, text) = run(
        &home,
        &[
            "verify-manifest",
            "--manifest",
            scan_manifest.to_str().unwrap(),
            "--against",
            library.to_str().unwrap(),
        ],
    );
    assert!(status.success(), "{text}");

    let (status, text) = run(
        &home,
        &["ledger", "--library", library.to_str().unwrap(), "--json"],
    );
    assert!(status.success(), "{text}");
    assert!(
        text.contains("frame-1.jpg") || text.contains("note.txt"),
        "{text}"
    );

    let sums = home.join("SHA256SUMS");
    let (status, text) = run(
        &home,
        &[
            "manifest",
            library.to_str().unwrap(),
            "--out",
            sums.to_str().unwrap(),
        ],
    );
    assert!(status.success(), "{text}");
    assert!(sums.is_file(), "manifest writes SHA256SUMS under ALBUMEN_HOME");
    assert!(
        fs::read_to_string(&sums)
            .unwrap()
            .contains("  2024/2024-06-01/frame-1.jpg\n"),
        "{}",
        fs::read_to_string(&sums).unwrap()
    );

    let report_dir = home.join("scrub");
    let output = albumen(&home)
        .args([
            "scrub",
            library.to_str().unwrap(),
            "--manifest",
            sums.to_str().unwrap(),
            "--report-dir",
            report_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let scrub_text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(0), "{scrub_text}");

    let session = start_browse(&library, &home);
    let (root_headers, root_body) = request(host_of(&session.url), "/", "");
    assert!(
        root_headers.starts_with("HTTP/1.1 200"),
        "{root_headers}"
    );
    let html = String::from_utf8_lossy(&root_body);
    let token = token_from(&html);
    assert_eq!(token.len(), 64, "{html}");
    let auth = format!("Authorization: Bearer {token}\r\n");
    let (photos_headers, photos_body) =
        request(host_of(&session.url), "/v1/photos?scope=all", &auth);
    let photos = String::from_utf8_lossy(&photos_body);
    assert!(
        photos_headers.starts_with("HTTP/1.1 200"),
        "{photos_headers} {photos}"
    );
    drop(session);

    let after = snapshot(&library);
    assert_eq!(after, before, "read-only library changed");
    assert!(
        !library_has_albumen_files(&library),
        "Albumen wrote a file into the library"
    );
    assert!(home.join("SHA256SUMS").is_file());
    assert!(scan_manifest.is_file());
}
