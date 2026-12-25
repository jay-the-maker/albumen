// SPDX-License-Identifier: Apache-2.0

//! Library tools. Search, browse, ledger, and the library views only read.
//! Export and upload call `copy_verify` and refuse to overwrite. Organizing
//! writes are off unless `--enable-organize`, and they write the data folder.
//! Nothing here deletes a source or renames one into quarantine.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use albumen_ingest::index::LibraryIndex;
use albumen_ingest::{
    copy_verify, discover, export_tree, walk_sorted, write_manifest, DirectoryTree, ExportDest,
    IngestError, LocalStore, S3Config, S3Store, SourceRoot, WalkControl,
};
use serde_json::{json, Value};

use crate::metadata::{self, Filters, GeoBox};
use crate::mount::{self, is_within};
use crate::page::{Hit, Page};

pub struct Library {
    root: PathBuf,
    destination: Option<PathBuf>,
    pub enable_export: bool,
    pub enable_upload: bool,
    pub enable_organize: bool,
    pub apply: bool,
    metadata: Mutex<metadata::Cache>,
    index_dir: Option<PathBuf>,
    index: Mutex<Option<LibraryIndex>>,
    thumbnail_dir: Option<PathBuf>,
}

impl Library {
    pub fn new(
        root: PathBuf,
        enable_export: bool,
        enable_upload: bool,
        apply: bool,
        destination: Option<PathBuf>,
    ) -> Result<Self, String> {
        if !root.is_dir() {
            return Err(format!("library is not a directory: {}", root.display()));
        }
        let destination = if enable_export || enable_upload {
            let destination = destination.ok_or_else(|| {
                "--enable-export and --enable-upload require --destination, a directory on a different mount from --library".to_string()
            })?;
            if !destination.is_dir() {
                return Err(format!(
                    "destination is not a directory: {}",
                    destination.display()
                ));
            }
            mount::require_separate_destination(&root, &destination)?;
            Some(destination)
        } else {
            destination
        };
        albumen_ingest::ledger::anchor(&root, "export");
        Ok(Self {
            root,
            destination,
            enable_export,
            enable_upload,
            enable_organize: false,
            apply,
            metadata: Mutex::new(metadata::Cache::default()),
            index_dir: albumen_ingest::index::default_index_dir(),
            index: Mutex::new(None),
            thumbnail_dir: crate::thumbnail::default_thumbnail_dir(),
        })
    }

    /// Save the search index in `dir` instead of the platform data directory.
    /// `None` keeps it in memory only. A directory inside the library is
    /// refused when the index is opened.
    pub fn with_index_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.index_dir = dir;
        self
    }

    /// Cache thumbnails in `dir` instead of the platform data directory.
    /// `None` keeps no cache. A directory inside the library is refused.
    pub fn with_thumbnail_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.thumbnail_dir = dir;
        self
    }

    /// Offer the organizing write tools. They stay a plan until `apply` is set,
    /// and they write the data folder.
    pub fn with_organize(mut self, enable: bool) -> Self {
        self.enable_organize = enable;
        self
    }

    /// Open the search index now, so the first query does not wait for it.
    /// Returns the open time in milliseconds and whether it was loaded.
    pub fn warm_index(&self) -> Result<(f64, bool), String> {
        let mut slot = self.index.lock().unwrap_or_else(|err| err.into_inner());
        let index = self.current_index(&mut slot)?;
        Ok((index.open_ms, index.loaded))
    }

    fn current_index<'a>(
        &self,
        slot: &'a mut Option<LibraryIndex>,
    ) -> Result<&'a LibraryIndex, String> {
        match slot {
            Some(index) => {
                index.refresh().map_err(show)?;
            }
            None => {
                let index = match LibraryIndex::open(&self.root, self.index_dir.as_deref()) {
                    Ok(index) => index,
                    Err(IngestError::DestinationInsideSource { .. }) => {
                        return Err(format!(
                        "the index directory is inside the library; choose --index-dir outside {}",
                        self.root.display()
                    ))
                    }
                    Err(err) => return Err(show(err)),
                };
                if let Some(err) = index.save_error.as_ref() {
                    eprintln!("albumen-mcp: search index kept in memory only: {err}");
                }
                *slot = Some(index);
            }
        }
        Ok(slot.as_ref().expect("index set above"))
    }

    /// The library directory this process opened.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A ratings-window click. The person pressed the key, so this `note_set` applies.
    pub fn note_set_from_window(&self, arguments: &Value) -> Result<Value, String> {
        if let Some(reason) = crate::gate::refused("note_set") {
            return Err(reason.to_string());
        }
        crate::notes::set(&self.root, arguments, true, "window")
    }

    /// An events-window drag or split. The person is at the window, so this applies.
    pub fn event_from_window(&self, arguments: &Value) -> Result<Value, String> {
        let Some(tool) = arguments.get("tool").and_then(Value::as_str) else {
            return Err("the window needs a tool".to_string());
        };
        let mut args = arguments.clone();
        if let Some(map) = args.as_object_mut() {
            map.remove("tool");
        }
        match tool {
            "event_order" => crate::events::order(&self.root, &args, true, "window"),
            "event_merge" => crate::events::merge(&self.root, &args, true, "window"),
            "event_split" => crate::events::split(&self.root, &args, true, "window"),
            "album_import" => crate::albums::import(&self.root, &args, true, "window"),
            "album_add" => crate::albums::add(&self.root, &args, true, "window"),
            "smart_album_put" => crate::smart::put(&self.root, &args, true, "window"),
            "faces_run" => crate::faces::run(&self.root, &args, true, "window"),
            _ => Err("that write is not available from the window".to_string()),
        }
    }

    /// An album click in the sidebar. The person is at the window, so this applies.
    pub fn album_from_window(&self, arguments: &Value) -> Result<Value, String> {
        self.event_from_window(arguments)
    }

    pub fn tool_defs(&self) -> Vec<Value> {
        let mut tools = vec![
            search_def(),
            browse_def(),
            ledger_def(),
            thumbnail_def(),
            apply_check_def(),
            paths_def(),
            paths_set_def(),
            import_def(),
            provenance_def(),
            duplicates_def(),
            dedup_refresh_def(),
            note_get_def(),
            note_set_def(),
            events_def(),
            event_order_def(),
            event_merge_def(),
            event_split_def(),
            albums_def(),
            album_import_def(),
            album_add_def(),
            smart_album_put_def(),
            smart_album_query_def(),
            semantic_index_def(),
            semantic_search_def(),
            places_def(),
            diagnostics_def(),
            faces_status_def(),
            faces_run_def(),
            contact_sheet_def(),
            faces_calibrate_def(),
            person_propagate_def(),
            person_confirm_def(),
            person_set_birthdate_def(),
            person_age_def(),
        ];
        tools.extend(crate::library_organize::read_defs());
        if self.enable_export {
            tools.push(export_def());
            tools.push(export_selection_def());
            tools.push(export_pdf_def());
        }
        if self.enable_upload {
            tools.push(upload_def());
        }
        if self.enable_organize {
            tools.extend(crate::library_organize::write_defs());
        }
        tools.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
        tools
    }

    pub fn call(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        if let Some(reason) = crate::gate::refused(name) {
            return Err(reason.to_string());
        }
        match name {
            "apply_check" => self.apply_check(arguments),
            "paths" => self.paths(arguments),
            "paths_set" => self.paths_set(arguments),
            "import" => self.import(arguments),
            "provenance" => self.provenance(arguments),
            "duplicates" => self.duplicates(arguments),
            "dedup_refresh" => self.dedup_refresh(arguments),
            "note_get" => self.note_get(arguments),
            "note_set" => self.note_set(arguments),
            "events" => self.events(arguments),
            "event_order" => self.event_order(arguments),
            "event_merge" => self.event_merge(arguments),
            "event_split" => self.event_split(arguments),
            "albums" => self.albums(arguments),
            "album_import" => self.album_import(arguments),
            "album_add" => self.album_add(arguments),
            "smart_album_put" => self.smart_album_put(arguments),
            "smart_album_query" => self.smart_album_query(arguments),
            "semantic_index" => self.semantic_index(arguments),
            "semantic_search" => self.semantic_search(arguments),
            "places" => self.places(arguments),
            "diagnostics" => self.diagnostics(arguments),
            "faces_status" => self.faces_status(arguments),
            "faces_run" => self.faces_run(arguments),
            "contact_sheet" => self.contact_sheet(arguments),
            "faces_calibrate" => self.faces_calibrate(arguments),
            "person_propagate" => self.person_propagate(arguments),
            "person_confirm" => self.person_confirm(arguments),
            "person_set_birthdate" => self.person_set_birthdate(arguments),
            "person_age" => self.person_age(arguments),
            "library_events" => crate::library_organize::events(&self.root, arguments),
            "library_albums" => crate::library_organize::albums(&self.root, arguments),
            "library_flags" => crate::library_organize::flags(&self.root, arguments),
            "library_smart_albums" => crate::library_organize::smart_albums(&self.root, arguments),
            "library_smart_matches" => {
                crate::library_organize::smart_matches(&self.root, arguments)
            }
            "library_places" => crate::library_organize::places(&self.root, arguments),
            "library_people" => crate::library_organize::people(&self.root, arguments),
            "library_media_types" => crate::library_organize::media_types(&self.root, arguments),
            "organize_create_album"
            | "organize_add_photos"
            | "organize_drop_photos"
            | "organize_set_mark"
            | "organize_create_smart_album"
            | "organize_rename_event" => self.organize(name, arguments),
            "export_selection" => self.export_selection(arguments),
            "export_pdf" => self.export_pdf(arguments),
            "search" => self.search(arguments),
            "browse" => self.browse(arguments),
            "ledger" => self.ledger(arguments),
            "thumbnail" => {
                let path = required_string(arguments, "path")?;
                let size = match arguments.get("size") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(
                        value
                            .as_u64()
                            .ok_or_else(|| "size must be a positive integer".to_string())?,
                    ),
                };
                crate::thumbnail::thumbnail(&self.root, self.thumbnail_dir.as_deref(), path, size)
            }
            "export" => {
                if !self.enable_export {
                    return Err(
                        "export is disabled; start albumen-mcp with --enable-export".to_string()
                    );
                }
                self.export(arguments)
            }
            "upload" => {
                if !self.enable_upload {
                    return Err(
                        "upload is disabled; start albumen-mcp with --enable-upload".to_string()
                    );
                }
                self.upload(arguments)
            }
            other => Err(format!("unknown tool {other}")),
        }
    }

    fn search(&self, arguments: &Value) -> Result<Value, String> {
        reject_unknown_search_keys(arguments)?;
        let query = optional_string(arguments, "query")?;
        if query.is_some_and(|query| query.is_empty()) {
            return Err("query must not be empty".to_string());
        }
        let filters = metadata_filters(arguments)?;
        if query.is_none() && filters.is_none() {
            return Err("search needs a query or a metadata filter".to_string());
        }
        let query = query.map(str::to_lowercase);
        let limit = optional_limit(arguments)?.unwrap_or(default_page("ALBUMEN_SEARCH_PAGE", 1000));
        let after = optional_cursor(arguments)?;
        let mut page = Page::default();
        let mut pending: Vec<(String, u64)> = Vec::new();
        let batch = metadata::exiftool_batch();
        let mut cache = self.metadata.lock().unwrap_or_else(|err| err.into_inner());
        let mut failed: Option<String> = None;
        let mut index_slot = self.index.lock().unwrap_or_else(|err| err.into_inner());
        let index = self.current_index(&mut index_slot)?;
        index.visit_after(after.as_deref(), &mut |relative, lower| {
            if query.as_ref().is_some_and(|query| !lower.contains(query)) {
                return true;
            }
            let bytes = match file_len(&self.root, relative) {
                Ok(bytes) => bytes,
                Err(err) => {
                    failed = Some(err);
                    return false;
                }
            };
            if filters.is_none() {
                let stop = page.consider(
                    limit,
                    Hit {
                        path: relative.to_string(),
                        bytes,
                        record: None,
                    },
                );
                return !stop;
            }
            pending.push((relative.to_string(), bytes));
            if pending.len() >= batch {
                if let Err(err) = flush_metadata(
                    &self.root,
                    &mut cache,
                    filters.as_ref().unwrap(),
                    limit,
                    &mut pending,
                    &mut page,
                ) {
                    failed = Some(err);
                    return false;
                }
                if page.truncated {
                    return false;
                }
            }
            true
        });
        drop(index_slot);
        if let Some(err) = failed {
            return Err(err);
        }
        if !pending.is_empty() && !page.truncated {
            if let Some(filters) = filters.as_ref() {
                flush_metadata(
                    &self.root,
                    &mut cache,
                    filters,
                    limit,
                    &mut pending,
                    &mut page,
                )?;
            }
        }
        Ok(page_value(&page))
    }

    fn organize(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        if !self.enable_organize {
            return Err(format!(
                "{name} is disabled; start albumen-mcp with --enable-organize"
            ));
        }
        crate::library_organize::write(&self.root, name, arguments, self.apply)
    }

    fn diagnostics(&self, arguments: &Value) -> Result<Value, String> {
        let map = arguments_object(arguments)?;
        for key in map.keys() {
            if key != "redact" {
                return Err(format!("unknown diagnostics field {key}"));
            }
        }
        let redact = arguments.get("redact").and_then(Value::as_bool) == Some(true);
        crate::diag::report(&self.root, redact)
    }

    fn browse(&self, arguments: &Value) -> Result<Value, String> {
        let started = std::time::Instant::now();
        let prefix = optional_string(arguments, "prefix")?
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_string();
        let limit = optional_limit(arguments)?.unwrap_or(default_page("ALBUMEN_BROWSE_PAGE", 200));
        let after = optional_cursor(arguments)?;
        let mut page = Page::default();
        let mut failed: Option<String> = None;
        walk_sorted(&self.root, after.as_deref(), &mut |relative| {
            if !under_prefix(relative, &prefix) {
                return WalkControl::Continue;
            }
            let bytes = match file_len(&self.root, relative) {
                Ok(bytes) => bytes,
                Err(err) => {
                    failed = Some(err);
                    return WalkControl::Stop;
                }
            };
            let stop = page.consider(
                limit,
                Hit {
                    path: relative.to_string(),
                    bytes,
                    record: None,
                },
            );
            if stop {
                WalkControl::Stop
            } else {
                WalkControl::Continue
            }
        })
        .map_err(show)?;
        if let Some(err) = failed {
            crate::diag::log(&self.root, "error", "browse", &err);
            return Err(err);
        }
        let files = page.hits.len() as u64;
        crate::diag::page(&self.root, files, started.elapsed().as_secs_f64());
        Ok(page_value(&page))
    }

    fn export_selection(&self, arguments: &Value) -> Result<Value, String> {
        self.prepare_export(arguments)?;
        crate::selection::selection(&self.root, arguments, self.apply)
    }

    fn export_pdf(&self, arguments: &Value) -> Result<Value, String> {
        self.prepare_export(arguments)?;
        crate::selection::pdf(&self.root, arguments, self.apply)
    }

    fn prepare_export(&self, arguments: &Value) -> Result<(), String> {
        if !self.enable_export {
            return Err("export is disabled; start albumen-mcp with --enable-export".to_string());
        }
        let to = required_string(arguments, "to")?;
        let source = SourceRoot::open(&self.root).map_err(show)?;
        source.refuse_destination(Path::new(to)).map_err(show)?;
        self.require_on_destination(Path::new(to))?;
        albumen_ingest::family::refuse_shared_write_root(Path::new(to)).map_err(show)?;
        if let Some(manifest) = optional_string(arguments, "manifest")? {
            let manifest = PathBuf::from(manifest);
            source.refuse_destination(&manifest).map_err(show)?;
            self.require_on_destination(&manifest)?;
        }
        Ok(())
    }

    fn export(&self, arguments: &Value) -> Result<Value, String> {
        let to = required_string(arguments, "to")?;
        let manifest = match optional_string(arguments, "manifest")? {
            Some(path) => PathBuf::from(path),
            None if to.starts_with("s3://") => {
                return Err("pass manifest when exporting to S3".to_string());
            }
            None => Path::new(to).join("ALBUMEN-MANIFEST.txt"),
        };
        let source = SourceRoot::open(&self.root).map_err(show)?;
        if !to.starts_with("s3://") {
            source.refuse_destination(Path::new(to)).map_err(show)?;
            self.require_on_destination(Path::new(to))?;
            self.require_on_destination(&manifest)?;
            albumen_ingest::family::refuse_shared_write_root(Path::new(to)).map_err(show)?;
        }
        source.refuse_destination(&manifest).map_err(show)?;
        if !self.apply {
            return export_plan(&source, to, &manifest);
        }
        albumen_ingest::ledger::anchor(&self.root, "export");
        let dest = open_target(to)?;
        let entries = export_tree(&source, dest.as_ref()).map_err(show)?;
        if !to.starts_with("s3://") {
            if let Ok(relative) = manifest.strip_prefix(to) {
                let relative = relative_text(relative);
                if entries.iter().any(|entry| entry.relative_path == relative) {
                    return Err(format!(
                        "refusing to overwrite exported file {relative} with the manifest"
                    ));
                }
            }
        }
        write_manifest(&manifest, &entries).map_err(show)?;
        Ok(json!({
            "files": entries.len(),
            "manifest": manifest.display().to_string(),
            "destination": to,
        }))
    }

    fn apply_check(&self, arguments: &Value) -> Result<Value, String> {
        let map = arguments_object(arguments)?;
        for key in map.keys() {
            if key != "action" && key != "confirm" {
                return Err(format!("unknown apply_check field {key}"));
            }
        }
        let action = required_string(arguments, "action")?;
        let needs_person = match action {
            "note" => false,
            "confirm_name" => true,
            other => return Err(format!("action must be note or confirm_name, got {other}")),
        };
        let confirm = crate::gate::confirmed(arguments)?;
        let decision = crate::gate::decide(self.apply, needs_person, confirm);
        let detail = if decision.needs_confirm {
            "A name stays a plan until you pass confirm true."
        } else if decision.dry_run {
            "This stays a plan until albumen-mcp is started with --apply or --execute."
        } else {
            "The gate is open. This check writes nothing in the library."
        };
        Ok(json!({
            "tool": "apply_check",
            "action": action,
            "dry_run": decision.dry_run,
            "needs_confirm": decision.needs_confirm,
            "applied": decision.applied,
            "library_changed": false,
            "detail": detail,
        }))
    }

    fn paths(&self, arguments: &Value) -> Result<Value, String> {
        let map = arguments_object(arguments)?;
        if !map.is_empty() {
            return Err("paths takes no arguments".to_string());
        }
        crate::paths::read(&self.root)
    }

    fn paths_set(&self, arguments: &Value) -> Result<Value, String> {
        let map = arguments_object(arguments)?;
        for key in map.keys() {
            if key != "library" && key != "data_dir" && key != "staging" {
                return Err(format!("unknown paths_set field {key}"));
            }
        }
        let library = optional_string(arguments, "library")?;
        let data_dir = optional_string(arguments, "data_dir")?;
        let staging = optional_string(arguments, "staging")?;
        crate::paths::set(&self.root, library, data_dir, staging, self.apply)
    }

    fn import(&self, arguments: &Value) -> Result<Value, String> {
        let map = arguments_object(arguments)?;
        for key in map.keys() {
            if !["from", "kind", "contributor", "album", "to"].contains(&key.as_str()) {
                return Err(format!("unknown import field {key}"));
            }
        }
        let from = PathBuf::from(required_string(arguments, "from")?);
        let kind = required_string(arguments, "kind")?;
        let contributor = required_string(arguments, "contributor")?;
        let album = optional_string(arguments, "album")?;
        let to = optional_string(arguments, "to")?.map(PathBuf::from);
        match crate::import::import(
            &self.root,
            &from,
            kind,
            contributor,
            album,
            to.as_deref(),
            self.apply,
        ) {
            Ok(value) => Ok(value),
            Err(err) => {
                crate::diag::log(&self.root, "error", "import", &err);
                Err(err)
            }
        }
    }

    fn provenance(&self, arguments: &Value) -> Result<Value, String> {
        let map = arguments_object(arguments)?;
        for key in map.keys() {
            if !["sha256", "path", "cursor", "limit"].contains(&key.as_str()) {
                return Err(format!("unknown provenance field {key}"));
            }
        }
        let sha256 = optional_string(arguments, "sha256")?;
        let path = optional_string(arguments, "path")?;
        let cursor = optional_string(arguments, "cursor")?;
        let limit = optional_limit(arguments)?.unwrap_or(100) as usize;
        crate::import::provenance(&self.root, sha256, path, cursor, limit)
    }

    fn duplicates(&self, arguments: &Value) -> Result<Value, String> {
        let map = arguments_object(arguments)?;
        for key in map.keys() {
            if key != "cursor" && key != "limit" {
                return Err(format!("unknown duplicates field {key}"));
            }
        }
        let cursor = optional_string(arguments, "cursor")?;
        let limit = optional_limit(arguments)?.unwrap_or(100) as usize;
        crate::dedup::duplicates(&self.root, cursor, limit)
    }

    fn dedup_refresh(&self, arguments: &Value) -> Result<Value, String> {
        if arguments.as_object().is_some_and(|map| !map.is_empty()) {
            return Err("dedup_refresh takes no arguments".to_string());
        }
        crate::dedup::refresh(&self.root, self.apply)
    }

    fn note_get(&self, arguments: &Value) -> Result<Value, String> {
        crate::notes::get(&self.root, arguments)
    }

    fn note_set(&self, arguments: &Value) -> Result<Value, String> {
        crate::notes::set(&self.root, arguments, self.apply, "process")
    }

    fn events(&self, arguments: &Value) -> Result<Value, String> {
        crate::events::list(&self.root, arguments)
    }

    fn event_order(&self, arguments: &Value) -> Result<Value, String> {
        crate::events::order(&self.root, arguments, self.apply, "process")
    }

    fn event_merge(&self, arguments: &Value) -> Result<Value, String> {
        crate::events::merge(&self.root, arguments, self.apply, "process")
    }

    fn event_split(&self, arguments: &Value) -> Result<Value, String> {
        crate::events::split(&self.root, arguments, self.apply, "process")
    }

    fn albums(&self, arguments: &Value) -> Result<Value, String> {
        crate::albums::list(&self.root, arguments)
    }

    fn album_import(&self, arguments: &Value) -> Result<Value, String> {
        crate::albums::import(&self.root, arguments, self.apply, "process")
    }

    fn album_add(&self, arguments: &Value) -> Result<Value, String> {
        crate::albums::add(&self.root, arguments, self.apply, "process")
    }

    fn smart_album_put(&self, arguments: &Value) -> Result<Value, String> {
        crate::smart::put(&self.root, arguments, self.apply, "process")
    }

    fn smart_album_query(&self, arguments: &Value) -> Result<Value, String> {
        crate::smart::query(&self.root, arguments)
    }

    fn semantic_index(&self, arguments: &Value) -> Result<Value, String> {
        let download = match arguments.get("download") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err("download must be true or false".to_string()),
        };
        let limit = match arguments.get("limit") {
            None | Some(Value::Null) => None,
            Some(Value::Number(number)) => Some(
                usize::try_from(
                    number
                        .as_u64()
                        .ok_or_else(|| "limit must be a non-negative integer".to_string())?,
                )
                .unwrap_or(usize::MAX),
            ),
            Some(_) => return Err("limit must be a non-negative integer".to_string()),
        };
        if let Some(map) = arguments.as_object() {
            for key in map.keys() {
                if key != "download" && key != "limit" {
                    return Err(format!("unknown semantic_index field {key}"));
                }
            }
        }
        crate::semantic::index(&self.root, download, limit, self.apply)
    }

    fn semantic_search(&self, arguments: &Value) -> Result<Value, String> {
        let text = required_string(arguments, "text")?;
        let limit = match arguments.get("limit") {
            None | Some(Value::Null) => 20usize,
            Some(Value::Number(number)) => usize::try_from(
                number
                    .as_u64()
                    .ok_or_else(|| "limit must be a non-negative integer".to_string())?,
            )
            .unwrap_or(usize::MAX),
            Some(_) => return Err("limit must be a non-negative integer".to_string()),
        };
        let threshold = match arguments.get("threshold") {
            None | Some(Value::Null) => None,
            Some(Value::Number(number)) => Some(
                number
                    .as_f64()
                    .ok_or_else(|| "threshold must be a number from 0 to 1".to_string())?
                    as f32,
            ),
            Some(_) => return Err("threshold must be a number from 0 to 1".to_string()),
        };
        if let Some(map) = arguments.as_object() {
            for key in map.keys() {
                if key != "text" && key != "limit" && key != "threshold" {
                    return Err(format!("unknown semantic_search field {key}"));
                }
            }
        }
        crate::semantic::search(&self.root, text, limit, threshold)
    }

    fn places(&self, arguments: &Value) -> Result<Value, String> {
        crate::places::list(&self.root, arguments)
    }

    fn faces_status(&self, arguments: &Value) -> Result<Value, String> {
        if arguments.as_object().is_some_and(|map| !map.is_empty()) {
            return Err("faces_status takes no arguments".to_string());
        }
        crate::faces::status(&self.root)
    }

    fn faces_run(&self, arguments: &Value) -> Result<Value, String> {
        crate::faces::run(&self.root, arguments, self.apply, "process")
    }

    fn contact_sheet(&self, arguments: &Value) -> Result<Value, String> {
        crate::faces::contact_sheet(&self.root, arguments)
    }

    fn faces_calibrate(&self, arguments: &Value) -> Result<Value, String> {
        crate::people::calibrate(&self.root, arguments, self.apply)
    }

    fn person_propagate(&self, arguments: &Value) -> Result<Value, String> {
        crate::people::propagate(&self.root, arguments)
    }

    fn person_confirm(&self, arguments: &Value) -> Result<Value, String> {
        crate::people::confirm(&self.root, arguments, self.apply, "process")
    }

    fn person_set_birthdate(&self, arguments: &Value) -> Result<Value, String> {
        crate::people::set_birthdate(&self.root, arguments, self.apply)
    }

    fn person_age(&self, arguments: &Value) -> Result<Value, String> {
        crate::people::age(&self.root, arguments)
    }

    fn ledger(&self, arguments: &Value) -> Result<Value, String> {
        if arguments.as_object().is_some_and(|map| !map.is_empty()) {
            return Err("ledger takes no arguments".to_string());
        }
        let ledger = albumen_ingest::ledger::build(&self.root, None).map_err(show)?;
        serde_json::to_value(ledger).map_err(|err| err.to_string())
    }

    fn upload(&self, arguments: &Value) -> Result<Value, String> {
        albumen_ingest::family::refuse_shared_write_root(&self.root).map_err(show)?;
        albumen_ingest::family::refuse_shared_write_root(self.write_root()?).map_err(show)?;
        let path = PathBuf::from(required_string(arguments, "path")?);
        let asset = discover(&path).map_err(show)?;
        if !self.apply {
            let files = asset
                .files()
                .iter()
                .map(|file| {
                    file.path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>();
            return Ok(json!({
                "dry_run": true,
                "into": self.write_root()?.display().to_string(),
                "files": files,
                "network": "none",
            }));
        }
        let report = copy_verify(&asset, &LocalStore::new(self.write_root()?)).map_err(show)?;
        let files = report
            .files
            .iter()
            .map(|file| {
                json!({
                    "filename": file.filename,
                    "sha256": file.sha256,
                    "bytes": file.byte_len,
                    "role": match file.role {
                        albumen_ingest::Role::Primary => "primary",
                        albumen_ingest::Role::Sidecar => "sidecar",
                        albumen_ingest::Role::Pair => "pair",
                    },
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"files": files}))
    }

    fn write_root(&self) -> Result<&Path, String> {
        self.destination.as_deref().ok_or_else(|| {
            "--enable-export and --enable-upload require --destination, a directory on a different mount from --library".to_string()
        })
    }

    fn require_on_destination(&self, path: &Path) -> Result<(), String> {
        let destination = self.write_root()?;
        if is_within(destination, path)? {
            return Ok(());
        }
        Err(format!(
            "refusing to write {} because it is not on the --destination mount {}",
            path.display(),
            destination.display()
        ))
    }
}

fn export_plan(root: &SourceRoot, to: &str, manifest: &Path) -> Result<Value, String> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    walk_sorted(root.canonical(), None, &mut |relative| {
        let full = root.canonical().join(relative);
        bytes += root
            .metadata_nofollow(&full)
            .map(|meta| meta.len())
            .unwrap_or(0);
        files += 1;
        WalkControl::Continue
    })
    .map_err(show)?;
    let network = if to.starts_with("s3://") {
        "on --apply, connect to ALBUMEN_S3_ENDPOINT and write objects"
    } else {
        "none"
    };
    Ok(json!({
        "dry_run": true,
        "destination": to,
        "manifest": manifest.display().to_string(),
        "files": files,
        "bytes": bytes,
        "network": network,
    }))
}

fn show(err: IngestError) -> String {
    err.to_string()
}

fn file_len(root: &Path, relative: &str) -> Result<u64, String> {
    let full = root.join(PathBuf::from_iter(relative.split('/')));
    fs::metadata(&full)
        .map(|meta| meta.len())
        .map_err(|err| format!("{relative}: {err}"))
}

fn under_prefix(path: &str, prefix: &str) -> bool {
    prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn flush_metadata(
    root: &Path,
    cache: &mut metadata::Cache,
    filters: &Filters,
    limit: u64,
    pending: &mut Vec<(String, u64)>,
    page: &mut Page,
) -> Result<(), String> {
    let mut load_paths: Vec<String> = pending.iter().map(|(path, _)| path.clone()).collect();
    for (path, _) in pending.iter() {
        for sidecar in metadata::existing_sidecars(root, path) {
            if !load_paths.iter().any(|item| item == &sidecar) {
                load_paths.push(sidecar);
            }
        }
    }
    let read = cache.load(root, &load_paths)?;
    for (path, bytes) in pending.drain(..) {
        let Some(own) = read.get(&path) else {
            continue;
        };
        let merged = metadata::with_sidecars(&path, own, &read);
        if !filters.matches(&merged) {
            continue;
        }
        if page.consider(
            limit,
            Hit {
                path,
                bytes,
                record: Some(merged),
            },
        ) {
            return Ok(());
        }
    }
    Ok(())
}

fn page_value(page: &Page) -> Value {
    let files = page
        .hits
        .iter()
        .map(|hit| {
            let mut file = json!({"path": hit.path, "bytes": hit.bytes});
            if let Some(record) = &hit.record {
                attach_metadata(&mut file, record);
            }
            file
        })
        .collect::<Vec<_>>();
    let mut value = json!({"files": files, "truncated": page.truncated});
    if let Some(cursor) = page.next_cursor() {
        value["next_cursor"] = Value::String(cursor.to_string());
    }
    value
}

fn default_page(name: &str, fallback: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(fallback)
}

fn open_target(spec: &str) -> Result<Box<dyn ExportDest>, String> {
    if let Some(rest) = spec.strip_prefix("s3://") {
        let rest = rest.trim_end_matches('/');
        let (bucket, prefix) = match rest.split_once('/') {
            Some((bucket, prefix)) => (bucket.to_string(), prefix.to_string()),
            None => (rest.to_string(), String::new()),
        };
        if bucket.is_empty()
            || (!prefix.is_empty()
                && prefix
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == ".."))
        {
            return Err(format!("bad s3 target {spec}"));
        }
        let mut config = S3Config::from_env().map_err(show)?;
        config.bucket = bucket;
        config.prefix = prefix;
        let store = S3Store::connect(config).map_err(show)?;
        Ok(Box::new(store))
    } else {
        Ok(Box::new(DirectoryTree::new(spec)))
    }
}

fn relative_text(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn arguments_object(arguments: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    match arguments {
        Value::Object(map) => Ok(map),
        Value::Null => Err("arguments must be an object".to_string()),
        _ => Err("arguments must be an object".to_string()),
    }
}

fn required_string<'a>(arguments: &'a Value, key: &str) -> Result<&'a str, String> {
    match arguments_object(arguments)?.get(key) {
        Some(Value::String(value)) => Ok(value),
        Some(_) => Err(format!("{key} must be a string")),
        None => Err(format!("missing {key}")),
    }
}

fn optional_string<'a>(arguments: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match arguments_object(arguments)?.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn optional_cursor(arguments: &Value) -> Result<Option<String>, String> {
    match optional_string(arguments, "cursor")? {
        None => Ok(None),
        Some("") => Err("cursor must not be empty".to_string()),
        Some(text) => Ok(Some(text.to_string())),
    }
}

fn optional_limit(arguments: &Value) -> Result<Option<u64>, String> {
    match arguments_object(arguments)?.get("limit") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .map(Some)
            .ok_or_else(|| "limit must be a non-negative integer".to_string()),
        Some(_) => Err("limit must be a non-negative integer".to_string()),
    }
}

fn attach_metadata(file: &mut Value, record: &metadata::Record) {
    file["captured"] = record
        .captured
        .map(|time| Value::String(time.to_text()))
        .unwrap_or(Value::Null);
    file["camera"] = optional_text(record.camera.as_deref());
    file["lens"] = optional_text(record.lens.as_deref());
    file["latitude"] = optional_number(record.latitude);
    file["longitude"] = optional_number(record.longitude);
    file["keywords"] = Value::Array(record.keywords.iter().cloned().map(Value::String).collect());
    file["captions"] = Value::Array(record.captions.iter().cloned().map(Value::String).collect());
}

fn optional_text(text: Option<&str>) -> Value {
    match text {
        Some(text) => Value::String(text.to_string()),
        None => Value::Null,
    }
}

fn optional_number(number: Option<f64>) -> Value {
    match number {
        Some(number) => json!(number),
        None => Value::Null,
    }
}

fn reject_unknown_search_keys(arguments: &Value) -> Result<(), String> {
    const ALLOWED: &[&str] = &[
        "query",
        "limit",
        "cursor",
        "captured_after",
        "captured_before",
        "camera",
        "lens",
        "keyword",
        "caption",
        "gps",
    ];
    for key in arguments_object(arguments)?.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            return Err(format!("unknown search field {key}"));
        }
    }
    Ok(())
}

fn metadata_filters(arguments: &Value) -> Result<Option<Filters>, String> {
    let captured_after = optional_string(arguments, "captured_after")?
        .map(|text| metadata::parse_user_time(text, false))
        .transpose()?;
    let captured_before = optional_string(arguments, "captured_before")?
        .map(|text| metadata::parse_user_time(text, true))
        .transpose()?;
    let camera = optional_nonempty(arguments, "camera")?;
    let lens = optional_nonempty(arguments, "lens")?;
    let keyword = optional_nonempty(arguments, "keyword")?;
    let caption = optional_nonempty(arguments, "caption")?;
    let gps = optional_gps(arguments)?;
    if captured_after.is_none()
        && captured_before.is_none()
        && camera.is_none()
        && lens.is_none()
        && keyword.is_none()
        && caption.is_none()
        && gps.is_none()
    {
        return Ok(None);
    }
    Ok(Some(Filters {
        captured_after,
        captured_before,
        camera,
        lens,
        keyword,
        caption,
        gps,
    }))
}

fn optional_nonempty(arguments: &Value, key: &str) -> Result<Option<String>, String> {
    match optional_string(arguments, key)? {
        None => Ok(None),
        Some("") => Err(format!("{key} must not be empty")),
        Some(text) => Ok(Some(text.to_string())),
    }
}

fn optional_gps(arguments: &Value) -> Result<Option<GeoBox>, String> {
    match arguments_object(arguments)?.get("gps") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => {
            for key in map.keys() {
                if !["south", "north", "west", "east"].contains(&key.as_str()) {
                    return Err(format!("unknown gps field {key}"));
                }
            }
            let south = required_f64(map, "south")?;
            let north = required_f64(map, "north")?;
            let west = required_f64(map, "west")?;
            let east = required_f64(map, "east")?;
            metadata::parse_geo_box(south, north, west, east).map(Some)
        }
        Some(_) => Err("gps must be an object".to_string()),
    }
}

fn required_f64(map: &serde_json::Map<String, Value>, key: &str) -> Result<f64, String> {
    match map.get(key) {
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| format!("gps {key} must be a finite number")),
        Some(_) => Err(format!("gps {key} must be a number")),
        None => Err(format!("gps is missing {key}")),
    }
}

fn apply_check_def() -> Value {
    json!({
        "name": "apply_check",
        "description": "Show whether a write would stay a plan. action note needs --apply or --execute. action confirm_name also needs confirm true on this call. One decision, not a page. List tools use limit and cursor. This check writes nothing in the library.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["note", "confirm_name"]},
                "confirm": {"type": "boolean", "description": "True only after a person agrees. Required for confirm_name."}
            },
            "required": ["action"],
            "additionalProperties": false
        }
    })
}

fn paths_def() -> Value {
    json!({
        "name": "paths",
        "description": "Resolve the library root, data folder, and import staging directory. A saved path wins. Otherwise the library is the one this process opened, the data folder is ALBUMEN_HOME or the platform data directory, and staging is unset. Writes nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    })
}

fn paths_set_def() -> Value {
    json!({
        "name": "paths_set",
        "description": "Remember the library root, data folder, or import staging directory. A data folder or staging directory inside a source is refused, including a relative path or a symlink that resolves there. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "library": {"type": "string", "description": "Existing directory of photos. Read-only."},
                "data_dir": {"type": "string", "description": "Albumen's own files. Must resolve outside every source."},
                "staging": {"type": "string", "description": "Import copies land here. Must resolve outside every source."}
            },
            "additionalProperties": false
        }
    })
}

fn import_def() -> Value {
    json!({
        "name": "import",
        "description": "Copy a read-only source into staging through copy_verify. kind is folder, synced-folder, account-export, or shared-zip. Records source, album, contributor, original path, imported_at, and last_seen for each SHA-256. Importing the same sha256, kind, album, contributor, and original path again updates last_seen and does not add a row. A different kind, album, contributor, or original path adds a row. Capture time is EXIF DateTimeOriginal with its offset, else the sidecar photoTakenTime, and never file mtime. When those two differ by more than 120 seconds the row keeps both and leaves the resolved time empty for review. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute. The source is not modified.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "from": {"type": "string"},
                "kind": {"type": "string", "enum": ["folder", "synced-folder", "account-export", "shared-zip"]},
                "contributor": {"type": "string"},
                "album": {"type": "string"},
                "to": {"type": "string", "description": "Staging directory. Defaults to the saved staging path."}
            },
            "required": ["from", "kind", "contributor"],
            "additionalProperties": false
        }
    })
}

fn provenance_def() -> Value {
    json!({
        "name": "provenance",
        "description": "Read provenance rows for one SHA-256 or path. Each row has the source, album, contributor, original path, imported_at, last_seen, and the capture decision. One page. Writes nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sha256": {"type": "string"},
                "path": {"type": "string"},
                "cursor": {"type": "string"},
                "limit": {"type": "integer", "minimum": 0}
            },
            "additionalProperties": false
        }
    })
}

fn duplicates_def() -> Value {
    json!({
        "name": "duplicates",
        "description": "Read duplicate groups. A group is one SHA-256 with more than one stored path or more than one provenance source. Uses the data-folder index when dedup_refresh has written it, and otherwise groups the provenance log without writing. One page.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "cursor": {"type": "string"},
                "limit": {"type": "integer", "minimum": 0}
            },
            "additionalProperties": false
        }
    })
}

fn dedup_refresh_def() -> Value {
    json!({
        "name": "dedup_refresh",
        "description": "Group stored items by SHA-256 and record that index in the data folder. Sources and stored originals stay in place. Nothing is unlinked. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    })
}

fn note_get_def() -> Value {
    json!({
        "name": "note_get",
        "description": "Read the rating, flag, and favorite for one SHA-256. Pass sha256 or path. A path is hashed and not written. The same hash shares one note, so a rating set on one copy is the rating of every copy. An imported favorite in a sibling .albumen.json is returned as imported and is not copied into the note. Writes nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sha256": {"type": "string"},
                "path": {"type": "string", "description": "A file to hash. Read only."}
            },
            "additionalProperties": false
        }
    })
}

fn note_set_def() -> Value {
    json!({
        "name": "note_set",
        "description": "Store a rating from 0 to 5, a flag of none, pick, or reject, or a favorite, keyed by SHA-256 in the data folder. Pass sha256 or path. Omitted fields stay as they are. Null clears rating or favorite. Nothing is written into the photo or a sidecar. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute. A click or a key in the ratings window is the person, and that call applies.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sha256": {"type": "string"},
                "path": {"type": "string"},
                "rating": {"type": ["integer", "null"], "minimum": 0, "maximum": 5},
                "flag": {"type": "string", "enum": ["none", "pick", "reject"]},
                "favorite": {"type": ["boolean", "null"]}
            },
            "additionalProperties": false
        }
    })
}

fn events_def() -> Value {
    json!({
        "name": "events",
        "description": "Read events. Until someone reorders, merges, or splits, an event is one capture day. Photos with no resolved capture time are Undated. File mtime is not a day. One page. Writes nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "cursor": {"type": "string"},
                "limit": {"type": "integer", "minimum": 0}
            },
            "additionalProperties": false
        }
    })
}

fn event_order_def() -> Value {
    json!({
        "name": "event_order",
        "description": "Store the display order of events in the data folder. ids is each current event id once. Source files stay where they are. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ids": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["ids"],
            "additionalProperties": false
        }
    })
}

fn event_merge_def() -> Value {
    json!({
        "name": "event_merge",
        "description": "Merge events into one named event in the data folder. The earlier groups stay as parts, so a later split on that boundary restores them. Source files stay where they are. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ids": {"type": "array", "items": {"type": "string"}},
                "name": {"type": "string"}
            },
            "required": ["ids", "name"],
            "additionalProperties": false
        }
    })
}

fn event_split_def() -> Value {
    json!({
        "name": "event_split",
        "description": "Move sha256s out of an event into a new named event. The hashes must be a real subset, so at least one photo stays. A split on a merged boundary restores that earlier group. Source files stay where they are. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "sha256s": {"type": "array", "items": {"type": "string"}},
                "name": {"type": "string"}
            },
            "required": ["id", "sha256s", "name"],
            "additionalProperties": false
        }
    })
}

fn albums_def() -> Value {
    json!({
        "name": "albums",
        "description": "Read albums. Each album has a name, an origin of imported or user, member hashes, and any gaps. A gap is a source file that did not match a provenance row, or a library asset whose file is missing. One page. Writes nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "cursor": {"type": "string"},
                "limit": {"type": "integer", "minimum": 0}
            },
            "additionalProperties": false
        }
    })
}

fn album_import_def() -> Value {
    json!({
        "name": "album_import",
        "description": "Read albums from an account-export tree or a Photos library package and record them in the data folder. A Photos database is copied out of the package, checked by SHA-256, and only that copy is opened. The package is not opened as a database. Membership is SHA-256 through provenance. A missing original is a gap. User albums stay. An unrecognized Photos schema fails instead of guessing. Returns a plan and writes the album rows only when albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "from": {"type": "string"},
                "kind": {"type": "string", "enum": ["account-export", "photos-library"]},
                "to": {"type": "string", "description": "Directory for the database copy. Outside the package."}
            },
            "required": ["from"],
            "additionalProperties": false
        }
    })
}

fn album_add_def() -> Value {
    json!({
        "name": "album_add",
        "description": "Add a user album, or add hashes to the user album of this name. The album lives in the data folder. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "sha256s": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["name", "sha256s"],
            "additionalProperties": false
        }
    })
}

fn smart_album_put_def() -> Value {
    json!({
        "name": "smart_album_put",
        "description": "Save a smart album rule in the data folder. rules is JSON: {op: and|or, rules: [...]} or one comparison {field, cmp, value}. Fields are rating, flag, favorite, captured, album, event, kind, contributor, capture_conflict, album_gap, and needs_review. Comparisons are eq, gte, lte, and between for captured. The name Needs review is reserved. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "rules": {"type": "object"}
            },
            "required": ["name", "rules"],
            "additionalProperties": false
        }
    })
}

fn semantic_index_def() -> Value {
    json!({
        "name": "semantic_index",
        "description": "Read photos in the library and store a visual index in the data folder. The index records the model id and version. It is a cache: clearing that cache leaves the library as it was, and the next index builds it again. Originals and cached thumbnails are read only. download true fetches the pinned CLIP weights into the data folder after checking their SHA-256. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute. limit embeds at most that many new photos; run the tool again to continue.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "download": {"type": "boolean"},
                "limit": {"type": "integer", "minimum": 0}
            },
            "additionalProperties": false
        }
    })
}

fn semantic_search_def() -> Value {
    json!({
        "name": "semantic_search",
        "description": "Find photos whose picture is close to these words. Uses the visual index in the data folder. Writes nothing in the photo folder. The query vector is kept beside the index so the same words can be used again.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "text": {"type": "string"},
                "limit": {"type": "integer", "minimum": 0},
                "threshold": {"type": "number", "minimum": 0, "maximum": 1}
            },
            "required": ["text"],
            "additionalProperties": false
        }
    })
}

fn smart_album_query_def() -> Value {
    json!({
        "name": "smart_album_query",
        "description": "Evaluate a saved smart album or an inline rules object. With neither id nor rules, returns the catalog, including the built-in Needs review album. Matches are one page of paths and hashes. Needs review includes capture-time conflicts and album gaps. Writes nothing. Rules are not executed as code.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "rules": {"type": "object"},
                "cursor": {"type": "string"},
                "limit": {"type": "integer", "minimum": 0}
            },
            "additionalProperties": false
        }
    })
}

fn diagnostics_def() -> Value {
    json!({
        "name": "diagnostics",
        "description": "Read local activity: the current job, files read per second, preview cache size, data-folder disk use, and recent log lines. Writes nothing. Nothing is sent off this computer.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "redact": {"type": "boolean", "description": "Replace library and data-folder paths with <library> and <data>."}
            },
            "additionalProperties": false
        }
    })
}

fn places_def() -> Value {
    json!({
        "name": "places",
        "description": "Read pictures that have a location. EXIF GPS is used first, then a sidecar latitude and longitude. (0, 0) is not a location. Pictures without a location are counted in without_gps and are not in the page. Optional gps is an inclusive south, north, west, east box. One page. This tool does not open a network connection.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "cursor": {"type": "string"},
                "limit": {"type": "integer", "minimum": 0},
                "gps": {
                    "type": "object",
                    "properties": {
                        "south": {"type": "number"},
                        "north": {"type": "number"},
                        "west": {"type": "number"},
                        "east": {"type": "number"}
                    },
                    "required": ["south", "north", "west", "east"],
                    "additionalProperties": false
                }
            },
            "additionalProperties": false
        }
    })
}

fn faces_status_def() -> Value {
    json!({
        "name": "faces_status",
        "description": "Read face and cluster counts in the data folder, the model id, and whether a propagation cutoff is stored. Writes nothing. The default backend is synthetic and does not download YuNet or SFace.",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
    })
}

fn faces_run_def() -> Value {
    json!({
        "name": "faces_run",
        "description": "Detect faces and write crops and embeddings in the data folder, keyed by SHA-256 and model id. backend synthetic is the default and does not use the network. backend onnx downloads the pinned YuNet and SFace files only when consent is true, checks the pinned SHA-256, and refuses a mismatch. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "backend": {"type": "string", "enum": ["synthetic", "onnx"]},
                "consent": {"type": "boolean", "description": "True only after the person agrees to download YuNet and SFace."}
            },
            "additionalProperties": false
        }
    })
}

fn faces_calibrate_def() -> Value {
    json!({
        "name": "faces_calibrate",
        "description": "Hold out confirmed labels and write the lowest cosine cutoff that reaches at least 99 percent precision for this library and this model version. There is no default cutoff.",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
    })
}

fn person_propagate_def() -> Value {
    json!({
        "name": "person_propagate",
        "description": "Rank unlabeled faces at or above this library's cutoff for one confirmed name or cluster. Writes nothing. Candidates within 0.05 of the cutoff are uncertain. Refuses when this model version has no cutoff.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "cluster": {"type": "string"}
            },
            "additionalProperties": false
        }
    })
}

fn person_set_birthdate_def() -> Value {
    json!({
        "name": "person_set_birthdate",
        "description": "Store a birthdate in the data folder. confirm must be true. Age later uses capture.resolved only, never file mtime.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "birthdate": {"type": "string"},
                "confirm": {"type": "boolean"}
            },
            "additionalProperties": false
        }
    })
}

fn person_age_def() -> Value {
    json!({
        "name": "person_age",
        "description": "Age in whole years from the stored birthdate to capture.resolved for this SHA-256. age_years is null when the birthdate or the resolved capture time is missing. File mtime is not read.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "sha256": {"type": "string"}
            },
            "required": ["name", "sha256"],
            "additionalProperties": false
        }
    })
}

fn person_confirm_def() -> Value {
    json!({
        "name": "person_confirm",
        "description": "Write a confirmed name onto faces in the data folder. confirm must be true. The name is not written into the photo.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "cluster": {"type": "string"},
                "face_ids": {"type": "array", "items": {"type": "string"}},
                "name": {"type": "string"},
                "confirm": {"type": "boolean"}
            },
            "additionalProperties": false
        }
    })
}

fn contact_sheet_def() -> Value {
    json!({
        "name": "contact_sheet",
        "description": "Read one page of faces for a cluster, or every cluster when cluster is omitted. Each face has its crop path in the data folder, its label, and its state. Writes nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "cluster": {"type": "string"},
                "cursor": {"type": "string"},
                "limit": {"type": "integer", "minimum": 0}
            },
            "additionalProperties": false
        }
    })
}

fn search_def() -> Value {
    json!({
        "name": "search",
        "description": "Find library files by path, capture date, camera, lens, GPS box, keyword, or caption. Metadata is read from the files and their XMP/AAE sidecars. Results are one page. Pass next_cursor to read the next page. Nothing is written.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Case-insensitive substring of the relative path"},
                "captured_after": {"type": "string", "description": "Inclusive capture date or time, YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS"},
                "captured_before": {"type": "string", "description": "Inclusive capture date or time. A date alone includes that whole day."},
                "camera": {"type": "string", "description": "Case-insensitive substring of make and model"},
                "lens": {"type": "string", "description": "Case-insensitive substring of the lens name"},
                "keyword": {"type": "string", "description": "Case-insensitive substring of an XMP subject or IPTC keyword"},
                "caption": {"type": "string", "description": "Case-insensitive substring of an XMP/IPTC caption or description"},
                "gps": {
                    "type": "object",
                    "description": "Inclusive latitude/longitude box. If west is greater than east, the box crosses the antimeridian.",
                    "properties": {
                        "south": {"type": "number"},
                        "north": {"type": "number"},
                        "west": {"type": "number"},
                        "east": {"type": "number"}
                    },
                    "required": ["south", "north", "west", "east"],
                    "additionalProperties": false
                },
                "limit": {"type": "integer", "minimum": 0, "description": "Page size. Soft default is 1000, or ALBUMEN_SEARCH_PAGE. There is no maximum."},
                "cursor": {"type": "string", "description": "Return matches strictly after this relative path."}
            },
            "additionalProperties": false
        }
    })
}

fn thumbnail_def() -> Value {
    json!({
        "name": "thumbnail",
        "description": "Return a small JPEG preview of one library JPEG, base64 in data_base64. The original is read, not changed. Previews are cached outside the library.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path relative to the library"},
                "size": {"type": "integer", "minimum": 1, "description": "Longest edge in pixels. Default 256."}
            },
            "required": ["path"],
            "additionalProperties": false
        }
    })
}

fn ledger_def() -> Value {
    json!({
        "name": "ledger",
        "description": "Read every stored file in the library, every analysis that ran on-device, and every network destination recorded beside the library. The read is local. Nothing is written and no connection is opened.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    })
}

fn browse_def() -> Value {
    json!({
        "name": "browse",
        "description": "List library files under an optional relative prefix. Results are one page. Pass next_cursor to read the next page. Reads only. Does not modify the library.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "prefix": {"type": "string"},
                "limit": {"type": "integer", "minimum": 0, "description": "Page size. Soft default is 200, or ALBUMEN_BROWSE_PAGE. There is no maximum."},
                "cursor": {"type": "string", "description": "Return files strictly after this relative path."}
            },
            "additionalProperties": false
        }
    })
}

fn export_selection_def() -> Value {
    json!({
        "name": "export_selection",
        "description": "Copy the originals and sidecars for one confirmed person or one capture year through copy_verify. A person filter uses confirmed names only. Writes a manifest of those originals. Returns a plan unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "to": {"type": "string"},
                "person": {"type": "string"},
                "year": {"type": "string"},
                "manifest": {"type": "string"}
            },
            "required": ["to"],
            "additionalProperties": false
        }
    })
}

fn export_pdf_def() -> Value {
    json!({
        "name": "export_pdf",
        "description": "Write a PDF derivative of captions for one confirmed person or one capture year. Each page uses a confirmed name and age when capture.resolved and a birthdate exist. Files with no confirmed name, and names with no birthdate, are listed. Returns a plan unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "to": {"type": "string"},
                "person": {"type": "string"},
                "year": {"type": "string"}
            },
            "required": ["to"],
            "additionalProperties": false
        }
    })
}

fn export_def() -> Value {
    json!({
        "name": "export",
        "description": "Copy the library, sidecars, and pairs to a directory on --destination, or to an s3:// prefix, with copy_verify. Skips identical files. Never overwrites. Does not modify the library. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "to": {"type": "string"},
                "manifest": {"type": "string", "description": "Required for s3:// destinations"}
            },
            "required": ["to"],
            "additionalProperties": false
        }
    })
}

fn upload_def() -> Value {
    json!({
        "name": "upload",
        "description": "Copy a file and its discovered sidecars and pairs into --destination with copy_verify. Never overwrites. Does not modify the library or the source. Returns a plan and writes nothing unless albumen-mcp was started with --apply or --execute.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Primary file to copy into --destination"}
            },
            "required": ["path"],
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_and_search_pages_cover_every_file_once() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..25 {
            fs::write(root.path().join(format!("f{index:02}.jpg")), b"x").unwrap();
        }
        let library = Library::new(root.path().to_path_buf(), false, false, false, None).unwrap();
        let seen = collect_pages(&library, "browse", 10);
        assert_eq!(seen.len(), 25, "{seen:?}");
        let mut unique = seen.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique, seen);
        let found = collect_pages(&library, "search", 10);
        assert_eq!(found, seen);
    }

    fn collect_pages(library: &Library, tool: &str, limit: u64) -> Vec<String> {
        let mut cursor = None;
        let mut seen = Vec::new();
        for _ in 0..10 {
            let mut args = json!({"limit": limit});
            if tool == "search" {
                args["query"] = json!("f");
            }
            if let Some(cursor) = &cursor {
                args["cursor"] = json!(cursor);
            }
            let page = library.call(tool, &args).unwrap();
            let files = page["files"].as_array().unwrap();
            assert!(files.len() as u64 <= limit);
            for file in files {
                seen.push(file["path"].as_str().unwrap().to_string());
            }
            if !page["truncated"].as_bool().unwrap() {
                assert!(page.get("next_cursor").is_none());
                return seen;
            }
            cursor = Some(page["next_cursor"].as_str().unwrap().to_string());
        }
        panic!("pagination did not finish: {seen:?}");
    }
}
