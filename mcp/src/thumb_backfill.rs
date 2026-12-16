// SPDX-License-Identifier: Apache-2.0

//! Fills the packed thumbnail store (albumen_ingest::thumbpack) from a
//! library, reading each original once.
//!
//! One read of a photo yields both its SHA-256 fingerprint (the key) and its
//! thumbnail and average color. A camera JPEG or a RAW that carries a big enough
//! embedded preview is thumbnailed from that preview; otherwise the image is
//! decoded. A video gets one frame from a tool the computer already has.
//!
//! Work is spread over a fixed number of threads with a bounded queue to the
//! single writer, so memory stays flat however large the library is. A
//! ledger in the store folder records which files are done (by size and
//! modification time), so a stopped run picks up where it left off; a file
//! whose bytes were already stored under the same fingerprint is skipped by
//! the store itself. Originals are opened read-only and never changed.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::{Instant, UNIX_EPOCH};

use albumen_ingest::dest;
use albumen_ingest::thumbpack::{
    day_of, days_from_civil, Pyramid, ThumbStore, LEVELS, SWATCH_EDGE,
};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use sha2::{Digest, Sha256};

/// Long edge of the grid level, in pixels.
pub const GRID_EDGE: u32 = 256;
const STREAM_HASH_BYTES: u64 = 256 * 1024 * 1024;
const COMMIT_EVERY: usize = 512;

#[derive(Clone, Debug, Default)]
pub struct BackfillReport {
    pub files: u64,
    pub added: u64,
    pub already_done: u64,
    pub failed: u64,
    pub bytes_read: u64,
    pub level_bytes: [u64; LEVELS],
    pub from_embedded_preview: u64,
    pub seconds: f64,
}

/// Where a pyramid came from, for the report.
enum Source {
    Embedded,
    Decoded,
}

/// Builds one pyramid from an original's bytes. `fallback_time` is used
/// when the file carries no capture time.
pub fn pyramid_from_bytes(
    bytes: &[u8],
    ext: &str,
    fallback_time: i64,
) -> Result<(Pyramid, bool), String> {
    let key: [u8; 32] = Sha256::digest(bytes).into();
    let exif = exif_info(bytes);
    let time = exif.as_ref().and_then(|e| e.time).unwrap_or(fallback_time);
    let (image, source) = choose_image(bytes, ext, exif.as_ref())?;
    let levels = levels_from_image(&image)?;
    Ok((
        Pyramid { key, time, levels },
        matches!(source, Source::Embedded),
    ))
}

pub fn levels_from_image(image: &DynamicImage) -> Result<[Vec<u8>; LEVELS], String> {
    let grid = image.thumbnail(GRID_EDGE, GRID_EDGE);
    let color = grid
        .resize_exact(SWATCH_EDGE as u32, SWATCH_EDGE as u32, FilterType::Triangle)
        .to_rgb8()
        .into_raw();
    Ok([color, jpeg(&grid, 75)?])
}

fn jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(&image.to_rgb8())
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn decode_jpeg(bytes: &[u8]) -> Result<DynamicImage, String> {
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg)
        .into_decoder()
        .map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        image.apply_orientation(o);
    }
    Ok(image)
}

fn jpeg_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg)
        .into_dimensions()
        .ok()
}

const RAW_EXTENSIONS: &[&str] = &[
    "dng", "cr2", "cr3", "nef", "arw", "orf", "rw2", "raf", "pef", "srw",
];

fn choose_image(
    bytes: &[u8],
    ext: &str,
    exif: Option<&ExifInfo>,
) -> Result<(DynamicImage, Source), String> {
    // A preview the camera already made is used when it is at least the
    // grid size; the decode of a 20-50 MP original is the slow part.
    if let Some(t) = exif.and_then(|e| e.thumbnail.clone()) {
        if let Some(p) = bytes.get(t) {
            if jpeg_dims(p).is_some_and(|(w, h)| w.max(h) >= GRID_EDGE) {
                if let Ok(img) = decode_jpeg(p) {
                    return Ok((img, Source::Embedded));
                }
            }
        }
    }
    if RAW_EXTENSIONS.contains(&ext) {
        if let Some(p) = largest_embedded_jpeg(bytes) {
            return decode_jpeg(p).map(|i| (i, Source::Embedded));
        }
        return Err("no embedded preview in this raw file".into());
    }
    if matches!(ext, "jpg" | "jpeg" | "jpe") {
        return decode_jpeg(bytes).map(|i| (i, Source::Decoded));
    }
    Err("not a still this builder decodes".into())
}

/// The largest JPEG stream inside a container (the full-size preview most
/// RAW formats carry), if its long edge is at least the grid size.
fn largest_embedded_jpeg(bytes: &[u8]) -> Option<&[u8]> {
    let mut best: Option<(u32, &[u8])> = None;
    let mut i = 2;
    while i + 3 < bytes.len() {
        if bytes[i] == 0xFF && bytes[i + 1] == 0xD8 && bytes[i + 2] == 0xFF {
            let rest = &bytes[i..];
            if let Some((w, h)) = jpeg_dims(rest) {
                let edge = w.max(h);
                if edge >= GRID_EDGE && best.is_none_or(|(b, _)| edge > b) {
                    best = Some((edge, rest));
                }
            }
        }
        i += 1;
    }
    best.map(|(_, b)| b)
}

/// What the EXIF block says: capture time and the embedded thumbnail range.
pub struct ExifInfo {
    pub time: Option<i64>,
    pub thumbnail: Option<std::ops::Range<usize>>,
}

/// Reads DateTimeOriginal (or DateTime) and the IFD1 thumbnail from a JPEG
/// APP1 segment or a TIFF-based RAW. Malformed data gives None, never a panic.
pub fn exif_info(bytes: &[u8]) -> Option<ExifInfo> {
    let (tiff, base) = if bytes.starts_with(&[0xFF, 0xD8]) {
        let mut p = 2;
        loop {
            if p + 4 > bytes.len() || bytes[p] != 0xFF {
                return None;
            }
            let marker = bytes[p + 1];
            let len = u16::from_be_bytes([bytes[p + 2], bytes[p + 3]]) as usize;
            if marker == 0xE1 && bytes.get(p + 4..p + 10) == Some(b"Exif\0\0") {
                let start = p + 10;
                break (bytes.get(start..(p + 2 + len).min(bytes.len()))?, start);
            }
            if marker == 0xDA || marker == 0xD9 {
                return None;
            }
            p += 2 + len;
        }
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        (bytes, 0)
    } else {
        return None;
    };
    let le = tiff.get(0..2)? == b"II";
    let u16_at = |o: usize| {
        tiff.get(o..o + 2).map(|b| {
            if le {
                u16::from_le_bytes([b[0], b[1]])
            } else {
                u16::from_be_bytes([b[0], b[1]])
            }
        })
    };
    let u32_at = |o: usize| {
        tiff.get(o..o + 4).map(|b| {
            let a = [b[0], b[1], b[2], b[3]];
            if le {
                u32::from_le_bytes(a)
            } else {
                u32::from_be_bytes(a)
            }
        })
    };
    let entries = |ifd: usize| -> Vec<(u16, u16, u32, usize)> {
        let n = u16_at(ifd).unwrap_or(0) as usize;
        (0..n.min(512))
            .filter_map(|i| {
                let e = ifd + 2 + i * 12;
                Some((u16_at(e)?, u16_at(e + 2)?, u32_at(e + 4)?, e + 8))
            })
            .collect()
    };
    let ifd0 = u32_at(4)? as usize;
    let mut time_text: Option<String> = None;
    let mut exif_ifd = None;
    let ascii = |count: u32, value_at: usize| -> Option<String> {
        let off = if count <= 4 {
            value_at
        } else {
            u32_at(value_at)? as usize
        };
        let b = tiff.get(off..off + count as usize)?;
        Some(
            String::from_utf8_lossy(b)
                .trim_end_matches('\0')
                .to_string(),
        )
    };
    for (tag, _, count, v) in entries(ifd0) {
        match tag {
            0x0132 => time_text = time_text.or(ascii(count, v)),
            0x8769 => exif_ifd = u32_at(v).map(|x| x as usize),
            _ => {}
        }
    }
    if let Some(e) = exif_ifd {
        for (tag, _, count, v) in entries(e) {
            if tag == 0x9003 {
                time_text = ascii(count, v).or(time_text);
            }
        }
    }
    let n0 = u16_at(ifd0).unwrap_or(0) as usize;
    let ifd1 = u32_at(ifd0 + 2 + n0 * 12).unwrap_or(0) as usize;
    let mut thumbnail = None;
    if ifd1 != 0 {
        let mut off = None;
        let mut len = None;
        for (tag, _, _, v) in entries(ifd1) {
            match tag {
                0x0201 => off = u32_at(v),
                0x0202 => len = u32_at(v),
                _ => {}
            }
        }
        if let (Some(o), Some(l)) = (off, len) {
            let s = base + o as usize;
            if s + (l as usize) <= bytes.len() && l > 0 {
                thumbnail = Some(s..s + l as usize);
            }
        }
    }
    Some(ExifInfo {
        time: time_text.as_deref().and_then(parse_exif_time),
        thumbnail,
    })
}

/// "YYYY:MM:DD HH:MM:SS" on the camera's own clock, as seconds since 1970
/// on that same clock (no zone shift, so the day is the day on the photo).
pub fn parse_exif_time(s: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (
        n(0..4)?,
        n(5..7)?,
        n(8..10)?,
        n(11..13)?,
        n(14..16)?,
        n(17..19)?,
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || y < 1800 {
        return None;
    }
    Some(days_from_civil(y, mo as u32, d as u32) as i64 * 86_400 + h * 3600 + mi * 60 + se)
}

fn mtime_secs(meta: &std::fs::Metadata) -> (i64, u128) {
    let ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    ((ns / 1_000_000_000) as i64, ns)
}

fn extension(path: &str) -> String {
    path.rsplit('.')
        .next()
        .filter(|e| e.len() <= 5 && !e.contains('/'))
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Reads one original once and returns its pyramid. Videos and formats this
/// build cannot decode go to a tool already on the computer for one frame
/// (that tool opens the file itself; the fingerprint pass still streams it once).
fn build(path: &Path, rel: &str, scratch: &Path, id: u64) -> Result<(Pyramid, bool, u64), String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let (mtime, _) = mtime_secs(&meta);
    let ext = extension(rel);
    if meta.len() <= STREAM_HASH_BYTES {
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        std::fs::File::open(path)
            .and_then(|mut f| f.read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        match pyramid_from_bytes(&bytes, &ext, mtime) {
            Ok((p, embedded)) => return Ok((p, embedded, meta.len())),
            Err(e)
                if matches!(ext.as_str(), "jpg" | "jpeg" | "jpe")
                    || RAW_EXTENSIONS.contains(&ext.as_str()) =>
            {
                return Err(e)
            }
            Err(_) => {}
        }
    }
    let mut h = Sha256::new();
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let key: [u8; 32] = h.finalize().into();
    let frame = crate::grid_previews::render_frame(path, rel, scratch, id)
        .ok_or("no way to preview this kind of file here")??;
    let image = decode_jpeg(&frame)?;
    Ok((
        Pyramid {
            key,
            time: mtime,
            levels: levels_from_image(&image)?,
        },
        false,
        meta.len(),
    ))
}

fn load_ledger(path: &Path) -> HashMap<String, (u64, u128)> {
    let mut out = HashMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    for line in text.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() == 4 {
            if let (Ok(s), Ok(m)) = (p[1].parse(), p[2].parse()) {
                out.insert(p[0].to_string(), (s, m));
            }
        }
    }
    out
}

/// Builds pyramids for `files` (paths relative to `library`) into `store`
/// with `threads` workers. Safe to stop at any moment and run again.
pub fn backfill(
    library: &Path,
    files: &[String],
    store: &ThumbStore,
    threads: usize,
    stop: &AtomicBool,
) -> Result<BackfillReport, String> {
    let started = Instant::now();
    let ledger_path = store.root().join("backfill.ledger");
    let done = load_ledger(&ledger_path);
    let scratch = store.root().join("scratch");
    dest::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let next = AtomicUsize::new(0);
    let already = AtomicU64::new(0);
    let failed = AtomicU64::new(0);
    let threads = threads.max(1);
    let (tx, rx) = sync_channel::<(String, u64, u128, Pyramid, bool, u64)>(threads * 4);
    let mut report = BackfillReport {
        files: files.len() as u64,
        ..Default::default()
    };
    std::thread::scope(|s| -> Result<(), String> {
        for w in 0..threads {
            let tx = tx.clone();
            let (next, already, failed, done, scratch) =
                (&next, &already, &failed, &done, &scratch);
            s.spawn(move || loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(rel) = files.get(i) else { break };
                let mut path = library.to_path_buf();
                for part in rel.split('/') {
                    path.push(part);
                }
                let Ok(meta) = std::fs::metadata(&path) else {
                    failed.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                let (_, mtime_ns) = mtime_secs(&meta);
                if done.get(rel) == Some(&(meta.len(), mtime_ns)) {
                    already.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                match build(&path, rel, scratch, (w as u64) << 40 | i as u64) {
                    Ok((p, emb, n)) => {
                        if tx
                            .send((rel.clone(), meta.len(), mtime_ns, p, emb, n))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(_) => {
                        failed.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
        drop(tx);
        let mut ledger = dest::open_append(&ledger_path).map_err(|e| e.to_string())?;
        let mut pending: HashMap<i32, Vec<(String, u64, u128, Pyramid)>> = HashMap::new();
        let mut pending_n = 0;
        let mut touched = HashSet::new();
        let mut flush = |pending: &mut HashMap<i32, Vec<(String, u64, u128, Pyramid)>>,
                         report: &mut BackfillReport|
         -> Result<(), String> {
            let mut lines = String::new();
            for (day, items) in pending.drain() {
                let pyramids: Vec<Pyramid> = items.iter().map(|x| x.3.clone()).collect();
                report.added += store.commit_day(day, &pyramids)? as u64;
                touched.insert(day);
                for (rel, size, m, p) in items {
                    let hex: String = p.key.iter().map(|b| format!("{b:02x}")).collect();
                    lines.push_str(&format!("{rel}\t{size}\t{m}\t{hex}\n"));
                }
            }
            ledger
                .write_all(lines.as_bytes())
                .map_err(|e| e.to_string())?;
            ledger.sync_all().map_err(|e| e.to_string())
        };
        for (rel, size, m, p, emb, n) in rx {
            report.bytes_read += n;
            report.from_embedded_preview += emb as u64;
            for l in 0..LEVELS {
                report.level_bytes[l] += p.levels[l].len() as u64;
            }
            pending
                .entry(day_of(p.time))
                .or_default()
                .push((rel, size, m, p));
            pending_n += 1;
            if pending_n >= COMMIT_EVERY {
                flush(&mut pending, &mut report)?;
                pending_n = 0;
            }
        }
        flush(&mut pending, &mut report)?;
        drop(flush);
        store.finish(&touched)
    })?;
    report.already_done = already.load(Ordering::Relaxed);
    report.failed = failed.load(Ordering::Relaxed);
    report.seconds = started.elapsed().as_secs_f64();
    Ok(report)
}

/// Default worker count: one per core, at least one.
pub fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}
