// SPDX-License-Identifier: Apache-2.0

//! Import-destination listing and placement for the camera receiver.
//!
//! The library commit path is unchanged. A destination upload is placed
//! through the import pipeline, and its receipt stays in the data folder.

use std::path::{Path, PathBuf};

use albumen_ingest::import_dest::{
    check_destination, get_destination, list_destinations, place, CaptureClocks,
    CaptureClocksSource, CivilDay, ClockStamp, DestinationStatus, ExifToolClocks,
    ImportDestination, IncomingFile, LiveVolumeProbe, PlaceReport, PlaceRequest, PlaceResult,
    VolumeProbe,
};

use crate::store::{Arrival, Spool};

pub struct ListedDestination {
    pub id: String,
    pub label: String,
    pub layout: String,
    pub undated_folder: String,
    pub status: String,
    pub free_bytes: u64,
    pub dedup_across_names: bool,
}

pub struct UploadHeaders {
    pub item_id: Option<String>,
    pub device: Option<String>,
    pub member: Option<String>,
    pub capture_day: Option<String>,
}

pub struct UploadReply {
    pub status: u16,
    pub reason: &'static str,
    pub body: String,
    pub sha256: String,
    pub result: String,
    pub stored_path: String,
}

pub fn data_dir() -> PathBuf {
    match std::env::var("ALBUMEN_HOME") {
        Ok(home) if !home.is_empty() => PathBuf::from(home),
        _ => albumen_ingest::platform_dirs()
            .map(|(_, data)| data)
            .unwrap_or_else(|_| std::env::temp_dir().join("albumen")),
    }
}

pub fn list_for_json() -> Result<Vec<ListedDestination>, String> {
    let home = data_dir();
    let records = list_destinations(&home).map_err(|err| err.to_string())?;
    let mut listed = Vec::with_capacity(records.len());
    for record in records {
        listed.push(describe(&record));
    }
    Ok(listed)
}

fn describe(record: &ImportDestination) -> ListedDestination {
    let probe = LiveVolumeProbe;
    let facts = probe.probe(&record.root_path());
    let (status, free_bytes) = match facts {
        Ok(facts) => (
            check_destination(record, &facts, 0).as_str().to_string(),
            facts.free_bytes,
        ),
        Err(_) => (DestinationStatus::Offline.as_str().to_string(), 0),
    };
    ListedDestination {
        id: record.id.clone(),
        label: record.label.clone(),
        layout: record.layout.clone(),
        undated_folder: record.undated_folder.clone(),
        status,
        free_bytes,
        dedup_across_names: record.dedup_across_names,
    }
}

/// Refuse a destination id or upload header that is not a single path segment.
pub fn check_upload_headers(destination_id: &str, headers: &UploadHeaders) -> Result<(), String> {
    refuse_segment("destination", destination_id)?;
    if let Some(value) = headers.item_id.as_deref().filter(|text| !text.is_empty()) {
        refuse_segment("item id", value)?;
    }
    if let Some(value) = headers.device.as_deref().filter(|text| !text.is_empty()) {
        refuse_segment("device", value)?;
    }
    if let Some(value) = headers.member.as_deref().filter(|text| !text.is_empty()) {
        refuse_segment("member", value)?;
    }
    if let Some(value) = headers
        .capture_day
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        refuse_segment("capture day", value)?;
    }
    Ok(())
}

fn refuse_segment(label: &str, value: &str) -> Result<(), String> {
    let climbs = value.contains('/')
        || value.contains('\\')
        || value.contains('\0')
        || value.contains("..")
        || value.chars().any(char::is_control)
        || albumen_ingest::is_windows_reserved_component(value);
    if climbs {
        return Err(format!("refusing {label}"));
    }
    Ok(())
}

/// Place one spooled upload into a registered destination.
///
/// The caller holds the receiver commit lock. An unknown id is 404. A
/// destination that is not online is 503.
pub fn place_upload(
    spool: &mut Spool,
    arrival: &Arrival,
    destination_id: &str,
    headers: &UploadHeaders,
) -> Result<UploadReply, String> {
    let home = data_dir();
    let dest = match get_destination(&home, destination_id) {
        Ok(dest) => dest,
        Err(_) => {
            return Ok(UploadReply {
                status: 404,
                reason: "Not Found",
                body: format!(
                    "{{\"error\":\"unknown destination\",\"id\":{}}}",
                    json_string(destination_id)
                ),
                sha256: String::new(),
                result: String::new(),
                stored_path: String::new(),
            });
        }
    };
    let facts = LiveVolumeProbe
        .probe(&dest.root_path())
        .map_err(|err| err.to_string())?;
    let incoming = std::fs::metadata(spool.path())
        .map(|meta| meta.len())
        .unwrap_or(0);
    let status = check_destination(&dest, &facts, incoming);
    if status != DestinationStatus::Online {
        let name = status.as_str();
        return Ok(UploadReply {
            status: 503,
            reason: "Service Unavailable",
            body: format!(
                "{{\"status\":{},\"error\":{}}}",
                json_string(name),
                json_string(&format!("destination is {name}"))
            ),
            sha256: String::new(),
            result: name.to_string(),
            stored_path: String::new(),
        });
    }
    spool.finish()?;
    let sha256 = albumen_ingest::sha256_hex(spool.path()).map_err(|err| err.to_string())?;
    let filename = publish_filename(&arrival.camera_filename);
    let clocks = HintClocks {
        day: headers.capture_day.as_deref().and_then(parse_day),
    };
    let request = PlaceRequest {
        destination_id: destination_id.to_string(),
        item_id: headers
            .item_id
            .clone()
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| filename.clone()),
        device: headers
            .device
            .clone()
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "camera".to_string()),
        member: headers.member.clone().filter(|text| !text.is_empty()),
        files: vec![IncomingFile {
            path: spool.path().to_path_buf(),
            filename,
        }],
        today: CivilDay::today_utc(),
        stage_only: false,
    };
    let report =
        place(&home, &request, &LiveVolumeProbe, &clocks).map_err(|err| err.to_string())?;
    Ok(reply_for(report, &sha256))
}

fn reply_for(report: PlaceReport, sha256: &str) -> UploadReply {
    let stored_path = report.relative_paths.first().cloned().unwrap_or_default();
    match report.result {
        PlaceResult::Stored | PlaceResult::StoredSuffixed | PlaceResult::Undated => UploadReply {
            status: 201,
            reason: "Created",
            body: String::new(),
            sha256: sha256.to_string(),
            result: report.result.as_str().to_string(),
            stored_path,
        },
        PlaceResult::AlreadyPresent => UploadReply {
            status: 409,
            reason: "Conflict",
            body: String::new(),
            sha256: sha256.to_string(),
            result: "already_present".to_string(),
            stored_path,
        },
        PlaceResult::Failed => {
            let name = if report.message.is_empty() {
                "failed"
            } else {
                report.message.as_str()
            };
            let unavailable = matches!(
                name,
                "offline" | "volume_mismatch" | "read_only" | "low_space"
            );
            if unavailable {
                UploadReply {
                    status: 503,
                    reason: "Service Unavailable",
                    body: format!(
                        "{{\"status\":{},\"error\":{}}}",
                        json_string(name),
                        json_string(&format!("destination is {name}"))
                    ),
                    sha256: sha256.to_string(),
                    result: name.to_string(),
                    stored_path: String::new(),
                }
            } else {
                UploadReply {
                    status: 500,
                    reason: "placement failed",
                    body: json_string(&report.message),
                    sha256: sha256.to_string(),
                    result: name.to_string(),
                    stored_path: String::new(),
                }
            }
        }
        PlaceResult::Staged => UploadReply {
            status: 500,
            reason: "placement failed",
            body: String::new(),
            sha256: sha256.to_string(),
            result: "staged".to_string(),
            stored_path: String::new(),
        },
    }
}

fn publish_filename(camera_filename: &str) -> String {
    camera_filename.to_string()
}

struct HintClocks {
    day: Option<CivilDay>,
}

impl CaptureClocksSource for HintClocks {
    fn clocks(
        &self,
        path: &Path,
    ) -> Result<CaptureClocks, albumen_ingest::import_dest::ImportDestError> {
        if let Ok(read) = ExifToolClocks.clocks(path) {
            if read.date_time_original.is_some() || read.create_date.is_some() {
                return Ok(read);
            }
        }
        if let Some(day) = self.day {
            return Ok(CaptureClocks {
                date_time_original: Some(ClockStamp::civil(day.year, day.month, day.day, 12, 0, 0)),
                create_date: None,
                video: false,
            });
        }
        Ok(CaptureClocks::empty())
    }
}

fn parse_day(text: &str) -> Option<CivilDay> {
    let bytes = text.trim().as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i32 = text.get(0..4)?.parse().ok()?;
    let month: u32 = text.get(5..7)?.parse().ok()?;
    let day: u32 = text.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(CivilDay::new(year, month, day))
}

fn json_string(text: &str) -> String {
    serde_json::Value::String(text.to_string()).to_string()
}
