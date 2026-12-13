// SPDX-License-Identifier: Apache-2.0

//! Capture day for an import destination.
//!
//! The folder date is the civil date in EXIF `DateTimeOriginal`. `CreateDate`
//! is used when `DateTimeOriginal` is missing. The civil date is not shifted
//! into UTC. File mtime and birth time are not inputs.
//!
//! Two clocks more than [`CAPTURE_CONFLICT_SECS`] apart that fall on different
//! civil days are a midnight conflict. That gap is the same 120 second rule
//! `albumen-mcp` uses when EXIF and a sidecar disagree.

use super::rule;
use super::ImportDestError;

/// Seconds of disagreement that still count as one capture instant.
pub const CAPTURE_CONFLICT_SECS: i64 = 120;

const EARLIEST_YEAR: i32 = 1990;

/// A calendar day, `YYYY-MM-DD`, with no timezone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilDay {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl CivilDay {
    pub fn new(year: i32, month: u32, day: u32) -> Self {
        Self { year, month, day }
    }

    /// Today's date in UTC. The one-day future slack covers a local evening.
    pub fn today_utc() -> Self {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        let (year, month, day, _, _, _) = civil_from_unix(secs);
        Self { year, month, day }
    }

    pub fn format(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    fn ord(self) -> Option<i64> {
        unix_from_parts(self.year, self.month, self.day, 0, 0, 0)
            .map(|secs| secs.div_euclid(86_400))
    }
}

impl std::fmt::Display for CivilDay {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.format())
    }
}

/// One clock reading from a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockStamp {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Seconds east of UTC, when the file records an offset.
    pub offset_seconds: Option<i32>,
    /// The numbers are a UTC instant. QuickTime stores video time this way.
    pub utc: bool,
}

impl ClockStamp {
    pub fn civil(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Self {
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
            offset_seconds: None,
            utc: false,
        }
    }

    pub fn at_utc(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Self {
        Self {
            utc: true,
            ..Self::civil(year, month, day, hour, minute, second)
        }
    }

    pub fn with_offset(mut self, offset_seconds: i32) -> Self {
        self.offset_seconds = Some(offset_seconds);
        self
    }

    pub fn civil_day(&self) -> CivilDay {
        CivilDay::new(self.year, self.month, self.day)
    }

    pub fn calendar_ok(&self) -> bool {
        self.hour <= 23
            && self.minute <= 59
            && self.second <= 60
            && days_in_month(self.year, self.month) >= self.day
            && self.day >= 1
    }
}

/// Clocks read from one file. Mtime is intentionally absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureClocks {
    pub date_time_original: Option<ClockStamp>,
    pub create_date: Option<ClockStamp>,
    pub video: bool,
}

impl CaptureClocks {
    pub fn empty() -> Self {
        Self {
            date_time_original: None,
            create_date: None,
            video: false,
        }
    }
}

/// Something that can read capture clocks. Tests pass a closure.
pub trait CaptureClocksSource {
    fn clocks(&self, path: &std::path::Path) -> Result<CaptureClocks, ImportDestError>;
}

impl<F> CaptureClocksSource for F
where
    F: Fn(&std::path::Path) -> Result<CaptureClocks, ImportDestError>,
{
    fn clocks(&self, path: &std::path::Path) -> Result<CaptureClocks, ImportDestError> {
        self(path)
    }
}

/// Which trustworthy clock supplied the folder date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateSource {
    DateTimeOriginal,
    CreateDate,
    /// A UTC video time converted with the destination's offset.
    UtcTimezone,
}

impl DateSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DateTimeOriginal => "date_time_original",
            Self::CreateDate => "create_date",
            Self::UtcTimezone => "utc_timezone",
        }
    }
}

/// Why a file goes to the undated folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndatedReason {
    Missing,
    Implausible,
    MidnightConflict,
    UtcOnly,
}

impl UndatedReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Implausible => "implausible",
            Self::MidnightConflict => "midnight_conflict",
            Self::UtcOnly => "utc_only",
        }
    }
}

/// The day used for the layout, or a reason to use the undated folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureResolution {
    Day { day: CivilDay, source: DateSource },
    Undated { reason: UndatedReason },
}

/// Resolve the capture day.
///
/// `today` is the date "more than one day in the future" is measured from.
/// `dest_offset_seconds` is the destination's opt-in offset for a video that
/// has only a UTC timestamp. `None` leaves that video undated.
pub fn resolve_capture_day(
    clocks: &CaptureClocks,
    today: CivilDay,
    dest_offset_seconds: Option<i32>,
) -> CaptureResolution {
    if let Some(original) = &clocks.date_time_original {
        if !plausible(original, today) {
            return CaptureResolution::Undated {
                reason: UndatedReason::Implausible,
            };
        }
        if let Some(created) = &clocks.create_date {
            if plausible(created, today) && midnight_conflict(original, created) {
                return CaptureResolution::Undated {
                    reason: UndatedReason::MidnightConflict,
                };
            }
        }
        return CaptureResolution::Day {
            day: original.civil_day(),
            source: DateSource::DateTimeOriginal,
        };
    }
    let Some(created) = &clocks.create_date else {
        return CaptureResolution::Undated {
            reason: UndatedReason::Missing,
        };
    };
    if !plausible(created, today) {
        return CaptureResolution::Undated {
            reason: UndatedReason::Implausible,
        };
    }
    if clocks.video && created.utc {
        let Some(offset) = dest_offset_seconds else {
            return CaptureResolution::Undated {
                reason: UndatedReason::UtcOnly,
            };
        };
        let Some(shifted) = shift_utc(created, offset) else {
            return CaptureResolution::Undated {
                reason: UndatedReason::Implausible,
            };
        };
        if !plausible_day(shifted, today) {
            return CaptureResolution::Undated {
                reason: UndatedReason::Implausible,
            };
        }
        return CaptureResolution::Day {
            day: shifted,
            source: DateSource::UtcTimezone,
        };
    }
    CaptureResolution::Day {
        day: created.civil_day(),
        source: DateSource::CreateDate,
    }
}

fn plausible(stamp: &ClockStamp, today: CivilDay) -> bool {
    stamp.calendar_ok() && plausible_day(stamp.civil_day(), today)
}

fn plausible_day(day: CivilDay, today: CivilDay) -> bool {
    let Some(day_ord) = day.ord() else {
        return false;
    };
    let Some(earliest) = CivilDay::new(EARLIEST_YEAR, 1, 1).ord() else {
        return false;
    };
    let Some(today_ord) = today.ord() else {
        return false;
    };
    day_ord >= earliest && day_ord <= today_ord + 1
}

fn midnight_conflict(original: &ClockStamp, created: &ClockStamp) -> bool {
    let Some(left) = instant(original) else {
        return false;
    };
    let Some(right) = instant(created) else {
        return false;
    };
    (left - right).abs() > CAPTURE_CONFLICT_SECS && original.civil_day() != created.civil_day()
}

fn instant(stamp: &ClockStamp) -> Option<i64> {
    let naive = unix_from_parts(
        stamp.year,
        stamp.month,
        stamp.day,
        stamp.hour,
        stamp.minute,
        stamp.second,
    )?;
    Some(match stamp.offset_seconds {
        Some(offset) => naive - i64::from(offset),
        None => naive,
    })
}

fn shift_utc(stamp: &ClockStamp, offset_seconds: i32) -> Option<CivilDay> {
    let utc = instant(stamp)?;
    let local = utc.checked_add(i64::from(offset_seconds))?;
    let (year, month, day, _, _, _) = civil_from_unix(local);
    Some(CivilDay::new(year, month, day))
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap(year: i32) -> bool {
    year % 400 == 0 || (year % 4 == 0 && year % 100 != 0)
}

fn unix_from_parts(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> Option<i64> {
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let year64 = i64::from(year);
    let y = if month <= 2 { year64 - 1 } else { year64 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy as u64;
    let days = era * 146_097 + doe as i64 - 719_468;
    Some(days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))
}

fn civil_from_unix(secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    (year, month, day, rem / 3600, (rem % 3600) / 60, rem % 60)
}

fn civil_from_days(mut z: i64) -> (i32, u32, u32) {
    z += 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year as i32, month as u32, day as u32)
}

/// Parse `YYYY:MM:DD HH:MM:SS` or `YYYY-MM-DDTHH:MM:SS`.
///
/// An out-of-range calendar still returns a stamp so `0000:00:00` can be
/// rejected as implausible rather than treated as a missing clock.
pub fn parse_exif_datetime(text: &str) -> Result<ClockStamp, ImportDestError> {
    let text = text.trim();
    let (body, utc_suffix) =
        if let Some(body) = text.strip_suffix('Z').or_else(|| text.strip_suffix('z')) {
            (body, true)
        } else {
            (text, false)
        };
    let bytes = body.as_bytes();
    if bytes.len() < 19 {
        return Err(rule(format!("unreadable capture time {text}")));
    }
    let sep_date = bytes[4];
    let sep_time = bytes[10];
    let date_ok = (sep_date == b':' || sep_date == b'-') && bytes[7] == sep_date;
    let time_ok = (sep_time == b' ' || sep_time == b'T' || sep_time == b't')
        && bytes[13] == b':'
        && bytes[16] == b':';
    if !date_ok || !time_ok {
        return Err(rule(format!("unreadable capture time {text}")));
    }
    let number = |range: std::ops::Range<usize>| -> Result<u32, ImportDestError> {
        let slice = body
            .get(range)
            .ok_or_else(|| rule("unreadable capture time"))?;
        if !slice.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(rule(format!("unreadable capture time {text}")));
        }
        slice
            .parse()
            .map_err(|_| rule(format!("unreadable capture time {text}")))
    };
    let year: i32 = number(0..4)?.try_into().unwrap_or(i32::MAX);
    Ok(ClockStamp {
        year,
        month: number(5..7)?,
        day: number(8..10)?,
        hour: number(11..13)?,
        minute: number(14..16)?,
        second: number(17..19)?,
        offset_seconds: None,
        utc: utc_suffix,
    })
}

/// `+HH:MM`, `-HH:MM`, or `Z`.
pub fn parse_offset(text: &str) -> Result<i32, ImportDestError> {
    let text = text.trim();
    if text == "Z" || text == "z" || text == "+00:00" || text == "-00:00" {
        return Ok(0);
    }
    let bytes = text.as_bytes();
    if bytes.len() < 6 || (bytes[0] != b'+' && bytes[0] != b'-') || bytes[3] != b':' {
        return Err(rule(format!(
            "a destination timezone is a fixed offset such as -07:00 or Z, not {text}"
        )));
    }
    let hours: i32 = text
        .get(1..3)
        .and_then(|slice| slice.parse().ok())
        .ok_or_else(|| rule(format!("unreadable offset {text}")))?;
    let mins: i32 = text
        .get(4..6)
        .and_then(|slice| slice.parse().ok())
        .ok_or_else(|| rule(format!("unreadable offset {text}")))?;
    if hours > 23 || mins > 59 {
        return Err(rule(format!("unreadable offset {text}")));
    }
    let mut seconds = hours * 3600 + mins * 60;
    if bytes.len() >= 9 && bytes[6] == b':' {
        let extra: i32 = text
            .get(7..9)
            .and_then(|slice| slice.parse().ok())
            .ok_or_else(|| rule(format!("unreadable offset {text}")))?;
        seconds += extra;
    } else if bytes.len() != 6 {
        return Err(rule(format!("unreadable offset {text}")));
    }
    if bytes[0] == b'-' {
        seconds = -seconds;
    }
    Ok(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> CivilDay {
        CivilDay::new(2026, 12, 12)
    }

    fn day_of(clocks: CaptureClocks, offset: Option<i32>) -> CaptureResolution {
        resolve_capture_day(&clocks, today(), offset)
    }

    #[test]
    fn civil_date_is_not_shifted_by_its_offset() {
        let original = ClockStamp::civil(2020, 5, 20, 23, 30, 0).with_offset(-7 * 3600);
        let created = ClockStamp::civil(2020, 5, 21, 6, 30, 0).with_offset(0);
        let clocks = CaptureClocks {
            date_time_original: Some(original),
            create_date: Some(created),
            video: false,
        };
        match day_of(clocks, None) {
            CaptureResolution::Day { day, source } => {
                assert_eq!(day, CivilDay::new(2020, 5, 20));
                assert_eq!(source, DateSource::DateTimeOriginal);
            }
            other => panic!("expected the local civil day, got {other:?}"),
        }
    }

    #[test]
    fn within_120_seconds_keeps_the_original_across_midnight() {
        let clocks = CaptureClocks {
            date_time_original: Some(ClockStamp::civil(2020, 5, 20, 23, 59, 0)),
            create_date: Some(ClockStamp::civil(2020, 5, 21, 0, 1, 0)),
            video: false,
        };
        match day_of(clocks, None) {
            CaptureResolution::Day { day, source } => {
                assert_eq!(day.format(), "2020-05-20");
                assert_eq!(source, DateSource::DateTimeOriginal);
            }
            other => panic!("120 seconds is still one instant: {other:?}"),
        }
    }

    #[test]
    fn a_conflict_that_crosses_midnight_is_undated() {
        let clocks = CaptureClocks {
            date_time_original: Some(ClockStamp::civil(2020, 5, 20, 23, 58, 59)),
            create_date: Some(ClockStamp::civil(2020, 5, 21, 0, 1, 0)),
            video: false,
        };
        assert_eq!(
            day_of(clocks, None),
            CaptureResolution::Undated {
                reason: UndatedReason::MidnightConflict,
            }
        );
        let same_day = CaptureClocks {
            date_time_original: Some(ClockStamp::civil(2020, 5, 20, 10, 0, 0)),
            create_date: Some(ClockStamp::civil(2020, 5, 20, 12, 0, 0)),
            video: false,
        };
        match day_of(same_day, None) {
            CaptureResolution::Day { day, .. } => assert_eq!(day.format(), "2020-05-20"),
            other => panic!("same civil day stays dated: {other:?}"),
        }
    }

    #[test]
    fn create_date_fills_in_when_original_is_missing() {
        let clocks = CaptureClocks {
            date_time_original: None,
            create_date: Some(ClockStamp::civil(2018, 4, 1, 12, 0, 0)),
            video: false,
        };
        match day_of(clocks, None) {
            CaptureResolution::Day { day, source } => {
                assert_eq!(day.format(), "2018-04-01");
                assert_eq!(source, DateSource::CreateDate);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn utc_video_is_undated_until_a_destination_offset_is_set() {
        let clocks = CaptureClocks {
            date_time_original: None,
            create_date: Some(ClockStamp::at_utc(2019, 8, 1, 12, 0, 0)),
            video: true,
        };
        assert_eq!(
            day_of(clocks.clone(), None),
            CaptureResolution::Undated {
                reason: UndatedReason::UtcOnly,
            }
        );
        match day_of(clocks.clone(), Some(-7 * 3600)) {
            CaptureResolution::Day { day, source } => {
                assert_eq!(day.format(), "2019-08-01");
                assert_eq!(source, DateSource::UtcTimezone);
            }
            other => panic!("{other:?}"),
        }
        match day_of(clocks, Some(14 * 3600)) {
            CaptureResolution::Day { day, source } => {
                assert_eq!(day.format(), "2019-08-02");
                assert_eq!(source, DateSource::UtcTimezone);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn implausible_and_missing_clocks_are_undated() {
        let zero = parse_exif_datetime("0000:00:00 00:00:00").unwrap();
        assert!(!zero.calendar_ok());
        let clocks = CaptureClocks {
            date_time_original: Some(zero),
            create_date: Some(ClockStamp::civil(2020, 5, 20, 1, 2, 3)),
            video: false,
        };
        assert_eq!(
            day_of(clocks, None),
            CaptureResolution::Undated {
                reason: UndatedReason::Implausible,
            }
        );
        let early = CaptureClocks {
            date_time_original: Some(ClockStamp::civil(1989, 12, 31, 23, 0, 0)),
            create_date: None,
            video: false,
        };
        assert_eq!(
            day_of(early, None),
            CaptureResolution::Undated {
                reason: UndatedReason::Implausible,
            }
        );
        let first = CaptureClocks {
            date_time_original: Some(ClockStamp::civil(1990, 1, 1, 0, 0, 0)),
            create_date: None,
            video: false,
        };
        match day_of(first, None) {
            CaptureResolution::Day { day, .. } => assert_eq!(day.format(), "1990-01-01"),
            other => panic!("{other:?}"),
        }
        let soon = CaptureClocks {
            date_time_original: Some(ClockStamp::civil(2026, 12, 13, 8, 0, 0)),
            create_date: None,
            video: false,
        };
        assert!(matches!(day_of(soon, None), CaptureResolution::Day { .. }));
        let later = CaptureClocks {
            date_time_original: Some(ClockStamp::civil(2026, 12, 14, 0, 0, 0)),
            create_date: None,
            video: false,
        };
        assert_eq!(
            day_of(later, None),
            CaptureResolution::Undated {
                reason: UndatedReason::Implausible,
            }
        );
        assert_eq!(
            day_of(CaptureClocks::empty(), None),
            CaptureResolution::Undated {
                reason: UndatedReason::Missing,
            }
        );
        assert_eq!(
            unix_from_parts(2020, 9, 13, 12, 26, 40),
            Some(1_600_000_000)
        );
    }
}
