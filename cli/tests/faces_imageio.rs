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
