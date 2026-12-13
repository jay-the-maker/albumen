// SPDX-License-Identifier: Apache-2.0

//! The list of import destinations, stored in Albumen's data folder.
//!
//! Registering checks that the data folder and the destination do not contain
//! each other. A dry run returns the record and writes nothing.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::capture::CivilDay;
use super::layout::{check_relative_folder, render_layout, DEFAULT_LAYOUT};
use super::state::{read_optional, write_atomic};
use super::volume::{identity_mismatch, VolumeFacts, VolumeIdentity, VolumeProbe};
use super::{paths_nest, random_hex, rule, ImportDestError};

/// Default folder for a capture day Albumen does not trust.
pub const DEFAULT_UNDATED_FOLDER: &str = "unsorted";

const FILE_NAME: &str = "destinations.json";

/// How a destination looks right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DestinationStatus {
    Online,
    Offline,
    VolumeMismatch,
    ReadOnly,
    LowSpace,
}

impl DestinationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
            Self::VolumeMismatch => "volume_mismatch",
            Self::ReadOnly => "read_only",
            Self::LowSpace => "low_space",
        }
    }
}

/// One import destination remembered in the data folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportDestination {
    pub id: String,
    pub label: String,
    pub root: String,
    #[serde(default = "default_layout")]
    pub layout: String,
    #[serde(default = "default_undated")]
    pub undated_folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default)]
    pub dedup_across_names: bool,
    #[serde(default)]
    pub reserve_bytes: u64,
    #[serde(default)]
    pub reserve_percent: u8,
    #[serde(default)]
    pub volume: VolumeIdentity,
}

fn default_layout() -> String {
    DEFAULT_LAYOUT.to_string()
}

fn default_undated() -> String {
    DEFAULT_UNDATED_FOLDER.to_string()
}

impl ImportDestination {
    pub fn root_path(&self) -> PathBuf {
        PathBuf::from(&self.root)
    }

    pub fn offset_seconds(&self) -> Result<Option<i32>, ImportDestError> {
        self.timezone
            .as_deref()
            .map(super::capture::parse_offset)
            .transpose()
    }
}

/// Fields for a new destination. Omitted layout and undated folder take the defaults.
#[derive(Debug, Clone)]
pub struct NewDestination {
    pub label: String,
    pub root: PathBuf,
    pub layout: Option<String>,
    pub undated_folder: Option<String>,
    pub timezone: Option<String>,
    pub dedup_across_names: bool,
    pub reserve_bytes: u64,
    pub reserve_percent: u8,
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct DestinationFile {
    destinations: Vec<ImportDestination>,
}

fn file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

/// Remember `spec`. `dry_run` validates and returns the record without writing.
pub fn register(
    data_dir: &Path,
    spec: &NewDestination,
    probe: &dyn VolumeProbe,
    dry_run: bool,
) -> Result<ImportDestination, ImportDestError> {
    let label = spec.label.trim();
    if label.is_empty() || label.chars().any(|ch| ch.is_control()) {
        return Err(rule("a destination needs a label"));
    }
    if spec.reserve_percent > 100 {
        return Err(rule("reserve percent is between 0 and 100"));
    }
    let layout = spec
        .layout
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(DEFAULT_LAYOUT);
    render_layout(
        layout,
        CivilDay::new(1990, 1, 1),
        Some("member"),
        Some("device"),
    )?;
    let undated = spec
        .undated_folder
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(DEFAULT_UNDATED_FOLDER);
    check_relative_folder(undated)?;
    if let Some(timezone) = spec.timezone.as_deref() {
        super::capture::parse_offset(timezone)?;
    }
    let root = normalize_path(&spec.root)?;
    refuse_nesting(data_dir, &root)?;
    if !spec.root.is_dir() && !root.is_dir() {
        return Err(rule(format!(
            "destination folder is not a directory: {}",
            spec.root.display()
        )));
    }
    let facts = probe.probe(&root)?;
    if !facts.exists || !facts.is_dir {
        return Err(rule(format!(
            "destination folder is not available: {}",
            root.display()
        )));
    }
    let record = ImportDestination {
        id: random_hex(16)?,
        label: label.to_string(),
        root: root.display().to_string(),
        layout: layout.to_string(),
        undated_folder: undated.to_string(),
        timezone: spec.timezone.clone(),
        dedup_across_names: spec.dedup_across_names,
        reserve_bytes: spec.reserve_bytes,
        reserve_percent: spec.reserve_percent,
        volume: facts.identity,
    };
    if dry_run {
        return Ok(record);
    }
    let mut file = load(data_dir)?;
    file.destinations.push(record.clone());
    save(data_dir, &file)?;
    Ok(record)
}

pub fn list_destinations(data_dir: &Path) -> Result<Vec<ImportDestination>, ImportDestError> {
    Ok(load(data_dir)?.destinations)
}

pub fn get_destination(data_dir: &Path, id: &str) -> Result<ImportDestination, ImportDestError> {
    load(data_dir)?
        .destinations
        .into_iter()
        .find(|dest| dest.id == id)
        .ok_or_else(|| rule(format!("unknown import destination {id}")))
}

/// Drop a destination from the list. Files in the folder stay where they are.
pub fn remove_destination(data_dir: &Path, id: &str) -> Result<(), ImportDestError> {
    let mut file = load(data_dir)?;
    let before = file.destinations.len();
    file.destinations.retain(|dest| dest.id != id);
    if file.destinations.len() == before {
        return Err(rule(format!("unknown import destination {id}")));
    }
    save(data_dir, &file)
}

/// Read volume facts and report status. Writes nothing.
pub fn destination_status(
    data_dir: &Path,
    id: &str,
    probe: &dyn VolumeProbe,
    incoming_bytes: u64,
) -> Result<DestinationStatus, ImportDestError> {
    let dest = get_destination(data_dir, id)?;
    let facts = probe.probe(&dest.root_path())?;
    Ok(check_destination(&dest, &facts, incoming_bytes))
}

/// Status from facts already read. Writes nothing.
pub fn check_destination(
    dest: &ImportDestination,
    facts: &VolumeFacts,
    incoming_bytes: u64,
) -> DestinationStatus {
    if !facts.exists || !facts.is_dir {
        return DestinationStatus::Offline;
    }
    if identity_mismatch(&dest.volume, &facts.identity) {
        return DestinationStatus::VolumeMismatch;
    }
    if facts.read_only {
        return DestinationStatus::ReadOnly;
    }
    let needed = required_free(
        incoming_bytes,
        dest.reserve_bytes,
        dest.reserve_percent,
        facts.total_bytes,
    );
    if facts.free_bytes < needed {
        DestinationStatus::LowSpace
    } else {
        DestinationStatus::Online
    }
}

pub fn required_free(incoming: u64, reserve_bytes: u64, reserve_percent: u8, total: u64) -> u64 {
    let percent = u64::from(reserve_percent.min(100));
    let portion = total.saturating_mul(percent) / 100;
    incoming
        .saturating_add(reserve_bytes)
        .saturating_add(portion)
}

fn load(data_dir: &Path) -> Result<DestinationFile, ImportDestError> {
    let Some(bytes) = read_optional(&file_path(data_dir))? else {
        return Ok(DestinationFile::default());
    };
    serde_json::from_slice(&bytes).map_err(|err| rule(format!("destinations.json: {err}")))
}

fn save(data_dir: &Path, file: &DestinationFile) -> Result<(), ImportDestError> {
    let bytes = serde_json::to_vec_pretty(file).map_err(|err| rule(err.to_string()))?;
    write_atomic(&file_path(data_dir), &bytes)
}

fn refuse_nesting(data_dir: &Path, dest: &Path) -> Result<(), ImportDestError> {
    for protected in protected_dirs(data_dir) {
        let protected = normalize_path(&protected)?;
        if !paths_nest(&protected, dest) {
            continue;
        }
        let message = if protected == dest {
            format!(
                "refusing destination {}: it is the data folder",
                dest.display()
            )
        } else if protected.starts_with(dest) {
            format!(
                "refusing destination {}: the data folder {} is inside it",
                dest.display(),
                protected.display()
            )
        } else {
            format!(
                "refusing destination {}: it is inside the data folder {}",
                dest.display(),
                protected.display()
            )
        };
        return Err(rule(message));
    }
    Ok(())
}

fn protected_dirs(data_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![data_dir.to_path_buf()];
    if let Ok(home) = std::env::var("ALBUMEN_HOME") {
        if !home.is_empty() {
            let home = PathBuf::from(home);
            if home != data_dir {
                dirs.push(home);
            }
        }
    }
    dirs
}

pub(crate) fn normalize_path(path: &Path) -> Result<PathBuf, ImportDestError> {
    if path.as_os_str().is_empty() {
        return Err(rule("a path must not be empty"));
    }
    if let Ok(canon) = fs::canonicalize(path) {
        return Ok(canon);
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|err| crate::IngestError::io(path, err))?
            .join(path)
    };
    lexical_clean(&absolute)
}

fn lexical_clean(path: &Path) -> Result<PathBuf, ImportDestError> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(rule(format!(
                        "refusing a path that escapes its root: {}",
                        path.display()
                    )));
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_dest::volume::online_facts;
    use crate::import_dest::FixedProbe;
    use crate::test_support::Tmp;
    use std::collections::BTreeMap;

    fn snap(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        if root.exists() {
            walk(root, root, &mut out);
        }
        out
    }

    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }

    fn spec(root: &Path) -> NewDestination {
        NewDestination {
            label: "Camera roll".to_string(),
            root: root.to_path_buf(),
            layout: None,
            undated_folder: None,
            timezone: None,
            dedup_across_names: false,
            reserve_bytes: 0,
            reserve_percent: 0,
        }
    }

    #[test]
    fn data_folder_and_destination_must_stay_apart() {
        let tmp = Tmp::new();
        let dest = tmp.path().join("photos");
        let home_inside = dest.join("albumen");
        fs::create_dir_all(&home_inside).unwrap();
        let err = register(
            &home_inside,
            &spec(&dest),
            &FixedProbe {
                facts: online_facts(1),
            },
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("data folder"), "{err}");
        assert!(!home_inside.join("destinations.json").exists());

        let home = tmp.path().join("home");
        let nested = home.join("photos");
        fs::create_dir_all(&nested).unwrap();
        let err = register(
            &home,
            &spec(&nested),
            &FixedProbe {
                facts: online_facts(1),
            },
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("inside the data folder"), "{err}");

        let same = tmp.path().join("same");
        fs::create_dir_all(&same).unwrap();
        assert!(register(
            &same,
            &spec(&same),
            &FixedProbe {
                facts: online_facts(1),
            },
            true,
        )
        .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_into_the_data_folder_is_refused() {
        let tmp = Tmp::new();
        let real = tmp.path().join("real");
        let home = real.join("albumen");
        fs::create_dir_all(&home).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = register(
            &home,
            &spec(&link),
            &FixedProbe {
                facts: online_facts(1),
            },
            true,
        )
        .unwrap_err();
        assert!(err.to_string().contains("data folder"), "{err}");
        assert!(!home.join("destinations.json").exists());
    }

    #[test]
    fn dry_run_writes_nothing_and_apply_round_trips() {
        let tmp = Tmp::new();
        let home = tmp.path().join("home");
        let dest = tmp.path().join("photos");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("keep.txt"), b"keep").unwrap();
        let before_home = snap(&home);
        let before_dest = snap(&dest);
        let probe = FixedProbe {
            facts: online_facts(7),
        };
        let planned = register(&home, &spec(&dest), &probe, true).unwrap();
        assert_eq!(planned.layout, DEFAULT_LAYOUT);
        assert_eq!(planned.undated_folder, DEFAULT_UNDATED_FOLDER);
        assert!(!planned.dedup_across_names);
        assert_eq!(planned.volume.device_id, Some(7));
        assert_eq!(snap(&home), before_home);
        assert_eq!(snap(&dest), before_dest);

        let saved = register(&home, &spec(&dest), &probe, false).unwrap();
        assert!(home.join("destinations.json").is_file());
        assert_eq!(snap(&dest), before_dest);
        assert_eq!(list_destinations(&home).unwrap().len(), 1);
        assert_eq!(
            get_destination(&home, &saved.id).unwrap().label,
            "Camera roll"
        );

        let status = destination_status(&home, &saved.id, &probe, 0).unwrap();
        assert_eq!(status, DestinationStatus::Online);
        assert_eq!(snap(&dest), before_dest);

        fs::write(dest.join("still-there.txt"), b"yes").unwrap();
        remove_destination(&home, &saved.id).unwrap();
        assert!(list_destinations(&home).unwrap().is_empty());
        assert_eq!(fs::read(dest.join("still-there.txt")).unwrap(), b"yes");
        assert_eq!(fs::read(dest.join("keep.txt")).unwrap(), b"keep");
    }

    #[test]
    fn status_reports_offline_mismatch_read_only_and_low_space() {
        let tmp = Tmp::new();
        let home = tmp.path().join("home");
        let dest = tmp.path().join("photos");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let saved = register(
            &home,
            &spec(&dest),
            &FixedProbe {
                facts: online_facts(4),
            },
            false,
        )
        .unwrap();
        let before = snap(&dest);

        let mut offline = online_facts(4);
        offline.exists = false;
        offline.is_dir = false;
        assert_eq!(
            destination_status(&home, &saved.id, &FixedProbe { facts: offline }, 0).unwrap(),
            DestinationStatus::Offline
        );

        assert_eq!(
            destination_status(
                &home,
                &saved.id,
                &FixedProbe {
                    facts: online_facts(99),
                },
                0
            )
            .unwrap(),
            DestinationStatus::VolumeMismatch
        );
        let mut uuid = online_facts(4);
        uuid.identity.volume_uuid = Some("other".to_string());
        assert_eq!(
            check_destination(&get_destination(&home, &saved.id).unwrap(), &uuid, 0),
            DestinationStatus::VolumeMismatch
        );

        let mut readonly = online_facts(4);
        readonly.read_only = true;
        assert_eq!(
            destination_status(&home, &saved.id, &FixedProbe { facts: readonly }, 0).unwrap(),
            DestinationStatus::ReadOnly
        );

        let mut tight = online_facts(4);
        tight.free_bytes = 10;
        assert_eq!(
            destination_status(
                &home,
                &saved.id,
                &FixedProbe {
                    facts: tight.clone()
                },
                11
            )
            .unwrap(),
            DestinationStatus::LowSpace
        );
        tight.free_bytes = 100;
        let mut reserved = get_destination(&home, &saved.id).unwrap();
        reserved.reserve_bytes = 5_000;
        assert_eq!(
            check_destination(&reserved, &tight, 0),
            DestinationStatus::LowSpace
        );
        reserved.reserve_bytes = 0;
        reserved.reserve_percent = 10;
        tight.free_bytes = 50;
        tight.total_bytes = 1_000;
        assert_eq!(
            check_destination(&reserved, &tight, 0),
            DestinationStatus::LowSpace
        );
        tight.free_bytes = 100;
        tight.total_bytes = 1_000;
        reserved.reserve_percent = 0;
        assert_eq!(
            check_destination(&reserved, &tight, 100),
            DestinationStatus::Online
        );
        assert_eq!(snap(&dest), before);
    }
}
