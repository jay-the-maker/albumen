// SPDX-License-Identifier: Apache-2.0

//! JSON files in Albumen's data folder.
//!
//! A partial name here uses `.writing-`, which is not an import partial.
//! Import partials live only in a destination folder.

use std::io::Write;
use std::path::Path;

use super::{rule, ImportDestError};
use crate::dest;

pub(crate) fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, ImportDestError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(crate::IngestError::io(path, err).into()),
    }
}

/// Write `bytes` to `path` by a new file in the same directory, then rename.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), ImportDestError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let Some(parent) = parent else {
        return Err(rule("a state file needs a directory"));
    };
    dest::create_dir_all(parent)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state");
    let partial = parent.join(format!(".{name}.writing-{}", super::random_hex(8)?));
    let write_result = (|| -> Result<(), ImportDestError> {
        let mut handle = dest::create_file(&partial)?;
        handle
            .write_all(bytes)
            .map_err(|err| crate::IngestError::io(&partial, err))?;
        handle
            .sync_all()
            .map_err(|err| crate::IngestError::io(&partial, err))?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = dest::remove_file(&partial);
        return Err(err);
    }
    if let Err(err) = dest::rename(&partial, path) {
        let _ = dest::remove_file(&partial);
        return Err(err.into());
    }
    dest::sync_dir(parent)?;
    Ok(())
}
