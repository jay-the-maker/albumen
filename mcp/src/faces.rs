// SPDX-License-Identifier: Apache-2.0

//! Face crops and embeddings live in the data folder.
//!
//! Tests use a synthetic detector. YuNet and SFace are downloaded only
//! after consent, and only if the bytes match the pinned SHA-256.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use albumen_ingest::{dest, sha256_hex, SourceRoot};
use image::RgbImage;
use serde_json::{json, Value};

use crate::import;

#[path = "face_geom.rs"]
mod geom;

#[path = "faces_export.rs"]
pub mod export;

#[cfg(feature = "onnx")]
#[path = "faces_onnx.rs"]
mod onnx;

#[cfg(feature = "onnx")]
pub fn export_onnx(
    roots: &[PathBuf],
    out: &Path,
    data_dir: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<export::Report, String> {
    onnx::export_roots(roots, out, data_dir, log)
}

pub const SYNTHETIC_MODEL: &str = "synthetic-1";
pub const YUNET_SHA256: &str = "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4";
pub const SFACE_SHA256: &str = "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79";
pub const YUNET_URL: &str = "https://media.githubusercontent.com/media/opencv/opencv_zoo/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_detection_yunet/face_detection_yunet_2023mar.onnx";
pub const SFACE_URL: &str = "https://media.githubusercontent.com/media/opencv/opencv_zoo/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_recognition_sface/face_recognition_sface_2021dec.onnx";

pub struct PinnedModel {
    pub id: &'static str,
    pub file_name: &'static str,
    pub sha256: &'static str,
    pub url: &'static str,
}

pub const YUNET: PinnedModel = PinnedModel {
    id: "yunet-2023mar",
    file_name: "face_detection_yunet_2023mar.onnx",
    sha256: YUNET_SHA256,
    url: YUNET_URL,
};

pub const SFACE: PinnedModel = PinnedModel {
    id: "sface-2021dec",
    file_name: "face_recognition_sface_2021dec.onnx",
    sha256: SFACE_SHA256,
    url: SFACE_URL,
};

pub fn status(process_library: &Path) -> Result<Value, String> {
    let index = load(process_library)?;
    let faces = index["faces"].as_array().map(Vec::len).unwrap_or(0);
    let mut clusters = std::collections::BTreeSet::new();
    let mut unlabeled = 0;
    if let Some(list) = index["faces"].as_array() {
        for face in list {
            if let Some(cluster) = face["cluster"].as_str() {
                clusters.insert(cluster.to_string());
            }
            if face["state"].as_str().unwrap_or("").is_empty() {
                unlabeled += 1;
            }
        }
    }
    Ok(json!({
        "model_id": index["model_id"].as_str().unwrap_or(SYNTHETIC_MODEL),
        "backend": "synthetic",
        "faces": faces,
        "clusters": clusters.len(),
        "unlabeled": unlabeled,
        "cutoff": index.get("cutoff").cloned().unwrap_or(Value::Null),
        "onnx_compiled": cfg!(feature = "onnx"),
    }))
}

pub fn contact_sheet(process_library: &Path, arguments: &Value) -> Result<Value, String> {
    let map = arguments
        .as_object()
        .ok_or_else(|| "arguments must be an object".to_string())?;
    for key in map.keys() {
        if key != "cluster" && key != "cursor" && key != "limit" {
            return Err(format!("unknown contact_sheet field {key}"));
        }
    }
    let cluster = match map.get("cluster") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if !text.is_empty() => Some(text.as_str()),
        Some(Value::String(_)) => return Err("cluster must not be empty".to_string()),
        Some(_) => return Err("cluster must be a string".to_string()),
    };
    let limit = match map.get("limit") {
        None | Some(Value::Null) => 100usize,
        Some(Value::Number(number)) => number.as_u64().unwrap_or(100) as usize,
        Some(_) => return Err("limit must be a non-negative integer".to_string()),
    };
    let cursor = match map.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.as_str()),
        Some(_) => return Err("cursor must be a string".to_string()),
    };
    let index = load(process_library)?;
    let mut faces: Vec<&Value> = index
        .get("faces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|face| cluster.is_none_or(|cluster| face["cluster"].as_str() == Some(cluster)))
        .collect();
    faces.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    let start = match cursor {
        Some(cursor) => faces
            .iter()
            .position(|face| face["id"].as_str() == Some(cursor))
            .map(|index| index + 1)
            .unwrap_or(0),
        None => 0,
    };
    let page: Vec<&Value> = faces.iter().skip(start).take(limit).copied().collect();
    let next = if start + page.len() < faces.len() {
        page.last().and_then(|face| face["id"].as_str())
    } else {
        None
    };
    let rows = page
        .iter()
        .map(|face| {
            json!({
                "face_id": face["id"],
                "sha256": face["sha256"],
                "cluster": face["cluster"],
                "crop_path": format!("faces/crops/{}.jpg", face["id"].as_str().unwrap_or("")),
                "label": face["name"],
                "state": face["state"],
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"faces": rows, "next_cursor": next}))
}

pub fn run(
    process_library: &Path,
    arguments: &Value,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let map = arguments
        .as_object()
        .ok_or_else(|| "arguments must be an object".to_string())?;
    for key in map.keys() {
        if key != "backend" && key != "consent" {
            return Err(format!("unknown faces_run field {key}"));
        }
    }
    let backend = map
        .get("backend")
        .and_then(Value::as_str)
        .unwrap_or("synthetic");
    let consent = map.get("consent").and_then(Value::as_bool).unwrap_or(false);
    if backend == "onnx" {
        return onnx_backend(process_library, consent, apply, gate);
    }
    if backend != "synthetic" {
        return Err("backend must be synthetic or onnx".to_string());
    }
    let mut found = Vec::new();
    scan_library(process_library, process_library, &mut found)?;
    found.sort_by(|left, right| left.path.cmp(&right.path));
    let faces = cluster(found);
    if apply {
        write_index(process_library, &faces, SYNTHETIC_MODEL)?;
    }
    Ok(json!({
        "model_id": SYNTHETIC_MODEL,
        "backend": "synthetic",
        "faces": faces.len(),
        "clusters": faces.iter().map(|face| &face.cluster).collect::<std::collections::BTreeSet<_>>().len(),
        "dry_run": !apply,
        "applied": apply,
        "gate": gate,
    }))
}

#[cfg(feature = "onnx")]
fn onnx_backend(
    process_library: &Path,
    consent: bool,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    onnx::run(process_library, consent, apply, gate)
}

#[cfg(not(feature = "onnx"))]
fn onnx_backend(
    process_library: &Path,
    consent: bool,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let _ = (apply, gate);
    prepare_onnx(process_library, consent)
}

/// Download pinned weights only when `consent` is true, then check SHA-256.
///
/// Without the `onnx` feature this build does not run the graphs.
#[cfg(not(feature = "onnx"))]
pub fn prepare_onnx(process_library: &Path, consent: bool) -> Result<Value, String> {
    let dir = faces_dir(process_library)?.join("models");
    if !consent {
        return Err(
            "downloading YuNet and SFace needs consent. Pass consent true after the notice."
                .to_string(),
        );
    }
    let fetch = |url: &str| download_https(url);
    let yunet = ensure_model(&dir, &YUNET, true, &fetch)?;
    let sface = ensure_model(&dir, &SFACE, true, &fetch)?;
    let _ = (yunet, sface);
    Err(
        "the pinned YuNet and SFace files match their SHA-256, and this build does not include an ONNX runtime. Use backend synthetic for tests."
            .to_string(),
    )
}

pub fn ensure_model(
    dir: &Path,
    model: &PinnedModel,
    consent: bool,
    fetch: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<PathBuf, String> {
    dest::create_dir_all(dir).map_err(|err| err.to_string())?;
    let dest = dir.join(model.file_name);
    if dest.is_file() {
        let got = sha256_hex(&dest).map_err(|err| err.to_string())?;
        if got == model.sha256 {
            return Ok(dest);
        }
        return Err(format!(
            "model {} SHA-256 {got} does not match the pinned {}",
            model.file_name, model.sha256
        ));
    }
    if !consent {
        return Err(
            "downloading YuNet and SFace needs consent. Pass consent true after the notice."
                .to_string(),
        );
    }
    let bytes = fetch(model.url)?;
    let partial = dest.with_extension(format!("partial-{}", std::process::id()));
    {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        file.write_all(&bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
    }
    let got = sha256_hex(&partial).map_err(|err| err.to_string())?;
    if got != model.sha256 {
        let _ = dest::remove_file(&partial);
        return Err(format!(
            "downloaded {} SHA-256 {got} does not match the pinned {}",
            model.file_name, model.sha256
        ));
    }
    dest::rename(&partial, &dest).map_err(|err| err.to_string())?;
    Ok(dest)
}

fn download_https(url: &str) -> Result<Vec<u8>, String> {
    #[cfg(feature = "onnx")]
    {
        onnx::download(url)
    }
    #[cfg(not(feature = "onnx"))]
    {
        let _ = url;
        Err("this build does not download models unless a test supplies the bytes".to_string())
    }
}

struct Found {
    sha256: String,
    path: String,
    embedding: Vec<f32>,
    crop: Vec<u8>,
}

struct Face {
    id: String,
    sha256: String,
    path: String,
    cluster: String,
    embedding: Vec<f32>,
    crop: Vec<u8>,
}

fn scan_library(root: &Path, dir: &Path, found: &mut Vec<Found>) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => return Err(format!("reading {}: {err}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            scan_library(root, &path, found)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext != "jpg" && ext != "jpeg" {
            continue;
        }
        let Ok(image) = image::open(&path) else {
            continue;
        };
        let rgb = image.to_rgb8();
        let Some(face) = detect_synthetic(&rgb) else {
            continue;
        };
        let relative = path
            .strip_prefix(root)
            .map_err(|_| format!("path escaped the library: {}", path.display()))?;
        let relative = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        found.push(Found {
            sha256: sha256_hex(&path).map_err(|err| err.to_string())?,
            path: relative,
            embedding: face.0,
            crop: face.1,
        });
    }
    Ok(())
}

fn detect_synthetic(image: &RgbImage) -> Option<(Vec<f32>, Vec<u8>)> {
    let (width, height) = image.dimensions();
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0;
    let mut max_y = 0;
    let mut seen = false;
    for y in 0..height {
        for x in 0..width {
            let pixel = image.get_pixel(x, y);
            let max = pixel[0].max(pixel[1]).max(pixel[2]);
            let min = pixel[0].min(pixel[1]).min(pixel[2]);
            if max > 200 && max - min > 80 {
                seen = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if !seen || max_x < min_x || max_y < min_y {
        return None;
    }
    let crop = RgbImage::from_fn(max_x - min_x + 1, max_y - min_y + 1, |x, y| {
        *image.get_pixel(min_x + x, min_y + y)
    });
    let mut sum = [0.0f32; 3];
    for pixel in crop.pixels() {
        sum[0] += pixel[0] as f32;
        sum[1] += pixel[1] as f32;
        sum[2] += pixel[2] as f32;
    }
    let norm = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
    if norm == 0.0 {
        return None;
    }
    let embedding = vec![sum[0] / norm, sum[1] / norm, sum[2] / norm];
    let mut bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut bytes);
    image::DynamicImage::ImageRgb8(crop)
        .write_to(&mut cursor, image::ImageFormat::Jpeg)
        .ok()?;
    Some((embedding, bytes))
}

fn cluster(found: Vec<Found>) -> Vec<Face> {
    let mut faces = Vec::new();
    let mut centers: Vec<(String, Vec<f32>)> = Vec::new();
    for (index, item) in found.into_iter().enumerate() {
        let mut cluster = None;
        for (name, center) in &centers {
            if cosine(&item.embedding, center) >= 0.9 {
                cluster = Some(name.clone());
                break;
            }
        }
        let cluster = cluster.unwrap_or_else(|| {
            let name = format!("c{}", centers.len());
            centers.push((name.clone(), item.embedding.clone()));
            name
        });
        faces.push(Face {
            id: format!("{}-{index}", item.sha256),
            sha256: item.sha256,
            path: item.path,
            cluster,
            embedding: item.embedding,
            crop: item.crop,
        });
    }
    faces
}

fn cosine(left: &[f32], right: &[f32]) -> f32 {
    let dot: f32 = left.iter().zip(right).map(|(a, b)| a * b).sum();
    let left_n = left.iter().map(|v| v * v).sum::<f32>().sqrt();
    let right_n = right.iter().map(|v| v * v).sum::<f32>().sqrt();
    if left_n == 0.0 || right_n == 0.0 {
        0.0
    } else {
        dot / (left_n * right_n)
    }
}

fn write_index(process_library: &Path, faces: &[Face], model_id: &str) -> Result<(), String> {
    let dir = faces_dir(process_library)?;
    let crops = dir.join("crops");
    dest::create_dir_all(&crops).map_err(|err| err.to_string())?;
    let previous = load(process_library)?;
    let mut rows = Vec::new();
    for face in faces {
        let crop_path = crops.join(format!("{}.jpg", face.id));
        {
            let mut file = dest::create_file(&crop_path).map_err(|err| err.to_string())?;
            file.write_all(&face.crop).map_err(|err| err.to_string())?;
            file.sync_all().map_err(|err| err.to_string())?;
        }
        let (name, state) = previous_label(&previous, &face.id);
        rows.push(json!({
            "id": face.id,
            "sha256": face.sha256,
            "path": face.path,
            "cluster": face.cluster,
            "embedding": face.embedding,
            "name": name,
            "state": state,
            "model_id": model_id,
        }));
    }
    let same_model = previous["model_id"].as_str() == Some(model_id);
    let mut doc = json!({
        "version": 1,
        "model_id": model_id,
        "cutoff": if same_model {
            previous.get("cutoff").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        },
        "faces": rows,
    });
    if same_model {
        if let Some(cutoff_model) = previous.get("cutoff_model_id") {
            doc["cutoff_model_id"] = cutoff_model.clone();
        }
    }
    if model_id == SFACE.id {
        doc["detector_id"] = json!(YUNET.id);
        doc["detector_file"] = json!(YUNET.file_name);
        doc["embedder_id"] = json!(SFACE.id);
        doc["embedder_file"] = json!(SFACE.file_name);
    }
    write_json(&dir.join("index.json"), &doc)
}

fn previous_label(index: &Value, id: &str) -> (Value, Value) {
    if let Some(faces) = index.get("faces").and_then(Value::as_array) {
        if let Some(face) = faces.iter().find(|face| face["id"].as_str() == Some(id)) {
            return (
                face.get("name").cloned().unwrap_or(Value::Null),
                face.get("state").cloned().unwrap_or(Value::Null),
            );
        }
    }
    (Value::Null, Value::Null)
}

pub(crate) fn load(process_library: &Path) -> Result<Value, String> {
    let file = faces_dir(process_library)?.join("index.json");
    if !file.is_file() {
        return Ok(json!({
            "version": 1,
            "model_id": SYNTHETIC_MODEL,
            "cutoff": null,
            "faces": [],
        }));
    }
    let text = fs::read_to_string(file).map_err(|err| err.to_string())?;
    serde_json::from_str(&text).map_err(|err| err.to_string())
}

pub fn crop_file(process_library: &Path, id: &str) -> Result<PathBuf, String> {
    if id.is_empty() || id.contains('/') || id.contains("..") || id.contains('\\') {
        return Err("crop id refused".to_string());
    }
    let path = faces_dir(process_library)?
        .join("crops")
        .join(format!("{id}.jpg"));
    let root = faces_dir(process_library)?.join("crops");
    let root = root.canonicalize().map_err(|err| err.to_string())?;
    let canon = path.canonicalize().map_err(|err| err.to_string())?;
    if !canon.starts_with(&root) {
        return Err("crop id refused".to_string());
    }
    Ok(canon)
}

pub(crate) fn faces_dir(process_library: &Path) -> Result<PathBuf, String> {
    let folder = import::data_folder(process_library)?;
    let source = SourceRoot::open(process_library).map_err(|err| err.to_string())?;
    source
        .refuse_inside(&folder)
        .map_err(|err| err.to_string())?;
    Ok(folder.join("faces"))
}

pub(crate) fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    let partial = path.with_extension(format!("json.partial-{}", std::process::id()));
    {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        file.write_all(&bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
    }
    dest::rename(&partial, path).map_err(|err| err.to_string())?;
    if let Some(parent) = path.parent() {
        let _ = dest::sync_dir(parent);
    }
    Ok(())
}

pub(crate) fn save(process_library: &Path, index: &Value) -> Result<(), String> {
    write_json(&faces_dir(process_library)?.join("index.json"), index)
}
