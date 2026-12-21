// SPDX-License-Identifier: Apache-2.0

//! A large WebDAV PUT is streamed to disk. Peak RSS of `albumen-receive`
//! stays bounded while a 128 MiB body arrives.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use albumen_ingest::sha256_hex;
use base64::Engine;
use sha2::{Digest, Sha256};

const PASSWORD: &str = "receive-memory-password";
const STREAM_BYTES: u64 = 128 * 1024 * 1024;
const RSS_CAP_KB: u64 = 64 * 1024;

struct Running {
    child: Child,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn streaming_receive_keeps_rss_bounded_and_bytes_bit_exact() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let library = tmp.path().join("library");
    fs::create_dir_all(&home).unwrap();

    let port = free_port();
    let mut running = start(&library, &home, port);
    wait_for_health(port);
    let pid = running.child.id();

    let stop = Arc::new(AtomicBool::new(false));
    let peak = Arc::new(AtomicU64::new(0));
    let sampler = {
        let stop = Arc::clone(&stop);
        let peak = Arc::clone(&peak);
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Some(rss) = rss_kb(pid) {
                    peak.fetch_max(rss, Ordering::Relaxed);
                }
                thread::sleep(Duration::from_millis(20));
            }
            if let Some(rss) = rss_kb(pid) {
                peak.fetch_max(rss, Ordering::Relaxed);
            }
        })
    };

    let sha = put_stream(port, "/STREAM.BIN", STREAM_BYTES);
    stop.store(true, Ordering::Relaxed);
    sampler.join().unwrap();
    let peak_kb = peak.load(Ordering::Relaxed);
    println!("receive-memory peak_rss_kb={peak_kb} stream_bytes={STREAM_BYTES}");

    let stored = find_named(&library, "STREAM.BIN").expect("streamed original");
    assert_eq!(sha256_hex(&stored).unwrap(), sha);
    assert_eq!(fs::metadata(&stored).unwrap().len(), STREAM_BYTES);

    #[cfg(target_os = "linux")]
    {
        assert!(
            peak_kb > 0,
            "could not read RSS for albumen-receive pid {pid}"
        );
        assert!(
            peak_kb < RSS_CAP_KB,
            "peak RSS {peak_kb} KiB exceeds the {RSS_CAP_KB} KiB low-memory cap"
        );
    }

    let _ = running.child.kill();
}

fn start(library: &Path, home: &Path, port: u16) -> Running {
    let child = Command::new(env!("CARGO_BIN_EXE_albumen-receive"))
        .env("ALBUMEN_HOME", home)
        .env("ALBUMEN_RECEIVE_PASSWORD", PASSWORD)
        .args([
            "--to",
            library.to_str().unwrap(),
            "--user",
            "camera",
            "--webdav",
            &format!("127.0.0.1:{port}"),
            "--apply",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start albumen-receive");
    Running { child }
}

fn put_stream(port: u16, path: &str, length: u64) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let token = base64::engine::general_purpose::STANDARD.encode(format!("camera:{PASSWORD}"));
    let request = format!(
        "PUT {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {token}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut hasher = Sha256::new();
    let mut sent = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    while sent < length {
        let take = ((length - sent) as usize).min(buf.len());
        for (index, slot) in buf[..take].iter_mut().enumerate() {
            *slot = ((sent as usize + index) % 251) as u8;
        }
        hasher.update(&buf[..take]);
        stream.write_all(&buf[..take]).unwrap();
        sent += take as u64;
    }
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let text = String::from_utf8_lossy(&response);
    assert!(text.starts_with("HTTP/1.1 201"), "{text}");
    let digest = hasher.finalize();
    let hex = hex_of(&digest);
    assert!(text.contains(&format!("X-Albumen-Sha256: {hex}")), "{text}");
    hex
}

fn hex_of(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn rss_kb(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

fn find_named(root: &Path, name: &str) -> Option<std::path::PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.ok()?.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.file_name().and_then(|n| n.to_str()) == Some(name) {
                return Some(path);
            }
        }
    }
    None
}

fn wait_for_health(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if health_ok(port) {
            return;
        }
        if Instant::now() >= deadline {
            panic!("health check did not succeed");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn health_ok(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut raw = String::new();
    stream.read_to_string(&mut raw).is_ok() && raw.starts_with("HTTP/1.1 200")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}
