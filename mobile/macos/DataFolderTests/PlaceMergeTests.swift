// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class PlaceMergeTests: XCTestCase {
    private func photo(_ id: String, latitude: Double? = nil, longitude: Double? = nil) -> LibraryPhoto {
        LibraryPhoto(
            id: id,
            name: String(id.split(separator: "/").last ?? Substring(id)),
            date: nil,
            day: "",
            fileURL: nil,
            assetLocalID: nil,
            latitude: latitude,
            longitude: longitude
        )
    }

    func testDropsCachePointNotInCatalog() {
        let catalog = [photo("a/one.txt")]
        let cache = [GeoPoint(id: "b/missing.txt", latitude: 37.7749, longitude: -122.4194)]

        let merged = GeoCache.merge(catalog: catalog, cache: cache)

        XCTAssertTrue(merged.isEmpty)
    }

    func testKeepsCachePointForCatalogPhotoWithoutCoordinates() {
        let catalog = [photo("a/one.txt")]
        let cached = GeoPoint(id: "a/one.txt", latitude: 48.8566, longitude: 2.3522)

        let merged = GeoCache.merge(catalog: catalog, cache: [cached])

        XCTAssertEqual(merged, [cached])
    }

    func testDoesNotDuplicateCatalogPhotoWithCoordinates() {
        let catalog = [photo("a/one.txt", latitude: 35.6762, longitude: 139.6503)]
        let cache = [GeoPoint(id: "a/one.txt", latitude: 51.5074, longitude: -0.1278)]

        let merged = GeoCache.merge(catalog: catalog, cache: cache)

        XCTAssertEqual(
            merged,
            [GeoPoint(id: "a/one.txt", latitude: 35.6762, longitude: 139.6503)]
        )
    }

    func testZeroCoordinatesCatalogPhotoUsesCachePoint() {
        let catalog = [photo("a/one.txt", latitude: 0, longitude: 0)]
        let cached = GeoPoint(id: "a/one.txt", latitude: 40.7128, longitude: -74.0060)

        let merged = GeoCache.merge(catalog: catalog, cache: [cached])

        XCTAssertEqual(merged, [cached])
    }

    func testCatalogPointsComeBeforeCachePoints() {
        let catalog = [
            photo("a/one.txt"),
            photo("a/two.txt", latitude: 34.0522, longitude: -118.2437),
        ]
        let cache = [
            GeoPoint(id: "a/one.txt", latitude: 41.8781, longitude: -87.6298),
            GeoPoint(id: "a/two.txt", latitude: 1.0, longitude: 2.0),
            GeoPoint(id: "a/orphan.txt", latitude: 3.0, longitude: 4.0),
        ]

        let merged = GeoCache.merge(catalog: catalog, cache: cache)

        XCTAssertEqual(
            merged,
            [
                GeoPoint(id: "a/two.txt", latitude: 34.0522, longitude: -118.2437),
                GeoPoint(id: "a/one.txt", latitude: 41.8781, longitude: -87.6298),
            ]
        )
    }
}
