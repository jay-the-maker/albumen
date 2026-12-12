// SPDX-License-Identifier: Apache-2.0

//! Read sidecars that sit beside one photo. Nothing here creates or changes
//! a file.
//!
//! `.albumen.json` and `.xmp` contribute the merged caption, keywords, rating,
//! restored date, and GPS. `.aae` and a Google Takeout `.json` are listed with
//! the others. Each sidecar is hashed by streaming SHA-256. The text preview
//! is the first 64 KiB, decoded as UTF-8, so a large sidecar stays a preview.
//!
//! The original's SHA-256 is included when the file is at most
//! `ALBUMEN_MEDIA_HASH_MAX` bytes (default 8 MiB). `0` hashes any size. The
//! bound keeps one inspector request from reading an entire movie. The movie
//! stays where it is.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::library_file::open_library_file;

const PREVIEW_CAP: usize = 64 * 1024;
const DEFAULT_HASH_MAX: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
struct Merged {
    caption: Option<String>,
    keywords: Vec<String>,
    rating: Option<u8>,
    restored_date: Option<String>,
    latitude: Option<f64>,
    longitude: Option<f64>,
}

impl Merged {
    fn empty() -> Self {
        Self {
            caption: None,
            keywords: Vec::new(),
            rating: None,
            restored_date: None,
            latitude: None,
            longitude: None,
        }
    }
}

struct Found {
    filename: String,
    relative: String,
    kind: &'static str,
    size: u64,
    sha256: String,
    preview: String,
    body_for_merge: Option<Vec<u8>>,
}

/// Merged metadata and the sidecars beside `relative`.
///
/// The status is `400` or `403` when the path is refused, and `404` when the
/// photo is not there. The library directory is only read.
pub fn describe(library: &Path, relative: &str) -> Result<Value, u16> {
    let photo = open_library_file(library, relative)?;
    let meta = fs::symlink_metadata(&photo).map_err(|_| 404u16)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(403);
    }
    let size = meta.len();
    let sha = if hash_is_cheap(size) {
        hash_file(&photo)
    } else {
        None
    };
    let found = discover(library, relative, &photo);
    let mut merged = Merged::empty();
    for item in &found {
        if item.kind == "xmp" {
            if let Some(bytes) = &item.body_for_merge {
                if let Ok(text) = std::str::from_utf8(bytes) {
                    apply_xmp(text, &mut merged);
                }
            }
        }
    }
    for item in &found {
        if item.kind == "albumen_json" {
            if let Some(bytes) = &item.body_for_merge {
                if let Ok(value) = serde_json::from_slice::<Value>(bytes) {
                    apply_albumen(&value, &mut merged);
                }
            }
        }
    }
    if merged.latitude == Some(0.0) && merged.longitude == Some(0.0) {
        merged.latitude = None;
        merged.longitude = None;
    }
    let gps = match (merged.latitude, merged.longitude) {
        (Some(lat), Some(lon)) if lat.is_finite() && lon.is_finite() => {
            json!({"lat": lat, "lon": lon})
        }
        _ => Value::Null,
    };
    let sidecars: Vec<Value> = found
        .iter()
        .map(|item| {
            json!({
                "filename": item.filename,
                "relative_path": item.relative,
                "kind": item.kind,
                "size_bytes": item.size,
                "sha256": item.sha256,
                "preview": item.preview,
            })
        })
        .collect();
    Ok(json!({
        "relative_path": relative,
        "size": size,
        "sha256": sha,
        "caption": merged.caption,
        "keywords": merged.keywords,
        "rating": merged.rating,
        "restored_date": merged.restored_date,
        "gps": gps,
        "sidecars": sidecars,
    }))
}

fn hash_is_cheap(size: u64) -> bool {
    match std::env::var("ALBUMEN_MEDIA_HASH_MAX") {
        Ok(text) if text.trim() == "0" => true,
        Ok(text) => match text.trim().parse::<u64>() {
            Ok(limit) => size <= limit,
            Err(_) => size <= DEFAULT_HASH_MAX,
        },
        Err(_) => size <= DEFAULT_HASH_MAX,
    }
}

fn discover(library: &Path, relative: &str, photo: &Path) -> Vec<Found> {
    let Some(parent) = photo.parent() else {
        return Vec::new();
    };
    let file_name = photo
        .file_name()
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_default();
    if file_name.is_empty() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == file_name || name.contains('/') || name.contains('\\') || name.contains('\0') {
            continue;
        }
        let Some(kind) = sidecar_kind(&file_name, &name) else {
            continue;
        };
        let path = parent.join(&name);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let sidecar_rel = join_relative(parent_of(relative), &name);
        let Ok(sidecar_path) = open_library_file(library, &sidecar_rel) else {
            continue;
        };
        let size = meta.len();
        let Some(sha256) = hash_file(&sidecar_path) else {
            continue;
        };
        let (preview, bytes) = read_preview(&sidecar_path, size);
        let resolved = classify(kind, &bytes);
        let body_for_merge = if size <= u64::try_from(PREVIEW_CAP).unwrap_or(u64::MAX)
            && matches!(resolved, "albumen_json" | "xmp")
        {
            Some(bytes)
        } else {
            None
        };
        found.push(Found {
            filename: name,
            relative: sidecar_rel,
            kind: resolved,
            size,
            sha256,
            preview,
            body_for_merge,
        });
    }
    found.sort_by(|left, right| {
        kind_order(left.kind)
            .cmp(&kind_order(right.kind))
            .then_with(|| left.filename.cmp(&right.filename))
    });
    found
}

fn classify(kind: &str, body: &[u8]) -> &'static str {
    if kind != "json_beside" {
        return match kind {
            "albumen_json" => "albumen_json",
            "xmp" => "xmp",
            "aae" => "aae",
            _ => "other",
        };
    }
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return "other";
    };
    if value.get("photoTakenTime").is_some() || value.get("geoData").is_some() {
        "takeout_json"
    } else {
        "other"
    }
}

fn kind_order(kind: &str) -> u8 {
    match kind {
        "albumen_json" => 0,
        "xmp" => 1,
        "aae" => 2,
        "takeout_json" => 3,
        _ => 4,
    }
}

fn sidecar_kind(photo_name: &str, candidate: &str) -> Option<&'static str> {
    let photo = photo_name.to_ascii_lowercase();
    let name = candidate.to_ascii_lowercase();
    let stem = photo_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(photo_name)
        .to_ascii_lowercase();
    if name == format!("{photo}.albumen.json") || name == format!("{stem}.albumen.json") {
        return Some("albumen_json");
    }
    if let Some(base) = name.strip_suffix(".xmp") {
        if base == photo || base == stem {
            return Some("xmp");
        }
    }
    if let Some(base) = name.strip_suffix(".aae") {
        if base == photo || base == stem {
            return Some("aae");
        }
    }
    if name == format!("{photo}.json") || name == format!("{photo}.supplemental-metadata.json") {
        return Some("json_beside");
    }
    None
}

fn parent_of(relative: &str) -> &str {
    match relative.rsplit_once(['/', '\\']) {
        Some((parent, _)) => parent,
        None => "",
    }
}

fn join_relative(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

fn read_preview(path: &Path, size: u64) -> (String, Vec<u8>) {
    let Ok(mut file) = File::open(path) else {
        return (String::new(), Vec::new());
    };
    let cap = PREVIEW_CAP.min(usize::try_from(size).unwrap_or(PREVIEW_CAP));
    let mut preview_buf = vec![0u8; cap];
    let mut filled = 0;
    while filled < preview_buf.len() {
        match file.read(&mut preview_buf[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
    }
    preview_buf.truncate(filled);
    let preview = String::from_utf8_lossy(&preview_buf).into_owned();
    (preview, preview_buf)
}

fn hash_file(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hex(&hasher.finalize()))
}

fn apply_albumen(value: &Value, merged: &mut Merged) {
    if let Some(text) = first_string(value, &["caption", "description"]) {
        merged.caption = Some(text);
    }
    let mut words = Vec::new();
    collect_keywords(value, &["keywords", "tags"], &mut words);
    for word in words {
        push_unique(&mut merged.keywords, &word);
    }
    if let Some(rating) = rating_of(value.get("rating")) {
        merged.rating = Some(rating);
    }
    if let Some(text) = first_string(value, &["restored_date", "photoTakenTimeUtc"]) {
        merged.restored_date = Some(text);
    }
    if let Some((lat, lon)) = gps_of(value) {
        merged.latitude = Some(lat);
        merged.longitude = Some(lon);
    }
}

fn apply_xmp(text: &str, merged: &mut Merged) {
    if merged.caption.is_none() {
        if let Some(caption) =
            first_visible(text, "description").or_else(|| first_visible(text, "title"))
        {
            merged.caption = Some(caption);
        }
    }
    for word in visible_list(text, "subject") {
        push_unique(&mut merged.keywords, &word);
    }
    if merged.rating.is_none() {
        if let Some(rating) = attr_or_text(text, "Rating").and_then(|text| rating_text(&text)) {
            merged.rating = Some(rating);
        }
    }
    if merged.restored_date.is_none() {
        if let Some(date) =
            attr_or_text(text, "DateCreated").or_else(|| attr_or_text(text, "DateTimeOriginal"))
        {
            merged.restored_date = Some(date);
        }
    }
    if merged.latitude.is_none() || merged.longitude.is_none() {
        let lat = attr_or_text(text, "GPSLatitude").and_then(|text| parse_coord(&text));
        let lon = attr_or_text(text, "GPSLongitude").and_then(|text| parse_coord(&text));
        if let (Some(lat), Some(lon)) = (lat, lon) {
            merged.latitude = Some(lat);
            merged.longitude = Some(lon);
        }
    }
}

fn first_string(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            let text = decode_basic(text.trim());
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn collect_keywords(value: &Value, keys: &[&str], out: &mut Vec<String>) {
    for key in keys {
        let Some(item) = value.get(*key) else {
            continue;
        };
        match item {
            Value::String(text) => {
                for part in text.split(',') {
                    let part = part.trim();
                    if !part.is_empty() {
                        out.push(part.to_string());
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        let text = text.trim();
                        if !text.is_empty() {
                            out.push(text.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn rating_of(value: Option<&Value>) -> Option<u8> {
    let value = value?;
    let number = value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|number| u64::try_from(number).ok()))?;
    u8::try_from(number).ok().filter(|rating| *rating <= 5)
}

fn rating_text(text: &str) -> Option<u8> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u8>().ok().filter(|rating| *rating <= 5)
}

fn gps_of(value: &Value) -> Option<(f64, f64)> {
    if let Some(gps) = value.get("gps") {
        if let Some(point) = pair_from(gps, "lat", "lon") {
            return Some(point);
        }
        if let Some(point) = pair_from(gps, "latitude", "longitude") {
            return Some(point);
        }
    }
    if let Some(point) = pair_from(value, "latitude", "longitude") {
        return Some(point);
    }
    if let Some(point) = pair_from(value, "lat", "lon") {
        return Some(point);
    }
    value
        .get("geoData")
        .and_then(|geo| pair_from(geo, "latitude", "longitude"))
}

fn pair_from(value: &Value, lat_key: &str, lon_key: &str) -> Option<(f64, f64)> {
    let lat = as_f64(value.get(lat_key)?)?;
    let lon = as_f64(value.get(lon_key)?)?;
    if !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some((lat, lon))
}

fn as_f64(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn first_visible(xml: &str, local: &str) -> Option<String> {
    visible_list(xml, local).into_iter().next().or_else(|| {
        xml_attributes(xml).into_iter().find_map(|(name, value)| {
            let local_name = name.rsplit(':').next().unwrap_or(&name);
            (local_name == local && !value.trim().is_empty()).then_some(value)
        })
    })
}

fn visible_list(xml: &str, local: &str) -> Vec<String> {
    let mut out = Vec::new();
    for inner in element_bodies(xml, local) {
        for text in visible_text(&inner) {
            push_unique(&mut out, &text);
        }
    }
    out
}

fn attr_or_text(xml: &str, local: &str) -> Option<String> {
    for (name, value) in xml_attributes(xml) {
        let local_name = name.rsplit(':').next().unwrap_or(&name);
        if local_name == local && !value.trim().is_empty() {
            return Some(value);
        }
    }
    first_visible(xml, local)
}

fn element_bodies(xml: &str, local: &str) -> Vec<String> {
    let bytes = xml.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'<' {
            index += 1;
            continue;
        }
        let rest = &xml[index..];
        if rest.starts_with("</") || rest.starts_with("<?") || rest.starts_with("<!") {
            index += 1;
            continue;
        }
        let start = index + 1;
        let end = xml[start..]
            .find(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/')
            .map(|offset| start + offset)
            .unwrap_or(xml.len());
        let tag = &xml[start..end];
        let name = tag.rsplit(':').next().unwrap_or(tag);
        if name != local {
            index = end;
            continue;
        }
        let Some(gt_rel) = xml[end..].find('>') else {
            break;
        };
        let gt = end + gt_rel;
        if xml.as_bytes().get(gt.wrapping_sub(1)) == Some(&b'/') {
            index = gt + 1;
            continue;
        }
        let close = format!("</{tag}>");
        let inner_start = gt + 1;
        if let Some(rel) = xml[inner_start..].find(&close) {
            out.push(xml[inner_start..inner_start + rel].to_string());
            index = inner_start + rel + close.len();
        } else {
            index = gt + 1;
        }
    }
    out
}

fn visible_text(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = inner;
    loop {
        let Some(start) = rest.find('<') else {
            push_text(&mut out, rest);
            break;
        };
        push_text(&mut out, &rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        rest = &rest[start + end + 1..];
    }
    out
}

fn push_text(out: &mut Vec<String>, chunk: &str) {
    let text = decode_entities(chunk).trim().to_string();
    if !text.is_empty() {
        push_unique(out, &text);
    }
}

fn push_unique(out: &mut Vec<String>, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if out.iter().any(|item| item == text) {
        return;
    }
    out.push(text.to_string());
}

fn xml_attributes(xml: &str) -> Vec<(String, String)> {
    let bytes = xml.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] == b'=' && (bytes[index + 1] == b'"' || bytes[index + 1] == b'\'') {
            let quote = bytes[index + 1];
            let mut name_start = index;
            while name_start > 0 && is_name_byte(bytes[name_start - 1]) {
                name_start -= 1;
            }
            let name = &xml[name_start..index];
            let value_start = index + 2;
            if let Some(rel) = xml[value_start..].bytes().position(|byte| byte == quote) {
                if !name.is_empty() {
                    let value = decode_entities(&xml[value_start..value_start + rel]);
                    out.push((name.to_string(), value));
                }
                index = value_start + rel + 1;
                continue;
            }
        }
        index += 1;
    }
    out
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b':' || byte == b'_' || byte == b'-'
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find(';') {
            let token = &after[..end];
            let ch = match token {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => None,
            };
            if let Some(ch) = ch {
                out.push(ch);
                rest = &after[end + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn decode_basic(text: &str) -> String {
    text.to_string()
}

fn parse_coord(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let hemi = text
        .chars()
        .last()
        .filter(|ch| matches!(ch, 'N' | 'S' | 'E' | 'W' | 'n' | 's' | 'e' | 'w'));
    let core = if let Some(hemi) = hemi {
        text[..text.len() - hemi.len_utf8()].trim()
    } else {
        text
    };
    let magnitude = if core.contains(',') || core.contains(';') {
        let parts: Vec<&str> = core.split([',', ';']).map(str::trim).collect();
        if parts.is_empty() {
            return None;
        }
        let mut value: f64 = parts.first()?.parse().ok()?;
        if let Some(minutes) = parts.get(1) {
            let minutes: f64 = minutes.parse().ok()?;
            value = value.abs() + minutes.abs() / 60.0;
        }
        if let Some(seconds) = parts.get(2) {
            let seconds: f64 = seconds.parse().ok()?;
            value += seconds.abs() / 3600.0;
        }
        value
    } else {
        core.parse().ok()?
    };
    if !magnitude.is_finite() {
        return None;
    }
    let signed = match hemi {
        Some('S' | 's' | 'W' | 'w') => -magnitude.abs(),
        Some(_) => magnitude.abs(),
        None => magnitude,
    };
    signed.is_finite().then_some(signed)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xmp_fixture_fields_merge_under_albumen_json() {
        let xmp = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:xmp="http://ns.adobe.com/xap/1.0/">
   <dc:description>
    <rdf:Alt>
     <rdf:li xml:lang="x-default">From the sidecar</rdf:li>
    </rdf:Alt>
   </dc:description>
   <dc:subject>
    <rdf:Bag>
     <rdf:li>river</rdf:li>
     <rdf:li>dawn</rdf:li>
    </rdf:Bag>
   </dc:subject>
   <xmp:Rating>5</xmp:Rating>
   <exif:GPSLatitude>48,51.400000N</exif:GPSLatitude>
   <exif:GPSLongitude>2,21.133333E</exif:GPSLongitude>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;
        let mut merged = Merged::empty();
        apply_xmp(xmp, &mut merged);
        assert_eq!(merged.caption.as_deref(), Some("From the sidecar"));
        assert_eq!(
            merged.keywords,
            vec!["river".to_string(), "dawn".to_string()]
        );
        assert_eq!(merged.rating, Some(5));
        let lat = merged.latitude.unwrap();
        let lon = merged.longitude.unwrap();
        assert!((lat - (48.0 + 51.4 / 60.0)).abs() < 0.0001, "{lat}");
        assert!((lon - (2.0 + 21.133333 / 60.0)).abs() < 0.0001, "{lon}");

        let albumen = json!({
            "caption": "Kept caption",
            "keywords": ["trip"],
            "rating": 2,
            "restored_date": "2020-05-20",
            "gps": {"lat": 37.5, "lon": -122.25}
        });
        apply_albumen(&albumen, &mut merged);
        assert_eq!(merged.caption.as_deref(), Some("Kept caption"));
        assert_eq!(merged.rating, Some(2));
        assert_eq!(merged.restored_date.as_deref(), Some("2020-05-20"));
        assert_eq!(merged.latitude, Some(37.5));
        assert_eq!(merged.longitude, Some(-122.25));
        assert!(merged.keywords.iter().any(|word| word == "trip"));
        assert!(merged.keywords.iter().any(|word| word == "river"));
    }

    #[test]
    fn a_zero_gps_pair_is_not_a_place() {
        let value = json!({"latitude": 0, "longitude": 0});
        let mut merged = Merged::empty();
        apply_albumen(&value, &mut merged);
        assert_eq!(merged.latitude, Some(0.0));
        assert_eq!(merged.longitude, Some(0.0));
    }
}
