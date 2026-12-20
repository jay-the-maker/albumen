// SPDX-License-Identifier: Apache-2.0

//! GNU `sha256sum` manifests for a library.
//!
//! Each line is the 64-character lowercase hex digest, two spaces, and the
//! relative path with `/` separators. Paths are sorted. A name that contains
//! a backslash or a newline is escaped the way GNU coreutils writes it, and
//! the line is prefixed with `\`. The library is opened through
//! [`crate::source::SourceRoot`] and hashed one file at a time. The manifest
//! is written outside that library.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::checksum::{sha256_reader, sha256_slice, to_hex};
use crate::dest;
use crate::error::IngestError;
use crate::export::{check_relative, ManifestEntry};
use crate::source::SourceRoot;

/// Generated checksum list written beside an export and by `albumen manifest`.
pub const SHA256SUMS_NAME: &str = "SHA256SUMS";
/// Albumen export manifest kept for `verify-manifest`.
pub const ALBUMEN_MANIFEST_NAME: &str = "ALBUMEN-MANIFEST.txt";

/// One parsed GNU `sha256sum` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sha256SumEntry {
    pub sha256: String,
    pub relative_path: String,
}

/// Stable directory name for a library: SHA-256 of its canonical path.
pub fn library_id(library: &Path) -> String {
    let canonical = library
        .canonicalize()
        .unwrap_or_else(|_| library.to_path_buf());
    to_hex(&sha256_slice(canonical.to_string_lossy().as_bytes()))
}

/// Default `albumen manifest` output: `<data>/manifests/<library-id>.sha256`.
pub fn default_manifest_path(data_dir: &Path, library: &Path) -> PathBuf {
    data_dir
        .join("manifests")
        .join(format!("{}.sha256", library_id(library)))
}

/// True for generated files that sit at a library or export root.
pub fn is_generated_root_file(relative: &str) -> bool {
    relative == SHA256SUMS_NAME || relative == ALBUMEN_MANIFEST_NAME
}

/// Format one GNU `sha256sum` line, including the trailing newline.
pub fn format_sha256sums_line(sha256: &str, relative_path: &str) -> String {
    let mut out = String::new();
    let escaped = needs_escape(relative_path);
    if escaped {
        out.push('\\');
    }
    out.push_str(sha256);
    out.push_str("  ");
    if escaped {
        push_escaped(&mut out, relative_path);
    } else {
        out.push_str(relative_path);
    }
    out.push('\n');
    out
}

/// Parse a GNU `sha256sum` manifest. Blank lines are skipped.
pub fn parse_sha256sums(text: &str) -> Result<Vec<Sha256SumEntry>, IngestError> {
    let mut entries = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        entries.push(parse_sha256sums_line(index + 1, line)?);
    }
    Ok(entries)
}

/// Parse one GNU `sha256sum` line.
pub fn parse_sha256sums_line(
    line_number: usize,
    line: &str,
) -> Result<Sha256SumEntry, IngestError> {
    let (escaped, rest) = if let Some(rest) = line.strip_prefix('\\') {
        (true, rest)
    } else {
        (false, line)
    };
    if rest.len() < 66 {
        return Err(parse_error(line_number, line));
    }
    let sha = &rest[..64];
    let sep = &rest[64..66];
    if !(sha.len() == 64 && sha.chars().all(|ch| ch.is_ascii_hexdigit())) {
        return Err(parse_error(line_number, line));
    }
    if sep != "  " && sep != " *" {
        return Err(parse_error(line_number, line));
    }
    let raw_path = &rest[66..];
    let relative = if escaped {
        unescape_path(raw_path).ok_or_else(|| parse_error(line_number, line))?
    } else {
        raw_path.to_string()
    };
    check_relative(&relative).map_err(|_| parse_error(line_number, line))?;
    Ok(Sha256SumEntry {
        sha256: sha.to_ascii_lowercase(),
        relative_path: relative,
    })
}

/// Hash every file in `source` and write a GNU `SHA256SUMS` at `out`.
///
/// `out` is refused when it resolves inside `source`. Files are visited in
/// relative-path order and hashed one at a time.
pub fn write_library_sha256sums(source: &SourceRoot, out: &Path) -> Result<u64, IngestError> {
    source.refuse_destination(out)?;
    write_sha256sums_streaming(out, |writer| {
        let mut count = 0u64;
        let mut walk_error = None;
        source.walk(
            None,
            &mut |relative| match hash_relative(source, relative) {
                Ok((sha256, _)) => {
                    let line = format_sha256sums_line(&sha256, relative);
                    if let Err(err) = writer.write_all(line.as_bytes()) {
                        walk_error = Some(IngestError::io(out, err));
                        return false;
                    }
                    count += 1;
                    true
                }
                Err(err) => {
                    walk_error = Some(err);
                    false
                }
            },
        )?;
        if let Some(err) = walk_error {
            return Err(err);
        }
        Ok(count)
    })
}

/// Write `SHA256SUMS` for export entries, skipping generated root files.
pub fn write_export_sha256sums(path: &Path, entries: &[ManifestEntry]) -> Result<(), IngestError> {
    let mut ordered: Vec<&ManifestEntry> = entries
        .iter()
        .filter(|entry| !is_generated_root_file(&entry.relative_path))
        .collect();
    ordered.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    write_sha256sums_streaming(path, |writer| {
        for entry in &ordered {
            let line = format_sha256sums_line(&entry.sha256, &entry.relative_path);
            writer
                .write_all(line.as_bytes())
                .map_err(|err| IngestError::io(path, err))?;
        }
        Ok(())
    })?;
    Ok(())
}

/// Hash one relative path through the read-only source root.
pub fn hash_relative(source: &SourceRoot, relative: &str) -> Result<(String, u64), IngestError> {
    check_relative(relative)?;
    let path = source.canonical().join(relative_to_path(relative));
    let file = source.open_read(&path)?;
    let len = file
        .metadata()
        .map_err(|err| IngestError::io(&path, err))?
        .len();
    let hash = sha256_reader(file, &path)?;
    Ok((to_hex(&hash), len))
}

pub(crate) fn relative_to_path(relative: &str) -> PathBuf {
    relative.split('/').collect()
}

fn write_sha256sums_streaming<T>(
    path: &Path,
    write_body: impl FnOnce(&mut File) -> Result<T, IngestError>,
) -> Result<T, IngestError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    dest::create_dir_all(parent)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(
        ".albumen-sha256sums-{}-{nanos}.tmp",
        std::process::id()
    ));
    let write_result = (|| {
        let mut file = dest::create_file(&tmp)?;
        let value = write_body(&mut file)?;
        file.sync_all().map_err(|err| IngestError::io(&tmp, err))?;
        drop(file);
        if path.is_file() {
            let previous = std::fs::read(path).map_err(|err| IngestError::io(path, err))?;
            let next = std::fs::read(&tmp).map_err(|err| IngestError::io(&tmp, err))?;
            if previous == next {
                dest::remove_file_best_effort(&tmp);
                return Ok(value);
            }
        }
        dest::rename(&tmp, path)?;
        dest::sync_dir(parent)?;
        Ok(value)
    })();
    if write_result.is_err() {
        dest::remove_file_best_effort(&tmp);
    }
    write_result
}

fn needs_escape(path: &str) -> bool {
    path.starts_with('\\') || path.contains('\\') || path.contains('\n') || path.contains('\r')
}

fn push_escaped(out: &mut String, path: &str) {
    for ch in path.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
}

fn unescape_path(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next()? {
            '\\' => out.push('\\'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            _ => return None,
        }
    }
    Some(out)
}

fn parse_error(line_number: usize, line: &str) -> IngestError {
    IngestError::ManifestParse {
        line_number,
        line: line.to_string(),
    }
}

/// Stream GNU `sha256sum` lines from `path` without loading the whole file.
pub struct Sha256SumsReader {
    lines: std::io::Lines<BufReader<File>>,
    line_number: usize,
    path: PathBuf,
    previous: Option<String>,
}

impl Sha256SumsReader {
    pub fn open(path: &Path) -> Result<Self, IngestError> {
        let file = File::open(path).map_err(|err| IngestError::io(path, err))?;
        Ok(Self {
            lines: BufReader::new(file).lines(),
            line_number: 0,
            path: path.to_path_buf(),
            previous: None,
        })
    }

    pub fn next_entry(&mut self) -> Result<Option<Sha256SumEntry>, IngestError> {
        loop {
            let Some(line) = self.lines.next() else {
                return Ok(None);
            };
            self.line_number += 1;
            let line = line.map_err(|err| IngestError::io(&self.path, err))?;
            if line.is_empty() {
                continue;
            }
            let entry = parse_sha256sums_line(self.line_number, &line)?;
            if let Some(previous) = &self.previous {
                if entry.relative_path.as_str() <= previous.as_str() {
                    return Err(IngestError::store(
                        "manifest",
                        self.path.display().to_string(),
                        format!(
                            "SHA256SUMS paths must be unique and sorted; {} follows {}",
                            entry.relative_path, previous
                        ),
                    ));
                }
            }
            self.previous = Some(entry.relative_path.clone());
            return Ok(Some(entry));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{write_file, Tmp};
    use std::fs;
    use std::time::Duration;

    fn mtime() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_600_000_000)
    }

    #[test]
    fn gnu_line_uses_two_spaces_and_slash_paths() {
        let line = format_sha256sums_line(&"ab".repeat(32), "2024/2024-06-01/IMG 0001.jpg");
        assert_eq!(
            line,
            format!("{}  2024/2024-06-01/IMG 0001.jpg\n", "ab".repeat(32))
        );
        let parsed = parse_sha256sums_line(1, line.trim_end()).unwrap();
        assert_eq!(parsed.relative_path, "2024/2024-06-01/IMG 0001.jpg");
    }

    #[test]
    fn gnu_escape_round_trip_for_backslash_and_newline() {
        let path = "odd\\name\nfile.jpg";
        let line = format_sha256sums_line(&"cd".repeat(32), path);
        assert!(line.starts_with('\\'), "{line}");
        assert!(line.contains("\\\\"), "{line}");
        assert!(line.contains("\\n"), "{line}");
        assert!(line.contains("odd\\\\name\\nfile.jpg"), "{line}");
        let parsed = parse_sha256sums_line(1, line.trim_end());
        assert!(
            parsed.is_err(),
            "library names stay free of backslash and newline"
        );
    }

    #[test]
    fn library_manifest_is_sorted_and_refuses_an_output_inside_the_library() {
        let tmp = Tmp::new();
        let library = tmp.path().join("library");
        fs::create_dir_all(library.join("2024").join("2024-06-01")).unwrap();
        write_file(
            &library.join("2024").join("2024-06-01"),
            "IMG 0001.jpg",
            b"jpeg-bytes",
            mtime(),
        );
        write_file(&library, "note with spaces.txt", b"note", mtime());
        let source = SourceRoot::open(&library).unwrap();
        let inside = library.join("SHA256SUMS");
        let err = write_library_sha256sums(&source, &inside).unwrap_err();
        assert!(matches!(err, IngestError::DestinationInsideSource { .. }));
        assert!(!inside.exists());

        let out = tmp.path().join("out.sha256");
        let count = write_library_sha256sums(&source, &out).unwrap();
        assert_eq!(count, 2);
        let text = fs::read_to_string(&out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].ends_with("  2024/2024-06-01/IMG 0001.jpg"),
            "{text}"
        );
        assert!(lines[1].ends_with("  note with spaces.txt"), "{text}");
        parse_sha256sums(&text).unwrap();
    }
}
