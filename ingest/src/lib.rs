// SPDX-License-Identifier: Apache-2.0

//! Bit-exact ingest for Albumen.
//!
//! Metadata and original quality are never lost. This crate copies an original
//! and its sidecars without recompressing, transcoding, or stripping them,
//! preserves the filename and mtime, and verifies SHA-256. A mismatch is a
//! hard error: the bad destination is removed, and both hashes are reported.

#![forbid(unsafe_code)]

mod archive;
pub mod archive_config;
mod archive_receive;
pub mod browse_shape;
pub mod cache_policy;
mod checksum;
mod copy_profile;
pub mod day_layout;
pub mod dest;
mod discover;
mod error;
mod exiftool;
mod export;
pub mod family;
mod family_export;
mod family_source;
mod family_sync;
mod icloud;
pub mod import_dest;
pub mod index;
pub mod ledger;
pub mod library_lock;
mod local;
pub mod manifest;
mod mtime;
mod photos_library;
mod platform;
mod rclone;
mod s3;
pub mod scale_settings;
mod scan;
pub mod scrub;
mod source;
mod store;
mod takeout;
pub mod thumbpack;
pub mod user_meta;

pub use archive::{
    format_report, parse_size, run_archive, ArchiveControl, ArchiveEvent, ArchiveOptions,
    ArchiveReport, ArchiveRules, CollisionStyle, DatePolicy, DateProbe, DedupeScope, FixedDates,
    FreeSpace, MetadataDates, Preset, VolumeFree, ZeroByte,
};
pub use archive_config::{
    archive_config_path, build_selection_from_flags, default_archive_config_dir,
    format_archive_config, list_archive_configs, load_archive_config, save_archive_config,
    validate_archive_name, ArchiveLocationConfig, ArchiveSelection, ArchiveSelector,
    DEFAULT_ARCHIVE_LAYOUT, DEFAULT_ARCHIVE_RESERVE_BYTES,
};
pub use archive_receive::{
    place_staged, stage_upload, PlaceError, PlaceStatus, PlacedOriginal, StageError, StagedUpload,
};
pub use checksum::{sha256_file, sha256_hex};
pub use copy_profile::{
    enable_thread as enable_copy_profile_thread, reset as reset_copy_profile,
    snapshot as copy_phases, CopyPhases, PHASE_NAMES as COPY_PHASE_NAMES, PREFLIGHT_STEP_NAMES,
};
pub use discover::{discover, Asset, AssetFile, Role};
pub use error::IngestError;
pub use exiftool::{
    decide_exiftool_gate, exiftool_command, exiftool_gate, exiftool_missing_message,
    exiftool_present, exiftool_required_by_env, ExiftoolGate, EXIFTOOL_REQUIRED_REASON,
    EXIFTOOL_SKIP_REASON,
};
pub use export::{
    export_tree, format_manifest, parse_manifest, verify_tree, walk_sorted, write_manifest,
    DirectoryTree, ExportDest, ManifestEntry, Placed, WalkControl,
};
pub use family_export::{export_family, plan_family_export, FamilyExportPlan, FamilyExportReport};
pub use family_source::FamilySource;
pub use family_sync::{plan_family_sync, sync_family, FamilySyncPlan, FamilySyncReport};
pub use icloud::{import_icloud, plan_icloud, IcloudPlan, IcloudReport};
pub use local::{
    copy_verify_file, copy_verify_files_pipelined, pipelined_verifiers, prefetch_source,
    store_prefetched, LocalStore, PrefetchedSource, PREFETCH_MAX_BYTES,
};
pub use manifest::{
    default_manifest_path, library_id, parse_sha256sums, write_export_sha256sums,
    write_library_sha256sums, Sha256SumEntry, ALBUMEN_MANIFEST_NAME, SHA256SUMS_NAME,
};
pub use platform::{is_windows_reserved_component, platform_dirs};
pub use rclone::RcloneStore;
pub use s3::{parse_addressing, path_style_from_env, S3Config, S3Store};
pub use scan::{scan_tree, verify_scan_manifest, ScanDrift, ScanStats};
pub use scrub::{default_report_dir, resolve_manifest, scrub_library, ScrubSummary, SCRUB_SCHEMA};
pub use source::SourceRoot;
pub use store::{
    copy_verify, copy_verify_quarantine, BlobStore, IngestReport, Quarantine, StoredFile,
    VerifiedObject,
};
pub use takeout::{import_takeout, import_takeout_with, plan_takeout, TakeoutPlan, TakeoutReport};
pub use user_meta::{
    archive_meta_root, data_meta_root, merge_records, photo_shard_path, render_xmp_sidecar,
    resolve_effective_metadata, rules_shard_path, BulkRuleRecord, EffectiveDateSource,
    EffectiveMetadata, EmbeddedMetadata, FolderHint, PhotoIdentity, PhotoOverrideRecord,
    ResolveRequest, UserMetaIndex, UserMetaStore, SCHEMA_VERSION,
};

#[cfg(test)]
mod test_support {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    use super::mtime::set_mtime;

    pub struct Tmp {
        path: PathBuf,
    }

    impl Tmp {
        pub fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("albumen-test-{}-{n}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        pub fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    pub fn write_file(dir: &Path, name: &str, bytes: &[u8], mtime: SystemTime) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).expect("write fixture");
        set_mtime(&path, mtime).expect("set mtime");
        path
    }
}
