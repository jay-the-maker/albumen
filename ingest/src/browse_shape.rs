// SPDX-License-Identifier: Apache-2.0

//! Pure helpers that shape what a zoomed-out grid shows.
//!
//! - Bursts: consecutive shots from one device, close in time and close in
//!   look, form one group. A zoomed-out view shows one representative per
//!   group, and the overview gets one row per group.
//! - Time scrollbar: a monotonic, invertible map from scroll position to
//!   time where recent periods get more distance than old ones.
//!
//! Both work on the slice a view already holds; neither reads the library.

use std::ops::Range;

/// One shot as burst grouping sees it. Items are in capture order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shot {
    /// Capture time in milliseconds.
    pub time_ms: i64,
    /// Any stable id for the camera (for example a hash of make, model and
    /// serial). Shots from different devices never group.
    pub device: u64,
    /// 64-bit difference hash of the image (see dhash).
    pub phash: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BurstRules {
    /// Longest gap between neighbors in a group.
    pub max_gap_ms: i64,
    /// Longest time from the first shot to the last in a group.
    pub max_span_ms: i64,
    /// Largest Hamming distance between neighbors' hashes.
    pub max_distance: u32,
}

impl Default for BurstRules {
    fn default() -> Self {
        BurstRules {
            max_gap_ms: 3_000,
            max_span_ms: 60_000,
            max_distance: 12,
        }
    }
}

pub fn distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Splits shots (sorted by time) into consecutive groups. Every shot is in
/// exactly one group, and groups keep capture order.
pub fn bursts(shots: &[Shot], rules: &BurstRules) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..=shots.len() {
        let joins = i < shots.len() && {
            let (prev, cur, first) = (&shots[i - 1], &shots[i], &shots[start]);
            cur.device == prev.device
                && cur.time_ms - prev.time_ms <= rules.max_gap_ms
                && cur.time_ms >= prev.time_ms
                && cur.time_ms - first.time_ms <= rules.max_span_ms
                && distance(cur.phash, prev.phash) <= rules.max_distance
        };
        if !joins {
            if start < i {
                out.push(start..i);
            }
            start = i;
        }
    }
    out
}

/// The shot that looks most like the rest of its group (smallest total
/// distance; the earlier shot wins a tie). Looks at no more than 64 shots.
pub fn representative(shots: &[Shot], group: Range<usize>) -> usize {
    let end = group.end.min(group.start + 64);
    (group.start..end)
        .min_by_key(|&i| {
            (group.start..end)
                .map(|j| distance(shots[i].phash, shots[j].phash) as u64)
                .sum::<u64>()
        })
        .unwrap_or(group.start)
}

/// Difference hash of a 9x8 grayscale image (row-major luma): one bit per
/// neighbor pair, set when the left pixel is brighter.
pub fn dhash(luma_9x8: &[u8; 72]) -> u64 {
    let mut h = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            h = (h << 1) | (luma_9x8[y * 9 + x] > luma_9x8[y * 9 + x + 1]) as u64;
        }
    }
    h
}

/// Scroll position 0.0 is "now" and 1.0 is the oldest photo. Distance grows
/// with the log of age, so the last month gets far more of the bar than a
/// month ten years ago, and the map is strictly monotonic and invertible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeScale {
    now: i64,
    /// Age, in seconds, at which the scale turns from about linear to log.
    knee: f64,
    span: f64,
}

impl TimeScale {
    pub fn new(now: i64, oldest: i64, knee_secs: i64) -> TimeScale {
        let knee = knee_secs.max(1) as f64;
        let max_age = (now - oldest).max(1) as f64;
        TimeScale {
            now,
            knee,
            span: (max_age / knee).ln_1p(),
        }
    }

    /// Default knee: 30 days.
    pub fn with_default_knee(now: i64, oldest: i64) -> TimeScale {
        TimeScale::new(now, oldest, 30 * 86_400)
    }

    pub fn position(&self, time: i64) -> f64 {
        let age = (self.now - time).max(0) as f64;
        ((age / self.knee).ln_1p() / self.span).clamp(0.0, 1.0)
    }

    pub fn time_at(&self, position: f64) -> i64 {
        let p = position.clamp(0.0, 1.0);
        let age = self.knee * (p * self.span).exp_m1();
        self.now - age.round() as i64
    }
}
