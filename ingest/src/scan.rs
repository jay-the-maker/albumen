[... earlier output omitted: 387 lines, 12769 characters dropped from the start ...]
        };
        writeln!(
            file,
            "{}",
            serde_json::to_string(&line).map_err(|err| {
                IngestError::store("scan", line.path.clone(), err.to_string())
            })?
        )
        .map_err(|err| IngestError::io(manifest, err))?;
        written += 1;
    }
    file.sync_all()
        .map_err(|err| IngestError::io(manifest, err))?;
    Ok(written)
}

fn note_progress(files: u64, bytes: u64, last: &mut Instant, force: bool) {
    if force || last.elapsed() >= Duration::from_secs(1) {
        eprintln!("albumen scan: {files} files, {bytes} bytes hashed");
        *last = Instant::now();
    }
}

fn compare_manifest(
    source: &SourceRoot,
    manifest_path: &Path,
    file: File,
    rx: Receiver<Result<Option<String>, IngestError>>,
    on_drift: &mut dyn FnMut(&ScanDrift),
) -> Result<u64, IngestError> {
    let mut lines = BufReader::new(file).lines();
    let mut next_disk = next_disk_path(&rx)?;
    let mut next_line = read_scan_line(manifest_path, &mut lines)?;
    let mut drifts = 0u64;
    loop {
        match (next_disk, next_line) {
            (None, None) => return Ok(drifts),
            (Some(disk), None) => {
                emit(
                    on_drift,
                    &mut drifts,
                    &disk,
                    "extra",
                    "present on disk and absent from the manifest",
                );
                next_disk = next_disk_path(&rx)?;
                next_line = None;
            }
            (None, Some(line)) => {
                emit(
                    on_drift,
                    &mut drifts,
                    &line.path,
                    "missing",
                    "present in the manifest and absent from the source",
                );
                next_disk = None;
                next_line = read_scan_line(manifest_path, &mut lines)?;
            }
            (Some(disk), Some(line)) => match disk.cmp(&line.path) {
                std::cmp::Ordering::Equal => {
                    drifts += compare_file(source, &line, on_drift)?;
                    next_disk = next_disk_path(&rx)?;
                    next_line = read_scan_line(manifest_path, &mut lines)?;
                }
                std::cmp::Ordering::Less => {
                    emit(
                        on_drift,
                        &mut drifts,
                        &disk,
                        "extra",
                        "present on disk and absent from the manifest",
                    );
                    next_disk = next_disk_path(&rx)?;
                    next_line = Some(line);
                }
                std::cmp::Ordering::Greater => {
                    emit(
                        on_drift,
                        &mut drifts,
                        &line.path,
                        "missing",
                        "present in the manifest and absent from the source",
                    );
                    next_disk = Some(disk);
                    next_line = read_scan_line(manifest_path, &mut lines)?;
                }
            },
        }
    }
}

fn next_disk_path(
    rx: &Receiver<Result<Option<String>, IngestError>>,
) -> Result<Option<String>, IngestError> {
    match rx.recv() {
        Ok(Ok(path)) => Ok(path),
        Ok(Err(err)) => Err(err),
        Err(_) => Ok(None),
    }
}

fn compare_file(
    source: &SourceRoot,
    line: &ScanLine,
    on_drift: &mut dyn FnMut(&ScanDrift),
) -> Result<u64, IngestError> {
    let path = source.canonical().join(relative_path(&line.path));
    let file = source.open_read(&path)?;
    let before = observe_file(&path, &file)?;
    let sha = to_hex(&sha256_reader(file, &path)?);
    let after = observe_path(&path)?;
    let mut drifts = 0u64;
    if let Some(drift) = drift_if_changed(&before, &after) {
        emit(
            on_drift,
            &mut drifts,
            &line.path,
            "drift",
            &format!(
                "bytes {} -> {}, mtime {} -> {}",
                drift.before.bytes, drift.after.bytes, drift.before.mtime_ns, drift.after.mtime_ns
            ),
        );
    }
    let bytes = before.bytes;
    let mtime_ns = before.mtime_ns;
    if sha != line.sha256 {
        emit(
            on_drift,
            &mut drifts,
            &line.path,
            "sha256",
            &format!("manifest {} source {sha}", line.sha256),
        );
    }
    if bytes != line.bytes {
        emit(
            on_drift,
            &mut drifts,
            &line.path,
            "bytes",
            &format!("manifest {} source {bytes}", line.bytes),
        );
    }
    if mtime_ns != line.mtime_ns {
        emit(
            on_drift,
            &mut drifts,
            &line.path,
            "mtime",
            &format!("manifest {} source {mtime_ns}", line.mtime_ns),
        );
    }
    Ok(drifts)
}

fn emit(
    on_drift: &mut dyn FnMut(&ScanDrift),
    drifts: &mut u64,
    path: &str,
    kind: &str,
    detail: &str,
) {
    *drifts += 1;
    on_drift(&ScanDrift {
        path: path.to_string(),
        kind: kind.to_string(),
        detail: detail.to_string(),
    });
}

fn read_scan_line<R: BufRead>(
    manifest: &Path,
    lines: &mut std::io::Lines<R>,
) -> Result<Option<ScanLine>, IngestError> {
    let Some(line) = lines.next() else {
        return Ok(None);
    };
    let line = line.map_err(|err| IngestError::io(manifest, err))?;
    if line.is_empty() {
        return read_scan_line(manifest, lines);
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|err| IngestError::ManifestParse {
            line_number: 0,
            line: format!("{err}: {line}"),
        })
}

fn prepare_resume(manifest: &Path) -> Result<(Option<String>, u64), IngestError> {
    if !manifest.exists() {
        return Ok((None, 0));
    }
    let mut file = dest::open_read_write(manifest)?;
    let mut len = file
        .metadata()
        .map_err(|err| IngestError::io(manifest, err))?
        .len();
    if len == 0 {
        return Ok((None, 0));
    }
    let mut window = 256 * 1024;
    loop {
        if window > len {
            window = len;
        }
        let start = len - window;
        file.seek(SeekFrom::Start(start))
            .map_err(|err| IngestError::io(manifest, err))?;
        let mut buf = vec![0u8; usize::try_from(window).unwrap_or(usize::MAX)];
        file.read_exact(&mut buf)
            .map_err(|err| IngestError::io(manifest, err))?;
        let Some(last_nl) = buf.iter().rposition(|byte| *byte == b'\n') else {
            if start == 0 {
                dest::set_len(&file, manifest, 0)?;
                file.sync_all()
                    .map_err(|err| IngestError::io(manifest, err))?;
                return Ok((None, 0));
            }
            window = (window.saturating_mul(2)).min(len);
            continue;
        };
        let complete_end = last_nl + 1;
        let body_end = last_nl;
        let line_start = buf[..body_end]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        if line_start == 0 && start > 0 {
            window = (window.saturating_mul(2)).min(len);
            continue;
        }
        if complete_end != buf.len() {
            let new_len = start + complete_end as u64;
            dest::set_len(&file, manifest, new_len)?;
            file.sync_all()
                .map_err(|err| IngestError::io(manifest, err))?;
            len = new_len;
        }
        let line = &buf[line_start..body_end];
        let parsed: ScanLine =
            serde_json::from_slice(line).map_err(|err| IngestError::ManifestParse {
                line_number: 0,
                line: format!("{err}: {}", String::from_utf8_lossy(line)),
            })?;
        let count = count_newlines(&mut file, manifest, len)?;
        return Ok((Some(parsed.path), count));
    }
}

fn count_newlines(file: &mut File, manifest: &Path, len: u64) -> Result<u64, IngestError> {
    file.seek(SeekFrom::Start(0))
        .map_err(|err| IngestError::io(manifest, err))?;
    let mut remaining = len;
    let mut count = 0u64;
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        file.read_exact(&mut buf[..want])
            .map_err(|err| IngestError::io(manifest, err))?;
        count += buf[..want].iter().filter(|byte| **byte == b'\n').count() as u64;
        remaining -= want as u64;
    }
    Ok(count)
}

fn require_exiftool() -> Result<(), IngestError> {
    match exiftool_command().arg("-ver").output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(IngestError::store(
            "exiftool",
            "exiftool".to_string(),
            format!(
                "exiftool -ver failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        )),
        Err(err) => Err(IngestError::store(
            "exiftool",
            "exiftool".to_string(),
            format!("exiftool is required to record key metadata: {err}"),
        )),
    }
}

fn read_metadata(
    root: &SourceRoot,
    relative_paths: &[String],
) -> Result<Vec<KeyMetadata>, IngestError> {
    let output = exiftool_command()
        .current_dir(root.canonical())
        .arg("-json")
        .arg("-n")
        .arg("-s")
        .arg("-api")
        .arg("largefilesupport=1")
        .args(relative_paths)
        .output()
        .map_err(|err| {
            IngestError::store(
                "exiftool",
                root.canonical().display().to_string(),
                format!("exiftool is required to record key metadata: {err}"),
            )
        })?;
    // ExifTool exits 1 for an empty file or a file of zeros, and still prints
    // one JSON object per path. A complete array is a successful read.
    let items = match serde_json::from_slice::<Vec<Map<String, Value>>>(&output.stdout) {
        Ok(items) if items.len() == relative_paths.len() => items,
        _ => {
            return Err(IngestError::store(
                "exiftool",
                root.canonical().display().to_string(),
                format!(
                    "exiftool failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            ));
        }
    };
    if items.len() != relative_paths.len() {
        return Err(IngestError::store(
            "exiftool",
            root.canonical().display().to_string(),
            format!(
                "exiftool returned {} records for {} files",
                items.len(),
                relative_paths.len()
            ),
        ));
    }
    let mut records = Vec::with_capacity(items.len());
    for (relative, item) in relative_paths.iter().zip(items) {
        let source = item
            .get("SourceFile")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim_start_matches("./");
        if source != relative {
            return Err(IngestError::store(
                "exiftool",
                relative.clone(),
                format!("exiftool reported {source}"),
            ));
        }
        records.push(metadata_from_map(&item));
    }
    Ok(records)
}

fn metadata_from_map(item: &Map<String, Value>) -> KeyMetadata {
    let make = first_string(item, &["Make"]);
    let model = first_string(item, &["Model", "CameraModelName", "UniqueCameraModel"]);
    let camera = match (make, model) {
        (Some(make), Some(model))
            if !model
                .to_ascii_lowercase()
                .contains(&make.to_ascii_lowercase()) =>
        {
            Some(format!("{make} {model}"))
        }
        (Some(make), None) => Some(make),
        (_, Some(model)) => Some(model),
        (None, None) => None,
    };
    KeyMetadata {
        captured: first_string(
            item,
            &[
                "DateTimeOriginal",
                "CreateDate",
                "DateCreated",
                "MediaCreateDate",
                "CreationDate",
                "DateTimeDigitized",
            ],
        ),
        camera,
        lens: first_string(item, &["LensModel", "LensMake", "Lens", "LensType"]),
        latitude: first_number(item, &["GPSLatitude"]),
        longitude: first_number(item, &["GPSLongitude"]),
        keywords: string_list(item, &["Keywords", "Subject", "HierarchicalSubject"]),
        captions: string_list(
            item,
            &[
                "Description",
                "ImageDescription",
                "Caption-Abstract",
                "Title",
            ],
        ),
    }
}

fn first_string(item: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(Value::String(text)) = item.get(*key) {
            if !text.is_empty() {
                return Some(text.clone());
            }
        }
    }
    None
}

fn first_number(item: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        match item.get(*key) {
            Some(Value::Number(number)) => return Some(number.to_string()),
            Some(Value::String(text)) if !text.is_empty() => return Some(text.clone()),
            _ => {}
        }
    }
    None
}

fn string_list(item: &Map<String, Value>, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for key in keys {
        if let Some(value) = item.get(*key) {
            push_strings(value, &mut out);
        }
    }
    out
}

fn push_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            if !text.is_empty() && !out.iter().any(|existing| existing == text) {
                out.push(text.clone());
            }
        }
        Value::Array(items) => {
            for item in items {
                push_strings(item, out);
            }
        }
        Value::Number(number) => {
            let text = number.to_string();
            if !out.iter().any(|existing| existing == &text) {
                out.push(text);
            }
        }
        _ => {}
    }
}

fn exiftool_batch() -> usize {
    match std::env::var("ALBUMEN_EXIFTOOL_BATCH") {
        Ok(text) => text
            .parse::<usize>()
            .ok()
            .filter(|value| *value >= 1)
            .unwrap_or(64),
        Err(_) => 64,
    }
}

fn scan_workers() -> usize {
    if let Ok(text) = std::env::var("ALBUMEN_SCAN_WORKERS") {
        if let Ok(value) = text.parse::<usize>() {
            if value >= 1 {
                return value;
            }
        }
    }
    thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(2)
}

fn observe_file(path: &Path, file: &File) -> Result<ObservedStat, IngestError> {
    let meta = file.metadata().map_err(|err| IngestError::io(path, err))?;
    observed(path, &meta)
}

fn observe_path(path: &Path) -> Result<ObservedStat, IngestError> {
    let meta = fs::symlink_metadata(path).map_err(|err| IngestError::io(path, err))?;
    observed(path, &meta)
}

fn observed(path: &Path, meta: &std::fs::Metadata) -> Result<ObservedStat, IngestError> {
    let mtime = meta.modified().map_err(|err| IngestError::io(path, err))?;
    Ok(ObservedStat {
        bytes: meta.len(),
        mtime_ns: to_unix_nanos_string(mtime),
    })
}

fn drift_if_changed(before: &ObservedStat, after: &ObservedStat) -> Option<EntryDrift> {
    if before.bytes == after.bytes && before.mtime_ns == after.mtime_ns {
        None
    } else {
        Some(EntryDrift {
            before: before.clone(),
            after: after.clone(),
        })
    }
}

fn extend_drift(item: &mut Hashed, after: ObservedStat) {
    let started = ObservedStat {
        bytes: item.bytes,
        mtime_ns: item.mtime_ns.clone(),
    };
    if started.bytes == after.bytes && started.mtime_ns == after.mtime_ns {
        return;
    }
    let before = item
        .drift
        .as_ref()
        .map(|drift| drift.before.clone())
        .unwrap_or(started);
    item.drift = Some(EntryDrift { before, after });
}

/// Test seam. Production scans do not use it. A unit test sets it so a file
/// can change after the open stat and before the hash, without scan writing
/// the source back.
#[cfg(test)]
type MidScanHook = Box<dyn FnMut(&Path) + Send>;

#[cfg(test)]
static MID_SCAN: Mutex<Option<MidScanHook>> = Mutex::new(None);

#[cfg(test)]
fn mid_scan_touch(path: &Path) {
    let mut guard = MID_SCAN.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(hook) = guard.as_mut() {
        hook(path);
    }
}

#[cfg(not(test))]
fn mid_scan_touch(_path: &Path) {}

fn parent_relative(relative: &str) -> String {
    match relative.rsplit_once('/') {
        Some((parent, _)) => parent.to_string(),
        None => String::new(),
    }
}

fn names_to_relative(parent: &str, names: &[String]) -> Vec<String> {
    names
        .iter()
        .map(|name| {
            if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}/{name}")
            }
        })
        .collect()
}

fn relative_path(relative: &str) -> PathBuf {
    relative.split('/').collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WalkStop {
    Continue,
    Stop,
}

fn walk_readonly(
    root: &SourceRoot,
    after: Option<&str>,
    visit: &mut dyn FnMut(&str) -> WalkStop,
) -> Result<(), IngestError> {
    root.walk(after, &mut |relative| visit(relative) == WalkStop::Continue)
}

#[cfg(test)]
mod tests {
    fn exiftool_or_skip() -> bool {
        if crate::exiftool::exiftool_present() {
            true
        } else {
            eprintln!("skipping: exiftool is not on PATH");
            false
        }
    }

    use super::*;
    use crate::test_support::{write_file, Tmp};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn as_root(path: &Path) -> SourceRoot {
        SourceRoot::open(path).unwrap()
    }

    struct ModeGuard {
        #[cfg(unix)]
        saved: Vec<(PathBuf, u32)>,
        #[cfg(not(unix))]
        saved: Vec<PathBuf>,
    }

    impl Drop for ModeGuard {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                for (path, mode) in self.saved.iter().rev() {
                    let Ok(meta) = fs::symlink_metadata(path) else {
                        continue;
                    };
                    let mut perms = meta.permissions();
                    perms.set_mode(*mode);
                    let _ = fs::set_permissions(path, perms);
                }
            }
            #[cfg(not(unix))]
            {
                for path in self.saved.iter().rev() {
                    let Ok(meta) = fs::symlink_metadata(path) else {
                        continue;
                    };
                    if meta.is_file() {
                        let mut perms = meta.permissions();
                        // This block is not compiled on Unix. Clearing the
                        // Windows read-only attribute restores the fixture.
                        #[allow(clippy::permissions_set_readonly_false)]
                        {
                            perms.set_readonly(false);
                        }
                        let _ = fs::set_permissions(path, perms);
                    }
                }
            }
        }
    }

    fn lock_tree(root: &Path) -> ModeGuard {
        let mut stack = vec![root.to_path_buf()];
        let mut paths = Vec::new();
        while let Some(path) = stack.pop() {
            let meta = fs::symlink_metadata(&path).unwrap();
            paths.push(path.clone());
            if meta.is_dir() {
                for entry in fs::read_dir(&path).unwrap() {
                    stack.push(entry.unwrap().path());
                }
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let saved = paths
                .iter()
                .map(|path| {
                    let mode = fs::symlink_metadata(path).unwrap().mode();
                    (path.clone(), mode)
                })
                .collect::<Vec<_>>();
            for (path, mode) in &saved {
                let mut perms = fs::symlink_metadata(path).unwrap().permissions();
                perms.set_mode(mode & !0o222);
                fs::set_permissions(path, perms).unwrap();
            }
            ModeGuard { saved }
        }
        #[cfg(not(unix))]
        {
            for path in &paths {
                let meta = fs::symlink_metadata(path).unwrap();
                if meta.is_file() {
                    let mut perms = meta.permissions();
                    perms.set_readonly(true);
                    fs::set_permissions(path, perms).unwrap();
                }
            }
            ModeGuard { saved: paths }
        }
    }

    fn allow_write(path: &Path) {
        let mut perms = fs::metadata(path).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o644);
        }
        #[cfg(not(unix))]
        {
            // This block is not compiled on Unix. Clearing the Windows
            // read-only attribute lets the test change the fixture bytes.
            #[allow(clippy::permissions_set_readonly_false)]
            {
                perms.set_readonly(false);
            }
        }
        fs::set_permissions(path, perms).unwrap();
    }

    /// What scan must leave untouched. A read may update access time, and
    /// scan does not write that time back, so access time is not compared.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Snap {
        rel: String,
        is_dir: bool,
        len: u64,
        sha: String,
        mtime: SystemTime,
        #[cfg(unix)]
        mode: u32,
        #[cfg(not(unix))]
        readonly: bool,
    }

    fn list_rels(root: &Path) -> Vec<String> {
        let mut rels = Vec::new();
        fn walk(dir: &Path, prefix: &str, rels: &mut Vec<String>) {
            let mut names: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            names.sort();
            for name in names {
                let name = name.to_str().unwrap().to_string();
                let rel = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                rels.push(rel.clone());
                let path = dir.join(&name);
                if fs::symlink_metadata(&path).unwrap().is_dir() {
                    walk(&path, &rel, rels);
                }
            }
        }
        walk(root, "", &mut rels);
        rels
    }

    fn capture(root: &Path, rels: &[String]) -> Vec<Snap> {
        let mut paths = vec![String::new()];
        paths.extend(rels.iter().cloned());
        paths
            .into_iter()
            .map(|rel| {
                let path = if rel.is_empty() {
                    root.to_path_buf()
                } else {
                    root.join(relative_path(&rel))
                };
                let meta = fs::symlink_metadata(&path).unwrap();
                let sha = if meta.is_file() {
                    let opened = SourceRoot::open(root).unwrap();
                    let file = opened.open_read(&path).unwrap();
                    to_hex(&sha256_reader(file, &path).unwrap())
                } else {
                    String::new()
                };
                Snap {
                    rel,
                    is_dir: meta.is_dir(),
                    len: meta.len(),
                    sha,
                    mtime: meta.modified().unwrap(),
                    #[cfg(unix)]
                    mode: {
                        use std::os::unix::fs::MetadataExt;
                        meta.mode()
                    },
                    #[cfg(not(unix))]
                    readonly: meta.permissions().readonly(),
                }
            })
            .collect()
    }

    struct HookGuard;

    impl HookGuard {
        fn install(hook: impl FnMut(&Path) + Send + 'static) -> Self {
            *MID_SCAN.lock().unwrap_or_else(|err| err.into_inner()) = Some(Box::new(hook));
            Self
        }
    }

    impl Drop for HookGuard {
        fn drop(&mut self) {
            *MID_SCAN.lock().unwrap_or_else(|err| err.into_inner()) = None;
        }
    }

    fn fixture(dir: &Path) {
        let mtime = UNIX_EPOCH + Duration::new(1_400_000_000, 123_456_700);
        fs::create_dir_all(dir.join("trip")).unwrap();
        write_file(dir, "a.txt", b"alpha", mtime);
        write_file(&dir.join("trip"), "IMG.jpg", b"jpeg-bytes", mtime);
        write_file(&dir.join("trip"), "IMG.dng", b"raw-bytes", mtime);
        write_file(&dir.join("trip"), "IMG.xmp", b"<xmp/>", mtime);
    }

    #[test]
    fn refuses_a_manifest_inside_the_source() {
        if !exiftool_or_skip() {
            return;
        }
        let tmp = Tmp::new();
        let source = tmp.path().join("library");
        fs::create_dir_all(&source).unwrap();
        write_file(
            &source,
            "a.txt",
            b"alpha",
            UNIX_EPOCH + Duration::from_secs(1_400_000_000),
        );
        let manifest = source.join("nested").join("out.jsonl");
        let err = scan_tree(&as_root(&source), &manifest).unwrap_err();
        assert!(
            matches!(err, IngestError::DestinationInsideSource { .. }),
            "{err}"
        );
        assert!(!source.join("nested").exists());
    }

    #[test]
    fn scan_of_a_read_only_tree_does_not_change_it() {
        if !exiftool_or_skip() {
            return;
        }
        let tmp = Tmp::new();
        let source = tmp.path().join("library");
        fs::create_dir_all(&source).unwrap();
        fixture(&source);
        let manifest = tmp.path().join("out").join("scan.jsonl");
        let _guard = lock_tree(&source);
        let rels = list_rels(&source);
        let before = capture(&source, &rels);
        let stats = scan_tree(&as_root(&source), &manifest).unwrap();
        let after = capture(&source, &rels);
        assert_eq!(before, after);
        assert_eq!(stats.files, 4);
        let lines = fs::read_to_string(&manifest).unwrap();
        let records: Vec<ScanLine> = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            records
                .iter()
                .map(|line| line.path.as_str())
                .collect::<Vec<_>>(),
            vec!["a.txt", "trip/IMG.dng", "trip/IMG.jpg", "trip/IMG.xmp"]
        );
        let jpeg = records
            .iter()
            .find(|line| line.path == "trip/IMG.jpg")
            .unwrap();
        assert_eq!(jpeg.pairs, vec!["trip/IMG.dng".to_string()]);
        assert_eq!(jpeg.sidecars, vec!["trip/IMG.xmp".to_string()]);
        assert_eq!(jpeg.bytes, b"jpeg-bytes".len() as u64);
        assert!(jpeg.drift.is_none(), "{jpeg:?}");
        verify_scan_manifest(&manifest, &as_root(&source), &mut |_| ()).unwrap();
    }

    #[test]
    fn file_modified_mid_scan_keeps_its_new_mtime_and_records_drift() {
        if !exiftool_or_skip() {
            return;
        }
        let tmp = Tmp::new();
        let source = tmp.path().join("library");
        fs::create_dir_all(&source).unwrap();
        let mtime = UNIX_EPOCH + Duration::new(1_400_000_000, 123_456_700);
        let path = write_file(&source, "a.txt", b"alpha", mtime)
            .canonicalize()
            .unwrap();
        let manifest = tmp.path().join("scan.jsonl");
        let new_mtime = UNIX_EPOCH + Duration::new(1_700_000_000, 100);
        let _hook = HookGuard::install({
            let path = path.clone();
            move |opened: &Path| {
                let Ok(opened) = opened.canonicalize() else {
                    return;
                };
                if opened == path {
                    fs::write(&path, b"alphabet").unwrap();
                    crate::mtime::set_mtime(&path, new_mtime).unwrap();
                }
            }
        });

        let stats = scan_tree(&as_root(&source), &manifest).unwrap();
        drop(_hook);

        assert_eq!(stats.files, 1);
        assert_eq!(fs::read(&path).unwrap(), b"alphabet");
        let left = fs::symlink_metadata(&path).unwrap().modified().unwrap();
        assert!(crate::mtime::mtime_matches(new_mtime, left));
        let line: ScanLine = serde_json::from_str(
            fs::read_to_string(&manifest)
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        let drift = line.drift.expect("manifest records drift");
        assert_eq!(drift.before.bytes, b"alpha".len() as u64);
        assert!(crate::mtime::mtime_matches(
            mtime,
            crate::mtime::from_unix_nanos_string(&drift.before.mtime_ns, "a.txt").unwrap()
        ));
        assert_eq!(drift.after.bytes, b"alphabet".len() as u64);
        assert!(crate::mtime::mtime_matches(
            new_mtime,
            crate::mtime::from_unix_nanos_string(&drift.after.mtime_ns, "a.txt").unwrap()
        ));
        assert_eq!(line.bytes, drift.before.bytes);
        assert_eq!(line.mtime_ns, drift.before.mtime_ns);
    }

    #[test]
    fn scan_resumes_after_the_last_complete_line() {
        if !exiftool_or_skip() {
            return;
        }
        let tmp = Tmp::new();
        let source = tmp.path().join("library");
        fs::create_dir_all(&source).unwrap();
        let mtime = UNIX_EPOCH + Duration::from_secs(1_500_000_000);
        write_file(&source, "a.txt", b"alpha", mtime);
        write_file(&source, "b.txt", b"beta", mtime);
        let manifest = tmp.path().join("scan.jsonl");
        let _guard = lock_tree(&source);
        let rels = list_rels(&source);
        let before = capture(&source, &rels);
        scan_tree(&as_root(&source), &manifest).unwrap();
        let text = fs::read_to_string(&manifest).unwrap();
        let end = text.trim_end_matches('\n').rfind('\n').unwrap();
        fs::write(&manifest, &text[..=end]).unwrap();
        let stats = scan_tree(&as_root(&source), &manifest).unwrap();
        assert_eq!(stats.files, 1);
        let paths: Vec<String> = fs::read_to_string(&manifest)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<ScanLine>(line).unwrap().path)
            .collect();
        assert_eq!(paths, vec!["a.txt".to_string(), "b.txt".to_string()]);
        assert_eq!(capture(&source, &rels), before);
    }

    #[test]
    fn scan_records_an_empty_file() {
        if !exiftool_or_skip() {
            return;
        }
        let tmp = Tmp::new();
        let source = tmp.path().join("library");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("empty.jpg"), b"").unwrap();
        let manifest = tmp.path().join("scan.jsonl");
        let stats = scan_tree(&as_root(&source), &manifest).unwrap();
        assert_eq!(stats.files, 1);
        assert_eq!(stats.bytes, 0);
        verify_scan_manifest(&manifest, &as_root(&source), &mut |_| ()).unwrap();
    }

    #[test]
    fn verify_reports_sha256_drift() {
        if !exiftool_or_skip() {
            return;
        }
        let tmp = Tmp::new();
        let source = tmp.path().join("library");
        fs::create_dir_all(&source).unwrap();
        let mtime = UNIX_EPOCH + Duration::from_secs(1_500_000_000);
        write_file(&source, "a.txt", b"alpha", mtime);
        let manifest = tmp.path().join("scan.jsonl");
        {
            let _guard = lock_tree(&source);
            scan_tree(&as_root(&source), &manifest).unwrap();
        }
        allow_write(&source.join("a.txt"));
        fs::write(source.join("a.txt"), b"alphb").unwrap();
        let mut seen = Vec::new();
        let err = verify_scan_manifest(&manifest, &as_root(&source), &mut |drift| {
            seen.push(drift.clone())
        })
        .unwrap_err();
        assert!(matches!(err, IngestError::ManifestDrift { .. }), "{err}");
        assert!(
            seen.iter()
                .any(|drift| drift.kind == "sha256" && drift.path == "a.txt"),
            "{seen:?}"
        );
    }
}
