// SPDX-License-Identifier: Apache-2.0

//! Average linkage must not let one bridging face chain two groups.
//! The CSV stays free of embeddings.

use std::fs;

use albumen_mcp::faces::export::{
    export_with, FaceEncoder, FaceHit, Request, CSV_HEADER, SFACE_COSINE_THRESHOLD,
};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, RgbImage};

struct Scripted {
    embeddings: Vec<Vec<f32>>,
    calls: usize,
}

impl FaceEncoder for Scripted {
    fn encode(&mut self, _image: &RgbImage) -> Result<Vec<FaceHit>, String> {
        let embedding = self.embeddings[self.calls].clone();
        self.calls += 1;
        Ok(vec![FaceHit {
            x: 0.0,
            y: 0.0,
            w: 4.0,
            h: 4.0,
            confidence: 0.9,
            embedding,
        }])
    }
}

#[test]
fn a_bridge_face_does_not_chain_three_groups() {
    let a = vec![1.0f32, 0.0, 0.0];
    let b = vec![0.8, 0.6, 0.0];
    let y = (1.0f32 - 0.05 * 0.05 - 0.6 * 0.6).sqrt();
    let c = vec![0.05, 0.6, y];
    let ab = dot(&a, &b);
    let bc = dot(&b, &c);
    let ac = dot(&a, &c);
    assert!(ab >= SFACE_COSINE_THRESHOLD && bc >= SFACE_COSINE_THRESHOLD);
    assert!((ac + bc) / 2.0 < SFACE_COSINE_THRESHOLD);

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("photos");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.jpg"), jpeg([255, 0, 0])).unwrap();
    fs::write(root.join("b.jpg"), jpeg([0, 255, 0])).unwrap();
    fs::write(root.join("c.jpg"), jpeg([0, 0, 255])).unwrap();
    let out = tmp.path().join("out");
    let data = tmp.path().join("data");
    let mut encoder = Scripted {
        embeddings: vec![a, b.clone(), c],
        calls: 0,
    };
    let report = export_with(
        &Request {
            roots: std::slice::from_ref(&root),
            out: &out,
            data_dir: &data,
            model_id: "mock",
        },
        &mut encoder,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(encoder.calls, 3);
    let csv = fs::read_to_string(&report.csv).unwrap();
    assert!(!csv.contains("embedding"), "{csv}");
    assert!(!csv.contains("0.798"), "{csv}");
    let rows = csv
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| line.split(',').map(str::to_string).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert_eq!(rows[0], CSV_HEADER.split(',').collect::<Vec<_>>());
    let cluster = |name: &str| {
        rows.iter()
            .find(|row| row[1] == name)
            .unwrap()
            .get(7)
            .unwrap()
            .clone()
    };
    assert_eq!(cluster("a.jpg"), cluster("b.jpg"));
    assert_ne!(cluster("a.jpg"), cluster("c.jpg"));
    let embeddings = fs::read_to_string(&report.embeddings).unwrap();
    assert!(embeddings.contains("0.8"), "{embeddings}");
}

fn dot(left: &[f32], right: &[f32]) -> f32 {
    left.iter().zip(right).map(|(a, b)| a * b).sum()
}

fn jpeg(color: [u8; 3]) -> Vec<u8> {
    let image = RgbImage::from_pixel(8, 8, image::Rgb(color));
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut bytes, 90);
    encoder
        .encode(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    bytes
}
