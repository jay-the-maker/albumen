// SPDX-License-Identifier: Apache-2.0

//! Read-only face-candidate export.
//!
//! Each photo root is opened with [`SourceRoot`] and is never written.
//! Embeddings and the pinned YuNet and SFace files live in the data folder.
//! `--out` receives `faces.csv` and up to five JPEG crops per cluster.
//! The CSV `name` column is blank. Embeddings are not written there.
//!
//! Capture year is EXIF `DateTimeOriginal` (tag `0x9003`). A file without
//! that tag is `undated`. File mtime is not a capture time.
//!
//! Clustering is average linkage (UPGMA) inside one year. Two clusters merge
//! only when the mean cosine of every face in one with every face in the
//! other is at least [`SFACE_COSINE_THRESHOLD`] (0.363). That is the pairwise
//! match score in opencv_zoo `models/face_recognition_sface/sface.py` at
//! commit `48b10fa`. Using it as the average keeps a single bridging face
//! from chaining two groups whose own similarity is below the match score.
//! Cluster ids look like `2022-c001`. There is no cap on how many faces a
//! year can hold; the working set is that year's embeddings.
//!
//! JPEG and PNG are decoded on every platform. On macOS, HEIC, CR3, and DNG
//! stills are decoded with ImageIO. Elsewhere each of those formats is
//! counted and skipped. Video is not decoded. A crop is cut from that same
//! oriented decode and written as JPEG under `--out/crops`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use albumen_ingest::{dest, sha256_hex, SourceRoot};
use image::{DynamicImage, RgbImage};
use serde_json::{json, Value};

use super::{PinnedModel, SFACE, YUNET, YUNET_SHA256};

#[cfg(target_os = "macos")]
#[path = "imageio_macos.rs"]
mod imageio;

#[cfg(target_os = "macos")]
pub use imageio::{encode_heic_fixture, encode_tiff_fixture};

/// Pairwise cosine match score from opencv_zoo SFace at the pinned commit.
///
/// Average linkage merges two clusters only when their mean cross-pair
/// cosine is at least this score.
pub const SFACE_COSINE_THRESHOLD: f32 = 0.363;

/// CSV written to `--out`. The `name` column is always empty.
pub const CSV_HEADER: &str =
    "sha256,path,year,bbox_x,bbox_y,bbox_w,bbox_h,cluster_id,confidence,name";

/// At most this many crops are written for one cluster.
/// A shorter cluster keeps every face it has.
pub const REPRESENTATIVE_MAX: usize = 5;

const EMBEDDINGS_FILE: &str = "embeddings.json";

/// One detected face. Coordinates are pixels of the oriented image.
#[derive(Clone, Debug)]
pub struct FaceHit {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub confidence: f32,
    pub embedding: Vec<f32>,
}

/// Detector and embedder. Tests supply a stand-in. The ONNX build uses YuNet and SFace.
pub trait FaceEncoder {
    fn encode(&mut self, image: &RgbImage) -> Result<Vec<FaceHit>, String>;
}

/// Where an export reads and where it writes.
pub struct Request<'a> {
    pub roots: &'a [PathBuf],
    pub out: &'a Path,
    pub data_dir: &'a Path,
    /// Recorded in the embeddings file. The CSV does not include it.
    pub model_id: &'a str,
}

/// What one export wrote. Photo roots are not in this list.
#[derive(Debug)]
pub struct Report {
    pub stills: u64,
    pub faces: u64,
    pub clusters: u64,
    pub skipped_video: u64,
    pub skipped_heic: u64,
    pub skipped_cr3: u64,
    pub skipped_dng: u64,
    pub skipped_other: u64,
    pub cached: u64,
    pub encoded: u64,
    pub threshold: f32,
    pub csv: PathBuf,
    pub crops: PathBuf,
    pub embeddings: PathBuf,
}

#[derive(Clone)]
struct StoredHit {
    index: usize,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    confidence: f32,
    embedding: Vec<f32>,
    year: String,
}

#[derive(Clone)]
struct FaceRecord {
    sha256: String,
    path: String,
    root_index: usize,
    relative: String,
    year: String,
    index: usize,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    confidence: f32,
    embedding: Vec<f32>,
    cluster: String,
    cluster_ord: usize,
}

struct StillMeta {
    orientation: u16,
    year: Option<String>,
}

#[derive(Default)]
struct Counts {
    stills: u64,
    skipped_video: u64,
    skipped_heic: u64,
    skipped_cr3: u64,
    skipped_dng: u64,
    skipped_other: u64,
    cached: u64,
    encoded: u64,
}

#[derive(Clone, Copy)]
enum MediaKind {
    Jpeg,
    Png,
    Heic,
    Cr3,
    Dng,
    Video,
    OtherStill,
    Ignore,
}

/// Refuse `--out` and the data folder when they resolve inside a photo root.
pub fn refuse_outputs(roots: &[PathBuf], out: &Path, data_dir: &Path) -> Result<(), String> {
    if roots.is_empty() {
        return Err("faces export needs at least one --root".to_string());
    }
    let csv = out.join("faces.csv");
    let crops = out.join("crops");
    let embeddings = embeddings_path(data_dir);
    for root_path in roots {
        let root = SourceRoot::open(root_path).map_err(|err| err.to_string())?;
        root.refuse_destinations(&[out, data_dir, &csv, &crops, &embeddings])
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// Download a missing pinned model, or accept a file that already matches.
///
/// A file that does not match the pinned SHA-256 is left in place and the
/// call returns before any session is built. `fetch` is the only network
/// step, and it runs only when the file is absent and `consent` is true.
pub fn prepare_pinned_models(
    dir: &Path,
    consent: bool,
    fetch: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    log: &mut dyn FnMut(&str),
) -> Result<(PathBuf, PathBuf), String> {
    let yunet = prepare_one(dir, &YUNET, consent, fetch, log)?;
    let sface = prepare_one(dir, &SFACE, consent, fetch, log)?;
    Ok((yunet, sface))
}

fn prepare_one(
    dir: &Path,
    model: &PinnedModel,
    consent: bool,
    fetch: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    log: &mut dyn FnMut(&str),
) -> Result<PathBuf, String> {
    let dest = dir.join(model.file_name);
    if dest.is_file() {
        log(&format!("checking {}", model.file_name));
    } else {
        log(&format!(
            "downloading {} from {}",
            model.file_name, model.url
        ));
    }
    let path = super::ensure_model(dir, model, consent, fetch)?;
    verify_model_file(&path, model.sha256)?;
    log(&format!(
        "{} SHA-256 matches {}",
        model.file_name, model.sha256
    ));
    Ok(path)
}

/// Hash `path` and refuse when it is not the pinned SHA-256.
///
/// Callers run this immediately before a model is loaded. A mismatch
/// returns and does not open a session.
pub fn verify_model_file(path: &Path, expected_sha256: &str) -> Result<(), String> {
    let got = sha256_hex(path).map_err(|err| err.to_string())?;
    if got != expected_sha256 {
        return Err(format!(
            "model {} SHA-256 {got} does not match the pinned {expected_sha256}",
            path.display()
        ));
    }
    Ok(())
}

/// Walk the roots, cluster faces, and write the CSV, crops, and embeddings.
pub fn export_with(
    request: &Request<'_>,
    encoder: &mut dyn FaceEncoder,
    log: &mut dyn FnMut(&str),
) -> Result<Report, String> {
    refuse_outputs(request.roots, request.out, request.data_dir)?;
    let mut cache = load_cache(request.data_dir, request.model_id, log);
    let mut opened = Vec::new();
    let mut seen_roots = BTreeSet::new();
    for path in request.roots {
        let root = SourceRoot::open(path).map_err(|err| err.to_string())?;
        if !seen_roots.insert(root.canonical().to_path_buf()) {
            log(&format!(
                "skipping repeated root {}",
                root.canonical().display()
            ));
            continue;
        }
        opened.push(root);
    }
    let labels = root_labels(&opened);
    let mut faces = Vec::new();
    let mut counts = Counts::default();
    for (root_index, root) in opened.iter().enumerate() {
        let mut relatives = Vec::new();
        root.walk(None, &mut |relative| {
            relatives.push(relative.to_string());
            true
        })
        .map_err(|err| err.to_string())?;
        for relative in relatives {
            read_one(
                &mut ReadCtx {
                    root,
                    root_index,
                    labels: &labels,
                    cache: &mut cache,
                    encoder,
                    faces: &mut faces,
                    counts: &mut counts,
                    log,
                },
                &relative,
            )?;
        }
    }
    assign_clusters(&mut faces);
    log_skip_counts(&counts, log);
    let csv = request.out.join("faces.csv");
    let crops = request.out.join("crops");
    let embeddings = embeddings_path(request.data_dir);
    write_csv(&csv, &faces)?;
    write_embeddings(&embeddings, request.model_id, &faces)?;
    write_crops(&opened, &crops, &faces, CropMode::Replace, log)?;
    let clusters = faces
        .iter()
        .map(|face| face.cluster.as_str())
        .collect::<BTreeSet<_>>()
        .len() as u64;
    Ok(Report {
        stills: counts.stills,
        faces: faces.len() as u64,
        clusters,
        skipped_video: counts.skipped_video,
        skipped_heic: counts.skipped_heic,
        skipped_cr3: counts.skipped_cr3,
        skipped_dng: counts.skipped_dng,
        skipped_other: counts.skipped_other,
        cached: counts.cached,
        encoded: counts.encoded,
        threshold: SFACE_COSINE_THRESHOLD,
        csv,
        crops,
        embeddings,
    })
}

struct ReadCtx<'a> {
    root: &'a SourceRoot,
    root_index: usize,
    labels: &'a [String],
    cache: &'a mut HashMap<String, Vec<StoredHit>>,
    encoder: &'a mut dyn FaceEncoder,
    faces: &'a mut Vec<FaceRecord>,
    counts: &'a mut Counts,
    log: &'a mut dyn FnMut(&str),
}

fn read_one(ctx: &mut ReadCtx<'_>, relative: &str) -> Result<(), String> {
    let display = display_path(ctx.labels, ctx.root_index, relative);
    let kind = classify(relative);
    match kind {
        MediaKind::Ignore => return Ok(()),
        MediaKind::Video => {
            ctx.counts.skipped_video += 1;
            (ctx.log)(&format!(
                "skipping {display}: video is not read for still-image face candidates"
            ));
            return Ok(());
        }
        MediaKind::OtherStill => {
            ctx.counts.skipped_other += 1;
            (ctx.log)(&format!(
                "skipping {display}: this export reads JPEG and PNG"
            ));
            return Ok(());
        }
        MediaKind::Heic | MediaKind::Cr3 | MediaKind::Dng => {
            if !imageio_stills() {
                note_raw_skip(ctx, kind);
                return Ok(());
            }
        }
        MediaKind::Jpeg | MediaKind::Png => {}
    }
    let bytes = match read_root_file(ctx.root, relative) {
        Ok(bytes) => bytes,
        Err(err) => {
            note_decode_failure(ctx, kind, &display, &err);
            return Ok(());
        }
    };
    let sha = sha256_hex_bytes(&bytes);
    let (hits, cached, year) = if let Some(found) = ctx.cache.get(&sha) {
        ctx.counts.cached += 1;
        let year = found
            .first()
            .map(|hit| hit.year.clone())
            .unwrap_or_else(|| "undated".to_string());
        (found.clone(), true, year)
    } else {
        let decoded = match decode_kind(&bytes, kind) {
            Ok(decoded) => decoded,
            Err(err) => {
                note_decode_failure(ctx, kind, &display, &err);
                return Ok(());
            }
        };
        let year = decoded.year.clone();
        let encoded = match ctx.encoder.encode(&decoded.image) {
            Ok(encoded) => encoded,
            Err(err) => {
                note_decode_failure(ctx, kind, &display, &err);
                return Ok(());
            }
        };
        ctx.counts.encoded += 1;
        let mut stored = store_hits(&decoded.image, encoded);
        for hit in &mut stored {
            hit.year.clone_from(&year);
        }
        ctx.cache.insert(sha.clone(), stored.clone());
        (stored, false, year)
    };
    ctx.counts.stills += 1;
    if cached {
        (ctx.log)(&format!(
            "read {display} year={year} faces={} cached",
            hits.len()
        ));
    } else {
        (ctx.log)(&format!("read {display} year={year} faces={}", hits.len()));
    }
    for hit in hits {
        if hit.w == 0 || hit.h == 0 || hit.embedding.is_empty() {
            continue;
        }
        ctx.faces.push(FaceRecord {
            sha256: sha.clone(),
            path: display.clone(),
            root_index: ctx.root_index,
            relative: relative.to_string(),
            year: year.clone(),
            index: hit.index,
            x: hit.x,
            y: hit.y,
            w: hit.w,
            h: hit.h,
            confidence: hit.confidence,
            embedding: hit.embedding,
            cluster: String::new(),
            cluster_ord: 0,
        });
    }
    Ok(())
}

fn store_hits(image: &RgbImage, mut hits: Vec<FaceHit>) -> Vec<StoredHit> {
    let (width, height) = image.dimensions();
    hits.sort_by(|left, right| {
        right
            .confidence
            .total_cmp(&left.confidence)
            .then(left.y.total_cmp(&right.y))
            .then(left.x.total_cmp(&right.x))
    });
    let mut stored = Vec::new();
    for (index, hit) in hits.into_iter().enumerate() {
        if !hit.confidence.is_finite()
            || hit.embedding.is_empty()
            || hit.embedding.iter().any(|value| !value.is_finite())
        {
            continue;
        }
        let Some((x, y, w, h)) = clamp_box(hit.x, hit.y, hit.w, hit.h, width, height) else {
            continue;
        };
        stored.push(StoredHit {
            index,
            x,
            y,
            w,
            h,
            confidence: hit.confidence,
            embedding: hit.embedding,
            year: String::new(),
        });
    }
    stored
}

fn clamp_box(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    width: u32,
    height: u32,
) -> Option<(u32, u32, u32, u32)> {
    if width == 0
        || height == 0
        || !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
    {
        return None;
    }
    let x = x.round().max(0.0) as u32;
    let y = y.round().max(0.0) as u32;
    let w = w.round().max(1.0) as u32;
    let h = h.round().max(1.0) as u32;
    if x >= width || y >= height {
        return None;
    }
    let w = w.min(width - x);
    let h = h.min(height - y);
    if w == 0 || h == 0 {
        None
    } else {
        Some((x, y, w, h))
    }
}

fn assign_clusters(faces: &mut [FaceRecord]) {
    let mut by_year: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, face) in faces.iter().enumerate() {
        by_year.entry(face.year.clone()).or_default().push(index);
    }
    for (year, indexes) in by_year {
        let mut ordered = average_linkage(faces, &indexes);
        ordered.sort_by_key(|group| member_key(faces, group));
        for (ord, group) in ordered.iter().enumerate() {
            let id = format!("{year}-c{:03}", ord + 1);
            for &index in group {
                faces[index].cluster = id.clone();
                faces[index].cluster_ord = ord + 1;
            }
        }
    }
}

/// Average linkage within one year.
///
/// The nearest-neighbor chain finds the same merges as greedy UPGMA. A merge
/// happens only when the mean cross-pair cosine is at least
/// [`SFACE_COSINE_THRESHOLD`]. Ties use the smaller cluster key so the same
/// embeddings always produce the same groups.
fn average_linkage(faces: &[FaceRecord], indexes: &[usize]) -> Vec<Vec<usize>> {
    let n = indexes.len();
    if n == 0 {
        return Vec::new();
    }
    let mut sim = vec![0f32; n * n];
    for left in 0..n {
        sim[left * n + left] = 1.0;
        for right in (left + 1)..n {
            let score = cosine(
                &faces[indexes[left]].embedding,
                &faces[indexes[right]].embedding,
            );
            sim[left * n + right] = score;
            sim[right * n + left] = score;
        }
    }
    let keys: Vec<(String, String, usize)> = indexes
        .iter()
        .map(|&index| {
            (
                faces[index].path.clone(),
                faces[index].sha256.clone(),
                faces[index].index,
            )
        })
        .collect();
    let mut link = Linkage {
        sim,
        size: vec![1usize; n],
        members: (0..n).map(|slot| vec![indexes[slot]]).collect(),
        keys,
        active: (0..n).collect(),
        n,
    };
    let mut finished = Vec::new();
    let mut chain = Vec::new();
    while link.active.len() > 1 {
        if chain.is_empty() {
            let start = *link
                .active
                .iter()
                .min_by_key(|&&slot| &link.keys[slot])
                .expect("active cluster");
            chain.push(start);
        }
        let Some(&current) = chain.last() else {
            break;
        };
        if !link.active.contains(&current) {
            chain.pop();
            continue;
        }
        let Some(neighbor) = link.nearest(current) else {
            break;
        };
        let score = link.sim[current * n + neighbor];
        if score < SFACE_COSINE_THRESHOLD {
            finished.push(current);
            link.active.retain(|&slot| slot != current);
            chain.pop();
            continue;
        }
        if chain.len() >= 2 && chain[chain.len() - 2] == neighbor {
            chain.pop();
            chain.pop();
            link.merge(current, neighbor);
        } else if chain.contains(&neighbor) {
            chain.pop();
        } else {
            chain.push(neighbor);
        }
    }
    finished.extend(link.active);
    finished
        .into_iter()
        .map(|slot| link.members[slot].clone())
        .collect()
}

struct Linkage {
    sim: Vec<f32>,
    size: Vec<usize>,
    members: Vec<Vec<usize>>,
    keys: Vec<(String, String, usize)>,
    active: Vec<usize>,
    n: usize,
}

impl Linkage {
    fn nearest(&self, slot: usize) -> Option<usize> {
        let mut best: Option<usize> = None;
        let mut best_score = f32::NEG_INFINITY;
        for &other in &self.active {
            if other == slot {
                continue;
            }
            let score = self.sim[slot * self.n + other];
            let replace = match best {
                None => true,
                Some(chosen) => {
                    score.total_cmp(&best_score).is_gt()
                        || (score.total_cmp(&best_score).is_eq()
                            && self.keys[other] < self.keys[chosen])
                }
            };
            if replace {
                best = Some(other);
                best_score = score;
            }
        }
        best
    }

    fn merge(&mut self, mut keeper: usize, mut absorbed: usize) {
        if self.keys[absorbed] < self.keys[keeper] {
            std::mem::swap(&mut keeper, &mut absorbed);
        }
        let keep_size = self.size[keeper] as f32;
        let absorbed_size = self.size[absorbed] as f32;
        let denom = keep_size + absorbed_size;
        let n = self.n;
        let others: Vec<usize> = self
            .active
            .iter()
            .copied()
            .filter(|slot| *slot != keeper && *slot != absorbed)
            .collect();
        for other in others {
            let updated = (keep_size * self.sim[keeper * n + other]
                + absorbed_size * self.sim[absorbed * n + other])
                / denom;
            self.sim[keeper * n + other] = updated;
            self.sim[other * n + keeper] = updated;
        }
        self.size[keeper] += self.size[absorbed];
        let absorbed_members = std::mem::take(&mut self.members[absorbed]);
        self.members[keeper].extend(absorbed_members);
        self.active.retain(|&slot| slot != absorbed);
    }
}

fn member_key(faces: &[FaceRecord], group: &[usize]) -> (String, String, usize) {
    group
        .iter()
        .map(|&index| {
            (
                faces[index].path.clone(),
                faces[index].sha256.clone(),
                faces[index].index,
            )
        })
        .min()
        .unwrap_or_default()
}

fn cosine(left: &[f32], right: &[f32]) -> f32 {
    if left.len() != right.len() || left.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut left_n = 0.0f32;
    let mut right_n = 0.0f32;
    for (left, right) in left.iter().zip(right) {
        dot += left * right;
        left_n += left * left;
        right_n += right * right;
    }
    let denom = left_n.sqrt() * right_n.sqrt();
    if denom == 0.0 {
        0.0
    } else {
        dot / denom
    }
}

fn representative_indexes(faces: &[FaceRecord], year: &str, cluster: &str) -> Vec<usize> {
    let mut order: Vec<usize> = faces
        .iter()
        .enumerate()
        .filter(|(_, face)| face.year == year && face.cluster == cluster)
        .map(|(index, _)| index)
        .collect();
    order.sort_by(|&left, &right| {
        faces[right]
            .confidence
            .total_cmp(&faces[left].confidence)
            .then(faces[left].path.cmp(&faces[right].path))
            .then(faces[left].index.cmp(&faces[right].index))
    });
    let mut picked = Vec::new();
    let mut seen_sha = BTreeSet::new();
    for index in &order {
        if seen_sha.insert(faces[*index].sha256.clone()) {
            picked.push(*index);
            if picked.len() == REPRESENTATIVE_MAX {
                return picked;
            }
        }
    }
    for index in &order {
        if !picked.contains(index) {
            picked.push(*index);
            if picked.len() == REPRESENTATIVE_MAX {
                break;
            }
        }
    }
    picked
}

/// Crops written or left in place by [`write_missing_crops`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingCrops {
    pub written: u64,
    pub kept: u64,
    pub skipped: u64,
    pub crops: PathBuf,
}

/// Write representative crops that are absent, from an existing `faces.csv`.
///
/// Detection and clustering are not run. The CSV boxes are already in the
/// oriented frame. Each still is opened read-only and decoded with
/// [`decode_still`], the same path detection uses. An existing crop file is
/// left byte-for-byte. New JPEG crops are written only under `out/crops`.
pub fn write_missing_crops(
    roots: &[PathBuf],
    out: &Path,
    csv: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<MissingCrops, String> {
    refuse_outputs(roots, out, out)?;
    let text =
        std::fs::read_to_string(csv).map_err(|err| format!("reading {}: {err}", csv.display()))?;
    let mut faces = faces_from_csv(&text)?;
    let mut opened = Vec::new();
    let mut seen_roots = BTreeSet::new();
    for path in roots {
        let root = SourceRoot::open(path).map_err(|err| err.to_string())?;
        if !seen_roots.insert(root.canonical().to_path_buf()) {
            log(&format!(
                "skipping repeated root {}",
                root.canonical().display()
            ));
            continue;
        }
        opened.push(root);
    }
    let labels = root_labels(&opened);
    bind_sources(&mut faces, &opened, &labels);
    let crops = out.join("crops");
    let stats = write_crops(&opened, &crops, &faces, CropMode::MissingOnly, log)?;
    Ok(MissingCrops {
        written: stats.written,
        kept: stats.kept,
        skipped: stats.skipped,
        crops,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CropMode {
    /// Write every representative crop.
    Replace,
    /// Write a crop only when that file is absent.
    MissingOnly,
}

struct CropStats {
    written: u64,
    kept: u64,
    skipped: u64,
}

fn write_crops(
    roots: &[SourceRoot],
    crops: &Path,
    faces: &[FaceRecord],
    mode: CropMode,
    log: &mut dyn FnMut(&str),
) -> Result<CropStats, String> {
    let mut clusters: BTreeMap<(String, usize, String), ()> = BTreeMap::new();
    for face in faces {
        if face.cluster.is_empty() {
            continue;
        }
        clusters.insert(
            (face.year.clone(), face.cluster_ord, face.cluster.clone()),
            (),
        );
    }
    let mut jobs = Vec::new();
    let mut stats = CropStats {
        written: 0,
        kept: 0,
        skipped: 0,
    };
    for (year, _, cluster) in clusters.keys() {
        let mut used = BTreeSet::new();
        for index in representative_indexes(faces, year, cluster) {
            let face = &faces[index];
            if face.relative.is_empty() {
                log(&format!(
                    "crop skipped for {}: the still was not found under --root",
                    face.path
                ));
                stats.skipped += 1;
                continue;
            }
            let name = crop_filename(&face.sha256, face.index, &mut used);
            jobs.push((index, name));
        }
    }
    jobs.sort_by_key(|(index, _)| {
        (
            faces[*index].root_index,
            faces[*index].relative.clone(),
            faces[*index].index,
        )
    });
    if !jobs.is_empty() {
        dest::create_dir_all(crops).map_err(|err| err.to_string())?;
    }
    let mut cursor = 0;
    while cursor < jobs.len() {
        let root_index = faces[jobs[cursor].0].root_index;
        let relative = faces[jobs[cursor].0].relative.clone();
        let mut end = cursor + 1;
        while end < jobs.len()
            && faces[jobs[end].0].root_index == root_index
            && faces[jobs[end].0].relative == relative
        {
            end += 1;
        }
        write_crop_group(
            roots,
            crops,
            faces,
            &jobs[cursor..end],
            mode,
            &mut stats,
            log,
        )?;
        cursor = end;
    }
    Ok(stats)
}

fn write_crop_group(
    roots: &[SourceRoot],
    crops: &Path,
    faces: &[FaceRecord],
    jobs: &[(usize, String)],
    mode: CropMode,
    stats: &mut CropStats,
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let mut pending = Vec::new();
    for (index, name) in jobs {
        let face = &faces[*index];
        let path = match crop_destination(crops, &face.year, &face.cluster, name) {
            Ok(path) => path,
            Err(err) => {
                log(&format!("crop skipped for {}: {err}", face.path));
                stats.skipped += 1;
                continue;
            }
        };
        if mode == CropMode::MissingOnly && path.is_file() {
            stats.kept += 1;
            continue;
        }
        pending.push((*index, path));
    }
    if pending.is_empty() {
        return Ok(());
    }
    let face = &faces[pending[0].0];
    let bytes = match read_root_file(&roots[face.root_index], &face.relative) {
        Ok(bytes) => bytes,
        Err(err) => {
            log(&format!("crop skipped for {}: {err}", face.path));
            stats.skipped += pending.len() as u64;
            return Ok(());
        }
    };
    let sha = sha256_hex_bytes(&bytes);
    if sha != face.sha256 {
        log(&format!(
            "crop skipped for {}: the file changed during the export",
            face.path
        ));
        stats.skipped += pending.len() as u64;
        return Ok(());
    }
    // The box was measured on this decode. Holding every still until clustering
    // finishes would grow with the library, so the crop decodes the same bytes
    // again. One file is in memory at a time.
    let image = match decode_still(&bytes, extension(&face.relative)) {
        Ok(still) => still.image,
        Err(err) => {
            log(&format!("crop skipped for {}: {err}", face.path));
            stats.skipped += pending.len() as u64;
            return Ok(());
        }
    };
    for (index, path) in pending {
        let face = &faces[index];
        let (width, height) = image.dimensions();
        if face.x >= width || face.y >= height {
            log(&format!(
                "crop skipped for {}: the box is outside the image",
                face.path
            ));
            stats.skipped += 1;
            continue;
        }
        let w = face.w.min(width - face.x);
        let h = face.h.min(height - face.y);
        let crop = image::imageops::crop_imm(&image, face.x, face.y, w, h).to_image();
        let jpeg = match encode_jpeg(&crop) {
            Ok(jpeg) => jpeg,
            Err(err) => {
                log(&format!("crop skipped for {}: {err}", face.path));
                stats.skipped += 1;
                continue;
            }
        };
        write_bytes(&path, &jpeg)?;
        stats.written += 1;
    }
    Ok(())
}

fn crop_destination(
    crops: &Path,
    year: &str,
    cluster: &str,
    name: &str,
) -> Result<PathBuf, String> {
    let year = one_component(year)?;
    let cluster = one_component(cluster)?;
    let name = one_component(name)?;
    let path = crops.join(year).join(cluster).join(name);
    if let Some(parent) = path.parent() {
        if parent.exists() {
            let canon_parent = parent.canonicalize().map_err(|err| err.to_string())?;
            let canon_crops = crops.canonicalize().map_err(|err| err.to_string())?;
            if canon_parent != canon_crops && !canon_parent.starts_with(&canon_crops) {
                return Err("crop path resolves outside --out".to_string());
            }
        }
    }
    Ok(path)
}

fn one_component(value: &str) -> Result<&str, String> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.contains('/')
        || value.contains('\\')
        || value.contains('\0')
    {
        return Err(format!("refusing crop path component {value}"));
    }
    Ok(value)
}

fn faces_from_csv(text: &str) -> Result<Vec<FaceRecord>, String> {
    let mut lines = text.lines().filter(|line| !line.is_empty());
    let header = lines.next().unwrap_or("");
    if header != CSV_HEADER {
        return Err("faces.csv header is not the faces export header".to_string());
    }
    let mut faces = Vec::new();
    for (row_index, line) in lines.enumerate() {
        let fields = parse_csv_line(line);
        if fields.len() != 10 {
            return Err(format!(
                "faces.csv row {} does not have 10 columns",
                row_index + 2
            ));
        }
        let confidence: f32 = fields[8]
            .parse()
            .map_err(|_| format!("faces.csv row {} has a bad confidence", row_index + 2))?;
        if !confidence.is_finite() {
            return Err(format!(
                "faces.csv row {} has a bad confidence",
                row_index + 2
            ));
        }
        faces.push(FaceRecord {
            sha256: fields[0].clone(),
            path: fields[1].clone(),
            root_index: 0,
            relative: String::new(),
            year: fields[2].clone(),
            index: 0,
            x: parse_u32(&fields[3], row_index)?,
            y: parse_u32(&fields[4], row_index)?,
            w: parse_u32(&fields[5], row_index)?,
            h: parse_u32(&fields[6], row_index)?,
            confidence,
            embedding: Vec::new(),
            cluster: fields[7].clone(),
            cluster_ord: cluster_ord_from_id(&fields[7]),
        });
    }
    assign_face_indexes(&mut faces);
    Ok(faces)
}

fn parse_u32(value: &str, row_index: usize) -> Result<u32, String> {
    value
        .parse()
        .map_err(|_| format!("faces.csv row {} has a bad box", row_index + 2))
}

fn cluster_ord_from_id(cluster: &str) -> usize {
    cluster
        .rsplit_once("-c")
        .and_then(|(_, tail)| tail.parse().ok())
        .unwrap_or(0)
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        if quoted {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    quoted = false;
                }
            } else {
                current.push(ch);
            }
        } else if ch == '"' {
            quoted = true;
        } else if ch == ',' {
            fields.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    fields.push(current);
    fields
}

/// Face index is per still: higher confidence first, then the box origin.
/// The CSV does not store the index, and the crop file name does.
fn assign_face_indexes(faces: &mut [FaceRecord]) {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, face) in faces.iter().enumerate() {
        groups.entry(face.path.clone()).or_default().push(index);
    }
    for indexes in groups.values() {
        let mut order = indexes.clone();
        order.sort_by(|&left, &right| {
            faces[right]
                .confidence
                .total_cmp(&faces[left].confidence)
                .then(faces[left].y.cmp(&faces[right].y))
                .then(faces[left].x.cmp(&faces[right].x))
                .then(left.cmp(&right))
        });
        for (index, slot) in order.into_iter().enumerate() {
            faces[slot].index = index;
        }
    }
}

fn bind_sources(faces: &mut [FaceRecord], roots: &[SourceRoot], labels: &[String]) {
    for face in faces.iter_mut() {
        if let Some((index, relative)) = find_source(roots, labels, &face.path, &face.sha256) {
            face.root_index = index;
            face.relative = relative;
        }
    }
}

fn find_source(
    roots: &[SourceRoot],
    labels: &[String],
    path: &str,
    sha256: &str,
) -> Option<(usize, String)> {
    for (index, root) in roots.iter().enumerate() {
        let label = labels.get(index).map(String::as_str).unwrap_or("");
        for relative in relatives_for(label, path) {
            let Ok(bytes) = read_root_file(root, &relative) else {
                continue;
            };
            if sha256_hex_bytes(&bytes) == sha256 {
                return Some((index, relative));
            }
        }
    }
    None
}

fn relatives_for(label: &str, path: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !label.is_empty() {
        let prefix = format!("{label}/");
        if let Some(rest) = path.strip_prefix(&prefix) {
            if safe_relative_str(rest) {
                out.push(rest.to_string());
            }
        }
    }
    if safe_relative_str(path) && !out.iter().any(|item| item == path) {
        out.push(path.to_string());
    }
    out
}

fn safe_relative_str(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn crop_filename(sha: &str, index: usize, used: &mut BTreeSet<String>) -> String {
    let short_len = 12.min(sha.len());
    let short = format!("{}-{index}.jpg", &sha[..short_len]);
    if used.insert(short.clone()) {
        return short;
    }
    let full = format!("{sha}-{index}.jpg");
    if used.insert(full.clone()) {
        return full;
    }
    let extra = format!("{sha}-{index}-{}.jpg", used.len());
    used.insert(extra.clone());
    extra
}

fn encode_jpeg(image: &RgbImage) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90);
    encoder
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|err| err.to_string())?;
    Ok(bytes)
}

fn write_csv(path: &Path, faces: &[FaceRecord]) -> Result<(), String> {
    let mut ordered: Vec<&FaceRecord> = faces.iter().collect();
    sort_faces(&mut ordered);
    let mut lines = Vec::with_capacity(ordered.len() + 1);
    lines.push(CSV_HEADER.to_string());
    for face in ordered {
        let fields = [
            csv_field(&face.sha256),
            csv_field(&face.path),
            csv_field(&face.year),
            face.x.to_string(),
            face.y.to_string(),
            face.w.to_string(),
            face.h.to_string(),
            csv_field(&face.cluster),
            format!("{:.6}", face.confidence),
            String::new(),
        ];
        lines.push(fields.join(","));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    write_bytes(path, text.as_bytes())
}

fn write_embeddings(path: &Path, model_id: &str, faces: &[FaceRecord]) -> Result<(), String> {
    let mut ordered: Vec<&FaceRecord> = faces.iter().collect();
    sort_faces(&mut ordered);
    let rows = ordered
        .iter()
        .map(|face| {
            json!({
                "sha256": face.sha256,
                "path": face.path,
                "year": face.year,
                "index": face.index,
                "bbox": [face.x, face.y, face.w, face.h],
                "confidence": face.confidence,
                "cluster_id": face.cluster,
                "embedding": face.embedding,
            })
        })
        .collect::<Vec<_>>();
    let doc = json!({
        "version": 1,
        "model_id": model_id,
        "detector_id": YUNET.id,
        "detector_sha256": YUNET_SHA256,
        "embedder_id": SFACE.id,
        "embedder_sha256": SFACE.sha256,
        "cosine_threshold": SFACE_COSINE_THRESHOLD,
        "faces": rows,
    });
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|err| err.to_string())?;
    bytes.push(b'\n');
    write_bytes(path, &bytes)
}

fn sort_faces(faces: &mut [&FaceRecord]) {
    faces.sort_by(|left, right| {
        left.year
            .cmp(&right.year)
            .then(left.cluster_ord.cmp(&right.cluster_ord))
            .then(left.path.cmp(&right.path))
            .then(left.index.cmp(&right.index))
    });
}

fn load_cache(
    data_dir: &Path,
    model_id: &str,
    log: &mut dyn FnMut(&str),
) -> HashMap<String, Vec<StoredHit>> {
    let path = embeddings_path(data_dir);
    if !path.is_file() {
        return HashMap::new();
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) => {
            log(&format!("embeddings cache was not read: {err}"));
            return HashMap::new();
        }
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(err) => {
            log(&format!("embeddings cache was not read: {err}"));
            return HashMap::new();
        }
    };
    if value.get("version").and_then(Value::as_u64) != Some(1)
        || value.get("model_id").and_then(Value::as_str) != Some(model_id)
    {
        log("embeddings cache is for another model and was not used");
        return HashMap::new();
    }
    let Some(list) = value.get("faces").and_then(Value::as_array) else {
        return HashMap::new();
    };
    let mut cache: HashMap<String, Vec<StoredHit>> = HashMap::new();
    for face in list {
        let Some(sha) = face.get("sha256").and_then(Value::as_str) else {
            continue;
        };
        let Some(hit) = stored_from_json(face) else {
            continue;
        };
        cache.entry(sha.to_string()).or_default().push(hit);
    }
    for hits in cache.values_mut() {
        hits.sort_by_key(|hit| hit.index);
    }
    cache
}

fn stored_from_json(face: &Value) -> Option<StoredHit> {
    let bbox = face.get("bbox")?.as_array()?;
    if bbox.len() != 4 {
        return None;
    }
    let embedding = face.get("embedding")?.as_array()?;
    let mut values = Vec::with_capacity(embedding.len());
    for item in embedding {
        let value = item.as_f64()? as f32;
        if !value.is_finite() {
            return None;
        }
        values.push(value);
    }
    if values.is_empty() {
        return None;
    }
    let confidence = face.get("confidence")?.as_f64()? as f32;
    if !confidence.is_finite() {
        return None;
    }
    Some(StoredHit {
        index: face.get("index")?.as_u64()? as usize,
        x: bbox[0].as_u64()? as u32,
        y: bbox[1].as_u64()? as u32,
        w: bbox[2].as_u64()? as u32,
        h: bbox[3].as_u64()? as u32,
        confidence,
        embedding: values,
        year: face
            .get("year")
            .and_then(Value::as_str)
            .unwrap_or("undated")
            .to_string(),
    })
}

fn embeddings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("faces").join(EMBEDDINGS_FILE)
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("faces");
    let partial = path.with_file_name(format!(".{name}.partial-{}", std::process::id()));
    let write_result = (|| -> Result<(), String> {
        let mut file = dest::create_file(&partial).map_err(|err| err.to_string())?;
        file.write_all(bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = dest::remove_file(&partial);
        return Err(err);
    }
    if let Err(err) = dest::rename(&partial, path) {
        let _ = dest::remove_file(&partial);
        return Err(err.to_string());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::sync_dir(parent).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn root_labels(roots: &[SourceRoot]) -> Vec<String> {
    if roots.len() < 2 {
        return vec![String::new(); roots.len()];
    }
    let names: Vec<String> = roots
        .iter()
        .map(|root| {
            root.canonical()
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("root")
                .to_string()
        })
        .collect();
    let mut totals: BTreeMap<String, usize> = BTreeMap::new();
    for name in &names {
        *totals.entry(name.clone()).or_insert(0) += 1;
    }
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    names
        .into_iter()
        .map(|name| {
            if totals.get(&name).copied().unwrap_or(0) < 2 {
                return name;
            }
            let next = seen.entry(name.clone()).or_insert(0);
            let label = format!("{name}-{next}");
            *next += 1;
            label
        })
        .collect()
}

fn display_path(labels: &[String], index: usize, relative: &str) -> String {
    match labels.get(index) {
        Some(label) if !label.is_empty() => format!("{label}/{relative}"),
        _ => relative.to_string(),
    }
}

fn read_root_file(root: &SourceRoot, relative: &str) -> Result<Vec<u8>, String> {
    let path = root.canonical().join(relative_path(relative));
    let mut file = root.open_read(&path).map_err(|err| err.to_string())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|err| format!("reading {}: {err}", path.display()))?;
    Ok(bytes)
}

fn relative_path(relative: &str) -> PathBuf {
    relative.split('/').collect()
}

struct DecodedStill {
    image: RgbImage,
    year: String,
}

/// Mean color of the top-left and bottom-right 10% of a decoded still.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CornerMeans {
    pub width: u32,
    pub height: u32,
    pub top_left: [u8; 3],
    pub bottom_right: [u8; 3],
}

/// Mean RGB of the top-left and bottom-right 10% regions.
///
/// Each side is at least one pixel. The regions do not overlap when the
/// image is larger than a few pixels on a side.
pub fn corner_means(image: &RgbImage) -> CornerMeans {
    let (width, height) = image.dimensions();
    let region_w = (width / 10).max(1);
    let region_h = (height / 10).max(1);
    CornerMeans {
        width,
        height,
        top_left: mean_region(image, 0, 0, region_w, region_h),
        bottom_right: mean_region(
            image,
            width - region_w,
            height - region_h,
            region_w,
            region_h,
        ),
    }
}

fn mean_region(image: &RgbImage, x0: u32, y0: u32, width: u32, height: u32) -> [u8; 3] {
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    for y in y0..y0 + height {
        for x in x0..x0 + width {
            let pixel = image.get_pixel(x, y).0;
            sum[0] += u64::from(pixel[0]);
            sum[1] += u64::from(pixel[1]);
            sum[2] += u64::from(pixel[2]);
            count += 1;
        }
    }
    let mean = |total: u64| (total / count) as u8;
    [mean(sum[0]), mean(sum[1]), mean(sum[2])]
}

/// One oriented still. `year` is EXIF `DateTimeOriginal`, when that tag is present.
pub struct OrientedStill {
    pub image: RgbImage,
    pub year: Option<String>,
}

/// Decode one still and apply EXIF orientation.
///
/// `extension` is the file suffix without the dot. JPEG and PNG work on every
/// platform. HEIC, CR3, and DNG use ImageIO on macOS, as does TIFF there.
pub fn decode_still(bytes: &[u8], extension: &str) -> Result<OrientedStill, String> {
    let ext = extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    #[cfg(target_os = "macos")]
    if matches!(ext.as_str(), "tif" | "tiff") {
        return oriented(decode_imageio_kind(bytes)?);
    }
    oriented(decode_kind(bytes, classify(&format!("sample.{ext}")))?)
}

fn oriented(decoded: DecodedStill) -> Result<OrientedStill, String> {
    let year = (decoded.year != "undated").then_some(decoded.year);
    Ok(OrientedStill {
        image: decoded.image,
        year,
    })
}

fn imageio_stills() -> bool {
    cfg!(target_os = "macos")
}

fn note_raw_skip(ctx: &mut ReadCtx<'_>, kind: MediaKind) {
    match kind {
        MediaKind::Heic => ctx.counts.skipped_heic += 1,
        MediaKind::Cr3 => ctx.counts.skipped_cr3 += 1,
        MediaKind::Dng => ctx.counts.skipped_dng += 1,
        _ => ctx.counts.skipped_other += 1,
    }
}

fn note_decode_failure(ctx: &mut ReadCtx<'_>, kind: MediaKind, display: &str, err: &str) {
    note_raw_skip(ctx, kind);
    (ctx.log)(&format!("skipping {display}: {err}"));
}

fn log_skip_counts(counts: &Counts, log: &mut dyn FnMut(&str)) {
    for (label, count) in [
        ("HEIC", counts.skipped_heic),
        ("CR3", counts.skipped_cr3),
        ("DNG", counts.skipped_dng),
    ] {
        if count == 0 {
            continue;
        }
        if cfg!(target_os = "macos") {
            log(&format!("skipped {label}: {count}"));
        } else {
            log(&format!(
                "skipped {label}: {count} (this build reads JPEG and PNG)"
            ));
        }
    }
}

fn decode_kind(bytes: &[u8], kind: MediaKind) -> Result<DecodedStill, String> {
    match kind {
        MediaKind::Jpeg | MediaKind::Png => {
            let meta = still_meta(bytes);
            let image = decode_oriented(bytes, meta.orientation)?;
            Ok(DecodedStill {
                image,
                year: meta.year.unwrap_or_else(|| "undated".to_string()),
            })
        }
        MediaKind::Heic | MediaKind::Cr3 | MediaKind::Dng => decode_imageio_kind(bytes),
        _ => Err("this export reads JPEG and PNG".to_string()),
    }
}

#[cfg(target_os = "macos")]
fn decode_imageio_kind(bytes: &[u8]) -> Result<DecodedStill, String> {
    let raw = imageio::decode(bytes)?;
    let year = raw.datetime_original.as_deref().and_then(year_from_ascii);
    let image = apply_orientation(DynamicImage::ImageRgb8(raw.image), raw.orientation).to_rgb8();
    Ok(DecodedStill {
        image,
        year: year.unwrap_or_else(|| "undated".to_string()),
    })
}

#[cfg(not(target_os = "macos"))]
fn decode_imageio_kind(bytes: &[u8]) -> Result<DecodedStill, String> {
    let _ = bytes;
    Err("this build reads JPEG and PNG".to_string())
}

fn classify(relative: &str) -> MediaKind {
    let ext = extension(relative).to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => MediaKind::Jpeg,
        "png" => MediaKind::Png,
        "heic" | "heif" | "hif" => MediaKind::Heic,
        "cr3" => MediaKind::Cr3,
        "dng" => MediaKind::Dng,
        "mov" | "mp4" | "m4v" | "avi" | "mkv" | "webm" | "mpg" | "mpeg" | "wmv" | "3gp" | "3g2"
        | "mts" | "m2ts" | "ts" | "vob" | "flv" => MediaKind::Video,
        "gif" | "webp" | "tif" | "tiff" | "bmp" | "avif" | "jxl" | "cr2" | "nef" | "arw"
        | "raf" | "orf" | "rw2" | "pef" | "srw" | "raw" => MediaKind::OtherStill,
        _ => MediaKind::Ignore,
    }
}

fn extension(relative: &str) -> &str {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext,
        _ => "",
    }
}

fn decode_oriented(bytes: &[u8], orientation: u16) -> Result<RgbImage, String> {
    let image = image::load_from_memory(bytes).map_err(|err| err.to_string())?;
    Ok(apply_orientation(image, orientation).to_rgb8())
}

/// EXIF orientation of the stored pixels. `6` is the usual portrait value: 90 degrees clockwise.
fn apply_orientation(image: DynamicImage, orientation: u16) -> DynamicImage {
    match orientation {
        2 => image.fliph(),
        3 => image.rotate180(),
        4 => image.flipv(),
        5 => image.rotate90().fliph(),
        6 => image.rotate90(),
        7 => image.rotate270().fliph(),
        8 => image.rotate270(),
        _ => image,
    }
}

fn still_meta(bytes: &[u8]) -> StillMeta {
    let tiff = jpeg_exif(bytes).or_else(|| png_exif(bytes));
    match tiff {
        Some(tiff) => tiff_meta(tiff),
        None => StillMeta {
            orientation: 1,
            year: None,
        },
    }
}

fn jpeg_exif(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut index = 2;
    while index + 1 < bytes.len() {
        if bytes[index] != 0xff {
            return None;
        }
        index += 1;
        while index < bytes.len() && bytes[index] == 0xff {
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        let marker = bytes[index];
        index += 1;
        if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if marker == 0xda || marker == 0xd9 {
            return None;
        }
        if index + 2 > bytes.len() {
            return None;
        }
        let len = u16::from_be_bytes([bytes[index], bytes[index + 1]]) as usize;
        if len < 2 || index + len > bytes.len() {
            return None;
        }
        if marker == 0xe1 {
            let payload = &bytes[index + 2..index + len];
            if let Some(rest) = payload.strip_prefix(b"Exif\0\0") {
                return Some(rest);
            }
        }
        index += len;
    }
    None
}

fn png_exif(bytes: &[u8]) -> Option<&[u8]> {
    const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !bytes.starts_with(SIG) {
        return None;
    }
    let mut index = SIG.len();
    while index + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[index..index + 4].try_into().ok()?) as usize;
        let kind = &bytes[index + 4..index + 8];
        let start = index + 8;
        let end = start.checked_add(len)?;
        if end.checked_add(4)? > bytes.len() {
            return None;
        }
        if kind == b"eXIf" {
            return Some(&bytes[start..end]);
        }
        if kind == b"IEND" {
            return None;
        }
        index = end + 4;
    }
    None
}

struct TiffEntry {
    tag: u16,
    type_id: u16,
    count: u32,
    value: u32,
}

fn tiff_meta(tiff: &[u8]) -> StillMeta {
    if tiff.len() < 8 {
        return StillMeta {
            orientation: 1,
            year: None,
        };
    }
    let le = match &tiff[..2] {
        b"II" => true,
        b"MM" => false,
        _ => {
            return StillMeta {
                orientation: 1,
                year: None,
            };
        }
    };
    if read_u16(tiff, 2, le) != Some(42) {
        return StillMeta {
            orientation: 1,
            year: None,
        };
    }
    let Some(ifd0) = read_u32(tiff, 4, le) else {
        return StillMeta {
            orientation: 1,
            year: None,
        };
    };
    let ifd0 = ifd0 as usize;
    let orientation = ifd_short(tiff, ifd0, le, 0x0112).unwrap_or(1);
    let orientation = if (1..=8).contains(&orientation) {
        orientation
    } else {
        1
    };
    let year = ifd_long(tiff, ifd0, le, 0x8769)
        .and_then(|offset| ifd_ascii_year(tiff, offset as usize, le, 0x9003))
        .or_else(|| ifd_ascii_year(tiff, ifd0, le, 0x9003));
    StillMeta { orientation, year }
}

fn ifd_entries(tiff: &[u8], offset: usize, le: bool) -> Vec<TiffEntry> {
    let Some(count) = read_u16(tiff, offset, le) else {
        return Vec::new();
    };
    let count = count as usize;
    let mut entries = Vec::with_capacity(count.min(256));
    for index in 0..count {
        let Some(start) = offset.checked_add(2 + index * 12) else {
            break;
        };
        let Some(tag) = read_u16(tiff, start, le) else {
            break;
        };
        let Some(type_id) = read_u16(tiff, start + 2, le) else {
            break;
        };
        let Some(count) = read_u32(tiff, start + 4, le) else {
            break;
        };
        let Some(value) = read_u32(tiff, start + 8, le) else {
            break;
        };
        entries.push(TiffEntry {
            tag,
            type_id,
            count,
            value,
        });
    }
    entries
}

fn ifd_short(tiff: &[u8], ifd: usize, le: bool, tag: u16) -> Option<u16> {
    let entry = ifd_entries(tiff, ifd, le)
        .into_iter()
        .find(|entry| entry.tag == tag)?;
    if entry.count != 1 {
        return None;
    }
    match entry.type_id {
        3 => Some(inline_short(entry.value, le)),
        4 => Some(entry.value as u16),
        _ => None,
    }
}

fn ifd_long(tiff: &[u8], ifd: usize, le: bool, tag: u16) -> Option<u32> {
    let entry = ifd_entries(tiff, ifd, le)
        .into_iter()
        .find(|entry| entry.tag == tag)?;
    if entry.count != 1 {
        return None;
    }
    match entry.type_id {
        4 => Some(entry.value),
        3 => Some(u32::from(inline_short(entry.value, le))),
        _ => None,
    }
}

fn ifd_ascii_year(tiff: &[u8], ifd: usize, le: bool, tag: u16) -> Option<String> {
    let entry = ifd_entries(tiff, ifd, le)
        .into_iter()
        .find(|entry| entry.tag == tag)?;
    if entry.type_id != 2 || entry.count < 4 {
        return None;
    }
    let take = (entry.count as usize).min(32);
    let bytes = if entry.count <= 4 {
        inline_bytes(entry.value, entry.count, le)
    } else {
        let start = entry.value as usize;
        let end = start.checked_add(take)?;
        if end > tiff.len() {
            return None;
        }
        tiff[start..end].to_vec()
    };
    year_from_ascii(&String::from_utf8(bytes).ok()?)
}

fn year_from_ascii(text: &str) -> Option<String> {
    let text = text.trim_end_matches('\0').trim();
    let bytes = text.as_bytes();
    if bytes.len() < 4 || !bytes[..4].iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes.len() > 4 && bytes[4] != b':' {
        return None;
    }
    Some(text[..4].to_string())
}

fn inline_short(value: u32, le: bool) -> u16 {
    if le {
        value as u16
    } else {
        (value >> 16) as u16
    }
}

fn inline_bytes(value: u32, count: u32, le: bool) -> Vec<u8> {
    let bytes = if le {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    bytes[..count as usize].to_vec()
}

fn read_u16(bytes: &[u8], offset: usize, le: bool) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let raw: [u8; 2] = bytes.get(offset..end)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(raw)
    } else {
        u16::from_be_bytes(raw)
    })
}

fn read_u32(bytes: &[u8], offset: usize, le: bool) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let raw: [u8; 4] = bytes.get(offset..end)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    })
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_means_reads_the_outer_tenth() {
        let mut image = RgbImage::from_pixel(20, 10, image::Rgb([0, 0, 0]));
        for x in 0..2 {
            image.put_pixel(x, 0, image::Rgb([10, 20, 30]));
        }
        for x in 18..20 {
            image.put_pixel(x, 9, image::Rgb([40, 50, 60]));
        }
        let means = corner_means(&image);
        assert_eq!(means.width, 20);
        assert_eq!(means.height, 10);
        assert_eq!(means.top_left, [10, 20, 30]);
        assert_eq!(means.bottom_right, [40, 50, 60]);
    }

    #[test]
    fn the_sface_threshold_is_the_pinned_cosine() {
        assert_eq!(SFACE_COSINE_THRESHOLD.to_bits(), 0.363f32.to_bits());
    }

    #[test]
    fn a_bridge_face_does_not_chain_three_groups() {
        let a = vec![1.0f32, 0.0, 0.0];
        let b = vec![0.8, 0.6, 0.0];
        let y = (1.0f32 - 0.05 * 0.05 - 0.6 * 0.6).sqrt();
        let c = vec![0.05, 0.6, y];
        let ab = cosine(&a, &b);
        let bc = cosine(&b, &c);
        let ac = cosine(&a, &c);
        assert!(ab >= SFACE_COSINE_THRESHOLD, "{ab}");
        assert!(bc >= SFACE_COSINE_THRESHOLD, "{bc}");
        assert!(
            (ac + bc) / 2.0 < SFACE_COSINE_THRESHOLD,
            "average of A-C and B-C should stay under the match score: {ac} {bc}"
        );
        let mut faces = vec![
            sample("2022", "a.jpg", a, 0.9),
            sample("2022", "b.jpg", b, 0.8),
            sample("2022", "c.jpg", c, 0.7),
        ];
        faces[0].sha256 = "sha-a".to_string();
        faces[1].sha256 = "sha-b".to_string();
        faces[2].sha256 = "sha-c".to_string();
        assign_clusters(&mut faces);
        assert_eq!(faces[0].cluster, faces[1].cluster);
        assert_ne!(
            faces[0].cluster, faces[2].cluster,
            "a bridging face chained three groups"
        );
    }

    #[test]
    fn identical_embeddings_link_and_orthogonal_embeddings_stay_apart() {
        let mut faces = vec![
            sample("2022", "a.jpg", vec![1.0, 0.0], 0.9),
            sample("2022", "b.jpg", vec![1.0, 0.0], 0.8),
            sample("2022", "c.jpg", vec![0.0, 1.0], 0.7),
            sample("2021", "d.jpg", vec![1.0, 0.0], 0.6),
        ];
        assign_clusters(&mut faces);
        assert_eq!(faces[0].cluster, faces[1].cluster);
        assert_ne!(faces[0].cluster, faces[2].cluster);
        assert_ne!(faces[0].year, faces[3].year);
        assert!(faces[0].cluster.starts_with("2022-c"));
        assert!(faces[3].cluster.starts_with("2021-c"));
        assert_eq!(
            representative_indexes(&faces, "2022", &faces[0].cluster).len(),
            2
        );
    }

    #[test]
    fn representatives_cap_at_five_and_keep_a_short_cluster() {
        let mut many = Vec::new();
        for index in 0..6 {
            let mut face = sample(
                "2022",
                &format!("f{index}.jpg"),
                vec![1.0, 0.0],
                index as f32,
            );
            face.sha256 = format!("hash-{index}");
            face.cluster = "2022-c001".to_string();
            many.push(face);
        }
        let picked = representative_indexes(&many, "2022", "2022-c001");
        assert_eq!(picked.len(), 5);
        assert!(picked.iter().all(|&index| index != 0));
        let short = vec![
            {
                let mut face = sample("undated", "a.jpg", vec![1.0], 0.2);
                face.cluster = "undated-c001".to_string();
                face
            },
            {
                let mut face = sample("undated", "b.jpg", vec![1.0], 0.1);
                face.cluster = "undated-c001".to_string();
                face
            },
        ];
        assert_eq!(
            representative_indexes(&short, "undated", "undated-c001").len(),
            2
        );
    }

    #[test]
    fn datetime_original_sets_the_year_and_modify_date_does_not() {
        let dated = jpeg_app1(&exif_tiff(6, Some("2022:07:04 01:02:03"), false));
        let meta = still_meta(&dated);
        assert_eq!(meta.orientation, 6);
        assert_eq!(meta.year.as_deref(), Some("2022"));
        let bare = jpeg_app1(&exif_tiff(1, None, false));
        assert_eq!(still_meta(&bare).year, None);
        let modify = jpeg_app1(&exif_tiff(1, Some("2019:01:01 00:00:00"), true));
        assert_eq!(still_meta(&modify).year, None);
        let png = png_exif_container(&exif_tiff(1, Some("2018:05:06 07:08:09"), false));
        assert_eq!(still_meta(&png).year.as_deref(), Some("2018"));
    }

    fn sample(year: &str, path: &str, embedding: Vec<f32>, confidence: f32) -> FaceRecord {
        FaceRecord {
            sha256: "abc".to_string(),
            path: path.to_string(),
            root_index: 0,
            relative: path.to_string(),
            year: year.to_string(),
            index: 0,
            x: 1,
            y: 2,
            w: 3,
            h: 4,
            confidence,
            embedding,
            cluster: String::new(),
            cluster_ord: 0,
        }
    }

    fn jpeg_app1(tiff: &[u8]) -> Vec<u8> {
        let mut app = b"Exif\0\0".to_vec();
        app.extend_from_slice(tiff);
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe1];
        jpeg.extend_from_slice(&((app.len() + 2) as u16).to_be_bytes());
        jpeg.extend_from_slice(&app);
        jpeg.extend_from_slice(&[0xff, 0xd9]);
        jpeg
    }

    fn png_exif_container(tiff: &[u8]) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(&png_chunk(b"eXIf", tiff));
        bytes.extend_from_slice(&png_chunk(b"IEND", b""));
        bytes
    }

    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = Vec::new();
        chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&0u32.to_be_bytes());
        chunk
    }

    /// `modify` writes tag `0x0132` instead of `DateTimeOriginal`.
    fn exif_tiff(orientation: u16, datetime: Option<&str>, modify: bool) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(b"II");
        payload.extend_from_slice(&42u16.to_le_bytes());
        payload.extend_from_slice(&8u32.to_le_bytes());
        let entries: u16 = if datetime.is_some() && !modify { 2 } else { 1 };
        payload.extend_from_slice(&entries.to_le_bytes());
        if modify {
            write_ascii_entry(&mut payload, 0x0132, 38);
        } else {
            payload.extend_from_slice(&0x0112u16.to_le_bytes());
            payload.extend_from_slice(&3u16.to_le_bytes());
            payload.extend_from_slice(&1u32.to_le_bytes());
            payload.extend_from_slice(&orientation.to_le_bytes());
            payload.extend_from_slice(&0u16.to_le_bytes());
        }
        if datetime.is_some() && !modify {
            let exif_ifd = 8 + 2 + entries as u32 * 12 + 4;
            payload.extend_from_slice(&0x8769u16.to_le_bytes());
            payload.extend_from_slice(&4u16.to_le_bytes());
            payload.extend_from_slice(&1u32.to_le_bytes());
            payload.extend_from_slice(&exif_ifd.to_le_bytes());
        }
        payload.extend_from_slice(&0u32.to_le_bytes());
        if let Some(datetime) = datetime {
            if !modify {
                payload.extend_from_slice(&1u16.to_le_bytes());
                let string_at = payload.len() as u32 + 12 + 4;
                payload.extend_from_slice(&0x9003u16.to_le_bytes());
                payload.extend_from_slice(&2u16.to_le_bytes());
                payload.extend_from_slice(&20u32.to_le_bytes());
                payload.extend_from_slice(&string_at.to_le_bytes());
                payload.extend_from_slice(&0u32.to_le_bytes());
            }
            payload.extend_from_slice(datetime.as_bytes());
            payload.push(0);
        }
        payload
    }

    fn write_ascii_entry(payload: &mut Vec<u8>, tag: u16, offset: u32) {
        payload.extend_from_slice(&tag.to_le_bytes());
        payload.extend_from_slice(&2u16.to_le_bytes());
        payload.extend_from_slice(&20u32.to_le_bytes());
        payload.extend_from_slice(&offset.to_le_bytes());
    }
}
