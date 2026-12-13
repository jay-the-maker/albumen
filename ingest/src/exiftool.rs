// SPDX-License-Identifier: Apache-2.0

//! Launch the pinned ExifTool.
//!
//! `scripts/install-exiftool.sh` puts Image-ExifTool 13.59 on `PATH`. On
//! Windows that directory holds the Perl script plus `exiftool.cmd`, which
//! runs the script with `perl`. Rust resolves a bare program name only as
//! `name.exe`, so `Command::new("exiftool")` does not see `exiftool.cmd` and
//! returns "program not found". Asking for `exiftool.cmd` is the lookup that
//! finds the launcher. Rust then runs it through `cmd.exe`.

use std::process::Command;

/// Files one ExifTool process reads when `ALBUMEN_EXIFTOOL_BATCH` is unset.
pub const EXIFTOOL_BATCH_DEFAULT: usize = 64;

/// Files per ExifTool process. `ALBUMEN_EXIFTOOL_BATCH` overrides [`EXIFTOOL_BATCH_DEFAULT`].
pub fn exiftool_batch() -> usize {
    match std::env::var("ALBUMEN_EXIFTOOL_BATCH") {
        Ok(text) => exiftool_batch_value(Some(&text)),
        Err(_) => exiftool_batch_value(None),
    }
}

pub(crate) fn exiftool_batch_value(raw: Option<&str>) -> usize {
    raw.and_then(|text| text.parse::<usize>().ok())
        .filter(|value| *value >= 1)
        .unwrap_or(EXIFTOOL_BATCH_DEFAULT)
}

/// A `Command` that starts the pinned ExifTool and has no arguments yet.
pub fn exiftool_command() -> Command {
    #[cfg(windows)]
    {
        Command::new("exiftool.cmd")
    }
    #[cfg(not(windows))]
    {
        Command::new("exiftool")
    }
}

#[cfg(test)]
mod tests {
    use super::{exiftool_batch_value, exiftool_command, EXIFTOOL_BATCH_DEFAULT};

    #[test]
    fn exiftool_batch_keeps_a_positive_override() {
        assert_eq!(exiftool_batch_value(None), EXIFTOOL_BATCH_DEFAULT);
        assert_eq!(exiftool_batch_value(Some("0")), EXIFTOOL_BATCH_DEFAULT);
        assert_eq!(exiftool_batch_value(Some("nope")), EXIFTOOL_BATCH_DEFAULT);
        assert_eq!(exiftool_batch_value(Some("8")), 8);
    }

    #[test]
    fn exiftool_command_reports_a_version() {
        let output = exiftool_command()
            .arg("-ver")
            .output()
            .expect("spawn exiftool");
        assert!(
            output.status.success(),
            "exiftool -ver failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let version = String::from_utf8_lossy(&output.stdout);
        assert!(
            !version.trim().is_empty(),
            "exiftool -ver printed no version"
        );
    }
}
