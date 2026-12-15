// SPDX-License-Identifier: Apache-2.0

//! Capture clocks from ExifTool.
//!
//! QuickTime timestamps stay as stored UTC (`QuickTimeUTC=0`). File mtime
//! tags are not read. A test can parse a JSON document without launching
//! ExifTool.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use super::capture::{
    parse_exif_datetime, parse_offset, CaptureClocks, CaptureClocksSource, ClockStamp,
};
use super::{rule, ImportDestError};

/// Reads `DateTimeOriginal` and `CreateDate` with the pinned ExifTool.
#[derive(Debug, Default, Clone, Copy)]
pub struct ExifToolClocks;

impl CaptureClocksSource for ExifToolClocks {
    fn clocks(&self, path: &Path) -> Result<CaptureClocks, ImportDestError> {
        read_exiftool(path)
    }
}

fn read_exiftool(path: &Path) -> Result<CaptureClocks, ImportDestError> {
    let output = crate::exiftool::exiftool_command()
        .args([
            "-json",
            "-G",
            "-api",
            "QuickTimeUTC=0",
            "-DateTimeOriginal",
            "-CreateDate",
            "-OffsetTimeOriginal",
            "-OffsetTimeDigitized",
            "-OffsetTime",
            "-MediaCreateDate",
            "-TrackCreateDate",
            "-FileType",
        ])
        .arg(path)
        .output()
        .map_err(|err| rule(format!("exiftool is required to read a capture day: {err}")))?;
    if !output.status.success() {
        return Err(rule(format!(
            "exiftool failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    clocks_from_exiftool_json(&output.stdout, path)
}

/// Build clocks from one ExifTool `-json -G` document.
pub fn clocks_from_exiftool_json(
    bytes: &[u8],
    path: &Path,
) -> Result<CaptureClocks, ImportDestError> {
    let items: Vec<BTreeMap<String, Value>> =
        serde_json::from_slice(bytes).map_err(|err| rule(format!("exiftool json: {err}")))?;
    let Some(item) = items.first() else {
        return Err(rule("exiftool returned no record"));
    };
    let file_type = tag_text(item, "FileType").unwrap_or("");
    let video = is_video_type(file_type) || is_video_ext(path);
    let original = stamp_from(item, "DateTimeOriginal", false)?;
    let original = apply_offset(original, tag_text(item, "OffsetTimeOriginal"));
    let create = pick_create(item)?;
    Ok(CaptureClocks {
        date_time_original: original,
        create_date: create,
        video,
    })
}

fn pick_create(item: &BTreeMap<String, Value>) -> Result<Option<ClockStamp>, ImportDestError> {
    if let Some(text) = grouped(item, "EXIF", "CreateDate") {
        let mut stamp = parse_exif_datetime(text)?;
        stamp.utc = false;
        if let Some(offset) =
            tag_text(item, "OffsetTimeDigitized").or_else(|| tag_text(item, "OffsetTime"))
        {
            if let Ok(seconds) = parse_offset(offset) {
                stamp.offset_seconds = Some(seconds);
            }
        }
        return Ok(Some(stamp));
    }
    for suffix in ["CreateDate", "MediaCreateDate", "TrackCreateDate"] {
        if let Some(text) = grouped(item, "QuickTime", suffix) {
            let mut stamp = parse_exif_datetime(text)?;
            stamp.utc = true;
            stamp.offset_seconds = None;
            return Ok(Some(stamp));
        }
    }
    Ok(None)
}

fn apply_offset(stamp: Option<ClockStamp>, offset: Option<&str>) -> Option<ClockStamp> {
    let mut stamp = stamp?;
    if let Some(offset) = offset {
        if let Ok(seconds) = parse_offset(offset) {
            stamp.offset_seconds = Some(seconds);
        }
    }
    stamp.utc = false;
    Some(stamp)
}

fn stamp_from(
    item: &BTreeMap<String, Value>,
    suffix: &str,
    utc: bool,
) -> Result<Option<ClockStamp>, ImportDestError> {
    let Some(text) = tag_text(item, suffix) else {
        return Ok(None);
    };
    let mut stamp = parse_exif_datetime(text)?;
    stamp.utc = utc;
    Ok(Some(stamp))
}

fn tag_text<'a>(item: &'a BTreeMap<String, Value>, suffix: &str) -> Option<&'a str> {
    grouped(item, "EXIF", suffix).or_else(|| {
        item.iter().find_map(|(key, value)| {
            if key_is(key, suffix) {
                value.as_str()
            } else {
                None
            }
        })
    })
}

fn grouped<'a>(item: &'a BTreeMap<String, Value>, group: &str, suffix: &str) -> Option<&'a str> {
    let key = format!("{group}:{suffix}");
    item.get(&key).and_then(Value::as_str)
}

fn key_is(key: &str, suffix: &str) -> bool {
    key == suffix
        || key
            .strip_suffix(suffix)
            .is_some_and(|head| head.ends_with(':'))
}

fn is_video_type(file_type: &str) -> bool {
    matches!(
        file_type.to_ascii_uppercase().as_str(),
        "MOV" | "MP4" | "M4V" | "QT"
    )
}

fn is_video_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "mov" | "mp4" | "m4v"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_dest::{
        resolve_capture_day, CaptureResolution, CivilDay, DateSource, UndatedReason,
    };
    use std::path::PathBuf;

    fn today() -> CivilDay {
        CivilDay::new(2026, 12, 12)
    }

    #[test]
    fn json_keeps_the_civil_day_and_ignores_file_mtime() {
        let json = br#"[{
            "File:FileModifyDate": "2001:01:01 00:00:00",
            "EXIF:DateTimeOriginal": "2020:05:20 23:30:00",
            "EXIF:OffsetTimeOriginal": "-07:00",
            "EXIF:CreateDate": "2020:05:21 06:30:00",
            "EXIF:OffsetTimeDigitized": "+00:00",
            "File:FileType": "JPEG"
        }]"#;
        let clocks = clocks_from_exiftool_json(json, Path::new("IMG.JPG")).unwrap();
        assert!(!clocks.video);
        assert_eq!(
            clocks
                .date_time_original
                .as_ref()
                .map(|stamp| stamp.offset_seconds),
            Some(Some(-7 * 3600))
        );
        match resolve_capture_day(&clocks, today(), None) {
            CaptureResolution::Day { day, source } => {
                assert_eq!(day.format(), "2020-05-20");
                assert_eq!(source, DateSource::DateTimeOriginal);
            }
            other => panic!("mtime must not move the day: {other:?}"),
        }
    }

    #[test]
    fn quicktime_json_is_a_utc_video() {
        let json = br#"[{
            "QuickTime:CreateDate": "2019:08:01 12:00:00",
            "QuickTime:MediaCreateDate": "2019:08:01 12:00:00",
            "File:FileType": "MP4"
        }]"#;
        let clocks = clocks_from_exiftool_json(json, Path::new("clip.mp4")).unwrap();
        assert!(clocks.video);
        assert!(clocks.date_time_original.is_none());
        assert!(clocks.create_date.as_ref().is_some_and(|stamp| stamp.utc));
        assert_eq!(
            resolve_capture_day(&clocks, today(), None),
            CaptureResolution::Undated {
                reason: UndatedReason::UtcOnly,
            }
        );
        let heic = br#"[{
            "EXIF:DateTimeOriginal": "2018:04:01 12:00:00",
            "EXIF:CreateDate": "2018:04:01 12:00:00",
            "File:FileType": "HEIC"
        }]"#;
        let clocks = clocks_from_exiftool_json(heic, Path::new("IMG.HEIC")).unwrap();
        match resolve_capture_day(&clocks, today(), None) {
            CaptureResolution::Day { day, .. } => assert_eq!(day.format(), "2018-04-01"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn exiftool_reads_synthetic_jpeg_heic_and_video() {
        if !crate::exiftool::exiftool_present() {
            eprintln!("skipping: exiftool is not on PATH");
            return;
        }
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
        let jpeg = root.join("jpeg-gps/IMG_0001.jpg");
        let heic = root.join("heic/IMG_0002.heic");
        let video = root.join("video/IMG_0006.mp4");
        let jpeg_clocks = ExifToolClocks.clocks(&jpeg).unwrap();
        match resolve_capture_day(&jpeg_clocks, today(), None) {
            CaptureResolution::Day { day, source } => {
                assert_eq!(day.format(), "2012-06-15");
                assert_eq!(source, DateSource::DateTimeOriginal);
                assert_eq!(
                    jpeg_clocks
                        .date_time_original
                        .as_ref()
                        .and_then(|stamp| stamp.offset_seconds),
                    Some(-7 * 3600)
                );
            }
            other => panic!("{other:?}"),
        }
        let heic_clocks = ExifToolClocks.clocks(&heic).unwrap();
        match resolve_capture_day(&heic_clocks, today(), None) {
            CaptureResolution::Day { day, source } => {
                assert_eq!(day.format(), "2018-04-01");
                assert_eq!(source, DateSource::DateTimeOriginal);
            }
            other => panic!("{other:?}"),
        }
        let video_clocks = ExifToolClocks.clocks(&video).unwrap();
        assert_eq!(
            resolve_capture_day(&video_clocks, today(), None),
            CaptureResolution::Undated {
                reason: UndatedReason::UtcOnly,
            }
        );
        match resolve_capture_day(&video_clocks, today(), Some(-7 * 3600)) {
            CaptureResolution::Day { day, source } => {
                assert_eq!(day.format(), "2019-08-01");
                assert_eq!(source, DateSource::UtcTimezone);
            }
            other => panic!("{other:?}"),
        }
        match resolve_capture_day(&video_clocks, today(), Some(14 * 3600)) {
            CaptureResolution::Day { day, .. } => assert_eq!(day.format(), "2019-08-02"),
            other => panic!("{other:?}"),
        }
    }
}
