// SPDX-License-Identifier: Apache-2.0

//! Scale bench for the packed thumbnail store.
//!
//!   thumb_scale browse <dir> [scenario ...]   flat-latency check
//!   thumb_scale backfill <dir> <files> <threads>  throughput on synthetic JPEGs
//!
//! Scenarios: 10k, 1M, family-60M (20 people, about 6M files a year for 10
//! years), 100M. Index entries are full size; each day's packs hold 16 real
//! pyramids that the entries share, so every read below is a real read of a
//! real record. Everything is synthetic and lives under <dir>.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use albumen_ingest::thumbpack::*;
use albumen_mcp::thumb_backfill;
use image::{DynamicImage, RgbImage};
use sha2::{Digest, Sha256};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn synthetic_image(w: u32, h: u32, seed: u64) -> DynamicImage {
    let mut r = Rng(seed | 1);
    let (a, b, c) = (r.next() % 255, r.next() % 255, r.next() % 255);
    let img = RgbImage::from_fn(w, h, |x, y| {
        let n = ((x * 7 + y * 13) ^ (x / 9 * y / 11)) as u64;
        image::Rgb([
            ((x as u64 * 255 / w as u64 + a) % 256) as u8,
            ((y as u64 * 255 / h as u64 + b) % 256) as u8,
            ((n + c) % 256) as u8,
        ])
    });
    DynamicImage::ImageRgb8(img)
}

fn shared_pyramids(n: usize) -> Vec<Pyramid> {
    (0..n)
        .map(|i| {
            let img = synthetic_image(1024, 768, i as u64 + 7);
            Pyramid {
                key: Sha256::digest((i as u64).to_le_bytes()).into(),
                time: 0,
                levels: thumb_backfill::levels_from_image(&img).unwrap(),
            }
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn evict(path: &Path) {
    use std::os::fd::AsRawFd;
    if let Ok(f) = std::fs::File::open(path) {
        unsafe {
            libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
        }
    }
}
#[cfg(not(target_os = "linux"))]
fn evict(_: &Path) {}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p) as usize]
}

fn dir_bytes(dir: &Path, name: &str) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(name))
            {
                total += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}

fn build_scenario(root: &Path, entries: u64, first_day: i32, days: i32, shared: &[Pyramid]) {
    let store = ThumbStore::open(root).unwrap();
    let per_day = entries / days as u64;
    let extra = entries % days as u64;
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    std::thread::scope(|s| {
        for t in 0..threads {
            let store = &store;
            s.spawn(move || {
                let mut d = t as i32;
                while d < days {
                    let n = per_day + if (d as u64) < extra { 1 } else { 0 };
                    write_synthetic_day(store, first_day + d, n as usize, shared).unwrap();
                    d += threads as i32;
                }
            });
        }
    });
    let touched: HashSet<i32> = (0..days).map(|d| first_day + d).collect();
    store.finish(&touched).unwrap();
}

const SCREEN: usize = 200;

fn browse(dir: &Path, names: &[String]) {
    let shared = shared_pyramids(16);
    let lv: Vec<usize> = (0..LEVELS).map(|l| shared[0].levels[l].len()).collect();
    println!("shared record sizes (bytes) color/grid: {lv:?}");
    let start = days_from_civil(2000, 1, 1);
    let scenarios: Vec<(&str, u64, i32)> = vec![
        ("10k", 10_000, 365),
        ("1M", 1_000_000, 3_650),
        ("family-60M", 60_000_000, 3_653),
        ("100M", 100_000_000, 10_957),
    ];
    println!("scenario | entries | days | build s | open ms | index B/item | warm p50/p99 ms | cold p50/p99 ms | items/screen");
    for (name, entries, days) in scenarios {
        if !names.is_empty() && !names.iter().any(|n| n == name) {
            continue;
        }
        let root = dir.join(name);
        let t = Instant::now();
        if !root.join("calendar.bin").is_file() {
            build_scenario(&root, entries, start, days, &shared);
        }
        let build_s = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let b = Browser::open(&root).unwrap();
        let open_ms = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(b.total(), entries);
        let index_bytes = dir_bytes(&root.join("index"), ".idx")
            + std::fs::metadata(root.join("calendar.bin")).unwrap().len();
        let mut rng = Rng(0x5eed ^ entries);
        let mut run = |cold: bool| {
            let mut lat = Vec::new();
            let mut shown = 0;
            for _ in 0..400 {
                let day = start + (rng.next() % days as u64) as i32;
                if cold {
                    for d in [day, day + 1] {
                        let f = b.day_files(d);
                        evict(&f.index);
                        evict(f.pack(1));
                    }
                }
                let t = Instant::now();
                let s = b.screen_at_day(day, SCREEN).unwrap();
                let thumbs = b.load(&s, 1);
                lat.push(t.elapsed().as_secs_f64() * 1e3);
                assert!(
                    thumbs.iter().all(|t| t.is_some()),
                    "every thumbnail verified"
                );
                shown += thumbs.len();
            }
            (pct(&mut lat.clone(), 0.5), pct(&mut lat, 0.99), shown / 400)
        };
        let _ = run(false);
        let (w50, w99, per) = run(false);
        let (c50, c99, _) = run(true);
        println!(
            "{name} | {entries} | {days} | {build_s:.1} | {open_ms:.2} | {:.1} | {w50:.3}/{w99:.3} | {c50:.3}/{c99:.3} | {per}",
            index_bytes as f64 / entries as f64
        );
        if name == "family-60M" || names.iter().any(|n| n == "overview") {
            let y0 = civil_from_days(start).0;
            let y1 = civil_from_days(start + days - 1).0;
            let mut lat = Vec::new();
            let mut cold = Vec::new();
            let mut sw = 0;
            for i in 0..40 {
                if i % 2 == 1 {
                    for y in y0..=y1 {
                        evict(&root.join("overview").join(format!("{y:04}.colors")));
                    }
                }
                let t = Instant::now();
                let ov = b.overview(y0, y1);
                let ms = t.elapsed().as_secs_f64() * 1e3;
                sw = ov.iter().map(|d| d.2.len()).sum::<usize>();
                if i % 2 == 1 {
                    cold.push(ms)
                } else {
                    lat.push(ms)
                }
            }
            let ov_bytes = (y0..=y1)
                .map(|y| {
                    std::fs::metadata(root.join("overview").join(format!("{y:04}.colors")))
                        .map(|m| m.len())
                        .unwrap_or(0)
                })
                .sum::<u64>();
            println!(
                "{name} decade overview {y0}-{y1}: {sw} colors from {ov_bytes} bytes; warm p50 {:.3} ms, cold p50 {:.3} ms",
                pct(&mut lat, 0.5),
                pct(&mut cold, 0.5)
            );
        }
    }
}

fn exif_app1(time: &str) -> Vec<u8> {
    // Little-endian TIFF: IFD0 with one ExifIFD pointer; ExifIFD with
    // DateTimeOriginal.
    let mut t = b"II*\0".to_vec();
    t.extend_from_slice(&8u32.to_le_bytes());
    t.extend_from_slice(&1u16.to_le_bytes());
    t.extend_from_slice(&0x8769u16.to_le_bytes());
    t.extend_from_slice(&4u16.to_le_bytes());
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(&26u32.to_le_bytes());
    t.extend_from_slice(&0u32.to_le_bytes());
    t.extend_from_slice(&1u16.to_le_bytes());
    t.extend_from_slice(&0x9003u16.to_le_bytes());
    t.extend_from_slice(&2u16.to_le_bytes());
    t.extend_from_slice(&20u32.to_le_bytes());
    t.extend_from_slice(&44u32.to_le_bytes());
    t.extend_from_slice(&0u32.to_le_bytes());
    t.extend_from_slice(time.as_bytes());
    t.push(0);
    let mut seg = vec![0xFF, 0xE1];
    seg.extend_from_slice(&((t.len() + 8) as u16).to_be_bytes());
    seg.extend_from_slice(b"Exif\0\0");
    seg.extend_from_slice(&t);
    seg
}

fn make_jpegs(dir: &Path, n: usize) -> Vec<String> {
    let lib = dir.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    let names: Vec<String> = (0..n)
        .map(|i| format!("{:04}/IMG_{i:05}.JPG", 2010 + i % 12))
        .collect();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    std::thread::scope(|s| {
        for t in 0..threads {
            let (names, lib) = (&names, &lib);
            s.spawn(move || {
                for i in (t..names.len()).step_by(threads) {
                    let p = lib.join(&names[i]);
                    if p.is_file() {
                        continue;
                    }
                    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                    let img = synthetic_image(4032, 3024, i as u64 + 99).to_rgb8();
                    let mut body = Vec::new();
                    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut body, 88)
                        .encode_image(&img)
                        .unwrap();
                    let time = format!(
                        "{:04}:{:02}:{:02} 12:{:02}:00",
                        2010 + i % 12,
                        1 + i % 12,
                        1 + i % 28,
                        i % 60
                    );
                    let mut out = body[..2].to_vec();
                    out.extend(exif_app1(&time));
                    out.extend_from_slice(&body[2..]);
                    std::fs::write(&p, out).unwrap();
                }
            });
        }
    });
    names
}

fn backfill(dir: &Path, n: usize, threads: usize) {
    let t = Instant::now();
    let names = make_jpegs(dir, n);
    println!(
        "synthetic 12 MP JPEGs ready: {n} in {:.1} s",
        t.elapsed().as_secs_f64()
    );
    let lib = dir.join("library");
    let lib_bytes: u64 = names
        .iter()
        .map(|p| std::fs::metadata(lib.join(p)).unwrap().len())
        .sum();
    let store_root = dir.join(format!("store-t{threads}"));
    let store = ThumbStore::open(&store_root).unwrap();
    let stop = AtomicBool::new(false);
    let r = thumb_backfill::backfill(&lib, &names, &store, threads, &stop).unwrap();
    println!(
        "backfill threads={threads}: {} files, {} added, {} failed, {:.1} s, {:.1} files/s, {:.1} MiB/s read; bytes/item color {:.0}, grid {:.0}",
        r.files,
        r.added,
        r.failed,
        r.seconds,
        r.added as f64 / r.seconds,
        lib_bytes as f64 / r.seconds / 1048576.0,
        r.level_bytes[0] as f64 / r.added.max(1) as f64,
        r.level_bytes[1] as f64 / r.added.max(1) as f64
    );
    let r2 = thumb_backfill::backfill(&lib, &names, &store, threads, &stop).unwrap();
    println!(
        "rerun (resume): {} already done, {} added, {:.2} s",
        r2.already_done, r2.added, r2.seconds
    );
    let b = Browser::open(&store_root).unwrap();
    println!(
        "browse total after backfill: {} (original reads: one per file)",
        b.total()
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(
        args.get(2)
            .expect("usage: thumb_scale browse|backfill <dir> ..."),
    );
    match args[1].as_str() {
        "browse" => browse(&dir, &args[3..]),
        "backfill" => backfill(&dir, args[3].parse().unwrap(), args[4].parse().unwrap()),
        other => panic!("unknown mode {other}"),
    }
}
