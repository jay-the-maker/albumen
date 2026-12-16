// SPDX-License-Identifier: Apache-2.0

//! Every trade-off a device makes for a library larger than it can hold, in
//! one place, with defaults computed from the device and a plain report of
//! what the current values mean. Nothing degrades silently: when a setting
//! means part of the library is browsed from the archive instead of offline,
//! `Implication::summary` says which part.

use crate::cache_policy::{self, CacheSettings, DeviceSpace};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pin {
    Year(i64),
    /// Inclusive ISO dates, YYYY-MM-DD to YYYY-MM-DD.
    Range(String, String),
    Album(String),
    Person(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoPriority {
    /// Yields to anything the user is doing.
    Background,
    Normal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceProfile {
    pub space: DeviceSpace,
    pub cores: usize,
    /// Phones and tablets: fewer build threads, background I/O.
    pub mobile: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScaleSettings {
    pub cache: CacheSettings,
    /// Kept on the device whatever the budget says.
    pub pins: Vec<Pin>,
    pub thumb_edge: u32,
    pub thumb_quality: u8,
    pub build_threads: usize,
    pub io_priority: IoPriority,
    /// Items the scrub verifies per day.
    pub scrub_per_day: u64,
}

/// The whole library's scrub is spread over this many days by default.
pub const SCRUB_CYCLE_DAYS: u64 = 90;

pub fn defaults_for(device: &DeviceProfile, library_items: u64) -> ScaleSettings {
    let cores = device.cores.max(1);
    ScaleSettings {
        cache: CacheSettings::default(),
        pins: Vec::new(),
        thumb_edge: 256,
        thumb_quality: 75,
        build_threads: if device.mobile {
            (cores / 2).max(1)
        } else {
            (cores - 1).max(1)
        },
        io_priority: IoPriority::Background,
        scrub_per_day: library_items.div_ceil(SCRUB_CYCLE_DAYS).max(1_000),
    }
}

/// Bytes the library needs per year: (year, color bytes, thumbnail bytes).
pub type YearBytes = (i64, u64, u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Implication {
    pub budget: u64,
    pub whole_library_offline: bool,
    pub colors_offline: bool,
    /// The newest run of years kept whole, oldest and newest.
    pub recent_years: Option<(i64, i64)>,
    pub pinned_years: Vec<i64>,
    pub offline_bytes: u64,
    pub summary: String,
}

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / 1e9)
}

/// What these settings keep on this device for this library.
/// `pinned_other_bytes` is what pinned albums and people need beyond years.
pub fn implies(
    s: &ScaleSettings,
    space: DeviceSpace,
    years: &[YearBytes],
    pinned_other_bytes: u64,
) -> Implication {
    let colors: u64 = years.iter().map(|y| y.1).sum();
    let thumbs: u64 = years.iter().map(|y| y.2).sum();
    let plan = cache_policy::plan(space, &[colors, thumbs], &s.cache);
    if plan.whole_levels == 2 {
        return Implication {
            budget: plan.budget,
            whole_library_offline: true,
            colors_offline: true,
            recent_years: years
                .iter()
                .map(|y| y.0)
                .min()
                .zip(years.iter().map(|y| y.0).max()),
            pinned_years: Vec::new(),
            offline_bytes: colors + thumbs,
            summary: format!("Keeps the whole library offline ({}).", gb(colors + thumbs)),
        };
    }
    let mut left = plan.by_use_budget;
    let mut offline = if plan.whole_levels >= 1 { colors } else { 0 };
    let mut pinned_years = Vec::new();
    let mut notes = Vec::new();
    for p in &s.pins {
        if let Pin::Year(y) = p {
            if let Some(yb) = years.iter().find(|b| b.0 == *y) {
                if yb.2 <= left {
                    left -= yb.2;
                    offline += yb.2;
                    pinned_years.push(*y);
                } else {
                    notes.push(format!("pinned {y} needs {} and does not fit", gb(yb.2)));
                }
            }
        }
    }
    if pinned_other_bytes > 0 {
        if pinned_other_bytes <= left {
            left -= pinned_other_bytes;
            offline += pinned_other_bytes;
        } else {
            notes.push(format!(
                "pinned albums and people need {} and do not all fit",
                gb(pinned_other_bytes)
            ));
        }
    }
    let mut sorted: Vec<&YearBytes> = years
        .iter()
        .filter(|y| !pinned_years.contains(&y.0))
        .collect();
    sorted.sort_by(|a, b| b.0.cmp(&a.0));
    let mut recent: Option<(i64, i64)> = None;
    for y in sorted {
        if y.2 > left {
            break;
        }
        left -= y.2;
        offline += y.2;
        recent = Some((y.0, recent.map(|r| r.1).unwrap_or(y.0)));
    }
    let mut summary = match recent {
        Some((a, b)) if a == b => format!("Keeps {a} offline"),
        Some((a, b)) => format!("Keeps {a}–{b} offline"),
        None => "Keeps no full year offline".to_string(),
    };
    if !pinned_years.is_empty() {
        let list: Vec<String> = pinned_years.iter().map(|y| y.to_string()).collect();
        summary.push_str(&format!(" plus pinned {}", list.join(", ")));
    }
    summary.push_str(&format!(" ({}).", gb(offline)));
    if plan.whole_levels >= 1 {
        summary.push_str(" Every photo's color is offline, so the full timeline always shows.");
    } else {
        summary.push_str(" This device has too little free space for the timeline colors.");
    }
    summary.push_str(" Other years load from the archive when opened and are kept by how often you look at them.");
    for n in notes {
        summary.push_str(&format!(" Note: {n}."));
    }
    Implication {
        budget: plan.budget,
        whole_library_offline: false,
        colors_offline: plan.whole_levels >= 1,
        recent_years: recent,
        pinned_years,
        offline_bytes: offline,
        summary,
    }
}

/// The inclusive day range a date pin covers, through the shared day layout.
/// Albums and people are resolved by the caller from their own lists.
pub fn pin_days(pin: &Pin) -> Option<(i32, i32)> {
    use crate::day_layout::parse_date_name;
    use crate::thumbpack::days_from_civil;
    match pin {
        Pin::Year(y) => Some((days_from_civil(*y, 1, 1), days_from_civil(*y, 12, 31))),
        Pin::Range(a, b) => {
            let (a, b) = (parse_date_name(a)?, parse_date_name(b)?);
            let (a, b) = (
                days_from_civil(a.0, a.1, a.2),
                days_from_civil(b.0, b.1, b.2),
            );
            Some((a.min(b), a.max(b)))
        }
        _ => None,
    }
}

/// Whether a day shard is pinned (synced and never evicted).
pub fn day_pinned(pins: &[Pin], day: i32) -> bool {
    pins.iter()
        .filter_map(pin_days)
        .any(|(a, b)| (a..=b).contains(&day))
}

pub fn pin_label(pin: &Pin) -> String {
    match pin {
        Pin::Year(y) => y.to_string(),
        Pin::Range(a, b) => format!("{a} to {b}"),
        Pin::Album(n) => format!("album {n}"),
        Pin::Person(n) => format!("person {n}"),
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "2019–2026: 41,210 photos, 0.9 GB"
pub fn describe_selection(label: &str, photos: u64, bytes: u64) -> String {
    format!("{label}: {} photos, {}", thousands(photos), gb(bytes))
}

/// Size of each date pin, read from the calendar only.
pub fn pin_report(browser: &crate::thumbpack::Browser, pins: &[Pin]) -> Vec<String> {
    pins.iter()
        .filter_map(|p| {
            let (a, b) = pin_days(p)?;
            let (n, bytes) = browser.selection(a, b);
            Some(describe_selection(&pin_label(p), n, bytes))
        })
        .collect()
}
