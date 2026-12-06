// SPDX-License-Identifier: Apache-2.0

//! Library root, data folder, and import staging.
//!
//! A saved choice wins. Otherwise the library is the one this process opened,
//! the data folder is `ALBUMEN_HOME` or the platform data directory, and
//! staging is unset. The record lives in that default data folder. A data
//! folder or staging directory that resolves inside a source is refused,
//! including through a relative path or a symlink.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use albumen_ingest::{dest, platform_dirs, SourceRoot};
use serde_json::{json, Value};

const FILE: &str = "paths.json";

#[derive(Debug, Clone, Default)]
struct Saved {
    library: Option<String>,
    data_dir: Option<String>,
    staging: Option<String>,
}

#[derive(Debug, Clone)]
struct Resolved {
    library: PathBuf,
    library_from: &'static str,
    data_dir: PathBuf,
    data_from: &'static str,
    staging: Option<PathBuf>,
    staging_from: &'static str,
}

/// Where a path record is stored when nothing has been saved over the data folder.
pub fn default_data_dir() -> (PathBuf, &'static str) {
    if let Ok(home) = std::env::var("ALBUMEN_HOME") {
        if !home.is_empty() {
            return (PathBuf::from(home), "ALBUMEN_HOME");
        }
    }
    match platform_dirs() {
        Ok((_, data)) => (data, "platform"),
        Err(_) => (std::env::temp_dir().join("albumen"), "platform"),
    }
}

fn config_file() -> PathBuf {
    default_data_dir().0.join(FILE)
}

fn read_saved() -> Result<Saved, String> {
    let file = config_file();
    if !file.exists() {
        return Ok(Saved::default());
    }
    let text =
        fs::read_to_string(&file).map_err(|err| format!("reading {}: {err}", file.display()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|err| format!("paths record {}: {err}", file.display()))?;
    Ok(Saved {
        library: string_field(&value, "library"),
        data_dir: string_field(&value, "data_dir"),
        staging: string_field(&value, "staging"),
    })
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn open_source(path: &Path) -> Result<SourceRoot, String> {
    SourceRoot::open(path).map_err(|err| err.to_string())
}

fn resolve_with(process_library: &Path, saved: &Saved) -> Result<Resolved, String> {
    let process = open_source(process_library)?;
    let (library, library_from) = match saved.library.as_deref() {
        Some(path) if Path::new(path).is_dir() => (
            open_source(Path::new(path))?.canonical().to_path_buf(),
            "saved",
        ),
        _ => (process.canonical().to_path_buf(), "process"),
    };
    let (data_dir, data_from) = match saved.data_dir.as_deref() {
        Some(path) => (PathBuf::from(path), "saved"),
        None => default_data_dir(),
    };
    let (staging, staging_from) = match saved.staging.as_deref() {
        Some(path) => (Some(PathBuf::from(path)), "saved"),
        None => (None, "unset"),
    };
    Ok(Resolved {
        library,
        library_from,
        data_dir,
        data_from,
        staging,
        staging_from,
    })
}

/// Read the resolved paths. Writes nothing.
pub fn read(process_library: &Path) -> Result<Value, String> {
    let saved = read_saved()?;
    let resolved = resolve_with(process_library, &saved)?;
    Ok(value(&resolved, None))
}

/// Remember new paths. Without `apply`, return the plan and write nothing.
pub fn set(
    process_library: &Path,
    library: Option<&str>,
    data_dir: Option<&str>,
    staging: Option<&str>,
    apply: bool,
) -> Result<Value, String> {
    if library.is_none() && data_dir.is_none() && staging.is_none() {
        return Err("paths_set needs library, data_dir, or staging".to_string());
    }
    let mut saved = read_saved()?;
    if let Some(path) = library {
        if path.is_empty() || !Path::new(path).is_dir() {
            return Err(format!("library is not a directory: {path}"));
        }
        let source = open_source(Path::new(path))?;
        saved.library = Some(source.canonical().display().to_string());
    }
    let sources = sources_for(&resolve_with(process_library, &saved)?, process_library)?;
    if let Some(path) = data_dir {
        let kept = checked_dir(&sources, Path::new(path))?;
        saved.data_dir = Some(kept);
    }
    if let Some(path) = staging {
        let kept = checked_dir(&sources, Path::new(path))?;
        saved.staging = Some(kept);
    }
    let resolved = resolve_with(process_library, &saved)?;
    let sources = sources_for(&resolved, process_library)?;
    refuse_all(&sources, &resolved.data_dir)?;
    if let Some(staging) = &resolved.staging {
        refuse_all(&sources, staging)?;
    }
    refuse_all(&sources, &config_file())?;
    if !apply {
        return Ok(value(&resolved, Some(true)));
    }
    write_saved(&saved)?;
    dest::create_dir_all(&resolved.data_dir).map_err(|err| err.to_string())?;
    if let Some(staging) = &resolved.staging {
        dest::create_dir_all(staging).map_err(|err| err.to_string())?;
    }
    Ok(value(&resolved, Some(false)))
}

fn sources_for(resolved: &Resolved, process_library: &Path) -> Result<Vec<SourceRoot>, String> {
    let mut sources = vec![open_source(&resolved.library)?];
    let process = open_source(process_library)?;
    if process.canonical() != sources[0].canonical() {
        sources.push(process);
    }
    Ok(sources)
}

fn checked_dir(sources: &[SourceRoot], path: &Path) -> Result<String, String> {
    if path.as_os_str().is_empty() {
        return Err("a path must not be empty".to_string());
    }
    refuse_all(sources, path)?;
    Ok(remember(path))
}

fn refuse_all(sources: &[SourceRoot], dest: &Path) -> Result<(), String> {
    for source in sources {
        source.refuse_inside(dest).map_err(|err| err.to_string())?;
    }
    Ok(())
}

fn remember(path: &Path) -> String {
    if let Ok(canonical) = path.canonicalize() {
        return canonical.display().to_string();
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    absolute.display().to_string()
}

/// A data folder remembered over the platform default, when one was saved.
pub fn saved_data_dir() -> Option<PathBuf> {
    let saved = read_saved().ok()?;
    saved.data_dir.map(PathBuf::from)
}

/// The photo folder remembered in the data folder, when that directory exists.
pub fn saved_library() -> Option<PathBuf> {
    let saved = read_saved().ok()?;
    let path = PathBuf::from(saved.library?);
    path.is_dir().then_some(path)
}

/// Remember the photo folder in the data folder.
///
/// The folder is opened as a source and is not modified. The record is
/// `paths.json` in `ALBUMEN_HOME` or the platform data directory. A record
/// inside the photo folder is refused. The record has no version, so an
/// update of the program opens the same folder.
pub fn remember_library(library: &Path) -> Result<PathBuf, String> {
    if library.as_os_str().is_empty() || !library.is_dir() {
        return Err(format!("library is not a directory: {}", library.display()));
    }
    let source = open_source(library)?;
    let canonical = source.canonical().to_path_buf();
    let (data_dir, _) = default_data_dir();
    source
        .refuse_inside(&data_dir)
        .map_err(|err| err.to_string())?;
    source
        .refuse_inside(&config_file())
        .map_err(|err| err.to_string())?;
    let mut saved = read_saved()?;
    saved.library = Some(canonical.display().to_string());
    write_saved(&saved)?;
    Ok(canonical)
}

fn write_saved(saved: &Saved) -> Result<(), String> {
    let file = config_file();
    let Some(parent) = file.parent() else {
        return Err("paths record has no directory".to_string());
    };
    dest::create_dir_all(parent).map_err(|err| err.to_string())?;
    let bytes = serde_json::to_vec_pretty(&json!({
        "library": saved.library,
        "data_dir": saved.data_dir,
        "staging": saved.staging,
    }))
    .map_err(|err| err.to_string())?;
    let partial = parent.join(format!(
        "paths.json.partial-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    {
        let mut handle = dest::create_file(&partial).map_err(|err| err.to_string())?;
        handle
            .write_all(&bytes)
            .map_err(|err| format!("writing {}: {err}", partial.display()))?;
        handle
            .sync_all()
            .map_err(|err| format!("syncing {}: {err}", partial.display()))?;
    }
    dest::rename(&partial, &file).map_err(|err| err.to_string())?;
    let _ = dest::sync_dir(parent);
    Ok(())
}

fn value(resolved: &Resolved, dry_run: Option<bool>) -> Value {
    let mut out = json!({
        "library": {
            "path": resolved.library.display().to_string(),
            "from": resolved.library_from,
        },
        "data_dir": {
            "path": resolved.data_dir.display().to_string(),
            "from": resolved.data_from,
        },
        "staging": {
            "path": resolved.staging.as_ref().map(|path| path.display().to_string()),
            "from": resolved.staging_from,
        },
    });
    if let Some(dry_run) = dry_run {
        out["dry_run"] = json!(dry_run);
        out["applied"] = json!(!dry_run);
    }
    out
}
