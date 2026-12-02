// SPDX-License-Identifier: Apache-2.0

//! A per-person or per-year copy, and a PDF of confirmed captions.
//!
//! Captions use confirmed names. A file with no confirmed name, and a
//! confirmed name with no birthdate, are listed. Originals are copied
//! with copy_verify. The PDF is a derivative beside them.

use std::fs;
use std::path::{Path, PathBuf};

use albumen_ingest::{
    dest, discover, sha256_hex, write_manifest, DirectoryTree, ExportDest, ManifestEntry,
    SourceRoot,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::faces::{self, SYNTHETIC_MODEL};
use crate::import::{self, capture_resolved};

pub fn selection(process_library: &Path, arguments: &Value, apply: bool) -> Result<Value, String> {
    let request = request(arguments, false)?;
    let items = matching(process_library, &request)?;
    let report = report_value(&items, &load_birthdates(process_library)?);
    if !apply {
        return Ok(json!({
            "dry_run": true,
            "files": items.len(),
            "to": request.to.display().to_string(),
            "unnamed": report["unnamed"],
            "missing_birthdate": report["missing_birthdate"],
        }));
    }
    let dest = DirectoryTree::new(&request.to);
    let mut entries = Vec::new();
    for item in &items {
        let asset = discover(&item.path).map_err(|err| err.to_string())?;
        for file in asset.files() {
            let name = file
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| "filename is not utf-8".to_string())?;
            let relative = match item.relative.rsplit_once('/') {
                Some((dir, _)) => format!("{dir}/{name}"),
                None => name.to_string(),
            };
            let placed = dest
                .place(&file.path, &relative)
                .map_err(|err| err.to_string())?;
            entries.push(ManifestEntry {
                relative_path: relative,
                sha256: placed.object.sha256,
                byte_len: placed.object.byte_len,
            });
        }
    }
    let manifest = request
        .manifest
        .unwrap_or_else(|| request.to.join("ALBUMEN-MANIFEST.txt"));
    write_manifest(&manifest, &entries).map_err(|err| err.to_string())?;
    Ok(json!({
        "applied": true,
        "files": entries.len(),
        "to": request.to.display().to_string(),
        "manifest": manifest.display().to_string(),
        "unnamed": report["unnamed"],
        "missing_birthdate": report["missing_birthdate"],
    }))
}

pub fn pdf(process_library: &Path, arguments: &Value, apply: bool) -> Result<Value, String> {
    let request = request(arguments, true)?;
    let items = matching(process_library, &request)?;
    let birthdates = load_birthdates(process_library)?;
    let report = report_value(&items, &birthdates);
    let mut pages = Vec::new();
    for item in &items {
        pages.push(caption_lines(item, &birthdates));
    }
    pages.push(missing_lines(&report));
    let bytes = pdf_bytes(&pages);
    let sha = sha256_hex_bytes(&bytes);
    if !apply {
        return Ok(json!({
            "dry_run": true,
            "pages": pages.len(),
            "unnamed": report["unnamed"],
            "missing_birthdate": report["missing_birthdate"],
            "captions": pages,
        }));
    }
    dest::create_dir_all(&request.to).map_err(|err| err.to_string())?;
    let path = request.to.join("captions.pdf");
    write_new(&path, &bytes)?;
    let read_back = sha256_hex(&path).map_err(|err| err.to_string())?;
    if read_back != sha {
        dest::remove_file(&path).map_err(|err| err.to_string())?;
        return Err(format!("pdf sha256 {read_back} does not match {sha}"));
    }
    Ok(json!({
        "applied": true,
        "pdf": path.display().to_string(),
        "sha256": sha,
        "pages": pages.len(),
        "unnamed": report["unnamed"],
        "missing_birthdate": report["missing_birthdate"],
    }))
}

pub fn describe(process_library: &Path, arguments: &Value) -> Result<Value, String> {
    let request = request_filters(arguments)?;
    let items = matching(process_library, &request)?;
    let birthdates = load_birthdates(process_library)?;
    let mut captions = Vec::new();
    for item in &items {
        captions.push(json!({
            "file": item.relative,
            "sha256": item.sha256,
            "lines": caption_lines(item, &birthdates),
        }));
    }
    let report = report_value(&items, &birthdates);
    Ok(json!({
        "captions": captions,
        "unnamed": report["unnamed"],
        "missing_birthdate": report["missing_birthdate"],
    }))
}

struct Request {
    to: PathBuf,
    manifest: Option<PathBuf>,
    person: Option<String>,
    year: Option<String>,
}

struct Item {
    path: PathBuf,
    relative: String,
    sha256: String,
    captured: Option<String>,
    names: Vec<String>,
}

fn request(arguments: &Value, pdf: bool) -> Result<Request, String> {
    let allowed = if pdf {
        &["to", "person", "year"][..]
    } else {
        &["to", "person", "year", "manifest"][..]
    };
    object_fields(arguments, allowed)?;
    let to = arguments
        .get("to")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "to must be a directory".to_string())?;
    let manifest = match arguments.get("manifest") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if !text.is_empty() => Some(PathBuf::from(text)),
        Some(Value::String(_)) => return Err("manifest must not be empty".to_string()),
        Some(_) => return Err("manifest must be a string".to_string()),
    };
    let mut request = request_filters(arguments)?;
    request.to = PathBuf::from(to);
    request.manifest = manifest;
    Ok(request)
}

fn request_filters(arguments: &Value) -> Result<Request, String> {
    object_fields(arguments, &["to", "person", "year", "manifest"])?;
    Ok(Request {
        to: PathBuf::new(),
        manifest: None,
        person: optional_string(arguments, "person")?,
        year: match optional_string(arguments, "year")? {
            None => None,
            Some(year) if year.len() == 4 && year.bytes().all(|byte| byte.is_ascii_digit()) => {
                Some(year)
            }
            Some(_) => return Err("year must be YYYY".to_string()),
        },
    })
}

fn matching(process_library: &Path, request: &Request) -> Result<Vec<Item>, String> {
    let source = SourceRoot::open(process_library).map_err(|err| err.to_string())?;
    if !request.to.as_os_str().is_empty() {
        source
            .refuse_destination(&request.to)
            .map_err(|err| err.to_string())?;
        if let Some(manifest) = &request.manifest {
            source
                .refuse_destination(manifest)
                .map_err(|err| err.to_string())?;
        }
    }
    let names = confirmed_names(process_library)?;
    let mut items = Vec::new();
    walk(process_library, process_library, &names, &mut items)?;
    items.retain(|item| {
        let person_ok = request
            .person
            .as_ref()
            .is_none_or(|person| item.names.iter().any(|name| name == person));
        let year_ok = request.year.as_ref().is_none_or(|year| {
            item.captured
                .as_deref()
                .is_some_and(|captured| captured.starts_with(year))
        });
        person_ok && year_ok
    });
    if let Some(person) = &request.person {
        for item in &mut items {
            item.names.retain(|name| name == person);
        }
    }
    items.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(items)
}

fn walk(
    root: &Path,
    dir: &Path,
    names: &std::collections::HashMap<String, Vec<String>>,
    items: &mut Vec<Item>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|err| err.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            walk(root, &path, names, items)?;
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
        let sha = sha256_hex(&path).map_err(|err| err.to_string())?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| format!("path escaped the library: {}", path.display()))?;
        let relative = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let captured = capture_resolved(&path);
        items.push(Item {
            path,
            relative,
            sha256: sha.clone(),
            captured,
            names: names.get(&sha).cloned().unwrap_or_default(),
        });
    }
    Ok(())
}

fn confirmed_names(
    process_library: &Path,
) -> Result<std::collections::HashMap<String, Vec<String>>, String> {
    let index = faces::load(process_library)?;
    let model = index["model_id"].as_str().unwrap_or(SYNTHETIC_MODEL);
    let mut names: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    if let Some(faces) = index.get("faces").and_then(Value::as_array) {
        for face in faces {
            if face["state"].as_str() != Some("confirmed") {
                continue;
            }
            if face["model_id"].as_str().unwrap_or(model) != model {
                continue;
            }
            let Some(name) = face["name"].as_str() else {
                continue;
            };
            let Some(sha) = face["sha256"].as_str() else {
                continue;
            };
            let slot = names.entry(sha.to_string()).or_default();
            if !slot.iter().any(|existing| existing == name) {
                slot.push(name.to_string());
            }
        }
    }
    for names in names.values_mut() {
        names.sort();
    }
    Ok(names)
}

fn caption_lines(
    item: &Item,
    birthdates: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    if item.names.is_empty() {
        let when = item
            .captured
            .as_deref()
            .map(|captured| captured.get(..10).unwrap_or(captured))
            .unwrap_or("undated");
        return vec![format!("{} {when}", file_name(&item.relative))];
    }
    item.names
        .iter()
        .map(
            |name| match (birthdates.get(name), item.captured.as_deref()) {
                (Some(birthdate), Some(captured)) => match age_between(birthdate, captured) {
                    Some(years) => format!("{name}, {years}"),
                    None => name.clone(),
                },
                _ => name.clone(),
            },
        )
        .collect()
}

fn missing_lines(report: &Value) -> Vec<String> {
    let mut lines = vec!["Missing".to_string()];
    push_list(&mut lines, "no confirmed name", &report["unnamed"]);
    push_list(&mut lines, "no birthdate", &report["missing_birthdate"]);
    if lines.len() == 1 {
        lines.push("none".to_string());
    }
    lines
}

fn push_list(lines: &mut Vec<String>, label: &str, value: &Value) {
    let Some(list) = value.as_array() else {
        return;
    };
    for item in list {
        if let Some(text) = item.as_str() {
            lines.push(format!("{label}: {text}"));
        }
    }
}

fn report_value(items: &[Item], birthdates: &std::collections::BTreeMap<String, String>) -> Value {
    let mut unnamed = Vec::new();
    let mut missing_birthdate = std::collections::BTreeSet::new();
    for item in items {
        if item.names.is_empty() {
            unnamed.push(item.relative.clone());
            continue;
        }
        for name in &item.names {
            if !birthdates.contains_key(name) {
                missing_birthdate.insert(name.clone());
            }
        }
    }
    json!({
        "unnamed": unnamed,
        "missing_birthdate": missing_birthdate.into_iter().collect::<Vec<_>>(),
    })
}

fn load_birthdates(
    process_library: &Path,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let file = import::data_folder(process_library)?.join("people.json");
    if !file.is_file() {
        return Ok(std::collections::BTreeMap::new());
    }
    let value: Value =
        serde_json::from_str(&fs::read_to_string(file).map_err(|err| err.to_string())?)
            .map_err(|err| err.to_string())?;
    let mut birthdates = std::collections::BTreeMap::new();
    if let Some(map) = value.get("birthdates").and_then(Value::as_object) {
        for (name, date) in map {
            if let Some(date) = date.as_str() {
                birthdates.insert(name.clone(), date.to_string());
            }
        }
    }
    Ok(birthdates)
}

fn age_between(birthdate: &str, captured: &str) -> Option<i64> {
    let birth = ymd(birthdate)?;
    let captured = ymd(captured.get(..10).unwrap_or(""))?;
    let mut years = captured.0 - birth.0;
    if (captured.1, captured.2) < (birth.1, birth.2) {
        years -= 1;
    }
    Some(years)
}

fn ymd(text: &str) -> Option<(i64, u32, u32)> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    Some((
        text.get(..4)?.parse().ok()?,
        text.get(5..7)?.parse().ok()?,
        text.get(8..10)?.parse().ok()?,
    ))
}

fn file_name(relative: &str) -> &str {
    relative.rsplit('/').next().unwrap_or(relative)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    let partial = path.with_extension(format!("pdf.partial-{}", std::process::id()));
    {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        use std::io::Write;
        file.write_all(bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
    }
    dest::rename(&partial, path).map_err(|err| err.to_string())?;
    if let Some(parent) = path.parent() {
        dest::sync_dir(parent).map_err(|err| err.to_string())?;
    }
    Ok(())
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn pdf_bytes(pages: &[Vec<String>]) -> Vec<u8> {
    let mut objects = Vec::new();
    objects.push(String::new());
    let page_count = pages.len();
    let font_id = 3 + page_count * 2;
    let mut kids = String::new();
    for index in 0..page_count {
        if index > 0 {
            kids.push(' ');
        }
        kids.push_str(&format!("{} 0 R", 3 + index * 2));
    }
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
    objects.push(format!(
        "<< /Type /Pages /Kids [{kids}] /Count {page_count} >>"
    ));
    for (index, lines) in pages.iter().enumerate() {
        let page_id = 3 + index * 2;
        let content_id = page_id + 1;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {content_id} 0 R /Resources << /Font << /F1 {font_id} 0 R >> >> >>"
        ));
        let stream = content_stream(lines);
        objects.push(format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());
    let mut out = Vec::from(b"%PDF-1.4\n".as_slice());
    let mut offsets = vec![0usize; objects.len()];
    for (index, object) in objects.iter().enumerate().skip(1) {
        offsets[index] = out.len();
        out.extend(format!("{index} 0 obj\n{object}\nendobj\n").into_bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n", objects.len()).into_bytes());
    out.extend(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        out.extend(format!("{offset:010} 00000 n \n").into_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len()
        )
        .into_bytes(),
    );
    out
}

fn content_stream(lines: &[String]) -> String {
    let mut stream = String::from("BT\n/F1 16 Tf\n72 740 Td\n");
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            stream.push_str("0 -24 Td\n");
        }
        stream.push_str(&format!("({}) Tj\n", pdf_escape(line)));
    }
    stream.push_str("ET");
    stream
}

fn pdf_escape(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        match ch {
            '\\' | '(' | ')' => {
                out.push('\\');
                out.push(ch);
            }
            ' '..='~' => out.push(ch),
            _ => out.push('?'),
        }
    }
    out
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
