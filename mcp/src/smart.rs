// SPDX-License-Identifier: Apache-2.0

//! Smart albums are saved rules in the data folder.
//!
//! A rule is a JSON object: `and` or `or` around field comparisons. Nothing
//! in a rule is executed as code or sent to a database.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use albumen_ingest::{dest, SourceRoot};
use serde_json::{json, Map, Value};

use crate::events;
use crate::import::{self, PROVENANCE};

const FILE_NAME: &str = "smart-albums.json";
const MAX_DEPTH: usize = 16;
pub(crate) const NEEDS_REVIEW: &str = "needs-review";

#[derive(Clone)]
enum Rule {
    And(Vec<Rule>),
    Or(Vec<Rule>),
    Pred(Pred),
}

#[derive(Clone)]
struct Pred {
    field: String,
    cmp: String,
    value: Value,
    from: Option<String>,
    to: Option<String>,
}

struct Item {
    sha: Option<String>,
    path: String,
    rating: Option<u8>,
    flag: String,
    favorite: bool,
    captured: Option<String>,
    albums: Vec<String>,
    event: Option<String>,
    kinds: Vec<String>,
    contributors: Vec<String>,
    capture_conflict: bool,
    album_gap: bool,
}

pub fn put(
    process_library: &Path,
    arguments: &Value,
    apply: bool,
    gate: &str,
) -> Result<Value, String> {
    let map = object(arguments, &["name", "rules", "id"])?;
    let name = required_text(map, "name")?;
    if name == "Needs review" {
        return Err("Needs review is a built-in smart album".to_string());
    }
    let rules = map
        .get("rules")
        .ok_or_else(|| "missing rules".to_string())?;
    let parsed = parse_rule(rules, 0)?;
    let mut book = load(process_library)?;
    let id = if let Some(album) = book.iter_mut().find(|album| album.name == name) {
        album.rules = rules.clone();
        album.id.clone()
    } else {
        let id = format!("smart-{}", book.len() + 1);
        book.push(Stored {
            id: id.clone(),
            name,
            rules: rules.clone(),
        });
        id
    };
    if apply {
        write_book(process_library, &book)?;
    }
    let _ = parsed;
    Ok(json!({
        "id": id,
        "name": book.iter().find(|album| album.id == id).map(|album| album.name.clone()),
        "rules": rules,
        "dry_run": !apply,
        "applied": apply,
        "gate": gate,
    }))
}

pub fn query(process_library: &Path, arguments: &Value) -> Result<Value, String> {
    let map = object(arguments, &["id", "rules", "cursor", "limit"])?;
    let cursor = optional_text(map, "cursor")?;
    let limit = match map.get("limit") {
        None | Some(Value::Null) => 100usize,
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or_else(|| "limit must be a non-negative integer".to_string())?
            as usize,
        Some(_) => return Err("limit must be a non-negative integer".to_string()),
    };
    if map.get("id").is_none() && map.get("rules").is_none() {
        return catalog(process_library);
    }
    let (id, name, rule) = if let Some(id) = optional_text(map, "id")? {
        if id == NEEDS_REVIEW {
            (
                NEEDS_REVIEW.to_string(),
                "Needs review".to_string(),
                needs_review_rule(),
            )
        } else {
            let book = load(process_library)?;
            let album = book
                .iter()
                .find(|album| album.id == id)
                .ok_or_else(|| format!("unknown smart album {id}"))?;
            (
                album.id.clone(),
                album.name.clone(),
                parse_rule(&album.rules, 0)?,
            )
        }
    } else {
        let rules = map
            .get("rules")
            .ok_or_else(|| "missing rules".to_string())?;
        (String::new(), String::new(), parse_rule(rules, 0)?)
    };
    let items = library_items(process_library)?;
    let mut matches: Vec<&Item> = items.iter().filter(|item| rule.matches(item)).collect();
    matches.sort_by_key(|item| item.key());
    let start = match cursor.as_deref() {
        Some(cursor) => matches
            .iter()
            .position(|item| item.key() == cursor)
            .map(|index| index + 1)
            .unwrap_or(0),
        None => 0,
    };
    let page: Vec<&Item> = matches.iter().skip(start).take(limit).copied().collect();
    let next = if start + page.len() < matches.len() {
        page.last().map(|item| item.key())
    } else {
        None
    };
    Ok(json!({
        "id": id,
        "name": name,
        "matches": page.iter().map(|item| item.value()).collect::<Vec<_>>(),
        "next_cursor": next,
    }))
}

fn needs_review_rule() -> Rule {
    Rule::Or(vec![
        Rule::Pred(Pred {
            field: "capture_conflict".to_string(),
            cmp: "eq".to_string(),
            value: json!(true),
            from: None,
            to: None,
        }),
        Rule::Pred(Pred {
            field: "album_gap".to_string(),
            cmp: "eq".to_string(),
            value: json!(true),
            from: None,
            to: None,
        }),
    ])
}

fn catalog(process_library: &Path) -> Result<Value, String> {
    let mut albums = vec![json!({
        "id": NEEDS_REVIEW,
        "name": "Needs review",
        "builtin": true,
    })];
    for album in load(process_library)? {
        albums.push(json!({
            "id": album.id,
            "name": album.name,
            "builtin": false,
        }));
    }
    Ok(json!({"smart_albums": albums}))
}

impl Rule {
    fn matches(&self, item: &Item) -> bool {
        match self {
            Self::And(rules) => rules.iter().all(|rule| rule.matches(item)),
            Self::Or(rules) => rules.iter().any(|rule| rule.matches(item)),
            Self::Pred(pred) => pred.matches(item),
        }
    }
}

impl Pred {
    fn matches(&self, item: &Item) -> bool {
        match self.field.as_str() {
            "rating" => cmp_number(item.rating.map(u64::from), &self.cmp, &self.value),
            "flag" => self.cmp == "eq" && item.flag == self.value.as_str().unwrap_or(""),
            "favorite" => {
                self.cmp == "eq" && item.favorite == self.value.as_bool().unwrap_or(false)
            }
            "captured" => cmp_day(item.captured.as_deref(), self),
            "album" => self.cmp == "eq" && any_eq(&item.albums, self.value.as_str()),
            "event" => self.cmp == "eq" && item.event.as_deref() == self.value.as_str(),
            "kind" => self.cmp == "eq" && any_eq(&item.kinds, self.value.as_str()),
            "contributor" => self.cmp == "eq" && any_eq(&item.contributors, self.value.as_str()),
            "capture_conflict" => {
                self.cmp == "eq" && item.capture_conflict == self.value.as_bool().unwrap_or(false)
            }
            "album_gap" => {
                self.cmp == "eq" && item.album_gap == self.value.as_bool().unwrap_or(false)
            }
            "needs_review" => {
                self.cmp == "eq"
                    && (item.capture_conflict || item.album_gap)
                        == self.value.as_bool().unwrap_or(false)
            }
            _ => false,
        }
    }
}

fn any_eq(values: &[String], expected: Option<&str>) -> bool {
    expected.is_some_and(|expected| values.iter().any(|value| value == expected))
}

fn cmp_number(actual: Option<u64>, cmp: &str, expected: &Value) -> bool {
    let Some(actual) = actual else {
        return false;
    };
    let Some(expected) = expected.as_u64() else {
        return false;
    };
    match cmp {
        "eq" => actual == expected,
        "gte" => actual >= expected,
        "lte" => actual <= expected,
        _ => false,
    }
}

fn cmp_day(actual: Option<&str>, pred: &Pred) -> bool {
    let Some(actual) = actual else {
        return false;
    };
    match pred.cmp.as_str() {
        "eq" => pred.value.as_str() == Some(actual),
        "gte" => pred.value.as_str().is_some_and(|day| actual >= day),
        "lte" => pred.value.as_str().is_some_and(|day| actual <= day),
        "between" => {
            let from = pred.from.as_deref().unwrap_or("");
            let to = pred.to.as_deref().unwrap_or("");
            !from.is_empty() && !to.is_empty() && actual >= from && actual <= to
        }
        _ => false,
    }
}

impl Item {
    fn key(&self) -> String {
        format!("{}\t{}", self.path, self.sha.as_deref().unwrap_or(""))
    }

    fn value(&self) -> Value {
        json!({
            "sha256": self.sha,
            "path": self.path,
            "capture_conflict": self.capture_conflict,
            "album_gap": self.album_gap,
            "needs_review": self.capture_conflict || self.album_gap,
        })
    }
}

fn library_items(process_library: &Path) -> Result<Vec<Item>, String> {
    let rows = import::load_rows(&import::data_folder(process_library)?.join(PROVENANCE))?;
    let notes = note_map(process_library)?;
    let facts = album_maps(process_library)?;
    let album_names = facts.names;
    let gaps = facts.gaps;
    let mut grouped: HashMap<String, Item> = HashMap::new();
    for row in &rows {
        let Some(sha) = row["sha256"].as_str() else {
            continue;
        };
        let path = row["original_path"].as_str().unwrap_or("").to_string();
        let item = grouped.entry(sha.to_string()).or_insert_with(|| {
            let note = notes.get(sha);
            Item {
                sha: Some(sha.to_string()),
                path: path.clone(),
                rating: note
                    .and_then(|note| note["rating"].as_u64())
                    .and_then(|n| u8::try_from(n).ok()),
                flag: note
                    .and_then(|note| note["flag"].as_str())
                    .unwrap_or("none")
                    .to_string(),
                favorite: note
                    .and_then(|note| note["favorite"].as_bool())
                    .unwrap_or(false),
                captured: None,
                albums: album_names.get(sha).cloned().unwrap_or_default(),
                event: events::id_for(process_library, sha, Some(Path::new(&path))),
                kinds: Vec::new(),
                contributors: Vec::new(),
                capture_conflict: false,
                album_gap: false,
            }
        });
        if let Some(kind) = row["kind"].as_str() {
            push_unique(&mut item.kinds, kind);
        }
        if let Some(contributor) = row["contributor"].as_str() {
            push_unique(&mut item.contributors, contributor);
        }
        if let Some(album) = row["album"].as_str() {
            push_unique(&mut item.albums, album);
        }
        if row["capture"]["conflict"].as_bool() == Some(true) {
            item.capture_conflict = true;
        }
        if item.captured.is_none() {
            item.captured = row["capture"]["resolved"]
                .as_str()
                .and_then(|text| text.get(..10))
                .filter(|day| day.len() == 10)
                .map(str::to_string);
        }
    }
    let mut items: Vec<Item> = grouped.into_values().collect();
    for gap in gaps {
        items.push(gap);
    }
    Ok(items)
}

fn push_unique(values: &mut Vec<String>, value: &str) {
    if !values.iter().any(|kept| kept == value) {
        values.push(value.to_string());
    }
}

fn note_map(process_library: &Path) -> Result<HashMap<String, Value>, String> {
    let file = import::data_folder(process_library)?.join("notes.json");
    if !file.is_file() {
        return Ok(HashMap::new());
    }
    let text = fs::read_to_string(file).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    let mut notes = HashMap::new();
    if let Some(map) = value.get("notes").and_then(Value::as_object) {
        for (sha, note) in map {
            notes.insert(sha.clone(), note.clone());
        }
    }
    Ok(notes)
}

struct AlbumFacts {
    names: HashMap<String, Vec<String>>,
    gaps: Vec<Item>,
}

fn album_maps(process_library: &Path) -> Result<AlbumFacts, String> {
    let file = import::data_folder(process_library)?.join("albums.json");
    if !file.is_file() {
        return Ok(AlbumFacts {
            names: HashMap::new(),
            gaps: Vec::new(),
        });
    }
    let text = fs::read_to_string(file).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    let mut names: HashMap<String, Vec<String>> = HashMap::new();
    let mut gaps = Vec::new();
    for album in value
        .get("albums")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let album_name = album["name"].as_str().unwrap_or("");
        if let Some(members) = album.get("members").and_then(Value::as_array) {
            for member in members {
                if let Some(sha) = member.as_str() {
                    push_unique(names.entry(sha.to_string()).or_default(), album_name);
                }
            }
        }
        if let Some(rows) = album.get("gaps").and_then(Value::as_array) {
            for gap in rows {
                let path = gap["original_path"].as_str().unwrap_or("").to_string();
                if path.is_empty() {
                    continue;
                }
                gaps.push(Item {
                    sha: None,
                    path,
                    rating: None,
                    flag: "none".to_string(),
                    favorite: false,
                    captured: None,
                    albums: vec![album_name.to_string()],
                    event: None,
                    kinds: Vec::new(),
                    contributors: Vec::new(),
                    capture_conflict: false,
                    album_gap: true,
                });
            }
        }
    }
    Ok(AlbumFacts { names, gaps })
}

fn parse_rule(value: &Value, depth: usize) -> Result<Rule, String> {
    if depth > MAX_DEPTH {
        return Err("smart album rules are nested too deeply".to_string());
    }
    let map = value
        .as_object()
        .ok_or_else(|| "a rule must be an object".to_string())?;
    if map.contains_key("op") {
        if map.keys().any(|key| key != "op" && key != "rules") {
            return Err("a group rule only has op and rules".to_string());
        }
        let op = map
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| "op must be and or or".to_string())?;
        let rules = map
            .get("rules")
            .and_then(Value::as_array)
            .ok_or_else(|| "rules must be an array".to_string())?;
        if rules.is_empty() {
            return Err("a group rule needs one or more rules".to_string());
        }
        let parsed = rules
            .iter()
            .map(|rule| parse_rule(rule, depth + 1))
            .collect::<Result<Vec<_>, _>>()?;
        return match op {
            "and" => Ok(Rule::And(parsed)),
            "or" => Ok(Rule::Or(parsed)),
            _ => Err("op must be and or or".to_string()),
        };
    }
    let allowed = ["field", "cmp", "value", "from", "to"];
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown rule field {key}"));
        }
    }
    let field = map
        .get("field")
        .and_then(Value::as_str)
        .ok_or_else(|| "a comparison needs field".to_string())?;
    let cmp = map
        .get("cmp")
        .and_then(Value::as_str)
        .ok_or_else(|| "a comparison needs cmp".to_string())?;
    validate_pred(field, cmp, map)?;
    Ok(Rule::Pred(Pred {
        field: field.to_string(),
        cmp: cmp.to_string(),
        value: map.get("value").cloned().unwrap_or(Value::Null),
        from: map.get("from").and_then(Value::as_str).map(str::to_string),
        to: map.get("to").and_then(Value::as_str).map(str::to_string),
    }))
}

fn validate_pred(field: &str, cmp: &str, map: &Map<String, Value>) -> Result<(), String> {
    let fields = [
        "rating",
        "flag",
        "favorite",
        "captured",
        "album",
        "event",
        "kind",
        "contributor",
        "capture_conflict",
        "album_gap",
        "needs_review",
    ];
    if !fields.contains(&field) {
        return Err(format!("unknown smart album field {field}"));
    }
    match (field, cmp) {
        ("rating", "eq" | "gte" | "lte") => {}
        ("captured", "eq" | "gte" | "lte" | "between") => {}
        (
            "flag" | "favorite" | "album" | "event" | "kind" | "contributor" | "capture_conflict"
            | "album_gap" | "needs_review",
            "eq",
        ) => {}
        _ => return Err(format!("{field} does not use comparison {cmp}")),
    }
    if cmp == "between" {
        for key in ["from", "to"] {
            let text = map
                .get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{key} must be a YYYY-MM-DD day"))?;
            if text.len() != 10 {
                return Err(format!("{key} must be a YYYY-MM-DD day"));
            }
        }
    }
    if field == "flag" {
        let flag = map.get("value").and_then(Value::as_str).unwrap_or("");
        if !matches!(flag, "none" | "pick" | "reject") {
            return Err("flag must be none, pick, or reject".to_string());
        }
    }
    Ok(())
}

struct Stored {
    id: String,
    name: String,
    rules: Value,
}

fn load(process_library: &Path) -> Result<Vec<Stored>, String> {
    let file = smart_file(process_library)?;
    if !file.is_file() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(file).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    if value.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("smart album file version is not 1".to_string());
    }
    let mut albums = Vec::new();
    for item in value
        .get("albums")
        .and_then(Value::as_array)
        .ok_or_else(|| "smart album file has no albums array".to_string())?
    {
        albums.push(Stored {
            id: item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            name: item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            rules: item.get("rules").cloned().unwrap_or(Value::Null),
        });
    }
    Ok(albums)
}

fn write_book(process_library: &Path, albums: &[Stored]) -> Result<(), String> {
    let file = smart_file(process_library)?;
    let doc = json!({
        "version": 1,
        "albums": albums.iter().map(|album| json!({
            "id": album.id,
            "name": album.name,
            "rules": album.rules,
        })).collect::<Vec<_>>(),
    });
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let partial = file.with_extension(format!(
        "json.partial-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    {
        let mut output = dest::create_file(&partial).map_err(|err| err.to_string())?;
        output.write_all(&bytes).map_err(|err| err.to_string())?;
        output.sync_all().map_err(|err| err.to_string())?;
    }
    dest::rename(&partial, &file).map_err(|err| err.to_string())?;
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            dest::sync_dir(parent).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

fn smart_file(process_library: &Path) -> Result<PathBuf, String> {
    let folder = import::data_folder(process_library)?;
    let source = SourceRoot::open(process_library).map_err(|err| err.to_string())?;
    source
        .refuse_inside(&folder)
        .map_err(|err| err.to_string())?;
    Ok(folder.join(FILE_NAME))
}

fn object<'a>(arguments: &'a Value, allowed: &[&str]) -> Result<&'a Map<String, Value>, String> {
    let map = arguments
        .as_object()
        .ok_or_else(|| "arguments must be an object".to_string())?;
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown smart album field {key}"));
        }
    }
    Ok(map)
}

fn optional_text(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Err(format!("{key} must not be empty")),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn required_text(map: &Map<String, Value>, key: &str) -> Result<String, String> {
    optional_text(map, key)?.ok_or_else(|| format!("missing {key}"))
}
