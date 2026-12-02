// SPDX-License-Identifier: Apache-2.0

//! A person export copies confirmed originals. The PDF captions use those
//! names and lists anyone still missing.

use std::fs;
use std::sync::Mutex;

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use image::{Rgb, RgbImage};
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn a_person_export_copies_originals_and_the_pdf_lists_gaps() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    let dest = dir.path().join("dest");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    fs::create_dir(&dest).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    write_square(&library.join("a-red.jpg"), [255, 0, 0], 8);
    write_square(&library.join("b-red.jpg"), [255, 0, 0], 10);
    write_square(&library.join("c-blue.jpg"), [0, 0, 255], 8);
    write_square(&library.join("d-red.jpg"), [255, 0, 0], 12);
    for name in ["a-red.jpg", "c-blue.jpg", "d-red.jpg"] {
        fs::write(
            library.join(format!("{name}.json")),
            r#"{"photoTakenTime":{"timestamp":"946684800"}}"#,
        )
        .unwrap();
    }
    let before = sha256_hex(&library.join("a-red.jpg")).unwrap();

    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing.call("faces_run", &json!({})).unwrap();
    let sheet = writing.call("contact_sheet", &json!({})).unwrap();
    let id = |file: &str| face_id(&sheet, &sha256_hex(&library.join(file)).unwrap());
    writing
        .call(
            "person_confirm",
            &json!({"face_ids": [id("a-red.jpg"), id("b-red.jpg")], "name": "table-one", "confirm": true}),
        )
        .unwrap();
    writing
        .call(
            "person_confirm",
            &json!({"face_ids": [id("c-blue.jpg")], "name": "table-two", "confirm": true}),
        )
        .unwrap();
    writing
        .call(
            "person_set_birthdate",
            &json!({"name": "table-one", "birthdate": "1990-01-01", "confirm": true}),
        )
        .unwrap();

    let to = dest.to_str().unwrap();
    let planning = Library::new(library.clone(), true, false, false, Some(dest.clone())).unwrap();
    let dry = planning
        .call(
            "export_selection",
            &json!({"to": to, "person": "table-one"}),
        )
        .unwrap();
    assert_eq!(dry["dry_run"], true);
    assert!(!dest.join("a-red.jpg").exists());

    let exporting = Library::new(library.clone(), true, false, true, Some(dest.clone())).unwrap();
    let copied = exporting
        .call(
            "export_selection",
            &json!({"to": to, "person": "table-one"}),
        )
        .unwrap();
    assert_eq!(copied["applied"], true, "{copied}");
    assert_eq!(
        sha256_hex(&dest.join("a-red.jpg")).unwrap(),
        sha256_hex(&library.join("a-red.jpg")).unwrap()
    );
    assert_eq!(
        sha256_hex(&dest.join("b-red.jpg")).unwrap(),
        sha256_hex(&library.join("b-red.jpg")).unwrap()
    );
    assert!(dest.join("a-red.jpg.json").is_file());
    assert!(!dest.join("c-blue.jpg").exists());
    assert!(!dest.join("d-red.jpg").exists());
    assert!(dest.join("ALBUMEN-MANIFEST.txt").is_file());

    let pdf = exporting
        .call("export_pdf", &json!({"to": to, "year": "2000"}))
        .unwrap();
    assert_eq!(pdf["applied"], true, "{pdf}");
    let file = dest.join("captions.pdf");
    assert_eq!(sha256_hex(&file).unwrap(), pdf["sha256"].as_str().unwrap());
    let text = String::from_utf8_lossy(&fs::read(&file).unwrap()).into_owned();
    assert!(text.contains("table-one, 10"), "{text}");
    assert!(text.contains("table-two"), "{text}");
    assert!(text.contains("d-red.jpg 2000-01-01"), "{text}");
    assert!(text.contains("no confirmed name: d-red.jpg"), "{text}");
    assert!(text.contains("no birthdate: table-two"), "{text}");
    assert_eq!(sha256_hex(&library.join("a-red.jpg")).unwrap(), before);
    std::env::remove_var("ALBUMEN_HOME");
}

fn face_id(sheet: &serde_json::Value, sha: &str) -> String {
    sheet["faces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|face| face["sha256"].as_str() == Some(sha))
        .unwrap()["face_id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn write_square(path: &std::path::Path, color: [u8; 3], span: u32) {
    let mut image = RgbImage::from_pixel(32, 32, Rgb([0, 0, 0]));
    for y in 4..4 + span {
        for x in 4..4 + span {
            image.put_pixel(x, y, Rgb(color));
        }
    }
    image.save(path).unwrap();
}
