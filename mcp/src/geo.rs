// SPDX-License-Identifier: Apache-2.0

//! Locations read from a photo or the sidecar beside it.
//!
//! The photo folder is only read. A backfill cache lives under the data
//! folder at `geo/<library-key>.jsonl`. `(0, 0)` is not a location.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use albumen_ingest::dest;
use serde_json::{json, Value};

/// Soft batch for the background walk. A larger library continues; it is not a ceiling.
const BACKGROUND_BATCH: usize = 16;
const BACKGROUND_PAUSE_MS: u64 = 250;
const SIDE_CAP: usize = 256 * 1024;

use crate::library_file::{open_library_file, relative_rejected};
use crate::library_scan::{library_identity, library_key};

const PREFIX: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub struct GeoHit {
    pub path: String,
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
}

pub struct Backfill {
    pub checked: usize,
    pub located: usize,
    pub remaining: usize,
    /// Catalog lines read for this batch. A batch stops once it has `limit` new photos.
    pub lines_read: usize,
}

fn fill_lock() -> std::sync::MutexGuard<'static, ()> {
    static FILL: Mutex<()> = Mutex::new(());
    FILL.lock().unwrap_or_else(|err| err.into_inner())
}

/// GPS for one file already known to sit inside the library. Read-only.
pub fn locate(path: &Path) -> Option<(f64, f64)> {
    sidecar_point(path).or_else(|| jpeg_point(path))
}

pub fn cache_file(home: &Path, library: &Path) -> PathBuf {
    home.join("geo")
        .join(format!("{}.jsonl", library_key(library)))
}

pub fn load(home: &Path, library: &Path) -> Vec<GeoHit> {
    let Ok(file) = File::open(cache_file(home, library)) else {
        return Vec::new();
    };
    let mut hits = Vec::new();
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        if let Some(hit) = parse_hit(&line) {
            hits.push(hit);
        }
    }
    hits
}

/// Read catalog rows that do not yet have a cache line, up to `limit` files.
/// The catalog is read from the saved offset, one line at a time. Misses are
/// recorded so the same file is not opened again. The library is not modified.
pub fn backfill(home: &Path, library: &Path, limit: usize) -> Result<Backfill, String> {
    let _guard = fill_lock();
    backfill_locked(home, library, limit)
}

type KnownMemo = HashMap<PathBuf, (u64, HashSet<String>)>;

fn known_memo() -> &'static Mutex<KnownMemo> {
    static MEMO: OnceLock<Mutex<KnownMemo>> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(HashMap::new()))
}

fn backfill_locked(home: &Path, library: &Path, limit: usize) -> Result<Backfill, String> {
    refuse_inside(library, home)?;
    let limit = limit.max(1);
    let cache = cache_file(home, library);
    let cache_len = fs::metadata(&cache).map(|meta| meta.len()).unwrap_or(0);
    let mut known = {
        let mut memo = known_memo().lock().unwrap_or_else(|err| err.into_inner());
        match memo.remove(&cache) {
            Some((len, set)) if len == cache_len => set,
            _ => {
                drop(memo);
                known_paths(home, library)?
            }
        }
    };
    let path = catalog_path(home, library);
    let Ok(mut file) = File::open(&path) else {
        known_memo()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(cache, (cache_len, known));
        return Ok(Backfill {
            checked: 0,
            located: 0,
            remaining: 0,
            lines_read: 0,
        });
    };
    let prefix = file_prefix(&mut file);
    let file_len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let mut offset = cursor_offset(home, library, &prefix, file_len);
    file.seek(SeekFrom::Start(offset))
        .map_err(|err| err.to_string())?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut lines_read = 0usize;
    let mut batch = Vec::new();
    let mut reached_end = false;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|err| err.to_string())?;
        if n == 0 {
            reached_end = true;
            break;
        }
        offset += n as u64;
        lines_read += 1;
        let Some(path) = path_key(&line) else {
            continue;
        };
        if known.contains(path) {
            continue;
        }
        let Some(row) = parse_catalog_line(&line) else {
            continue;
        };
        batch.push(row);
        if batch.len() >= limit {
            break;
        }
    }
    let mut located = 0usize;
    for row in &batch {
        let point = match open_library_file(library, &row.path) {
            Ok(path) => locate(&path),
            Err(_) => None,
        };
        let line = if let Some((latitude, longitude)) = point {
            located += 1;
            serde_json::to_string(&json!({
                "path": row.path,
                "name": row.name,
                "latitude": latitude,
                "longitude": longitude,
            }))
            .map_err(|err| err.to_string())?
        } else {
            serde_json::to_string(&json!({"path": row.path, "miss": true}))
                .map_err(|err| err.to_string())?
        };
        dest::append_line(&cache, &line).map_err(|err| err.to_string())?;
        known.insert(row.path.clone());
    }
    let new_len = fs::metadata(&cache).map(|meta| meta.len()).unwrap_or(0);
    known_memo()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(cache, (new_len, known));
    save_cursor(home, library, offset, file_len, &prefix)?;
    Ok(Backfill {
        checked: batch.len(),
        located,
        remaining: if reached_end { 0 } else { 1 },
        lines_read,
    })
}

/// One background batch. The pause between batches is a soft default.
pub fn background_batch() -> usize {
    std::env::var("ALBUMEN_GEO_BATCH")
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .filter(|value: &usize| *value > 0)
        .unwrap_or(BACKGROUND_BATCH)
}

pub fn background_pause() -> std::time::Duration {
    let millis = std::env::var("ALBUMEN_GEO_PAUSE_MS")
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(BACKGROUND_PAUSE_MS);
    std::time::Duration::from_millis(millis)
}

/// Sizes and modification times of the geo cache and the catalog. Equal
/// stamps mean places() would return the same list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacesStamp {
    catalog_id: u64,
    geo_len: u64,
    geo_mtime: Option<std::time::SystemTime>,
    catalog_len: u64,
    catalog_mtime: Option<std::time::SystemTime>,
}

fn file_stamp(path: &Path) -> (u64, Option<std::time::SystemTime>) {
    match fs::metadata(path) {
        Ok(meta) => (meta.len(), meta.modified().ok()),
        Err(_) => (0, None),
    }
}

pub fn places_stamp(home: &Path, library: &Path) -> PlacesStamp {
    let (geo_len, geo_mtime) = file_stamp(&cache_file(home, library));
    let (catalog_len, catalog_mtime) = file_stamp(&catalog_path(home, library));
    PlacesStamp {
        catalog_id: fs::metadata(catalog_path(home, library))
            .map(|meta| crate::organize::file_id(&meta))
            .unwrap_or(0),
        geo_len,
        geo_mtime,
        catalog_len,
        catalog_mtime,
    }
}

/// Places for the paired phone: cache hits, then coordinates already stored
/// on catalog rows. The catalog is streamed one line at a time.
pub fn places(home: &Path, library: &Path) -> Vec<GeoHit> {
    let mut hits = load(home, library);
    let mut seen: HashSet<String> = hits.iter().map(|hit| hit.path.clone()).collect();
    let Ok(file) = File::open(catalog_path(home, library)) else {
        return hits;
    };
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        let Some(row) = parse_catalog_line(&line) else {
            continue;
        };
        if seen.contains(&row.path) {
            continue;
        }
        if let (Some(latitude), Some(longitude)) = (row.latitude, row.longitude) {
            if usable(latitude, longitude) {
                seen.insert(row.path.clone());
                hits.push(GeoHit {
                    path: row.path,
                    name: row.name,
                    latitude,
                    longitude,
                });
            }
        }
    }
    hits
}

#[derive(Clone)]
struct CatalogRow {
    path: String,
    name: String,
    latitude: Option<f64>,
    longitude: Option<f64>,
}

fn catalog_path(home: &Path, library: &Path) -> PathBuf {
    home.join("catalog")
        .join(library_key(library))
        .join("photos.jsonl")
}

fn parse_catalog_line(line: &str) -> Option<CatalogRow> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_str(line).ok()?;
    let path = value.get("path").and_then(Value::as_str)?;
    if path.is_empty() || relative_rejected(path) {
        return None;
    }
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_string();
    Some(CatalogRow {
        path: path.to_string(),
        name,
        latitude: value.get("latitude").and_then(Value::as_f64),
        longitude: value.get("longitude").and_then(Value::as_f64),
    })
}

fn known_paths(home: &Path, library: &Path) -> Result<HashSet<String>, String> {
    let Ok(file) = File::open(cache_file(home, library)) else {
        return Ok(HashSet::new());
    };
    let mut paths = HashSet::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|err| err.to_string())?;
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(path) = value.get("path").and_then(Value::as_str) {
            paths.insert(path.to_string());
        }
    }
    Ok(paths)
}

fn cursor_file(home: &Path, library: &Path) -> PathBuf {
    home.join("geo")
        .join(format!("{}.cursor", library_key(library)))
}

fn file_prefix(file: &mut File) -> String {
    let mut buf = [0u8; 48];
    let n = file.read(&mut buf).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(0));
    hex_prefix(&buf[..n])
}

fn hex_prefix(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn cursor_offset(home: &Path, library: &Path, prefix: &str, file_len: u64) -> u64 {
    let Ok(text) = fs::read_to_string(cursor_file(home, library)) else {
        return 0;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return 0;
    };
    if value.get("prefix").and_then(Value::as_str) != Some(prefix) {
        return 0;
    }
    let offset = value.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let recorded = value.get("len").and_then(Value::as_u64).unwrap_or(0);
    if offset > file_len {
        return 0;
    }
    // A shorter catalog is a new file. A longer one is new only when this
    // pass had not already reached the previous end, which is an append.
    if recorded > 0 && file_len != recorded && !(offset == recorded && file_len > recorded) {
        return 0;
    }
    offset
}

fn save_cursor(
    home: &Path,
    library: &Path,
    offset: u64,
    file_len: u64,
    prefix: &str,
) -> Result<(), String> {
    let path = cursor_file(home, library);
    let bytes = serde_json::to_vec(&json!({
        "offset": offset,
        "len": file_len,
        "prefix": prefix,
    }))
    .map_err(|err| err.to_string())?;
    write_cache(&path, &bytes)
}

fn path_key(line: &str) -> Option<&str> {
    let marker = "\"path\":\"";
    let start = line.find(marker)? + marker.len();
    let path = line[start..].split('"').next()?;
    if path.is_empty() || relative_rejected(path) {
        None
    } else {
        Some(path)
    }
}

fn parse_hit(line: &str) -> Option<GeoHit> {
    let value: Value = serde_json::from_str(line).ok()?;
    if value.get("miss").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let path = value.get("path").and_then(Value::as_str)?.to_string();
    let latitude = value.get("latitude").and_then(Value::as_f64)?;
    let longitude = value.get("longitude").and_then(Value::as_f64)?;
    if !usable(latitude, longitude) {
        return None;
    }
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(path.as_str())
        .to_string();
    Some(GeoHit {
        path,
        name,
        latitude,
        longitude,
    })
}

fn write_cache(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let tmp = path.with_file_name(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("geo"),
        std::process::id()
    ));
    let write = (|| -> Result<(), String> {
        let mut file = dest::create_file(&tmp).map_err(|err| err.to_string())?;
        file.write_all(bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
        dest::rename(&tmp, path).map_err(|err| err.to_string())?;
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
        return Err("Albumen keeps place data in its data folder".to_string());
    }
    Ok(())
}

fn read_capped(path: &Path, cap: usize) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; cap];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);
    Some(buf)
}

/// The first JSON object in a bounded prefix. A large sidecar stays on disk.
fn json_object(bytes: &[u8]) -> Option<&[u8]> {
    let start = bytes.iter().position(|byte| *byte == b'{')?;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    for (index, byte) in bytes[start..].iter().enumerate() {
        if in_string {
            if escape {
                escape = false;
                continue;
            }
            match byte {
                b'\\' => escape = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&bytes[start..start + index + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

fn usable(latitude: f64, longitude: f64) -> bool {
    latitude.is_finite()
        && longitude.is_finite()
        && (-90.0..=90.0).contains(&latitude)
        && (-180.0..=180.0).contains(&longitude)
        && !(latitude == 0.0 && longitude == 0.0)
}

fn sidecar_point(path: &Path) -> Option<(f64, f64)> {
    for suffix in [".albumen.json", ".supplemental-metadata.json", ".json"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        let file = PathBuf::from(&name);
        let Ok(meta) = fs::symlink_metadata(&file) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Some(bytes) = read_capped(&file, SIDE_CAP) else {
            continue;
        };
        let Some(object) = json_object(&bytes) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(object) else {
            continue;
        };
        if let Some(point) = pair_of(&value) {
            return Some(point);
        }
        if let Some(geo) = value.get("geoData").or_else(|| value.get("geoDataExif")) {
            if let Some(point) = pair_of(geo) {
                return Some(point);
            }
        }
        if let Some(gps) = value.get("gps") {
            if let Some(point) = pair_of(gps) {
                return Some(point);
            }
        }
    }
    None
}

fn pair_of(value: &Value) -> Option<(f64, f64)> {
    let latitude = value
        .get("latitude")
        .or_else(|| value.get("lat"))
        .and_then(Value::as_f64)?;
    let longitude = value
        .get("longitude")
        .or_else(|| value.get("lon"))
        .and_then(Value::as_f64)?;
    usable(latitude, longitude).then_some((latitude, longitude))
}

fn jpeg_point(path: &Path) -> Option<(f64, f64)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if ext != "jpg" && ext != "jpeg" {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; PREFIX];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);
    point_in_jpeg(&buf)
}

pub fn point_in_jpeg(bytes: &[u8]) -> Option<(f64, f64)> {
    let tiff = jpeg_exif(bytes)?;
    gps_in_tiff(tiff)
}

fn jpeg_exif(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2;
    while index + 4 < bytes.len() {
        if bytes[index] != 0xFF {
            return None;
        }
        while index < bytes.len() && bytes[index] == 0xFF {
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        let marker = bytes[index];
        index += 1;
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        if index + 2 > bytes.len() {
            return None;
        }
        let len = u16::from_be_bytes([bytes[index], bytes[index + 1]]) as usize;
        if len < 2 || index + len > bytes.len() {
            return None;
        }
        let payload = &bytes[index + 2..index + len];
        if marker == 0xE1 && payload.starts_with(b"Exif\0\0") {
            return Some(&payload[6..]);
        }
        index += len;
    }
    None
}

fn gps_in_tiff(tiff: &[u8]) -> Option<(f64, f64)> {
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if read_u16(tiff, 2, little)? != 42 {
        return None;
    }
    let ifd = read_u32(tiff, 4, little)? as usize;
    let gps = ifd_pointer(tiff, ifd, little, 0x8825)?;
    let count = read_u16(tiff, gps, little)? as usize;
    let mut latitude = None;
    let mut latitude_ref = None;
    let mut longitude = None;
    let mut longitude_ref = None;
    for index in 0..count {
        let entry = gps + 2 + index * 12;
        let tag = read_u16(tiff, entry, little)?;
        let kind = read_u16(tiff, entry + 2, little)?;
        let n = read_u32(tiff, entry + 4, little)? as usize;
        let value_field = entry + 8;
        match (tag, kind) {
            (1, 2) => latitude_ref = read_ascii(tiff, value_field, n, little),
            (3, 2) => longitude_ref = read_ascii(tiff, value_field, n, little),
            (2, 5) => latitude = read_dms(tiff, value_field, n, little),
            (4, 5) => longitude = read_dms(tiff, value_field, n, little),
            _ => {}
        }
    }
    let mut latitude = latitude?;
    let mut longitude = longitude?;
    if latitude_ref
        .as_deref()
        .is_some_and(|text| text.starts_with('S'))
    {
        latitude = -latitude.abs();
    }
    if longitude_ref
        .as_deref()
        .is_some_and(|text| text.starts_with('W'))
    {
        longitude = -longitude.abs();
    }
    usable(latitude, longitude).then_some((latitude, longitude))
}

fn ifd_pointer(tiff: &[u8], ifd: usize, little: bool, tag: u16) -> Option<usize> {
    let count = read_u16(tiff, ifd, little)? as usize;
    for index in 0..count {
        let entry = ifd + 2 + index * 12;
        if read_u16(tiff, entry, little)? == tag {
            return Some(read_u32(tiff, entry + 8, little)? as usize);
        }
    }
    None
}

fn read_dms(tiff: &[u8], value_field: usize, count: usize, little: bool) -> Option<f64> {
    if count < 3 {
        return None;
    }
    let offset = read_u32(tiff, value_field, little)? as usize;
    let mut parts = [0.0; 3];
    for (index, part) in parts.iter_mut().enumerate() {
        let at = offset + index * 8;
        let numerator = read_u32(tiff, at, little)? as f64;
        let denominator = read_u32(tiff, at + 4, little)? as f64;
        if denominator == 0.0 {
            return None;
        }
        *part = numerator / denominator;
    }
    Some(parts[0] + parts[1] / 60.0 + parts[2] / 3600.0)
}

fn read_ascii(tiff: &[u8], value_field: usize, count: usize, little: bool) -> Option<String> {
    let bytes = if count <= 4 {
        tiff.get(value_field..value_field + count)?
    } else {
        let offset = read_u32(tiff, value_field, little)? as usize;
        tiff.get(offset..offset + count)?
    };
    let text = bytes.split(|byte| *byte == 0).next().unwrap_or(bytes);
    Some(String::from_utf8_lossy(text).into_owned())
}

fn read_u16(tiff: &[u8], offset: usize, little: bool) -> Option<u16> {
    let bytes = tiff.get(offset..offset + 2)?;
    Some(if little {
        u16::from_le_bytes([bytes[0], bytes[1]])
    } else {
        u16::from_be_bytes([bytes[0], bytes[1]])
    })
}

fn read_u32(tiff: &[u8], offset: usize, little: bool) -> Option<u32> {
    let bytes = tiff.get(offset..offset + 4)?;
    Some(if little {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    } else {
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    })
}

/// A tiny JPEG whose EXIF GPS is 37.5 N, 122.25 W. Tests use this.
pub fn sample_gps_jpeg() -> Vec<u8> {
    let tiff = sample_tiff();
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&tiff);
    let len = (payload.len() + 2) as u16;
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpeg.extend_from_slice(&len.to_be_bytes());
    jpeg.extend_from_slice(&payload);
    jpeg.extend_from_slice(&[0xFF, 0xD9]);
    jpeg
}

fn sample_tiff() -> Vec<u8> {
    // Little-endian TIFF. IFD0 points at a GPS IFD with 37 deg 30' N and
    // 122 deg 15' W.
    let mut tiff = vec![0u8; 256];
    tiff[0] = b'I';
    tiff[1] = b'I';
    tiff[2] = 42;
    tiff[4] = 8; // IFD0
                 // IFD0 count 1
    tiff[8] = 1;
    // GPSInfo pointer
    write_u16(&mut tiff, 10, 0x8825);
    write_u16(&mut tiff, 12, 4);
    write_u32(&mut tiff, 14, 1);
    write_u32(&mut tiff, 18, 26); // GPS IFD offset
                                  // GPS IFD at 26, 4 entries
    write_u16(&mut tiff, 26, 4);
    // lat ref ASCII inline "N"
    write_entry(&mut tiff, 28, 1, 2, 2, u32::from_le_bytes(*b"N\0\0\0"));
    // lat rationals at 128
    write_entry(&mut tiff, 40, 2, 5, 3, 128);
    write_entry(&mut tiff, 52, 3, 2, 2, u32::from_le_bytes(*b"W\0\0\0"));
    write_entry(&mut tiff, 64, 4, 5, 3, 152);
    write_rational(&mut tiff, 128, 37, 1);
    write_rational(&mut tiff, 136, 30, 1);
    write_rational(&mut tiff, 144, 0, 1);
    write_rational(&mut tiff, 152, 122, 1);
    write_rational(&mut tiff, 160, 15, 1);
    write_rational(&mut tiff, 168, 0, 1);
    tiff
}

fn write_entry(buf: &mut [u8], at: usize, tag: u16, kind: u16, count: u32, value: u32) {
    write_u16(buf, at, tag);
    write_u16(buf, at + 2, kind);
    write_u32(buf, at + 4, count);
    write_u32(buf, at + 8, value);
}

fn write_rational(buf: &mut [u8], at: usize, num: u32, den: u32) {
    write_u32(buf, at, num);
    write_u32(buf, at + 4, den);
}

fn write_u16(buf: &mut [u8], at: usize, value: u16) {
    buf[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_jpeg_is_north_and_west() {
        let (lat, lon) = point_in_jpeg(&sample_gps_jpeg()).unwrap();
        assert!((lat - 37.5).abs() < 0.001, "{lat}");
        assert!((lon + 122.25).abs() < 0.001, "{lon}");
    }

    #[test]
    fn zero_is_not_stored_from_a_sidecar_shape() {
        let value = json!({"latitude": 0.0, "longitude": 0.0});
        assert!(pair_of(&value).is_none());
    }

    #[test]
    fn a_large_sidecar_is_read_from_its_prefix() {
        let dir = std::env::temp_dir().join(format!("albumen-geo-side-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("note.jpg");
        fs::write(&photo, b"not-a-jpeg").unwrap();
        let mut sidecar = br#"{"latitude":12.5,"longitude":-4.25}"#.to_vec();
        sidecar.resize(4 * 1024 * 1024, b' ');
        fs::write(photo.with_extension("jpg.albumen.json"), &sidecar).unwrap();
        // with_extension replaces the last extension. Write the real sidecar name.
        let real = dir.join("note.jpg.albumen.json");
        if !real.exists() {
            fs::write(&real, &sidecar).unwrap();
        }
        let point = locate(&photo).unwrap();
        assert!((point.0 - 12.5).abs() < 0.001);
        assert!((point.1 + 4.25).abs() < 0.001);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backfill_reads_a_few_catalog_lines_and_remembers_its_place() {
        let root = std::env::temp_dir().join(format!(
            "albumen-geo-stream-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let library = root.join("library");
        let home = root.join("home");
        fs::create_dir_all(&library).unwrap();
        fs::create_dir_all(&home).unwrap();
        let key = library_key(&library);
        let catalog = home.join("catalog").join(&key);
        fs::create_dir_all(&catalog).unwrap();
        let mut file = File::create(catalog.join("photos.jsonl")).unwrap();
        writeln!(file, "{}", json!({"v": 1, "count": 4000, "complete": true})).unwrap();
        for index in 0..4_000 {
            let pad = "x".repeat(480);
            writeln!(
                file,
                "{}",
                json!({
                    "path": format!("roll/p{index}.jpg"),
                    "name": format!("p{index}.jpg"),
                    "day": "2020-01-02",
                    "mtime": 1,
                    "pad": pad,
                })
            )
            .unwrap();
        }
        drop(file);
        let catalog_len = fs::metadata(catalog.join("photos.jsonl")).unwrap().len();
        assert!(catalog_len > 1_000_000);

        let first = backfill(&home, &library, 2).unwrap();
        assert_eq!(first.checked, 2);
        assert!(first.lines_read < 8, "lines {}", first.lines_read);
        let cache = cache_file(&home, &library);
        let cache_len = fs::metadata(&cache).unwrap().len();
        assert!(cache_len < 4_096, "cache grew to {cache_len}");

        let warmed = backfill(&home, &library, 40).unwrap();
        assert_eq!(warmed.checked, 40);
        let second = backfill(&home, &library, 2).unwrap();
        assert_eq!(second.checked, 2);
        assert!(second.lines_read < 8, "resumed lines {}", second.lines_read);
        let text = fs::read_to_string(&cache).unwrap();
        assert!(text.contains("roll/p0.jpg"));
        assert!(text.contains("roll/p43.jpg"));
        assert!(!text.contains("roll/p44.jpg"));
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod stamp_and_memo_tests {
    use super::*;

    #[test]
    fn places_stamp_changes_after_cache_append() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("library");
        let home = dir.path().join("home");
        fs::create_dir_all(&library).unwrap();
        fs::create_dir_all(&home).unwrap();

        let first = places_stamp(&home, &library);
        let second = places_stamp(&home, &library);
        assert_eq!(first, second);

        let cache = cache_file(&home, &library);
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&cache)
            .unwrap();
        writeln!(file, r#"{{"path":"roll/p0.txt","miss":true}}"#).unwrap();
        drop(file);

        let third = places_stamp(&home, &library);
        assert_ne!(first, third);
    }

    #[test]
    fn backfill_memo_processes_one_per_batch() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("library");
        let home = dir.path().join("home");
        fs::create_dir_all(&library).unwrap();
        fs::create_dir_all(&home).unwrap();

        let catalog = catalog_path(&home, &library);
        fs::create_dir_all(catalog.parent().unwrap()).unwrap();
        let catalog_content = concat!(
            r#"{"v":1,"count":3,"complete":true}"#,
            "\n",
            r#"{"path":"roll/p0.txt","name":"p0.txt"}"#,
            "\n",
            r#"{"path":"roll/p1.txt","name":"p1.txt"}"#,
            "\n",
            r#"{"path":"roll/p2.txt","name":"p2.txt"}"#,
            "\n",
        );
        fs::write(&catalog, catalog_content).unwrap();

        let first = backfill(&home, &library, 1).unwrap();
        assert_eq!(first.checked, 1);

        let second = backfill(&home, &library, 1).unwrap();
        assert_eq!(second.checked, 1);

        let cache_text = fs::read_to_string(cache_file(&home, &library)).unwrap();
        let lines: Vec<&str> = cache_text.lines().collect();
        assert_eq!(lines.len(), 2);
        let mut paths = HashSet::new();
        for line in lines {
            let value: Value = serde_json::from_str(line).unwrap();
            assert_eq!(value.get("miss"), Some(&Value::Bool(true)));
            let path = value.get("path").and_then(Value::as_str).unwrap();
            paths.insert(path.to_string());
        }
        assert_eq!(paths.len(), 2);
    }

    #[test]
    fn places_stamp_tracks_size_and_mtime_of_the_geo_cache_and_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("library");
        let home = dir.path().join("home");
        fs::create_dir_all(&library).unwrap();
        fs::create_dir_all(&home).unwrap();
        let missing = places_stamp(&home, &library);

        let catalog = catalog_path(&home, &library);
        fs::create_dir_all(catalog.parent().unwrap()).unwrap();
        fs::write(&catalog, "{\"v\":1,\"count\":0}\n").unwrap();
        let with_catalog = places_stamp(&home, &library);
        assert_ne!(missing, with_catalog);

        fs::File::options()
            .write(true)
            .open(&catalog)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))
            .unwrap();
        let catalog_mtime = places_stamp(&home, &library);
        assert_ne!(with_catalog, catalog_mtime);

        let cache = cache_file(&home, &library);
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        fs::write(&cache, "{\"path\":\"roll/p0.txt\",\"miss\":true}\n").unwrap();
        let with_geo = places_stamp(&home, &library);
        assert_ne!(catalog_mtime, with_geo);

        fs::File::options()
            .write(true)
            .open(&cache)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_050))
            .unwrap();
        let geo_mtime = places_stamp(&home, &library);
        assert_ne!(with_geo, geo_mtime);
    }

    #[test]
    fn backfill_keeps_known_paths_in_memory_between_batches() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("library");
        let home = dir.path().join("home");
        fs::create_dir_all(&library).unwrap();
        fs::create_dir_all(&home).unwrap();
        let catalog = catalog_path(&home, &library);
        fs::create_dir_all(catalog.parent().unwrap()).unwrap();
        fs::write(
            &catalog,
            concat!(
                r#"{"v":1,"count":3,"complete":true}"#,
                "\n",
                r#"{"path":"roll/p0.txt","name":"p0.txt"}"#,
                "\n",
                r#"{"path":"roll/p1.txt","name":"p1.txt"}"#,
                "\n",
                r#"{"path":"roll/p2.txt","name":"p2.txt"}"#,
                "\n",
            ),
        )
        .unwrap();

        let first = backfill(&home, &library, 1).unwrap();
        assert_eq!(first.checked, 1);
        let cache = cache_file(&home, &library);
        let original = fs::read(&cache).unwrap();
        assert!(
            std::str::from_utf8(&original)
                .unwrap()
                .contains("roll/p0.txt"),
            "{}",
            String::from_utf8_lossy(&original)
        );
        // Same length, no path. A batch that re-reads the cache forgets p0.
        fs::write(&cache, vec![b' '; original.len()]).unwrap();
        assert_eq!(fs::metadata(&cache).unwrap().len(), original.len() as u64);
        let cursor = cache.with_extension("cursor");
        let _ = fs::remove_file(&cursor);

        let second = backfill(&home, &library, 1).unwrap();
        assert_eq!(second.checked, 1);
        let after = fs::read(&cache).unwrap();
        let appended = &after[original.len()..];
        let appended = std::str::from_utf8(appended).unwrap();
        assert!(
            appended.contains("roll/p1.txt"),
            "memo missed and re-read the cache: {appended}"
        );
        assert!(
            !appended.contains("roll/p0.txt"),
            "the next batch opened p0 again: {appended}"
        );
    }
}
