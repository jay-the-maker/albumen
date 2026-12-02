// SPDX-License-Identifier: Apache-2.0

//! Local activity for the person running Albumen.
//!
//! Lines stay in the data folder. Nothing here opens a socket or sends a
//! report anywhere.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_ingest::dest;
use serde_json::{json, Value};

use crate::import;

const DEFAULT_CAP: u64 = 256 * 1024;

pub fn begin(process_library: &Path, job: &str) {
    let _ = write_status(process_library, job, "running", 0, 0, 0.0);
}

/// Record the first browse page in this process.
///
/// Later pages do not touch the data folder. A status rewrite and an
/// activity line on every page made warm browse miss the directory-walk
/// budget. The first page still leaves the job and one activity line.
pub fn page(process_library: &Path, files: u64, elapsed_secs: f64) {
    static RECORDED: AtomicBool = AtomicBool::new(false);
    if RECORDED.swap(true, Ordering::Relaxed) {
        return;
    }
    let rate = if elapsed_secs > 0.0 {
        files as f64 / elapsed_secs
    } else {
        0.0
    };
    let _ = write_status_fast(process_library, "browse", "finished", files, files, rate);
    let _ = append_fast(
        process_library,
        &json!({
            "at": utc_now(),
            "level": "info",
            "job": "browse",
            "message": "finished",
            "files_scanned": files,
            "files_read": files,
            "files_per_second": rate,
        }),
    );
}

pub fn progress(process_library: &Path, job: &str, scanned: u64, read: u64, rate: f64) {
    let _ = write_status(process_library, job, "running", scanned, read, rate);
}

pub fn finish(process_library: &Path, job: &str, scanned: u64, read: u64, elapsed_secs: f64) {
    let rate = if elapsed_secs > 0.0 {
        read as f64 / elapsed_secs
    } else {
        0.0
    };
    let _ = write_status(process_library, job, "finished", scanned, read, rate);
    let _ = append(
        process_library,
        &json!({
            "at": utc_now(),
            "level": "info",
            "job": job,
            "message": "finished",
            "files_scanned": scanned,
            "files_read": read,
            "files_per_second": rate,
        }),
    );
}

pub fn log(process_library: &Path, level: &str, job: &str, message: &str) {
    let _ = append(
        process_library,
        &json!({
            "at": utc_now(),
            "level": level,
            "job": job,
            "message": message,
        }),
    );
}

pub fn report(process_library: &Path, redact: bool) -> Result<Value, String> {
    let data = import::data_folder(process_library)?;
    let status = read_json(&data.join("diagnostics/status.json"));
    let recent = recent_lines(&data.join("diagnostics/activity.jsonl"), 8);
    let cache = cache_bytes(&data);
    let mut value = json!({
        "job": status.get("job").cloned().unwrap_or(json!("idle")),
        "state": status.get("state").cloned().unwrap_or(json!("idle")),
        "files_scanned": status.get("files_scanned").cloned().unwrap_or(json!(0)),
        "files_read": status.get("files_read").cloned().unwrap_or(json!(0)),
        "files_per_second": status.get("files_per_second").cloned().unwrap_or(json!(0.0)),
        "preview_cache_bytes": cache,
        "data_folder_bytes": dir_bytes(&data),
        "data_folder": data.display().to_string(),
        "library": process_library.display().to_string(),
        "recent": recent,
        "telemetry": false,
    });
    if redact {
        value = redact_paths(&value, process_library, &data);
    }
    Ok(value)
}

fn write_status(
    process_library: &Path,
    job: &str,
    state: &str,
    scanned: u64,
    read: u64,
    rate: f64,
) -> Result<(), String> {
    let path = diag_dir(process_library)?.join("status.json");
    let value = json!({
        "at": utc_now(),
        "job": job,
        "state": state,
        "files_scanned": scanned,
        "files_read": read,
        "files_per_second": (rate * 10.0).round() / 10.0,
    });
    crate::faces::write_json(&path, &value)
}

fn append(process_library: &Path, line: &Value) -> Result<(), String> {
    let dir = diag_dir(process_library)?;
    let path = dir.join("activity.jsonl");
    rotate(&path)?;
    let text = serde_json::to_string(line).map_err(|err| err.to_string())?;
    dest::append_line(&path, &text).map_err(|err| err.to_string())
}

fn write_status_fast(
    process_library: &Path,
    job: &str,
    state: &str,
    scanned: u64,
    read: u64,
    rate: f64,
) -> Result<(), String> {
    let path = diag_dir(process_library)?.join("status.json");
    let value = json!({
        "at": utc_now(),
        "job": job,
        "state": state,
        "files_scanned": scanned,
        "files_read": read,
        "files_per_second": (rate * 10.0).round() / 10.0,
    });
    let mut bytes = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    let partial = path.with_extension(format!("json.partial-{}", std::process::id()));
    {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        std::io::Write::write_all(&mut file, &bytes).map_err(|err| err.to_string())?;
    }
    dest::rename(&partial, &path).map_err(|err| err.to_string())
}

fn append_fast(process_library: &Path, line: &Value) -> Result<(), String> {
    let dir = diag_dir(process_library)?;
    let path = dir.join("activity.jsonl");
    rotate(&path)?;
    let text = serde_json::to_string(line).map_err(|err| err.to_string())?;
    let mut bytes = text.into_bytes();
    if !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    let mut file = dest::open_append(&path).map_err(|err| err.to_string())?;
    std::io::Write::write_all(&mut file, &bytes).map_err(|err| err.to_string())
}

fn rotate(path: &Path) -> Result<(), String> {
    let len = path.metadata().map(|meta| meta.len()).unwrap_or(0);
    if len <= cap() {
        return Ok(());
    }
    let previous = path.with_file_name("activity.jsonl.1");
    dest::rename(path, &previous).map_err(|err| err.to_string())
}

fn cap() -> u64 {
    std::env::var("ALBUMEN_DIAG_CAP")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(DEFAULT_CAP)
}

fn diag_dir(process_library: &Path) -> Result<PathBuf, String> {
    let dir = import::data_folder(process_library)?.join("diagnostics");
    dest::create_dir_all(&dir).map_err(|err| err.to_string())?;
    Ok(dir)
}

fn cache_bytes(data: &Path) -> u64 {
    let mut total = dir_bytes(&data.join("thumbnails"));
    if let Some(dir) = crate::thumbnail::default_thumbnail_dir() {
        if dir != data.join("thumbnails") {
            total += dir_bytes(&dir);
        }
    }
    total
}

fn dir_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn recent_lines(path: &Path, limit: usize) -> Vec<Value> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for line in text.lines().rev() {
        if rows.len() >= limit {
            break;
        }
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            let level = value["level"].as_str().unwrap_or("");
            if level == "error" || level == "warning" || level == "info" {
                rows.push(value);
            }
        }
    }
    rows.reverse();
    rows
}

fn read_json(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(json!({}))
}

fn redact_paths(value: &Value, library: &Path, data: &Path) -> Value {
    match value {
        Value::String(text) => Value::String(redact_text(text, library, data)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_paths(item, library, data))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                out.insert(key.clone(), redact_paths(item, library, data));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn redact_text(text: &str, library: &Path, data: &Path) -> String {
    let library = library.display().to_string();
    let data = data.display().to_string();
    text.replace(&data, "<data>").replace(&library, "<library>")
}

fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(mut z: i64) -> (i32, u32, u32) {
    z += 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year as i32, month as u32, day as u32)
}
