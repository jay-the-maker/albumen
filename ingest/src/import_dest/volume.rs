// SPDX-License-Identifier: Apache-2.0

//! Volume identity and a live read of free space.
//!
//! The probe only reads. A dry run uses the same probe and writes nothing.

use std::fs;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::ImportDestError;

/// Identity of the volume that held a destination when it was registered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VolumeIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_point: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_uuid: Option<String>,
}

/// What a probe sees at a path right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeFacts {
    pub exists: bool,
    pub is_dir: bool,
    pub read_only: bool,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub identity: VolumeIdentity,
}

/// Reads volume facts. Tests supply a fixed answer. Placement uses [`LiveVolumeProbe`].
pub trait VolumeProbe {
    fn probe(&self, path: &Path) -> Result<VolumeFacts, ImportDestError>;
}

/// Facts chosen by the caller. `probe` does not touch the filesystem.
#[derive(Debug, Clone)]
pub struct FixedProbe {
    pub facts: VolumeFacts,
}

impl VolumeProbe for FixedProbe {
    fn probe(&self, _path: &Path) -> Result<VolumeFacts, ImportDestError> {
        Ok(self.facts.clone())
    }
}

/// Device id, mount, free space, and the read-only flag from the operating system.
#[derive(Debug, Default, Clone, Copy)]
pub struct LiveVolumeProbe;

impl VolumeProbe for LiveVolumeProbe {
    fn probe(&self, path: &Path) -> Result<VolumeFacts, ImportDestError> {
        if !path.exists() {
            return Ok(VolumeFacts {
                exists: false,
                is_dir: false,
                read_only: false,
                free_bytes: 0,
                total_bytes: 0,
                identity: VolumeIdentity::default(),
            });
        }
        let meta = fs::symlink_metadata(path).map_err(|err| crate::IngestError::io(path, err))?;
        if meta.file_type().is_symlink() {
            let canon = fs::canonicalize(path).map_err(|err| crate::IngestError::io(path, err))?;
            return self.probe(&canon);
        }
        let is_dir = meta.is_dir();
        let identity = identity_of(path, &meta);
        let space = if is_dir {
            albumen_win::volume_space(path).map_err(|err| crate::IngestError::io(path, err))?
        } else {
            albumen_win::VolumeSpace {
                free_bytes: 0,
                total_bytes: 0,
                read_only: false,
            }
        };
        let mount_ro = identity
            .mount_point
            .as_deref()
            .and_then(mount_is_read_only)
            .unwrap_or(false);
        Ok(VolumeFacts {
            exists: true,
            is_dir,
            read_only: space.read_only
                || mount_ro
                || directory_mode_read_only(&meta)
                || windows_directory_read_only(path),
            free_bytes: space.free_bytes,
            total_bytes: space.total_bytes,
            identity,
        })
    }
}

fn directory_mode_read_only(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_dir() && meta.permissions().mode() & 0o222 == 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

/// On Windows, a folder is read-only for this process when it may not create a
/// file there, for example because its ACL denies writes. The check opens the
/// folder and closes it again, and writes nothing. If the check itself fails,
/// the folder is not reported read-only.
#[cfg(windows)]
fn directory_denies_new_files(path: &Path) -> bool {
    matches!(albumen_win::directory_accepts_new_files(path), Ok(false))
}

#[cfg(windows)]
fn windows_volume_read_only(path: &Path) -> bool {
    albumen_win::volume_is_read_only(path).unwrap_or(false)
}

fn identity_of(path: &Path, meta: &fs::Metadata) -> VolumeIdentity {
    let device_id = device_id(path, meta);
    let (mount_point, volume_uuid) = mount_of(path);
    VolumeIdentity {
        device_id,
        mount_point,
        volume_uuid,
    }
}

#[cfg(unix)]
fn device_id(_path: &Path, meta: &fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.dev())
}

#[cfg(windows)]
fn device_id(path: &Path, _meta: &fs::Metadata) -> Option<u64> {
    // `MetadataExt::volume_serial_number` is unstable (`windows_by_handle`),
    // and this crate forbids unsafe code. `albumen-win` reads the same serial.
    albumen_win::volume_serial_number(path).ok()
}

#[cfg(not(any(unix, windows)))]
fn device_id(_path: &Path, _meta: &fs::Metadata) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn mount_of(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(canon) = fs::canonicalize(path) else {
        return (None, None);
    };
    let Ok(text) = fs::read_to_string("/proc/self/mountinfo") else {
        return (None, None);
    };
    let mut best: Option<(PathBuf, String)> = None;
    for line in text.lines() {
        let Some((point, source)) = mountinfo_point_and_source(line) else {
            continue;
        };
        let point_path = PathBuf::from(&point);
        if canon == point_path || canon.starts_with(&point_path) {
            let replace = best.as_ref().is_none_or(|(existing, _)| {
                point_path.as_os_str().len() > existing.as_os_str().len()
            });
            if replace {
                best = Some((point_path, source));
            }
        }
    }
    let Some((point, source)) = best else {
        return (None, None);
    };
    let uuid = uuid_for_source(&source);
    (Some(point.display().to_string()), uuid)
}

#[cfg(not(target_os = "linux"))]
fn mount_of(_path: &Path) -> (Option<String>, Option<String>) {
    (None, None)
}

#[cfg(target_os = "linux")]
fn mountinfo_point_and_source(line: &str) -> Option<(String, String)> {
    let (left, right) = line.split_once(" - ")?;
    let mut fields = left.split_whitespace();
    let point = fields.nth(4)?;
    let source = right.split_whitespace().nth(1)?;
    Some((unescape_mount(point), source.to_string()))
}

#[cfg(target_os = "linux")]
fn unescape_mount(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 3 < bytes.len() {
            let octal = &text[index + 1..index + 4];
            if let Ok(value) = u8::from_str_radix(octal, 8) {
                out.push(char::from(value));
                index += 4;
                continue;
            }
        }
        out.push(char::from(bytes[index]));
        index += 1;
    }
    out
}

#[cfg(target_os = "linux")]
fn uuid_for_source(source: &str) -> Option<String> {
    let source_canon = fs::canonicalize(source).ok()?;
    let entries = fs::read_dir("/dev/disk/by-uuid").ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if fs::canonicalize(&path).ok().as_ref() == Some(&source_canon) {
            return entry.file_name().to_str().map(str::to_string);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn mount_is_read_only(mount_point: &str) -> Option<bool> {
    let text = fs::read_to_string("/proc/self/mountinfo").ok()?;
    for line in text.lines() {
        let Some((left, _)) = line.split_once(" - ") else {
            continue;
        };
        let mut fields = left.split_whitespace();
        let Some(point) = fields.nth(4) else {
            continue;
        };
        if unescape_mount(point) != mount_point {
            continue;
        }
        let options = fields.next().unwrap_or("");
        return Some(options.split(',').any(|option| option == "ro"));
    }
    None
}

#[cfg(not(target_os = "linux"))]
fn mount_is_read_only(_mount_point: &str) -> Option<bool> {
    None
}

pub(crate) fn identity_mismatch(recorded: &VolumeIdentity, current: &VolumeIdentity) -> bool {
    if let (Some(recorded_id), Some(current_id)) = (recorded.device_id, current.device_id) {
        if recorded_id != current_id {
            return true;
        }
    }
    if let (Some(recorded_uuid), Some(current_uuid)) = (
        recorded.volume_uuid.as_deref(),
        current.volume_uuid.as_deref(),
    ) {
        if recorded_uuid != current_uuid {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn windows_directory_read_only(path: &Path) -> bool {
    path.is_dir() && (directory_denies_new_files(path) || windows_volume_read_only(path))
}

#[cfg(not(windows))]
fn windows_directory_read_only(_path: &Path) -> bool {
    false
}

#[cfg(test)]
pub(crate) fn online_facts(device: u64) -> VolumeFacts {
    VolumeFacts {
        exists: true,
        is_dir: true,
        read_only: false,
        free_bytes: 8_000_000_000,
        total_bytes: 16_000_000_000,
        identity: VolumeIdentity {
            device_id: Some(device),
            mount_point: Some("/mnt/photos".to_string()),
            volume_uuid: Some(format!("uuid-{device}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Tmp;

    #[test]
    fn live_probe_reads_a_directory_without_writing() {
        let tmp = Tmp::new();
        let dir = tmp.path().join("photos");
        fs::create_dir(&dir).unwrap();
        let marker = dir.join("keep.txt");
        fs::write(&marker, b"keep").unwrap();
        let before = fs::read(&marker).unwrap();
        let facts = LiveVolumeProbe.probe(&dir).unwrap();
        assert!(facts.exists && facts.is_dir);
        assert!(facts.free_bytes > 0);
        assert!(facts.identity.device_id.is_some());
        assert!(!facts.read_only);
        assert_eq!(fs::read(&marker).unwrap(), before);
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1);
    }
}
