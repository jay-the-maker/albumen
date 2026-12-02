// SPDX-License-Identifier: Apache-2.0

//! Imported albums bind to SHA-256 through provenance. A Photos database is
//! copied out of the package before it is read. The package stays unchanged.

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use rusqlite::Connection;
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn account_export_albums_keep_gaps_and_user_albums() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    let staging = dir.path().join("staging");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&staging).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);

    let export = dir.path().join("export");
    let album = export.join("Trip");
    fs::create_dir_all(&album).unwrap();
    fs::write(album.join("kept.jpg"), b"synthetic-album-kept\n").unwrap();
    fs::write(album.join("metadata.json"), br#"{"title":"Summer"}"#).unwrap();

    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing
        .call(
            "import",
            &json!({
                "from": export,
                "kind": "account-export",
                "contributor": "contributor-a",
                "to": staging,
            }),
        )
        .unwrap();
    fs::write(album.join("extra.jpg"), b"synthetic-album-extra\n").unwrap();
    let before = fingerprint_tree(&export);
    let hash = sha256_hex(&staging.join("Trip/kept.jpg")).unwrap();

    let added = writing
        .call("album_add", &json!({"name": "Picks", "sha256s": [hash]}))
        .unwrap();
    assert_eq!(added["applied"], true);
    assert_eq!(added["album"]["origin"], "user");

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    let plan = open
        .call(
            "album_import",
            &json!({"from": export, "kind": "account-export"}),
        )
        .unwrap();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["albums"][0]["name"], "Summer");
    assert_eq!(plan["albums"][0]["gap_count"], 1, "{plan}");

    let imported = writing
        .call(
            "album_import",
            &json!({"from": export, "kind": "account-export"}),
        )
        .unwrap();
    assert_eq!(imported["applied"], true);
    let gaps = imported["albums"][0]["gaps"].as_array().unwrap();
    assert_eq!(gaps[0]["original_path"], "Trip/extra.jpg");
    assert_eq!(gaps[0]["reason"], "no provenance row");
    assert_eq!(imported["albums"][0]["members"][0], hash);

    let listed = writing.call("albums", &json!({})).unwrap();
    let names: Vec<_> = listed["albums"]
        .as_array()
        .unwrap()
        .iter()
        .map(|album| album["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"Picks".to_string()), "{names:?}");
    assert!(names.contains(&"Summer".to_string()), "{names:?}");
    assert_eq!(fingerprint_tree(&export), before);
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn photos_library_is_copied_before_it_is_read() {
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
    std::env::set_var("ALBUMEN_HOME", &home);

    let package = dir.path().join("Library.photoslibrary");
    fs::create_dir_all(package.join("originals/0")).unwrap();
    fs::create_dir_all(package.join("database")).unwrap();
    let kept = b"synthetic-library-kept\n";
    fs::write(package.join("originals/0/IMG_0001.JPG"), kept).unwrap();
    write_photos_db(&package.join("database/Photos.sqlite"), true);
    let before = fingerprint_tree(&package);

    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing
        .call(
            "import",
            &json!({
                "from": package,
                "kind": "folder",
                "contributor": "contributor-a",
                "to": staging,
            }),
        )
        .unwrap();
    let hash = sha256_hex(&package.join("originals/0/IMG_0001.JPG")).unwrap();
    let imported = writing
        .call(
            "album_import",
            &json!({
                "from": package,
                "kind": "photos-library",
                "to": copy_to,
            }),
        )
        .unwrap();
    assert_eq!(imported["applied"], true, "{imported}");
    let trip = imported["albums"]
        .as_array()
        .unwrap()
        .iter()
        .find(|album| album["name"] == "Trip")
        .unwrap();
    assert_eq!(trip["members"][0], hash);
    let gaps = trip["gaps"].as_array().unwrap();
    assert!(
        gaps.iter().any(|gap| gap["reason"] == "missing file"),
        "{gaps:?}"
    );
    assert_eq!(
        sha256_hex(&copy_to.join("Photos.sqlite")).unwrap(),
        sha256_hex(&package.join("database/Photos.sqlite")).unwrap()
    );
    assert_eq!(fingerprint_tree(&package), before);
    assert!(!package.join("database/Photos.sqlite-wal").exists());
    assert!(!package.join("database/Photos.sqlite-shm").exists());
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn an_unknown_photos_schema_fails_without_a_partial_album() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    let package = dir.path().join("Odd.photoslibrary");
    fs::create_dir_all(package.join("database")).unwrap();
    let db = Connection::open(package.join("database/Photos.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE ZNOTE (Z_PK INTEGER PRIMARY KEY, ZBODY TEXT);")
        .unwrap();
    drop(db);
    let before = fingerprint_tree(&package);
    let writing = Library::new(library, false, false, true, None).unwrap();
    let err = writing
        .call(
            "album_import",
            &json!({"from": package, "kind": "photos-library"}),
        )
        .unwrap_err();
    assert!(err.contains("not recognized"), "{err}");
    assert!(err.contains("Refusing to guess"), "{err}");
    assert!(!home.join("albums.json").exists());
    assert_eq!(fingerprint_tree(&package), before);
    assert!(!package.join("database/Photos.sqlite-wal").exists());
    std::env::remove_var("ALBUMEN_HOME");
}

fn write_photos_db(path: &Path, with_missing: bool) {
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "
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
        ",
    )
    .unwrap();
    if !with_missing {
        db.execute("DELETE FROM ZASSET WHERE Z_PK = 2", []).unwrap();
    }
    drop(db);
}

fn fingerprint_tree(root: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    walk_fp(root, root, &mut lines);
    lines.sort();
    lines
}

fn walk_fp(root: &Path, dir: &Path, lines: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            walk_fp(root, &path, lines);
            continue;
        }
        let relative = path.strip_prefix(root).unwrap().display().to_string();
        let modified = meta
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH)
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        lines.push(format!(
            "{relative} {modified} {}",
            sha256_hex(&path).unwrap()
        ));
    }
}
