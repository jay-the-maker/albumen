// SPDX-License-Identifier: Apache-2.0

//! Smart album rules are data. Needs review lists capture conflicts and
//! album gaps. A rule string is never executed.

use std::fs;
use std::sync::Mutex;

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn needs_review_and_a_saved_rule_page_matches() {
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
    fs::write(album.join("photo.jpg"), exif_jpeg("2018:05:06 07:08:09")).unwrap();
    fs::write(
        album.join("photo.jpg.json"),
        br#"{"photoTakenTime":{"timestamp":"1600000000"},"geoData":{"latitude":37.5,"longitude":-122.2,"altitude":12.0}}"#,
    )
    .unwrap();
    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing
        .call(
            "import",
            &json!({
                "from": &export,
                "kind": "account-export",
                "contributor": "contributor-a",
                "album": "Trip",
                "to": &staging,
            }),
        )
        .unwrap();
    fs::write(album.join("extra.jpg"), b"synthetic-smart-extra\n").unwrap();
    let before = sha256_hex(&album.join("photo.jpg")).unwrap();
    writing
        .call(
            "album_import",
            &json!({"from": &export, "kind": "account-export"}),
        )
        .unwrap();
    let hash = sha256_hex(&staging.join("Trip/photo.jpg")).unwrap();
    writing
        .call(
            "note_set",
            &json!({"sha256": &hash, "rating": 4, "flag": "pick"}),
        )
        .unwrap();

    let review = writing
        .call("smart_album_query", &json!({"id": "needs-review"}))
        .unwrap();
    let paths: Vec<_> = review["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap().to_string())
        .collect();
    assert!(
        paths.iter().any(|path| path.ends_with("photo.jpg")),
        "{review}"
    );
    assert!(
        paths.iter().any(|path| path == "Trip/extra.jpg"),
        "{review}"
    );
    assert!(review["matches"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["capture_conflict"] == true && item["sha256"] == hash));
    assert!(review["matches"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["album_gap"] == true));

    let page = writing
        .call(
            "smart_album_query",
            &json!({"id": "needs-review", "limit": 1}),
        )
        .unwrap();
    assert_eq!(page["matches"].as_array().unwrap().len(), 1);
    assert!(page["next_cursor"].is_string());

    let rules = json!({
        "op": "and",
        "rules": [
            {"field": "rating", "cmp": "gte", "value": 4},
            {"field": "flag", "cmp": "eq", "value": "pick"},
            {"field": "contributor", "cmp": "eq", "value": "contributor-a"}
        ]
    });
    let open = Library::new(library, false, false, false, None).unwrap();
    let plan = open
        .call("smart_album_put", &json!({"name": "Picks", "rules": rules}))
        .unwrap();
    assert_eq!(plan["dry_run"], true);
    assert!(!home.join("smart-albums.json").exists());
    let saved = writing
        .call("smart_album_put", &json!({"name": "Picks", "rules": rules}))
        .unwrap();
    assert_eq!(saved["applied"], true);
    let picks = writing
        .call("smart_album_query", &json!({"id": saved["id"]}))
        .unwrap();
    assert_eq!(picks["matches"][0]["sha256"], hash);

    let injected = writing
        .call(
            "smart_album_query",
            &json!({"rules": {"field": "contributor", "cmp": "eq", "value": "'; DROP TABLE albums; --"}}),
        )
        .unwrap();
    assert!(injected["matches"].as_array().unwrap().is_empty());
    assert!(writing
        .call(
            "smart_album_put",
            &json!({"name": "Bad", "rules": {"field": "sql", "cmp": "eq", "value": "1"}}),
        )
        .is_err());
    assert_eq!(sha256_hex(&album.join("photo.jpg")).unwrap(), before);
    assert!(home.join("albums.json").is_file());
    std::env::remove_var("ALBUMEN_HOME");
}

fn exif_jpeg(datetime: &str) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(b"II");
    payload.extend_from_slice(&42u16.to_le_bytes());
    payload.extend_from_slice(&8u32.to_le_bytes());
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.extend_from_slice(&0x8769u16.to_le_bytes());
    payload.extend_from_slice(&4u16.to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    let exif_ifd = 8u32 + 2 + 12 + 4;
    payload.extend_from_slice(&exif_ifd.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.extend_from_slice(&0x9003u16.to_le_bytes());
    payload.extend_from_slice(&2u16.to_le_bytes());
    payload.extend_from_slice(&20u32.to_le_bytes());
    let value_off = exif_ifd + 2 + 12 + 4;
    payload.extend_from_slice(&value_off.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(datetime.as_bytes());
    payload.push(0);
    let mut app = Vec::new();
    app.extend_from_slice(b"Exif\0\0");
    app.extend_from_slice(&payload);
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpeg.extend_from_slice(&((app.len() + 2) as u16).to_be_bytes());
    jpeg.extend_from_slice(&app);
    jpeg.extend_from_slice(&[0xFF, 0xD9]);
    jpeg
}
