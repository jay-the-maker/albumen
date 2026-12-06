// SPDX-License-Identifier: Apache-2.0

//! MCP library surface. The `albumen-mcp` binary is a stdio loop over this.
//!
//! Search and browse only read. Export and upload go through `copy_verify`
//! and are off unless the process asks for them. Even then they write only
//! when the process was started with `--apply` or `--execute`. There is no
//! delete tool.

mod albums;
mod dedup;
mod diag;
mod events;
pub mod faces;
pub mod gate;
mod import;
pub mod io;
pub mod library_scan;
pub mod metadata;
pub mod mount;
mod notes;
pub mod page;
mod paths;
mod people;
mod places;
mod scan_lock;
pub mod selection;
mod smart;
pub mod thumbnail;
pub mod tools;

pub use paths::{default_data_dir, remember_library, saved_data_dir, saved_library};
pub use tools::Library;
