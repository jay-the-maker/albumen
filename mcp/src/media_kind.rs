// SPDX-License-Identifier: Apache-2.0

//! Media kinds and smart collections.
//!
//! Extension, filename, and already-known dimensions decide the collection.
//! That work does not decode a picture. A later pass can fill in width and
//! frame rate, then the same rules run again. The library folder is only read.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use albumen_ingest::dest;
use serde_json::{json, Value};

pub const EPOCH: i64 = 1;

pub const SLUGS: [&str; 9] = [
    "videos",
    "panoramas",
    "slomo",
    "live_photos",
    "spatial",
    "spatial_3d",
    "raw",
    "screenshots",
    "animated",
];

const PHOTO_EXT: &[&str] = &[
    "jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "tif", "tiff", "bmp", "avif",
];
const RAW_EXT: &[&str] = &[
    "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "srw", "pef",
];
const VIDEO_EXT: &[&str] = &[
    "mov", "mp4", "m4v", "avi", "mkv", "3gp", "mts", "m2ts", "webm", "wmv", "insv",
];
const MODEL_EXT: &[&str] = &[
    "usdz", "usd", "usda", "usdc", "glb", "gltf", "ply", "splat", "obj", "stl", "3mf", "insp",
];
const STILL_LIVE: &[&str] = &["jpg", "jpeg", "heic", "heif"];

#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub animated: Option<bool>,
    /// Spatial capture: a stereo-pair HEIC/HEIF, or an MV-HEVC spatial video.
    pub spatial: Option<bool>,
}

pub fn extension(name: &str) -> String {
    name.rsplit('.').next().unwrap_or("").to_ascii_lowercase()
}

pub fn indexed(name: &str) -> bool {
    let ext = extension(name);
    PHOTO_EXT.contains(&ext.as_str())
        || RAW_EXT.contains(&ext.as_str())
        || VIDEO_EXT.contains(&ext.as_str())
        || MODEL_EXT.contains(&ext.as_str())
}

pub fn kind_for(name: &str) -> &'static str {
    let ext = extension(name);
    if VIDEO_EXT.contains(&ext.as_str()) {
        "video"
    } else if MODEL_EXT.contains(&ext.as_str()) {
        "model3d"
    } else {
        "photo"
    }
}

/// Smart-collection tags for one file. `siblings` are the other names in the
/// same folder, including this file.
pub fn media_types(
    name: &str,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<f64>,
    animated: Option<bool>,
    comment: Option<&str>,
    siblings: &[&str],
) -> Vec<&'static str> {
    let ext = extension(name);
    let mut tags = Vec::new();
    let live_still = STILL_LIVE.contains(&ext.as_str()) && sibling_has(name, siblings, &["mov"]);
    let live_companion = ext == "mov" && sibling_has(name, siblings, STILL_LIVE);
    if VIDEO_EXT.contains(&ext.as_str()) && !live_companion {
        tags.push("videos");
    }
    if slomo(name, fps) {
        tags.push("slomo");
    }
    if panorama(name, width, height) {
        tags.push("panoramas");
    }
    if live_still {
        tags.push("live_photos");
    }
    if spatial(name, &ext) {
        tags.push("spatial_3d");
    }
    if RAW_EXT.contains(&ext.as_str()) {
        tags.push("raw");
    }
    if screenshot(name, comment) {
        tags.push("screenshots");
    }
    if ext == "gif" || (ext == "webp" && animated == Some(true)) {
        tags.push("animated");
    }
    tags
}

pub fn attach(line: &mut Value, name: &str, siblings: &[&str], facts: &Facts) {
    let comment = line.get("user_comment").and_then(Value::as_str);
    let tags = media_types(
        name,
        facts.width,
        facts.height,
        facts.fps,
        facts.animated,
        comment,
        siblings,
    );
    let mut tags = tags;
    if facts.spatial == Some(true) && !tags.contains(&"spatial") {
        tags.push("spatial");
    }
    line["kind"] = json!(kind_for(name));
    line["media_types"] = json!(tags);
    if let Some(spatial) = facts.spatial {
        line["spatial"] = json!(spatial);
    }
    if let Some(width) = facts.width {
        line["width"] = json!(width);
    }
    if let Some(height) = facts.height {
        line["height"] = json!(height);
    }
    if let Some(fps) = facts.fps {
        line["fps"] = json!(fps);
    }
}

/// The first catalog line has no `media` generation yet.
pub fn catalog_needs_pass(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    if reader.read_line(&mut line).ok().unwrap_or(0) == 0 {
        return false;
    }
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return true;
    };
    value.get("media").and_then(Value::as_i64).unwrap_or(0) < EPOCH
}

pub fn counts(catalog: &Path) -> Result<Value, String> {
    let mut totals = empty_counts();
    stream(catalog, |value| {
        for tag in tags_of(value) {
            if let Some(count) = totals.get_mut(tag.as_str()) {
                *count += 1;
            }
        }
    })?;
    Ok(json!(totals))
}

pub fn collection(
    catalog: &Path,
    slug: &str,
    cursor: usize,
    limit: usize,
) -> Result<Value, String> {
    if !SLUGS.contains(&slug) {
        return Err("that media type is not a collection".to_string());
    }
    let limit = limit.clamp(1, 2000);
    let mut matched = 0usize;
    let mut photos = Vec::new();
    stream(catalog, |value| {
        let tags = tags_of(value);
        if !tags.iter().any(|tag| *tag == slug) {
            return;
        }
        if matched >= cursor && photos.len() < limit {
            photos.push(summary_of(value, &tags));
        }
        matched += 1;
    })?;
    Ok(json!({
        "media_type": slug,
        "count": matched,
        "photos": photos,
    }))
}

/// One page of every catalog photo, or the photos `keep` accepts.
///
/// `limit` is capped at 2000, the same bound as [`collection`]. The response
/// holds one page. The catalog file is the source of the page.
pub fn catalog_page(
    catalog: &Path,
    cursor: usize,
    limit: usize,
    keep: impl Fn(&Value) -> bool,
) -> Result<Value, String> {
    let limit = limit.clamp(1, 2000);
    let mut matched = 0usize;
    let mut photos = Vec::new();
    stream(catalog, |value| {
        if !keep(value) {
            return;
        }
        if matched >= cursor && photos.len() < limit {
            let tags = tags_of(value);
            photos.push(summary_of(value, &tags));
        }
        matched += 1;
    })?;
    Ok(json!({
        "count": matched,
        "cursor": cursor,
        "photos": photos,
    }))
}

/// Visit each catalog photo. Header lines and blank lines are skipped.
pub fn visit_catalog(catalog: &Path, visit: impl FnMut(&Value)) -> Result<(), String> {
    stream(catalog, visit)
}

/// One summary from a catalog line. Older lines have no kind and still load.
pub fn summarize_line(line: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(line).ok()?;
    if value
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        return None;
    }
    let tags = tags_of(&value);
    Some(summary_of(&value, &tags))
}

pub fn saved_facts(catalog: &Path) -> BTreeMap<String, Facts> {
    let mut found = BTreeMap::new();
    let _ = stream(catalog, |value| {
        let Some(path) = value.get("path").and_then(Value::as_str) else {
            return;
        };
        let facts = facts_of(value);
        if facts.width.is_some()
            || facts.fps.is_some()
            || facts.animated.is_some()
            || facts.spatial.is_some()
        {
            found.insert(path.to_string(), facts);
        }
    });
    found
}

/// Fill width and slow-motion marks for lines that do not have them yet.
/// The catalog rewrite stays in the data folder. Library files are only read.
pub fn enrich(library: &Path, catalog: &Path, shutdown: &AtomicBool) -> Result<(), String> {
    if !catalog.is_file() || shutdown.load(Ordering::Relaxed) {
        return Ok(());
    }
    let parent = catalog.parent().unwrap_or(catalog);
    dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    let partial = parent.join(format!(".photos-media-{}.jsonl", std::process::id()));
    let input = File::open(catalog).map_err(|err| err.to_string())?;
    let mut output = dest::create_file(&partial).map_err(|err| err.to_string())?;
    let mut probed = 0u32;
    for line in BufReader::new(input).lines() {
        if shutdown.load(Ordering::Relaxed) {
            drop(output);
            let _ = dest::remove_file(&partial);
            return Ok(());
        }
        let line = line.map_err(|err| err.to_string())?;
        if line.is_empty() {
            continue;
        }
        let mut value: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(_) => {
                writeln!(output, "{line}").map_err(|err| err.to_string())?;
                continue;
            }
        };
        if value.get("path").and_then(Value::as_str).is_none() {
            if value.get("v").is_some() {
                value["media"] = json!(EPOCH);
            }
            writeln!(output, "{}", serde_json::to_string(&value).unwrap_or(line))
                .map_err(|err| err.to_string())?;
            continue;
        }
        let name = value
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| value.get("path").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let mut facts = facts_of(&value);
        let ext = extension(&name);
        let want_size =
            facts.width.is_none() && (PHOTO_EXT.contains(&ext.as_str()) || ext == "gif");
        let want_slomo =
            VIDEO_EXT.contains(&ext.as_str()) && facts.fps.is_none() && !slomo(&name, None);
        let want_webp = ext == "webp" && facts.animated.is_none();
        let want_spatial = facts.spatial.is_none() && spatial_candidate(&ext);
        if want_size || want_slomo || want_webp || want_spatial {
            if let Some(path) = value.get("path").and_then(Value::as_str) {
                if let Some(probed_facts) = probe(library, path, &ext) {
                    if facts.width.is_none() {
                        facts.width = probed_facts.width;
                        facts.height = probed_facts.height;
                    }
                    if facts.fps.is_none() {
                        facts.fps = probed_facts.fps;
                    }
                    if facts.animated.is_none() {
                        facts.animated = probed_facts.animated;
                    }
                    if facts.spatial.is_none() {
                        facts.spatial = probed_facts.spatial;
                    }
                }
            }
            probed += 1;
            if probed.is_multiple_of(16) {
                thread::sleep(Duration::from_millis(pause_ms()));
            }
        }
        let names = [name.as_str()];
        attach(&mut value, &name, &names, &facts);
        writeln!(
            output,
            "{}",
            serde_json::to_string(&value).map_err(|err| err.to_string())?
        )
        .map_err(|err| err.to_string())?;
    }
    output.sync_all().map_err(|err| err.to_string())?;
    drop(output);
    if shutdown.load(Ordering::Relaxed) {
        let _ = dest::remove_file(&partial);
        return Ok(());
    }
    dest::rename(&partial, catalog).map_err(|err| err.to_string())?;
    let _ = dest::sync_dir(parent);
    Ok(())
}

fn probe(library: &Path, relative: &str, ext: &str) -> Option<Facts> {
    let path = library.join(relative);
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 256 * 1024];
    let n = file.read(&mut head).ok()?;
    let head = &head[..n];
    let mut facts = Facts {
        width: None,
        height: None,
        fps: None,
        animated: None,
        spatial: None,
    };
    if spatial_candidate(ext) {
        facts.spatial = spatial_capture(&mut file, ext);
    }
    if let Some((width, height)) = image_size(head) {
        facts.width = Some(width);
        facts.height = Some(height);
    }
    if ext == "webp" {
        facts.animated = Some(head.windows(4).any(|window| window == b"ANIM"));
    }
    if VIDEO_EXT.contains(&ext) {
        let mut marked = head
            .windows(5)
            .any(|window| window.eq_ignore_ascii_case(b"SLOMO"));
        if !marked {
            if let Ok(len) = file.seek(SeekFrom::End(0)) {
                let start = len.saturating_sub(256 * 1024);
                if file.seek(SeekFrom::Start(start)).is_ok() {
                    let mut tail = [0u8; 256 * 1024];
                    if let Ok(n) = file.read(&mut tail) {
                        marked = tail[..n]
                            .windows(5)
                            .any(|window| window.eq_ignore_ascii_case(b"SLOMO"));
                    }
                }
            }
        }
        if marked {
            facts.fps = Some(120.0);
        }
    }
    Some(facts)
}

/// Files whose container can mark a spatial capture.
fn spatial_candidate(ext: &str) -> bool {
    matches!(ext, "heic" | "heif" | "hif" | "mov" | "mp4" | "m4v")
}

/// Spatial capture detection from the container, without decoding pixels.
///
/// A spatial photo (HEIC/HEIF) lists a stereo pair in its meta box: a group
/// list (grpl) holding a stereo-pair entity group (ster). A spatial video
/// (QuickTime/MP4) carries MV-HEVC: the video sample entry hvc1/hev1 holds an
/// L-HEVC decoder configuration record (lhvC) for the second eye, and Apple
/// spatial videos also carry a video extended usage box (vexu). Only box
/// headers are read, by seeking, so large videos cost a few reads. The file
/// is only read.
fn spatial_capture(file: &mut File, ext: &str) -> Option<bool> {
    let len = file.seek(SeekFrom::End(0)).ok()?;
    if len == 0 {
        // An empty file may still be receiving its contents.
        return None;
    }
    let photo = matches!(ext, "heic" | "heif" | "hif");
    let mut found = false;
    let mut metadata = false;
    let mut readable = true;
    walk_boxes(file, 0, len, 0, &mut readable, &mut |kind| {
        if (photo && kind == *b"meta") || (!photo && kind == *b"moov") {
            metadata = true;
        }
        if photo && kind == *b"ster" {
            found = true;
        }
        if !photo && (kind == *b"lhvC" || kind == *b"vexu") {
            found = true;
        }
        !found
    });
    if found {
        return Some(true);
    }
    // A copy that ends between boxes may not include its metadata yet.
    (readable && metadata).then_some(false)
}

const CONTAINERS: [&[u8; 4]; 6] = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"grpl"];
const VISUAL_ENTRIES: [&[u8; 4]; 4] = [b"hvc1", b"hev1", b"hvc2", b"hev2"];

/// Visit box types in [start, end). visit returns false to stop.
fn walk_boxes(
    file: &mut File,
    start: u64,
    end: u64,
    depth: u8,
    readable: &mut bool,
    visit: &mut dyn FnMut([u8; 4]) -> bool,
) -> bool {
    if depth > 12 {
        return true;
    }
    let mut at = start;
    while at + 8 <= end {
        let mut header = [0u8; 16];
        if file.seek(SeekFrom::Start(at)).is_err() || file.read_exact(&mut header[..8]).is_err() {
            *readable = false;
            return false;
        }
        let mut size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as u64;
        let kind = [header[4], header[5], header[6], header[7]];
        let mut header_len = 8u64;
        if size == 1 {
            if file.read_exact(&mut header[8..16]).is_err() {
                *readable = false;
                return false;
            }
            size = u64::from_be_bytes([
                header[8], header[9], header[10], header[11], header[12], header[13], header[14],
                header[15],
            ]);
            header_len = 16;
        } else if size == 0 {
            size = end - at;
        }
        let traversed = kind == *b"meta"
            || kind == *b"stsd"
            || CONTAINERS.contains(&&kind)
            || VISUAL_ENTRIES.contains(&&kind);
        if header[..4] == [0, 0, 0, 0] && traversed {
            // An open-ended metadata box can end on a child boundary while
            // the file is still being copied. Keep any marker found inside it,
            // but do not save a negative result.
            *readable = false;
        }
        if size < header_len || size > end - at {
            // The file may be incomplete. Leave it unmarked so a later pass
            // checks it again once more of its contents are available.
            *readable = false;
            return true;
        }
        let body = at + header_len;
        let stop = at + size;
        if !visit(kind) {
            return false;
        }
        let child = if kind == *b"meta" {
            Some(body + 4)
        } else if CONTAINERS.contains(&&kind) {
            Some(body)
        } else if kind == *b"stsd" {
            Some(body + 8)
        } else if VISUAL_ENTRIES.contains(&&kind) {
            // VisualSampleEntry: 8 bytes of sample entry fields, then 70 bytes of visual fields.
            Some(body + 78)
        } else {
            None
        };
        if let Some(child_start) = child {
            if child_start < stop
                && !walk_boxes(file, child_start, stop, depth + 1, readable, visit)
            {
                return false;
            }
        }
        at = stop;
    }
    true
}

pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24 {
        let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return Some((width, height));
    }
    if (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) && bytes.len() >= 10 {
        let width = u16::from_le_bytes(bytes[6..8].try_into().ok()?) as u32;
        let height = u16::from_le_bytes(bytes[8..10].try_into().ok()?) as u32;
        return Some((width, height));
    }
    jpeg_size(bytes)
}

fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut index = 2usize;
    while index + 3 < bytes.len() {
        if bytes[index] != 0xff {
            index += 1;
            continue;
        }
        let marker = bytes[index + 1];
        if marker == 0xd8 || marker == 0xd9 || (0xd0..=0xd7).contains(&marker) || marker == 0x01 {
            index += 2;
            continue;
        }
        if index + 4 > bytes.len() {
            return None;
        }
        let length = u16::from_be_bytes([bytes[index + 2], bytes[index + 3]]) as usize;
        if length < 2 || index + 2 + length > bytes.len() {
            return None;
        }
        let sof = matches!(
            marker,
            0xc0 | 0xc1
                | 0xc2
                | 0xc3
                | 0xc5
                | 0xc6
                | 0xc7
                | 0xc9
                | 0xca
                | 0xcb
                | 0xcd
                | 0xce
                | 0xcf
        );
        if sof && length >= 7 {
            let height = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]) as u32;
            let width = u16::from_be_bytes([bytes[index + 7], bytes[index + 8]]) as u32;
            return Some((width, height));
        }
        index += 2 + length;
    }
    None
}

fn stream(catalog: &Path, mut visit: impl FnMut(&Value)) -> Result<(), String> {
    if !catalog.is_file() {
        return Ok(());
    }
    let file = File::open(catalog).map_err(|err| err.to_string())?;
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|err| err.to_string())?;
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            continue;
        }
        visit(&value);
    }
    Ok(())
}

fn tags_of(value: &Value) -> Vec<String> {
    if let Some(list) = value.get("media_types").and_then(Value::as_array) {
        return list
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
    }
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| value.get("path").and_then(Value::as_str))
        .unwrap_or("");
    let facts = facts_of(value);
    let comment = value.get("user_comment").and_then(Value::as_str);
    let mut tags: Vec<String> = media_types(
        name,
        facts.width,
        facts.height,
        facts.fps,
        facts.animated,
        comment,
        &[name],
    )
    .into_iter()
    .map(str::to_string)
    .collect();
    if facts.spatial == Some(true) && !tags.iter().any(|tag| tag == "spatial") {
        tags.push("spatial".to_string());
    }
    tags
}

fn summary_of(value: &Value, tags: &[String]) -> Value {
    let path = value.get("path").and_then(Value::as_str).unwrap_or("");
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or(path);
    let mut summary = json!({
        "path": path,
        "name": name,
        "day": value.get("day").and_then(Value::as_str).unwrap_or(""),
        "mtime": value.get("mtime").and_then(Value::as_i64).unwrap_or(0),
        "kind": value.get("kind").and_then(Value::as_str).unwrap_or_else(|| kind_for(name)),
        "media_types": tags,
    });
    if let Some(width) = value.get("width").and_then(Value::as_u64) {
        summary["width"] = json!(width);
    }
    if let Some(height) = value.get("height").and_then(Value::as_u64) {
        summary["height"] = json!(height);
    }
    summary
}

fn facts_of(value: &Value) -> Facts {
    Facts {
        width: value.get("width").and_then(Value::as_u64).map(|n| n as u32),
        height: value
            .get("height")
            .and_then(Value::as_u64)
            .map(|n| n as u32),
        fps: value.get("fps").and_then(Value::as_f64),
        animated: value.get("animated").and_then(Value::as_bool),
        spatial: value.get("spatial").and_then(Value::as_bool),
    }
}

fn empty_counts() -> BTreeMap<&'static str, u64> {
    SLUGS.into_iter().map(|slug| (slug, 0)).collect()
}

fn stem(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match base.rfind('.') {
        Some(dot) if dot > 0 => base[..dot].to_ascii_lowercase(),
        _ => base.to_ascii_lowercase(),
    }
}

fn sibling_has(name: &str, siblings: &[&str], extensions: &[&str]) -> bool {
    let mine = stem(name);
    siblings.iter().any(|other| {
        if stem(other) != mine {
            return false;
        }
        let ext = extension(other);
        extensions.contains(&ext.as_str())
    })
}

fn slomo(name: &str, fps: Option<f64>) -> bool {
    if fps.is_some_and(|rate| rate >= 100.0) {
        return true;
    }
    name.to_ascii_uppercase().contains("SLOMO")
}

fn panorama(name: &str, width: Option<u32>, height: Option<u32>) -> bool {
    if name.to_ascii_uppercase().contains("PANO") {
        return true;
    }
    match (width, height) {
        (Some(width), Some(height)) if height > 0 => width as f64 / height as f64 >= 2.2,
        _ => false,
    }
}

fn spatial(name: &str, ext: &str) -> bool {
    if MODEL_EXT.contains(&ext) || ext == "insv" || ext == "insp" {
        return true;
    }
    let upper = name.to_ascii_uppercase();
    upper.contains("SPATIAL") || upper.contains("MVHEVC") || upper.contains("MV-HEVC")
}

fn screenshot(name: &str, comment: Option<&str>) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("screenshot") || lower.contains("screen shot") {
        return true;
    }
    comment
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("screenshot")
}

fn pause_ms() -> u64 {
    std::env::var("ALBUMEN_MEDIA_PAUSE_MS")
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(200)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_land_in_the_matching_collection() {
        assert_eq!(kind_for("clip.MOV"), "video");
        assert_eq!(kind_for("scan.CR2"), "photo");
        assert_eq!(kind_for("room.usdz"), "model3d");
        assert!(indexed("still.HEIC"));
        assert!(indexed("roll.dng"));
        assert!(indexed("clip.mkv"));
        assert!(indexed("mesh.ply"));
        assert!(!indexed("notes.txt"));

        assert_eq!(
            media_types("clip.mov", None, None, None, None, None, &["clip.mov"]),
            vec!["videos"]
        );
        assert_eq!(
            media_types(
                "PANO_0001.jpg",
                None,
                None,
                None,
                None,
                None,
                &["PANO_0001.jpg"]
            ),
            vec!["panoramas"]
        );
        assert_eq!(
            media_types(
                "wide.jpg",
                Some(4400),
                Some(1000),
                None,
                None,
                None,
                &["wide.jpg"]
            ),
            vec!["panoramas"]
        );
        assert_eq!(
            media_types(
                "SLOMO_0001.mov",
                None,
                None,
                None,
                None,
                None,
                &["SLOMO_0001.mov"]
            ),
            vec!["videos", "slomo"]
        );
        assert_eq!(
            media_types(
                "fast.mp4",
                None,
                None,
                Some(120.0),
                None,
                None,
                &["fast.mp4"]
            ),
            vec!["videos", "slomo"]
        );
        let live = ["IMG_0001.HEIC", "IMG_0001.MOV"];
        assert_eq!(
            media_types("IMG_0001.HEIC", None, None, None, None, None, &live),
            vec!["live_photos"]
        );
        assert!(
            !media_types("IMG_0001.MOV", None, None, None, None, None, &live).contains(&"videos")
        );
        assert_eq!(
            media_types("room.usdz", None, None, None, None, None, &["room.usdz"]),
            vec!["spatial_3d"]
        );
        assert_eq!(
            media_types(
                "sphere.insv",
                None,
                None,
                None,
                None,
                None,
                &["sphere.insv"]
            ),
            vec!["videos", "spatial_3d"]
        );
        assert_eq!(
            media_types("shot.CR3", None, None, None, None, None, &["shot.CR3"]),
            vec!["raw"]
        );
        assert_eq!(
            media_types(
                "Screenshot 2020.png",
                None,
                None,
                None,
                None,
                None,
                &["Screenshot 2020.png"]
            ),
            vec!["screenshots"]
        );
        assert!(!media_types(
            "portrait.png",
            None,
            None,
            None,
            None,
            None,
            &["portrait.png"]
        )
        .contains(&"screenshots"));
        assert_eq!(
            media_types(
                "note.jpg",
                None,
                None,
                None,
                None,
                Some("Screenshot"),
                &["note.jpg"]
            ),
            vec!["screenshots"]
        );
        assert_eq!(
            media_types("loop.gif", None, None, None, None, None, &["loop.gif"]),
            vec!["animated"]
        );
        assert_eq!(
            media_types(
                "loop.webp",
                None,
                None,
                None,
                Some(true),
                None,
                &["loop.webp"]
            ),
            vec!["animated"]
        );
    }

    #[test]
    fn an_older_catalog_line_still_describes_a_photo() {
        let line = r#"{"path":"2020/a.jpg","name":"a.jpg","day":"2020-05-20","mtime":1}"#;
        let summary = summarize_line(line).unwrap();
        assert_eq!(summary["kind"], "photo");
        assert_eq!(summary["media_types"], json!([]));
        assert_eq!(summary["path"], "2020/a.jpg");
        assert_eq!(summary["day"], "2020-05-20");
    }

    #[test]
    fn a_wide_png_reports_its_pixel_size() {
        let mut bytes = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52,
        ];
        bytes.extend(4400u32.to_be_bytes());
        bytes.extend(1000u32.to_be_bytes());
        assert_eq!(image_size(&bytes), Some((4400, 1000)));
    }

    #[test]
    fn counts_and_a_filtered_page_follow_the_catalog_lines() {
        let dir = std::env::temp_dir().join(format!(
            "albumen-media-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let catalog = dir.join("photos.jsonl");
        let text = r#"{"v":1,"count":4}
{"path":"2020/a.jpg","name":"a.jpg","day":"2020-05-20","mtime":1}
{"path":"clip.mov","name":"clip.mov","day":"2020-05-21","mtime":2,"kind":"video","media_types":["videos"]}
{"path":"shot.dng","name":"shot.dng","day":"2020-05-21","mtime":3}
{"path":"Screenshot.png","name":"Screenshot.png","day":"2020-05-22","mtime":4}
"#;
        std::fs::write(&catalog, text).unwrap();
        let totals = counts(&catalog).unwrap();
        assert_eq!(totals["videos"], 1);
        assert_eq!(totals["raw"], 1);
        assert_eq!(totals["screenshots"], 1);
        assert_eq!(totals["panoramas"], 0);
        let page = collection(&catalog, "raw", 0, 50).unwrap();
        assert_eq!(page["count"], 1);
        assert_eq!(page["photos"][0]["path"], "shot.dng");
        assert_eq!(page["photos"][0]["kind"], "photo");
        assert_eq!(page["photos"][0]["media_types"][0], "raw");
        let videos = collection(&catalog, "videos", 0, 50).unwrap();
        assert_eq!(videos["photos"][0]["kind"], "video");
        assert!(collection(&catalog, "nope", 0, 10).is_err());
        let all = catalog_page(&catalog, 1, 2, |_| true).unwrap();
        assert_eq!(all["count"], 4);
        assert_eq!(all["cursor"], 1);
        assert_eq!(all["photos"].as_array().unwrap().len(), 2);
        assert_eq!(all["photos"][0]["path"], "clip.mov");
        let day = catalog_page(&catalog, 0, 10, |value| {
            value.get("day").and_then(Value::as_str) == Some("2020-05-21")
        })
        .unwrap();
        assert_eq!(day["count"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.iter().flatten().copied().collect()
    }

    /// A minimal HEIF: ftyp, meta (hdlr, and grpl with one group), mdat.
    fn heif(group: Option<&[u8; 4]>, mdat: &[u8]) -> Vec<u8> {
        let ftyp = bx(b"ftyp", b"heic\0\0\0\0mif1heic");
        let mut meta_body = vec![0, 0, 0, 0];
        meta_body.extend(bx(b"hdlr", b"\0\0\0\0\0\0\0\0pict"));
        if let Some(group) = group {
            let mut ster = vec![0, 0, 0, 0];
            ster.extend_from_slice(&7u32.to_be_bytes());
            ster.extend_from_slice(&2u32.to_be_bytes());
            ster.extend_from_slice(&1u32.to_be_bytes());
            ster.extend_from_slice(&2u32.to_be_bytes());
            meta_body.extend(bx(b"grpl", &bx(group, &ster)));
        }
        cat(&[ftyp, bx(b"meta", &meta_body), bx(b"mdat", mdat)])
    }

    /// A minimal QuickTime movie with one hvc1 video sample entry.
    fn movie(entry_children: &[Vec<u8>], moov_first: bool) -> Vec<u8> {
        let mut entry = vec![0u8; 78];
        entry.extend(cat(entry_children));
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend(bx(b"hvc1", &entry));
        let stbl = bx(b"stbl", &bx(b"stsd", &stsd));
        let minf = bx(b"minf", &stbl);
        let mdia = bx(b"mdia", &minf);
        let trak = bx(b"trak", &mdia);
        let moov = bx(b"moov", &cat(&[bx(b"mvhd", &[0; 100]), trak]));
        let ftyp = bx(b"ftyp", b"qt  \0\0\0\0qt  ");
        let mdat = bx(b"mdat", &[1, 2, 3, 4, 5]);
        if moov_first {
            cat(&[ftyp, moov, mdat])
        } else {
            cat(&[ftyp, mdat, moov])
        }
    }

    fn probe_bytes(name: &str, bytes: &[u8]) -> Facts {
        let dir =
            std::env::temp_dir().join(format!("albumen-spatial-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), bytes).unwrap();
        let facts = probe(&dir, name, &extension(name)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        facts
    }

    #[test]
    fn spatial_photos_and_videos_are_detected_from_their_container() {
        let stereo = probe_bytes("IMG_0001.HEIC", &heif(Some(b"ster"), &[0; 16]));
        assert_eq!(stereo.spatial, Some(true));
        let alternate = probe_bytes("IMG_0002.heic", &heif(Some(b"altr"), &[0; 16]));
        assert_eq!(alternate.spatial, Some(false));
        let plain = probe_bytes("IMG_0003.heic", &heif(None, &[0; 16]));
        assert_eq!(plain.spatial, Some(false));
        // The four letters inside picture data are not a stereo group.
        let mut fake = b"\0\0\0\x10ster".to_vec();
        fake.extend_from_slice(&[0; 8]);
        let decoy = probe_bytes("IMG_0004.heic", &heif(None, &fake));
        assert_eq!(decoy.spatial, Some(false));

        let lhvc = bx(b"lhvC", &[1, 0, 0, 0]);
        let hvcc = bx(b"hvcC", &[1, 0, 0, 0]);
        let eyes = bx(b"eyes", &[0, 0, 0, 0, 3]);
        let vexu = bx(b"vexu", &eyes);
        for moov_first in [true, false] {
            let spatial = probe_bytes(
                "IMG_0010.MOV",
                &movie(&[hvcc.clone(), lhvc.clone(), vexu.clone()], moov_first),
            );
            assert_eq!(spatial.spatial, Some(true), "moov_first={moov_first}");
            let only_lhvc = probe_bytes(
                "IMG_0011.mov",
                &movie(&[hvcc.clone(), lhvc.clone()], moov_first),
            );
            assert_eq!(only_lhvc.spatial, Some(true));
            let only_vexu = probe_bytes(
                "IMG_0012.mov",
                &movie(&[hvcc.clone(), vexu.clone()], moov_first),
            );
            assert_eq!(only_vexu.spatial, Some(true));
            let plain = probe_bytes(
                "IMG_0013.mov",
                &movie(std::slice::from_ref(&hvcc), moov_first),
            );
            assert_eq!(plain.spatial, Some(false));
        }
        let jpeg = probe_bytes("IMG_0020.jpg", &[0xff, 0xd8, 0xff, 0xd9]);
        assert_eq!(jpeg.spatial, None);
    }

    #[test]
    fn a_spatial_fact_adds_the_spatial_collection() {
        let mut line = serde_json::json!({"path": "IMG_0001.HEIC", "name": "IMG_0001.HEIC"});
        let facts = Facts {
            width: None,
            height: None,
            fps: None,
            animated: None,
            spatial: Some(true),
        };
        attach(&mut line, "IMG_0001.HEIC", &["IMG_0001.HEIC"], &facts);
        assert_eq!(line["media_types"], serde_json::json!(["spatial"]));
        assert_eq!(line["spatial"], serde_json::json!(true));
        assert!(SLUGS.contains(&"spatial"));

        let mut video = serde_json::json!({"path": "IMG_0010.MOV", "name": "IMG_0010.MOV"});
        attach(&mut video, "IMG_0010.MOV", &["IMG_0010.MOV"], &facts);
        assert_eq!(
            video["media_types"],
            serde_json::json!(["videos", "spatial"])
        );
    }

    #[test]
    fn ambiguous_negative_spatial_results_remain_pending() {
        let full_movie = movie(&[bx(b"lhvC", &[1, 0, 0, 0])], false);
        let moov_at = full_movie.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let mut open_movie = full_movie.clone();
        open_movie[moov_at..moov_at + 4].copy_from_slice(&[0, 0, 0, 0]);
        let trak_at = full_movie.windows(4).position(|w| w == b"trak").unwrap() - 4;
        assert_eq!(
            probe_bytes("open-partial.mov", &open_movie[..trak_at]).spatial,
            None
        );
        assert_eq!(
            probe_bytes("open-complete.mov", &open_movie).spatial,
            Some(true)
        );

        // A final open-ended data box does not hide metadata already read.
        let plain = movie(&[], true);
        assert_eq!(probe_bytes("plain-first.mov", &plain).spatial, Some(false));

        let photo = heif(Some(b"ster"), &[0; 16]);
        let ftyp_len = u32::from_be_bytes(photo[..4].try_into().unwrap()) as usize;
        let sequence_start = cat(&[photo[..ftyp_len].to_vec(), bx(b"moov", &[])]);
        assert_eq!(probe_bytes("sequence.heic", &sequence_start).spatial, None);
        let sequence_full = cat(&[sequence_start, photo[ftyp_len..].to_vec()]);
        assert_eq!(
            probe_bytes("sequence.heic", &sequence_full).spatial,
            Some(true)
        );
    }

    #[test]
    fn incomplete_spatial_candidates_are_checked_again() {
        assert_eq!(probe_bytes("empty.mov", &[]).spatial, None);

        let full_movie = movie(&[bx(b"lhvC", &[1, 0, 0, 0])], false);
        assert_eq!(probe_bytes("partial.mov", &full_movie[..45]).spatial, None);
        // The first two boxes are ftyp (24 bytes) and mdat (13 bytes).
        for end in [37, 38, 40] {
            assert_eq!(probe_bytes("partial.mov", &full_movie[..end]).spatial, None);
        }
        // Cut inside the trailing movie metadata as well.
        assert_eq!(
            probe_bytes("partial.mov", &full_movie[..full_movie.len() - 2]).spatial,
            None
        );
        assert_eq!(probe_bytes("complete.mov", &full_movie).spatial, Some(true));

        let full_heif = heif(Some(b"ster"), &[0; 16]);
        let group_at = full_heif.windows(4).position(|w| w == b"grpl").unwrap();
        assert_eq!(
            probe_bytes("partial.heic", &full_heif[..group_at + 6]).spatial,
            None
        );
        assert_eq!(probe_bytes("complete.heic", &full_heif).spatial, Some(true));

        let alternate = heif(Some(b"altr"), &[0; 16]);
        assert_eq!(
            probe_bytes("partial.heic", &alternate[..alternate.len() - 2]).spatial,
            None
        );
        assert_eq!(
            probe_bytes("alternate.heic", &alternate).spatial,
            Some(false)
        );
        assert_eq!(
            probe_bytes("plain.mov", &movie(&[], false)).spatial,
            Some(false)
        );

        // A saved unknown result is filled in on the next enrichment pass.
        let dir =
            std::env::temp_dir().join(format!("albumen-spatial-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let library = dir.join("library");
        let data = dir.join("data");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let file = library.join("copy.mov");
        let catalog = data.join("photos.jsonl");
        std::fs::write(&file, &full_movie[..40]).unwrap();
        std::fs::write(&catalog, "{\"path\":\"copy.mov\",\"name\":\"copy.mov\"}\n").unwrap();
        let shutdown = std::sync::atomic::AtomicBool::new(false);
        super::enrich(&library, &catalog, &shutdown).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(std::fs::read_to_string(&catalog).unwrap().trim()).unwrap();
        assert!(saved.get("spatial").is_none());

        std::fs::write(&file, &full_movie).unwrap();
        super::enrich(&library, &catalog, &shutdown).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(std::fs::read_to_string(&catalog).unwrap().trim()).unwrap();
        assert_eq!(saved["spatial"], serde_json::json!(true));
        assert_eq!(
            saved["media_types"],
            serde_json::json!(["videos", "spatial"])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
