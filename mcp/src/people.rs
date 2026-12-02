// SPDX-License-Identifier: Apache-2.0

//! Names stay in the data folder until a person confirms them.
//!
//! The cutoff is per library and per model version. It has no default.
//! `person_propagate` ranks candidates and writes nothing.

use std::path::Path;

use serde_json::{json, Value};

use crate::faces::{self, SYNTHETIC_MODEL};

const BAND: f64 = 0.05;

pub fn calibrate(process_library: &Path, arguments: &Value, apply: bool) -> Result<Value, String> {
    object_fields(arguments, &[])?;
    let mut index = faces::load(process_library)?;
    let model = index["model_id"]
        .as_str()
        .unwrap_or(SYNTHETIC_MODEL)
        .to_string();
    let confirmed = confirmed_faces(&index, &model);
    let names: std::collections::BTreeSet<&str> = confirmed.iter().map(|face| face.name).collect();
    if names.len() < 2 {
        return Err("calibration needs confirmed labels for at least two people".to_string());
    }
    if !has_positive_pair(&confirmed) {
        return Err("calibration needs two confirmed faces of one person".to_string());
    }
    let Some(found) = lowest_cutoff(&confirmed) else {
        return Err("no cutoff reaches 99 percent precision".to_string());
    };
    let report = json!({
        "model_id": model,
        "cutoff": found.cutoff,
        "precision": found.precision,
        "true_positives": found.true_positives,
        "false_positives": found.false_positives,
        "holdout_faces": confirmed.len(),
    });
    if !apply {
        return Ok(json!({
            "dry_run": true,
            "model_id": model,
            "cutoff": found.cutoff,
            "precision": found.precision,
        }));
    }
    index["cutoff"] = json!(found.cutoff);
    index["cutoff_model_id"] = json!(model);
    faces::save(process_library, &index)?;
    let report_path = faces::faces_dir(process_library)?.join("calibration.json");
    write_report(&report_path, &report)?;
    Ok(json!({
        "applied": true,
        "model_id": model,
        "cutoff": found.cutoff,
        "precision": found.precision,
        "report": "faces/calibration.json",
    }))
}

pub fn propagate(process_library: &Path, arguments: &Value) -> Result<Value, String> {
    object_fields(arguments, &["name", "cluster"])?;
    let name = optional_string(arguments, "name")?;
    let cluster = optional_string(arguments, "cluster")?;
    if name.is_none() && cluster.is_none() {
        return Err("person_propagate needs a name or a cluster".to_string());
    }
    let index = faces::load(process_library)?;
    let model = index["model_id"].as_str().unwrap_or(SYNTHETIC_MODEL);
    let cutoff = cutoff_for(&index, model)?;
    let label = match name {
        Some(name) => name,
        None => name_for_cluster(&index, cluster.as_deref().unwrap_or(""), model)?,
    };
    let confirmed = confirmed_faces(&index, model)
        .into_iter()
        .filter(|face| face.name == label)
        .collect::<Vec<_>>();
    if confirmed.is_empty() {
        return Err(format!("no confirmed faces for {label}"));
    }
    let centroid = mean_embedding(&confirmed);
    let mut candidates = Vec::new();
    if let Some(faces) = index["faces"].as_array() {
        for face in faces {
            if face["model_id"].as_str().unwrap_or(model) != model {
                continue;
            }
            if face["state"].as_str() == Some("confirmed") {
                continue;
            }
            let Some(embedding) = embedding_of(face) else {
                continue;
            };
            let score = cosine(&centroid, &embedding);
            if score + 1e-9 < cutoff {
                continue;
            }
            let id = face["id"].as_str().unwrap_or("");
            candidates.push(json!({
                "face_id": id,
                "sha256": face["sha256"],
                "cluster": face["cluster"],
                "name": label,
                "score": score,
                "uncertain": score < cutoff + BAND,
            }));
        }
    }
    candidates.sort_by(|left, right| {
        let score = right["score"]
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&left["score"].as_f64().unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal);
        score.then_with(|| left["face_id"].as_str().cmp(&right["face_id"].as_str()))
    });
    Ok(json!({
        "model_id": model,
        "cutoff": cutoff,
        "name": label,
        "candidates": candidates,
    }))
}

pub fn confirm(
    process_library: &Path,
    arguments: &Value,
    apply: bool,
    actor: &str,
) -> Result<Value, String> {
    object_fields(arguments, &["cluster", "face_ids", "name", "confirm"])?;
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "name must be a non-empty string".to_string())?;
    let confirmed = arguments.get("confirm").and_then(Value::as_bool) == Some(true);
    let ids = selected_ids(process_library, arguments)?;
    if !confirmed || !apply {
        return Ok(json!({
            "dry_run": true,
            "confirm": confirmed,
            "name": name,
            "faces": ids.len(),
            "actor": actor,
        }));
    }
    let mut index = faces::load(process_library)?;
    let model = index["model_id"]
        .as_str()
        .unwrap_or(SYNTHETIC_MODEL)
        .to_string();
    let Some(faces) = index.get_mut("faces").and_then(Value::as_array_mut) else {
        return Err("face index is missing".to_string());
    };
    let mut written = 0;
    for face in faces.iter_mut() {
        let Some(id) = face["id"].as_str().map(str::to_string) else {
            continue;
        };
        if !ids.iter().any(|wanted| wanted == &id) {
            continue;
        }
        if face["model_id"].as_str().unwrap_or(&model) != model {
            continue;
        }
        face["name"] = json!(name);
        face["state"] = json!("confirmed");
        written += 1;
    }
    faces::save(process_library, &index)?;
    Ok(json!({
        "applied": true,
        "name": name,
        "faces": written,
        "actor": actor,
    }))
}

struct Held<'a> {
    name: &'a str,
    embedding: Vec<f64>,
}

struct Cutoff {
    cutoff: f64,
    precision: f64,
    true_positives: usize,
    false_positives: usize,
}

fn lowest_cutoff(confirmed: &[Held<'_>]) -> Option<Cutoff> {
    for step in 0..=100 {
        let cutoff = f64::from(step) / 100.0;
        let (true_positives, false_positives) = counts(confirmed, cutoff);
        let total = true_positives + false_positives;
        if total == 0 || true_positives == 0 {
            continue;
        }
        let precision = true_positives as f64 / total as f64;
        if precision + 1e-12 >= 0.99 {
            return Some(Cutoff {
                cutoff,
                precision,
                true_positives,
                false_positives,
            });
        }
    }
    None
}

fn counts(confirmed: &[Held<'_>], cutoff: f64) -> (usize, usize) {
    let mut true_positives = 0;
    let mut false_positives = 0;
    for (index, face) in confirmed.iter().enumerate() {
        for (other_index, other) in confirmed.iter().enumerate() {
            if index == other_index {
                continue;
            }
            let score = cosine(&face.embedding, &other.embedding);
            if score + 1e-12 < cutoff {
                continue;
            }
            if face.name == other.name {
                true_positives += 1;
            } else {
                false_positives += 1;
            }
        }
    }
    (true_positives, false_positives)
}

fn has_positive_pair(confirmed: &[Held<'_>]) -> bool {
    for (index, face) in confirmed.iter().enumerate() {
        if confirmed
            .iter()
            .skip(index + 1)
            .any(|other| other.name == face.name)
        {
            return true;
        }
    }
    false
}

fn confirmed_faces<'a>(index: &'a Value, model: &str) -> Vec<Held<'a>> {
    let mut faces = Vec::new();
    let Some(list) = index["faces"].as_array() else {
        return faces;
    };
    for face in list {
        if face["state"].as_str() != Some("confirmed") {
            continue;
        }
        if face["model_id"].as_str().unwrap_or(model) != model {
            continue;
        }
        let Some(name) = face["name"].as_str() else {
            continue;
        };
        let Some(embedding) = embedding_of(face) else {
            continue;
        };
        faces.push(Held { name, embedding });
    }
    faces
}

fn cutoff_for(index: &Value, model: &str) -> Result<f64, String> {
    if index["cutoff_model_id"].as_str() != Some(model) || !index["cutoff"].is_number() {
        return Err(
            "this library has no cutoff for this model version. faces_calibrate writes one"
                .to_string(),
        );
    }
    index["cutoff"]
        .as_f64()
        .ok_or_else(|| "cutoff is not a number".to_string())
}

fn name_for_cluster(index: &Value, cluster: &str, model: &str) -> Result<String, String> {
    let Some(list) = index["faces"].as_array() else {
        return Err("cluster has no confirmed name".to_string());
    };
    for face in list {
        if face["cluster"].as_str() != Some(cluster) {
            continue;
        }
        if face["model_id"].as_str().unwrap_or(model) != model {
            continue;
        }
        if face["state"].as_str() == Some("confirmed") {
            if let Some(name) = face["name"].as_str() {
                return Ok(name.to_string());
            }
        }
    }
    Err("cluster has no confirmed name".to_string())
}

fn selected_ids(process_library: &Path, arguments: &Value) -> Result<Vec<String>, String> {
    let index = faces::load(process_library)?;
    if let Some(ids) = arguments.get("face_ids") {
        let list = ids
            .as_array()
            .ok_or_else(|| "face_ids must be an array".to_string())?;
        let mut out = Vec::new();
        for id in list {
            let id = id
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| "face_ids must be strings".to_string())?;
            out.push(id.to_string());
        }
        if out.is_empty() {
            return Err("face_ids must not be empty".to_string());
        }
        return Ok(out);
    }
    let cluster = arguments
        .get("cluster")
        .and_then(Value::as_str)
        .filter(|cluster| !cluster.is_empty())
        .ok_or_else(|| "person_confirm needs a cluster or face_ids".to_string())?;
    let mut out = Vec::new();
    if let Some(faces) = index["faces"].as_array() {
        for face in faces {
            if face["cluster"].as_str() == Some(cluster) {
                if let Some(id) = face["id"].as_str() {
                    out.push(id.to_string());
                }
            }
        }
    }
    if out.is_empty() {
        return Err("cluster has no faces".to_string());
    }
    Ok(out)
}

fn embedding_of(face: &Value) -> Option<Vec<f64>> {
    let list = face.get("embedding")?.as_array()?;
    let mut embedding = Vec::new();
    for value in list {
        embedding.push(value.as_f64()?);
    }
    Some(embedding)
}

fn mean_embedding(faces: &[Held<'_>]) -> Vec<f64> {
    let width = faces.first().map(|face| face.embedding.len()).unwrap_or(0);
    let mut mean = vec![0.0; width];
    for face in faces {
        for (slot, value) in mean.iter_mut().zip(&face.embedding) {
            *slot += *value;
        }
    }
    mean
}

fn cosine(left: &[f64], right: &[f64]) -> f64 {
    let dot: f64 = left.iter().zip(right).map(|(a, b)| a * b).sum();
    let left_n = left.iter().map(|v| v * v).sum::<f64>().sqrt();
    let right_n = right.iter().map(|v| v * v).sum::<f64>().sqrt();
    if left_n == 0.0 || right_n == 0.0 {
        0.0
    } else {
        dot / (left_n * right_n)
    }
}

fn object_fields(arguments: &Value, allowed: &[&str]) -> Result<(), String> {
    let map = arguments
        .as_object()
        .ok_or_else(|| "arguments must be an object".to_string())?;
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown field {key}"));
        }
    }
    Ok(())
}

fn optional_string(arguments: &Value, key: &str) -> Result<Option<String>, String> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if !text.is_empty() => Ok(Some(text.clone())),
        Some(Value::String(_)) => Err(format!("{key} must not be empty")),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn write_report(path: &std::path::Path, value: &Value) -> Result<(), String> {
    faces::write_json(path, value)
}
