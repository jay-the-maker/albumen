// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class MediaKindTests: XCTestCase {
    func testExtensionsAndCollections() {
        XCTAssertEqual(MediaKind.kind(forName: "clip.MOV"), "video")
        XCTAssertEqual(MediaKind.kind(forName: "room.usdz"), "model3d")
        XCTAssertEqual(MediaKind.kind(forName: "shot.CR2"), "photo")
        XCTAssertEqual(MediaKind.mediaTypes(name: "clip.mov"), ["videos"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "PANO_0001.jpg"), ["panoramas"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "wide.jpg", width: 4400, height: 1000), ["panoramas"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "SLOMO_0001.mov"), ["videos", "slomo"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "fast.mp4", fps: 120), ["videos", "slomo"])
        XCTAssertEqual(
            MediaKind.mediaTypes(name: "IMG_0001.HEIC", siblings: ["IMG_0001.HEIC", "IMG_0001.MOV"]),
            ["live_photos"]
        )
        XCTAssertFalse(
            MediaKind.mediaTypes(name: "IMG_0001.MOV", siblings: ["IMG_0001.HEIC", "IMG_0001.MOV"]).contains("videos")
        )
        XCTAssertEqual(MediaKind.mediaTypes(name: "room.usdz"), ["spatial_3d"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "sphere.insv"), ["videos", "spatial_3d"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "shot.CR3"), ["raw"])
        XCTAssertEqual(MediaKind.mediaTypes(name: "Screenshot 2020.png"), ["screenshots"])
        XCTAssertFalse(MediaKind.mediaTypes(name: "portrait.png").contains("screenshots"))
        XCTAssertEqual(MediaKind.mediaTypes(name: "loop.gif"), ["animated"])
        XCTAssertTrue(SpatialPreview.showsScene("room.usdz"))
        XCTAssertFalse(SpatialPreview.showsScene("cloud.ply"))
    }

    func testFilteringAndMixedCounts() {
        let photos = [
            LibraryPhoto(id: "a.jpg", name: "a.jpg", date: nil, day: "2020-01-01", fileURL: nil, assetLocalID: nil),
            LibraryPhoto(
                id: "clip.mov",
                name: "clip.mov",
                date: nil,
                day: "2020-01-01",
                fileURL: nil,
                assetLocalID: nil,
                kind: "video",
                mediaTypes: ["videos"]
            ),
        ]
        XCTAssertEqual(MediaKind.filter(photos, slug: "videos").map(\.id), ["clip.mov"])
        XCTAssertTrue(MediaKind.isMixed(photos))
        XCTAssertEqual(PhotoCountText.line(2, mixed: true), "2 items")
        XCTAssertEqual(PhotoCountText.line(1, mixed: true), "1 item")
        XCTAssertEqual(PhotoCountText.line(266_903), "266,903 photos")
        let event = LibraryEvent(day: "2020-01-01", photos: photos)
        XCTAssertEqual(event.countLabel, "2 items")
        var paired = [
            LibraryPhoto(id: "day/IMG.HEIC", name: "IMG.HEIC", date: nil, day: "2020-01-01", fileURL: nil, assetLocalID: nil, kind: "photo", mediaTypes: []),
            LibraryPhoto(id: "day/IMG.MOV", name: "IMG.MOV", date: nil, day: "2020-01-01", fileURL: nil, assetLocalID: nil, kind: "video", mediaTypes: ["videos"]),
        ]
        MediaKind.noteLivePairs(&paired)
        XCTAssertTrue(paired[0].mediaTypes.contains("live_photos"))
        XCTAssertFalse(paired[1].mediaTypes.contains("videos"))
    }

    func testAnOlderCatalogLineStillLoads() {
        let line = #"{"event":"photo","path":"2020/a.jpg","name":"a.jpg","day":"2020-05-20"}"#
        let fields = CatalogFields.parse(line)
        XCTAssertEqual(fields?.path, "2020/a.jpg")
        XCTAssertEqual(fields?.kind, "")
        XCTAssertEqual(fields?.mediaTypes, [])
        let tagged = #"{"path":"clip.mov","name":"clip.mov","day":"2020-05-21","kind":"video","media_types":["videos"],"width":1920,"height":1080}"#
        let video = CatalogFields.parse(tagged)
        XCTAssertEqual(video?.kind, "video")
        XCTAssertEqual(video?.mediaTypes, ["videos"])
        XCTAssertEqual(video?.width, 1920)
        XCTAssertEqual(video?.height, 1080)
        let resolved = MediaKind.resolved(name: "a.jpg", kind: "", types: [], width: nil, height: nil, fps: nil)
        XCTAssertEqual(resolved.kind, "photo")
        XCTAssertTrue(resolved.types.isEmpty)
    }
}
