// SPDX-License-Identifier: Apache-2.0

//! Real YuNet and SFace weights. Off unless `ALBUMEN_REAL_MODELS=1` and
//! the `onnx` feature is on. Nothing here is committed.

#![cfg(feature = "onnx")]

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use albumen_ingest::sha256_hex;
use albumen_mcp::faces::{SFACE, YUNET};
use albumen_mcp::Library;
use image::imageops::crop_imm;
use serde_json::{json, Value};

static ENV_LOCK: Mutex<()> = Mutex::new(());

const LINCOLN: &str = "https://commons.wikimedia.org/wiki/Special:FilePath/Abraham_Lincoln_O-77_matte_collodion_print.jpg?width=480";
const LOVELACE: &str =
    "https://commons.wikimedia.org/wiki/Special:FilePath/Ada_Lovelace_portrait.jpg?width=480";

#[test]
fn real_models_rank_two_crops_of_one_face_above_a_different_face() {
    if std::env::var("ALBUMEN_REAL_MODELS").ok().as_deref() != Some("1") {
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    fetch(LINCOLN, &library.join("lincoln.jpg"));
    fetch(LOVELACE, &library.join("lovelace.jpg"));
    let lincoln = image::open(library.join("lincoln.jpg")).unwrap().to_rgb8();
    let inset_x = lincoln.width() / 12;
    let inset_y = lincoln.height() / 12;
    let crop = crop_imm(
        &lincoln,
        inset_x,
        inset_y,
        lincoln.width() - inset_x * 2,
        lincoln.height() - inset_y * 2,
    )
    .to_image();
    crop.save(library.join("lincoln-crop.jpg")).unwrap();

    let writing = Library::new(library, false, false, true, None).unwrap();
    let ran = writing
        .call("faces_run", &json!({"backend": "onnx", "consent": true}))
        .unwrap();
    assert!(ran["faces"].as_u64().unwrap() >= 3, "{ran}");
    assert_eq!(ran["model_id"], SFACE.id);
    assert_eq!(ran["detector_id"], YUNET.id);
    let models = home.join("faces/models");
    assert_eq!(
        sha256_hex(&models.join(YUNET.file_name)).unwrap(),
        YUNET.sha256
    );
    assert_eq!(
        sha256_hex(&models.join(SFACE.file_name)).unwrap(),
        SFACE.sha256
    );
    let index: Value =
        serde_json::from_str(&fs::read_to_string(home.join("faces/index.json")).unwrap()).unwrap();
    assert_eq!(index["detector_file"], YUNET.file_name);
    assert_eq!(index["embedder_file"], SFACE.file_name);
    let same = cosine_paths(&index, "lincoln.jpg", "lincoln-crop.jpg");
    let different = cosine_paths(&index, "lincoln.jpg", "lovelace.jpg");
    assert!(
        same > different,
        "same {same} should be above different {different}"
    );
    std::env::remove_var("ALBUMEN_HOME");
}

fn cosine_paths(index: &Value, left: &str, right: &str) -> f32 {
    let left = embedding(index, left);
    let right = embedding(index, right);
    let dot: f32 = left.iter().zip(&right).map(|(a, b)| a * b).sum();
    dot
}

fn embedding(index: &Value, name: &str) -> Vec<f32> {
    let face = index["faces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|face| face["path"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("no face in {name}: {index}"));
    face["embedding"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap() as f32)
        .collect()
}

fn fetch(url: &str, dest: &Path) {
    let status = Command::new("curl")
        .args([
            "-fsSL",
            "-A",
            "Mozilla/5.0 (compatible; albumen-test/1.0)",
            "-L",
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .status()
        .unwrap();
    assert!(status.success(), "fetch {url}");
}
