// SPDX-License-Identifier: Apache-2.0

//! Layout templates and a read-only look at an existing tree.
//!
//! `{member}` and `{device}` are optional. When a value is omitted, that
//! segment is left out and the day folder is shared. Detection only reads
//! directory names.

use std::fs;
use std::path::{Path, PathBuf};

use super::capture::CivilDay;
use super::{rule, ImportDestError};
use crate::discover::check_filename;

/// Default dated layout for a new destination. No type subfolder.
pub const DEFAULT_LAYOUT: &str = "{YYYY}/{YYYY-MM-DD}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Year,
    Month,
    Day,
    Date,
    DateCompact,
    Member,
    Device,
    Category,
}

impl Token {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "YYYY" => Self::Year,
            "MM" => Self::Month,
            "DD" => Self::Day,
            "YYYY-MM-DD" => Self::Date,
            "YYYYMMDD" => Self::DateCompact,
            "member" => Self::Member,
            "device" => Self::Device,
            "category" => Self::Category,
            _ => return None,
        })
    }

    fn optional(self) -> bool {
        matches!(self, Self::Member | Self::Device)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Literal(String),
    Token(Token),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Segment {
    pieces: Vec<Piece>,
}

/// A layout that has already been checked for empty segments and `..`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutTemplate {
    segments: Vec<Segment>,
}

impl LayoutTemplate {
    pub fn parse(template: &str) -> Result<Self, ImportDestError> {
        if template.is_empty() {
            return Err(rule("a layout template is not empty"));
        }
        if template.contains('\0') || template.contains('\\') {
            return Err(rule("a layout template uses '/' between segments"));
        }
        let mut segments = Vec::new();
        for raw in template.split('/') {
            if raw.is_empty() || raw == "." || raw == ".." {
                return Err(rule(format!(
                    "layout template {template} has an empty or parent segment"
                )));
            }
            let pieces = parse_segment(raw)?;
            if pieces.is_empty() {
                return Err(rule("a layout segment is not empty"));
            }
            let optional_token =
                pieces.len() == 1 && matches!(&pieces[0], Piece::Token(token) if token.optional());
            let has_optional = pieces
                .iter()
                .any(|piece| matches!(piece, Piece::Token(token) if token.optional()));
            if has_optional && !optional_token {
                return Err(rule(
                    "{member} and {device} each stand as their own segment",
                ));
            }
            for piece in &pieces {
                if let Piece::Literal(text) = piece {
                    check_filename(text)?;
                }
            }
            segments.push(Segment { pieces });
        }
        if segments.is_empty() {
            return Err(rule("a layout template is not empty"));
        }
        Ok(Self { segments })
    }
}

fn parse_segment(raw: &str) -> Result<Vec<Piece>, ImportDestError> {
    let mut pieces = Vec::new();
    let mut rest = raw;
    while !rest.is_empty() {
        if let Some(start) = rest.find('{') {
            if start > 0 {
                pieces.push(Piece::Literal(rest[..start].to_string()));
            }
            let after = &rest[start + 1..];
            let Some(end) = after.find('}') else {
                return Err(rule(format!("layout token in {raw} is missing '}}'")));
            };
            let name = &after[..end];
            if name.is_empty() || name.contains('{') {
                return Err(rule(format!("unknown layout token {{{name}}}")));
            }
            let Some(token) = Token::parse(name) else {
                return Err(rule(format!("unknown layout token {{{name}}}")));
            };
            pieces.push(Piece::Token(token));
            rest = &after[end + 1..];
        } else {
            if rest.contains('}') {
                return Err(rule(format!("layout segment {raw} has a stray brace")));
            }
            pieces.push(Piece::Literal(rest.to_string()));
            break;
        }
    }
    Ok(pieces)
}

/// Render `template` for one capture day.
///
/// An omitted `{member}` or `{device}` segment is dropped, so the day folder
/// is shared.
pub fn render_layout(
    template: &str,
    day: CivilDay,
    member: Option<&str>,
    device: Option<&str>,
) -> Result<PathBuf, ImportDestError> {
    render_layout_with(template, day, member, device, None)
}

/// [`render_layout`] plus a `{category}` value such as `Photo` or `Video`.
pub fn render_layout_with(
    template: &str,
    day: CivilDay,
    member: Option<&str>,
    device: Option<&str>,
    category: Option<&str>,
) -> Result<PathBuf, ImportDestError> {
    let parsed = LayoutTemplate::parse(template)?;
    let mut path = PathBuf::new();
    for segment in parsed.segments {
        let Some(rendered) = render_segment(&segment, day, member, device, category)? else {
            continue;
        };
        if rendered.is_empty() || rendered == "." || rendered == ".." || rendered.contains('/') {
            return Err(rule(format!("refusing layout segment {rendered}")));
        }
        check_filename(&rendered)?;
        path.push(rendered);
    }
    if path.as_os_str().is_empty() {
        return Err(rule("the layout rendered an empty path"));
    }
    Ok(path)
}

fn render_segment(
    segment: &Segment,
    day: CivilDay,
    member: Option<&str>,
    device: Option<&str>,
    category: Option<&str>,
) -> Result<Option<String>, ImportDestError> {
    if segment.pieces.len() == 1 {
        if let Piece::Token(token) = segment.pieces[0] {
            if token.optional() {
                let value = match token {
                    Token::Member => member,
                    Token::Device => device,
                    _ => None,
                };
                let Some(value) = value.map(str::trim).filter(|text| !text.is_empty()) else {
                    return Ok(None);
                };
                check_token_value(value)?;
                return Ok(Some(value.to_string()));
            }
        }
    }
    let mut out = String::new();
    for piece in &segment.pieces {
        match piece {
            Piece::Literal(text) => out.push_str(text),
            Piece::Token(Token::Year) => {
                out.push_str(&crate::day_layout::year_name(day.year as i64))
            }
            Piece::Token(Token::Month) => out.push_str(&format!("{:02}", day.month)),
            Piece::Token(Token::Day) => out.push_str(&format!("{:02}", day.day)),
            Piece::Token(Token::Date) => out.push_str(&crate::day_layout::date_name(
                day.year as i64,
                day.month,
                day.day,
            )),
            Piece::Token(Token::DateCompact) => {
                out.push_str(&format!("{:04}{:02}{:02}", day.year, day.month, day.day));
            }
            Piece::Token(Token::Member | Token::Device) => {
                return Err(rule(
                    "{member} and {device} each stand as their own segment",
                ));
            }
            Piece::Token(Token::Category) => {
                let Some(value) = category.map(str::trim).filter(|text| !text.is_empty()) else {
                    return Err(rule("{category} needs a category"));
                };
                check_token_value(value)?;
                out.push_str(value);
            }
        }
    }
    Ok(Some(out))
}

fn check_token_value(value: &str) -> Result<(), ImportDestError> {
    check_filename(value)?;
    if crate::platform::is_windows_reserved_component(value) {
        return Err(rule(format!("refusing reserved layout value {value}")));
    }
    if value.starts_with('.') || value.contains("albumen-partial") {
        return Err(rule(format!(
            "refusing layout value {value}: it is a hidden name"
        )));
    }
    Ok(())
}

/// A dated tree this reader recognized. Detection does not create directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecognizedLayout {
    /// `{YYYY}/{YYYY-MM-DD}`.
    YearDay,
    /// `{YYYY}/{YYYYMMDD}` with a `Photo`, `Video`, `Audio`, or `Other` folder.
    ChronoFrame,
}

impl RecognizedLayout {
    pub fn template(self) -> &'static str {
        match self {
            Self::YearDay => DEFAULT_LAYOUT,
            Self::ChronoFrame => "{YYYY}/{YYYYMMDD}/{category}",
        }
    }
}

/// Read directory names under `root` and report a layout they match.
///
/// The walk uses `symlink_metadata` and does not follow a symlink. It does
/// not create, rename, or remove anything.
pub fn detect_layout(root: &Path) -> Result<Option<RecognizedLayout>, ImportDestError> {
    let meta = fs::symlink_metadata(root).map_err(|err| crate::IngestError::io(root, err))?;
    if !meta.is_dir() {
        return Err(rule(format!(
            "layout detection reads a directory, and {} is not one",
            root.display()
        )));
    }
    let mut year_day = 0u64;
    let mut chrono = 0u64;
    for entry in fs::read_dir(root).map_err(|err| crate::IngestError::io(root, err))? {
        let entry = entry.map_err(|err| crate::IngestError::io(root, err))?;
        let Some(year_name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !is_year(&year_name) {
            continue;
        }
        let year_path = entry.path();
        if !is_real_dir(&year_path) {
            continue;
        }
        let children =
            fs::read_dir(&year_path).map_err(|err| crate::IngestError::io(&year_path, err))?;
        for child in children {
            let child = child.map_err(|err| crate::IngestError::io(&year_path, err))?;
            let Some(child_name) = child.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let child_path = child.path();
            if !is_real_dir(&child_path) {
                continue;
            }
            if is_iso_day(&year_name, &child_name) {
                year_day += 1;
            } else if is_compact_day(&year_name, &child_name) && has_type_folder(&child_path)? {
                chrono += 1;
            }
        }
    }
    Ok(choose(year_day, chrono))
}

fn choose(year_day: u64, chrono: u64) -> Option<RecognizedLayout> {
    if year_day == 0 && chrono == 0 {
        None
    } else if year_day >= chrono {
        Some(RecognizedLayout::YearDay)
    } else {
        Some(RecognizedLayout::ChronoFrame)
    }
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
}

fn is_year(name: &str) -> bool {
    name.len() == 4 && name.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_iso_day(year: &str, name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 10
        && name.starts_with(year)
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[5..7].iter().all(|byte| byte.is_ascii_digit())
        && bytes[8..10].iter().all(|byte| byte.is_ascii_digit())
}

fn is_compact_day(year: &str, name: &str) -> bool {
    name.len() == 8 && name.starts_with(year) && name.bytes().all(|byte| byte.is_ascii_digit())
}

fn has_type_folder(path: &Path) -> Result<bool, ImportDestError> {
    const TYPES: &[&str] = &["Photo", "Video", "Audio", "Other"];
    for name in TYPES {
        if is_real_dir(&path.join(name)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A relative folder inside a destination, such as `unsorted`.
pub fn check_relative_folder(text: &str) -> Result<(), ImportDestError> {
    if text.is_empty() || text.starts_with('/') || text.starts_with('\\') {
        return Err(rule(
            "the undated folder is a relative path inside the destination",
        ));
    }
    if Path::new(text).is_absolute() {
        return Err(rule(
            "the undated folder is a relative path inside the destination",
        ));
    }
    let mut any = false;
    for part in text.split(['/', '\\']) {
        if part.is_empty() || part == "." || part == ".." {
            return Err(rule(format!(
                "the undated folder {text} has an empty or parent segment"
            )));
        }
        check_filename(part)?;
        any = true;
    }
    if !any {
        return Err(rule("the undated folder is not empty"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Tmp;
    use std::collections::BTreeMap;

    fn day() -> CivilDay {
        CivilDay::new(2020, 5, 20)
    }

    fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let entries = fs::read_dir(dir).unwrap();
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if meta.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(rel, fs::read(&path).unwrap_or_default());
            }
        }
    }

    #[test]
    fn renders_the_default_and_optional_segments() {
        let rendered = render_layout(DEFAULT_LAYOUT, day(), None, None).unwrap();
        assert_eq!(rendered, PathBuf::from("2020/2020-05-20"));
        let shared =
            render_layout("{YYYY}/{YYYY-MM-DD}/{member}/{device}", day(), None, None).unwrap();
        assert_eq!(shared, PathBuf::from("2020/2020-05-20"));
        let named = render_layout(
            "{YYYY}/{YYYY-MM-DD}/{member}/{device}",
            day(),
            Some("ada"),
            Some("phone"),
        )
        .unwrap();
        assert_eq!(named, PathBuf::from("2020/2020-05-20/ada/phone"));
        let compact = render_layout("{YYYY}/{MM}/{DD}", day(), None, None).unwrap();
        assert_eq!(compact, PathBuf::from("2020/05/20"));
        let digits = render_layout("{YYYY}/{YYYYMMDD}", day(), None, None).unwrap();
        assert_eq!(digits, PathBuf::from("2020/20200520"));
    }

    #[test]
    fn rejects_traversal_and_unknown_tokens() {
        assert!(render_layout("../{YYYY}", day(), None, None).is_err());
        assert!(render_layout("{YYYY}/../{MM}", day(), None, None).is_err());
        assert!(render_layout("{YYYY}//{MM}", day(), None, None).is_err());
        assert!(render_layout("{nope}", day(), None, None).is_err());
        assert!(render_layout("{YYYY}/{member}-x", day(), Some("ada"), None).is_err());
        assert!(render_layout("{YYYY}/{member}", day(), Some("../ada"), None).is_err());
        assert!(render_layout("{YYYY}/{member}", day(), Some("CON"), None).is_err());
        assert!(render_layout("{YYYY}/{device}", day(), None, Some("COM1")).is_err());
        assert!(render_layout("{YYYY}/{device}", day(), None, Some("..\\phone")).is_err());
        assert!(render_layout("", day(), None, None).is_err());
    }

    #[test]
    fn detects_year_day_and_chronoframe_without_writing() {
        let tmp = Tmp::new();
        let year_day = tmp.path().join("year-day");
        fs::create_dir_all(year_day.join("2020/2020-05-20")).unwrap();
        fs::write(year_day.join("2020/2020-05-20/IMG_0001.JPG"), b"still").unwrap();
        let before = snapshot(&year_day);
        assert_eq!(
            detect_layout(&year_day).unwrap(),
            Some(RecognizedLayout::YearDay)
        );
        assert_eq!(snapshot(&year_day), before);

        let chrono = tmp.path().join("chrono");
        for kind in ["Photo", "Video", "Audio", "Other"] {
            fs::create_dir_all(chrono.join("2024/20240102").join(kind)).unwrap();
        }
        fs::write(chrono.join("2024/20240102/Photo/a.jpg"), b"a").unwrap();
        fs::write(chrono.join("2024/20240102/Video/b.mov"), b"b").unwrap();
        let before = snapshot(&chrono);
        let found = detect_layout(&chrono).unwrap();
        assert_eq!(found, Some(RecognizedLayout::ChronoFrame));
        assert_eq!(found.unwrap().template(), "{YYYY}/{YYYYMMDD}/{category}");
        assert_eq!(snapshot(&chrono), before);

        let empty = tmp.path().join("empty");
        fs::create_dir(&empty).unwrap();
        assert_eq!(detect_layout(&empty).unwrap(), None);
    }
}
