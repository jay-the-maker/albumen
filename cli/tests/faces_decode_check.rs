// SPDX-License-Identifier: Apache-2.0

//! `albumen faces decode-check` reports size and corner colour and writes nothing.

use std::fs;
use std::process::Command;

#[cfg(feature = "onnx")]
#[test]
fn decode_check_prints_corners_and_leaves_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("quadrants.jpg");
    let image = quadrants(64, 48);
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95)
        .encode(image.as_raw(), 64, 48, image::ExtendedColorType::Rgb8)
        .unwrap();
    fs::write(&path, &bytes).unwrap();
    let before = fs::read(&path).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_albumen"))
        .arg("faces")
        .arg("decode-check")
        .arg(&path)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{text}");
    assert!(text.contains("64x48"), "{text}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let line = stdout.lines().next().expect("one line");
    let tl = channel_triplet(line, "tl ");
    let br = channel_triplet(line, "br ");
    assert!(
        tl[0] > 160 && tl[1] < 80 && tl[2] < 80,
        "top-left should stay red, saw {tl:?} in {line}"
    );
    assert!(
        br[0] > 180 && br[1] > 180 && br[2] > 180,
        "bottom-right should stay white, saw {br:?} in {line}"
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[cfg(feature = "onnx")]
fn quadrants(width: u32, height: u32) -> image::RgbImage {
    let mut image = image::RgbImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let color = match (x < width / 2, y < height / 2) {
                (true, true) => image::Rgb([220, 10, 10]),
                (false, true) => image::Rgb([10, 220, 10]),
                (true, false) => image::Rgb([10, 10, 220]),
                (false, false) => image::Rgb([240, 240, 240]),
            };
            image.put_pixel(x, y, color);
        }
    }
    image
}

#[cfg(feature = "onnx")]
fn channel_triplet(line: &str, label: &str) -> [u8; 3] {
    let rest = line
        .split(label)
        .nth(1)
        .unwrap_or_else(|| panic!("missing {label} in {line}"));
    let numbers: Vec<u8> = rest
        .split(|ch: char| !ch.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .take(3)
        .map(|part| part.parse().expect("channel"))
        .collect();
    assert_eq!(numbers.len(), 3, "{line}");
    [numbers[0], numbers[1], numbers[2]]
}
