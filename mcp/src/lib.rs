// SPDX-License-Identifier: Apache-2.0

//! MCP library surface. The `albumen-mcp` binary is a stdio loop over this.
//!
//! Search and browse only read. Library views read the data folder. Export
//! and upload go through `copy_verify` and are off unless the process asks
//! for them. Organizing writes are off unless `--enable-organize` is set.
//! Even then they write only when the process was started with `--apply` or
//! `--execute`, and only in the data folder. There is no delete tool.

mod albums;
pub mod annotations;
pub mod archive_cli;
pub mod browser;
mod dedup;
mod diag;
mod events;
pub mod faces;
pub mod fingerprint;
pub mod gate;
pub mod geo;
pub mod grid_previews;
mod import;
pub mod io;
pub mod lan;
pub mod library_file;
mod library_organize;
pub mod library_scan;
pub mod library_watch;
pub mod media_kind;
pub mod metadata;
pub mod mount;
mod notes;
pub mod organize;
pub mod page;
pub mod paths;
mod people;
mod places;
pub mod places_view;
pub mod roles;
mod scan_lock;
pub mod scrub;
pub mod selection;
pub mod semantic;
pub mod sidecars;
mod smart;
pub mod thumbnail;
pub mod tools;
pub mod transcription_engine;
pub mod transcripts;
mod vision_album;

pub use tools::Library;
