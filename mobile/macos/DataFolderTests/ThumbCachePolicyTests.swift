// SPDX-License-Identifier: Apache-2.0
// Checks the Swift cache policy against the vectors the Rust core uses.
// UNVALIDATED: written on a machine without Xcode; not yet built or run.

import XCTest
@testable import AlbumenFolder

final class ThumbCachePolicyTests: XCTestCase {
    func testMatchesSharedVectors() throws {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("fixtures/cache-policy/vectors.json")
        let json = try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as! [String: Any]
        for c in json["plan"] as! [[String: Any]] {
            let n = { (k: String) in (c[k] as! NSNumber).uint64Value }
            var s = ThumbCachePolicy.Settings()
            s.userBytes = (c["user_bytes"] as? NSNumber)?.uint64Value
            let p = ThumbCachePolicy.plan(
                .init(capacity: n("capacity"), free: n("free"), cacheUsed: n("cache_used")),
                levelBytes: (c["level_bytes"] as! [NSNumber]).map(\.uint64Value), s)
            XCTAssertEqual(p.budget, n("budget"), c["name"] as! String)
            XCTAssertEqual(UInt64(p.wholeLevels), n("whole_levels"), c["name"] as! String)
            XCTAssertEqual(p.byUseBudget, n("by_use_budget"), c["name"] as! String)
        }
        for c in json["evict"] as! [[String: Any]] {
            let shards = (c["shards"] as! [[String: Any]]).map {
                ThumbCachePolicy.ShardUse(id: ($0["id"] as! NSNumber).uint64Value, bytes: ($0["bytes"] as! NSNumber).uint64Value,
                                          score: ($0["score"] as! NSNumber).doubleValue, lastUsed: ($0["last_used"] as! NSNumber).int64Value,
                                          pinned: $0["pinned"] as! Bool)
            }
            let got = ThumbCachePolicy.evict(shards, budget: (c["budget"] as! NSNumber).uint64Value,
                                             now: (c["now"] as! NSNumber).int64Value, halfLife: (c["half_life"] as! NSNumber).int64Value)
            XCTAssertEqual(got, (c["evicted"] as! [NSNumber]).map(\.uint64Value), c["name"] as! String)
        }
    }
}
