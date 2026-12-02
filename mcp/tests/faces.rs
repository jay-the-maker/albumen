// SPDX-License-Identifier: Apache-2.0

//! The synthetic face backend clusters a painted square. It does not
//! download YuNet or SFace, and a mismatched download is refused.

use std::fs;
use std::sync::Mutex;

use albumen_ingest::sha256_hex;
use albumen_mcp::faces::{self, PinnedModel};
use albumen_mcp::Library;
use image::{Rgb, RgbImage};
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn synthetic_faces_cluster_without_a_download() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let library = dir.path().join("library");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&library).unwrap();
    std::env::set_var("ALBUMEN_HOME", &home);
    write_square(&library.join("a-red.jpg"), [255, 0, 0]);
    write_square(&library.join("b-red.jpg"), [255, 0, 0]);
    write_square(&library.join("c-blue.jpg"), [0, 0, 255]);
    let before = sha256_hex(&library.join("a-red.jpg")).unwrap();

    let open = Library::new(library.clone(), false, false, false, None).unwrap();
    let plan = open.call("faces_run", &json!({})).unwrap();
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["faces"], 3);
    assert!(!home.join("faces/index.json").exists());

    let refused = open
        .call("faces_run", &json!({"backend": "onnx"}))
        .unwrap_err();
    assert!(refused.contains("consent"), "{refused}");

    let writing = Library::new(library.clone(), false, false, true, None).unwrap();
    let ran = writing.call("faces_run", &json!({})).unwrap();
    assert_eq!(ran["applied"], true);
    assert_eq!(ran["faces"], 3);
    assert_eq!(ran["clusters"], 2, "{ran}");
    let status = writing.call("faces_status", &json!({})).unwrap();
    assert_eq!(status["faces"], 3);
    assert_eq!(status["clusters"], 2);
    assert_eq!(status["model_id"], "synthetic-1");
    assert!(status["cutoff"].is_null());
    assert_eq!(sha256_hex(&library.join("a-red.jpg")).unwrap(), before);
    let sheet = writing
        .call("contact_sheet", &json!({"cluster": "c0"}))
        .unwrap();
    assert_eq!(sheet["faces"].as_array().unwrap().len(), 2, "{sheet}");
    assert!(sheet["faces"][0]["crop_path"]
        .as_str()
        .unwrap()
        .starts_with("faces/crops/"));
    std::env::remove_var("ALBUMEN_HOME");
}

#[test]
fn a_model_download_must_match_the_pinned_hash() {
    let dir = tempfile::tempdir().unwrap();
    let model = PinnedModel {
        id: "yunet-2023mar",
        file_name: "face_detection_yunet_2023mar.onnx",
        sha256: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        url: "https://example.invalid/yunet.onnx",
    };
    let called = std::sync::atomic::AtomicBool::new(false);
    let err = faces::ensure_model(&dir.path().join("models"), &model, false, &|_| {
        called.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(b"test".to_vec())
    })
    .unwrap_err();
    assert!(err.contains("consent"), "{err}");
    assert!(!called.load(std::sync::atomic::Ordering::Relaxed));

    let err = faces::ensure_model(&dir.path().join("models"), &model, true, &|_| {
        Ok(b"nope".to_vec())
    })
    .unwrap_err();
    assert!(err.contains("does not match"), "{err}");
    assert!(!dir
        .path()
        .join("models/face_detection_yunet_2023mar.onnx")
        .exists());

    let ok = faces::ensure_model(&dir.path().join("models"), &model, true, &|_| {
        Ok(b"test".to_vec())
    })
    .unwrap();
    assert_eq!(
        sha256_hex(&ok).unwrap(),
        "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
    );
}

fn write_square(path: &std::path::Path, color: [u8; 3]) {
    let mut image = RgbImage::from_pixel(24, 24, Rgb([0, 0, 0]));
    for y in 6..18 {
        for x in 6..18 {
            image.put_pixel(x, y, Rgb(color));
        }
    }
    image.save(path).unwrap();
}
