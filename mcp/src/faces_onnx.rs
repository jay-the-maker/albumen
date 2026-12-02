// SPDX-License-Identifier: Apache-2.0

//! YuNet and SFace through ONNX Runtime. Compiled only with `--features onnx`.

use std::io::Write;
use std::path::Path;

use image::RgbImage;
use ndarray::Array4;
use ort::session::Session;
use ort::value::TensorRef;
use serde_json::{json, Value};

use super::geom::{self, NamedTensor};
use super::{cluster, download_https, ensure_model, write_index, Found, SFACE, YUNET};

pub fn download(url: &str) -> Result<Vec<u8>, String> {
    let response = ureq::get(url)
        .header("user-agent", "albumen")
        .call()
        .map_err(|err| err.to_string())?;
    response
        .into_body()
        .with_config()
        .limit(80 * 1024 * 1024)
        .read_to_vec()
        .map_err(|err| err.to_string())
}

pub fn run(
    process_library: &Path,
    consent: bool,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let dir = super::faces_dir(process_library)?.join("models");
    let fetch = |url: &str| download_https(url);
    let yunet_path = ensure_model(&dir, &YUNET, consent, &fetch)?;
    let sface_path = ensure_model(&dir, &SFACE, consent, &fetch)?;
    // Telemetry stays off. Albumen does not phone home.
    let env = ort::init()
        .with_telemetry(false)
        .build()
        .map_err(|err| err.to_string())?;
    let mut yunet = Session::builder(&env)
        .and_then(|mut builder| builder.commit_from_file(&yunet_path))
        .map_err(|err| err.to_string())?;
    let mut sface = Session::builder(&env)
        .and_then(|mut builder| builder.commit_from_file(&sface_path))
        .map_err(|err| err.to_string())?;
    let input_name = yunet
        .inputs()
        .first()
        .map(|input| input.name().to_string())
        .ok_or_else(|| "YuNet has no input".to_string())?;
    let sface_input = sface
        .inputs()
        .first()
        .map(|input| input.name().to_string())
        .ok_or_else(|| "SFace has no input".to_string())?;
    let mut found = Vec::new();
    scan(
        process_library,
        process_library,
        &mut yunet,
        &mut sface,
        &input_name,
        &sface_input,
        &mut found,
    )?;
    found.sort_by(|left, right| left.path.cmp(&right.path));
    let faces = cluster(found);
    if apply {
        write_index(process_library, &faces, SFACE.id)?;
    }
    let clusters = faces
        .iter()
        .map(|face| face.cluster.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    Ok(json!({
        "model_id": SFACE.id,
        "detector_id": YUNET.id,
        "detector_file": YUNET.file_name,
        "embedder_id": SFACE.id,
        "embedder_file": SFACE.file_name,
        "backend": "onnx",
        "faces": faces.len(),
        "clusters": clusters,
        "dry_run": !apply,
        "applied": apply,
        "gate": gate,
    }))
}

fn scan(
    root: &Path,
    dir: &Path,
    yunet: &mut Session,
    sface: &mut Session,
    yunet_input: &str,
    sface_input: &str,
    found: &mut Vec<Found>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|err| err.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            scan(root, &path, yunet, sface, yunet_input, sface_input, found)?;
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
        let relative = path
            .strip_prefix(root)
            .map_err(|_| format!("path escaped the library: {}", path.display()))?;
        let relative = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let sha = albumen_ingest::sha256_hex(&path).map_err(|err| err.to_string())?;
        for detection in detect(yunet, yunet_input, &rgb)? {
            let aligned = geom::align_face(&rgb, detection.landmarks);
            let embedding = embed(sface, sface_input, &aligned)?;
            found.push(Found {
                sha256: sha.clone(),
                path: relative.clone(),
                embedding,
                crop: jpeg(&aligned)?,
            });
        }
    }
    Ok(())
}

fn detect(
    session: &mut Session,
    input_name: &str,
    image: &RgbImage,
) -> Result<Vec<geom::Detection>, String> {
    let (blob, scale) = geom::yunet_blob(image);
    let side = geom::YUNET_INPUT as usize;
    let array = Array4::from_shape_vec((1, 3, side, side), blob).map_err(|err| err.to_string())?;
    let names: Vec<String> = session
        .outputs()
        .iter()
        .map(|output| output.name().to_string())
        .collect();
    let outputs = session
        .run(ort::inputs![input_name => TensorRef::from_array_view(&array).map_err(|err| err.to_string())?])
        .map_err(|err| err.to_string())?;
    let mut named = Vec::new();
    let mut owned = Vec::new();
    for name in &names {
        let view = outputs[name.as_str()]
            .try_extract_array::<f32>()
            .map_err(|err| err.to_string())?;
        owned.push((
            name.clone(),
            view.iter().copied().collect::<Vec<_>>(),
            view.shape().to_vec(),
        ));
    }
    for (name, data, shape) in &owned {
        named.push(NamedTensor { name, data, shape });
    }
    let mut faces = geom::decode_yunet(&named, geom::YUNET_INPUT, geom::YUNET_INPUT);
    let scale = if scale == 0.0 { 1.0 } else { scale };
    for face in &mut faces {
        face.x /= scale;
        face.y /= scale;
        face.w /= scale;
        face.h /= scale;
        for point in &mut face.landmarks {
            point[0] /= scale;
            point[1] /= scale;
        }
    }
    Ok(faces)
}

fn embed(session: &mut Session, input_name: &str, aligned: &RgbImage) -> Result<Vec<f32>, String> {
    let blob = geom::sface_blob(aligned);
    let array = Array4::from_shape_vec((1, 3, 112, 112), blob).map_err(|err| err.to_string())?;
    let name = session
        .outputs()
        .first()
        .map(|output| output.name().to_string())
        .ok_or_else(|| "SFace has no output".to_string())?;
    let outputs = session
        .run(ort::inputs![input_name => TensorRef::from_array_view(&array).map_err(|err| err.to_string())?])
        .map_err(|err| err.to_string())?;
    let view = outputs[name.as_str()]
        .try_extract_array::<f32>()
        .map_err(|err| err.to_string())?;
    let mut embedding: Vec<f32> = view.iter().copied().collect();
    if embedding.len() != 128 {
        return Err(format!(
            "SFace returned {} values, expected 128",
            embedding.len()
        ));
    }
    geom::l2_normalize(&mut embedding);
    Ok(embedding)
}

pub(super) struct SessionEncoder {
    yunet: Session,
    sface: Session,
    yunet_input: String,
    sface_input: String,
}

impl SessionEncoder {
    /// Check each pinned SHA-256, then build the sessions.
    ///
    /// A mismatch returns before `commit_from_file`. Telemetry stays off.
    pub(super) fn load(yunet_path: &Path, sface_path: &Path) -> Result<Self, String> {
        super::export::verify_model_file(yunet_path, super::YUNET_SHA256)?;
        super::export::verify_model_file(sface_path, super::SFACE_SHA256)?;
        let env = ort::init()
            .with_telemetry(false)
            .build()
            .map_err(|err| err.to_string())?;
        let yunet = Session::builder(&env)
            .and_then(|mut builder| builder.commit_from_file(yunet_path))
            .map_err(|err| err.to_string())?;
        let sface = Session::builder(&env)
            .and_then(|mut builder| builder.commit_from_file(sface_path))
            .map_err(|err| err.to_string())?;
        let yunet_input = yunet
            .inputs()
            .first()
            .map(|input| input.name().to_string())
            .ok_or_else(|| "YuNet has no input".to_string())?;
        let sface_input = sface
            .inputs()
            .first()
            .map(|input| input.name().to_string())
            .ok_or_else(|| "SFace has no input".to_string())?;
        Ok(Self {
            yunet,
            sface,
            yunet_input,
            sface_input,
        })
    }
}

impl super::export::FaceEncoder for SessionEncoder {
    fn encode(&mut self, image: &RgbImage) -> Result<Vec<super::export::FaceHit>, String> {
        let detections = detect(&mut self.yunet, &self.yunet_input, image)?;
        let mut hits = Vec::with_capacity(detections.len());
        for detection in detections {
            let aligned = geom::align_face(image, detection.landmarks);
            let embedding = embed(&mut self.sface, &self.sface_input, &aligned)?;
            hits.push(super::export::FaceHit {
                x: detection.x,
                y: detection.y,
                w: detection.w,
                h: detection.h,
                confidence: detection.score,
                embedding,
            });
        }
        Ok(hits)
    }
}

pub(super) fn export_roots(
    roots: &[std::path::PathBuf],
    out: &Path,
    data_dir: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<super::export::Report, String> {
    super::export::refuse_outputs(roots, out, data_dir)?;
    let dir = data_dir.join("faces").join("models");
    let fetch = |url: &str| download(url);
    let (yunet, sface) = super::export::prepare_pinned_models(&dir, true, &fetch, log)?;
    let mut encoder = SessionEncoder::load(&yunet, &sface)?;
    super::export::export_with(
        &super::export::Request {
            roots,
            out,
            data_dir,
            model_id: super::SFACE.id,
        },
        &mut encoder,
        log,
    )
}

fn jpeg(image: &RgbImage) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut bytes);
    image::DynamicImage::ImageRgb8(image.clone())
        .write_to(&mut cursor, image::ImageFormat::Jpeg)
        .map_err(|err| err.to_string())?;
    let _ = Write::flush(&mut cursor);
    Ok(bytes)
}
