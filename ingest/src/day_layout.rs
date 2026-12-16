// SPDX-License-Identifier: Apache-2.0

//! The one canonical day layout, YYYY/YYYY-MM-DD, shared by the import
//! destination layout and by Albumen's own index and thumbnail shards. The
//! day is the capture time's own local calendar date. Items with no capture
//! date go under _undated. Sources in any other layout are read as they are
//! and never moved.

use std::path::PathBuf;

pub const UNDATED: &str = "_undated";

pub fn year_name(year: i64) -> String {
    format!("{year:04}")
}

pub fn date_name(year: i64, month: u32, day: u32) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

/// YYYY/YYYY-MM-DD for a dated item, _undated otherwise.
pub fn day_relative(date: Option<(i64, u32, u32)>) -> PathBuf {
    match date {
        Some((y, m, d)) => PathBuf::from(year_name(y)).join(date_name(y, m, d)),
        None => PathBuf::from(UNDATED),
    }
}

/// A shard file for one day: YYYY/YYYY-MM-DD.<ext>, or _undated.<ext>.
pub fn shard_relative(date: Option<(i64, u32, u32)>, ext: &str) -> PathBuf {
    let mut p = day_relative(date);
    let name = format!(
        "{}.{ext}",
        p.file_name().and_then(|n| n.to_str()).unwrap_or(UNDATED)
    );
    p.set_file_name(name);
    p
}

/// Parses YYYY-MM-DD.
pub fn parse_date_name(s: &str) -> Option<(i64, u32, u32)> {
    let p: Vec<&str> = s.split('-').collect();
    if p.len() != 3 || p[0].len() != 4 || p[1].len() != 2 || p[2].len() != 2 {
        return None;
    }
    let (y, m, d) = (p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some((y, m, d))
}
