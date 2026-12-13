// SPDX-License-Identifier: Apache-2.0

//! Add-only placement into an import destination.
//!
//! Each new file is staged as `.{name}.albumen-partial-<hex>`, synced, read
//! back, and published with [`crate::dest::publish_noreplace`]. An existing
//! file is left in place. A different file under the same camera name gets
//! `stem__2.ext`, and companions take that same suffix. Receipts stay in the
//! data folder.

use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};

use super::capture::{CaptureClocksSource, CaptureResolution, CivilDay, DateSource};
use super::index::{self, FingerprintIndex};
use super::layout::render_layout;
use super::receipt::{
    self, abort_session, append_receipt, exact_retry, file_matches, is_strict_partial,
    partial_name, remember_partial, safe_join, stored_sha, Receipt,
};
use super::registry::{self, check_destination, DestinationStatus, ImportDestination};
use super::volume::VolumeProbe;
use super::{rule, ImportDestError};
use crate::dest;
use crate::discover::check_filename;

/// One spool file. `filename` is the camera name to publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingFile {
    pub path: PathBuf,
    pub filename: String,
}

/// One import item: a primary and the companions that travel with it.
#[derive(Debug, Clone)]
pub struct PlaceRequest {
    pub destination_id: String,
    pub item_id: String,
    pub device: String,
    pub member: Option<String>,
    pub files: Vec<IncomingFile>,
    pub today: CivilDay,
    /// Leave verified partials and an open session. Publish is skipped.
    pub stage_only: bool,
}

/// What happened to the item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceResult {
    Stored,
    AlreadyPresent,
    StoredSuffixed,
    Undated,
    Failed,
    Staged,
}

impl PlaceResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stored => "stored",
            Self::AlreadyPresent => "already_present",
            Self::StoredSuffixed => "stored_suffixed",
            Self::Undated => "undated",
            Self::Failed => "failed",
            Self::Staged => "staged",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceReport {
    pub result: PlaceResult,
    pub relative_paths: Vec<String>,
    pub capture_day: Option<String>,
    pub capture_source: Option<String>,
    pub session_id: Option<String>,
    pub message: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Still,
    Video,
    Adjustment,
    Other,
}

#[derive(Clone)]
struct Plan {
    source: PathBuf,
    source_name: String,
    sha: [u8; 32],
    sha_hex: String,
    size: u64,
    base_name: String,
    /// Relative path of a copy that is already kept, when this file needs no write.
    kept_at: Option<String>,
}

/// Group a flat spool by filename stem. A still, its Live Photo movie, and
/// its `.aae` share one group.
pub fn group_spool(files: &[IncomingFile]) -> Vec<Vec<IncomingFile>> {
    let mut groups: Vec<(String, Vec<IncomingFile>)> = Vec::new();
    for file in files {
        let key = stem_key(&file.filename);
        if let Some((_, group)) = groups.iter_mut().find(|(existing, _)| existing == &key) {
            group.push(file.clone());
        } else {
            groups.push((key, vec![file.clone()]));
        }
    }
    groups.into_iter().map(|(_, group)| group).collect()
}

/// Place one item. Destination writes go through [`crate::dest`].
pub fn place(
    data_dir: &Path,
    request: &PlaceRequest,
    probe: &dyn VolumeProbe,
    clocks: &dyn CaptureClocksSource,
) -> Result<PlaceReport, ImportDestError> {
    if request.item_id.trim().is_empty() || request.device.trim().is_empty() {
        return Err(rule("an import item needs an id and a device"));
    }
    if request.files.is_empty() {
        return Err(rule("an import item needs a file"));
    }
    let roles = assign_roles(&request.files)?;
    let dest = registry::get_destination(data_dir, &request.destination_id)?;
    let root = dest.root_path();
    for file in &request.files {
        if path_inside(&root, &file.path)? {
            return Err(rule(format!(
                "refusing to read {} from inside the destination",
                file.path.display()
            )));
        }
    }
    let incoming = incoming_bytes(&request.files)?;
    let facts = probe.probe(&root)?;
    let status = check_destination(&dest, &facts, incoming);
    if status != DestinationStatus::Online {
        return fail_status(data_dir, request, status, incoming);
    }
    let index = index::update_index(data_dir, &dest)?;
    let mut plans = hash_plans(&roles, &root, data_dir, &dest, &index)?;
    let primary = plans
        .iter()
        .position(|plan| plan.source == roles[0].0.path)
        .ok_or_else(|| rule("the primary file was not hashed"))?;
    let resolution = resolve_day(&plans[primary].source, request, &dest, clocks)?;
    let (rel_dir, capture_day, capture_source, undated) = folder_for(&dest, request, &resolution)?;
    if plans.iter().all(|plan| plan.kept_at.is_some()) {
        let paths: Vec<_> = plans
            .iter()
            .filter_map(|plan| plan.kept_at.clone())
            .collect();
        receipt_all(
            data_dir,
            request,
            &dest,
            &plans,
            &paths,
            PlaceResult::AlreadyPresent,
            capture_day.clone(),
            capture_source.clone(),
            &vec![false; plans.len()],
        )?;
        return Ok(report(
            PlaceResult::AlreadyPresent,
            paths,
            capture_day,
            capture_source,
            None,
            "already kept",
        ));
    }
    let target = join_dir(&root, &rel_dir);
    let needing: Vec<Plan> = plans
        .iter()
        .filter(|plan| plan.kept_at.is_none())
        .cloned()
        .collect();
    let stem = split_name(&needing[0].base_name).0;
    let floor = receipt::item_suffix(data_dir, &dest.id, &request.item_id, &stem)?;
    let (suffix, writes) = choose_suffix(&target, &needing, floor)?;
    if writes.iter().all(|write| !*write) {
        let paths = final_paths(&rel_dir, &needing, suffix);
        for (plan, path) in needing.iter().zip(paths.iter()) {
            // The folder already has these bytes under the chosen name.
            if let Some(index) = plans.iter().position(|item| item.source == plan.source) {
                plans[index].kept_at = Some(path.clone());
            }
        }
        let paths: Vec<_> = plans
            .iter()
            .map(|plan| {
                plan.kept_at
                    .clone()
                    .unwrap_or_else(|| join_rel(&rel_dir, &suffixed(&plan.base_name, suffix)))
            })
            .collect();
        receipt_all(
            data_dir,
            request,
            &dest,
            &plans,
            &paths,
            PlaceResult::AlreadyPresent,
            capture_day.clone(),
            capture_source.clone(),
            &vec![false; plans.len()],
        )?;
        return Ok(report(
            PlaceResult::AlreadyPresent,
            paths,
            capture_day,
            capture_source,
            None,
            "already in the destination folder",
        ));
    }
    dest::create_dir_all(&target)?;
    dest::sync_dir(&target)?;
    let session = receipt::open_session(data_dir, &dest.id)?;
    let published = publish_group(
        data_dir,
        request,
        &dest,
        &root,
        &rel_dir,
        &target,
        &needing,
        suffix,
        &writes,
        &session,
        capture_day.clone(),
        capture_source.clone(),
        undated,
    );
    match published {
        Ok(report) => Ok(report),
        Err(err) => {
            let _ = abort_session(data_dir, &session, &root);
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn publish_group(
    data_dir: &Path,
    request: &PlaceRequest,
    dest: &ImportDestination,
    root: &Path,
    rel_dir: &str,
    target: &Path,
    needing: &[Plan],
    suffix: u32,
    writes: &[bool],
    session: &str,
    capture_day: Option<String>,
    capture_source: Option<String>,
    undated: bool,
) -> Result<PlaceReport, ImportDestError> {
    let mut partials = Vec::new();
    let mut written = false;
    for (plan, write) in needing.iter().zip(writes.iter()) {
        let name = suffixed(&plan.base_name, suffix);
        let relative = join_rel(rel_dir, &name);
        if !write {
            append_receipt(
                data_dir,
                &receipt_line(
                    request,
                    dest,
                    plan,
                    Some(relative),
                    PlaceResult::AlreadyPresent,
                    capture_day.clone(),
                    capture_source.clone(),
                ),
            )?;
            continue;
        }
        let partial = partial_name(&name)?;
        let partial_rel = join_rel(rel_dir, &partial);
        remember_partial(data_dir, session, &partial_rel)?;
        let partial_path = target.join(&partial);
        if let Err(err) = stage_verified(&plan.source, &partial_path, &plan.sha) {
            let _ = forget_recorded(data_dir, session, &partial_rel, root);
            return Err(err);
        }
        partials.push(partial_rel.clone());
        written = true;
        if request.stage_only {
            continue;
        }
        let final_path = target.join(&name);
        match dest::publish_noreplace(&partial_path, &final_path) {
            Ok(()) => {
                receipt::forget_partial(data_dir, session, &partial_rel)?;
            }
            Err(crate::IngestError::AlreadyExists { .. }) => {
                let same = file_matches(&final_path, &plan.sha_hex);
                let _ = dest::remove_file(&partial_path);
                receipt::forget_partial(data_dir, session, &partial_rel)?;
                if !same {
                    return Err(rule(format!(
                        "refusing to replace {} in {}",
                        name,
                        target.display()
                    )));
                }
                append_receipt(
                    data_dir,
                    &receipt_line(
                        request,
                        dest,
                        plan,
                        Some(relative),
                        PlaceResult::AlreadyPresent,
                        capture_day.clone(),
                        capture_source.clone(),
                    ),
                )?;
                continue;
            }
            Err(err) => {
                if file_matches(&final_path, &plan.sha_hex) {
                    let _ = dest::remove_file(&partial_path);
                    receipt::forget_partial(data_dir, session, &partial_rel)?;
                } else {
                    return Err(err.into());
                }
            }
        }
        append_receipt(
            data_dir,
            &receipt_line(
                request,
                dest,
                plan,
                Some(relative.clone()),
                file_result(undated, suffix),
                capture_day.clone(),
                capture_source.clone(),
            ),
        )?;
        index::note_stored(data_dir, &dest.id, root, &relative)?;
    }
    if request.stage_only {
        return Ok(report(
            PlaceResult::Staged,
            partials,
            capture_day,
            capture_source,
            Some(session.to_string()),
            "staged",
        ));
    }
    receipt::complete_session(data_dir, session)?;
    let result = if !written {
        PlaceResult::AlreadyPresent
    } else {
        file_result(undated, suffix)
    };
    let paths: Vec<_> = needing
        .iter()
        .map(|plan| join_rel(rel_dir, &suffixed(&plan.base_name, suffix)))
        .collect();
    Ok(report(
        result,
        paths,
        capture_day,
        capture_source,
        Some(session.to_string()),
        result.as_str(),
    ))
}

fn file_result(undated: bool, suffix: u32) -> PlaceResult {
    if undated {
        PlaceResult::Undated
    } else if suffix > 1 {
        PlaceResult::StoredSuffixed
    } else {
        PlaceResult::Stored
    }
}

fn stage_verified(src: &Path, partial: &Path, expected: &[u8; 32]) -> Result<(), ImportDestError> {
    let mtime = crate::mtime::mtime_of(src)?;
    let mut input = File::open(crate::platform::io_path(src))
        .map_err(|err| crate::IngestError::io(src, err))?;
    let mut output = dest::open_new(partial)?;
    let written = crate::checksum::copy_hashed(&mut input, &mut output, src, partial)?;
    if written != *expected {
        drop(output);
        let _ = dest::remove_file(partial);
        return Err(rule("the spool changed while it was copied"));
    }
    let expected_mtime = crate::mtime::representable_mtime(mtime);
    dest::set_mtime_on(&output, partial, expected_mtime)?;
    output
        .sync_all()
        .map_err(|err| crate::IngestError::io(partial, err))?;
    drop(output);
    let actual = crate::sha256_file(partial)?;
    if actual != *expected {
        let removed = dest::remove_file(partial).is_ok();
        let name = partial
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("partial");
        return Err(crate::IngestError::checksum_mismatch(
            name,
            crate::checksum::to_hex(expected),
            crate::checksum::to_hex(&actual),
            partial.display().to_string(),
            removed,
        )
        .into());
    }
    let stored = crate::mtime::mtime_of(partial)?;
    if !crate::mtime::mtime_matches(expected_mtime, stored) {
        let removed = dest::remove_file(partial).is_ok();
        return Err(crate::IngestError::MtimeNotPreserved {
            filename: partial
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("partial")
                .to_string(),
            expected_unix_nanos: crate::mtime::to_unix_nanos_string(expected_mtime),
            actual_unix_nanos: crate::mtime::to_unix_nanos_string(stored),
            destination: partial.display().to_string(),
            removed,
        }
        .into());
    }
    if let Some(parent) = partial.parent() {
        dest::sync_dir(parent)?;
    }
    Ok(())
}

fn forget_recorded(
    data_dir: &Path,
    session: &str,
    relative: &str,
    root: &Path,
) -> Result<(), ImportDestError> {
    if is_strict_partial(file_name(relative)) {
        if let Some(path) = safe_join(root, relative) {
            if path.is_file() {
                dest::remove_file(&path)?;
            }
        }
    }
    receipt::forget_partial(data_dir, session, relative)
}

fn file_name(relative: &str) -> &str {
    relative.rsplit(['/', '\\']).next().unwrap_or(relative)
}

fn fail_status(
    data_dir: &Path,
    request: &PlaceRequest,
    status: DestinationStatus,
    size_hint: u64,
) -> Result<PlaceReport, ImportDestError> {
    for file in &request.files {
        let size = fs::metadata(&file.path)
            .map(|meta| meta.len())
            .unwrap_or(size_hint);
        append_receipt(
            data_dir,
            &Receipt {
                item_id: request.item_id.clone(),
                device: request.device.clone(),
                destination_id: request.destination_id.clone(),
                relative_path: None,
                source_filename: file.filename.clone(),
                sha256: None,
                size,
                capture_day: None,
                capture_source: None,
                result: PlaceResult::Failed.as_str().to_string(),
            },
        )?;
    }
    Ok(report(
        PlaceResult::Failed,
        Vec::new(),
        None,
        None,
        None,
        status.as_str(),
    ))
}

fn assign_roles(
    files: &[IncomingFile],
) -> Result<Vec<(IncomingFile, Kind, String)>, ImportDestError> {
    let mut indexed: Vec<(IncomingFile, Kind)> = Vec::new();
    for file in files {
        check_filename(&file.filename)?;
        if crate::platform::is_windows_reserved_component(&file.filename) {
            return Err(rule(format!(
                "refusing reserved filename {}",
                file.filename
            )));
        }
        if file.filename.starts_with('.') || is_strict_partial(&file.filename) {
            return Err(rule(format!(
                "refusing a hidden import name {}",
                file.filename
            )));
        }
        indexed.push((file.clone(), kind_of(&file.filename)));
    }
    let primary = indexed
        .iter()
        .position(|(_, kind)| *kind == Kind::Still)
        .or_else(|| indexed.iter().position(|(_, kind)| *kind == Kind::Video))
        .or_else(|| indexed.iter().position(|(_, kind)| *kind == Kind::Other))
        .or_else(|| {
            indexed
                .iter()
                .position(|(_, kind)| *kind == Kind::Adjustment)
        })
        .ok_or_else(|| rule("an import item needs a primary file"))?;
    let stem = if indexed[primary].1 == Kind::Adjustment {
        split_name(&aae_publish_name(&indexed[primary].0.filename)).0
    } else {
        split_name(&indexed[primary].0.filename).0
    };
    let mut out = Vec::new();
    for (index, (file, kind)) in indexed.into_iter().enumerate() {
        let base = if kind == Kind::Adjustment {
            if index == primary {
                aae_publish_name(&file.filename)
            } else {
                format!("{stem}.AAE")
            }
        } else if index == primary {
            file.filename.clone()
        } else {
            let (_, ext) = split_name(&file.filename);
            let Some(ext) = ext else {
                return Err(rule(format!(
                    "companion {} needs an extension",
                    file.filename
                )));
            };
            format!("{stem}.{ext}")
        };
        check_filename(&base)?;
        out.push((file, kind, base));
    }
    // The primary plan is first so capture clocks are read from it.
    out.swap(0, primary);
    let mut names = Vec::new();
    for (_, _, base) in &out {
        if names.iter().any(|existing: &String| existing == base) {
            return Err(rule(format!("duplicate publish name {base}")));
        }
        names.push(base.clone());
    }
    Ok(out)
}

fn hash_plans(
    roles: &[(IncomingFile, Kind, String)],
    root: &Path,
    data_dir: &Path,
    dest: &ImportDestination,
    index: &FingerprintIndex,
) -> Result<Vec<Plan>, ImportDestError> {
    let mut plans = Vec::new();
    for (file, _, base) in roles {
        let sha = crate::sha256_file(&file.path)?;
        let sha_hex = crate::checksum::to_hex(&sha);
        let size = fs::metadata(&file.path)
            .map_err(|err| crate::IngestError::io(&file.path, err))?
            .len();
        let kept_at = kept_copy(
            data_dir,
            &dest.id,
            root,
            &file.filename,
            &sha_hex,
            dest.dedup_across_names,
            index,
        )?;
        plans.push(Plan {
            source: file.path.clone(),
            source_name: file.filename.clone(),
            sha,
            sha_hex,
            size,
            base_name: base.clone(),
            kept_at,
        });
    }
    Ok(plans)
}

fn kept_copy(
    data_dir: &Path,
    destination_id: &str,
    root: &Path,
    source_filename: &str,
    sha_hex: &str,
    dedup: bool,
    index: &FingerprintIndex,
) -> Result<Option<String>, ImportDestError> {
    if let Some(relative) = exact_retry(data_dir, destination_id, source_filename, sha_hex)? {
        if still_there(root, &relative, sha_hex) {
            return Ok(Some(relative));
        }
    }
    if dedup {
        if let Some(entry) = index::find_sha(index, sha_hex) {
            if still_there(root, &entry.relative_path, sha_hex) {
                return Ok(Some(entry.relative_path.clone()));
            }
        }
        if let Some(relative) = stored_sha(data_dir, destination_id, sha_hex)? {
            if still_there(root, &relative, sha_hex) {
                return Ok(Some(relative));
            }
        }
    }
    Ok(None)
}

fn still_there(root: &Path, relative: &str, sha_hex: &str) -> bool {
    safe_join(root, relative)
        .map(|path| file_matches(&path, sha_hex))
        .unwrap_or(false)
}

fn resolve_day(
    primary: &Path,
    request: &PlaceRequest,
    dest: &ImportDestination,
    clocks: &dyn CaptureClocksSource,
) -> Result<CaptureResolution, ImportDestError> {
    let read = clocks.clocks(primary)?;
    Ok(super::capture::resolve_capture_day(
        &read,
        request.today,
        dest.offset_seconds()?,
    ))
}

fn folder_for(
    dest: &ImportDestination,
    request: &PlaceRequest,
    resolution: &CaptureResolution,
) -> Result<(String, Option<String>, Option<String>, bool), ImportDestError> {
    match resolution {
        CaptureResolution::Day { day, source } => {
            let path = render_layout(
                &dest.layout,
                *day,
                request.member.as_deref(),
                Some(request.device.as_str()).filter(|text| !text.is_empty()),
            )?;
            Ok((
                path_text(&path),
                Some(day.format()),
                Some(source_name(*source)),
                false,
            ))
        }
        CaptureResolution::Undated { reason } => Ok((
            dest.undated_folder.clone(),
            None,
            Some(reason.as_str().to_string()),
            true,
        )),
    }
}

fn source_name(source: DateSource) -> String {
    source.as_str().to_string()
}

fn choose_suffix(
    dir: &Path,
    needing: &[Plan],
    floor: u32,
) -> Result<(u32, Vec<bool>), ImportDestError> {
    let floor = floor.max(1);
    if needing.is_empty() {
        return Ok((floor, Vec::new()));
    }
    if !dir.exists() {
        return Ok((floor, vec![true; needing.len()]));
    }
    let mut count = 0usize;
    for entry in fs::read_dir(dir).map_err(|err| crate::IngestError::io(dir, err))? {
        entry.map_err(|err| crate::IngestError::io(dir, err))?;
        count += 1;
    }
    let cap = u32::try_from(count.saturating_add(8))
        .unwrap_or(u32::MAX)
        .max(floor)
        .max(8);
    for suffix in floor..=cap {
        let mut writes = Vec::with_capacity(needing.len());
        let mut clash = false;
        for plan in needing {
            let name = suffixed(&plan.base_name, suffix);
            match occupy(dir, &name, &plan.sha)? {
                Occupy::Free => writes.push(true),
                Occupy::Same => writes.push(false),
                Occupy::Clash => {
                    clash = true;
                    break;
                }
            }
        }
        if !clash {
            return Ok((suffix, writes));
        }
    }
    Err(rule(format!("no free name in {}", dir.display())))
}

enum Occupy {
    Free,
    Same,
    Clash,
}

fn occupy(dir: &Path, name: &str, sha: &[u8; 32]) -> Result<Occupy, ImportDestError> {
    let path = dir.join(name);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {
            let existing = crate::sha256_file(&path)?;
            return Ok(if existing == *sha {
                Occupy::Same
            } else {
                Occupy::Clash
            });
        }
        Ok(_) => return Ok(Occupy::Clash),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(crate::IngestError::io(&path, err).into()),
    }
    if let Some(other) = crate::platform::case_collision(dir, name)? {
        let existing = crate::sha256_file(&dir.join(&other))?;
        return Ok(if existing == *sha {
            Occupy::Same
        } else {
            Occupy::Clash
        });
    }
    Ok(Occupy::Free)
}

fn suffixed(filename: &str, suffix: u32) -> String {
    if suffix <= 1 {
        return filename.to_string();
    }
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}__{suffix}.{ext}")
        }
        _ => format!("{filename}__{suffix}"),
    }
}

fn kind_of(filename: &str) -> Kind {
    let ext = filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match ext.as_deref() {
        Some("aae" | "adjustment") => Kind::Adjustment,
        Some("mov" | "mp4" | "m4v") => Kind::Video,
        Some(
            "jpg" | "jpeg" | "heic" | "heif" | "hif" | "png" | "tif" | "tiff" | "avif" | "webp",
        ) => Kind::Still,
        _ => Kind::Other,
    }
}

fn aae_publish_name(filename: &str) -> String {
    let stripped = strip_ascii_suffix(filename, ".adjustment").unwrap_or(filename);
    let (stem, _) = split_name(stripped);
    format!("{stem}.AAE")
}

fn strip_ascii_suffix<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let head = name.get(..name.len().saturating_sub(suffix.len()))?;
    let tail = name.get(name.len().saturating_sub(suffix.len())..)?;
    if tail.eq_ignore_ascii_case(suffix) {
        Some(head)
    } else {
        None
    }
}

fn stem_key(filename: &str) -> String {
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => stem.to_ascii_lowercase(),
        _ => filename.to_ascii_lowercase(),
    }
}

fn split_name(filename: &str) -> (String, Option<String>) {
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            (stem.to_string(), Some(ext.to_string()))
        }
        _ => (filename.to_string(), None),
    }
}

fn incoming_bytes(files: &[IncomingFile]) -> Result<u64, ImportDestError> {
    let mut total = 0u64;
    for file in files {
        let meta =
            fs::metadata(&file.path).map_err(|err| crate::IngestError::io(&file.path, err))?;
        if !meta.is_file() {
            return Err(crate::IngestError::NotAFile(file.path.clone()).into());
        }
        total = total.saturating_add(meta.len());
    }
    Ok(total)
}

fn path_inside(root: &Path, file: &Path) -> Result<bool, ImportDestError> {
    let Ok(root) = fs::canonicalize(root) else {
        return Ok(false);
    };
    let file = fs::canonicalize(file).map_err(|err| crate::IngestError::io(file, err))?;
    Ok(file.starts_with(root))
}

fn join_dir(root: &Path, relative: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for part in relative.split('/') {
        if !part.is_empty() && part != "." {
            out.push(part);
        }
    }
    out
}

fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn path_text(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn final_paths(rel_dir: &str, needing: &[Plan], suffix: u32) -> Vec<String> {
    needing
        .iter()
        .map(|plan| join_rel(rel_dir, &suffixed(&plan.base_name, suffix)))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn receipt_all(
    data_dir: &Path,
    request: &PlaceRequest,
    dest: &ImportDestination,
    plans: &[Plan],
    paths: &[String],
    result: PlaceResult,
    capture_day: Option<String>,
    capture_source: Option<String>,
    writes: &[bool],
) -> Result<(), ImportDestError> {
    for (index, plan) in plans.iter().enumerate() {
        let file_result = if writes.get(index).copied().unwrap_or(false) {
            result
        } else {
            PlaceResult::AlreadyPresent
        };
        let relative = paths.get(index).cloned().or_else(|| plan.kept_at.clone());
        append_receipt(
            data_dir,
            &receipt_line(
                request,
                dest,
                plan,
                relative,
                file_result,
                capture_day.clone(),
                capture_source.clone(),
            ),
        )?;
    }
    Ok(())
}

fn receipt_line(
    request: &PlaceRequest,
    dest: &ImportDestination,
    plan: &Plan,
    relative: Option<String>,
    result: PlaceResult,
    capture_day: Option<String>,
    capture_source: Option<String>,
) -> Receipt {
    Receipt {
        item_id: request.item_id.clone(),
        device: request.device.clone(),
        destination_id: dest.id.clone(),
        relative_path: relative,
        source_filename: plan.source_name.clone(),
        sha256: Some(plan.sha_hex.clone()),
        size: plan.size,
        capture_day,
        capture_source,
        result: result.as_str().to_string(),
    }
}

fn report(
    result: PlaceResult,
    relative_paths: Vec<String>,
    capture_day: Option<String>,
    capture_source: Option<String>,
    session_id: Option<String>,
    message: &str,
) -> PlaceReport {
    PlaceReport {
        result,
        relative_paths,
        capture_day,
        capture_source,
        session_id,
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_dest::capture::{CaptureClocks, ClockStamp};
    use crate::import_dest::registry;
    use crate::import_dest::volume::online_facts;
    use crate::import_dest::{cleanup_dead_partials, FixedProbe, NewDestination, PlaceResult};
    use crate::test_support::Tmp;
    use std::collections::BTreeMap;
    use std::time::{Duration, UNIX_EPOCH};

    struct World {
        _tmp: Tmp,
        home: PathBuf,
        dest: PathBuf,
        id: String,
    }

    fn world(dedup: bool, layout: Option<&str>) -> World {
        let tmp = Tmp::new();
        let home = tmp.path().join("home");
        let dest = tmp.path().join("photos");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let saved = registry::register(
            &home,
            &NewDestination {
                label: "Camera roll".to_string(),
                root: dest.clone(),
                layout: layout.map(str::to_string),
                undated_folder: None,
                timezone: None,
                dedup_across_names: dedup,
                reserve_bytes: 0,
                reserve_percent: 0,
            },
            &FixedProbe {
                facts: online_facts(3),
            },
            false,
        )
        .unwrap();
        World {
            _tmp: tmp,
            home,
            dest,
            id: saved.id,
        }
    }

    fn probe() -> FixedProbe {
        FixedProbe {
            facts: online_facts(3),
        }
    }

    fn spool(home: &Path, name: &str, bytes: &[u8]) -> IncomingFile {
        let dir = home.join("spool");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        IncomingFile {
            path,
            filename: name.to_string(),
        }
    }

    fn today() -> CivilDay {
        CivilDay::new(2026, 12, 12)
    }

    fn dated(path: &Path) -> Result<CaptureClocks, ImportDestError> {
        let _ = path;
        Ok(CaptureClocks {
            date_time_original: Some(ClockStamp::civil(2020, 5, 20, 15, 4, 5)),
            create_date: None,
            video: false,
        })
    }

    fn undated_clocks(path: &Path) -> Result<CaptureClocks, ImportDestError> {
        let _ = path;
        Ok(CaptureClocks::empty())
    }

    fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                walk(root, &path, out);
            } else if meta.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }

    fn request(world: &World, files: Vec<IncomingFile>, stage_only: bool) -> PlaceRequest {
        PlaceRequest {
            destination_id: world.id.clone(),
            item_id: "item-1".to_string(),
            device: "phone".to_string(),
            member: None,
            files,
            today: today(),
            stage_only,
        }
    }

    fn no_state_in_destination(dest: &Path) {
        let files = tree(dest);
        for name in files.keys() {
            let base = name.rsplit('/').next().unwrap_or(name);
            assert!(
                !matches!(
                    base,
                    "destinations.json" | "import-receipts.jsonl" | "import-sessions.json"
                ),
                "{name}"
            );
            assert!(!base.ends_with(".albumen.json"), "{name}");
            assert!(!base.contains("albumen-partial"), "{name}");
        }
    }

    #[test]
    fn groups_a_still_with_its_movie_and_adjustment() {
        let files = [
            IncomingFile {
                path: PathBuf::from("IMG_0001.HEIC"),
                filename: "IMG_0001.HEIC".to_string(),
            },
            IncomingFile {
                path: PathBuf::from("IMG_0001.MOV"),
                filename: "IMG_0001.MOV".to_string(),
            },
            IncomingFile {
                path: PathBuf::from("IMG_0001.aae"),
                filename: "IMG_0001.aae".to_string(),
            },
            IncomingFile {
                path: PathBuf::from("IMG_0002.JPG"),
                filename: "IMG_0002.JPG".to_string(),
            },
        ];
        let groups = group_spool(&files);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].len(), 3);
        assert_eq!(groups[1][0].filename, "IMG_0002.JPG");
    }

    #[test]
    fn placement_is_add_only_and_suffixes_companions_together() {
        let world = world(false, None);
        fs::create_dir_all(world.dest.join("2020/2020-05-20")).unwrap();
        fs::write(
            world.dest.join("2020/2020-05-20/IMG_0001.HEIC"),
            b"old-still",
        )
        .unwrap();
        fs::write(world.dest.join("2020/2020-05-20/KEEP.txt"), b"keep").unwrap();
        fs::write(world.dest.join(".hidden-note"), b"hidden").unwrap();
        let before = tree(&world.dest);
        let files = vec![
            spool(&world.home, "IMG_0001.HEIC", b"new-still"),
            spool(&world.home, "IMG_0001.MOV", b"new-mov"),
            spool(&world.home, "IMG_0001.aae", b"adjust"),
        ];
        let report = place(
            &world.home,
            &request(&world, files, false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(report.result, PlaceResult::StoredSuffixed);
        assert_eq!(
            report.relative_paths,
            vec![
                "2020/2020-05-20/IMG_0001__2.HEIC".to_string(),
                "2020/2020-05-20/IMG_0001__2.MOV".to_string(),
                "2020/2020-05-20/IMG_0001__2.AAE".to_string(),
            ]
        );
        let mut after = tree(&world.dest);
        for (path, bytes) in &before {
            assert_eq!(after.remove(path).as_ref(), Some(bytes), "{path} changed");
        }
        assert_eq!(after.len(), 3, "{after:?}");
        assert_eq!(
            after
                .get("2020/2020-05-20/IMG_0001__2.HEIC")
                .map(Vec::as_slice),
            Some(b"new-still".as_slice())
        );
        assert_eq!(
            after
                .get("2020/2020-05-20/IMG_0001__2.MOV")
                .map(Vec::as_slice),
            Some(b"new-mov".as_slice())
        );
        assert_eq!(
            after
                .get("2020/2020-05-20/IMG_0001__2.AAE")
                .map(Vec::as_slice),
            Some(b"adjust".as_slice())
        );
        no_state_in_destination(&world.dest);
        let receipts = fs::read_to_string(world.home.join("import-receipts.jsonl")).unwrap();
        assert!(receipts.contains("\"result\":\"stored_suffixed\""));
        assert!(!world.dest.join("import-receipts.jsonl").exists());

        let again = vec![
            spool(&world.home, "IMG_0001.HEIC", b"new-still"),
            spool(&world.home, "IMG_0001.MOV", b"new-mov"),
            spool(&world.home, "IMG_0001.aae", b"adjust"),
        ];
        let retry = place(
            &world.home,
            &request(&world, again, false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(retry.result, PlaceResult::AlreadyPresent);
        assert_eq!(tree(&world.dest).len(), before.len() + 3);
    }

    #[test]
    fn a_taken_companion_name_advances_the_whole_item() {
        let world = world(false, None);
        let day = world.dest.join("2020/2020-05-20");
        fs::create_dir_all(&day).unwrap();
        fs::write(day.join("IMG_0001.HEIC"), b"old-still").unwrap();
        fs::write(day.join("IMG_0001__2.AAE"), b"other-aae").unwrap();
        let files = vec![
            spool(&world.home, "IMG_0001.HEIC", b"new-still"),
            spool(&world.home, "IMG_0001.MOV", b"new-mov"),
            spool(&world.home, "IMG_0001.aae", b"adjust"),
        ];
        let report = place(
            &world.home,
            &request(&world, files, false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(report.result, PlaceResult::StoredSuffixed);
        assert!(report
            .relative_paths
            .iter()
            .all(|path| path.contains("__3.")));
        assert_eq!(fs::read(day.join("IMG_0001.HEIC")).unwrap(), b"old-still");
        assert_eq!(fs::read(day.join("IMG_0001__2.AAE")).unwrap(), b"other-aae");
        assert!(!day.join("IMG_0001__2.HEIC").exists());
        assert_eq!(fs::read(day.join("IMG_0001__3.AAE")).unwrap(), b"adjust");
        assert_eq!(fs::read(day.join("IMG_0001__3.MOV")).unwrap(), b"new-mov");
        no_state_in_destination(&world.dest);
    }

    #[test]
    fn a_crash_partial_is_removed_and_other_hidden_files_stay() {
        let world = world(false, None);
        fs::write(world.dest.join("KEEP.txt"), b"keep").unwrap();
        let file = spool(&world.home, "IMG_0001.JPG", b"partial-bytes");
        let report = place(
            &world.home,
            &request(&world, vec![file], true),
            &probe(),
            &undated_clocks,
        )
        .unwrap();
        assert_eq!(report.result, PlaceResult::Staged);
        let staged: Vec<_> = tree(&world.dest)
            .into_keys()
            .filter(|path| path.contains("albumen-partial"))
            .collect();
        assert_eq!(staged.len(), 1, "{staged:?}");
        assert!(staged[0].starts_with("unsorted/.IMG_0001.JPG.albumen-partial-"));
        assert!(!world.dest.join("unsorted/IMG_0001.JPG").exists());
        fs::write(world.dest.join(".not-ours"), b"leave-me").unwrap();
        fs::write(world.dest.join(".stray.albumen-partial-abcdef01"), b"stray").unwrap();
        let session = report.session_id.expect("open session");
        crate::import_dest::mark_session_dead(&world.home, &session).unwrap();
        let cleaned = cleanup_dead_partials(&world.home, &world.id, &world.dest).unwrap();
        assert!(
            cleaned
                .removed
                .iter()
                .any(|path| path.contains("IMG_0001.JPG.albumen-partial")),
            "{cleaned:?}"
        );
        assert!(
            cleaned.ambiguous.iter().any(|path| path.contains("stray")),
            "{cleaned:?}"
        );
        assert!(!cleaned.removed.iter().any(|path| path.contains("stray")));
        assert!(!cleaned.removed.iter().any(|path| path.contains("not-ours")));
        assert_eq!(fs::read(world.dest.join("KEEP.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(world.dest.join(".not-ours")).unwrap(), b"leave-me");
        assert_eq!(
            fs::read(world.dest.join(".stray.albumen-partial-abcdef01")).unwrap(),
            b"stray"
        );
        assert!(tree(&world.dest)
            .keys()
            .all(|path| !path.contains("IMG_0001.JPG.albumen-partial")));
    }

    #[test]
    fn missing_capture_day_uses_the_undated_folder_and_keeps_mtime() {
        let world = world(false, None);
        let file = spool(&world.home, "IMG_0009.JPG", b"no-exif");
        let when = UNIX_EPOCH + Duration::from_secs(1_339_746_000);
        crate::mtime::set_mtime(&file.path, when).unwrap();
        let report = place(
            &world.home,
            &request(&world, vec![file], false),
            &probe(),
            &undated_clocks,
        )
        .unwrap();
        assert_eq!(report.result, PlaceResult::Undated);
        assert_eq!(report.capture_source.as_deref(), Some("missing"));
        assert_eq!(
            report.relative_paths,
            vec!["unsorted/IMG_0009.JPG".to_string()]
        );
        assert!(!world.dest.join("2012").exists());
        let stored = crate::mtime::mtime_of(&world.dest.join("unsorted/IMG_0009.JPG")).unwrap();
        let source = crate::mtime::mtime_of(&world.home.join("spool/IMG_0009.JPG")).unwrap();
        assert_eq!(stored, source);
        assert_eq!(
            fs::read(world.dest.join("unsorted/IMG_0009.JPG")).unwrap(),
            b"no-exif"
        );
        no_state_in_destination(&world.dest);
    }

    #[test]
    fn dedup_across_names_is_opt_in() {
        let open = world(false, None);
        let first = spool(&open.home, "IMG_A.JPG", b"same-bytes");
        place(
            &open.home,
            &request(&open, vec![first], false),
            &probe(),
            &dated,
        )
        .unwrap();
        let second = spool(&open.home, "IMG_B.JPG", b"same-bytes");
        let again = place(
            &open.home,
            &request(&open, vec![second], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(again.result, PlaceResult::Stored);
        assert!(open.dest.join("2020/2020-05-20/IMG_A.JPG").is_file());
        assert!(open.dest.join("2020/2020-05-20/IMG_B.JPG").is_file());

        let closed = world(true, None);
        let first = spool(&closed.home, "IMG_A.JPG", b"same-bytes");
        place(
            &closed.home,
            &request(&closed, vec![first], false),
            &probe(),
            &dated,
        )
        .unwrap();
        let second = spool(&closed.home, "IMG_B.JPG", b"same-bytes");
        let skipped = place(
            &closed.home,
            &request(&closed, vec![second], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(skipped.result, PlaceResult::AlreadyPresent);
        assert!(closed.dest.join("2020/2020-05-20/IMG_A.JPG").is_file());
        assert!(!closed.dest.join("2020/2020-05-20/IMG_B.JPG").exists());
    }

    #[test]
    fn status_failures_write_nothing_in_the_destination() {
        let world = world(false, None);
        fs::write(world.dest.join("KEEP.txt"), b"keep").unwrap();
        let before = tree(&world.dest);
        let file = spool(&world.home, "IMG_0001.JPG", b"twenty-bytes-of-data!!");
        let mut low = online_facts(3);
        low.free_bytes = 4;
        let report = place(
            &world.home,
            &request(&world, vec![file.clone()], false),
            &FixedProbe { facts: low },
            &dated,
        )
        .unwrap();
        assert_eq!(report.result, PlaceResult::Failed);
        assert_eq!(report.message, "low_space");
        assert_eq!(tree(&world.dest), before);

        let mut readonly = online_facts(3);
        readonly.read_only = true;
        let report = place(
            &world.home,
            &request(&world, vec![file.clone()], false),
            &FixedProbe { facts: readonly },
            &dated,
        )
        .unwrap();
        assert_eq!(report.message, "read_only");
        assert_eq!(tree(&world.dest), before);

        let report = place(
            &world.home,
            &request(&world, vec![file.clone()], false),
            &FixedProbe {
                facts: online_facts(99),
            },
            &dated,
        )
        .unwrap();
        assert_eq!(report.message, "volume_mismatch");
        assert_eq!(tree(&world.dest), before);

        let mut offline = online_facts(3);
        offline.exists = false;
        let report = place(
            &world.home,
            &request(&world, vec![file], false),
            &FixedProbe { facts: offline },
            &dated,
        )
        .unwrap();
        assert_eq!(report.message, "offline");
        assert_eq!(tree(&world.dest), before);
        assert!(world.home.join("import-receipts.jsonl").is_file());
        assert!(!world.dest.join("import-receipts.jsonl").exists());
    }

    #[test]
    fn a_case_only_clash_keeps_the_existing_file() {
        let world = world(false, None);
        let day = world.dest.join("2020/2020-05-20");
        fs::create_dir_all(&day).unwrap();
        fs::write(day.join("Photo.HEIC"), b"old").unwrap();
        let incoming = spool(&world.home, "photo.heic", b"new");
        let report = place(
            &world.home,
            &request(&world, vec![incoming], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(report.result, PlaceResult::StoredSuffixed);
        assert_eq!(fs::read(day.join("Photo.HEIC")).unwrap(), b"old");
        assert_eq!(fs::read(day.join("photo__2.heic")).unwrap(), b"new");

        fs::write(day.join("Same.JPG"), b"same-bytes").unwrap();
        let incoming = spool(&world.home, "same.jpg", b"same-bytes");
        let report = place(
            &world.home,
            &request(&world, vec![incoming], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(report.result, PlaceResult::AlreadyPresent);
        assert!(!day.join("same__2.jpg").exists());
        assert_eq!(fs::read(day.join("Same.JPG")).unwrap(), b"same-bytes");
    }

    #[test]
    fn an_optional_member_segment_is_shared_when_omitted() {
        let world = world(false, Some("{YYYY}/{YYYY-MM-DD}/{member}"));
        let file = spool(&world.home, "IMG_0001.JPG", b"ada");
        let mut req = request(&world, vec![file], false);
        req.member = Some("ada".to_string());
        let report = place(&world.home, &req, &probe(), &dated).unwrap();
        assert_eq!(
            report.relative_paths,
            vec!["2020/2020-05-20/ada/IMG_0001.JPG".to_string()]
        );
        let file = spool(&world.home, "IMG_0003.JPG", b"shared");
        let report = place(
            &world.home,
            &request(&world, vec![file], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(
            report.relative_paths,
            vec!["2020/2020-05-20/IMG_0003.JPG".to_string()]
        );
    }

    #[test]
    fn another_tools_copy_is_deduped_only_when_asked() {
        let closed = world(true, None);
        fs::create_dir_all(closed.dest.join("2024/20240102")).unwrap();
        fs::write(
            closed.dest.join("2024/20240102/from-card.JPG"),
            b"same-bytes",
        )
        .unwrap();
        let incoming = spool(&closed.home, "IMG_0099.JPG", b"same-bytes");
        let skipped = place(
            &closed.home,
            &request(&closed, vec![incoming], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(skipped.result, PlaceResult::AlreadyPresent);
        assert!(!closed.dest.join("2020/2020-05-20/IMG_0099.JPG").exists());
        assert_eq!(
            fs::read(closed.dest.join("2024/20240102/from-card.JPG")).unwrap(),
            b"same-bytes"
        );
        let retry = spool(&closed.home, "IMG_0099.JPG", b"same-bytes");
        let again = place(
            &closed.home,
            &request(&closed, vec![retry], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(again.result, PlaceResult::AlreadyPresent);

        let open = world(false, None);
        fs::create_dir_all(open.dest.join("2024/20240102")).unwrap();
        fs::write(open.dest.join("2024/20240102/from-card.JPG"), b"same-bytes").unwrap();
        let incoming = spool(&open.home, "IMG_0099.JPG", b"same-bytes");
        let stored = place(
            &open.home,
            &request(&open, vec![incoming], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(stored.result, PlaceResult::Stored);
        assert_eq!(
            fs::read(open.dest.join("2020/2020-05-20/IMG_0099.JPG")).unwrap(),
            b"same-bytes"
        );
        assert_eq!(
            fs::read(open.dest.join("2024/20240102/from-card.JPG")).unwrap(),
            b"same-bytes"
        );
        let retry = spool(&open.home, "IMG_0099.JPG", b"same-bytes");
        let again = place(
            &open.home,
            &request(&open, vec![retry], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(again.result, PlaceResult::AlreadyPresent);
        assert!(!open.dest.join("2020/2020-05-20/IMG_0099__2.JPG").exists());
    }

    #[test]
    fn an_adjustment_upload_is_stored_as_aae() {
        let world = world(false, None);
        let file = spool(&world.home, "IMG_0001.adjustment", b"edits");
        let report = place(
            &world.home,
            &request(&world, vec![file], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(
            report.relative_paths,
            vec!["2020/2020-05-20/IMG_0001.AAE".to_string()]
        );
        assert_eq!(
            fs::read(world.dest.join("2020/2020-05-20/IMG_0001.AAE")).unwrap(),
            b"edits"
        );
        assert!(!world
            .dest
            .join("2020/2020-05-20/IMG_0001.adjustment")
            .exists());
    }

    #[test]
    fn a_reserved_windows_name_is_refused_before_any_destination_write() {
        let world = world(false, None);
        let before = tree(&world.dest);
        let file = spool(&world.home, "CON.jpg", b"reserved");
        let err = place(
            &world.home,
            &request(&world, vec![file], false),
            &probe(),
            &dated,
        )
        .unwrap_err();
        assert!(err.to_string().contains("reserved filename"), "{err}");
        assert_eq!(tree(&world.dest), before);
        let file = spool(&world.home, "../IMG_0001.JPG", b"climb");
        let err = place(
            &world.home,
            &request(&world, vec![file], false),
            &probe(),
            &dated,
        )
        .unwrap_err();
        assert!(err.to_string().contains("filename"), "{err}");
        assert_eq!(tree(&world.dest), before);
    }

    #[test]
    fn a_later_companion_keeps_the_primary_suffix() {
        let world = world(false, None);
        let day = world.dest.join("2020/2020-05-20");
        fs::create_dir_all(&day).unwrap();
        fs::write(day.join("IMG_LIVE.HEIC"), b"old-heic").unwrap();
        let heic = spool(&world.home, "IMG_LIVE.HEIC", b"new-heic");
        let mut req = request(&world, vec![heic], false);
        req.item_id = "live-1".to_string();
        let report = place(&world.home, &req, &probe(), &dated).unwrap();
        assert_eq!(
            report.relative_paths,
            vec!["2020/2020-05-20/IMG_LIVE__2.HEIC".to_string()]
        );
        let movie = spool(&world.home, "IMG_LIVE.MOV", b"movie");
        let mut req = request(&world, vec![movie], false);
        req.item_id = "live-1".to_string();
        let report = place(&world.home, &req, &probe(), &dated).unwrap();
        assert_eq!(report.result, PlaceResult::StoredSuffixed);
        assert_eq!(
            report.relative_paths,
            vec!["2020/2020-05-20/IMG_LIVE__2.MOV".to_string()]
        );
        let adjustment = spool(&world.home, "IMG_LIVE.HEIC.adjustment", b"edits");
        let mut req = request(&world, vec![adjustment], false);
        req.item_id = "live-1".to_string();
        let report = place(&world.home, &req, &probe(), &dated).unwrap();
        assert_eq!(
            report.relative_paths,
            vec!["2020/2020-05-20/IMG_LIVE__2.AAE".to_string()]
        );
        assert_eq!(fs::read(day.join("IMG_LIVE.HEIC")).unwrap(), b"old-heic");
        assert_eq!(fs::read(day.join("IMG_LIVE__2.AAE")).unwrap(), b"edits");
    }

    #[test]
    fn a_device_segment_is_its_own_folder_and_shared_when_omitted() {
        let named = world(false, Some("{YYYY}/{YYYY-MM-DD}/{member}/{device}"));
        let file = spool(&named.home, "IMG_0001.JPG", b"ada-phone");
        let mut req = request(&named, vec![file], false);
        req.member = Some("ada".to_string());
        req.device = "phone".to_string();
        let report = place(&named.home, &req, &probe(), &dated).unwrap();
        assert_eq!(
            report.relative_paths,
            vec!["2020/2020-05-20/ada/phone/IMG_0001.JPG".to_string()]
        );
        let shared = world(false, None);
        let file = spool(&shared.home, "IMG_0002.JPG", b"shared-day");
        let report = place(
            &shared.home,
            &request(&shared, vec![file], false),
            &probe(),
            &dated,
        )
        .unwrap();
        assert_eq!(
            report.relative_paths,
            vec!["2020/2020-05-20/IMG_0002.JPG".to_string()]
        );
        assert!(!shared.dest.join("2020/2020-05-20/phone").exists());
    }
}
