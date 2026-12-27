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

/// Printed when a test continues without ExifTool.
pub const EXIFTOOL_SKIP_REASON: &str =
    "skipping: exiftool is not on PATH. Run scripts/install-exiftool.sh";

/// Printed when `ALBUMEN_REQUIRE_EXIFTOOL=1` and ExifTool cannot be started.
pub const EXIFTOOL_REQUIRED_REASON: &str =
    "ALBUMEN_REQUIRE_EXIFTOOL=1 and exiftool is not available. Run scripts/install-exiftool.sh";

/// Whether a test should run, skip, or fail when ExifTool is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExiftoolGate {
    /// ExifTool answered `-ver`.
    Run,
    /// ExifTool is absent and this run may continue.
    Skip,
    /// ExifTool is absent and this run must keep the coverage.
    Required,
}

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

/// `true` when the same command search uses can print a version.
///
/// The probe uses [`exiftool_command`], so a Windows machine looks for
/// `exiftool.cmd` rather than `exiftool.exe`.
pub fn exiftool_present() -> bool {
    exiftool_command()
        .arg("-ver")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// CI sets `ALBUMEN_REQUIRE_EXIFTOOL=1` so a missing ExifTool fails the run.
pub fn exiftool_required_by_env() -> bool {
    std::env::var("ALBUMEN_REQUIRE_EXIFTOOL")
        .ok()
        .is_some_and(|value| value.trim() == "1")
}

/// Choose run, skip, or fail from a presence check and the CI flag.
pub fn decide_exiftool_gate(present: bool, require: bool) -> ExiftoolGate {
    if present {
        ExiftoolGate::Run
    } else if require {
        ExiftoolGate::Required
    } else {
        ExiftoolGate::Skip
    }
}

/// Probe ExifTool once. A skip prints [`EXIFTOOL_SKIP_REASON`].
/// A required miss panics with [`EXIFTOOL_REQUIRED_REASON`].
pub fn exiftool_gate() -> ExiftoolGate {
    let gate = decide_exiftool_gate(exiftool_present(), exiftool_required_by_env());
    match gate {
        ExiftoolGate::Skip => eprintln!("{EXIFTOOL_SKIP_REASON}"),
        ExiftoolGate::Required => panic!("{EXIFTOOL_REQUIRED_REASON}"),
        ExiftoolGate::Run => {}
    }
    gate
}

/// The sentence a person sees when ExifTool cannot be started.
pub fn exiftool_missing_message(err: &std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::NotFound {
        return "exiftool is required to search metadata: program not found".to_string();
    }
    let detail = err.to_string().replace(['\n', '\r'], " ");
    format!("exiftool is required to search metadata: {detail}")
}

#[cfg(test)]
mod tests {
    use super::{
        decide_exiftool_gate, exiftool_batch_value, exiftool_command, exiftool_gate,
        exiftool_missing_message, ExiftoolGate, EXIFTOOL_BATCH_DEFAULT, EXIFTOOL_REQUIRED_REASON,
        EXIFTOOL_SKIP_REASON,
    };

    #[test]
    fn a_missing_exiftool_error_stays_readable() {
        let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "program not found");
        let message = exiftool_missing_message(&missing);
        assert_eq!(
            message,
            "exiftool is required to search metadata: program not found"
        );
        assert!(!message.contains("Os {"));
        assert!(!message.contains("os error"));
        assert!(!message.contains('\n'));
        assert!(message.split_whitespace().count() >= 5, "{message}");

        let other = std::io::Error::other("permission denied");
        let other_message = exiftool_missing_message(&other);
        assert!(other_message.starts_with("exiftool is required to search metadata: "));
        assert!(other_message.contains("permission denied"));
        assert!(!other_message.contains('\n'));
    }

    #[test]
    fn the_gate_skips_unless_coverage_is_required() {
        assert_eq!(decide_exiftool_gate(true, false), ExiftoolGate::Run);
        assert_eq!(decide_exiftool_gate(true, true), ExiftoolGate::Run);
        assert_eq!(decide_exiftool_gate(false, false), ExiftoolGate::Skip);
        assert_eq!(decide_exiftool_gate(false, true), ExiftoolGate::Required);
        assert!(EXIFTOOL_SKIP_REASON.contains("scripts/install-exiftool.sh"));
        assert!(EXIFTOOL_REQUIRED_REASON.contains("ALBUMEN_REQUIRE_EXIFTOOL=1"));
    }

    #[test]
    fn exiftool_batch_keeps_a_positive_override() {
        assert_eq!(exiftool_batch_value(None), EXIFTOOL_BATCH_DEFAULT);
        assert_eq!(exiftool_batch_value(Some("0")), EXIFTOOL_BATCH_DEFAULT);
        assert_eq!(exiftool_batch_value(Some("nope")), EXIFTOOL_BATCH_DEFAULT);
        assert_eq!(exiftool_batch_value(Some("8")), 8);
    }

    #[test]
    fn exiftool_command_reports_a_version() {
        if !matches!(exiftool_gate(), ExiftoolGate::Run) {
            return;
        }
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
