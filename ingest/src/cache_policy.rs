// SPDX-License-Identifier: Apache-2.0

//! How much of the thumbnail store a device keeps, and what it drops first.
//!
//! One policy for every device. The Mac and phone apps carry a line-for-line
//! Swift copy (mobile/macos/Shared/ThumbCachePolicy.swift) and both are
//! checked against the same vectors in fixtures/cache-policy/vectors.json.
//!
//! The budget follows the device, not a fixed number: a share of the space
//! the cache could use (free space plus what the cache already holds), with a
//! floor and a ceiling, minus a reserve that always stays free. A size the
//! user picks replaces the share. When whole pyramid levels of the library
//! fit, they are kept whole, smallest level first, so a large phone browses
//! the entire library offline. Only what does not fit is cached by use, per
//! day shard, scored by how often it is opened with the count halving every
//! half-life (LFU with aging), so a day opened often outlasts one glanced at.

pub const GIB: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceSpace {
    pub capacity: u64,
    pub free: u64,
    /// Bytes the thumbnail cache holds now (they count as available).
    pub cache_used: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CacheSettings {
    /// Share of available space the cache may use, in percent.
    pub share_percent: u64,
    pub floor: u64,
    /// Ceiling as a percent of the device's capacity.
    pub ceiling_percent: u64,
    /// Space always left free: the larger of this percent of capacity and
    /// reserve_min.
    pub reserve_percent: u64,
    pub reserve_min: u64,
    /// A size the user picked. Replaces share, floor and ceiling; the reserve
    /// still applies.
    pub user_bytes: Option<u64>,
    /// Half-life of a shard's use count, in seconds.
    pub half_life_secs: i64,
}

impl Default for CacheSettings {
    fn default() -> Self {
        CacheSettings {
            share_percent: 25,
            floor: 2 * GIB,
            ceiling_percent: 50,
            reserve_percent: 5,
            reserve_min: 4 * GIB,
            user_bytes: None,
            half_life_secs: 14 * 86_400,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CachePlan {
    pub budget: u64,
    /// Pyramid levels (from the swatch up) kept for the whole library.
    pub whole_levels: usize,
    /// What is left for shards cached by use.
    pub by_use_budget: u64,
}

/// level_bytes is the library's total size of each pyramid level, smallest
/// level first.
pub fn plan(space: DeviceSpace, level_bytes: &[u64], s: &CacheSettings) -> CachePlan {
    let available = space.free.saturating_add(space.cache_used);
    let reserve = (space.capacity / 100 * s.reserve_percent).max(s.reserve_min);
    let usable = available.saturating_sub(reserve);
    let wanted = match s.user_bytes {
        Some(b) => b,
        None => (available / 100 * s.share_percent)
            .max(s.floor)
            .min(space.capacity / 100 * s.ceiling_percent),
    };
    let budget = wanted.min(usable);
    let mut used = 0u64;
    let mut whole_levels = 0;
    for b in level_bytes {
        if used.saturating_add(*b) > budget {
            break;
        }
        used += b;
        whole_levels += 1;
    }
    CachePlan {
        budget,
        whole_levels,
        by_use_budget: budget - used,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShardUse {
    pub id: u64,
    pub bytes: u64,
    pub score: f64,
    pub last_used: i64,
    pub pinned: bool,
}

pub fn decayed(u: &ShardUse, now: i64, half_life: i64) -> f64 {
    let age = (now - u.last_used).max(0) as f64;
    u.score * 0.5f64.powf(age / half_life.max(1) as f64)
}

/// Records one open of a shard.
pub fn touch(u: &mut ShardUse, now: i64, half_life: i64) {
    u.score = decayed(u, now, half_life) + 1.0;
    u.last_used = now;
}

/// Which shards to drop so the rest fit in budget: lowest aged score first,
/// older last use breaking ties, then id. Pinned shards stay.
pub fn evict(shards: &[ShardUse], budget: u64, now: i64, half_life: i64) -> Vec<u64> {
    let mut total: u64 = shards.iter().map(|s| s.bytes).sum();
    if total <= budget {
        return Vec::new();
    }
    let mut order: Vec<&ShardUse> = shards.iter().filter(|s| !s.pinned).collect();
    order.sort_by(|a, b| {
        decayed(a, now, half_life)
            .partial_cmp(&decayed(b, now, half_life))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.last_used.cmp(&b.last_used))
            .then(a.id.cmp(&b.id))
    });
    let mut out = Vec::new();
    for s in order {
        if total <= budget {
            break;
        }
        total -= s.bytes;
        out.push(s.id);
    }
    out
}
