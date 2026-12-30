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

/// A device people can recognize, plus the folders that belong to its roles.
///
/// The name is the computer or phone, not a photo folder. An older file that
/// has only the three role flags still loads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceProfile {
    pub roles: DeviceRoles,
    pub device_name: String,
    pub device_type: String,
    pub archive_directory: Option<String>,
    pub source_directory: Option<String>,
}

impl DeviceProfile {
    pub fn this_computer() -> Self {
        Self {
            roles: DeviceRoles::mac(),
            device_name: host_name(),
            device_type: host_type().to_string(),
            archive_directory: None,
            source_directory: None,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "archive": self.roles.archive,
            "source": self.roles.source,
            "viewer": self.roles.viewer,
            "device_name": self.device_name,
            "device_type": self.device_type,
            "archive_directory": self.archive_directory,
            "source_directory": self.source_directory,
        })
    }
}

pub fn host_type() -> &'static str {
    match std::env::consts::OS {
        "macos" => "mac",
        "windows" => "windows",
        "android" => "android",
        "ios" => "iphone",
        _ => "linux",
    }
}

pub fn canonical_type(text: &str) -> Option<&'static str> {
    match text.trim().to_ascii_lowercase().as_str() {
        "mac" | "macos" => Some("mac"),
        "iphone" => Some("iphone"),
        "ipad" => Some("ipad"),
        "windows" => Some("windows"),
        "linux" => Some("linux"),
        "android" => Some("android"),
        "nas" => Some("nas"),
        _ => None,
    }
}

pub fn host_name() -> String {
    static CACHED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CACHED.get_or_init(read_host_name).clone()
}

fn read_host_name() -> String {
    #[cfg(target_os = "macos")]
    if let Some(name) = command_line("scutil", &["--get", "ComputerName"]) {
        return name;
    }
    for key in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(value) = std::env::var(key) {
            let cleaned = clean_label(&value);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    command_line("hostname", &[]).unwrap_or_else(|| "This computer".to_string())
}

fn command_line(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let cleaned = clean_label(String::from_utf8_lossy(&output.stdout).trim());
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

pub fn clean_label(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control())
        .take(80)
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn load_local(home: &Path) -> DeviceRoles {
    load_profile(home).roles
}

pub fn load_profile(home: &Path) -> DeviceProfile {
    let Ok(text) = std::fs::read_to_string(local_file(home)) else {
        return DeviceProfile::this_computer();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return DeviceProfile::this_computer();
    };
    profile_from_value(&value, DeviceProfile::this_computer())
}

/// A lock shared by every process that changes device roles: the running
/// server and the local `archive` command. The kernel releases it if the
/// process exits.
pub struct UpdateLock {
    file: std::fs::File,
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

pub fn lock_updates(home: &Path) -> Result<UpdateLock, String> {
    dest::create_dir_all(home).map_err(|err| err.to_string())?;
    let path = home.join("device-roles.lock");
    let mut opened = None;
    // Another process may create the lock file between opening and creating.
    for _ in 0..3 {
        if let Ok(file) = dest::open_read_write(&path) {
            opened = Some(file);
            break;
        }
        if let Ok(file) = dest::open_new(&path) {
            opened = Some(file);
            break;
        }
    }
    let file = match opened {
        Some(file) => file,
        None => dest::open_read_write(&path).map_err(|err| {
            format!(
                "cannot lock the device settings in {}: {err}",
                home.display()
            )
        })?,
    };
    file.lock().map_err(|err| {
        format!(
            "cannot lock the device settings in {}: {err}",
            home.display()
        )
    })?;
    Ok(UpdateLock { file })
}

/// Read the saved profile without falling back to defaults when the saved
/// record cannot be read, so a command never overwrites a damaged record.
pub fn read_profile_strict(home: &Path) -> Result<DeviceProfile, String> {
    let path = local_file(home);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let value: Value = serde_json::from_str(&text).map_err(|err| {
                format!(
                    "{} could not be read ({err}). Nothing was changed.",
                    path.display()
                )
            })?;
            if !value.is_object() {
                return Err(format!(
                    "{} does not contain device settings. Nothing was changed.",
                    path.display()
                ));
            }
            Ok(profile_from_value(&value, DeviceProfile::this_computer()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(DeviceProfile::this_computer())
        }
        Err(err) => Err(format!(
            "{} could not be read ({err}). Nothing was changed.",
            path.display()
        )),
    }
}

pub fn save_local(home: &Path, roles: DeviceRoles) -> Result<(), String> {
    let _held = lock_updates(home)?;
    let mut profile = load_profile(home);
    profile.roles = roles;
    save_profile(home, &profile)
}

pub fn save_profile(home: &Path, profile: &DeviceProfile) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(&profile.to_json()).map_err(|err| err.to_string())?;
    write_atomic(&local_file(home), &bytes)
}

/// Apply a roles update. Missing fields stay as they are. A null directory clears it.
pub fn apply_profile(current: &DeviceProfile, value: &Value) -> DeviceProfile {
    let mut next = current.clone();
    if let Some(roles) = value.get("roles") {
        next.roles = from_value(Some(roles), current.roles);
    }
    if let Some(name) = value.get("device_name").and_then(Value::as_str) {
        let cleaned = clean_label(name);
        if !cleaned.is_empty() {
            next.device_name = cleaned;
        }
    }
    if let Some(kind) = value.get("device_type").and_then(Value::as_str) {
        if let Some(known) = canonical_type(kind) {
            next.device_type = known.to_string();
        }
    }
    if value.get("archive_directory").is_some() {
        next.archive_directory = optional_text(value.get("archive_directory"));
    }
    if value.get("source_directory").is_some() {
        next.source_directory = optional_text(value.get("source_directory"));
    }
    next
}

pub fn paired_profile(row: &Value) -> DeviceProfile {
    let name = row
        .get("device_name")
        .and_then(Value::as_str)
        .or_else(|| row.get("name").and_then(Value::as_str))
        .map(clean_label)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "iPhone".to_string());
    let device_type = row
        .get("device_type")
        .and_then(Value::as_str)
        .and_then(canonical_type)
        .unwrap_or("iphone")
        .to_string();
    let mut profile = DeviceProfile {
        roles: from_device_row(row),
        device_name: name,
        device_type,
        archive_directory: optional_text(row.get("archive_directory")),
        source_directory: optional_text(row.get("source_directory")),
    };
    if profile.source_directory.is_none()
        && (profile.device_type == "iphone" || profile.device_type == "ipad")
        && profile.roles.source
    {
        profile.source_directory = Some("Photos library".to_string());
    }
    profile
}

fn profile_from_value(value: &Value, fallback: DeviceProfile) -> DeviceProfile {
    let mut profile = fallback;
    profile.roles = from_value(Some(value), profile.roles);
    if let Some(name) = value.get("device_name").and_then(Value::as_str) {
        let cleaned = clean_label(name);
        if !cleaned.is_empty() {
            profile.device_name = cleaned;
        }
    }
    if let Some(kind) = value.get("device_type").and_then(Value::as_str) {
        if let Some(known) = canonical_type(kind) {
            profile.device_type = known.to_string();
        }
    }
    if value.get("archive_directory").is_some() {
        profile.archive_directory = optional_text(value.get("archive_directory"));
    }
    if value.get("source_directory").is_some() {
        profile.source_directory = optional_text(value.get("source_directory"));
    }
    profile
}

fn optional_text(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let cleaned = clean_path(text);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// A folder path. Spaces stay, and a long volume path is kept whole.
pub fn clean_path(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control())
        .take(4096)
        .collect::<String>()
        .trim()
        .to_string()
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

const DEVICE_ID_FILE: &str = "device-id";

/// A stable id for this computer. A saved value in the data folder wins, so
/// the id does not change between launches.
///
/// An id too short to be unique, such as a stray "=", is replaced once. The
/// old value is kept in legacy_device_ids so a phone that paired under it
/// still recognises this computer and adopts the new id.
pub fn local_device_id(home: &Path) -> String {
    static GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = GUARD.lock().unwrap_or_else(|err| err.into_inner());
    let path = home.join(DEVICE_ID_FILE);
    let saved = std::fs::read_to_string(&path)
        .map(|text| clean_label(text.trim()))
        .unwrap_or_default();
    if is_valid_device_id(&saved) {
        return saved;
    }
    let id = hardware_device_id()
        .filter(|id| is_valid_device_id(id))
        .unwrap_or_else(random_device_id);
    if !saved.is_empty() {
        remember_legacy_id(home, &saved);
    }
    let _ = write_atomic(&path, format!("{id}\n").as_bytes());
    id
}

const LEGACY_IDS_FILE: &str = "device-id-legacy";

/// An id is usable when it has enough characters to tell computers apart.
pub fn is_valid_device_id(id: &str) -> bool {
    id.chars().filter(|ch| ch.is_ascii_alphanumeric()).count() >= 8
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

/// Ids this computer used before it got its current one.
pub fn legacy_device_ids(home: &Path) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    if let Ok(text) = std::fs::read_to_string(home.join(LEGACY_IDS_FILE)) {
        for line in text.lines() {
            let id = clean_label(line.trim());
            if !id.is_empty() && !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

fn remember_legacy_id(home: &Path, id: &str) {
    let mut ids = legacy_device_ids(home);
    if ids.iter().any(|known| known == id) {
        return;
    }
    ids.push(id.to_string());
    let _ = write_atomic(
        &home.join(LEGACY_IDS_FILE),
        format!("{}\n", ids.join("\n")).as_bytes(),
    );
}

fn hardware_device_id() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(id) = platform_uuid_from_ioreg() {
            return Some(id);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/etc/machine-id") {
            let id = clean_label(text.trim());
            if !id.is_empty() {
                return Some(id);
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(id) = windows_machine_guid() {
            return Some(id);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn platform_uuid_from_ioreg() -> Option<String> {
    let output = std::process::Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_platform_uuid(&String::from_utf8_lossy(&output.stdout))
}

/// The value in a line like "IOPlatformUUID" = "1234-..." from ioreg.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_platform_uuid(text: &str) -> Option<String> {
    let marker = "IOPlatformUUID";
    let start = text.find(marker)?;
    let line = text[start + marker.len()..].lines().next()?;
    let value = line[line.find('=')? + 1..].trim().trim_matches('"');
    let id = clean_label(value);
    if is_valid_device_id(&id) {
        Some(id)
    } else {
        None
    }
}

#[cfg(target_os = "windows")]
fn windows_machine_guid() -> Option<String> {
    let output = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let id = text
        .split_whitespace()
        .find(|part| part.contains('-') && part.len() >= 8)?;
    let id = clean_label(id);
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

fn random_device_id() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::getrandom(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One paired device, used when older files listed the same phone twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedDevice {
    pub device_id: String,
    pub client_id: Option<String>,
    pub device_type: String,
    pub device_name: String,
    pub last_seen: String,
    pub created: String,
}

/// Keep one row when older entries share a name and type and have no client id.
/// The most recently seen row stays. Devices that already have a client id stay.
pub fn collapse_legacy(devices: Vec<ListedDevice>) -> (Vec<ListedDevice>, bool) {
    let mut kept: Vec<ListedDevice> = Vec::new();
    let mut changed = false;
    for device in devices {
        if device.client_id.as_ref().is_some_and(|id| !id.is_empty()) {
            kept.push(device);
            continue;
        }
        if let Some(index) = kept.iter().position(|other| {
            other
                .client_id
                .as_ref()
                .map(|id| id.is_empty())
                .unwrap_or(true)
                && other.device_type == device.device_type
                && other.device_name == device.device_name
        }) {
            changed = true;
            if recency(&device) >= recency(&kept[index]) {
                kept[index] = device;
            }
        } else {
            kept.push(device);
        }
    }
    (kept, changed)
}

fn recency(device: &ListedDevice) -> String {
    if !device.last_seen.is_empty() {
        device.last_seen.clone()
    } else {
        device.created.clone()
    }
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

    #[test]
    fn an_older_role_file_keeps_the_computer_name_and_an_empty_archive_directory() {
        let home = std::env::temp_dir().join(format!(
            "albumen-profile-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            local_file(&home),
            br#"{"archive":true,"source":false,"viewer":true}"#,
        )
        .unwrap();
        let loaded = load_profile(&home);
        assert_eq!(loaded.roles, DeviceRoles::mac());
        assert_eq!(loaded.device_name, host_name());
        assert_eq!(loaded.device_type, host_type());
        assert!(loaded.archive_directory.is_none());
        assert!(!loaded.device_name.is_empty());
        let named = apply_profile(
            &loaded,
            &json!({
                "device_name": "Studio Mac",
                "device_type": "mac",
                "archive_directory": "/archives/photos",
                "roles": {"source": true}
            }),
        );
        assert_eq!(named.device_name, "Studio Mac");
        assert_eq!(named.archive_directory.as_deref(), Some("/archives/photos"));
        assert!(named.roles.source);
        assert!(named.roles.archive);
        save_profile(&home, &named).unwrap();
        save_local(&home, DeviceRoles::mac()).unwrap();
        let kept = load_profile(&home);
        assert_eq!(kept.device_name, "Studio Mac");
        assert_eq!(kept.archive_directory.as_deref(), Some("/archives/photos"));
        assert!(!kept.roles.source);
        let legacy = json!({"device_id": "p", "name": "Ada's iPhone", "token_hash": "abc"});
        let phone = paired_profile(&legacy);
        assert_eq!(phone.device_name, "Ada's iPhone");
        assert_eq!(phone.device_type, "iphone");
        assert_eq!(phone.source_directory.as_deref(), Some("Photos library"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_archive_directory_with_spaces_round_trips() {
        let home = std::env::temp_dir().join(format!(
            "albumen-archive-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let path = "/Volumes/Original Media target dir";
        let chosen = apply_profile(
            &DeviceProfile::this_computer(),
            &json!({
                "device_name": "Studio Mac",
                "device_type": "mac",
                "archive_directory": path
            }),
        );
        assert_eq!(chosen.archive_directory.as_deref(), Some(path));
        save_profile(&home, &chosen).unwrap();
        let loaded = load_profile(&home);
        assert_eq!(loaded.archive_directory.as_deref(), Some(path));
        assert_eq!(loaded.device_name, "Studio Mac");
        let long = format!("{path}/Albumen Archive/year folders with a comfortably long name");
        assert!(long.chars().count() > 80);
        let deep = apply_profile(&loaded, &json!({ "archive_directory": long }));
        assert_eq!(deep.archive_directory.as_deref(), Some(long.as_str()));
        save_profile(&home, &deep).unwrap();
        assert_eq!(
            load_profile(&home).archive_directory.as_deref(),
            Some(long.as_str())
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_computer_id_stays_put_and_duplicate_phones_collapse_to_the_newest() {
        let home = std::env::temp_dir().join(format!(
            "albumen-id-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let first = local_device_id(&home);
        let second = local_device_id(&home);
        assert!(is_valid_device_id(&first));
        assert!(legacy_device_ids(&home).is_empty());
        assert_eq!(first, second);
        assert!(!first.is_empty());
        let stored = std::fs::read_to_string(home.join("device-id")).unwrap();
        assert_eq!(stored.trim(), first);
        assert!(home.join("device-id").starts_with(&home));

        let rows = vec![
            ListedDevice {
                device_id: "old".into(),
                client_id: None,
                device_type: "iphone".into(),
                device_name: "iPhone".into(),
                last_seen: "2024-01-01T00:00:00Z".into(),
                created: "2024-01-01T00:00:00Z".into(),
            },
            ListedDevice {
                device_id: "named".into(),
                client_id: Some("phone-ada".into()),
                device_type: "iphone".into(),
                device_name: "iPhone".into(),
                last_seen: "2026-01-01T00:00:00Z".into(),
                created: "2025-01-01T00:00:00Z".into(),
            },
            ListedDevice {
                device_id: "new".into(),
                client_id: None,
                device_type: "iphone".into(),
                device_name: "iPhone".into(),
                last_seen: "2026-06-01T00:00:00Z".into(),
                created: "2026-06-01T00:00:00Z".into(),
            },
        ];
        let (kept, changed) = collapse_legacy(rows);
        assert!(changed);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].device_id, "new");
        assert_eq!(kept[1].device_id, "named");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_hardware_id_is_the_uuid_and_never_the_equals_sign() {
        let line = "    | |   \"IOPlatformUUID\" = \"4A9B2C3D-1111-2222-3333-ABCDEF012345\"\n";
        assert_eq!(
            parse_platform_uuid(line).as_deref(),
            Some("4A9B2C3D-1111-2222-3333-ABCDEF012345")
        );
        assert_eq!(parse_platform_uuid("\"IOPlatformUUID\" = \"\"\n"), None);
        assert_eq!(parse_platform_uuid("nothing here"), None);
    }

    #[test]
    fn a_saved_id_that_is_too_short_is_replaced_once_and_remembered() {
        let home =
            std::env::temp_dir().join(format!("albumen-roles-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("device-id"), "=\n").unwrap();
        let fresh = local_device_id(&home);
        assert!(is_valid_device_id(&fresh));
        assert_ne!(fresh, "=");
        assert_eq!(legacy_device_ids(&home), vec!["=".to_string()]);
        assert_eq!(local_device_id(&home), fresh);
        assert_eq!(legacy_device_ids(&home), vec!["=".to_string()]);
        std::fs::write(home.join("device-id"), "kept-id-0001\n").unwrap();
        assert_eq!(local_device_id(&home), "kept-id-0001");
        assert_eq!(legacy_device_ids(&home), vec!["=".to_string()]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn two_computers_do_not_share_an_id() {
        assert!(!is_valid_device_id("="));
        assert!(!is_valid_device_id(""));
        assert!(!is_valid_device_id("abc"));
        assert!(is_valid_device_id("b92b2de334d30ae4dcb5e5bda075bf42"));
        assert_ne!(random_device_id(), random_device_id());
    }
}
