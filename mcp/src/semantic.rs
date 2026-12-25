// SPDX-License-Identifier: Apache-2.0

//! Visual index for smart albums.
//!
//! Photos are read and never modified. Vectors, the manifest, and the pinned
//! model weights live under the data folder (`ALBUMEN_HOME`). Deleting that
//! cache leaves the library as it was; the next index builds it again.
//!
//! The vector file is scanned in fixed blocks. A directory listing is held
//! while it is sorted, which is the same kind of list a folder walk already
//! makes. Image bytes and vectors are handled one block at a time.
//!
//! One query is at most `ALBUMEN_SEMANTIC_QUERY_CHARS` characters (default
//! 2_000). That bound is the size of one request, not a limit on the library.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use albumen_ingest::{dest, SourceRoot};
use image::RgbImage;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[cfg(any(test, feature = "onnx"))]
#[path = "semantic_tok.rs"]
mod clip_tok;

#[cfg(feature = "onnx")]
#[path = "semantic_onnx.rs"]
mod onnx;

const BLOCK_ROWS: usize = 2048;
const MAGIC: &[u8; 8] = b"ALBSEM01";

pub const SYNTHETIC_ID: &str = "synthetic-semantic-1";
pub const SYNTHETIC_VERSION: &str = "1";
pub const CLIP_ID: &str = "clip-vit-base-patch32";
pub const CLIP_VERSION: &str = "6b7c523703ae26e39be4b03774966f8571c7f523";
pub const CLIP_DIM: usize = 512;

pub struct PinnedFile {
    pub file_name: &'static str,
    pub sha256: &'static str,
    pub url: &'static str,
    pub bytes: u64,
}

pub const VISION: PinnedFile = PinnedFile {
    file_name: "vision_model_quantized.onnx",
    sha256: "583fd1110a514667812fee7d684952aaf82a99b959760c8d7dca7e0ab9839299",
    url: "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/6b7c523703ae26e39be4b03774966f8571c7f523/onnx/vision_model_quantized.onnx",
    bytes: 89_117_001,
};

pub const TEXT_MODEL: PinnedFile = PinnedFile {
    file_name: "text_model_quantized.onnx",
    sha256: "73baab855d406190da9faa498cfedf65f15cf309f4cc7385b7b032e6d08e5c3a",
    url: "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/6b7c523703ae26e39be4b03774966f8571c7f523/onnx/text_model_quantized.onnx",
    bytes: 64_504_507,
};

pub const VOCAB: PinnedFile = PinnedFile {
    file_name: "vocab.json",
    sha256: "5047b556ce86ccaf6aa22b3ffccfc52d391ea4accdab9c2f2407da5b742d4363",
    url: "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/6b7c523703ae26e39be4b03774966f8571c7f523/vocab.json",
    bytes: 862_328,
};

pub const MERGES: PinnedFile = PinnedFile {
    file_name: "merges.txt",
    sha256: "9fd691f7c8039210e0fced15865466c65820d09b63988b0174bfe25de299051a",
    url: "https://huggingface.co/Xenova/clip-vit-base-patch32/resolve/6b7c523703ae26e39be4b03774966f8571c7f523/merges.txt",
    bytes: 524_619,
};

const PINNED: [&PinnedFile; 4] = [&VISION, &TEXT_MODEL, &VOCAB, &MERGES];

pub fn pinned_models() -> &'static [&'static PinnedFile] {
    &PINNED
}

pub trait Embedder {
    fn model_id(&self) -> &str;
    fn model_version(&self) -> &str;
    fn dim(&self) -> usize;
    fn acceleration(&self) -> &str {
        "synthetic"
    }
    fn embed_image(&mut self, image: &RgbImage) -> Result<Vec<f32>, String>;
    fn embed_text(&mut self, text: &str) -> Result<Vec<f32>, String>;
}

#[derive(Default)]
pub struct FakeEmbedder;

impl FakeEmbedder {
    pub fn new() -> Self {
        Self
    }
}

impl Embedder for FakeEmbedder {
    fn model_id(&self) -> &str {
        SYNTHETIC_ID
    }

    fn model_version(&self) -> &str {
        SYNTHETIC_VERSION
    }

    fn dim(&self) -> usize {
        8
    }

    fn embed_image(&mut self, image: &RgbImage) -> Result<Vec<f32>, String> {
        let mut sum = [0f32; 3];
        let mut count = 0f32;
        for pixel in image.pixels() {
            sum[0] += f32::from(pixel[0]);
            sum[1] += f32::from(pixel[1]);
            sum[2] += f32::from(pixel[2]);
            count += 1.0;
        }
        if count == 0.0 {
            return Err("image is empty".to_string());
        }
        let mut values = vec![0f32; 8];
        values[0] = sum[0] / count;
        values[1] = sum[1] / count;
        values[2] = sum[2] / count;
        normalize(&mut values);
        Ok(values)
    }

    fn embed_text(&mut self, text: &str) -> Result<Vec<f32>, String> {
        let mut values = vec![0f32; 8];
        let lower = text.to_ascii_lowercase();
        if lower.contains("red") {
            values[0] += 1.0;
        }
        if lower.contains("green") {
            values[1] += 1.0;
        }
        if lower.contains("blue") {
            values[2] += 1.0;
        }
        if values.iter().all(|value| *value == 0.0) {
            let mut hash = 2_166_136_261u32;
            for byte in lower.bytes() {
                hash ^= u32::from(byte);
                hash = hash.wrapping_mul(16_777_619);
            }
            values[(hash as usize) % 8] = 1.0;
        }
        normalize(&mut values);
        Ok(values)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemanticStamp {
    manifest_len: u64,
    manifest_modified: Option<SystemTime>,
    vectors_len: u64,
    vectors_modified: Option<SystemTime>,
    items_len: u64,
    items_modified: Option<SystemTime>,
}

pub struct Group {
    pub query: String,
    pub threshold: String,
    pub paths: Vec<String>,
}

pub struct BenchReport {
    pub rows: usize,
    pub dim: usize,
    pub limit: usize,
    pub millis: f64,
    pub best_index: u64,
    pub best_score: f32,
}

struct Manifest {
    model_id: String,
    model_version: String,
    dim: usize,
    count: u64,
}

struct Photo {
    relative: String,
    abs: PathBuf,
    len: u64,
    mtime_s: u64,
    mtime_sub: u32,
    jpeg: bool,
    thumb: Option<Thumb>,
}

struct Thumb {
    path: PathBuf,
    len: u64,
    mtime_s: u64,
    mtime_sub: u32,
}

struct OldRec {
    path: String,
    sha256: String,
    len: u64,
    mtime_s: u64,
    mtime_sub: u32,
    source: String,
}

struct Counts {
    embedded: u64,
    kept: u64,
    skipped: u64,
    remaining: u64,
    dropped: u64,
    count: u64,
}

enum Fail {
    Broken,
    Message(String),
}

impl From<String> for Fail {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

pub fn models_dir(home: &Path) -> PathBuf {
    home.join("models")
}

pub fn cache_dir(home: &Path, library: &Path) -> PathBuf {
    home.join("semantic")
        .join(crate::library_scan::library_key(library))
}

pub fn stamp(home: &Path, library: &Path) -> SemanticStamp {
    let dir = cache_dir(home, library);
    let (manifest_len, manifest_modified) = file_meta(&dir.join("manifest.json"));
    let (vectors_len, vectors_modified) = file_meta(&dir.join("vectors.bin"));
    let (items_len, items_modified) = file_meta(&dir.join("items.jsonl"));
    SemanticStamp {
        manifest_len,
        manifest_modified,
        vectors_len,
        vectors_modified,
        items_len,
        items_modified,
    }
}

pub fn ensure_pinned(
    dir: &Path,
    model: &PinnedFile,
    consent: bool,
    fetch: &dyn Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<PathBuf, String> {
    dest::create_dir_all(dir).map_err(|err| err.to_string())?;
    let dest_path = dir.join(model.file_name);
    if dest_path.is_file() {
        let got = sha256_file(&dest_path)?;
        if got == model.sha256 {
            return Ok(dest_path);
        }
        return Err(format!(
            "model {} does not match the pinned SHA-256",
            model.file_name
        ));
    }
    if !consent {
        return Err(
            "downloading the CLIP model needs --download. The weights stay in the data folder."
                .to_string(),
        );
    }
    let bytes = fetch(model.url)?;
    if bytes.len() as u64 != model.bytes {
        return Err(format!(
            "downloaded {} is {} bytes, the pinned size is {}",
            model.file_name,
            bytes.len(),
            model.bytes
        ));
    }
    let partial = dest_path.with_extension(format!("partial-{}", std::process::id()));
    {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        file.write_all(&bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
    }
    let got = sha256_file(&partial)?;
    if got != model.sha256 {
        dest::remove_file_best_effort(&partial);
        return Err(format!(
            "downloaded {} SHA-256 {got} does not match the pinned {}",
            model.file_name, model.sha256
        ));
    }
    dest::rename(&partial, &dest_path).map_err(|err| err.to_string())?;
    Ok(dest_path)
}

pub fn index(
    library: &Path,
    download: bool,
    limit: Option<usize>,
    apply: bool,
) -> Result<Value, String> {
    let home = crate::import::data_folder(library)?;
    index_at(library, &home, download, limit, apply)
}

pub fn index_at(
    library: &Path,
    home: &Path,
    download: bool,
    limit: Option<usize>,
    apply: bool,
) -> Result<Value, String> {
    #[cfg(feature = "onnx")]
    {
        let mut embedder = onnx::ClipEmbedder::open(home, download)?;
        return index_with(library, home, &mut embedder, limit, apply);
    }
    #[cfg(not(feature = "onnx"))]
    {
        let _ = (library, home, download, limit, apply);
        Err(
            "This build reads a visual index already in the data folder. Building one uses the ONNX runtime. Build with the onnx feature, then run albumen semantic index --download."
                .to_string(),
        )
    }
}

pub fn search(
    library: &Path,
    text: &str,
    limit: usize,
    threshold: Option<f32>,
) -> Result<Value, String> {
    let home = crate::import::data_folder(library)?;
    search_at(library, &home, text, limit, threshold)
}

pub fn search_at(
    library: &Path,
    home: &Path,
    text: &str,
    limit: usize,
    threshold: Option<f32>,
) -> Result<Value, String> {
    let manifest = load_manifest(&cache_dir(home, library))?.ok_or_else(|| {
        "there is no visual index yet. albumen semantic index builds it.".to_string()
    })?;
    if manifest.model_id == SYNTHETIC_ID {
        let mut embedder = FakeEmbedder::new();
        return search_with(library, home, &mut embedder, text, limit, threshold);
    }
    #[cfg(feature = "onnx")]
    if manifest.model_id == CLIP_ID {
        let mut embedder = onnx::ClipEmbedder::open(home, false)?;
        if embedder.model_version() != manifest.model_version {
            return Err(
                "the visual index was built with another model version. Run albumen semantic index to build it again."
                    .to_string(),
            );
        }
        return search_with(library, home, &mut embedder, text, limit, threshold);
    }
    Err(format!(
        "this visual index was built with {} and this build cannot embed a query for it",
        manifest.model_id
    ))
}

pub fn groups_at(library: &Path, home: &Path, specs: &[(String, String)]) -> Vec<Group> {
    if specs.is_empty() {
        return Vec::new();
    }
    match groups_inner(library, home, specs) {
        Ok(groups) => groups,
        Err(_) => specs
            .iter()
            .map(|(query, threshold)| Group {
                query: query.clone(),
                threshold: threshold.clone(),
                paths: Vec::new(),
            })
            .collect(),
    }
}

pub fn groups_for_library(library: &Path, specs: &[(String, String)]) -> Result<Value, String> {
    let home = crate::import::data_folder(library)?;
    Ok(groups_json(library, &home, specs))
}

pub fn groups_json(library: &Path, home: &Path, specs: &[(String, String)]) -> Value {
    let groups = groups_at(library, home, specs);
    json!({
        "groups": groups.iter().map(|group| json!({
            "query": group.query,
            "threshold": group.threshold,
            "paths": group.paths,
        })).collect::<Vec<_>>(),
    })
}

pub fn index_with<E: Embedder>(
    library: &Path,
    home: &Path,
    embedder: &mut E,
    limit: Option<usize>,
    apply: bool,
) -> Result<Value, String> {
    refuse_home(library, home)?;
    if embedder.dim() == 0 {
        return Err("an embedder needs a dimension".to_string());
    }
    let root = SourceRoot::open(library).map_err(|err| err.to_string())?;
    let mut photos = Vec::new();
    list_images(&root, root.canonical(), "", &mut photos)?;
    photos.sort_by(|left, right| left.relative.cmp(&right.relative));
    let dir = cache_dir(home, library);
    let counts = if apply {
        dest::create_dir_all(&dir).map_err(|err| err.to_string())?;
        match write_index(&dir, &root, embedder, &photos, limit, false) {
            Ok(counts) => counts,
            Err(Fail::Broken) => {
                write_index(&dir, &root, embedder, &photos, limit, true).map_err(fail_message)?
            }
            Err(Fail::Message(message)) => return Err(message),
        }
    } else {
        tally(&dir, embedder, &photos, limit).map_err(fail_message)?
    };
    Ok(report(embedder, &counts, !apply))
}

pub fn search_with<E: Embedder>(
    library: &Path,
    home: &Path,
    embedder: &mut E,
    text: &str,
    limit: usize,
    threshold: Option<f32>,
) -> Result<Value, String> {
    refuse_home(library, home)?;
    let text = check_query(text)?;
    let dir = cache_dir(home, library);
    let manifest = load_manifest(&dir)?.ok_or_else(|| {
        "there is no visual index yet. albumen semantic index builds it.".to_string()
    })?;
    if manifest.model_id != embedder.model_id()
        || manifest.model_version != embedder.model_version()
    {
        return Err(
            "the visual index was built with another model. Run albumen semantic index to build it again."
                .to_string(),
        );
    }
    if manifest.dim != embedder.dim() {
        return Err("the visual index dimension does not match this model".to_string());
    }
    let mut query = text_vector(embedder, &dir, &text)?;
    remember_text(&dir, embedder, &text, &query);
    normalize(&mut query);
    let hits = if limit == 0 {
        Vec::new()
    } else {
        rank_paths(&dir, &query, Some(limit), threshold)?
    };
    Ok(json!({
        "model_id": embedder.model_id(),
        "model_version": embedder.model_version(),
        "query": text,
        "matches": hits.iter().map(|(path, score)| json!({
            "path": path,
            "score": score,
        })).collect::<Vec<_>>(),
    }))
}

pub fn search_flat(vectors: &[f32], dim: usize, query: &[f32], limit: usize) -> Vec<(u64, f32)> {
    if dim == 0 || limit == 0 || query.len() != dim || vectors.len() < dim {
        return Vec::new();
    }
    let rows = vectors.len() / dim;
    let threads = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .clamp(1, rows);
    let mut ranges = Vec::with_capacity(threads);
    let chunk = rows.div_ceil(threads);
    for index in 0..threads {
        let start = index * chunk;
        if start >= rows {
            break;
        }
        ranges.push(start..start.saturating_add(chunk).min(rows));
    }
    let mut local = Vec::with_capacity(ranges.len());
    std::thread::scope(|scope| {
        let mut joins = Vec::with_capacity(ranges.len());
        for range in ranges {
            joins.push(scope.spawn(move || rank_range(vectors, dim, query, limit, range)));
        }
        for join in joins {
            if let Ok(found) = join.join() {
                local.push(found);
            }
        }
    });
    let mut heap = BinaryHeap::new();
    for found in local {
        for (index, score) in found {
            consider(&mut heap, limit, index, score, None);
        }
    }
    finish_heap(heap)
}

pub fn bench_search(rows: usize, dim: usize, limit: usize) -> Result<BenchReport, String> {
    if dim == 0 || rows == 0 || limit == 0 {
        return Err("a bench needs rows, a dimension, and a limit".to_string());
    }
    let cells = rows
        .checked_mul(dim)
        .ok_or_else(|| "bench size overflowed".to_string())?;
    let mut vectors = vec![0f32; cells];
    for row in 0..rows {
        vectors[row * dim + (row % dim)] = 1.0;
    }
    let mut query = vec![0f32; dim];
    query[0] = 1.0;
    let started = std::time::Instant::now();
    let hits = search_flat(&vectors, dim, &query, limit);
    let elapsed = started.elapsed();
    let (best_index, best_score) = hits.first().copied().unwrap_or((0, 0.0));
    std::hint::black_box(&hits);
    Ok(BenchReport {
        rows,
        dim,
        limit,
        millis: elapsed.as_secs_f64() * 1000.0,
        best_index,
        best_score,
    })
}

fn groups_inner(
    library: &Path,
    home: &Path,
    specs: &[(String, String)],
) -> Result<Vec<Group>, String> {
    refuse_home(library, home)?;
    let dir = cache_dir(home, library);
    let Some(manifest) = load_manifest(&dir)? else {
        return Ok(empty_groups(specs));
    };
    let mut groups = Vec::with_capacity(specs.len());
    if manifest.model_id == SYNTHETIC_ID {
        let mut embedder = FakeEmbedder::new();
        fill_groups(&mut embedder, &dir, &manifest, specs, &mut groups)?;
        return Ok(groups);
    }
    #[cfg(feature = "onnx")]
    if manifest.model_id == CLIP_ID {
        let mut embedder = onnx::ClipEmbedder::open(home, false)?;
        if embedder.model_version() != manifest.model_version || embedder.dim() != manifest.dim {
            return Ok(empty_groups(specs));
        }
        fill_groups(&mut embedder, &dir, &manifest, specs, &mut groups)?;
        return Ok(groups);
    }
    Ok(empty_groups(specs))
}

fn fill_groups<E: Embedder>(
    embedder: &mut E,
    dir: &Path,
    manifest: &Manifest,
    specs: &[(String, String)],
    groups: &mut Vec<Group>,
) -> Result<(), String> {
    if manifest.dim != embedder.dim() {
        return Err("the visual index dimension does not match this model".to_string());
    }
    for (query, threshold_text) in specs {
        let Ok(query) = check_query(query) else {
            groups.push(Group {
                query: query.clone(),
                threshold: threshold_text.clone(),
                paths: Vec::new(),
            });
            continue;
        };
        let Ok(threshold) = parse_threshold(threshold_text) else {
            groups.push(Group {
                query,
                threshold: threshold_text.clone(),
                paths: Vec::new(),
            });
            continue;
        };
        let mut vector = text_vector(embedder, dir, &query)?;
        remember_text(dir, embedder, &query, &vector);
        normalize(&mut vector);
        let hits = rank_paths(dir, &vector, None, Some(threshold))?;
        groups.push(Group {
            query,
            threshold: threshold_text.clone(),
            paths: hits.into_iter().map(|(path, _)| path).collect(),
        });
    }
    Ok(())
}

fn empty_groups(specs: &[(String, String)]) -> Vec<Group> {
    specs
        .iter()
        .map(|(query, threshold)| Group {
            query: query.clone(),
            threshold: threshold.clone(),
            paths: Vec::new(),
        })
        .collect()
}

fn text_vector<E: Embedder>(embedder: &mut E, dir: &Path, text: &str) -> Result<Vec<f32>, String> {
    if let Some(cached) = read_text(dir, embedder, text) {
        return Ok(cached);
    }
    let values = embedder.embed_text(text)?;
    if values.len() != embedder.dim() {
        return Err("the text embedding dimension does not match this model".to_string());
    }
    Ok(values)
}

fn write_index<E: Embedder>(
    dir: &Path,
    root: &SourceRoot,
    embedder: &mut E,
    photos: &[Photo],
    limit: Option<usize>,
    ignore_old: bool,
) -> Result<Counts, Fail> {
    let vec_partial = dir.join(format!(".vectors.{}.tmp", std::process::id()));
    let items_partial = dir.join(format!(".items.{}.tmp", std::process::id()));
    let outcome = (|| {
        let mut vectors =
            dest::create_file(&vec_partial).map_err(|err| Fail::Message(err.to_string()))?;
        let mut items =
            dest::create_file(&items_partial).map_err(|err| Fail::Message(err.to_string()))?;
        let dim = u32::try_from(embedder.dim())
            .map_err(|_| Fail::Message("dimension is too large".into()))?;
        vectors
            .write_all(MAGIC)
            .map_err(|err| Fail::Message(err.to_string()))?;
        vectors
            .write_all(&dim.to_le_bytes())
            .map_err(|err| Fail::Message(err.to_string()))?;
        vectors
            .write_all(&0u64.to_le_bytes())
            .map_err(|err| Fail::Message(err.to_string()))?;
        let old = if ignore_old {
            None
        } else {
            open_old(dir, embedder)?
        };
        let mut buf = Vec::new();
        let mut writers = Writers {
            vectors: &mut vectors,
            items: &mut items,
            buf: &mut buf,
        };
        let counts = merge(root, embedder, photos, old, &mut writers, limit)?;
        vectors
            .seek(SeekFrom::Start(12))
            .map_err(|err| Fail::Message(err.to_string()))?;
        vectors
            .write_all(&counts.count.to_le_bytes())
            .map_err(|err| Fail::Message(err.to_string()))?;
        vectors
            .sync_all()
            .map_err(|err| Fail::Message(err.to_string()))?;
        items
            .sync_all()
            .map_err(|err| Fail::Message(err.to_string()))?;
        drop(vectors);
        drop(items);
        dest::rename(&vec_partial, &dir.join("vectors.bin"))
            .map_err(|err| Fail::Message(err.to_string()))?;
        dest::rename(&items_partial, &dir.join("items.jsonl"))
            .map_err(|err| Fail::Message(err.to_string()))?;
        let manifest = json!({
            "model_id": embedder.model_id(),
            "model_version": embedder.model_version(),
            "dim": embedder.dim(),
            "count": counts.count,
        });
        write_bytes(
            &dir.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest).map_err(|err| Fail::Message(err.to_string()))?,
        )?;
        let _ = dest::sync_dir(dir);
        Ok(counts)
    })();
    if outcome.is_err() {
        dest::remove_file_best_effort(&vec_partial);
        dest::remove_file_best_effort(&items_partial);
    }
    outcome
}

fn tally<E: Embedder>(
    dir: &Path,
    embedder: &E,
    photos: &[Photo],
    limit: Option<usize>,
) -> Result<Counts, Fail> {
    let old = open_old(dir, embedder)?;
    let mut buf = Vec::new();
    // The dry run counts files. It does not decode them and it does not write.
    merge_count(photos, old, limit, &mut buf, embedder.dim())
}

struct Writers<'a> {
    vectors: &'a mut File,
    items: &'a mut File,
    buf: &'a mut Vec<u8>,
}

fn merge<E: Embedder>(
    root: &SourceRoot,
    embedder: &mut E,
    photos: &[Photo],
    mut old: Option<OldCursor>,
    writers: &mut Writers<'_>,
    mut limit: Option<usize>,
) -> Result<Counts, Fail> {
    let mut counts = zero_counts();
    let mut index = 0;
    while index < photos.len() {
        let photo = &photos[index];
        let old_path = old
            .as_mut()
            .and_then(|cursor| cursor.peek().map(|rec| rec.path.clone()));
        match old_path {
            Some(path) if path.as_str() < photo.relative.as_str() => {
                let cursor = old
                    .as_mut()
                    .ok_or_else(|| Fail::Message("index cursor".into()))?;
                cursor.read_row(writers.buf)?;
                cursor.pop();
                counts.dropped += 1;
            }
            Some(path) if path == photo.relative => {
                let same = old
                    .as_mut()
                    .and_then(|cursor| cursor.peek())
                    .is_some_and(|rec| same_photo(rec, photo));
                let cursor = old
                    .as_mut()
                    .ok_or_else(|| Fail::Message("index cursor".into()))?;
                if same {
                    cursor.read_row(writers.buf)?;
                    writers
                        .vectors
                        .write_all(writers.buf)
                        .map_err(|err| Fail::Message(err.to_string()))?;
                    let rec = cursor.pop().ok_or(Fail::Broken)?;
                    write_record(writers.items, &rec)?;
                    counts.kept += 1;
                    counts.count += 1;
                } else if has_budget(limit) {
                    cursor.read_row(writers.buf)?;
                    cursor.pop();
                    if embed_one(root, embedder, photo, writers)? {
                        consume(&mut limit);
                        counts.embedded += 1;
                        counts.count += 1;
                    } else {
                        counts.skipped += 1;
                    }
                } else {
                    cursor.read_row(writers.buf)?;
                    cursor.pop();
                    counts.remaining += 1;
                }
                index += 1;
            }
            _ => {
                if has_budget(limit) {
                    if embed_one(root, embedder, photo, writers)? {
                        consume(&mut limit);
                        counts.embedded += 1;
                        counts.count += 1;
                    } else {
                        counts.skipped += 1;
                    }
                } else if photo.jpeg || photo.thumb.is_some() {
                    counts.remaining += 1;
                } else {
                    counts.skipped += 1;
                }
                index += 1;
            }
        }
    }
    if let Some(cursor) = old.as_mut() {
        while cursor.peek().is_some() {
            cursor.read_row(writers.buf)?;
            cursor.pop();
            counts.dropped += 1;
        }
    }
    Ok(counts)
}

fn merge_count(
    photos: &[Photo],
    mut old: Option<OldCursor>,
    mut limit: Option<usize>,
    buf: &mut Vec<u8>,
    dim: usize,
) -> Result<Counts, Fail> {
    let _ = dim;
    let mut counts = zero_counts();
    let mut index = 0;
    while index < photos.len() {
        let photo = &photos[index];
        let old_path = old
            .as_mut()
            .and_then(|cursor| cursor.peek().map(|rec| rec.path.clone()));
        match old_path {
            Some(path) if path.as_str() < photo.relative.as_str() => {
                let cursor = old
                    .as_mut()
                    .ok_or_else(|| Fail::Message("index cursor".into()))?;
                cursor.read_row(buf)?;
                cursor.pop();
                counts.dropped += 1;
            }
            Some(path) if path == photo.relative => {
                let same = old
                    .as_mut()
                    .and_then(|cursor| cursor.peek())
                    .is_some_and(|rec| same_photo(rec, photo));
                let cursor = old
                    .as_mut()
                    .ok_or_else(|| Fail::Message("index cursor".into()))?;
                cursor.read_row(buf)?;
                cursor.pop();
                if same {
                    counts.kept += 1;
                    counts.count += 1;
                } else if has_budget(limit) && (photo.jpeg || photo.thumb.is_some()) {
                    consume(&mut limit);
                    counts.embedded += 1;
                    counts.count += 1;
                } else if photo.jpeg || photo.thumb.is_some() {
                    counts.remaining += 1;
                } else {
                    counts.skipped += 1;
                }
                index += 1;
            }
            _ => {
                if has_budget(limit) && (photo.jpeg || photo.thumb.is_some()) {
                    consume(&mut limit);
                    counts.embedded += 1;
                    counts.count += 1;
                } else if photo.jpeg || photo.thumb.is_some() {
                    counts.remaining += 1;
                } else {
                    counts.skipped += 1;
                }
                index += 1;
            }
        }
    }
    if let Some(cursor) = old.as_mut() {
        while cursor.peek().is_some() {
            cursor.read_row(buf)?;
            cursor.pop();
            counts.dropped += 1;
        }
    }
    Ok(counts)
}

fn embed_one<E: Embedder>(
    root: &SourceRoot,
    embedder: &mut E,
    photo: &Photo,
    writers: &mut Writers<'_>,
) -> Result<bool, Fail> {
    let prepared = if photo.jpeg {
        read_jpeg(root, &photo.abs).or_else(|| photo.thumb.as_ref().and_then(read_thumb))
    } else {
        photo.thumb.as_ref().and_then(read_thumb)
    };
    let Some(prepared) = prepared else {
        return Ok(false);
    };
    let mut values = embedder.embed_image(&prepared.image)?;
    if values.len() != embedder.dim() {
        return Err(Fail::Message(
            "the image embedding dimension does not match this model".into(),
        ));
    }
    normalize(&mut values);
    for value in &values {
        writers
            .vectors
            .write_all(&value.to_le_bytes())
            .map_err(|err| Fail::Message(err.to_string()))?;
    }
    let record = OldRec {
        path: photo.relative.clone(),
        sha256: prepared.sha256,
        len: prepared.len,
        mtime_s: prepared.mtime_s,
        mtime_sub: prepared.mtime_sub,
        source: prepared.source.to_string(),
    };
    write_record(writers.items, &record)?;
    Ok(true)
}

struct Prepared {
    image: RgbImage,
    sha256: String,
    len: u64,
    mtime_s: u64,
    mtime_sub: u32,
    source: &'static str,
}

fn read_jpeg(root: &SourceRoot, path: &Path) -> Option<Prepared> {
    let meta = root.metadata_nofollow(path).ok()?;
    let (mtime_s, mtime_sub, _) = mtime_parts(&meta);
    let mut file = root.open_read(path).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let image = decode_jpeg(&bytes)?;
    Some(Prepared {
        image,
        sha256: hex(&Sha256::digest(&bytes)),
        len: meta.len(),
        mtime_s,
        mtime_sub,
        source: "original",
    })
}

fn read_thumb(thumb: &Thumb) -> Option<Prepared> {
    let mut file = File::open(&thumb.path).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let image = decode_jpeg(&bytes)?;
    Some(Prepared {
        image,
        sha256: hex(&Sha256::digest(&bytes)),
        len: thumb.len,
        mtime_s: thumb.mtime_s,
        mtime_sub: thumb.mtime_sub,
        source: "thumb",
    })
}

fn decode_jpeg(bytes: &[u8]) -> Option<RgbImage> {
    image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg)
        .decode()
        .ok()
        .map(|image| image.to_rgb8())
}

struct OldCursor {
    reader: BufReader<File>,
    vectors: File,
    dim: usize,
    pending: Option<OldRec>,
    done: bool,
    last: String,
}

impl OldCursor {
    fn peek(&mut self) -> Option<&OldRec> {
        if self.pending.is_none() && !self.done {
            match self.read_record() {
                Ok(Some(record)) => {
                    if !self.last.is_empty() && record.path.as_str() < self.last.as_str() {
                        self.done = true;
                        self.pending = None;
                        return None;
                    }
                    self.last = record.path.clone();
                    self.pending = Some(record);
                }
                _ => {
                    self.done = true;
                    self.pending = None;
                }
            }
        }
        self.pending.as_ref()
    }

    fn pop(&mut self) -> Option<OldRec> {
        let _ = self.peek()?;
        self.pending.take()
    }

    fn read_row(&mut self, buf: &mut Vec<u8>) -> Result<(), Fail> {
        let bytes = self.dim.checked_mul(4).ok_or(Fail::Broken)?;
        buf.resize(bytes, 0);
        self.vectors.read_exact(buf).map_err(|_| Fail::Broken)?;
        Ok(())
    }

    fn read_record(&mut self) -> Result<Option<OldRec>, Fail> {
        let mut line = String::new();
        let read = self.reader.read_line(&mut line).map_err(|_| Fail::Broken)?;
        if read == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\n', '\r']);
        if line.is_empty() {
            return self.read_record();
        }
        parse_record(line).map(Some).ok_or(Fail::Broken)
    }
}

fn open_old<E: Embedder>(dir: &Path, embedder: &E) -> Result<Option<OldCursor>, Fail> {
    let Some(manifest) = load_manifest(dir).map_err(Fail::Message)? else {
        return Ok(None);
    };
    if manifest.model_id != embedder.model_id()
        || manifest.model_version != embedder.model_version()
        || manifest.dim != embedder.dim()
    {
        return Ok(None);
    }
    let mut vectors = match File::open(dir.join("vectors.bin")) {
        Ok(file) => file,
        Err(_) => return Ok(None),
    };
    let (dim, count) = match read_header(&mut vectors) {
        Ok(header) => header,
        Err(_) => return Ok(None),
    };
    if dim != embedder.dim() || count != manifest.count {
        return Ok(None);
    }
    let items = match File::open(dir.join("items.jsonl")) {
        Ok(file) => file,
        Err(_) => return Ok(None),
    };
    Ok(Some(OldCursor {
        reader: BufReader::new(items),
        vectors,
        dim,
        pending: None,
        done: false,
        last: String::new(),
    }))
}

fn same_photo(old: &OldRec, photo: &Photo) -> bool {
    if photo.jpeg {
        return old.source == "original"
            && old.len == photo.len
            && old.mtime_s == photo.mtime_s
            && old.mtime_sub == photo.mtime_sub;
    }
    let Some(thumb) = &photo.thumb else {
        return false;
    };
    old.source == "thumb"
        && old.len == thumb.len
        && old.mtime_s == thumb.mtime_s
        && old.mtime_sub == thumb.mtime_sub
}

fn list_images(
    root: &SourceRoot,
    dir: &Path,
    prefix: &str,
    out: &mut Vec<Photo>,
) -> Result<(), String> {
    let entries = root.read_dir(dir).map_err(|err| err.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let path = dir.join(name);
        let relative = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        if crate::library_file::relative_rejected(&relative) {
            continue;
        }
        let meta = match root.metadata_nofollow(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.is_dir() {
            list_images(root, &path, &relative, out)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let (mtime_s, mtime_sub, nanos) = mtime_parts(&meta);
        let jpeg = ext == "jpg" || ext == "jpeg";
        let thumb = if jpeg {
            None
        } else {
            thumb_for(root, &relative, meta.len(), nanos)
        };
        out.push(Photo {
            relative,
            abs: path,
            len: meta.len(),
            mtime_s,
            mtime_sub,
            jpeg,
            thumb,
        });
    }
    Ok(())
}

fn thumb_for(root: &SourceRoot, relative: &str, len: u64, nanos: u128) -> Option<Thumb> {
    let dir = crate::thumbnail::default_thumbnail_dir()?;
    let key = hex(&Sha256::digest(
        format!(
            "{}\0{relative}\0{len}\0{nanos}\0{}",
            root.canonical().display(),
            crate::thumbnail::DEFAULT_EDGE
        )
        .as_bytes(),
    ));
    let path = dir.join(&key[..2]).join(format!("{key}.jpg"));
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let (mtime_s, mtime_sub, _) = mtime_parts(&meta);
    Some(Thumb {
        path,
        len: meta.len(),
        mtime_s,
        mtime_sub,
    })
}

fn rank_paths(
    dir: &Path,
    query: &[f32],
    limit: Option<usize>,
    threshold: Option<f32>,
) -> Result<Vec<(String, f32)>, String> {
    let mut vectors = File::open(dir.join("vectors.bin")).map_err(|err| err.to_string())?;
    let (dim, count) = read_header(&mut vectors)?;
    if query.len() != dim {
        return Err("the query dimension does not match the visual index".to_string());
    }
    let selected = select_rows(&mut vectors, dim, count, query, limit, threshold)?;
    let mut wanted: HashMap<u64, f32> = selected.into_iter().collect();
    let file = File::open(dir.join("items.jsonl")).map_err(|err| err.to_string())?;
    let mut found = Vec::with_capacity(wanted.len());
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|err| err.to_string())?;
        let row = index as u64;
        let Some(score) = wanted.remove(&row) else {
            continue;
        };
        let record = parse_record(&line)
            .ok_or_else(|| "a visual index row could not be read".to_string())?;
        found.push((record.path, score));
        if wanted.is_empty() {
            break;
        }
    }
    if !wanted.is_empty() {
        return Err(
            "the visual index does not match its manifest. Run albumen semantic index to build it again."
                .to_string(),
        );
    }
    found.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.cmp(&right.0))
    });
    Ok(found)
}

fn select_rows(
    file: &mut File,
    dim: usize,
    count: u64,
    query: &[f32],
    limit: Option<usize>,
    threshold: Option<f32>,
) -> Result<Vec<(u64, f32)>, String> {
    if let Some(0) = limit {
        return Ok(Vec::new());
    }
    let mut raw = vec![0u8; BLOCK_ROWS * dim * 4];
    let mut scores = vec![0f32; BLOCK_ROWS * dim];
    let mut heap = BinaryHeap::new();
    let mut all = Vec::new();
    let mut row = 0u64;
    while row < count {
        let take = ((count - row) as usize).min(BLOCK_ROWS);
        let bytes = take * dim * 4;
        file.read_exact(&mut raw[..bytes]).map_err(|_| {
            "the visual index ended early. Run albumen semantic index to build it again."
                .to_string()
        })?;
        for (index, slot) in scores.iter_mut().take(take * dim).enumerate() {
            let start = index * 4;
            let mut encoded = [0u8; 4];
            encoded.copy_from_slice(&raw[start..start + 4]);
            *slot = f32::from_le_bytes(encoded);
        }
        for offset in 0..take {
            let start = offset * dim;
            let score = dot(&scores[start..start + dim], query);
            let index = row + offset as u64;
            if let Some(limit) = limit {
                consider(&mut heap, limit, index, score, threshold);
            } else if threshold.is_none_or(|floor| score >= floor) && score.is_finite() {
                all.push((index, score));
            }
        }
        row += take as u64;
    }
    if limit.is_some() {
        Ok(finish_heap(heap))
    } else {
        all.sort_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(&right.0)));
        Ok(all)
    }
}

fn rank_range(
    vectors: &[f32],
    dim: usize,
    query: &[f32],
    limit: usize,
    rows: std::ops::Range<usize>,
) -> Vec<(u64, f32)> {
    let mut heap = BinaryHeap::new();
    for row in rows {
        let start = row * dim;
        let score = dot(&vectors[start..start + dim], query);
        consider(&mut heap, limit, row as u64, score, None);
    }
    finish_heap(heap)
}

fn consider(
    heap: &mut BinaryHeap<Slot>,
    limit: usize,
    index: u64,
    score: f32,
    threshold: Option<f32>,
) {
    if limit == 0 || !score.is_finite() {
        return;
    }
    if let Some(floor) = threshold {
        if score < floor {
            return;
        }
    }
    let slot = Slot { score, index };
    if heap.len() < limit {
        heap.push(slot);
        return;
    }
    if let Some(worst) = heap.peek() {
        if slot < *worst {
            heap.pop();
            heap.push(slot);
        }
    }
}

fn finish_heap(heap: BinaryHeap<Slot>) -> Vec<(u64, f32)> {
    let mut slots = heap.into_vec();
    slots.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.index.cmp(&right.index))
    });
    slots
        .into_iter()
        .map(|slot| (slot.index, slot.score))
        .collect()
}

#[derive(Clone, Copy)]
struct Slot {
    score: f32,
    index: u64,
}

impl PartialEq for Slot {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.score.to_bits() == other.score.to_bits()
    }
}

impl Eq for Slot {}

impl PartialOrd for Slot {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Slot {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.index.cmp(&other.index))
    }
}

fn dot(left: &[f32], right: &[f32]) -> f32 {
    let mut sum = 0.0f32;
    let mut index = 0;
    let end = left.len().min(right.len());
    while index + 8 <= end {
        sum += left[index] * right[index]
            + left[index + 1] * right[index + 1]
            + left[index + 2] * right[index + 2]
            + left[index + 3] * right[index + 3]
            + left[index + 4] * right[index + 4]
            + left[index + 5] * right[index + 5]
            + left[index + 6] * right[index + 6]
            + left[index + 7] * right[index + 7];
        index += 8;
    }
    while index < end {
        sum += left[index] * right[index];
        index += 1;
    }
    sum
}

fn normalize(values: &mut [f32]) {
    let mut sum = 0.0f32;
    for value in values.iter() {
        sum += value * value;
    }
    let norm = sum.sqrt();
    if norm > 0.0 {
        for value in values.iter_mut() {
            *value /= norm;
        }
    }
}

fn read_header(file: &mut File) -> Result<(usize, u64), String> {
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic)
        .map_err(|_| "the visual index could not be read".to_string())?;
    if &magic != MAGIC {
        return Err(
            "the visual index could not be read. Run albumen semantic index to build it again."
                .to_string(),
        );
    }
    let mut dim_bytes = [0u8; 4];
    let mut count_bytes = [0u8; 8];
    file.read_exact(&mut dim_bytes)
        .map_err(|_| "the visual index could not be read".to_string())?;
    file.read_exact(&mut count_bytes)
        .map_err(|_| "the visual index could not be read".to_string())?;
    let dim = u32::from_le_bytes(dim_bytes) as usize;
    let count = u64::from_le_bytes(count_bytes);
    if dim == 0 {
        return Err("the visual index dimension is empty".to_string());
    }
    Ok((dim, count))
}

fn load_manifest(dir: &Path) -> Result<Option<Manifest>, String> {
    let path = dir.join("manifest.json");
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| "the visual index manifest needs JSON".to_string())?;
    let dim = value
        .get("dim")
        .and_then(Value::as_u64)
        .ok_or_else(|| "the visual index manifest needs a dimension".to_string())?;
    let count = value.get("count").and_then(Value::as_u64).unwrap_or(0);
    Ok(Some(Manifest {
        model_id: value
            .get("model_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        model_version: value
            .get("model_version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        dim: dim as usize,
        count,
    }))
}

fn parse_record(line: &str) -> Option<OldRec> {
    let value: Value = serde_json::from_str(line).ok()?;
    Some(OldRec {
        path: value.get("path")?.as_str()?.to_string(),
        sha256: value.get("sha256")?.as_str()?.to_string(),
        len: value.get("len")?.as_u64()?,
        mtime_s: value.get("mtime_s")?.as_u64()?,
        mtime_sub: u32::try_from(value.get("mtime_sub")?.as_u64()?).ok()?,
        source: value.get("source")?.as_str()?.to_string(),
    })
}

fn write_record(file: &mut File, record: &OldRec) -> Result<(), Fail> {
    let line = json!({
        "path": record.path,
        "sha256": record.sha256,
        "len": record.len,
        "mtime_s": record.mtime_s,
        "mtime_sub": record.mtime_sub,
        "source": record.source,
    });
    let text = serde_json::to_string(&line).map_err(|err| Fail::Message(err.to_string()))?;
    file.write_all(text.as_bytes())
        .map_err(|err| Fail::Message(err.to_string()))?;
    file.write_all(b"\n")
        .map_err(|err| Fail::Message(err.to_string()))?;
    Ok(())
}

fn remember_text<E: Embedder>(dir: &Path, embedder: &E, text: &str, vector: &[f32]) {
    let path = dir.join("texts.json");
    let mut root = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_else(|| json!({}));
    if root.get("model_id").and_then(Value::as_str) != Some(embedder.model_id())
        || root.get("model_version").and_then(Value::as_str) != Some(embedder.model_version())
    {
        root = json!({
            "model_id": embedder.model_id(),
            "model_version": embedder.model_version(),
            "vectors": {},
        });
    }
    if let Some(map) = root
        .as_object_mut()
        .and_then(|object| object.get_mut("vectors"))
        .and_then(Value::as_object_mut)
    {
        map.insert(text.to_string(), json!(vector.to_vec()));
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&root) {
        let _ = write_bytes(&path, &bytes);
    }
}

fn read_text<E: Embedder>(dir: &Path, embedder: &E, text: &str) -> Option<Vec<f32>> {
    let value: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("texts.json")).ok()?).ok()?;
    if value.get("model_id").and_then(Value::as_str) != Some(embedder.model_id()) {
        return None;
    }
    if value.get("model_version").and_then(Value::as_str) != Some(embedder.model_version()) {
        return None;
    }
    let row = value.get("vectors")?.get(text)?.as_array()?;
    let mut values = Vec::with_capacity(row.len());
    for item in row {
        values.push(item.as_f64()? as f32);
    }
    if values.len() == embedder.dim() {
        Some(values)
    } else {
        None
    }
}

fn report<E: Embedder>(embedder: &E, counts: &Counts, dry_run: bool) -> Value {
    json!({
        "model_id": embedder.model_id(),
        "model_version": embedder.model_version(),
        "dim": embedder.dim(),
        "acceleration": embedder.acceleration(),
        "embedded": counts.embedded,
        "kept": counts.kept,
        "skipped": counts.skipped,
        "remaining": counts.remaining,
        "dropped": counts.dropped,
        "count": counts.count,
        "dry_run": dry_run,
        "applied": !dry_run,
    })
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), Fail> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|err| Fail::Message(err.to_string()))?;
        }
    }
    let partial = path.with_extension(format!("partial-{}", std::process::id()));
    let write = (|| -> Result<(), Fail> {
        let mut file = dest::create_file(&partial).map_err(|err| Fail::Message(err.to_string()))?;
        file.write_all(bytes)
            .map_err(|err| Fail::Message(err.to_string()))?;
        file.sync_all()
            .map_err(|err| Fail::Message(err.to_string()))?;
        drop(file);
        dest::rename(&partial, path).map_err(|err| Fail::Message(err.to_string()))?;
        Ok(())
    })();
    if write.is_err() {
        dest::remove_file_best_effort(&partial);
    }
    write
}

fn refuse_home(library: &Path, home: &Path) -> Result<(), String> {
    let lib = crate::library_scan::library_identity(library);
    let data = crate::library_scan::library_identity(home);
    if data == lib || data.starts_with(&format!("{lib}/")) || data.starts_with(&format!("{lib}\\"))
    {
        return Err(
            "Albumen keeps the visual index in its data folder, outside the photo folder"
                .to_string(),
        );
    }
    Ok(())
}

fn check_query(text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("a visual query needs text".to_string());
    }
    let limit = query_limit();
    if trimmed.chars().count() > limit {
        return Err(format!(
            "a visual query is at most {limit} characters. ALBUMEN_SEMANTIC_QUERY_CHARS raises that bound."
        ));
    }
    Ok(trimmed.to_string())
}

fn query_limit() -> usize {
    std::env::var("ALBUMEN_SEMANTIC_QUERY_CHARS")
        .ok()
        .and_then(|text| text.parse().ok())
        .filter(|value| *value >= 1)
        .unwrap_or(2_000)
}

pub fn parse_threshold(text: &str) -> Result<f32, String> {
    let value: f32 = text
        .trim()
        .parse()
        .map_err(|_| "a visual query needs a threshold from 0 to 1".to_string())?;
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err("a visual query needs a threshold from 0 to 1".to_string());
    }
    Ok(value)
}

fn has_budget(limit: Option<usize>) -> bool {
    !matches!(limit, Some(0))
}

fn consume(limit: &mut Option<usize>) {
    if let Some(value) = limit {
        *value = value.saturating_sub(1);
    }
}

fn zero_counts() -> Counts {
    Counts {
        embedded: 0,
        kept: 0,
        skipped: 0,
        remaining: 0,
        dropped: 0,
        count: 0,
    }
}

fn fail_message(err: Fail) -> String {
    match err {
        Fail::Broken => {
            "the visual index could not be read. Run albumen semantic index to build it again."
                .to_string()
        }
        Fail::Message(message) => message,
    }
}

fn mtime_parts(meta: &fs::Metadata) -> (u64, u32, u128) {
    let Some(modified) = meta.modified().ok() else {
        return (0, 0, 0);
    };
    let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH) else {
        return (0, 0, 0);
    };
    (
        duration.as_secs(),
        duration.subsec_nanos(),
        duration.as_nanos(),
    )
}

fn file_meta(path: &Path) -> (u64, Option<SystemTime>) {
    match fs::metadata(path) {
        Ok(meta) => (meta.len(), meta.modified().ok()),
        Err(_) => (0, None),
    }
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|err| err.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buf).map_err(|err| err.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb, RgbImage};

    fn jpeg(path: &Path, color: [u8; 3]) {
        let image = RgbImage::from_pixel(16, 16, Rgb(color));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Jpeg)
            .unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn red_text_is_closer_to_a_red_image_than_blue_text() {
        let mut embedder = FakeEmbedder::new();
        let red = RgbImage::from_pixel(8, 8, Rgb([220, 10, 10]));
        let image = embedder.embed_image(&red).unwrap();
        let red_text = embedder.embed_text("red").unwrap();
        let blue_text = embedder.embed_text("blue").unwrap();
        assert!(dot(&image, &red_text) > dot(&image, &blue_text));
        assert!(dot(&image, &red_text) > 0.5);
    }

    #[test]
    fn index_is_incremental_and_stays_outside_the_library() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("library");
        let home = root.path().join("home");
        fs::create_dir(&library).unwrap();
        fs::create_dir(&home).unwrap();
        jpeg(&library.join("red.jpg"), [220, 10, 10]);
        jpeg(&library.join("blue.jpg"), [10, 10, 220]);
        let before = fs::read(library.join("red.jpg")).unwrap();
        let mut embedder = FakeEmbedder::new();
        let refused = index_with(
            library.as_path(),
            library.as_path(),
            &mut embedder,
            None,
            true,
        );
        assert!(refused.unwrap_err().contains("data folder"));
        let first = index_with(&library, &home, &mut embedder, None, true).unwrap();
        assert_eq!(first["embedded"], 2);
        assert_eq!(first["count"], 2);
        assert!(cache_dir(&home, &library).starts_with(&home));
        assert_eq!(fs::read(library.join("red.jpg")).unwrap(), before);
        let again = index_with(&library, &home, &mut embedder, None, true).unwrap();
        assert_eq!(again["embedded"], 0);
        assert_eq!(again["kept"], 2);
        jpeg(&library.join("red.jpg"), [10, 220, 10]);
        // Two writes in one second can share an mtime. The index treats that
        // as the same photo, so this check moves the clock forward.
        fs::File::options()
            .write(true)
            .open(library.join("red.jpg"))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000))
            .unwrap();
        let changed = index_with(&library, &home, &mut embedder, None, true).unwrap();
        assert_eq!(changed["embedded"], 1);
        assert_eq!(changed["kept"], 1);
        let found = search_with(&library, &home, &mut embedder, "blue", 5, None).unwrap();
        assert_eq!(found["matches"][0]["path"], "blue.jpg");
        fs::remove_dir_all(cache_dir(&home, &library)).unwrap();
        let rebuilt = index_with(&library, &home, &mut embedder, None, true).unwrap();
        assert_eq!(rebuilt["embedded"], 2);
        assert!(fs::read(library.join("blue.jpg")).is_ok());
    }

    #[test]
    fn a_limited_index_resumes() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("library");
        let home = root.path().join("home");
        fs::create_dir(&library).unwrap();
        jpeg(&library.join("a.jpg"), [220, 10, 10]);
        jpeg(&library.join("b.jpg"), [10, 10, 220]);
        let mut embedder = FakeEmbedder::new();
        let first = index_with(&library, &home, &mut embedder, Some(1), true).unwrap();
        assert_eq!(first["count"], 1);
        assert_eq!(first["remaining"], 1);
        let second = index_with(&library, &home, &mut embedder, Some(1), true).unwrap();
        assert_eq!(second["embedded"], 1);
        assert_eq!(second["kept"], 1);
        assert_eq!(second["count"], 2);
        assert_eq!(second["remaining"], 0);
    }

    #[test]
    fn pinned_bytes_need_consent_and_match_the_hash() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"bar";
        let sha = Box::leak(hex(&Sha256::digest(bytes)).into_boxed_str());
        let model = PinnedFile {
            file_name: "tiny.bin",
            sha256: sha,
            url: "https://example.invalid/tiny.bin",
            bytes: 3,
        };
        let err = ensure_pinned(dir.path(), &model, false, &|_| Ok(bytes.to_vec())).unwrap_err();
        assert!(err.contains("download"));
        let err = ensure_pinned(dir.path(), &model, true, &|_| Ok(b"nope".to_vec())).unwrap_err();
        assert!(err.contains("bytes") || err.contains("SHA-256"));
        let path = ensure_pinned(dir.path(), &model, true, &|url| {
            assert_eq!(url, model.url);
            Ok(bytes.to_vec())
        })
        .unwrap();
        assert!(path.starts_with(dir.path()));
        let again = ensure_pinned(dir.path(), &model, false, &|_| panic!("fetched twice")).unwrap();
        assert_eq!(again, path);
    }

    #[test]
    fn flat_search_ranks_the_nearest_rows() {
        let dim = 4;
        let mut vectors = vec![0f32; 8 * dim];
        for row in 0..8 {
            vectors[row * dim + (row % dim)] = 1.0;
        }
        let query = [1.0, 0.0, 0.0, 0.0];
        let hits = search_flat(&vectors, dim, &query, 3);
        assert_eq!(
            hits.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![0, 4, 1]
        );
        // Row 0 and row 4 score 1. Row 1 scores 0. The third hit is the next
        // index after the two perfect matches, which is row 1 only if its
        // score beats later zeros. All remaining scores are 0, so the smaller
        // index wins: row 1.
        assert_eq!(hits[0].1, 1.0);
    }

    #[test]
    fn search_of_300k_synthetic_vectors_is_ordered() {
        let report = bench_search(300_000, 512, 10).unwrap();
        assert_eq!(report.best_index, 0);
        assert_eq!(report.best_score, 1.0);
        if !cfg!(debug_assertions) {
            assert!(
                report.millis < 200.0,
                "300k search took {} ms",
                report.millis
            );
        }
    }

    #[test]
    fn a_group_keeps_scores_at_or_above_the_threshold() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("library");
        let home = root.path().join("home");
        fs::create_dir(&library).unwrap();
        jpeg(&library.join("red.jpg"), [220, 10, 10]);
        jpeg(&library.join("blue.jpg"), [10, 10, 220]);
        let mut embedder = FakeEmbedder::new();
        index_with(&library, &home, &mut embedder, None, true).unwrap();
        let groups = groups_at(
            &library,
            &home,
            &[("red".into(), "0.5".into()), ("blue".into(), "0.5".into())],
        );
        assert_eq!(groups[0].paths, vec!["red.jpg".to_string()]);
        assert_eq!(groups[1].paths, vec!["blue.jpg".to_string()]);
    }
}
