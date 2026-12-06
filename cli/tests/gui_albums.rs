// SPDX-License-Identifier: Apache-2.0

//! The sidebar lists Library, Albums, Smart Albums, and Places.
//! A window write still needs the launch token.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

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
fn the_sidebar_lists_imported_and_user_albums() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    let staging = dir.path().join("staging");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&staging).unwrap();
    let export = dir.path().join("export");
    let album = export.join("Trip");
    fs::create_dir_all(&album).unwrap();
    fs::write(album.join("kept.jpg"), b"synthetic-sidebar-kept\n").unwrap();
    fs::write(album.join("metadata.json"), br#"{"title":"Summer"}"#).unwrap();
    fs::write(album.join("extra.jpg"), b"synthetic-sidebar-extra\n").unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing
        .call(
            "import",
            &json!({
                "from": &export,
                "kind": "folder",
                "contributor": "contributor-a",
                "to": &staging,
            }),
        )
        .unwrap();
    fs::write(album.join("later.jpg"), b"synthetic-sidebar-later\n").unwrap();
    let before = sha256_hex(&album.join("kept.jpg")).unwrap();
    std::env::remove_var("ALBUMEN_HOME");

    let open = start(&library, &home);
    let raw = post_raw(
        &open.url,
        "/api/album",
        r#"{"tool":"album_add","name":"Picks","sha256s":["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]}"#,
        "",
    );
    assert!(
        raw.contains("window token refused") || raw.contains("origin refused"),
        "{raw}"
    );

    let imported = post(
        &open.url,
        "/api/album",
        &format!(
            "{{\"tool\":\"album_import\",\"from\":{},\"kind\":\"account-export\"}}",
            serde_json::Value::String(export.display().to_string())
        ),
    );
    assert!(imported.contains("\"applied\":true"), "{imported}");
    assert!(imported.contains("no provenance row"), "{imported}");
    let hash = sha256_hex(&staging.join("Trip/kept.jpg")).unwrap();
    let added = post(
        &open.url,
        "/api/album",
        &format!(
            "{{\"tool\":\"album_add\",\"name\":\"Picks\",\"sha256s\":[{}]}}",
            serde_json::Value::String(hash)
        ),
    );
    assert!(added.contains("\"applied\":true"), "{added}");

    let page = get(&open.url, "/?view=albums");
    assert!(page.contains(">Library</h2>"), "{page}");
    assert!(page.contains("Events"), "{page}");
    assert!(page.contains("Photos"), "{page}");
    assert!(page.contains(">Albums</h2>"), "{page}");
    assert!(page.contains("Smart Albums"), "{page}");
    assert!(page.contains("Places"), "{page}");
    assert!(page.contains("Summer"), "{page}");
    assert!(page.contains("Picks"), "{page}");
    assert!(page.contains("id=\"album-import\""), "{page}");
    assert!(page.contains("account-export"), "{page}");
    assert!(page.contains("photos-library"), "{page}");
    assert!(page.contains("background: #000"), "{page}");
    assert!(!page.contains("border-radius"), "{page}");
    let id = page
        .split("id=")
        .nth(1)
        .and_then(|part| part.split('"').next())
        .unwrap_or("");
    let detail = get(&open.url, &format!("/?view=albums&id={id}"));
    assert!(
        detail.contains("Not copied into the library yet") || detail.contains("Trip/later.jpg"),
        "{detail}"
    );
    shoot(
        &open.url,
        &format!("/?view=albums&id={id}"),
        "albums-sidebar.png",
    );
    assert_eq!(sha256_hex(&album.join("kept.jpg")).unwrap(), before);
}

#[test]
fn the_window_reads_a_takeout_tree() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    let staging = dir.path().join("staging");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&staging).unwrap();
    let export = dir.path().join("Takeout");
    let album = export.join("Google Photos").join("Coast");
    fs::create_dir_all(&album).unwrap();
    fs::write(album.join("kept.jpg"), b"synthetic-takeout-kept\n").unwrap();
    fs::write(album.join("metadata.json"), br#"{"title":"Coast"}"#).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing
        .call(
            "import",
            &json!({
                "from": &export,
                "kind": "account-export",
                "contributor": "contributor-a",
                "to": &staging,
            }),
        )
        .unwrap();
    let before = sha256_hex(&album.join("kept.jpg")).unwrap();
    std::env::remove_var("ALBUMEN_HOME");

    let open = start(&library, &home);
    let imported = post(
        &open.url,
        "/api/album",
        &format!(
            "{{\"tool\":\"album_import\",\"from\":{},\"kind\":\"account-export\"}}",
            serde_json::Value::String(export.display().to_string())
        ),
    );
    assert!(imported.contains("\"applied\":true"), "{imported}");
    assert!(imported.contains("\"Coast\""), "{imported}");
    let page = get(&open.url, "/?view=albums");
    assert!(page.contains("Coast"), "{page}");
    assert!(page.contains("Imported"), "{page}");
    shoot(&open.url, "/?view=albums", "albums-takeout.png");
    assert_eq!(sha256_hex(&album.join("kept.jpg")).unwrap(), before);
    assert!(home.join("albums.json").is_file());
    assert!(!export.join("albums.json").exists());
    assert!(!library.join("albums.json").exists());
}

#[test]
fn the_window_reads_a_photos_library() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    let staging = dir.path().join("staging");
    let copy_to = dir.path().join("db-copy");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&staging).unwrap();
    fs::create_dir(&copy_to).unwrap();
    let package = dir.path().join("Library.photoslibrary");
    fs::create_dir_all(package.join("originals/0")).unwrap();
    fs::create_dir_all(package.join("database")).unwrap();
    let kept = b"synthetic-library-kept\n";
    fs::write(package.join("originals/0/IMG_0001.JPG"), kept).unwrap();
    write_photos_db(&package.join("database/Photos.sqlite"));
    let before_photo = sha256_hex(&package.join("originals/0/IMG_0001.JPG")).unwrap();
    let before_db = sha256_hex(&package.join("database/Photos.sqlite")).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing
        .call(
            "import",
            &json!({
                "from": &package,
                "kind": "folder",
                "contributor": "contributor-a",
                "to": &staging,
            }),
        )
        .unwrap();
    std::env::remove_var("ALBUMEN_HOME");

    let open = start(&library, &home);
    let imported = post(
        &open.url,
        "/api/album",
        &format!(
            "{{\"tool\":\"album_import\",\"from\":{},\"kind\":\"photos-library\",\"to\":{}}}",
            serde_json::Value::String(package.display().to_string()),
            serde_json::Value::String(copy_to.display().to_string())
        ),
    );
    assert!(imported.contains("\"applied\":true"), "{imported}");
    assert!(imported.contains("\"Trip\""), "{imported}");
    let page = get(&open.url, "/?view=albums");
    assert!(page.contains("Trip"), "{page}");
    assert!(page.contains("Photos library"), "{page}");
    let id = page
        .split("id=")
        .nth(1)
        .and_then(|part| part.split('"').next())
        .unwrap_or("");
    shoot(
        &open.url,
        &format!("/?view=albums&id={id}"),
        "albums-photos-library.png",
    );
    assert_eq!(
        sha256_hex(&package.join("originals/0/IMG_0001.JPG")).unwrap(),
        before_photo
    );
    assert_eq!(
        sha256_hex(&package.join("database/Photos.sqlite")).unwrap(),
        before_db
    );
    assert_eq!(
        sha256_hex(&copy_to.join("Photos.sqlite")).unwrap(),
        before_db
    );
    assert!(!package.join("database/Photos.sqlite-wal").exists());
    assert!(!package.join("database/Photos.sqlite-shm").exists());
    assert!(home.join("albums.json").is_file());
    assert!(!package.join("albums.json").exists());
    assert!(!library.join("albums.json").exists());
}

fn write_photos_db(path: &Path) {
    let script = r#"
import sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
conn.execute("PRAGMA journal_mode=DELETE")
conn.executescript("""
CREATE TABLE ZASSET (
    Z_PK INTEGER PRIMARY KEY,
    ZFILENAME TEXT,
    ZDIRECTORY TEXT
);
CREATE TABLE ZGENERICALBUM (
    Z_PK INTEGER PRIMARY KEY,
    ZTITLE TEXT
);
CREATE TABLE Z_1ASSETS (
    Z_1ALBUMS INTEGER,
    Z_2ASSETS INTEGER
);
INSERT INTO ZASSET (Z_PK, ZFILENAME, ZDIRECTORY) VALUES
    (1, 'IMG_0001.JPG', '0'),
    (2, 'IMG_MISSING.JPG', '0');
INSERT INTO ZGENERICALBUM (Z_PK, ZTITLE) VALUES (3, 'Trip');
INSERT INTO Z_1ASSETS (Z_1ALBUMS, Z_2ASSETS) VALUES (3, 1), (3, 2);
""")
conn.commit()
conn.close()
"#;
    let status = Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

fn start(library: &Path, home: &Path) -> Gui {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_albumen"));
    cmd.args([
        "gui",
        "--library",
        library.to_str().unwrap(),
        "--port",
        "0",
        "--apply",
    ])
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
    let (headers, page) = exchange(base, "GET", "/?view=albums", "", "");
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

fn post_raw(base: &str, path: &str, body: &str, extra: &str) -> String {
    exchange(base, "POST", path, extra, body).1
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
    eprintln!("albums screenshot {}", out.display());
}
