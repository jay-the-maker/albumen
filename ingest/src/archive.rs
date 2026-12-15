[... earlier output omitted: 1072 lines, 33201 characters dropped from the start ...]
    }
    Ok(())
}

fn join_rel(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

fn dest_relative(
    rules: &ArchiveRules,
    day: Option<CivilDay>,
    category: &str,
    name: &str,
) -> Result<String, IngestError> {
    let folder = match day {
        Some(day) => {
            let category = if rules.layout.contains("{category}") {
                Some(category)
            } else {
                None
            };
            let path = render_layout_with(&rules.layout, day, None, None, category)
                .map_err(|err| IngestError::store("archive", &rules.layout, err.to_string()))?;
            slash_path(&path)
        }
        None if rules.layout.contains("{category}") => {
            format!("{}/{category}", rules.undated_folder)
        }
        None => rules.undated_folder.clone(),
    };
    let relative = format!("{folder}/{name}");
    check_relative(&relative)?;
    Ok(relative)
}

fn slash_path(path: &Path) -> String {
    path.components()
        .filter_map(|component| component.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

fn collision_key(name: &str) -> String {
    icu_normalizer::ComposingNormalizer::new_nfc()
        .normalize(name)
        .to_lowercase()
}

fn choose_name(
    sink: &Sink,
    rules: &ArchiveRules,
    relative: &str,
    sha_hex: &str,
    journal: &Journal,
) -> Result<String, IngestError> {
    let mut candidate = relative.to_string();
    for n in 0..10_000u32 {
        if n > 0 {
            candidate = suffix_relative(relative, n, rules.collision);
        }
        if journal
            .by_hash
            .get(sha_hex)
            .is_some_and(|kept| collision_key(file_of(kept)) == collision_key(file_of(&candidate)))
        {
            return Ok(candidate);
        }
        match name_state(sink, &candidate, sha_hex)? {
            NameState::Free | NameState::SameBytes => return Ok(candidate),
            NameState::OtherBytes => continue,
        }
    }
    Err(IngestError::store(
        "archive",
        relative,
        "no free name for a different file",
    ))
}

enum NameState {
    Free,
    SameBytes,
    OtherBytes,
}

fn name_state(sink: &Sink, relative: &str, sha_hex: &str) -> Result<NameState, IngestError> {
    if let Some(existing) = dest_hash(sink, relative)? {
        return Ok(if existing == sha_hex {
            NameState::SameBytes
        } else {
            NameState::OtherBytes
        });
    }
    let (folder, name) = split_rel(relative);
    let wanted = collision_key(name);
    for sibling in folder_names(sink, folder)? {
        if sibling == name || collision_key(&sibling) != wanted {
            continue;
        }
        let sibling_rel = join_folder(folder, &sibling);
        if let Some(existing) = dest_hash(sink, &sibling_rel)? {
            return Ok(if existing == sha_hex {
                NameState::SameBytes
            } else {
                NameState::OtherBytes
            });
        }
    }
    Ok(NameState::Free)
}

fn file_of(relative: &str) -> &str {
    relative.rsplit('/').next().unwrap_or(relative)
}

fn split_rel(relative: &str) -> (&str, &str) {
    match relative.rsplit_once('/') {
        Some((folder, name)) => (folder, name),
        None => ("", relative),
    }
}

fn join_folder(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

fn folder_names(sink: &Sink, folder: &str) -> Result<Vec<String>, IngestError> {
    match sink {
        Sink::Dir(root) => {
            let dir = if folder.is_empty() {
                root.clone()
            } else {
                push_rel(root, folder)
            };
            if !dir.is_dir() {
                return Ok(Vec::new());
            }
            let mut names = Vec::new();
            for entry in std::fs::read_dir(&dir).map_err(|err| IngestError::io(&dir, err))? {
                let entry = entry.map_err(|err| IngestError::io(&dir, err))?;
                if !entry
                    .file_type()
                    .map(|kind| kind.is_file())
                    .unwrap_or(false)
                {
                    continue;
                }
                if let Some(name) = entry.file_name().to_str() {
                    names.push(name.to_string());
                }
            }
            Ok(names)
        }
        Sink::S3(store) => {
            let prefix = if folder.is_empty() {
                String::new()
            } else {
                format!("{folder}/")
            };
            let mut names = Vec::new();
            for key in store.list()? {
                let Some(rest) = key.strip_prefix(&prefix) else {
                    continue;
                };
                if !rest.is_empty() && !rest.contains('/') {
                    names.push(rest.to_string());
                }
            }
            Ok(names)
        }
        Sink::Smb(_) => Ok(Vec::new()),
    }
}

fn suffix_relative(relative: &str, n: u32, style: CollisionStyle) -> String {
    let (folder, name) = match relative.rsplit_once('/') {
        Some((folder, name)) => (Some(folder), name),
        None => (None, relative),
    };
    let file = match style {
        CollisionStyle::Albumen => suffixed(name, n + 1),
        CollisionStyle::Chrono => chrono_suffix(name, n),
    };
    match folder {
        Some(folder) => format!("{folder}/{file}"),
        None => file,
    }
}

fn suffixed(filename: &str, suffix: u32) -> String {
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}__{suffix}.{ext}")
        }
        _ => format!("{filename}__{suffix}"),
    }
}

fn chrono_suffix(filename: &str, n: u32) -> String {
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}_{n}.{ext}")
        }
        _ => format!("{filename}_{n}"),
    }
}

fn place_new(
    source: &SourceRoot,
    sink: &Sink,
    opts: &ArchiveOptions<'_>,
    full: &Path,
    relative: &str,
    expected: &[u8; 32],
    on_chunk: &mut dyn FnMut(u64),
) -> Result<(), IngestError> {
    match sink {
        Sink::Dir(root) => copy_fs(source, full, &push_rel(root, relative), expected, on_chunk),
        Sink::S3(store) => {
            let staged = staged_source(opts, full, relative)?;
            let result = store.place(&staged, relative).map(|_| ());
            if staged != full {
                let _ = dest::remove_file(&staged);
            }
            if result.is_ok() {
                on_chunk(std::fs::metadata(full).map(|meta| meta.len()).unwrap_or(0));
            }
            result.map_err(explain)
        }
        Sink::Smb(store) => {
            let result = store.put_relative(full, relative).map(|_| ());
            if result.is_ok() {
                on_chunk(std::fs::metadata(full).map(|meta| meta.len()).unwrap_or(0));
            }
            result.map_err(explain)
        }
    }
}

fn staged_source(
    opts: &ArchiveOptions<'_>,
    full: &Path,
    relative: &str,
) -> Result<PathBuf, IngestError> {
    let base = relative.rsplit('/').next().unwrap_or(relative);
    let source_name = full
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if source_name == base {
        return Ok(full.to_path_buf());
    }
    let staging = opts.data_dir.join("staging");
    dest::create_dir_all(&staging)?;
    let dest = staging.join(base);
    if dest.exists() {
        let _ = dest::remove_file(&dest);
    }
    let root = SourceRoot::open(full.parent().unwrap_or(full))?;
    copy_fs(&root, full, &dest, &sha256_file(full)?, &mut |_| {})?;
    Ok(dest)
}

fn copy_fs(
    source: &SourceRoot,
    full: &Path,
    dest: &Path,
    expected: &[u8; 32],
    on_chunk: &mut dyn FnMut(u64),
) -> Result<(), IngestError> {
    let parent = dest.parent().unwrap_or(dest);
    dest::create_dir_all(parent).map_err(explain)?;
    let name = dest
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| IngestError::store("archive", dest.display().to_string(), "name"))?;
    let partial = parent.join(fresh_partial(name)?);
    let mtime = mtime_of(full)?;
    let mut input = source.open_read(full)?;
    let copy_result = (|| {
        let mut output = dest::open_new(&partial)?;
        let written = {
            let mut tick = ChunkTick {
                inner: &mut output,
                written: 0,
                on_chunk,
            };
            copy_hashed(&mut input, &mut tick, full, &partial)?
        };
        if written != *expected {
            return Err(IngestError::checksum_mismatch(
                name,
                to_hex(expected),
                to_hex(&written),
                partial.display().to_string(),
                false,
            ));
        }
        let expected_mtime = representable_mtime(mtime);
        dest::set_mtime_on(&output, &partial, expected_mtime)?;
        dest::sync_file(&output).map_err(|err| IngestError::io(&partial, err))?;
        drop(output);
        let actual = sha256_file(&partial)?;
        if actual != *expected {
            return Err(IngestError::checksum_mismatch(
                name,
                to_hex(expected),
                to_hex(&actual),
                partial.display().to_string(),
                false,
            ));
        }
        dest::publish_noreplace(&partial, dest)?;
        let stored = sha256_file(dest)?;
        if stored != *expected {
            let removed = dest::remove_file(dest).is_ok();
            return Err(IngestError::checksum_mismatch(
                name,
                to_hex(expected),
                to_hex(&stored),
                dest.display().to_string(),
                removed,
            ));
        }
        Ok(())
    })();
    if copy_result.is_err() && partial.exists() {
        let _ = dest::remove_file(&partial);
    }
    copy_result.map_err(explain)
}

fn ensure_space(opts: &ArchiveOptions<'_>, sink: &Sink, bytes: u64) -> Result<(), IngestError> {
    let Sink::Dir(root) = sink else {
        return Ok(());
    };
    let free = opts.space.available(root)?;
    if free < opts.reserve_bytes.saturating_add(bytes) {
        return Err(IngestError::store(
            "archive",
            root.display().to_string(),
            "not enough space",
        ));
    }
    Ok(())
}

struct Journal {
    by_source: HashMap<String, Kept>,
    by_hash: HashMap<String, String>,
    manifest_paths: BTreeSet<String>,
    skips: BTreeSet<(String, String)>,
}

fn load_journal(path: &Path) -> Result<Journal, IngestError> {
    let mut journal = Journal {
        by_source: HashMap::new(),
        by_hash: HashMap::new(),
        manifest_paths: BTreeSet::new(),
        skips: BTreeSet::new(),
    };
    load_skips(&path.with_file_name(LOG), &mut journal.skips)?;
    if !path.exists() {
        return Ok(journal);
    }
    let text = std::fs::read_to_string(path).map_err(|err| IngestError::io(path, err))?;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line).map_err(|err| {
            IngestError::store("archive", path.display().to_string(), err.to_string())
        })?;
        let Some(source) = value.get("source").and_then(Value::as_str) else {
            continue;
        };
        let Some(stored) = value.get("stored").and_then(Value::as_str) else {
            continue;
        };
        let Some(sha256) = value.get("sha256").and_then(Value::as_str) else {
            continue;
        };
        let bytes = value.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        let action = value.get("action").and_then(Value::as_str).unwrap_or("");
        journal.by_source.insert(
            source.to_string(),
            Kept {
                stored: stored.to_string(),
                sha256: sha256.to_string(),
                bytes,
            },
        );
        if action == "stored" {
            journal
                .by_hash
                .entry(sha256.to_string())
                .or_insert_with(|| stored.to_string());
            journal.manifest_paths.insert(stored.to_string());
        }
    }
    Ok(journal)
}

fn load_skips(path: &Path, skips: &mut BTreeSet<(String, String)>) -> Result<(), IngestError> {
    if !path.is_file() {
        return Ok(());
    }
    let text = std::fs::read_to_string(path).map_err(|err| IngestError::io(path, err))?;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("action").and_then(Value::as_str) != Some("skipped") {
            continue;
        }
        let Some(source) = value.get("source").and_then(Value::as_str) else {
            continue;
        };
        let Some(reason) = value.get("reason").and_then(Value::as_str) else {
            continue;
        };
        skips.insert((source.to_string(), reason.to_string()));
    }
    Ok(())
}

fn note_skip(
    report: &mut ArchiveReport,
    events: &mut dyn FnMut(ArchiveEvent),
    opts: &ArchiveOptions<'_>,
    journal: &mut Journal,
    source: &str,
    reason: &str,
) -> Result<(), IngestError> {
    *report.skipped.entry(reason.to_string()).or_default() += 1;
    if !journal
        .skips
        .insert((source.to_string(), reason.to_string()))
    {
        events(ArchiveEvent::Skipped {
            source: source.to_string(),
            reason: reason.to_string(),
        });
        return Ok(());
    }
    let line = json!({
        "source": source,
        "action": "skipped",
        "reason": reason,
    });
    append_line_file(&opts.data_dir.join(LOG), &line.to_string())?;
    if let Some(root) = filesystem_root(opts.dest) {
        append_line_file(&root.join(LOG), &line.to_string())?;
    }
    events(ArchiveEvent::Skipped {
        source: source.to_string(),
        reason: reason.to_string(),
    });
    Ok(())
}

fn note_duplicate(
    report: &mut ArchiveReport,
    events: &mut dyn FnMut(ArchiveEvent),
    opts: &ArchiveOptions<'_>,
    file: &Planned,
    sha_hex: &str,
    stored: &str,
) -> Result<(), IngestError> {
    report.duplicates += 1;
    report.duplicate_bytes += file.item.len;
    remember_year(report, file.day, file.item.len, false);
    let line = json!({
        "source": file.item.relative,
        "name": file.item.name,
        "sha256": sha_hex,
        "bytes": file.item.len,
        "stored": stored,
        "action": "duplicate",
    });
    append_line_file(&opts.data_dir.join(DUPLICATES), &line.to_string())?;
    append_line_file(&opts.data_dir.join(SOURCES), &line.to_string())?;
    append_line_file(&opts.data_dir.join(JOURNAL), &line.to_string())?;
    if let Some(root) = filesystem_root(opts.dest) {
        append_line_file(&root.join(DUPLICATES), &line.to_string())?;
        append_line_file(&root.join(SOURCES), &line.to_string())?;
    }
    events(ArchiveEvent::Duplicate {
        source: file.item.relative.clone(),
        stored: stored.to_string(),
        sha256: sha_hex.to_string(),
    });
    Ok(())
}

fn record(
    journal: &mut Journal,
    _report: &mut ArchiveReport,
    opts: &ArchiveOptions<'_>,
    file: &Planned,
    kept: &Kept,
    action: &str,
) -> Result<(), IngestError> {
    journal
        .by_source
        .insert(file.item.relative.clone(), kept.clone());
    journal
        .by_hash
        .entry(kept.sha256.clone())
        .or_insert_with(|| kept.stored.clone());
    let line = json!({
        "source": file.item.relative,
        "name": file.item.name,
        "sha256": kept.sha256,
        "bytes": kept.bytes,
        "stored": kept.stored,
        "action": action,
    });
    append_line_file(&opts.data_dir.join(JOURNAL), &line.to_string())?;
    append_line_file(&opts.data_dir.join(SOURCES), &line.to_string())?;
    if journal.manifest_paths.insert(kept.stored.clone()) {
        let manifest = format!("{}  {}", kept.sha256, kept.stored);
        append_line_file(&opts.data_dir.join(MANIFEST), &manifest)?;
        if let Some(root) = filesystem_root(opts.dest) {
            append_line_file(&root.join(MANIFEST), &manifest)?;
            append_line_file(&root.join(SOURCES), &line.to_string())?;
        }
    }
    Ok(())
}

fn append_line_file(path: &Path, line: &str) -> Result<(), IngestError> {
    dest::append_line(path, line).map_err(explain)
}

fn remember_year(report: &mut ArchiveReport, day: Option<CivilDay>, bytes: u64, unique: bool) {
    let key = day
        .map(|day| format!("{:04}", day.year))
        .unwrap_or_else(|| "undated".to_string());
    let entry = report.by_year.entry(key).or_insert((0, 0));
    entry.0 += 1;
    if unique {
        entry.1 += bytes;
    }
}

fn filesystem_root(dest: &str) -> Option<PathBuf> {
    if dest.starts_with("s3://") || dest.starts_with("smb://") {
        None
    } else {
        Some(PathBuf::from(dest))
    }
}

fn open_sink(dest: &str) -> Result<Sink, IngestError> {
    if let Some(rest) = dest.strip_prefix("s3://") {
        return Ok(Sink::S3(open_s3(rest)?));
    }
    if let Some(rest) = dest.strip_prefix("smb://") {
        return Ok(Sink::Smb(open_smb(rest)?));
    }
    if dest.contains("://") {
        return Err(IngestError::store(
            "archive",
            dest,
            "share not reachable: destination is a directory, s3://bucket/prefix, or smb://host/share",
        ));
    }
    Ok(Sink::Dir(PathBuf::from(dest)))
}

fn open_s3(rest: &str) -> Result<crate::s3::S3Store, IngestError> {
    if rest.contains('@') {
        return Err(IngestError::store(
            "archive",
            "s3",
            "share not reachable: put the access key and secret in ALBUMEN_S3_ACCESS_KEY and ALBUMEN_S3_SECRET_KEY",
        ));
    }
    let (bucket, prefix) = split_bucket(rest)?;
    let mut config = crate::s3::S3Config::from_env().map_err(|err| {
        IngestError::store("archive", "s3", format!("share not reachable: {err}"))
    })?;
    config.bucket = bucket;
    config.prefix = prefix;
    crate::s3::S3Store::connect(config).map_err(explain)
}

fn open_smb(rest: &str) -> Result<crate::rclone::RcloneStore, IngestError> {
    if rest.contains('@') {
        return Err(IngestError::store(
            "archive",
            "smb",
            "share not reachable: put the password in ALBUMEN_SMB_PASS",
        ));
    }
    let (host, port, share, prefix) = split_smb(rest)?;
    let user = std::env::var("ALBUMEN_SMB_USER").map_err(|_| {
        IngestError::store(
            "archive",
            "smb",
            "share not reachable: ALBUMEN_SMB_USER is not set",
        )
    })?;
    let password = std::env::var("ALBUMEN_SMB_PASS").map_err(|_| {
        IngestError::store(
            "archive",
            "smb",
            "share not reachable: ALBUMEN_SMB_PASS is not set",
        )
    })?;
    let domain = std::env::var("ALBUMEN_SMB_DOMAIN").unwrap_or_default();
    let bin = std::env::var("ALBUMEN_RCLONE").unwrap_or_else(|_| "rclone".to_string());
    crate::rclone::RcloneStore::smb(&bin, &host, port, &user, &password, &share, &domain)
        .map(|store| store.with_prefix(&prefix))
        .map_err(explain)
}

fn split_bucket(rest: &str) -> Result<(String, String), IngestError> {
    let rest = rest.trim_matches('/');
    if rest.is_empty() {
        return Err(IngestError::store(
            "archive",
            "s3",
            "share not reachable: expected s3://bucket or s3://bucket/prefix",
        ));
    }
    match rest.split_once('/') {
        Some((bucket, prefix)) => Ok((bucket.to_string(), prefix.to_string())),
        None => Ok((rest.to_string(), String::new())),
    }
}

fn split_smb(rest: &str) -> Result<(String, u16, String, String), IngestError> {
    let rest = rest.trim_matches('/');
    let (host_port, path) = rest.split_once('/').ok_or_else(|| {
        IngestError::store(
            "archive",
            "smb",
            "share not reachable: expected smb://host/share",
        )
    })?;
    let (host, port) = if let Some((host, port)) = host_port.rsplit_once(':') {
        let port = port.parse::<u16>().map_err(|_| {
            IngestError::store(
                "archive",
                "smb",
                "share not reachable: SMB port is not a number",
            )
        })?;
        (host.to_string(), port)
    } else {
        let port = std::env::var("ALBUMEN_SMB_PORT")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(445);
        (host_port.to_string(), port)
    };
    let (share, prefix) = match path.split_once('/') {
        Some((share, prefix)) => (share.to_string(), prefix.to_string()),
        None => (path.to_string(), String::new()),
    };
    if host.is_empty() || share.is_empty() {
        return Err(IngestError::store(
            "archive",
            "smb",
            "share not reachable: expected smb://host/share",
        ));
    }
    Ok((host, port, share, prefix))
}

fn dest_has(sink: &Sink, relative: &str, sha_hex: &str) -> Result<bool, IngestError> {
    match sink {
        Sink::Smb(store) => store.exists_relative(relative),
        _ => Ok(dest_hash(sink, relative)?.as_deref() == Some(sha_hex)),
    }
}

fn dest_hash(sink: &Sink, relative: &str) -> Result<Option<String>, IngestError> {
    match sink {
        Sink::Dir(root) => {
            let path = push_rel(root, relative);
            if !path.is_file() {
                return Ok(None);
            }
            Ok(Some(sha256_hex(&path)?))
        }
        Sink::S3(store) => Ok(store.read_hash(relative)?.map(|(hash, _)| hash)),
        Sink::Smb(store) => {
            if store.exists_relative(relative)? {
                Ok(Some(String::new()))
            } else {
                Ok(None)
            }
        }
    }
}

fn push_rel(root: &Path, relative: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

fn rel_path(relative: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for part in relative.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

fn sweep_partials(root: &Path) -> Result<(), IngestError> {
    if !root.exists() {
        return Ok(());
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read = std::fs::read_dir(&dir).map_err(|err| IngestError::io(&dir, err))?;
        for entry in read {
            let entry = entry.map_err(|err| IngestError::io(&dir, err))?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                stack.push(path);
            } else if name.contains(".albumen-partial-") {
                dest::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

fn publish_remote_manifests(opts: &ArchiveOptions<'_>, sink: &Sink) -> Result<(), IngestError> {
    let Sink::S3(store) = sink else {
        return Ok(());
    };
    for name in [MANIFEST, SOURCES, DUPLICATES, LOG] {
        let path = opts.data_dir.join(name);
        if path.is_file() {
            let _ = store.place(&path, name);
        }
    }
    Ok(())
}

fn write_sparse(path: &Path, len: u64) -> Result<(), IngestError> {
    if let Some(parent) = path.parent() {
        dest::create_dir_all(parent)?;
    }
    let file = dest::open_new(path)?;
    dest::set_len(&file, path, len)?;
    dest::sync_file(&file).map_err(|err| IngestError::io(path, err))?;
    Ok(())
}

fn explain(err: IngestError) -> IngestError {
    match &err {
        IngestError::Io { source, .. }
            if matches!(
                source.kind(),
                std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::NotADirectory
            ) =>
        {
            IngestError::store(
                "archive",
                "destination",
                format!("share not reachable: {err}"),
            )
        }
        _ => err,
    }
}

fn refuse_dest_text(source: &SourceRoot, dest: &str) -> Result<(), IngestError> {
    if dest.starts_with("s3://") || dest.starts_with("smb://") {
        return Ok(());
    }
    source.refuse_destination(Path::new(dest))
}

fn nearest_existing(path: &Path) -> PathBuf {
    let mut cursor = path.to_path_buf();
    loop {
        if cursor.exists() {
            return cursor;
        }
        if !cursor.pop() {
            return path.to_path_buf();
        }
    }
}

/// A QuickTime video stores UTC. `zone` is seconds east of UTC. `None` leaves
/// that video undated. A still's civil date is not shifted.
pub(crate) fn day_from_clocks(
    clocks: &crate::import_dest::CaptureClocks,
    zone: Option<i32>,
) -> Option<CivilDay> {
    match resolve_capture_day(clocks, CivilDay::today_utc(), zone) {
        CaptureResolution::Day { day, .. } => Some(day),
        CaptureResolution::Undated { .. } => None,
    }
}

fn exif_day(path: &Path, zone: Option<i32>) -> Option<CivilDay> {
    if !crate::exiftool::exiftool_present() {
        return None;
    }
    let clocks = ExifToolClocks.clocks(path).ok()?;
    day_from_clocks(&clocks, zone.or_else(local_zone_offset))
}

fn local_zone_offset() -> Option<i32> {
    albumen_win::local_offset_seconds()
}

/// `YYYY-MM-DD` or `YYYYMMDD` at the start of the file name, before the extension.
fn filename_day(name: &str) -> Option<CivilDay> {
    let stem = name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(name);
    let bytes = stem.as_bytes();
    if bytes.len() >= 10 && bytes[4] == b'-' && bytes[7] == b'-' {
        return parse_ymd(&stem[0..4], &stem[5..7], &stem[8..10]);
    }
    if bytes.len() >= 8 && bytes[..8].iter().all(u8::is_ascii_digit) {
        return parse_ymd(&stem[0..4], &stem[4..6], &stem[6..8]);
    }
    None
}

fn parse_ymd(year: &str, month: &str, day: &str) -> Option<CivilDay> {
    let year: i32 = year.parse().ok()?;
    let month: u32 = month.parse().ok()?;
    let day: u32 = day.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year < 1970 {
        return None;
    }
    Some(CivilDay::new(year, month, day))
}

fn birth_day(path: &Path) -> Option<CivilDay> {
    let created = std::fs::metadata(path).ok()?.created().ok()?;
    let day = system_day(created)?;
    if day.year == 1970 {
        None
    } else {
        Some(day)
    }
}

fn mtime_day(path: &Path) -> Option<CivilDay> {
    system_day(mtime_of(path).ok()?)
}

fn system_day(time: SystemTime) -> Option<CivilDay> {
    let secs = time.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Some(CivilDay::new(year, month, day))
}

fn civil_from_days(mut z: i64) -> (i32, u32, u32) {
    z += 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year as i32, month as u32, day as u32)
}

struct ChunkTick<'a, W> {
    inner: &'a mut W,
    written: u64,
    on_chunk: &'a mut dyn FnMut(u64),
}

impl<W: Write> Write for ChunkTick<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        (self.on_chunk)(self.written);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn fresh_partial(filename: &str) -> Result<String, IngestError> {
    let mut buf = [0u8; 4];
    getrandom::getrandom(&mut buf)
        .map_err(|err| IngestError::store("archive", filename, err.to_string()))?;
    let hex: String = buf.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(".{filename}.albumen-partial-{hex}"))
}

fn pace_ms() -> u64 {
    std::env::var("ALBUMEN_ARCHIVE_PACE_MS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_group_an_edit_with_its_original_and_a_sidecar() {
        assert_eq!(group_stem("IMG_E1234.HEIC"), "IMG_1234");
        assert_eq!(group_stem("IMG_O1234.JPG"), "IMG_1234");
        assert_eq!(group_stem("IMG_0001.HEIC"), "IMG_0001");
        assert_eq!(group_stem("IMG_0001.xmp"), "IMG_0001");
        assert_eq!(group_stem("IMG_0001.HEIC.xmp"), "IMG_0001");
        assert_eq!(group_stem("IMG_0001.MOV"), "IMG_0001");
    }

    #[test]
    fn an_original_outranks_an_edit_and_heic_outranks_jpeg() {
        assert!(primary_rank("IMG_O1234.JPG") < primary_rank("IMG_E1234.HEIC"));
        assert!(primary_rank("IMG_0001.HEIC") < primary_rank("IMG_0001.JPG"));
        assert!(primary_rank("IMG_0001.JPG") < primary_rank("IMG_0001.CR2"));
        assert!(primary_rank("IMG_0001.CR2") < primary_rank("IMG_0001.MOV"));
    }

    #[test]
    fn filename_dates_and_sizes_parse() {
        assert_eq!(
            filename_day("2021-08-09-view.jpg"),
            Some(CivilDay::new(2021, 8, 9))
        );
        assert_eq!(
            filename_day("20200809_view.jpg"),
            Some(CivilDay::new(2020, 8, 9))
        );
        assert_eq!(filename_day("trip-2021-08-09-view.jpg"), None);
        let utc = crate::import_dest::CaptureClocks {
            date_time_original: None,
            create_date: Some(crate::import_dest::ClockStamp::at_utc(2020, 1, 1, 3, 0, 0)),
            video: true,
        };
        assert_eq!(day_from_clocks(&utc, None), None);
        assert_eq!(
            day_from_clocks(&utc, Some(-8 * 3600)),
            Some(CivilDay::new(2019, 12, 31))
        );
        assert_eq!(parse_size("2K").unwrap(), 2048);
        assert_eq!(parse_size("1M").unwrap(), 1024 * 1024);
        assert!(parse_size("14.6T").unwrap() > parse_size("14T").unwrap());
    }

    #[test]
    fn a_resume_report_keeps_undated_and_drops_empty_years() {
        let mut report = ArchiveReport::new(false);
        report.by_year.insert("2020".into(), (4, 0));
        report.by_year.insert("undated".into(), (2, 0));
        report.by_year.insert("2021".into(), (1, 40));
        let text = format_report(&report);
        assert!(!text.contains("year 2020:"));
        assert!(text.contains("year _undated: 2 files, 0 bytes"));
        assert!(text.contains("year 2021: 1 files, 40 bytes"));
    }

    #[test]
    fn categories_follow_the_extension_list() {
        assert_eq!(category_of("a.HEIC"), "Photo");
        assert_eq!(category_of("a.CR2"), "Photo");
        assert_eq!(category_of("a.MOV"), "Video");
        assert_eq!(category_of("a.m4a"), "Audio");
        assert_eq!(category_of("a.txt"), "Other");
    }
}
