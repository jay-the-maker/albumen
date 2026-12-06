// SPDX-License-Identifier: Apache-2.0

//! ImageIO decode of synthetic HEIC and DNG fixtures.
//!
//! The pixels are generated here. Nothing in this file is a photograph of a
//! person. HEIC is written through ImageIO. DNG is an uncompressed TIFF, the
//! container ImageIO reads for a DNG still, with a DateTimeOriginal tag.

#[cfg(target_os = "macos")]
use albumen_mcp::faces::export::{decode_still, encode_heic_fixture, encode_tiff_fixture};
#[cfg(target_os = "macos")]
use image::{Rgb, RgbImage};

#[test]
fn synthetic_dng_bytes_carry_the_capture_date_and_a_red_corner() {
    let bytes = synthetic_dng();
    assert!(
        bytes
            .windows(19)
            .any(|window| window == b"2024:01:02 03:04:05"),
        "DateTimeOriginal missing from the synthetic DNG"
    );
    assert_eq!(&bytes[bytes.len() - 12..bytes.len() - 9], &[255, 0, 0]);
}

#[cfg(target_os = "macos")]
#[test]
fn imageio_decodes_a_synthetic_heic_and_applies_orientation() {
    let stored = half_red_half_green(64, 32);
    let bytes =
        encode_heic_fixture(&stored, 6, Some("2022:07:04 01:02:03")).expect("synthetic HEIC");
    let decoded = decode_still(&bytes, "heic").expect("ImageIO HEIC decode");
    assert_eq!(decoded.year.as_deref(), Some("2022"));
    let (width, height) = decoded.image.dimensions();
    assert!(
        height > width,
        "orientation 6 should turn the landscape fixture portrait, got {width}x{height}"
    );
    assert!(
        greenish(decoded.image.get_pixel(0, 0).0),
        "orientation 6 should bring the green half to the top left, saw {:?}",
        decoded.image.get_pixel(0, 0).0
    );
}

#[cfg(target_os = "macos")]
#[test]
fn imageio_decodes_an_imageio_tiff() {
    let stored = RgbImage::from_pixel(16, 16, Rgb([220, 20, 20]));
    let bytes =
        encode_tiff_fixture(&stored, 1, Some("2021:03:04 05:06:07")).expect("synthetic TIFF");
    let decoded = decode_still(&bytes, "tiff").expect("ImageIO TIFF decode");
    assert_eq!(decoded.year.as_deref(), Some("2021"));
    assert_eq!(decoded.image.dimensions(), (16, 16));
    assert!(
        reddish(decoded.image.get_pixel(0, 0).0),
        "the TIFF corner should stay red, saw {:?}",
        decoded.image.get_pixel(0, 0).0
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "ImageIO on macOS 27 returned no image for a hand-built DNG. A valid DNG bitstream is not synthesized here."]
fn imageio_decodes_a_synthetic_dng() {
    let bytes = synthetic_dng();
    let decoded = decode_still(&bytes, "dng").expect("ImageIO DNG decode");
    assert_eq!(decoded.year.as_deref(), Some("2024"));
    assert_eq!(decoded.image.dimensions(), (2, 2));
}

/// Four solid quadrants, large enough that a 180° turn or a mirror moves a
/// different colour into each corner. The 2×4 fixture could not show that.
#[cfg(target_os = "macos")]
#[test]
fn imageio_quadrants_stay_upright_for_heic_and_tiff() {
    let stored = four_quadrants(64, 48);
    for orientation in [1u16, 3, 6, 8] {
        let heic = encode_heic_fixture(&stored, orientation, None)
            .unwrap_or_else(|err| panic!("HEIC orientation {orientation}: {err}"));
        assert_quadrants("heic", &heic, orientation, 60);
        let tiff = encode_tiff_fixture(&stored, orientation, None)
            .unwrap_or_else(|err| panic!("TIFF orientation {orientation}: {err}"));
        assert_quadrants("tiff", &tiff, orientation, 12);
    }
}

#[cfg(target_os = "macos")]
fn assert_quadrants(kind: &str, bytes: &[u8], orientation: u16, tolerance: u8) {
    let decoded = decode_still(bytes, kind)
        .unwrap_or_else(|err| panic!("{kind} orientation {orientation}: {err}"));
    let expected = expected_frame(orientation);
    let (width, height) = decoded.image.dimensions();
    assert_eq!(
        (width, height),
        (expected.width, expected.height),
        "{kind} orientation {orientation} size"
    );
    let got = [
        (
            "top-left",
            mean_region(&decoded.image, false, false),
            expected.tl,
        ),
        (
            "top-right",
            mean_region(&decoded.image, true, false),
            expected.tr,
        ),
        (
            "bottom-left",
            mean_region(&decoded.image, false, true),
            expected.bl,
        ),
        (
            "bottom-right",
            mean_region(&decoded.image, true, true),
            expected.br,
        ),
    ];
    for (name, actual, want) in got {
        assert!(
            near(&actual, &want, tolerance),
            "{kind} orientation {orientation} {name}: got {actual:?}, want {want:?} ±{tolerance}"
        );
    }
}

#[cfg(target_os = "macos")]
struct Frame {
    width: u32,
    height: u32,
    tl: [u8; 3],
    tr: [u8; 3],
    bl: [u8; 3],
    br: [u8; 3],
}

#[cfg(target_os = "macos")]
fn expected_frame(orientation: u16) -> Frame {
    let red = [220, 10, 10];
    let green = [10, 220, 10];
    let blue = [10, 10, 220];
    let white = [240, 240, 240];
    // Stored 64×48: top-left red, top-right green, bottom-left blue, bottom-right white.
    // Orientation 6 is 90° clockwise. Orientation 8 is 270° clockwise.
    match orientation {
        1 => Frame {
            width: 64,
            height: 48,
            tl: red,
            tr: green,
            bl: blue,
            br: white,
        },
        3 => Frame {
            width: 64,
            height: 48,
            tl: white,
            tr: blue,
            bl: green,
            br: red,
        },
        6 => Frame {
            width: 48,
            height: 64,
            tl: blue,
            tr: red,
            bl: white,
            br: green,
        },
        8 => Frame {
            width: 48,
            height: 64,
            tl: green,
            tr: white,
            bl: red,
            br: blue,
        },
        _ => panic!("orientation {orientation} is not in this fixture"),
    }
}

#[cfg(target_os = "macos")]
fn four_quadrants(width: u32, height: u32) -> RgbImage {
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
fn mean_region(image: &RgbImage, right: bool, bottom: bool) -> [u8; 3] {
    let (width, height) = image.dimensions();
    let region_w = (width / 5).max(1);
    let region_h = (height / 5).max(1);
    let x0 = if right { width - region_w } else { 0 };
    let y0 = if bottom { height - region_h } else { 0 };
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    for y in y0..y0 + region_h {
        for x in x0..x0 + region_w {
            let pixel = image.get_pixel(x, y).0;
            sum[0] += u64::from(pixel[0]);
            sum[1] += u64::from(pixel[1]);
            sum[2] += u64::from(pixel[2]);
            count += 1;
        }
    }
    [
        (sum[0] / count) as u8,
        (sum[1] / count) as u8,
        (sum[2] / count) as u8,
    ]
}

#[cfg(target_os = "macos")]
fn near(actual: &[u8; 3], expected: &[u8; 3], tolerance: u8) -> bool {
    actual
        .iter()
        .zip(expected)
        .all(|(got, want)| got.abs_diff(*want) <= tolerance)
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "CR3 is not synthesized. The previous fixture reused DNG bytes, which ImageIO refused."]
fn imageio_decodes_a_synthetic_cr3_container() {
    let bytes = synthetic_dng();
    let decoded = decode_still(&bytes, "cr3").expect("ImageIO CR3 path");
    assert_eq!(decoded.image.dimensions(), (2, 2));
}

#[cfg(target_os = "macos")]
fn half_red_half_green(width: u32, height: u32) -> RgbImage {
    let mut image = RgbImage::new(width, height);
    for y in 0..height {
        let color = if y < height / 2 {
            Rgb([220, 10, 10])
        } else {
            Rgb([10, 220, 10])
        };
        for x in 0..width {
            image.put_pixel(x, y, color);
        }
    }
    image
}

#[cfg(target_os = "macos")]
fn greenish(pixel: [u8; 3]) -> bool {
    let [red, green, blue] = pixel;
    green > 140 && green > red.saturating_add(40) && green > blue.saturating_add(40)
}

#[cfg(target_os = "macos")]
fn reddish(pixel: [u8; 3]) -> bool {
    let [red, green, blue] = pixel;
    red > 140 && red > green.saturating_add(40) && red > blue.saturating_add(40)
}

/// Uncompressed 2×2 RGB TIFF with an Exif DateTimeOriginal.
///
/// ImageIO on macOS 27 did not decode this container as a still, so the DNG
/// and CR3 decode tests are ignored. This check only keeps the byte layout.
fn synthetic_dng() -> Vec<u8> {
    let mut entries = Vec::new();
    short(&mut entries, 256, 2);
    short(&mut entries, 257, 2);
    offset_entry(&mut entries, 258, 3, 3);
    short(&mut entries, 259, 1);
    short(&mut entries, 262, 2);
    offset_entry(&mut entries, 273, 4, 1);
    short(&mut entries, 274, 1);
    short(&mut entries, 277, 3);
    short(&mut entries, 278, 2);
    long_entry(&mut entries, 279, 12);
    offset_entry(&mut entries, 34665, 4, 1);
    entries.sort_by_key(|entry| entry.tag);

    let ifd_start = 8usize;
    let ifd_len = 2 + entries.len() * 12 + 4;
    let bits_at = ifd_start + ifd_len;
    let exif_at = bits_at + 6;
    let string_at = exif_at + 2 + 12 + 4;
    let pixels_at = string_at + 20;

    let mut bytes = vec![b'I', b'I', 42, 0, 8, 0, 0, 0];
    bytes.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for entry in &entries {
        bytes.extend_from_slice(&entry.tag.to_le_bytes());
        bytes.extend_from_slice(&entry.type_id.to_le_bytes());
        bytes.extend_from_slice(&entry.count.to_le_bytes());
        let value = match entry.tag {
            258 => bits_at as u32,
            273 => pixels_at as u32,
            34665 => exif_at as u32,
            _ => entry.value,
        };
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&[8, 8, 8, 0, 0, 0]);
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&0x9003u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&20u32.to_le_bytes());
    bytes.extend_from_slice(&(string_at as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"2024:01:02 03:04:05\0");
    bytes.extend_from_slice(&[255, 0, 0, 0, 0, 255, 0, 255, 0, 255, 255, 255]);
    assert_eq!(bytes.len(), pixels_at + 12);
    bytes
}

struct Entry {
    tag: u16,
    type_id: u16,
    count: u32,
    value: u32,
}

fn short(entries: &mut Vec<Entry>, tag: u16, value: u16) {
    entries.push(Entry {
        tag,
        type_id: 3,
        count: 1,
        value: u32::from(value),
    });
}

fn long_entry(entries: &mut Vec<Entry>, tag: u16, value: u32) {
    entries.push(Entry {
        tag,
        type_id: 4,
        count: 1,
        value,
    });
}

fn offset_entry(entries: &mut Vec<Entry>, tag: u16, type_id: u16, count: u32) {
    entries.push(Entry {
        tag,
        type_id,
        count,
        value: 0,
    });
}
