// SPDX-License-Identifier: Apache-2.0

//! Integration tests for the day-packed user metadata store.
//! All fixtures are synthetic bytes. Photo folders are never written to.

use std::fs;
use std::path::{Path, PathBuf};

use albumen_ingest::{
    data_meta_root, merge_records, photo_shard_path, render_xmp_sidecar,
    resolve_effective_metadata, rules_shard_path, sha256_hex, BulkRuleRecord, EffectiveDateSource,
    EmbeddedMetadata, FolderHint, PhotoIdentity, PhotoOverrideRecord, ResolveRequest,
    UserMetaStore,
};

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "albumen-user-meta-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_synthetic(dir: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, bytes).unwrap();
    path
}

fn hash_of(dir: &Path, rel: &str, bytes: &[u8]) -> String {
    let path = write_synthetic(dir, rel, bytes);
    sha256_hex(&path).unwrap()
}

fn identity(sha256: &str, folder: &str) -> PhotoIdentity {
    PhotoIdentity {
        sha256: sha256.to_string(),
        source_folder: Some(folder.to_string()),
        relative_folder: Some(folder.to_string()),
        filename: Some("clip.mp4".into()),
        ..PhotoIdentity::default()
    }
}

fn resolve(
    store_index: &albumen_ingest::UserMetaIndex,
    id: &PhotoIdentity,
    embedded_date: Option<&str>,
    hint_date: Option<&str>,
    allow_hint: bool,
) -> albumen_ingest::EffectiveMetadata {
    let embedded = EmbeddedMetadata {
        capture_date: embedded_date.map(str::to_string),
        ..EmbeddedMetadata::default()
    };
    let hint = hint_date.map(|d| FolderHint {
        capture_date: Some(d.to_string()),
    });
    resolve_effective_metadata(
        store_index,
        &ResolveRequest {
            identity: id,
            embedded: &embedded,
            folder_hint: hint.as_ref(),
            allow_folder_hint: allow_hint,
        },
    )
}

fn list_relative_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if let Ok(rel) = path.strip_prefix(base) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn user_override_beats_embedded_and_embedded_beats_folder_hint_unless_opted_in() {
    let tmp = TmpDir::new("precedence");
    let photos = tmp.path().join("photos");
    let data = tmp.path().join("data");
    fs::create_dir_all(&photos).unwrap();
    fs::create_dir_all(&data).unwrap();
    let sha = hash_of(&photos, "clip.mp4", b"synthetic-clip-bytes");
    let store = UserMetaStore::for_data_dir(&data, "dev-aaaa0001", Some(&photos)).unwrap();

    let empty = UserMetaStore::rebuild_from_shards(store.meta_root()).unwrap();
    let id = identity(&sha, "2016 12 06 z 05");

    let embedded_wins = resolve(&empty, &id, Some("2019-12-06"), Some("2016-12-06"), false);
    assert_eq!(embedded_wins.capture_date.as_deref(), Some("2019-12-06"));
    assert_eq!(embedded_wins.date_source, EffectiveDateSource::Embedded);

    let hint_ignored = resolve(&empty, &id, Some("2019-12-06"), Some("2016-12-06"), false);
    assert_eq!(hint_ignored.date_source, EffectiveDateSource::Embedded);

    let hint_when_missing = resolve(&empty, &id, None, Some("2016-12-06"), true);
    assert_eq!(
        hint_when_missing.capture_date.as_deref(),
        Some("2016-12-06")
    );
    assert_eq!(
        hint_when_missing.date_source,
        EffectiveDateSource::FolderHint
    );

    let hint_still_loses_to_valid_embedded =
        resolve(&empty, &id, Some("2019-12-06"), Some("2016-12-06"), true);
    assert_eq!(
        hint_still_loses_to_valid_embedded.capture_date.as_deref(),
        Some("2019-12-06")
    );
    assert_eq!(
        hint_still_loses_to_valid_embedded.date_source,
        EffectiveDateSource::Embedded
    );

    let mut photo = PhotoOverrideRecord::new(&sha, "2026-02-01T00:00:00Z", "dev-aaaa0001");
    photo.capture_date = Some("2016-12-06".into());
    photo.rating = Some(4);
    store.append_photo(photo, Some((2019, 12, 6))).unwrap();
    let index = UserMetaStore::rebuild_from_shards(store.meta_root()).unwrap();
    let user_wins = resolve(&index, &id, Some("2019-12-06"), Some("2016-12-06"), false);
    assert_eq!(user_wins.capture_date.as_deref(), Some("2016-12-06"));
    assert_eq!(user_wins.date_source, EffectiveDateSource::UserOverride);
    assert_eq!(user_wins.rating, Some(4));
}

#[test]
fn per_photo_edit_overrides_a_newer_or_older_bulk_rule_by_timestamp() {
    let tmp = TmpDir::new("photo-vs-rule");
    let photos = tmp.path().join("photos");
    let data = tmp.path().join("data");
    fs::create_dir_all(&photos).unwrap();
    fs::create_dir_all(&data).unwrap();
    let sha = hash_of(&photos, "one.mp4", b"synthetic-one");
    let store = UserMetaStore::for_data_dir(&data, "dev-aaaa0001", Some(&photos)).unwrap();

    let mut rule = BulkRuleRecord::new("folder-2016", "2026-03-01T00:00:00Z", "dev-aaaa0001");
    rule.relative_folder = Some("2016 12 06 z 05".into());
    rule.capture_date = Some("2016-12-06".into());
    store.append_rule(rule).unwrap();

    let mut photo = PhotoOverrideRecord::new(&sha, "2026-03-02T00:00:00Z", "dev-aaaa0001");
    photo.capture_date = Some("2016-12-08".into());
    store.append_photo(photo, Some((2016, 12, 6))).unwrap();

    let index = UserMetaStore::rebuild_from_shards(store.meta_root()).unwrap();
    let id = identity(&sha, "2016 12 06 z 05");
    let effective = resolve(&index, &id, Some("2019-12-06"), None, false);
    assert_eq!(effective.capture_date.as_deref(), Some("2016-12-08"));
    assert_eq!(effective.date_source, EffectiveDateSource::UserOverride);
}

#[test]
fn one_bulk_rule_resolves_forty_five_clips_without_per_file_sidecars() {
    let tmp = TmpDir::new("bulk-45");
    let photos = tmp.path().join("photos");
    let data = tmp.path().join("data");
    let folder = photos.join("2016 12 06 z 05");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&data).unwrap();

    let mut hashes = Vec::new();
    for i in 0..45 {
        let name = format!("clip-{i:02}.mp4");
        let bytes = format!("synthetic-clip-{i:02}").into_bytes();
        hashes.push(hash_of(&folder, &name, &bytes));
    }
    let before = list_relative_files(&photos);

    let store = UserMetaStore::for_data_dir(&data, "dev-aaaa0001", Some(&photos)).unwrap();
    let mut rule = BulkRuleRecord::new("folder-2016-12-06", "2026-04-01T12:00:00Z", "dev-aaaa0001");
    rule.relative_folder = Some("2016 12 06 z 05".into());
    rule.source_folder_prefix = Some("2016 12 06 z 05".into());
    rule.capture_date = Some("2016-12-06".into());
    let rule_path = store.append_rule(rule).unwrap();
    assert_eq!(
        rule_path,
        rules_shard_path(store.meta_root(), "dev-aaaa0001")
    );

    let index = UserMetaStore::rebuild_from_shards(store.meta_root()).unwrap();
    assert_eq!(index.rule_count(), 1);
    assert_eq!(index.photo_count(), 0);

    for sha in &hashes {
        let id = identity(sha, "2016 12 06 z 05");
        let effective = resolve(&index, &id, Some("2019-12-06"), Some("2016-12-06"), false);
        assert_eq!(effective.capture_date.as_deref(), Some("2016-12-06"));
        assert_eq!(effective.date_source, EffectiveDateSource::UserOverride);
    }

    let after = list_relative_files(&photos);
    assert_eq!(before, after, "photo folder must stay untouched");
    assert!(
        !after
            .iter()
            .any(|p| p.ends_with(".xmp") || p.ends_with(".jsonl")),
        "no per-file sidecars in the photo folder: {after:?}"
    );
    let shards = list_relative_files(store.meta_root());
    assert_eq!(shards, vec!["rules.dev-aaaa0001.jsonl".to_string()]);
}

#[test]
fn twenty_device_offline_edits_merge_the_same_whatever_the_shard_order() {
    let tmp = TmpDir::new("twenty-devices");
    let photos = tmp.path().join("photos");
    let data = tmp.path().join("data");
    fs::create_dir_all(&photos).unwrap();
    fs::create_dir_all(&data).unwrap();
    let sha = hash_of(&photos, "shared.jpg", b"synthetic-shared-original");

    let mut shard_files = Vec::new();
    for i in 0..20 {
        let device = format!("familydev{i:02}");
        let store = UserMetaStore::for_data_dir(&data, &device, Some(&photos)).unwrap();
        let ts = format!("2026-05-{:02}T10:00:00Z", (i % 28) + 1);
        let mut photo = PhotoOverrideRecord::new(&sha, &ts, &device);
        photo.rating = Some((i % 5) as u8 + 1);
        photo.tags = Some(vec![format!("tag-{i:02}")]);
        if i == 19 {
            photo.capture_date = Some("2016-12-06".into());
            photo.note = Some("family-note".into());
        }
        let path = store.append_photo(photo, Some((2016, 12, 6))).unwrap();
        shard_files.push(path);

        if i % 4 == 0 {
            let mut rule = BulkRuleRecord::new(format!("rule-{i:02}"), &ts, &device);
            rule.camera_model = Some("SyntheticCam".into());
            rule.event = Some(format!("event-{i:02}"));
            shard_files.push(store.append_rule(rule).unwrap());
        }
    }

    let meta = data_meta_root(&data);
    let forward = UserMetaStore::rebuild_from_shard_files(&meta, &shard_files).unwrap();
    let mut reverse = shard_files.clone();
    reverse.reverse();
    let backward = UserMetaStore::rebuild_from_shard_files(&meta, &reverse).unwrap();
    let mut rotated = shard_files.clone();
    rotated.rotate_left(7);
    let spun = UserMetaStore::rebuild_from_shard_files(&meta, &rotated).unwrap();
    let scanned = UserMetaStore::rebuild_from_shards(&meta).unwrap();

    assert_eq!(forward, backward);
    assert_eq!(forward, spun);
    assert_eq!(forward, scanned);

    let id = PhotoIdentity {
        sha256: sha.clone(),
        camera_model: Some("SyntheticCam".into()),
        relative_folder: Some("album".into()),
        ..PhotoIdentity::default()
    };
    let a = resolve(&forward, &id, Some("2018-01-01"), None, false);
    let b = resolve(&backward, &id, Some("2018-01-01"), None, false);
    assert_eq!(a, b);
    // Device 19 writes on 2026-05-20, which is the latest timestamp among
    // the twenty devices (days wrap at 28, and 19 maps to day 20).
    assert_eq!(a.rating, Some(5));
    assert_eq!(a.tags, vec!["tag-19".to_string()]);
    assert_eq!(a.capture_date.as_deref(), Some("2016-12-06"));
    assert_eq!(a.note.as_deref(), Some("family-note"));
    assert_eq!(a.event.as_deref(), Some("event-16"));
}

#[test]
fn rebuild_survives_a_wiped_index_and_a_truncated_trailing_line() {
    let tmp = TmpDir::new("crash-rebuild");
    let photos = tmp.path().join("photos");
    let data = tmp.path().join("data");
    fs::create_dir_all(&photos).unwrap();
    fs::create_dir_all(&data).unwrap();
    let sha = hash_of(&photos, "keep.jpg", b"synthetic-keep");
    let store = UserMetaStore::for_data_dir(&data, "dev-aaaa0001", Some(&photos)).unwrap();

    let mut photo = PhotoOverrideRecord::new(&sha, "2026-06-01T00:00:00Z", "dev-aaaa0001");
    photo.rating = Some(3);
    photo.tags = Some(vec!["kept".into()]);
    let shard = store.append_photo(photo, Some((2017, 1, 2))).unwrap();
    assert_eq!(
        shard,
        photo_shard_path(store.meta_root(), Some((2017, 1, 2)), "dev-aaaa0001")
    );

    let first = UserMetaStore::rebuild_from_shards(store.meta_root()).unwrap();
    // Wipe every in-memory index: rebuild again from the JSONL files alone.
    drop(first);
    let rebuilt = UserMetaStore::rebuild_from_shards(store.meta_root()).unwrap();
    let id = identity(&sha, "album");
    let effective = resolve(&rebuilt, &id, None, None, false);
    assert_eq!(effective.rating, Some(3));
    assert_eq!(effective.tags, vec!["kept".to_string()]);

    // Simulate a crash that left a torn last line.
    let mut torn = fs::read(&shard).unwrap();
    torn.extend_from_slice(br#"{"schema_version":1,"kind":"photo","sha256":"abcd""#);
    fs::write(&shard, &torn).unwrap();

    let after_tear = UserMetaStore::rebuild_from_shards(store.meta_root()).unwrap();
    let still = resolve(&after_tear, &id, None, None, false);
    assert_eq!(still.rating, Some(3));
    assert_eq!(after_tear.photo_records(&sha).len(), 1);

    // The next write cuts the torn tail, then appends a whole line.
    let mut later = PhotoOverrideRecord::new(&sha, "2026-06-02T00:00:00Z", "dev-aaaa0001");
    later.rating = Some(5);
    store.append_photo(later, Some((2017, 1, 2))).unwrap();
    let text = fs::read_to_string(&shard).unwrap();
    assert!(text.ends_with('\n'));
    assert!(!text.contains("abcd"));
    let healed = UserMetaStore::rebuild_from_shards(store.meta_root()).unwrap();
    let latest = resolve(&healed, &id, None, None, false);
    assert_eq!(latest.rating, Some(5));
}

#[test]
fn xmp_export_carries_standard_fields_and_albumen_provenance() {
    let sha = "ab".repeat(32);
    let effective = albumen_ingest::EffectiveMetadata {
        sha256: sha.clone(),
        capture_date: Some("2016-12-06".into()),
        date_source: EffectiveDateSource::UserOverride,
        rating: Some(4),
        tags: vec!["trip".into(), "family & friends".into()],
        event: Some("winter <gathering>".into()),
        location: Some("synthetic-place".into()),
        note: Some("caption \"quoted\"".into()),
    };
    let xmp = render_xmp_sidecar(&effective);
    assert!(xmp.starts_with("<?xpacket begin="));
    assert!(xmp.contains("xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\""));
    assert!(xmp.contains("xmp:CreateDate=\"2016-12-06\""));
    assert!(xmp.contains("xmp:Rating=\"4\""));
    assert!(xmp.contains("<dc:subject>"));
    assert!(xmp.contains("<rdf:li>trip</rdf:li>"));
    assert!(xmp.contains("<rdf:li>family &amp; friends</rdf:li>"));
    assert!(xmp.contains(&format!(
        "<albumen:OriginalHash>{sha}</albumen:OriginalHash>"
    )));
    assert!(xmp.contains("<albumen:DateSource>user</albumen:DateSource>"));
    assert!(xmp.contains("winter &lt;gathering&gt;"));
    assert!(xmp.contains("caption &quot;quoted&quot;"));
    assert!(xmp.trim_end().ends_with("<?xpacket end=\"w\"?>"));
}

#[test]
fn meta_root_inside_a_photo_folder_is_refused_and_data_dir_stays_outside() {
    let tmp = TmpDir::new("guard");
    let photos = tmp.path().join("photos");
    let data = tmp.path().join("data");
    fs::create_dir_all(photos.join("album")).unwrap();
    fs::create_dir_all(&data).unwrap();
    write_synthetic(&photos, "album/pic.jpg", b"synthetic-pic");
    let before = list_relative_files(&photos);

    let refused = UserMetaStore::for_data_dir(&photos, "dev-aaaa0001", Some(&photos));
    assert!(
        refused.is_err(),
        "data dir inside the photo folder must be refused"
    );

    let nested = photos.join("album");
    let refused_nested = UserMetaStore::open(&nested.join("meta"), "dev-aaaa0001", Some(&photos));
    assert!(
        refused_nested.is_err(),
        "a meta root inside the photo folder must be refused"
    );

    let store = UserMetaStore::for_data_dir(&data, "dev-aaaa0001", Some(&photos)).unwrap();
    assert_eq!(store.meta_root(), data_meta_root(&data));
    let sha = sha256_hex(&photos.join("album/pic.jpg")).unwrap();
    let mut photo = PhotoOverrideRecord::new(&sha, "2026-07-01T00:00:00Z", "dev-aaaa0001");
    photo.rating = Some(2);
    store.append_photo(photo, None).unwrap();

    let after = list_relative_files(&photos);
    assert_eq!(before, after);
    assert!(store.meta_root().starts_with(&data));
    assert!(store
        .meta_root()
        .join("_undated.dev-aaaa0001.jsonl")
        .is_file());

    let archive = tmp.path().join("archive");
    fs::create_dir_all(&archive).unwrap();
    let archived = UserMetaStore::for_archive(&archive, "dev-aaaa0001").unwrap();
    assert_eq!(archived.meta_root(), archive.join("_albumen").join("meta"));
}

#[test]
fn merge_records_is_independent_of_input_order() {
    let sha = "cd".repeat(32);
    let mut a = PhotoOverrideRecord::new(&sha, "2026-01-01T00:00:00Z", "dev-a");
    a.rating = Some(1);
    let mut b = PhotoOverrideRecord::new(&sha, "2026-01-01T00:00:00Z", "dev-b");
    b.rating = Some(2);
    let left = merge_records(vec![a.clone(), b.clone()], vec![]);
    let right = merge_records(vec![b, a], vec![]);
    assert_eq!(left, right);
    let id = identity(&sha, "album");
    let effective = resolve(&left, &id, None, None, false);
    // Same timestamp: the later device_id wins.
    assert_eq!(effective.rating, Some(2));
}
