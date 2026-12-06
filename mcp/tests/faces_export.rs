// SPDX-License-Identifier: Apache-2.0

//! Face export on synthetic pixels. Photo roots stay byte-for-byte.
//!
//! The stand-in encoder never loads YuNet or SFace. A mismatched model file
//! is refused before a session would be built.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use albumen_ingest::sha256_hex;
use albumen_mcp::faces::export::{
    export_with, prepare_pinned_models, verify_model_file, write_missing_crops, FaceEncoder,
    FaceHit, Request, CSV_HEADER,
};
use albumen_mcp::faces::YUNET_SHA256;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ExtendedColorType, ImageFormat, Rgb, RgbImage};

const MTIME_1999: u64 = 915_148_800;
const MTIME_2022: u64 = 1_654_041_600;

struct Paint {
    calls: usize,
    seen: Vec<(u32, u32, [u8; 3])>,
}

impl FaceEncoder for Paint {
    fn encode(&mut self, image: &RgbImage) -> Result<Vec<FaceHit>, String> {
        self.calls += 1;
        let (width, height) = image.dimensions();
        let corner = image.get_pixel(0, 0).0;
        self.seen.push((width, height, corner));
        let embedding = primary(corner);
        if embedding == [0.0, 0.0, 0.0] {
            return Ok(Vec::new());
        }
        let confidence = if width > 1 {
            let marker = image.get_pixel(1, 0).0;
            let max = marker[0].max(marker[1]).max(marker[2]) as f32 / 255.0;
            if max == 0.0 {
                0.5
            } else {
                max
            }
        } else {
            0.5
        };
        Ok(vec![FaceHit {
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
            confidence,
            embedding: embedding.to_vec(),
        }])
    }
}

#[test]
fn export_leaves_every_photo_root_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("photos");
    let out = tmp.path().join("out");
    let data = tmp.path().join("data");
    fs::create_dir_all(root.join("trip")).unwrap();

    for (name, marker) in [
        ("r0.png", 10u8),
        ("r1.png", 20),
        ("r2.png", 30),
        ("r4.png", 50),
        ("r5.png", 60),
    ] {
        write_png(
            &root.join(name),
            paint(16, 16, [255, 0, 0], [marker, 0, 0]),
            Some("2022:03:04 05:06:07"),
            MTIME_1999,
        );
    }
    write_png(
        &root.join("trip/r3.png"),
        paint(16, 16, [255, 0, 0], [40, 0, 0]),
        Some("2022:08:09 10:11:12"),
        MTIME_1999,
    );
    write_jpeg(
        &root.join("blue.jpg"),
        paint(16, 16, [0, 0, 255], [0, 0, 200]),
        Some("2022:01:02 03:04:05"),
        1,
        MTIME_1999,
    );
    let mut turned = RgbImage::from_pixel(4, 2, Rgb([0, 0, 0]));
    turned.put_pixel(0, 0, Rgb([255, 0, 0]));
    turned.put_pixel(1, 0, Rgb([255, 0, 0]));
    turned.put_pixel(0, 1, Rgb([0, 255, 0]));
    write_jpeg(
        &root.join("turned.jpg"),
        turned,
        Some("2022:12:01 00:00:00"),
        6,
        MTIME_1999,
    );
    write_jpeg(
        &root.join("comma,name.jpg"),
        paint(16, 16, [255, 0, 0], [80, 0, 0]),
        None,
        1,
        MTIME_2022,
    );
    write_png(
        &root.join("plain.png"),
        paint(16, 16, [0, 128, 0], [0, 40, 0]),
        None,
        MTIME_2022,
    );
    fs::write(root.join("IMG.HEIC"), b"not-a-heic").unwrap();
    fs::write(root.join("clip.mov"), b"not-a-video").unwrap();
    fs::write(root.join("IMG.dng"), b"not-a-raw").unwrap();
    fs::write(root.join("IMG.CR3"), b"not-a-cr3").unwrap();
    fs::write(root.join("note.xmp"), b"sidecar").unwrap();
    set_mtime(&root.join("IMG.HEIC"), MTIME_1999);
    set_mtime(&root.join("clip.mov"), MTIME_1999);
    set_mtime(&root.join("IMG.dng"), MTIME_1999);
    set_mtime(&root.join("IMG.CR3"), MTIME_1999);
    set_mtime(&root.join("note.xmp"), MTIME_1999);
    set_mtime(&root.join("trip"), MTIME_1999);
    set_mtime(&root, MTIME_1999);

    let before = signature(&root);
    let mut paint = Paint {
        calls: 0,
        seen: Vec::new(),
    };
    let mut logs = Vec::new();
    let report = export_with(
        &Request {
            roots: std::slice::from_ref(&root),
            out: &out,
            data_dir: &data,
            model_id: "mock",
        },
        &mut paint,
        &mut |line| logs.push(line.to_string()),
    )
    .unwrap();
    assert_eq!(signature(&root), before, "photo root changed");
    assert_eq!(paint.calls, 10, "decoded stills");
    assert_eq!(report.stills, 10);
    assert_eq!(report.faces, 10);
    assert_eq!(report.clusters, 5);
    assert_eq!(report.skipped_heic, 1);
    assert_eq!(report.skipped_cr3, 1);
    assert_eq!(report.skipped_dng, 1);
    assert_eq!(report.skipped_video, 1);
    assert!(report.embeddings.starts_with(&data));
    assert!(report.csv.starts_with(&out));
    assert!(
        paint.seen.iter().any(|&(width, height, pixel)| {
            width == 2
                && height == 4
                && pixel[1] > pixel[0]
                && pixel[1] > pixel[2]
                && pixel[1] > 200
        }),
        "orientation 6 should present the green corner, saw {:?}",
        paint.seen
    );
    assert!(
        paint
            .seen
            .iter()
            .all(|&(width, height, pixel)| !(width == 4 && height == 2 && pixel == [255, 0, 0])),
        "the stored portrait pixels were passed through unrotated: {:?}",
        paint.seen
    );

    let log = logs.join("\n");
    #[cfg(not(target_os = "macos"))]
    {
        assert!(
            log.contains("skipped HEIC: 1 (this build reads JPEG and PNG)"),
            "{log}"
        );
        assert!(
            log.contains("skipped CR3: 1 (this build reads JPEG and PNG)"),
            "{log}"
        );
        assert!(
            log.contains("skipped DNG: 1 (this build reads JPEG and PNG)"),
            "{log}"
        );
    }
    #[cfg(target_os = "macos")]
    {
        assert!(log.lines().any(|line| line == "skipped HEIC: 1"), "{log}");
        assert!(log.lines().any(|line| line == "skipped CR3: 1"), "{log}");
        assert!(log.lines().any(|line| line == "skipped DNG: 1"), "{log}");
    }
    assert!(
        log.contains("skipping clip.mov: video is not read for still-image face candidates"),
        "{log}"
    );
    assert!(!log.contains("note.xmp"), "{log}");

    let csv_text = fs::read_to_string(&report.csv).unwrap();
    assert!(!csv_text.contains("255.0"), "{csv_text}");
    assert!(!csv_text.contains("embedding"), "{csv_text}");
    let rows = parse_csv(&csv_text);
    assert_eq!(rows[0], CSV_HEADER.split(',').collect::<Vec<_>>());
    let data_rows = &rows[1..];
    assert_eq!(data_rows.len(), 10);
    for row in data_rows {
        assert_eq!(row.len(), 10, "{row:?}");
        assert!(row[9].is_empty(), "{row:?}");
        assert!(row[7].starts_with(&format!("{}-c", row[2])), "{row:?}");
        assert!(
            row[7]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_ascii_digit()),
            "{row:?}"
        );
    }
    let by_path = rows_by_path(data_rows);
    assert_eq!(by_path["blue.jpg"][2], "2022");
    assert_eq!(by_path["blue.jpg"][7], "2022-c001");
    for path in [
        "r0.png",
        "r1.png",
        "r2.png",
        "r4.png",
        "r5.png",
        "trip/r3.png",
    ] {
        assert_eq!(by_path[path][2], "2022", "{path}");
        assert_eq!(by_path[path][7], "2022-c002", "{path}");
        assert_eq!(&by_path[path][3..7], &["1", "2", "3", "4"], "{path}");
    }
    assert_eq!(by_path["r0.png"][8], format!("{:.6}", 10.0 / 255.0));
    assert_eq!(by_path["turned.jpg"][2], "2022");
    assert_eq!(by_path["turned.jpg"][7], "2022-c003");
    assert_eq!(by_path["comma,name.jpg"][2], "undated");
    assert_eq!(by_path["comma,name.jpg"][7], "undated-c001");
    assert!(csv_text.contains("\"comma,name.jpg\""));
    assert_eq!(by_path["plain.png"][2], "undated");
    assert_eq!(by_path["plain.png"][7], "undated-c002");

    let r0 = sha256_hex(&root.join("r0.png")).unwrap();
    let red_crops = list_files(&out.join("crops/2022/2022-c002"));
    assert_eq!(red_crops.len(), 5, "{red_crops:?}");
    assert!(
        red_crops.iter().all(|name| !name.starts_with(&r0[..12])),
        "lowest-confidence face was cropped: {red_crops:?}"
    );
    assert_eq!(list_files(&out.join("crops/2022/2022-c001")).len(), 1);
    assert_eq!(list_files(&out.join("crops/2022/2022-c003")).len(), 1);
    assert_eq!(list_files(&out.join("crops/undated/undated-c001")).len(), 1);
    assert_eq!(list_files(&out.join("crops/undated/undated-c002")).len(), 1);
    for name in &red_crops {
        assert!(name.ends_with("-0.jpg"), "{name}");
        assert_eq!(name.len(), 12 + "-0.jpg".len());
    }

    let embeddings = fs::read_to_string(&report.embeddings).unwrap();
    assert!(embeddings.contains("255.0"), "{embeddings}");
    let doc: serde_json::Value = serde_json::from_str(&embeddings).unwrap();
    assert_eq!(doc["model_id"], "mock");
    let threshold = doc["cosine_threshold"].as_f64().unwrap();
    assert!((threshold - 0.363).abs() < 1e-6, "{threshold}");
    assert_eq!(doc["faces"].as_array().unwrap().len(), 10);
    assert!(doc["faces"]
        .as_array()
        .unwrap()
        .iter()
        .any(|face| face["embedding"] == serde_json::json!([255.0, 0.0, 0.0])));

    let report_again = export_with(
        &Request {
            roots: std::slice::from_ref(&root),
            out: &out,
            data_dir: &data,
            model_id: "mock",
        },
        &mut paint,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(paint.calls, 10, "the second run should reuse embeddings");
    assert_eq!(report_again.cached, 10);
    assert_eq!(report_again.encoded, 0);
    assert_eq!(report_again.faces, 10);
    assert_eq!(
        signature(&root),
        before,
        "photo root changed on the second run"
    );
}

#[test]
fn a_model_hash_mismatch_refuses_before_load_and_leaves_the_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("photos");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.jpg"), b"jpeg-bytes").unwrap();
    set_mtime(&root.join("a.jpg"), MTIME_1999);
    set_mtime(&root, MTIME_1999);
    let before = signature(&root);
    let models = tmp.path().join("models");
    fs::create_dir(&models).unwrap();
    let path = models.join("face_detection_yunet_2023mar.onnx");
    fs::write(&path, b"nope").unwrap();
    let bad = fs::read(&path).unwrap();
    let fetched = AtomicBool::new(false);
    let err = prepare_pinned_models(
        &models,
        true,
        &|_| {
            fetched.store(true, Ordering::Relaxed);
            Ok(b"unused".to_vec())
        },
        &mut |_| {},
    )
    .unwrap_err();
    assert!(
        !fetched.load(Ordering::Relaxed),
        "a mismatched file must not be downloaded over"
    );
    assert!(err.contains("does not match"), "{err}");
    assert!(err.contains(YUNET_SHA256), "{err}");
    let got = sha256_hex(&path).unwrap();
    assert!(err.contains(&got), "{err}");
    assert_eq!(fs::read(&path).unwrap(), bad);
    let verify = verify_model_file(&path, YUNET_SHA256).unwrap_err();
    assert!(
        verify.contains(&got) && verify.contains(YUNET_SHA256),
        "{verify}"
    );
    assert_eq!(signature(&root), before);
}

#[test]
fn an_output_inside_a_root_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("photos");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.jpg"), b"jpeg-bytes").unwrap();
    set_mtime(&root, MTIME_1999);
    set_mtime(&root.join("a.jpg"), MTIME_1999);
    let before = signature(&root);
    let mut paint = Paint {
        calls: 0,
        seen: Vec::new(),
    };
    let err = export_with(
        &Request {
            roots: std::slice::from_ref(&root),
            out: &root.join("out"),
            data_dir: &tmp.path().join("data"),
            model_id: "mock",
        },
        &mut paint,
        &mut |_| {},
    )
    .unwrap_err();
    assert!(err.contains("read-only"), "{err}");
    assert_eq!(paint.calls, 0);
    assert!(!root.join("out").exists());
    assert_eq!(signature(&root), before);

    let err = export_with(
        &Request {
            roots: std::slice::from_ref(&root),
            out: &tmp.path().join("out"),
            data_dir: &root.join("data"),
            model_id: "mock",
        },
        &mut paint,
        &mut |_| {},
    )
    .unwrap_err();
    assert!(err.contains("read-only"), "{err}");
    assert!(!root.join("data").exists());
    assert_eq!(signature(&root), before);
}

#[test]
fn two_roots_keep_their_bytes_and_prefix_shared_names() {
    let tmp = tempfile::tempdir().unwrap();
    let one = tmp.path().join("one");
    let two = tmp.path().join("two");
    fs::create_dir(&one).unwrap();
    fs::create_dir(&two).unwrap();
    write_jpeg(
        &one.join("a.jpg"),
        paint(16, 16, [255, 0, 0], [30, 0, 0]),
        Some("2020:01:01 00:00:00"),
        1,
        MTIME_1999,
    );
    write_png(
        &two.join("a.png"),
        paint(16, 16, [0, 255, 0], [0, 30, 0]),
        Some("2020:01:01 00:00:00"),
        MTIME_1999,
    );
    set_mtime(&one, MTIME_1999);
    set_mtime(&two, MTIME_1999);
    let before_one = signature(&one);
    let before_two = signature(&two);
    let mut paint = Paint {
        calls: 0,
        seen: Vec::new(),
    };
    let report = export_with(
        &Request {
            roots: &[one.clone(), two.clone()],
            out: &tmp.path().join("out"),
            data_dir: &tmp.path().join("data"),
            model_id: "mock",
        },
        &mut paint,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(signature(&one), before_one);
    assert_eq!(signature(&two), before_two);
    let csv = fs::read_to_string(report.csv).unwrap();
    assert!(csv.contains("one/a.jpg"), "{csv}");
    assert!(csv.contains("two/a.png"), "{csv}");
    let rows = parse_csv(&csv);
    let by_path = rows_by_path(&rows[1..]);
    assert_eq!(by_path["one/a.jpg"][7], "2020-c001");
    assert_eq!(by_path["two/a.png"][7], "2020-c002");
}

#[test]
fn crops_only_fills_gaps_and_leaves_existing_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("photos");
    let out = tmp.path().join("out");
    let data = tmp.path().join("data");
    fs::create_dir_all(&root).unwrap();
    write_png(
        &root.join("red.png"),
        paint(16, 16, [255, 0, 0], [40, 0, 0]),
        Some("2022:03:04 05:06:07"),
        MTIME_1999,
    );
    write_png(
        &root.join("blue,name.png"),
        paint(16, 16, [0, 0, 255], [0, 0, 40]),
        Some("2022:03:04 05:06:07"),
        MTIME_1999,
    );
    set_mtime(&root, MTIME_1999);
    let before_root = signature(&root);
    let mut paint = Paint {
        calls: 0,
        seen: Vec::new(),
    };
    let report = export_with(
        &Request {
            roots: std::slice::from_ref(&root),
            out: &out,
            data_dir: &data,
            model_id: "mock",
        },
        &mut paint,
        &mut |_| {},
    )
    .unwrap();
    let csv_bytes = fs::read(&report.csv).unwrap();
    let mut crops = crop_jpegs(&out.join("crops"));
    assert_eq!(crops.len(), 2, "{crops:?}");
    let missing = crops.remove(0);
    let kept = crops.remove(0);
    let missing_bytes = fs::read(&missing).unwrap();
    fs::remove_file(&missing).unwrap();
    fs::write(&kept, b"KEEP").unwrap();
    let outside = tmp.path().join("outside.txt");
    fs::write(&outside, b"stay").unwrap();

    let filled =
        write_missing_crops(std::slice::from_ref(&root), &out, &report.csv, &mut |_| {}).unwrap();
    assert_eq!(filled.written, 1);
    assert_eq!(filled.kept, 1);
    assert_eq!(filled.skipped, 0);
    assert_eq!(fs::read(&missing).unwrap(), missing_bytes);
    assert_eq!(fs::read(&kept).unwrap(), b"KEEP");
    assert_eq!(fs::read(&report.csv).unwrap(), csv_bytes);
    assert_eq!(signature(&root), before_root);
    assert_eq!(fs::read(&outside).unwrap(), b"stay");
    assert!(
        missing.starts_with(&out),
        "crop {} is outside {}",
        missing.display(),
        out.display()
    );

    let again = write_missing_crops(&[root], &out, &report.csv, &mut |_| {}).unwrap();
    assert_eq!(again.written, 0);
    assert_eq!(again.kept, 2);
    assert_eq!(again.skipped, 0);
    assert_eq!(fs::read(&missing).unwrap(), missing_bytes);
    assert_eq!(fs::read(&kept).unwrap(), b"KEEP");
    assert_eq!(fs::read(&report.csv).unwrap(), csv_bytes);
}

#[cfg(target_os = "macos")]
#[test]
fn a_heic_crop_uses_the_oriented_imageio_frame() {
    use albumen_mcp::faces::export::encode_heic_fixture;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("photos");
    let out = tmp.path().join("out");
    fs::create_dir_all(&root).unwrap();
    let stored = quadrants(64, 48);
    let bytes = encode_heic_fixture(&stored, 6, Some("2022:07:04 01:02:03")).unwrap();
    let heic = root.join("frame.heic");
    fs::write(&heic, &bytes).unwrap();
    let before = sha256_hex(&heic).unwrap();
    let mut encoder = TopLeftHalf { seen: None };
    let report = export_with(
        &Request {
            roots: &[root],
            out: &out,
            data_dir: &tmp.path().join("data"),
            model_id: "mock",
        },
        &mut encoder,
        &mut |_| {},
    )
    .unwrap();
    let (width, height) = encoder.seen.expect("HEIC was decoded for detection");
    assert!(
        height > width,
        "orientation 6 should be portrait at detection, got {width}x{height}"
    );
    let crops = crop_jpegs(&report.crops);
    assert_eq!(crops.len(), 1, "{crops:?}");
    assert!(crops[0].starts_with(&out));
    let crop = image::load_from_memory(&fs::read(&crops[0]).unwrap())
        .unwrap()
        .to_rgb8();
    let mean = mean_rgb(&crop);
    assert!(
        mean[2] > 140
            && mean[2] > mean[0].saturating_add(40)
            && mean[2] > mean[1].saturating_add(40),
        "the upright top-left crop should be blue, saw {mean:?}"
    );
    assert_eq!(sha256_hex(&heic).unwrap(), before);
}

#[cfg(target_os = "macos")]
struct TopLeftHalf {
    seen: Option<(u32, u32)>,
}

#[cfg(target_os = "macos")]
impl FaceEncoder for TopLeftHalf {
    fn encode(&mut self, image: &RgbImage) -> Result<Vec<FaceHit>, String> {
        let (width, height) = image.dimensions();
        self.seen = Some((width, height));
        Ok(vec![FaceHit {
            x: 0.0,
            y: 0.0,
            w: (width / 2) as f32,
            h: (height / 2) as f32,
            confidence: 0.9,
            embedding: vec![1.0, 0.0, 0.0],
        }])
    }
}

#[cfg(target_os = "macos")]
fn quadrants(width: u32, height: u32) -> RgbImage {
    let mut image = RgbImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let color = match (x < width / 2, y < height / 2) {
                (true, true) => Rgb([220, 10, 10]),
                (false, true) => Rgb([10, 220, 10]),
                (true, false) => Rgb([10, 10, 220]),
                (false, false) => Rgb([240, 240, 240]),
            };
            image.put_pixel(x, y, color);
        }
    }
    image
}

#[cfg(target_os = "macos")]
fn mean_rgb(image: &RgbImage) -> [u8; 3] {
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    for pixel in image.pixels() {
        sum[0] += u64::from(pixel.0[0]);
        sum[1] += u64::from(pixel.0[1]);
        sum[2] += u64::from(pixel.0[2]);
        count += 1;
    }
    [
        (sum[0] / count) as u8,
        (sum[1] / count) as u8,
        (sum[2] / count) as u8,
    ]
}

fn crop_jpegs(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    collect_jpegs(dir, &mut out);
    out.sort();
    out
}

fn collect_jpegs(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_jpegs(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("jpg") {
            out.push(path);
        }
    }
}

fn paint(width: u32, height: u32, corner: [u8; 3], marker: [u8; 3]) -> RgbImage {
    let mut image = RgbImage::from_pixel(width, height, Rgb(corner));
    if width > 1 {
        image.put_pixel(1, 0, Rgb(marker));
    }
    image
}

fn write_jpeg(path: &Path, image: RgbImage, datetime: Option<&str>, orientation: u16, mtime: u64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 90)
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    if datetime.is_some() || orientation != 1 {
        bytes = inject_exif(&bytes, orientation, datetime);
    }
    fs::write(path, bytes).unwrap();
    set_mtime(path, mtime);
}

fn write_png(path: &Path, image: RgbImage, datetime: Option<&str>, mtime: u64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut bytes = Vec::new();
    DynamicImage::ImageRgb8(image)
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .unwrap();
    if let Some(datetime) = datetime {
        bytes = inject_png_exif(&bytes, &exif_tiff(1, Some(datetime)));
    }
    fs::write(path, bytes).unwrap();
    set_mtime(path, mtime);
}

fn inject_png_exif(png: &[u8], tiff: &[u8]) -> Vec<u8> {
    let pos = png
        .windows(4)
        .position(|window| window == b"IEND")
        .expect("png iend");
    let start = pos - 4;
    let mut out = png[..start].to_vec();
    out.extend_from_slice(&png_chunk(b"eXIf", tiff));
    out.extend_from_slice(&png[start..]);
    out
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    let mut chunk = Vec::new();
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&crc32(&body).to_be_bytes());
    chunk
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = if crc & 1 == 1 { 0xedb8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

fn primary(pixel: [u8; 3]) -> [f32; 3] {
    let max = pixel[0].max(pixel[1]).max(pixel[2]);
    if max < 16 {
        return [0.0, 0.0, 0.0];
    }
    [
        if pixel[0] == max { 255.0 } else { 0.0 },
        if pixel[1] == max { 255.0 } else { 0.0 },
        if pixel[2] == max { 255.0 } else { 0.0 },
    ]
}

fn inject_exif(jpeg: &[u8], orientation: u16, datetime: Option<&str>) -> Vec<u8> {
    assert!(jpeg.starts_with(&[0xff, 0xd8]));
    let tiff = exif_tiff(orientation, datetime);
    let mut app = b"Exif\0\0".to_vec();
    app.extend_from_slice(&tiff);
    let mut out = Vec::with_capacity(jpeg.len() + app.len() + 4);
    out.extend_from_slice(&[0xff, 0xd8, 0xff, 0xe1]);
    out.extend_from_slice(&((app.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&app);
    out.extend_from_slice(&jpeg[2..]);
    out
}

fn exif_tiff(orientation: u16, datetime: Option<&str>) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(b"II");
    payload.extend_from_slice(&42u16.to_le_bytes());
    payload.extend_from_slice(&8u32.to_le_bytes());
    let entries: u16 = if datetime.is_some() { 2 } else { 1 };
    payload.extend_from_slice(&entries.to_le_bytes());
    payload.extend_from_slice(&0x0112u16.to_le_bytes());
    payload.extend_from_slice(&3u16.to_le_bytes());
    payload.extend_from_slice(&1u32.to_le_bytes());
    payload.extend_from_slice(&orientation.to_le_bytes());
    payload.extend_from_slice(&0u16.to_le_bytes());
    if datetime.is_some() {
        let exif_ifd = 8 + 2 + u32::from(entries) * 12 + 4;
        payload.extend_from_slice(&0x8769u16.to_le_bytes());
        payload.extend_from_slice(&4u16.to_le_bytes());
        payload.extend_from_slice(&1u32.to_le_bytes());
        payload.extend_from_slice(&exif_ifd.to_le_bytes());
    }
    payload.extend_from_slice(&0u32.to_le_bytes());
    if let Some(datetime) = datetime {
        payload.extend_from_slice(&1u16.to_le_bytes());
        let string_at = payload.len() as u32 + 12 + 4;
        payload.extend_from_slice(&0x9003u16.to_le_bytes());
        payload.extend_from_slice(&2u16.to_le_bytes());
        payload.extend_from_slice(&20u32.to_le_bytes());
        payload.extend_from_slice(&string_at.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(datetime.as_bytes());
        payload.push(0);
    }
    payload
}

fn set_mtime(path: &Path, secs: u64) {
    let file = if path.is_dir() {
        File::open(path).unwrap()
    } else {
        File::options().write(true).open(path).unwrap()
    };
    file.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

fn signature(root: &Path) -> BTreeMap<String, (String, SystemTime)> {
    let mut out = BTreeMap::new();
    let meta = fs::symlink_metadata(root).unwrap();
    out.insert(".".to_string(), (String::new(), meta.modified().unwrap()));
    walk_signature(root, root, &mut out);
    out
}

fn walk_signature(root: &Path, dir: &Path, out: &mut BTreeMap<String, (String, SystemTime)>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            out.insert(
                format!("dir:{rel}"),
                (String::new(), meta.modified().unwrap()),
            );
            walk_signature(root, &path, out);
        } else {
            out.insert(rel, (sha256_hex(&path).unwrap(), meta.modified().unwrap()));
        }
    }
}

fn parse_csv(text: &str) -> Vec<Vec<String>> {
    text.lines()
        .filter(|line| !line.is_empty())
        .map(parse_line)
        .collect()
}

fn parse_line(line: &str) -> Vec<String> {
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

fn rows_by_path(rows: &[Vec<String>]) -> BTreeMap<String, Vec<String>> {
    rows.iter()
        .map(|row| (row[1].clone(), row.clone()))
        .collect()
}

fn list_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("reading {}: {err}", dir.display()))
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}
