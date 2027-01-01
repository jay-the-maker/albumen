// SPDX-License-Identifier: Apache-2.0

//! Command-line administration for the host archive backup location.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use serde_json::{json, Value};

use crate::browser::simplified_path;
use crate::paths::default_data_dir;
use crate::roles::{clean_path, read_profile_strict, DeviceProfile};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Set(PathBuf),
    Show,
    Off,
}

pub fn run_from_env(action: Action, library: Option<&Path>) -> Result<String, String> {
    let (home, _) = default_data_dir();
    run_with_home(&home, action, library)
}

fn run_with_home(home: &Path, action: Action, library: Option<&Path>) -> Result<String, String> {
    check_home_dir(home)?;
    match action {
        Action::Show => {
            let profile = read_profile_strict(home)?;
            Ok(format_state(&profile))
        }
        Action::Off => {
            check_not_root_on_other_owner(home)?;
            // Without a data folder no archive has been chosen. Create nothing.
            if !home.exists() {
                return Ok(
                    "Archive location is off. This server is not receiving backups.".to_string(),
                );
            }
            let home_resolved = resolve_path_lenient(home)?;
            for known_library in discover_libraries(home, library, false)? {
                let library_resolved = resolve_path_lenient(&known_library)?;
                if is_inside(&library_resolved, &home_resolved) {
                    return Err(format!(
                        "data folder {} is inside the library {}. Albumen keeps its data outside the library. Nothing was changed.",
                        home_resolved.display(),
                        library_resolved.display()
                    ));
                }
            }
            let _ = read_profile_strict(home)?;
            let change = json!({"roles": {"archive": false}});
            let profile = apply_host_update(home, &change)?;
            Ok(format_state(&profile))
        }
        Action::Set(dir) => {
            check_not_root_on_other_owner(home)?;
            let (archive_canonical, saved_dir) = validate_archive_dir(&dir)?;

            let home_resolved = resolve_path_lenient(home)?;
            if is_inside(&home_resolved, &archive_canonical) {
                return Err(format!(
                    "archive folder {} cannot be the data folder or inside the data folder {}",
                    archive_canonical.display(),
                    home_resolved.display()
                ));
            }

            if is_inside(&archive_canonical, &home_resolved) {
                return Err(format!(
                    "archive folder {} contains Albumen's data folder {}. Choose a separate folder.",
                    archive_canonical.display(),
                    home_resolved.display()
                ));
            }

            let libraries = discover_libraries(home, library, true)?;
            if libraries.is_empty() {
                return Err(
                    "no library location is known yet; set ALBUMEN_LIBRARY or pass --library so the archive location can be checked against it"
                        .to_string(),
                );
            }
            for known_library in &libraries {
                let library_resolved = resolve_path_lenient(known_library)?;
                if is_inside(&library_resolved, &home_resolved) {
                    return Err(format!(
                        "data folder {} is inside the library {}. Albumen keeps its data outside the library. Nothing was changed.",
                        home_resolved.display(),
                        library_resolved.display()
                    ));
                }
                if is_inside(&archive_canonical, &library_resolved)
                    && !is_inside(&library_resolved, &archive_canonical)
                {
                    return Err(format!(
                        "archive folder {} contains the library {}. Choose a separate folder.",
                        archive_canonical.display(),
                        library_resolved.display()
                    ));
                }
                // The photo folder itself may hold backups, added as verified copies.
                let same = library_resolved == archive_canonical
                    || is_inside(&library_resolved, &archive_canonical)
                        && is_inside(&archive_canonical, &library_resolved);
                if !same && is_inside(&library_resolved, &archive_canonical) {
                    return Err(format!(
                        "archive folder {} cannot be inside the library {}",
                        archive_canonical.display(),
                        library_resolved.display()
                    ));
                }
            }

            check_dir_writable(&archive_canonical)?;
            let _ = read_profile_strict(home)?;
            let change = json!({
                "roles": {
                    "archive": true,
                },
                "archive_directory": saved_dir,
            });
            let profile = apply_host_update(home, &change)?;
            Ok(format_state(&profile))
        }
    }
}

fn apply_host_update(home: &Path, change: &Value) -> Result<DeviceProfile, String> {
    crate::lan::update_local_host(home, change)
}

fn format_state(profile: &DeviceProfile) -> String {
    let dir = profile
        .archive_directory
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    match (profile.roles.archive, dir) {
        (true, Some(path)) => format!(
            "Archive location is on: {path}\nNew backups are saved there, each checked by fingerprint."
        ),
        (true, None) => {
            "Archive location is not set. This server is not receiving backups.".to_string()
        }
        (false, Some(path)) => format!(
            "Archive location is off. This server is not receiving backups.\nSaved folder: {path}"
        ),
        (false, None) => {
            "Archive location is off. This server is not receiving backups.".to_string()
        }
    }
}

fn check_home_dir(home: &Path) -> Result<(), String> {
    match std::fs::metadata(home) {
        Ok(meta) => {
            if !meta.is_dir() {
                return Err(format!(
                    "data folder {} exists and is not a directory",
                    home.display()
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if std::fs::symlink_metadata(home).is_ok() {
                return Err(format!(
                    "data folder {} is a broken symlink",
                    home.display()
                ));
            }
            Ok(())
        }
        Err(err) => Err(format!(
            "could not access data folder {}: {err}",
            home.display()
        )),
    }
}

#[cfg(unix)]
fn check_not_root_on_other_owner(home: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;

    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let resolved = resolve_path_lenient(home)?;
    let owner_uid = resolved
        .ancestors()
        .find_map(|candidate| std::fs::metadata(candidate).ok())
        .map(|meta| meta.uid())
        .unwrap_or(0);
    if owner_uid != 0 {
        return Err(format!(
            "data folder {} belongs to another user (uid {owner_uid}). \
             Files saved as root would be unreadable by that user, so nothing was changed. \
             Run the command as the data folder's owner. On Ubuntu: \
             sudo -u albumen env ALBUMEN_HOME={} albumen-mcp archive off \
             (replace off with set <dir> to choose a folder)",
            home.display(),
            home.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_not_root_on_other_owner(_home: &Path) -> Result<(), String> {
    Ok(())
}

fn validate_path_clean(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("archive folder path cannot be empty".to_string());
    }
    if clean_path(text) != text {
        return Err(
            "archive folder path cannot contain control characters, leading or trailing whitespace, or exceed 4096 characters"
                .to_string(),
        );
    }
    Ok(())
}

fn validate_archive_dir(dir: &Path) -> Result<(PathBuf, String), String> {
    let raw = dir
        .to_str()
        .ok_or_else(|| "archive folder path must be valid UTF-8".to_string())?;
    validate_path_clean(raw)?;

    let absolute = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|err| format!("could not determine current directory: {err}"))?
            .join(dir)
    };

    let meta = match std::fs::metadata(&absolute) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(format!(
                "archive folder {} does not exist",
                absolute.display()
            ));
        }
        Err(err) => {
            return Err(format!(
                "could not access archive folder {}: {err}",
                absolute.display()
            ));
        }
    };
    if !meta.is_dir() {
        return Err(format!(
            "archive path {} is not a directory",
            absolute.display()
        ));
    }

    let canonical = std::fs::canonicalize(&absolute).map_err(|err| {
        format!(
            "could not resolve archive folder {}: {err}",
            absolute.display()
        )
    })?;
    if !canonical.is_dir() {
        return Err(format!(
            "archive path {} is not a directory",
            canonical.display()
        ));
    }

    let canonical_str = canonical
        .to_str()
        .ok_or_else(|| "archive folder path must be valid UTF-8".to_string())?;
    validate_path_clean(canonical_str)?;

    let saved = simplified_path(canonical_str);
    validate_path_clean(&saved)?;

    Ok((canonical, saved))
}

#[cfg(unix)]
fn check_dir_writable(path: &Path) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| format!("archive folder path {} contains a NUL byte", path.display()))?;
    let rc = unsafe {
        libc::faccessat(
            libc::AT_FDCWD,
            c_path.as_ptr(),
            libc::W_OK | libc::X_OK,
            libc::AT_EACCESS,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    Err(format!(
        "archive folder {} is not writable by the current user: {err}",
        path.display()
    ))
}

#[cfg(windows)]
fn check_dir_writable(path: &Path) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt;

    // Request permission to add files and folders without creating anything.
    const FILE_ADD_FILE: u32 = 0x0002;
    const FILE_ADD_SUBDIRECTORY: u32 = 0x0004;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    std::fs::OpenOptions::new()
        .access_mode(FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map(|_| ())
        .map_err(|err| {
            format!(
                "archive folder {} is not writable by the current user: {err}",
                path.display()
            )
        })
}

#[cfg(not(any(unix, windows)))]
fn check_dir_writable(path: &Path) -> Result<(), String> {
    Err(format!(
        "cannot check whether archive folder {} is writable on this platform",
        path.display()
    ))
}

/// Refuse an archive that overlaps the library this server reads. Every backup
/// request checks this, including archive folders saved by Devices & Roles or
/// by an earlier version.
pub(crate) fn check_archive_separate(library: &Path, archive: &Path) -> Result<(), String> {
    let refuse = || {
        format!(
            "The archive folder {} overlaps the photo library {}. Choose a separate archive folder.",
            archive.display(),
            library.display()
        )
    };
    let lib = resolve_path_lenient(library)?;
    let arc = resolve_path_lenient(archive)?;
    // The photo folder itself may be the archive. Backups are then added
    // beside the photos as fingerprint-verified copies in year and day
    // folders, and existing files are never replaced. A folder strictly
    // inside the library, or one that contains the library, stays refused.
    let same = lib == arc || is_inside(&lib, &arc) && is_inside(&arc, &lib);
    if !same && (is_inside(&lib, &arc) || is_inside(&arc, &lib)) {
        return Err(refuse());
    }
    // A dangling symbolic link or a parent component in a path that does not
    // exist yet would make directory creation follow a different location.
    if archive
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(format!(
            "The archive folder {} contains '..'. Choose the archive folder by its direct path.",
            archive.display()
        ));
    }
    for ancestor in archive.ancestors() {
        if let Ok(meta) = std::fs::symlink_metadata(ancestor) {
            if meta.file_type().is_symlink() && std::fs::metadata(ancestor).is_err() {
                return Err(format!(
                    "The archive folder {} goes through a symbolic link that cannot be opened: {}.",
                    archive.display(),
                    ancestor.display()
                ));
            }
        }
    }
    Ok(())
}

/// Check a day folder that a backup is about to be placed in.
///
/// When the archive is the photo folder itself, its year and day folders are
/// inside the library, which is allowed only in that case. The copies are
/// written through `dest` and never replace an existing file.
pub(crate) fn check_placement_folder(
    library: &Path,
    archive: &Path,
    folder: &Path,
) -> Result<(), String> {
    let lib = resolve_path_lenient(library)?;
    let arc = resolve_path_lenient(archive)?;
    let archive_is_library = lib == arc || is_inside(&lib, &arc) && is_inside(&arc, &lib);
    if archive_is_library {
        check_direct_path(folder)?;
        let day = resolve_path_lenient(folder)?;
        if is_inside(&lib, &day) {
            return Ok(());
        }
        // A year or day folder that is a symbolic link must not send the
        // backup outside the folder the person chose.
        return Err(format!(
            "The backup folder {} leads outside the archive folder {}. This backup was not saved.",
            folder.display(),
            archive.display()
        ));
    }
    check_archive_separate(library, folder)
}

/// Refuse '..' and dangling symbolic links in a folder path.
fn check_direct_path(archive: &Path) -> Result<(), String> {
    if archive
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(format!(
            "The archive folder {} contains '..'. Choose the archive folder by its direct path.",
            archive.display()
        ));
    }
    for ancestor in archive.ancestors() {
        if let Ok(meta) = std::fs::symlink_metadata(ancestor) {
            if meta.file_type().is_symlink() && std::fs::metadata(ancestor).is_err() {
                return Err(format!(
                    "The archive folder {} goes through a symbolic link that cannot be opened: {}.",
                    archive.display(),
                    ancestor.display()
                ));
            }
        }
    }
    Ok(())
}

/// Whether `child` is `parent` or a folder below it. Both are resolved paths.
/// On Unix, also compare directory identities so a bind mount or a filesystem
/// that ignores letter case cannot hide an overlap.
fn is_inside(parent: &Path, child: &Path) -> bool {
    if child.starts_with(parent) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(base) = std::fs::metadata(parent) {
            return child.ancestors().any(|ancestor| {
                std::fs::metadata(ancestor)
                    .is_ok_and(|meta| meta.dev() == base.dev() && meta.ino() == base.ino())
            });
        }
    }
    #[cfg(windows)]
    {
        let lower = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
        return lower(child).starts_with(lower(parent));
    }
    #[allow(unreachable_code)]
    false
}

fn discover_libraries(
    home: &Path,
    explicit: Option<&Path>,
    strict: bool,
) -> Result<Vec<PathBuf>, String> {
    let mut libraries = Vec::new();
    if let Some(path) = explicit {
        if !path.as_os_str().is_empty() {
            libraries.push(path.to_path_buf());
        }
    }
    if let Some(raw) = std::env::var_os("ALBUMEN_LIBRARY") {
        if !raw.is_empty() {
            libraries.push(PathBuf::from(raw));
        }
    }
    let read = |file: &Path| -> Result<Option<String>, String> {
        match std::fs::read_to_string(file) {
            Ok(text) => Ok(Some(text)),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) if !strict => Ok(None),
            Err(err) => Err(format!(
                "could not read {} to find the library ({err}). Nothing was changed.",
                file.display()
            )),
        }
    };
    for file in [
        home.join("library-path.txt"),
        home.join("browser").join("library-path.txt"),
        home.join(crate::lan::SERVED_LIBRARY_FILE),
    ] {
        if let Some(text) = read(&file)? {
            let text = text.strip_suffix('\n').unwrap_or(&text);
            let text = text.strip_suffix('\r').unwrap_or(text);
            if !text.is_empty() {
                libraries.push(PathBuf::from(text));
            }
        }
    }
    for file in [home.join("paths.json"), home.join("lan-server.json")] {
        if let Some(text) = read(&file)? {
            let value: Value = match serde_json::from_str(&text) {
                Ok(value) => value,
                Err(_) if !strict => continue,
                Err(err) => {
                    return Err(format!(
                        "could not read {} to find the library ({err}). Nothing was changed.",
                        file.display()
                    ));
                }
            };
            if let Some(library) = value.get("library").and_then(Value::as_str) {
                if !library.is_empty() {
                    libraries.push(PathBuf::from(library));
                }
            }
        }
    }
    match discover_linux_service_library(home, &mut libraries) {
        Err(_) if !strict => {}
        result => result?,
    }
    Ok(libraries)
}

#[cfg(target_os = "linux")]
fn discover_linux_service_library(home: &Path, libraries: &mut Vec<PathBuf>) -> Result<(), String> {
    let service_home = Path::new("/var/lib/albumen");
    let is_service_home = home == service_home
        || resolve_path_lenient(home)
            .ok()
            .is_some_and(|resolved| resolved == service_home);
    if !is_service_home {
        return Ok(());
    }
    match std::fs::read_to_string("/etc/albumen/albumen.env") {
        Ok(text) => libraries.push(parse_env_file_library(&text)),
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!(
                "could not read /etc/albumen/albumen.env ({err}). Nothing was changed."
            ))
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn discover_linux_service_library(
    _home: &Path,
    _libraries: &mut Vec<PathBuf>,
) -> Result<(), String> {
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn parse_env_file_library(text: &str) -> PathBuf {
    let mut last: Option<String> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let line = line
            .strip_prefix("export")
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .map(str::trim_start)
            .unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "ALBUMEN_LIBRARY" {
            continue;
        }
        let value = strip_matching_quotes(value.trim());
        last = Some(value.to_string());
    }
    match last {
        Some(value) if !value.trim().is_empty() => PathBuf::from(value),
        _ => PathBuf::from("/srv/albumen/library"),
    }
}

#[cfg(any(target_os = "linux", test))]
fn strip_matching_quotes(text: &str) -> &str {
    if text.len() >= 2
        && ((text.starts_with('"') && text.ends_with('"'))
            || (text.starts_with('\'') && text.ends_with('\'')))
    {
        &text[1..text.len() - 1]
    } else {
        text
    }
}

fn resolve_path_lenient(path: &Path) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|err| format!("could not determine current directory: {err}"))?
            .join(path)
    };
    if let Ok(canonical) = std::fs::canonicalize(&absolute) {
        return Ok(canonical);
    }
    let components: Vec<Component<'_>> = absolute.components().collect();
    for prefix_len in (1..components.len()).rev() {
        let prefix: PathBuf = components[..prefix_len].iter().collect();
        if let Ok(mut resolved) = std::fs::canonicalize(&prefix) {
            for component in &components[prefix_len..] {
                match component {
                    Component::Normal(part) => resolved.push(part),
                    Component::CurDir => {}
                    Component::ParentDir => {
                        resolved.pop();
                    }
                    Component::RootDir | Component::Prefix(_) => {}
                }
            }
            if let Ok(canonical) = std::fs::canonicalize(&resolved) {
                return Ok(canonical);
            }
            return Ok(resolved);
        }
    }
    Ok(normalize_lexical(&absolute))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_file_parsing_handles_quotes_comments_and_last_value() {
        assert_eq!(
            parse_env_file_library("# only comments\nOTHER=1\n"),
            PathBuf::from("/srv/albumen/library")
        );
        assert_eq!(
            parse_env_file_library("ALBUMEN_LIBRARY=\"\"\n"),
            PathBuf::from("/srv/albumen/library")
        );
        assert_eq!(
            parse_env_file_library(
                "ALBUMEN_LIBRARY='/mnt/first'\nALBUMEN_LIBRARY=\"/mnt/my photos\"\n"
            ),
            PathBuf::from("/mnt/my photos")
        );
        assert_eq!(
            parse_env_file_library("export ALBUMEN_LIBRARY=/mnt/second\n"),
            PathBuf::from("/mnt/second")
        );
    }

    #[test]
    fn day_folders_inside_the_library_are_allowed_only_when_the_archive_is_the_library() {
        let td = tempfile::TempDir::new().unwrap();
        let root = std::fs::canonicalize(td.path()).unwrap();
        let library = root.join("library");
        let archive = root.join("archive");
        std::fs::create_dir_all(library.join("2026/2026-12-31")).unwrap();
        std::fs::create_dir_all(archive.join("2026/2026-12-31")).unwrap();
        let day = library.join("2026/2026-12-31");
        assert!(check_placement_folder(&library, &library, &day).is_ok());
        assert!(check_placement_folder(&library, &library, &library).is_ok());
        assert!(
            check_placement_folder(&library, &archive, &archive.join("2026/2026-12-31")).is_ok()
        );
        assert!(check_placement_folder(&library, &archive, &day).is_err());

        #[cfg(unix)]
        {
            let outside = root.join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, library.join("2025")).unwrap();
            assert!(check_placement_folder(&library, &library, &library.join("2025")).is_err());
            assert!(
                check_placement_folder(&library, &library, &library.join("2025/2025-01-01"))
                    .is_err()
            );
        }
    }

    #[test]
    fn backup_archive_must_be_separate_from_the_library() {
        let td = tempfile::TempDir::new().unwrap();
        let root = std::fs::canonicalize(td.path()).unwrap();
        let library = root.join("library");
        let archive = root.join("archive");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(&archive).unwrap();
        assert!(check_archive_separate(&library, &archive).is_ok());
        assert!(check_archive_separate(&library, &archive.join("new")).is_ok());
        assert!(check_archive_separate(&library, &library).is_ok());
        for overlapping in [library.join("new"), root.clone()] {
            assert!(check_archive_separate(&library, &overlapping).is_err());
        }
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&library, &link).unwrap();
            assert!(check_archive_separate(&library, &link.join("new")).is_err());
            let dangling = root.join("dangling");
            std::os::unix::fs::symlink(library.join("missing"), &dangling).unwrap();
            assert!(check_archive_separate(&library, &dangling).is_err());
        }
    }
}
