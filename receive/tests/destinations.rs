// SPDX-License-Identifier: Apache-2.0

//! Destination listing and placement on the camera receiver.
//!
//! The library commit path is covered by the other receiver tests.

use std::fs;
use std::net::SocketAddr;
use std::path::Path;

use albumen_ingest::import_dest::{register, LiveVolumeProbe, NewDestination};
use albumen_receive::{listen, Settings};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[tokio::test]
async fn destination_routes_list_place_and_refuse_removal() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let library = tmp.path().join("library");
    let photos = tmp.path().join("photos");
    let offline = tmp.path().join("offline");
    let readonly = tmp.path().join("readonly");
    let tight = tmp.path().join("tight");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&photos).unwrap();
    fs::create_dir_all(&offline).unwrap();
    fs::create_dir_all(&readonly).unwrap();
    fs::create_dir_all(&tight).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);

    let online = register(
        &home,
        &spec(&photos, "Camera roll", 0),
        &LiveVolumeProbe,
        false,
    )
    .unwrap();
    let gone = register(&home, &spec(&offline, "Away", 0), &LiveVolumeProbe, false).unwrap();
    let locked = register(
        &home,
        &spec(&readonly, "Locked", 0),
        &LiveVolumeProbe,
        false,
    )
    .unwrap();
    let full = register(
        &home,
        &NewDestination {
            reserve_bytes: u64::MAX,
            ..spec(&tight, "Full", 0)
        },
        &LiveVolumeProbe,
        false,
    )
    .unwrap();
    fs::remove_dir(&offline).unwrap();
    let _restore = ModeGuard(readonly.clone());
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut perms = fs::metadata(&readonly).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(0o555);
    }
    fs::set_permissions(&readonly, perms).unwrap();
    // On Windows the read-only attribute does not stop new files in a folder,
    // so deny Everyone the right to add files, which is what a locked folder means.
    #[cfg(windows)]
    deny_new_files(&readonly);

    let listening = listen(
        Settings {
            library,
            user: "camera".into(),
            password: "roll".into(),
            member: None,
        },
        Some("127.0.0.1:0".parse().unwrap()),
        None,
        None,
    )
    .await
    .unwrap();
    let addr = listening.webdav.unwrap();

    let listed = exchange(addr, "GET", "/albumen/destinations", &[], b"").await;
    assert!(listed.starts_with("HTTP/1.1 200 "), "{listed}");
    let body = body_of(&listed);
    let json: serde_json::Value = serde_json::from_str(body).unwrap();
    let rows = json["destinations"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(status_of(rows, &online.id), "online");
    assert!(rows
        .iter()
        .any(|row| row["id"] == online.id && row["free_bytes"].as_u64().unwrap() > 0));
    assert_eq!(status_of(rows, &gone.id), "offline");
    assert_eq!(status_of(rows, &locked.id), "read_only");
    assert_eq!(status_of(rows, &full.id), "low_space");
    assert_eq!(rows[0]["layout"], "{YYYY}/{YYYY-MM-DD}");
    assert_eq!(rows[0]["dedup_across_names"], false);

    let missing = put(
        addr,
        "/IMG_0001.JPG",
        &online_headers("missing-id"),
        b"bytes",
    )
    .await;
    assert!(missing.starts_with("HTTP/1.1 404 "), "{missing}");

    let away = put(addr, "/IMG_0001.JPG", &online_headers(&gone.id), b"bytes").await;
    assert!(away.starts_with("HTTP/1.1 503 "), "{away}");
    assert!(body_of(&away).contains("offline"), "{away}");

    let denied = put(addr, "/IMG_0001.JPG", &online_headers(&locked.id), b"bytes").await;
    assert!(denied.starts_with("HTTP/1.1 503 "), "{denied}");
    assert!(body_of(&denied).contains("read_only"), "{denied}");

    let cramped = put(addr, "/IMG_0001.JPG", &online_headers(&full.id), b"bytes").await;
    assert!(cramped.starts_with("HTTP/1.1 503 "), "{cramped}");
    assert!(body_of(&cramped).contains("low_space"), "{cramped}");

    let bytes = b"destination-original";
    let sha = albumen_ingest::sha256_hex(&write_temp(tmp.path(), bytes)).unwrap();
    let stored = put(
        addr,
        "/DCIM/IMG_0001.JPG",
        &online_headers(&online.id),
        bytes,
    )
    .await;
    assert!(stored.starts_with("HTTP/1.1 201 "), "{stored}");
    assert_eq!(
        header(&stored, "X-Albumen-Sha256").as_deref(),
        Some(sha.as_str())
    );
    assert_eq!(
        header(&stored, "X-Albumen-Result").as_deref(),
        Some("stored")
    );
    assert_eq!(
        header(&stored, "X-Albumen-Stored-Path").as_deref(),
        Some("2020/2020-05-20/IMG_0001.JPG")
    );
    assert_eq!(
        fs::read(photos.join("2020/2020-05-20/IMG_0001.JPG")).unwrap(),
        bytes
    );
    assert!(
        albumen_names(&photos).is_empty(),
        "{:?}",
        albumen_names(&photos)
    );
    assert!(home.join("import-receipts.jsonl").is_file());
    assert!(home
        .join("import-indexes")
        .join(format!("{}.json", online.id))
        .is_file());

    let retry = put(addr, "/IMG_0001.JPG", &online_headers(&online.id), bytes).await;
    assert!(retry.starts_with("HTTP/1.1 409 "), "{retry}");
    assert_eq!(
        header(&retry, "X-Albumen-Result").as_deref(),
        Some("already_present")
    );
    assert_eq!(
        header(&retry, "X-Albumen-Sha256").as_deref(),
        Some(sha.as_str())
    );
    assert_eq!(
        header(&retry, "X-Albumen-Stored-Path").as_deref(),
        Some("2020/2020-05-20/IMG_0001.JPG")
    );

    let adjustment = put(
        addr,
        "/IMG_0001.adjustment",
        &online_headers(&online.id),
        b"edits",
    )
    .await;
    assert!(adjustment.starts_with("HTTP/1.1 201 "), "{adjustment}");
    assert_eq!(
        header(&adjustment, "X-Albumen-Stored-Path").as_deref(),
        Some("2020/2020-05-20/IMG_0001.AAE")
    );
    assert_eq!(
        fs::read(photos.join("2020/2020-05-20/IMG_0001.AAE")).unwrap(),
        b"edits"
    );

    let deleted = exchange(
        addr,
        "DELETE",
        "/IMG_0001.JPG",
        &[("X-Albumen-Destination", online.id.as_str())],
        b"",
    )
    .await;
    assert!(deleted.starts_with("HTTP/1.1 405 "), "{deleted}");
    let moved = exchange(
        addr,
        "MOVE",
        "/IMG_0001.JPG",
        &[
            ("X-Albumen-Destination", online.id.as_str()),
            ("Destination", "/other.JPG"),
        ],
        b"",
    )
    .await;
    assert!(moved.starts_with("HTTP/1.1 405 "), "{moved}");
    assert_eq!(
        fs::read(photos.join("2020/2020-05-20/IMG_0001.JPG")).unwrap(),
        bytes
    );
}

fn spec(root: &Path, label: &str, reserve: u64) -> NewDestination {
    NewDestination {
        label: label.to_string(),
        root: root.to_path_buf(),
        layout: None,
        undated_folder: None,
        timezone: None,
        dedup_across_names: false,
        reserve_bytes: reserve,
        reserve_percent: 0,
    }
}

fn online_headers(id: &str) -> Vec<(String, String)> {
    vec![
        ("X-Albumen-Destination".into(), id.into()),
        ("X-Albumen-Item-Id".into(), "item-1".into()),
        ("X-Albumen-Device".into(), "phone".into()),
        ("X-Albumen-Capture-Day".into(), "2020-05-20".into()),
    ]
}

async fn put(addr: SocketAddr, path: &str, headers: &[(String, String)], body: &[u8]) -> String {
    let pairs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    exchange(addr, "PUT", path, &pairs, body).await
}

async fn exchange(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> String {
    let mut socket = TcpStream::connect(addr).await.unwrap();
    let token = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"camera:roll");
    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {token}\r\n");
    for (name, value) in headers {
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    socket.write_all(request.as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
    let mut response = Vec::new();
    match socket.read_to_end(&mut response).await {
        Ok(_) => {}
        Err(err)
            if err.kind() == std::io::ErrorKind::ConnectionReset
                && response.starts_with(b"HTTP/1.1") => {}
        Err(err) => panic!("read response: {err}"),
    }
    String::from_utf8_lossy(&response).into_owned()
}

fn header(response: &str, name: &str) -> Option<String> {
    let head = response.split("\r\n\r\n").next().unwrap_or(response);
    for line in head.split("\r\n").skip(1) {
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case(name) {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

fn body_of(response: &str) -> &str {
    response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .unwrap_or("")
}

fn status_of(rows: &[serde_json::Value], id: &str) -> String {
    rows.iter().find(|row| row["id"] == id).unwrap()["status"]
        .as_str()
        .unwrap()
        .to_string()
}

fn albumen_names(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    walk(root, &mut found);
    found
}

fn walk(dir: &Path, found: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            walk(&path, found);
        }
        if name.contains("albumen")
            || name == "destinations.json"
            || name == "import-receipts.jsonl"
            || name.ends_with(".json")
        {
            found.push(path.display().to_string());
        }
    }
}

fn write_temp(dir: &Path, bytes: &[u8]) -> std::path::PathBuf {
    let path = dir.join("hash-me.bin");
    fs::write(&path, bytes).unwrap();
    path
}

#[cfg(windows)]
fn deny_new_files(path: &Path) {
    // S-1-1-0 is Everyone, so the deny applies whichever account runs the test.
    let status = std::process::Command::new("icacls")
        .arg(path)
        .args(["/deny", "*S-1-1-0:(OI)(CI)(WD,AD)"])
        .status()
        .expect("icacls");
    assert!(
        status.success(),
        "icacls could not deny writes on {}",
        path.display()
    );
}

struct ModeGuard(std::path::PathBuf);

impl Drop for ModeGuard {
    fn drop(&mut self) {
        if let Ok(meta) = fs::metadata(&self.0) {
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut perms = meta.permissions();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                perms.set_mode(0o755);
            }
            let _ = fs::set_permissions(&self.0, perms);
            #[cfg(windows)]
            let _ = std::process::Command::new("icacls")
                .arg(&self.0)
                .args(["/remove:d", "*S-1-1-0"])
                .status();
        }
    }
}
