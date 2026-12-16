// SPDX-License-Identifier: Apache-2.0
//
// Line-for-line copy of ingest/src/cache_policy.rs. Both are checked against
// fixtures/cache-policy/vectors.json (ThumbCachePolicyTests here,
// cache_policy_matches_shared_vectors in Rust). Change both together.
// UNVALIDATED: written on a machine without Xcode; not yet built or run.

import Foundation

enum ThumbCachePolicy {
    static let gib: UInt64 = 1 << 30

    struct DeviceSpace: Equatable {
        var capacity: UInt64
        var free: UInt64
        var cacheUsed: UInt64
    }

    struct Settings: Equatable {
        var sharePercent: UInt64 = 25
        var floor: UInt64 = 2 * ThumbCachePolicy.gib
        var ceilingPercent: UInt64 = 50
        var reservePercent: UInt64 = 5
        var reserveMin: UInt64 = 4 * ThumbCachePolicy.gib
        var userBytes: UInt64? = nil
        var halfLifeSecs: Int64 = 14 * 86_400
    }

    struct Plan: Equatable {
        var budget: UInt64
        var wholeLevels: Int
        var byUseBudget: UInt64
    }

    static func plan(_ space: DeviceSpace, levelBytes: [UInt64], _ s: Settings = Settings()) -> Plan {
        let (available, o) = space.free.addingReportingOverflow(space.cacheUsed)
        let avail = o ? UInt64.max : available
        let reserve = max(space.capacity / 100 * s.reservePercent, s.reserveMin)
        let usable = avail > reserve ? avail - reserve : 0
        let wanted = s.userBytes ?? min(max(avail / 100 * s.sharePercent, s.floor), space.capacity / 100 * s.ceilingPercent)
        let budget = min(wanted, usable)
        var used: UInt64 = 0
        var whole = 0
        for b in levelBytes {
            let (sum, over) = used.addingReportingOverflow(b)
            if over || sum > budget { break }
            used = sum
            whole += 1
        }
        return Plan(budget: budget, wholeLevels: whole, byUseBudget: budget - used)
    }

    struct ShardUse: Equatable {
        var id: UInt64
        var bytes: UInt64
        var score: Double
        var lastUsed: Int64
        var pinned: Bool
    }

    static func decayed(_ u: ShardUse, now: Int64, halfLife: Int64) -> Double {
        let age = Double(max(now - u.lastUsed, 0))
        return u.score * pow(0.5, age / Double(max(halfLife, 1)))
    }

    static func touch(_ u: inout ShardUse, now: Int64, halfLife: Int64) {
        u.score = decayed(u, now: now, halfLife: halfLife) + 1
        u.lastUsed = now
    }

    static func evict(_ shards: [ShardUse], budget: UInt64, now: Int64, halfLife: Int64) -> [UInt64] {
        var total = shards.reduce(UInt64(0)) { $0 + $1.bytes }
        if total <= budget { return [] }
        let order = shards.filter { !$0.pinned }.sorted { a, b in
            let da = decayed(a, now: now, halfLife: halfLife), db = decayed(b, now: now, halfLife: halfLife)
            if da != db { return da < db }
            if a.lastUsed != b.lastUsed { return a.lastUsed < b.lastUsed }
            return a.id < b.id
        }
        var out: [UInt64] = []
        for s in order {
            if total <= budget { break }
            total -= s.bytes
            out.append(s.id)
        }
        return out
    }
}
