// SPDX-License-Identifier: Apache-2.0

//! Import destinations.
//!
//! A camera-roll import lands in a folder the person chose. The folder is
//! add-only: bytes are staged under a hidden partial name, checked, and
//! published without replacing an existing file. Receipts, the destination
//! list, and session records stay in Albumen's data folder.
//!
//! This follows [DESIGN_PHILOSOPHY.md](../../../DESIGN_PHILOSOPHY.md).
//! Originals stay bit-exact. File mtime is not a capture day.

mod capture;
mod compare;
mod index;
mod layout;
mod meta;
mod place;
mod receipt;
mod registry;
mod state;
mod volume;

pub use capture::{
    parse_offset, resolve_capture_day, CaptureClocks, CaptureClocksSource, CaptureResolution,
    CivilDay, ClockStamp, DateSource, UndatedReason, CAPTURE_CONFLICT_SECS,
};
pub use compare::{compare_trees, summary, CompareOptions, CompareReport};
pub use index::{rebuild_index, update_index, Fingerprint, FingerprintIndex};
pub use layout::{
    detect_layout, render_layout, render_layout_with, RecognizedLayout, DEFAULT_LAYOUT,
};
pub use meta::ExifToolClocks;
pub use place::{group_spool, place, IncomingFile, PlaceReport, PlaceRequest, PlaceResult};
pub use receipt::{cleanup_dead_partials, mark_session_dead};
pub use registry::{
    check_destination, destination_status, get_destination, list_destinations, register,
    remove_destination, DestinationStatus, ImportDestination, NewDestination,
    DEFAULT_UNDATED_FOLDER,
};
pub use volume::{FixedProbe, LiveVolumeProbe, VolumeFacts, VolumeIdentity, VolumeProbe};

use std::path::Path;

/// Failure while registering a destination or placing an original.
#[derive(Debug, thiserror::Error)]
pub enum ImportDestError {
    #[error(transparent)]
    Ingest(Box<crate::IngestError>),
    #[error("{0}")]
    Rule(String),
}

impl From<crate::IngestError> for ImportDestError {
    fn from(err: crate::IngestError) -> Self {
        Self::Ingest(Box::new(err))
    }
}

pub(crate) fn rule(message: impl Into<String>) -> ImportDestError {
    ImportDestError::Rule(message.into())
}

pub(crate) fn random_hex(nbytes: usize) -> Result<String, ImportDestError> {
    let mut buf = vec![0u8; nbytes];
    getrandom::getrandom(&mut buf).map_err(|err| rule(err.to_string()))?;
    Ok(crate::checksum::to_hex(&buf))
}

/// `data` and `dest` are the same directory, or one is inside the other.
pub(crate) fn paths_nest(data: &Path, dest: &Path) -> bool {
    data == dest || data.starts_with(dest) || dest.starts_with(data)
}
