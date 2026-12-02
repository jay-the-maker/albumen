// SPDX-License-Identifier: Apache-2.0

//! Places are pictures with a resolved location.
//!
//! The location comes from EXIF GPS, then from a sidecar. Pictures without
//! a location are counted. This tool does not open a network connection.

use std::fs;
use std::path::Path;

use albumen_ingest::sha256_hex;
use serde_json::{json, Map, Value};

use crate::import;

pub fn list(process_library: &Path, arguments: &Value) -> Result<Value, String> {
    let map = arguments
        .as_object()
        .ok_or_else(|| "arguments must be an object".to_string())?;
    for key in map.keys() {
        if key != "cursor" && key != "limit" && key != "gps" {
            return Err(format!("unknown places field {key}"));
        }
    }
    let cursor = match map.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if !text.is_empty() => Some(text.as_str()),
        Some(Value::String(_)) => return Err("cursor must not be empty".to_string()),
        Some(_) => return Err("cursor must be a string".to_string()),
    };
    let limit = match map.get("limit") {
        None | Some(Value::Null) => 100usize,
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or_else(|| "limit must be a non-negative integer".to_string())?
            as usize,
        Some(_) => return Err("limit must be a non-negative integer".to_string()),
    };
    let box_filter = gps_box(map.get("gps"))?;
    let mut located = Vec::new();
    let mut without_gps = 0u64;
    walk(
        process_library,
        process_library,
        &mut located,
        &mut without_gps,
    )?;
    if let Some(filter) = box_filter {
        located.retain(|item| filter.contains(item.latitude, item.longitude));
    }
    located.sort_by(|left, right| left.path.cmp(&right.path));
    let start = match cursor {
        Some(cursor) => located
            .iter()
            .position(|item| item.path == cursor)
            .map(|index| index + 1)
            .unwrap_or(0),
        None => 0,
    };
    let page: Vec<&Place> = located.iter().skip(start).take(limit).collect();
    let next = if start + page.len() < located.len() {
        page.last().map(|item| item.path.clone())
    } else {
        None
    };
    Ok(json!({
        "without_gps": without_gps,
        "places": page.iter().map(|item| json!({
            "sha256": item.sha,
            "path": item.path,
            "latitude": item.latitude,
            "longitude": item.longitude,
            "captured": item.captured,
            "source": item.source,
        })).collect::<Vec<_>>(),
        "next_cursor": next,
    }))
}

struct Place {
    sha: String,
    path: String,
    latitude: f64,
    longitude: f64,
    captured: Option<String>,
    source: &'static str,
}

struct GpsBox {
    south: f64,
    north: f64,
    west: f64,
    east: f64,
}

impl GpsBox {
    fn contains(&self, latitude: f64, longitude: f64) -> bool {
        if latitude < self.south || latitude > self.north {
            return false;
        }
        if self.west <= self.east {
            longitude >= self.west && longitude <= self.east
        } else {
            longitude >= self.west || longitude <= self.east
        }
    }
}

fn gps_box(value: Option<&Value>) -> Result<Option<GpsBox>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let map = value
        .as_object()
        .ok_or_else(|| "gps must be an object".to_string())?;
    for key in map.keys() {
        if !matches!(key.as_str(), "south" | "north" | "west" | "east") {
            return Err(format!("unknown gps field {key}"));
        }
    }
    Ok(Some(GpsBox {
        south: number(map, "south")?,
        north: number(map, "north")?,
        west: number(map, "west")?,
        east: number(map, "east")?,
    }))
}

fn number(map: &Map<String, Value>, key: &str) -> Result<f64, String> {
    map.get(key)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{key} must be a finite number"))
}

fn walk(
    root: &Path,
    dir: &Path,
    located: &mut Vec<Place>,
    without_gps: &mut u64,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk(root, &path, located, without_gps)?;
            continue;
        }
        if !meta.is_file() || !is_picture(&path) {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| format!("path escaped the library: {}", path.display()))?;
        let relative = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let Some((latitude, longitude, source)) = import::gps_fix(&path) else {
            *without_gps += 1;
            continue;
        };
        located.push(Place {
            sha: sha256_hex(&path).map_err(|err| err.to_string())?,
            path: relative,
            latitude,
            longitude,
            captured: import::capture_day(&path),
            source,
        });
    }
    Ok(())
}

fn is_picture(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "tif" | "tiff"
    )
}
