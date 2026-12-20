// SPDX-License-Identifier: Apache-2.0

//! Persisted archive location configurations and capture-date selection rules.
//!
//! An archive location describes one destination (a local folder, mounted NAS
//! share, SMB share, or S3 prefix) and which slice of a library belongs there:
//! everything, specific capture years, inclusive ISO date ranges, and/or
//! undated items.
//!
//! Configs live in Albumen's data folder (`<data_dir>/archives/<name>.json`)
//! and are written atomically through [`crate::dest::write_atomic`]. Albumen
//! never writes into a photo folder.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::archive::{parse_size, ArchiveRules, DedupeScope, Preset};
use crate::day_layout::parse_date_name;
use crate::dest;
use crate::error::IngestError;
use crate::import_dest::CivilDay;
use crate::scale_settings::Pin;

const CONFIG_VERSION: u32 = 1;
const ARCHIVES_SUBDIR: &str = "archives";
const HOME_ENV: &str = "ALBUMEN_HOME";
pub const DEFAULT_ARCHIVE_LAYOUT: &str = "{YYYY}/{YYYY-MM-DD}";
pub const DEFAULT_ARCHIVE_RESERVE_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB

/// One rule inside a selective archive scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArchiveSelector {
    /// All items captured in this calendar year (e.g. 2016).
    Year { year: u16 },
    /// Inclusive ISO calendar date range (`YYYY-MM-DD` through `YYYY-MM-DD`).
    DateRange { start: String, end: String },
    /// Items with no resolved capture date.
    Undated,
}

impl ArchiveSelector {
    pub fn year(year: u16) -> Result<Self, IngestError> {
        if !(1..=9999).contains(&year) {
            return Err(IngestError::store(
                "archive",
                year.to_string(),
                "year must be between 0001 and 9999",
            ));
        }
        Ok(Self::Year { year })
    }

    pub fn date_range(start: &str, end: &str) -> Result<Self, IngestError> {
        let s = parse_date_name(start).ok_or_else(|| {
            IngestError::store(
                "archive",
                start,
                "date range start must be an ISO date YYYY-MM-DD",
            )
        })?;
        let e = parse_date_name(end).ok_or_else(|| {
            IngestError::store(
                "archive",
                end,
                "date range end must be an ISO date YYYY-MM-DD",
            )
        })?;
        if s > e {
            return Err(IngestError::store(
                "archive",
                format!("{start}..{end}"),
                "date range start must not be after end",
            ));
        }
        Ok(Self::DateRange {
            start: start.to_string(),
            end: end.to_string(),
        })
    }

    /// Parse `YYYY-MM-DD..YYYY-MM-DD` (or `YYYY-MM-DD..=YYYY-MM-DD`).
    pub fn parse_range(spec: &str) -> Result<Self, IngestError> {
        let trimmed = spec.trim();
        let (start, end) = trimmed
            .split_once("..=")
            .or_else(|| trimmed.split_once(".."))
            .ok_or_else(|| {
                IngestError::store(
                    "archive",
                    spec,
                    "date range must look like YYYY-MM-DD..YYYY-MM-DD",
                )
            })?;
        Self::date_range(start.trim(), end.trim())
    }

    /// Returns whether `day` satisfies this selector.
    pub fn matches(&self, day: Option<CivilDay>) -> bool {
        match self {
            Self::Year { year } => matches!(day, Some(d) if d.year == i32::from(*year)),
            Self::DateRange { start, end } => {
                let Some(d) = day else {
                    return false;
                };
                let (Some(s), Some(e)) = (parse_date_name(start), parse_date_name(end)) else {
                    return false;
                };
                let current = (i64::from(d.year), u32::from(d.month), u32::from(d.day));
                current >= s && current <= e
            }
            Self::Undated => day.is_none(),
        }
    }

    /// Convert to a viewer thumbnail cache [`Pin`] when representable.
    pub fn to_pin(&self) -> Option<Pin> {
        match self {
            Self::Year { year } => Some(Pin::Year(i64::from(*year))),
            Self::DateRange { start, end } => Some(Pin::Range(start.clone(), end.clone())),
            Self::Undated => None,
        }
    }

    pub fn validate(&self) -> Result<(), IngestError> {
        match self {
            Self::Year { year } => {
                Self::year(*year)?;
                Ok(())
            }
            Self::DateRange { start, end } => {
                Self::date_range(start, end)?;
                Ok(())
            }
            Self::Undated => Ok(()),
        }
    }
}

/// Which items from a source library belong in an archive location.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ArchiveSelection {
    /// Every non-skipped item in the source library.
    #[default]
    All,
    /// Only items matching at least one selector.
    Selected { selectors: Vec<ArchiveSelector> },
}

impl ArchiveSelection {
    pub fn selected(selectors: Vec<ArchiveSelector>) -> Result<Self, IngestError> {
        let selection = Self::Selected { selectors };
        selection.validate()?;
        Ok(selection)
    }

    /// Build an `ArchiveSelection` from viewer [`Pin`] date rules so archive
    /// copies and viewer thumbnail caches share the same selection vocabulary.
    pub fn from_pins(pins: &[Pin], include_undated: bool) -> Result<Self, IngestError> {
        let mut selectors = Vec::new();
        for pin in pins {
            match pin {
                Pin::Year(y) => {
                    let year = u16::try_from(*y).map_err(|_| {
                        IngestError::store("archive", y.to_string(), "year out of range")
                    })?;
                    selectors.push(ArchiveSelector::year(year)?);
                }
                Pin::Range(start, end) => {
                    selectors.push(ArchiveSelector::date_range(start, end)?);
                }
                Pin::Album(_) | Pin::Person(_) => {}
            }
        }
        if include_undated {
            selectors.push(ArchiveSelector::Undated);
        }
        if selectors.is_empty() {
            return Ok(Self::All);
        }
        Self::selected(selectors)
    }

    /// Date selectors represented as viewer [`Pin`]s.
    pub fn to_pins(&self) -> Vec<Pin> {
        match self {
            Self::All => Vec::new(),
            Self::Selected { selectors } => selectors.iter().filter_map(|s| s.to_pin()).collect(),
        }
    }

    /// Returns whether `day` is included by this selection.
    pub fn matches(&self, day: Option<CivilDay>) -> bool {
        match self {
            Self::All => true,
            Self::Selected { selectors } => selectors.iter().any(|s| s.matches(day)),
        }
    }

    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    pub fn validate(&self) -> Result<(), IngestError> {
        match self {
            Self::All => Ok(()),
            Self::Selected { selectors } => {
                if selectors.is_empty() {
                    return Err(IngestError::store(
                        "archive",
                        "selection",
                        "a selective archive must include at least one year, date range, or undated rule",
                    ));
                }
                for selector in selectors {
                    selector.validate()?;
                }
                Ok(())
            }
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::All => "all".to_string(),
            Self::Selected { selectors } => {
                let mut parts = Vec::new();
                for s in selectors {
                    match s {
                        ArchiveSelector::Year { year } => parts.push(format!("year:{year:04}")),
                        ArchiveSelector::DateRange { start, end } => {
                            parts.push(format!("range:{start}..{end}"))
                        }
                        ArchiveSelector::Undated => parts.push("undated".to_string()),
                    }
                }
                parts.join(", ")
            }
        }
    }
}

/// Build an [`ArchiveSelection`] from CLI flags (`--all`, `--year`, `--range`, `--include-undated`).
pub fn build_selection_from_flags(
    all: bool,
    years: &[u16],
    ranges: &[String],
    include_undated: bool,
) -> Result<ArchiveSelection, IngestError> {
    let has_specific = !years.is_empty() || !ranges.is_empty() || include_undated;
    if all && has_specific {
        return Err(IngestError::store(
            "archive",
            "--all",
            "--all cannot be combined with --year, --range, or --include-undated",
        ));
    }
    if all || !has_specific {
        return Ok(ArchiveSelection::All);
    }
    let mut selectors = Vec::new();
    for &year in years {
        let sel = ArchiveSelector::year(year)?;
        if !selectors.contains(&sel) {
            selectors.push(sel);
        }
    }
    for range in ranges {
        let sel = ArchiveSelector::parse_range(range)?;
        if !selectors.contains(&sel) {
            selectors.push(sel);
        }
    }
    if include_undated {
        selectors.push(ArchiveSelector::Undated);
    }
    ArchiveSelection::selected(selectors)
}

/// Persisted configuration for one named archive location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveLocationConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    pub name: String,
    pub dest: String,
    #[serde(default = "default_layout")]
    pub layout: String,
    #[serde(default)]
    pub selection: ArchiveSelection,
    #[serde(default = "default_dedupe")]
    pub dedupe: String,
    #[serde(default = "default_reserve_bytes")]
    pub reserve_bytes: u64,
    #[serde(default = "default_timezone")]
    pub timezone: String,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

fn default_layout() -> String {
    DEFAULT_ARCHIVE_LAYOUT.to_string()
}

fn default_dedupe() -> String {
    "content".to_string()
}

fn default_reserve_bytes() -> u64 {
    DEFAULT_ARCHIVE_RESERVE_BYTES
}

fn default_timezone() -> String {
    "local".to_string()
}

impl ArchiveLocationConfig {
    pub fn new(name: impl Into<String>, dest: impl Into<String>) -> Result<Self, IngestError> {
        let config = Self {
            version: CONFIG_VERSION,
            name: name.into(),
            dest: dest.into(),
            layout: default_layout(),
            selection: ArchiveSelection::All,
            dedupe: default_dedupe(),
            reserve_bytes: DEFAULT_ARCHIVE_RESERVE_BYTES,
            timezone: default_timezone(),
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), IngestError> {
        validate_archive_name(&self.name)?;
        if self.dest.trim().is_empty() {
            return Err(IngestError::store(
                "archive",
                &self.name,
                "archive destination must not be empty",
            ));
        }
        if self.layout.trim().is_empty() {
            return Err(IngestError::store(
                "archive",
                &self.name,
                "archive layout must not be empty",
            ));
        }
        DedupeScope::parse(&self.dedupe)?;
        self.selection.validate()?;
        if !self.timezone.eq_ignore_ascii_case("local") {
            crate::import_dest::parse_offset(&self.timezone).map_err(|err| {
                IngestError::store("archive", &self.timezone, err.to_string())
            })?;
        }
        Ok(())
    }

    /// Convert this location's rule settings into [`ArchiveRules`].
    pub fn to_rules(&self, preset: Preset) -> Result<ArchiveRules, IngestError> {
        self.validate()?;
        let mut rules = ArchiveRules::preset(preset).apply_flags(
            Some(self.layout.clone()),
            Some(&self.dedupe),
            None,
            None,
        )?;
        rules.selection = self.selection.clone();
        Ok(rules)
    }

    pub fn with_reserve_text(mut self, reserve: &str) -> Result<Self, IngestError> {
        self.reserve_bytes = parse_size(reserve)?;
        Ok(self)
    }
}

/// Validate that `name` is a safe filename slug for `<data_dir>/archives/<name>.json`.
pub fn validate_archive_name(name: &str) -> Result<(), IngestError> {
    if name.is_empty() || name.len() > 64 {
        return Err(IngestError::store(
            "archive",
            name,
            "archive name must be 1 to 64 characters",
        ));
    }
    if name.starts_with('.') || name.contains("..") {
        return Err(IngestError::store(
            "archive",
            name,
            "archive name must not start with '.' or contain '..'",
        ));
    }
    let valid = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.');
    if !valid {
        return Err(IngestError::store(
            "archive",
            name,
            "archive name may contain only ASCII letters, digits, '-', '_', and '.'",
        ));
    }
    Ok(())
}

/// Default Albumen data folder for archive configs when `--data-dir` is omitted.
pub fn default_archive_config_dir() -> PathBuf {
    if let Some(home) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
        return PathBuf::from(home);
    }
    if let Ok((_, data)) = crate::platform::platform_dirs() {
        return data;
    }
    std::env::temp_dir().join("albumen")
}

/// Path to `<data_dir>/archives/<name>.json`.
pub fn archive_config_path(data_dir: &Path, name: &str) -> Result<PathBuf, IngestError> {
    validate_archive_name(name)?;
    Ok(data_dir.join(ARCHIVES_SUBDIR).join(format!("{name}.json")))
}

/// Persist an archive location config atomically under `<data_dir>/archives/<name>.json`.
pub fn save_archive_config(
    data_dir: &Path,
    config: &ArchiveLocationConfig,
) -> Result<PathBuf, IngestError> {
    config.validate()?;
    let path = archive_config_path(data_dir, &config.name)?;
    let mut json = serde_json::to_vec_pretty(config)
        .map_err(|err| IngestError::store("archive", &config.name, err.to_string()))?;
    json.push(b'\n');
    dest::write_atomic(&path, &json)?;
    Ok(path)
}

/// Load a named archive location config from `<data_dir>/archives/<name>.json`.
pub fn load_archive_config(
    data_dir: &Path,
    name: &str,
) -> Result<ArchiveLocationConfig, IngestError> {
    let path = archive_config_path(data_dir, name)?;
    let bytes = fs::read(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            IngestError::store(
                "archive",
                name,
                format!("archive location '{name}' is not configured (expected {})", path.display()),
            )
        } else {
            IngestError::io(&path, err)
        }
    })?;
    let config: ArchiveLocationConfig = serde_json::from_slice(&bytes)
        .map_err(|err| IngestError::store("archive", path.display().to_string(), err.to_string()))?;
    config.validate()?;
    Ok(config)
}

/// List all saved archive location configs in `<data_dir>/archives`, sorted by name.
pub fn list_archive_configs(data_dir: &Path) -> Result<Vec<ArchiveLocationConfig>, IngestError> {
    let dir = data_dir.join(ARCHIVES_SUBDIR);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(IngestError::io(&dir, err)),
    };
    let mut configs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| IngestError::io(&dir, err))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let bytes = fs::read(&path).map_err(|err| IngestError::io(&path, err))?;
        let config: ArchiveLocationConfig = serde_json::from_slice(&bytes).map_err(|err| {
            IngestError::store("archive", path.display().to_string(), err.to_string())
        })?;
        config.validate()?;
        configs.push(config);
    }
    configs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(configs)
}

/// Plain text summary of one saved archive location.
pub fn format_archive_config(config: &ArchiveLocationConfig) -> String {
    [
        format!("name: {}", config.name),
        format!("dest: {}", config.dest),
        format!("layout: {}", config.layout),
        format!("selection: {}", config.selection.summary()),
        format!("dedupe: {}", config.dedupe),
        format!("reserve_bytes: {}", config.reserve_bytes),
        format!("timezone: {}", config.timezone),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Tmp;

    #[test]
    fn name_validation_rejects_traversal_and_spaces() {
        assert!(validate_archive_name("nas-2016").is_ok());
        assert!(validate_archive_name("offsite_1.local").is_ok());
        assert!(validate_archive_name("").is_err());
        assert!(validate_archive_name(".hidden").is_err());
        assert!(validate_archive_name("../escape").is_err());
        assert!(validate_archive_name("a/b").is_err());
        assert!(validate_archive_name("has space").is_err());
    }

    #[test]
    fn selection_matches_year_range_and_undated() {
        let sel = ArchiveSelection::selected(vec![
            ArchiveSelector::year(2016).unwrap(),
            ArchiveSelector::parse_range("2018-05-01..2018-06-30").unwrap(),
        ])
        .unwrap();
        assert!(sel.matches(Some(CivilDay::new(2016, 1, 1))));
        assert!(sel.matches(Some(CivilDay::new(2016, 12, 31))));
        assert!(!sel.matches(Some(CivilDay::new(2015, 12, 31))));
        assert!(sel.matches(Some(CivilDay::new(2018, 5, 1))));
        assert!(sel.matches(Some(CivilDay::new(2018, 6, 30))));
        assert!(!sel.matches(Some(CivilDay::new(2018, 7, 1))));
        assert!(!sel.matches(None));

        let with_undated = ArchiveSelection::selected(vec![ArchiveSelector::Undated]).unwrap();
        assert!(with_undated.matches(None));
        assert!(!with_undated.matches(Some(CivilDay::new(2016, 1, 1))));
    }

    #[test]
    fn selection_roundtrips_with_scale_pins() {
        let pins = vec![
            Pin::Year(2016),
            Pin::Range("2017-03-01".to_string(), "2017-03-31".to_string()),
        ];
        let sel = ArchiveSelection::from_pins(&pins, false).unwrap();
        assert_eq!(sel.to_pins(), pins);
    }

    #[test]
    fn config_save_load_list_and_update_roundtrip() {
        let tmp = Tmp::new();
        let data_dir = tmp.path().join("data");
        assert!(list_archive_configs(&data_dir).unwrap().is_empty());

        let mut cfg = ArchiveLocationConfig::new("local-nas", "/mnt/nas/archive").unwrap();
        cfg.selection = ArchiveSelection::selected(vec![ArchiveSelector::year(2016).unwrap()]).unwrap();
        let saved = save_archive_config(&data_dir, &cfg).unwrap();
        assert_eq!(saved, data_dir.join("archives").join("local-nas.json"));

        let loaded = load_archive_config(&data_dir, "local-nas").unwrap();
        assert_eq!(loaded, cfg);

        // Update selection to add 2017 and save again (atomic overwrite).
        cfg.selection = ArchiveSelection::selected(vec![
            ArchiveSelector::year(2016).unwrap(),
            ArchiveSelector::year(2017).unwrap(),
        ])
        .unwrap();
        save_archive_config(&data_dir, &cfg).unwrap();
        let reloaded = load_archive_config(&data_dir, "local-nas").unwrap();
        assert_eq!(reloaded.selection, cfg.selection);

        let second = ArchiveLocationConfig::new("offsite", "s3://bucket/photos").unwrap();
        save_archive_config(&data_dir, &second).unwrap();
        let listed = list_archive_configs(&data_dir).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].name, "local-nas");
        assert_eq!(listed[1].name, "offsite");
    }
}
