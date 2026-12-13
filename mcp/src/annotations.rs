// SPDX-License-Identifier: Apache-2.0

//! Favorites and ratings kept in the data folder, keyed by a library path.
//!
//! The file is `annotations/<library-key>.json` under `ALBUMEN_HOME`. The
//! photo folder is only read, and only to confirm the path stays inside it.
//! A rating is a whole number from 0 to 5. A path that climbs out of the
//! library is refused.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use albumen_ingest::dest;
use serde_json::{json, Map, Value};

use crate::library_file::{open_library_file, relative_rejected};
use crate::library_scan::library_key;

pub struct Change {
    pub favorite: Option<bool>,
    pub rating: Option<u8>,
    pub flagged: Option<bool>,
}

#[derive(Debug)]
pub enum AnnoError {
    Status(u16, &'static str),
    Store,
}

/// Every mark for this library. Missing file is an empty map.
pub fn list(home: &Path, library: &Path) -> Result<Value, AnnoError> {
    let file = annotations_file(home, library)?;
    let items = load_items(&file)?;
    Ok(json!({"items": items}))
}

/// Update one photo. Omitted fields stay as they are. The returned record is
/// what was stored.
pub fn update(
    home: &Path,
    library: &Path,
    relative: &str,
    change: Change,
    updated: &str,
) -> Result<Value, AnnoError> {
    if relative_rejected(relative) {
        return Err(AnnoError::Status(400, "that path is not in the library"));
    }
    open_library_file(library, relative).map_err(path_status)?;
    let file = annotations_file(home, library)?;
    let mut items = load_items(&file)?;
    let mut record = items.get(relative).cloned().unwrap_or_else(|| {
        json!({
            "favorite": false,
            "rating": null,
            "flagged": false,
            "updated": Value::Null,
        })
    });
    let write = change.favorite.is_some() || change.rating.is_some() || change.flagged.is_some();
    if let Some(favorite) = change.favorite {
        record["favorite"] = json!(favorite);
    }
    if let Some(rating) = change.rating {
        record["rating"] = json!(rating);
    }
    if let Some(flagged) = change.flagged {
        record["flagged"] = json!(flagged);
    }
    if write {
        record["updated"] = json!(updated);
        if record.get("favorite").and_then(Value::as_bool).is_none() {
            record["favorite"] = json!(false);
        }
        let map = items.as_object_mut().ok_or(AnnoError::Store)?;
        map.insert(relative.to_string(), record.clone());
        write_items(&file, &items)?;
    }
    let mut view = record;
    view["path"] = json!(relative);
    Ok(view)
}

fn path_status(status: u16) -> AnnoError {
    let message = match status {
        403 => "that path is not in the library",
        404 => "that path is not in the library",
        _ => "that path is not in the library",
    };
    AnnoError::Status(status, message)
}

fn annotations_file(home: &Path, library: &Path) -> Result<PathBuf, AnnoError> {
    let lib = crate::library_scan::library_identity(library);
    let data = crate::library_scan::library_identity(home);
    if data == lib || data.starts_with(&format!("{lib}/")) || data.starts_with(&format!("{lib}\\"))
    {
        return Err(AnnoError::Store);
    }
    Ok(home
        .join("annotations")
        .join(format!("{}.json", library_key(library))))
}

fn load_items(path: &Path) -> Result<Value, AnnoError> {
    if !path.is_file() {
        return Ok(json!({}));
    }
    let text = fs::read_to_string(path).map_err(|_| AnnoError::Store)?;
    let value: Value = serde_json::from_str(&text).map_err(|_| AnnoError::Store)?;
    let Some(items) = value.get("items").and_then(Value::as_object) else {
        return Err(AnnoError::Store);
    };
    let mut clean = Map::new();
    for (path, record) in items {
        if relative_rejected(path) {
            continue;
        }
        let favorite = record
            .get("favorite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rating = record
            .get("rating")
            .and_then(Value::as_u64)
            .and_then(|number| u8::try_from(number).ok().filter(|rating| *rating <= 5));
        let flagged = record
            .get("flagged")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let updated = record
            .get("updated")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        clean.insert(
            path.clone(),
            json!({
                "favorite": favorite,
                "rating": rating,
                "flagged": flagged,
                "updated": updated,
            }),
        );
    }
    Ok(Value::Object(clean))
}

fn write_items(path: &Path, items: &Value) -> Result<(), AnnoError> {
    let mut bytes = serde_json::to_vec_pretty(&json!({
        "version": 1,
        "items": items,
    }))
    .map_err(|_| AnnoError::Store)?;
    bytes.push(b'\n');
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|_| AnnoError::Store)?;
        }
    }
    let name = path
        .file_name()
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_else(|| "annotations.json".to_string());
    let partial = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let write = (|| -> Result<(), ()> {
        let mut file = dest::create_file(&partial).map_err(|_| ())?;
        file.write_all(&bytes).map_err(|_| ())?;
        file.sync_all().map_err(|_| ())?;
        dest::rename(&partial, path).map_err(|_| ())?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                dest::sync_dir(parent).map_err(|_| ())?;
            }
        }
        Ok(())
    })();
    if write.is_err() {
        dest::remove_file_best_effort(&partial);
    }
    write.map_err(|()| AnnoError::Store)
}

/// `rating` is absent, a whole number from 0 to 5, or rejected.
pub fn rating_value(value: Option<&Value>) -> Result<Option<u8>, AnnoError> {
    match value {
        None => Ok(None),
        Some(Value::Number(number)) => {
            let Some(parsed) = number.as_u64() else {
                return Err(AnnoError::Status(
                    400,
                    "rating is a whole number from 0 to 5",
                ));
            };
            if parsed > 5 {
                return Err(AnnoError::Status(
                    400,
                    "rating is a whole number from 0 to 5",
                ));
            }
            match u8::try_from(parsed) {
                Ok(rating) => Ok(Some(rating)),
                Err(_) => Err(AnnoError::Status(
                    400,
                    "rating is a whole number from 0 to 5",
                )),
            }
        }
        Some(_) => Err(AnnoError::Status(
            400,
            "rating is a whole number from 0 to 5",
        )),
    }
}

pub fn favorite_value(value: Option<&Value>) -> Result<Option<bool>, AnnoError> {
    match value {
        None => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(AnnoError::Status(400, "favorite is true or false")),
    }
}

pub fn flagged_value(value: Option<&Value>) -> Result<Option<bool>, AnnoError> {
    match value {
        None => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(AnnoError::Status(400, "flagged is true or false")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flag_sits_beside_a_favorite_and_an_older_file_still_opens() {
        let home = tempfile::tempdir().unwrap();
        let library = tempfile::tempdir().unwrap();
        fs::write(library.path().join("a.jpg"), b"synthetic").unwrap();
        let file = annotations_file(home.path(), library.path()).unwrap();
        dest::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            br#"{"version":1,"items":{"a.jpg":{"favorite":true,"rating":4,"updated":"2020-01-01T00:00:00Z"}}}"#,
        )
        .unwrap();
        let listed = list(home.path(), library.path()).unwrap();
        assert_eq!(listed["items"]["a.jpg"]["favorite"], true);
        assert_eq!(listed["items"]["a.jpg"]["flagged"], false);
        let saved = update(
            home.path(),
            library.path(),
            "a.jpg",
            Change {
                favorite: None,
                rating: None,
                flagged: Some(true),
            },
            "2020-01-02T00:00:00Z",
        )
        .unwrap();
        assert_eq!(saved["favorite"], true);
        assert_eq!(saved["rating"], 4);
        assert_eq!(saved["flagged"], true);
        let again = list(home.path(), library.path()).unwrap();
        assert_eq!(again["items"]["a.jpg"]["flagged"], true);
        assert_eq!(again["items"]["a.jpg"]["favorite"], true);
        assert!(file.starts_with(home.path()));
        assert_eq!(
            fs::read(library.path().join("a.jpg")).unwrap(),
            b"synthetic"
        );
    }
}
