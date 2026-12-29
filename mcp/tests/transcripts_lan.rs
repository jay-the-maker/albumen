// SPDX-License-Identifier: Apache-2.0

//! LAN sync of local video transcript sidecars.
//!
//! Verifies that `GET /v1/transcripts` requires a paired device token, serves
//! transcript sidecars stored in the data folder, supports phrase filtering,
//! and never writes inside the user's photo library folder (R2).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use albumen_mcp::lan::{LanOptions, RunningLan};
use albumen_mcp::transcripts::{
    save_library_index, save_sidecar, LibraryTranscriptEntry, LibraryTranscriptIndex,
    TranscriptRecord, TranscriptSegment,
};
use serde_json::{json, Value};

struct Fixture {
    library: tempfile::TempDir,
    home: tempfile::TempDir,
    server: RunningLan,
}

impl Fixture {
    fn boot() -> Self {
        let library = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let server = albumen_mcp::lan::start(
            library.path(),
            home.path(),
            LanOptions::testing(vec![std::net::Ipv4Addr::LOCALHOST]),
        )
        .unwrap();
        Self {
            library,
            home,
            server,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.shutdown();
    }
}

fn http_request(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: &str,
) -> (u16, Value) {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut stream = loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => {
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                break s;
            }
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => panic!("connect failed: {e}"),
        }
    };
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let length = if body.is_empty() && method == "GET" {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", body.len())
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{auth}{length}\r\n{body}"
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP header separator");
    let head = String::from_utf8_lossy(&raw[..sep]);
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let json_val: Value = serde_json::from_slice(&raw[sep + 4..]).unwrap_or(Value::Null);
    (status, json_val)
}

#[test]
fn lan_serves_transcripts_to_paired_device_and_leaves_library_untouched() {
    let fix = Fixture::boot();

    // Put a synthetic video file in the temp library and record its initial entries.
    let video_path = fix.library.path().join("sunrise-kayak.mp4");
    fs::write(&video_path, b"synthetic-video-payload").unwrap();
    let before: Vec<_> = fs::read_dir(fix.library.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();

    // Unauthenticated request is refused.
    let (unauth_status, _) = http_request(fix.server.port, "GET", "/v1/transcripts", None, "");
    assert_eq!(unauth_status, 401);

    // Pair a viewer device.
    let (mint_status, minted) = http_request(
        fix.server.port,
        "POST",
        "/v1/admin/pairing",
        Some(&fix.server.admin_token),
        "{}",
    );
    assert_eq!(mint_status, 200);
    let code = minted["token"].as_str().unwrap();
    let (pair_status, paired) = http_request(
        fix.server.port,
        "POST",
        "/v1/pair",
        None,
        &json!({"token": code, "device_name": "Viewer Phone"}).to_string(),
    );
    assert_eq!(pair_status, 200);
    let device_token = paired["token"].as_str().unwrap();

    // Save a content-addressed transcript sidecar + library index inside the data folder.
    let fp = "a".repeat(64);
    let record = TranscriptRecord {
        v: 1,
        fingerprint: fp.clone(),
        status: "ready".to_string(),
        text: "The orange kayak crossed the quiet river at sunrise.".to_string(),
        segments: vec![TranscriptSegment {
            start: 0.3,
            end: 1.02,
            text: "orange kayak".to_string(),
        }],
        language: "en_US".to_string(),
        engine: "apple-speech-analyzer".to_string(),
        engine_version: "1".to_string(),
        updated_at_ms: 1_766_970_000_000,
        attempts: 1,
        next_retry_at_ms: 0,
        last_error: None,
        content_sha256: String::new(),
    };
    save_sidecar(fix.home.path(), fix.library.path(), &record).unwrap();

    let mut items = BTreeMap::new();
    items.insert(
        "sunrise-kayak.mp4".to_string(),
        LibraryTranscriptEntry {
            fingerprint: fp,
            size: 23,
            mtime_ms: 1000,
            status: "ready".to_string(),
            text: record.text.clone(),
            segments: record.segments.clone(),
            language: "en_US".to_string(),
            updated_at_ms: record.updated_at_ms,
        },
    );
    save_library_index(
        fix.home.path(),
        fix.library.path(),
        &LibraryTranscriptIndex { v: 1, items },
    )
    .unwrap();

    // Paired phone fetches all transcripts and phrase-filtered transcripts.
    let (status, body) = http_request(
        fix.server.port,
        "GET",
        "/v1/transcripts",
        Some(device_token),
        "",
    );
    assert_eq!(status, 200);
    let list = body["items"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["path"], "sunrise-kayak.mp4");

    let (q_status, q_body) = http_request(
        fix.server.port,
        "GET",
        "/v1/transcripts?q=orange%20kayak",
        Some(device_token),
        "",
    );
    assert_eq!(q_status, 200);
    assert_eq!(q_body["items"].as_array().unwrap().len(), 1);

    let (miss_status, miss_body) = http_request(
        fix.server.port,
        "GET",
        "/v1/transcripts?q=purple%20submarine",
        Some(device_token),
        "",
    );
    assert_eq!(miss_status, 200);
    assert_eq!(miss_body["items"].as_array().unwrap().len(), 0);

    // R2: library folder stayed completely untouched.
    let after: Vec<_> = fs::read_dir(fix.library.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before, after);
}

