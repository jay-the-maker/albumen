// SPDX-License-Identifier: Apache-2.0

//! The cutoff is per library and per model. Propagation ranks candidates
//! and writes no names. Confirmation needs confirm true.

use std::fs;
use std::sync::Mutex;

use albumen_ingest::sha256_hex;
use albumen_mcp::Library;
use image::{Rgb, RgbImage};
use serde_json::{json, Value};

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn a_cutoff_is_calibrated_and_propagation_does_not_write() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    write_square(&library.join("a-red.jpg"), [255, 0, 0], 8);
    write_square(&library.join("b-red.jpg"), [255, 0, 0], 10);
    write_square(&library.join("c-blue.jpg"), [0, 0, 255], 8);
    write_square(&library.join("d-red.jpg"), [255, 0, 0], 12);
    let before = sha256_hex(&library.join("d-red.jpg")).unwrap();

    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    writing.call("faces_run", &json!({})).unwrap();
    let sheet = writing.call("contact_sheet", &json!({})).unwrap();
    let id = |file: &str| face_id(&sheet, &sha256_hex(&library.join(file)).unwrap());
    let red_a = id("a-red.jpg");
    let red_b = id("b-red.jpg");
    let blue = id("c-blue.jpg");
    let red_d = id("d-red.jpg");

    let planned = writing
        .call(
            "person_confirm",
            &json!({"face_ids": [red_a], "name": "table-one", "confirm": false}),
        )
        .unwrap();
    assert_eq!(planned["dry_run"], true);
    assert!(home
        .join("faces/index.json")
        .read_to_string_lossy()
        .contains("\"name\": null"));

    writing
        .call(
            "person_confirm",
            &json!({"face_ids": [red_a, red_b], "name": "table-one", "confirm": true}),
        )
        .unwrap();
    writing
        .call(
            "person_confirm",
            &json!({"face_ids": [blue], "name": "table-two", "confirm": true}),
        )
        .unwrap();
    let refused = writing
        .call("person_propagate", &json!({"name": "table-one"}))
        .unwrap_err();
    assert!(refused.contains("no cutoff"), "{refused}");

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    let dry = open.call("faces_calibrate", &json!({})).unwrap();
    assert_eq!(dry["dry_run"], true);
    assert!(!home.join("faces/calibration.json").exists());

    let calibrated = writing.call("faces_calibrate", &json!({})).unwrap();
    assert_eq!(calibrated["applied"], true);
    assert!(home.join("faces/calibration.json").is_file());
    let cutoff = calibrated["cutoff"].as_f64().unwrap();
    assert!(cutoff > 0.0 && cutoff < 1.0, "{cutoff}");

    let ranked = writing
        .call("person_propagate", &json!({"name": "table-one"}))
        .unwrap();
    let ids = candidate_ids(&ranked);
    assert_eq!(ids, vec![red_d.clone()], "{ranked}");
    assert_eq!(ranked["candidates"][0]["uncertain"], false);
    let index_before = fs::read(home.join("faces/index.json")).unwrap();

    insert_face(&home.join("faces/index.json"), "near", vec![0.04, 0.0, 1.0]);
    insert_face(&home.join("faces/index.json"), "far", vec![0.0, 1.0, 0.0]);
    let ranked = writing
        .call("person_propagate", &json!({"name": "table-one"}))
        .unwrap();
    let ids = candidate_ids(&ranked);
    assert!(ids.contains(&red_d), "{ranked}");
    assert!(ids.contains(&"near".to_string()), "{ranked}");
    assert!(!ids.contains(&"far".to_string()), "{ranked}");
    let near = ranked["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["face_id"] == "near")
        .unwrap();
    assert_eq!(near["uncertain"], true, "{near}");
    let again = fs::read(home.join("faces/index.json")).unwrap();
    assert_ne!(again, index_before);
    writing
        .call("person_propagate", &json!({"cluster": "c0"}))
        .unwrap();
    assert_eq!(fs::read(home.join("faces/index.json")).unwrap(), again);
    assert_eq!(sha256_hex(&library.join("d-red.jpg")).unwrap(), before);
    std::env::remove_var("ALBUMEN_HOME");
}

fn candidate_ids(ranked: &Value) -> Vec<String> {
    ranked["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["face_id"].as_str().unwrap().to_string())
        .collect()
}

fn face_id(sheet: &Value, sha: &str) -> String {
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

fn insert_face(path: &std::path::Path, id: &str, embedding: Vec<f64>) {
    let mut index: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    index["faces"].as_array_mut().unwrap().push(json!({
        "id": id,
        "sha256": id,
        "path": id,
        "cluster": "c9",
        "embedding": embedding,
        "name": null,
        "state": null,
        "model_id": "synthetic-1",
    }));
    fs::write(path, serde_json::to_vec_pretty(&index).unwrap()).unwrap();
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

trait ReadLossy {
    fn read_to_string_lossy(&self) -> String;
}

impl ReadLossy for std::path::Path {
    fn read_to_string_lossy(&self) -> String {
        fs::read_to_string(self).unwrap_or_default()
    }
}
