// SPDX-License-Identifier: Apache-2.0

//! What a device is allowed to do.
//!
//! Archive locations receive original-quality photos and videos. Sources send
//! them. Viewers browse the library with thumbnails and sidecars. The record
//! lives in the data folder.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use albumen_ingest::dest;
use serde_json::{json, Value};

const LOCAL_FILE: &str = "device-roles.json";
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceRoles {
    pub archive: bool,
    pub source: bool,
    pub viewer: bool,
}

impl DeviceRoles {
    /// A Mac that already keeps a library.
    pub fn mac() -> Self {
        Self {
            archive: true,
            source: false,
            viewer: true,
        }
    }

    /// An iPhone that has just paired.
    pub fn phone() -> Self {
        Self {
            archive: false,
            source: true,
            viewer: true,
        }
    }

    pub fn to_json(self) -> Value {
        json!({
            "archive": self.archive,
            "source": self.source,
            "viewer": self.viewer,
        })
    }
}

pub fn local_file(home: &Path) -> PathBuf {
    home.join(LOCAL_FILE)
}

pub fn load_local(home: &Path) -> DeviceRoles {
    let Ok(text) = std::fs::read_to_string(local_file(home)) else {
        return DeviceRoles::mac();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return DeviceRoles::mac();
    };
    from_value(Some(&value), DeviceRoles::mac())
}

pub fn save_local(home: &Path, roles: DeviceRoles) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(&roles.to_json()).map_err(|err| err.to_string())?;
    write_atomic(&local_file(home), &bytes)
}

/// A paired-device row. A file written before roles existed uses the phone preset.
pub fn from_device_row(row: &Value) -> DeviceRoles {
    from_value(row.get("roles"), DeviceRoles::phone())
}

pub fn from_value(value: Option<&Value>, fallback: DeviceRoles) -> DeviceRoles {
    let Some(value) = value else {
        return fallback;
    };
    if !value.is_object() {
        return fallback;
    }
    DeviceRoles {
        archive: flag(value, "archive", fallback.archive),
        source: flag(value, "source", fallback.source),
        viewer: flag(value, "viewer", fallback.viewer),
    }
}

pub fn viewer_reason(roles: DeviceRoles) -> Option<&'static str> {
    if roles.viewer {
        None
    } else {
        Some("Viewer is off for this device, so the library, thumbnails, and sidecars stay on the devices that browse them.")
    }
}

pub fn original_reason(host: DeviceRoles, caller: DeviceRoles) -> Option<&'static str> {
    if !host.archive {
        return Some("This Mac is not an archive location, so it is not receiving original-quality photos and videos.");
    }
    if !caller.source {
        return Some(
            "This device is not a source, so it is not sending photos and videos to the archive.",
        );
    }
    None
}

fn flag(value: &Value, key: &str, fallback: bool) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(fallback)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    let name = path
        .file_name()
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_else(|| "roles.tmp".to_string());
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    dest::write_private(&tmp, bytes).map_err(|err| err.to_string())?;
    if let Err(err) = dest::rename(&tmp, path) {
        dest::remove_file_best_effort(&tmp);
        return Err(err.to_string());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            dest::sync_dir(parent).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_paired_device_file_still_loads() {
        let row = json!({
            "device_id": "phone-1",
            "name": "iPhone",
            "created": "2026-01-01T00:00:00Z",
            "token_hash": "abc",
        });
        assert_eq!(from_device_row(&row), DeviceRoles::phone());
        let home = std::env::temp_dir().join(format!(
            "albumen-roles-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(load_local(&home), DeviceRoles::mac());
        let custom = DeviceRoles {
            archive: true,
            source: true,
            viewer: false,
        };
        save_local(&home, custom).unwrap();
        assert_eq!(load_local(&home), custom);
        let file = local_file(&home);
        assert!(file.starts_with(&home));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn originals_need_an_archive_and_a_source() {
        assert!(original_reason(DeviceRoles::mac(), DeviceRoles::phone()).is_none());
        assert!(original_reason(
            DeviceRoles {
                archive: false,
                source: false,
                viewer: true,
            },
            DeviceRoles::phone()
        )
        .is_some());
        assert!(original_reason(
            DeviceRoles::mac(),
            DeviceRoles {
                archive: false,
                source: false,
                viewer: true,
            }
        )
        .is_some());
        assert!(viewer_reason(DeviceRoles::phone()).is_none());
        assert!(viewer_reason(DeviceRoles {
            archive: false,
            source: true,
            viewer: false,
        })
        .is_some());
    }
}
