// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenUpload

final class MediaKindTests: XCTestCase {
    func testCollectionsFiltersAndItemCounts() {
        XCTAssertEqual(MediaKind.kind(forName: "clip.MOV"), "video")
        XCTAssertEqual(MediaKind.kind(forName: "room.usdz"), "model3d")
        XCTAssertEqual(MediaKind.mediaTypes(name: "clip.mov"), ["videos"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "PANO_0001.jpg"), ["panoramas"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "wide.jpg", width: 4400, height: 1000), ["panoramas"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "SLOMO_0001.mov"), ["videos", "slomo"])
        XCTAssertEqual(
            MediaKind.mediaTypes(name: "IMG_0001.HEIC", siblings: ["IMG_0001.HEIC", "IMG_0001.MOV"]),
            ["live_photos"]
        )
        XCTAssertEqual(MediaKind.mediaTypes(name: "sphere.insv"), ["videos", "spatial_3d"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "shot.dng"), ["raw"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "Screenshot.png"), ["screenshots"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "loop.gif"), ["animated"])
        let items = [
            (name: "a.jpg", types: [String]()),
            (name: "clip.mov", types: ["videos"]),
        ]
        XCTAssertEqual(MediaKind.filter(items, slug: "videos"), ["clip.mov"])
        XCTAssertEqual(MediaKind.countLine(2, mixed: true), "2 items")
        XCTAssertEqual(MediaKind.countLine(1, mixed: false), "1 photo")
        XCTAssertEqual(MediaKind.countLine(266_903, mixed: false), "266,903 photos")
    }
}
