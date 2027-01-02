// SPDX-License-Identifier: Apache-2.0

//! People and pet albums stored in the data folder.
//!
//! The photo folder is never written. Clusters, names, and embeddings live
//! in `vision/<library-key>/people-pets.json`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use albumen_ingest::dest;
use serde_json::{json, Value};

use crate::library_scan::{library_identity, library_key};

pub fn file(home: &Path, library: &Path) -> PathBuf {
    home.join("vision")
        .join(library_key(library))
        .join("people-pets.json")
}

pub fn load(home: &Path, library: &Path) -> Value {
    let path = file(home, library);
    let Ok(text) = fs::read_to_string(path) else {
        return empty();
    };
    serde_json::from_str(&text).unwrap_or_else(|_| empty())
}

/// The size and modified time of the people file. Equal stamps mean the same answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
}

pub fn file_stamp(home: &Path, library: &Path) -> FileStamp {
    let meta = fs::metadata(file(home, library)).ok();
    FileStamp {
        len: meta.as_ref().map_or(0, |meta| meta.len()),
        modified: meta.and_then(|meta| meta.modified().ok()),
    }
}

/// Every album with its name, cover, crop and size, but without the photo
/// list, so a phone can show the people screen without the whole index.
pub fn summary(home: &Path, library: &Path) -> Value {
    let doc = load(home, library);
    let clusters: Vec<Value> = doc
        .get("clusters")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    let mut row = row.clone();
                    if let Some(object) = row.as_object_mut() {
                        let count = object
                            .remove("members")
                            .and_then(|members| members.as_array().map(Vec::len))
                            .unwrap_or(0);
                        object.insert("member_count".to_string(), json!(count));
                    }
                    row
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "version": 1,
        "summary": true,
        "clusters": clusters,
        "rejected_merge_pairs": doc.get("rejected_merge_pairs").cloned().unwrap_or_else(|| json!([])),
    })
}

/// The saved face picture for one album, if the Mac has made it.
pub fn face_thumb(home: &Path, library: &Path, id: &str) -> Option<Vec<u8>> {
    let name: String = id
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if name.is_empty() {
        return None;
    }
    let directory = home
        .join("vision")
        .join(library_key(library))
        .join("thumbs");
    let current = directory.join(format!("{name}.v2.jpg"));
    if let Ok(bytes) = fs::read(&current) {
        return Some(bytes);
    }
    fs::read(directory.join(format!("{name}.jpg"))).ok()
}

/// One album with its photo list and no embedding.
pub fn one(home: &Path, library: &Path, id: &str) -> Option<Value> {
    let doc = load(home, library);
    let mut row = doc
        .get("clusters")?
        .as_array()?
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(id))?
        .clone();
    if let Some(object) = row.as_object_mut() {
        object.remove("centroid");
    }
    Some(json!({"version": 1, "clusters": [row]}))
}

pub fn view(home: &Path, library: &Path) -> Value {
    let doc = load(home, library);
    let clusters = doc.get("clusters").cloned().unwrap_or_else(|| json!([]));
    let rejected = doc
        .get("rejected_merge_pairs")
        .cloned()
        .unwrap_or_else(|| json!([]));
    json!({
        "version": 1,
        "clusters": clusters,
        "rejected_merge_pairs": rejected,
    })
}

pub fn apply(home: &Path, library: &Path, body: &Value) -> Result<Value, String> {
    refuse_inside(library, home)?;
    let action = body.get("action").and_then(Value::as_str).unwrap_or("");
    let mut doc = load(home, library);
    if doc.get("version").is_none() {
        doc = empty();
    }
    if action == "dismiss_merge" {
        let source = required(body, "source")?;
        let into = required(body, "into")?;
        remember_rejection(&mut doc, source, into);
        save(home, library, &doc)?;
        return Ok(view(home, library));
    }
    let clusters = doc
        .get_mut("clusters")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| "people file has no clusters".to_string())?;
    match action {
        "rename" => {
            let id = required(body, "id")?;
            let name = body.get("name").and_then(Value::as_str).unwrap_or("");
            let cluster = find_mut(clusters, id)?;
            cluster["name"] = json!(name);
        }
        "hide" => {
            let id = required(body, "id")?;
            let hidden = body
                .get("hidden")
                .and_then(Value::as_bool)
                .ok_or_else(|| "hidden must be true or false".to_string())?;
            let cluster = find_mut(clusters, id)?;
            cluster["hidden"] = json!(hidden);
        }
        "merge" => {
            let source = required(body, "source")?;
            let into = required(body, "into")?;
            if source == into {
                return Err("choose two albums to merge".to_string());
            }
            let source_index = index_of(clusters, source)?;
            let into_index = index_of(clusters, into)?;
            let source_kind = clusters[source_index]
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let into_kind = clusters[into_index]
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if source_kind != into_kind {
                return Err("a pet stays with pets, and a person stays with people".to_string());
            }
            let members = clusters[source_index]
                .get("members")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let centroid = clusters[source_index].get("centroid").cloned();
            let name = clusters[source_index]
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(extra) = members.as_array() {
                let target = clusters[into_index]
                    .as_object_mut()
                    .ok_or_else(|| "that album is not in the library".to_string())?;
                let list = target
                    .entry("members".to_string())
                    .or_insert_with(|| json!([]));
                let list = list
                    .as_array_mut()
                    .ok_or_else(|| "members must be a list".to_string())?;
                for item in extra {
                    if !list.contains(item) {
                        list.push(item.clone());
                    }
                }
            }
            if let Some(target) = clusters[into_index].as_object_mut() {
                if target
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty()
                    && !name.is_empty()
                {
                    target.insert("name".to_string(), json!(name));
                }
                if let Some(centroid) = centroid {
                    target.insert("centroid".to_string(), centroid);
                }
            }
            clusters.remove(source_index);
        }
        "favorite" => {
            let id = required(body, "id")?;
            let favorite = body
                .get("favorite")
                .and_then(Value::as_bool)
                .ok_or_else(|| "favorite must be true or false".to_string())?;
            let cluster = find_mut(clusters, id)?;
            cluster["favorite"] = json!(favorite);
        }
        "key_photo" => {
            let id = required(body, "id")?;
            let path = required(body, "path")?;
            let cluster = find_mut(clusters, id)?;
            let members = cluster
                .get("members")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !members.iter().any(|item| item.as_str() == Some(path)) {
                return Err("that photo is not in this album".to_string());
            }
            cluster["cover_path"] = json!(path);
            cluster["crop_x"] = json!(0);
            cluster["crop_y"] = json!(0);
            cluster["crop_w"] = json!(0);
            cluster["crop_h"] = json!(0);
        }
        "remove_member" => {
            let id = required(body, "id")?;
            let path = required(body, "path")?;
            let cluster = find_mut(clusters, id)?;
            let members = cluster
                .get("members")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let kept: Vec<Value> = members
                .into_iter()
                .filter(|item| item.as_str() != Some(path))
                .collect();
            let cover = cluster
                .get("cover_path")
                .and_then(Value::as_str)
                .unwrap_or("");
            if cover == path {
                let next = kept
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                cluster["cover_path"] = json!(next);
                cluster["crop_x"] = json!(0);
                cluster["crop_y"] = json!(0);
                cluster["crop_w"] = json!(0);
                cluster["crop_h"] = json!(0);
            }
            if kept.is_empty() {
                cluster["hidden"] = json!(true);
            }
            cluster["members"] = json!(kept);
        }
        _ => return Err("use rename, merge, or hide".to_string()),
    }
    save(home, library, &doc)?;
    Ok(view(home, library))
}

fn remember_rejection(doc: &mut Value, left: &str, right: &str) {
    let key = if left < right {
        format!("{left}|{right}")
    } else {
        format!("{right}|{left}")
    };
    let object = doc.as_object_mut();
    let Some(object) = object else { return };
    let list = object
        .entry("rejected_merge_pairs")
        .or_insert_with(|| json!([]));
    if let Some(list) = list.as_array_mut() {
        if !list.iter().any(|item| item.as_str() == Some(key.as_str())) {
            list.push(json!(key));
        }
    }
}

fn empty() -> Value {
    json!({"version": 1, "processed": [], "clusters": []})
}

fn required<'a>(body: &'a Value, key: &str) -> Result<&'a str, String> {
    body.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("{key} is required"))
}

fn index_of(clusters: &[Value], id: &str) -> Result<usize, String> {
    clusters
        .iter()
        .position(|cluster| cluster.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| "that album is not in the library".to_string())
}

fn find_mut<'a>(clusters: &'a mut [Value], id: &str) -> Result<&'a mut Value, String> {
    clusters
        .iter_mut()
        .find(|cluster| cluster.get("id").and_then(Value::as_str) == Some(id))
        .ok_or_else(|| "that album is not in the library".to_string())
}

fn save(home: &Path, library: &Path, doc: &Value) -> Result<(), String> {
    refuse_inside(library, home)?;
    let path = file(home, library);
    if let Some(parent) = path.parent() {
        dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let mut bytes = serde_json::to_vec_pretty(doc).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    let tmp = path.with_file_name(format!(".people-pets.{}.tmp", std::process::id()));
    let write = (|| -> Result<(), String> {
        let mut handle = dest::create_file(&tmp).map_err(|err| err.to_string())?;
        handle.write_all(&bytes).map_err(|err| err.to_string())?;
        handle.sync_all().map_err(|err| err.to_string())?;
        dest::rename(&tmp, &path).map_err(|err| err.to_string())?;
        Ok(())
    })();
    if write.is_err() {
        dest::remove_file_best_effort(&tmp);
    }
    write
}

fn refuse_inside(library: &Path, home: &Path) -> Result<(), String> {
    let lib = library_identity(library);
    let data = library_identity(home);
    // Windows paths separate folders with a backslash.
    if data == lib || data.starts_with(&format!("{lib}/")) || data.starts_with(&format!("{lib}\\"))
    {
        return Err("Albumen keeps people and pets in its data folder".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_a_favorite_and_a_dismissed_pair_stay_in_the_data_folder() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let home = std::env::temp_dir().join(format!("albumen-people-home-{stamp}"));
        let library = std::env::temp_dir().join(format!("albumen-people-lib-{stamp}"));
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&library);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&library).unwrap();
        let path = file(&home, &library);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"version":1,"processed":[],"clusters":[{"id":"a","kind":"person","name":"","hidden":false,"cover_path":"one.jpg","members":["one.jpg","two.jpg"],"centroid":[1.0,0.0]},{"id":"b","kind":"person","name":"Sam","hidden":false,"cover_path":"three.jpg","members":["three.jpg"],"centroid":[0.0,1.0]}]}"#,
        )
        .unwrap();
        let named = apply(
            &home,
            &library,
            &json!({"action": "rename", "id": "a", "name": "Ada"}),
        )
        .unwrap();
        assert_eq!(named["clusters"][0]["name"], "Ada");
        let favorite = apply(
            &home,
            &library,
            &json!({"action": "favorite", "id": "a", "favorite": true}),
        )
        .unwrap();
        assert_eq!(favorite["clusters"][0]["favorite"], true);
        let keyed = apply(
            &home,
            &library,
            &json!({"action": "key_photo", "id": "a", "path": "two.jpg"}),
        )
        .unwrap();
        assert_eq!(keyed["clusters"][0]["cover_path"], "two.jpg");
        let trimmed = apply(
            &home,
            &library,
            &json!({"action": "remove_member", "id": "a", "path": "one.jpg"}),
        )
        .unwrap();
        assert_eq!(trimmed["clusters"][0]["members"], json!(["two.jpg"]));
        let dismissed = apply(
            &home,
            &library,
            &json!({"action": "dismiss_merge", "source": "b", "into": "a"}),
        )
        .unwrap();
        assert_eq!(dismissed["rejected_merge_pairs"], json!(["a|b"]));
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&library);
    }
}
