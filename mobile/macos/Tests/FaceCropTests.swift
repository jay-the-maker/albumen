// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import ImageIO
import SQLite3
import XCTest
@testable import AlbumenFolder

final class FaceCropTests: XCTestCase {
    func testVisionBottomLeftBoxBecomesATopLeftRect() {
        let rect = FaceCrop.pixelRect(
            x: 0.1,
            y: 0.2,
            width: 0.3,
            height: 0.4,
            imageWidth: 1000,
            imageHeight: 500
        )
        XCTAssertEqual(rect.origin.x, 100, accuracy: 0.01)
        XCTAssertEqual(rect.origin.y, 200, accuracy: 0.01)
        XCTAssertEqual(rect.width, 300, accuracy: 0.01)
        XCTAssertEqual(rect.height, 200, accuracy: 0.01)
    }

    func testABoxPastTheEdgeIsClamped() {
        let rect = FaceCrop.pixelRect(
            x: -0.2,
            y: 0.9,
            width: 0.5,
            height: 0.5,
            imageWidth: 200,
            imageHeight: 100
        )
        XCTAssertGreaterThanOrEqual(rect.origin.x, 0)
        XCTAssertGreaterThanOrEqual(rect.origin.y, 0)
        XCTAssertLessThanOrEqual(rect.maxX, 200)
        XCTAssertLessThanOrEqual(rect.maxY, 100)
        XCTAssertGreaterThan(rect.width, 1)
    }

    func testAMissingBoxUsesTheUpperCenter() {
        let rect = FaceCrop.pixelRect(x: 0, y: 0, width: 0, height: 0, imageWidth: 400, imageHeight: 300)
        XCTAssertEqual(rect.midX, 200, accuracy: 1)
        XCTAssertLessThan(rect.minY, 40)
        XCTAssertGreaterThan(rect.width, 150)
    }

    func testAnExistingClusterCropsItsCoverFromTheStoredBox() {
        let cluster = PeopleCluster(
            id: "c-person-1",
            kind: "person",
            species: nil,
            name: "",
            hidden: false,
            coverPath: "2020/a.jpg",
            cropX: 0,
            cropY: 0.75,
            cropW: 1,
            cropH: 0.25,
            members: ["2020/a.jpg"],
            centroid: []
        )
        let focus = PeopleFocus(cluster)
        XCTAssertEqual(focus.coverPath, "2020/a.jpg")
        let image = topRowImage(width: 4, height: 4)
        let cropped = FaceCrop.crop(
            image,
            x: focus.cropX,
            y: focus.cropY,
            width: focus.cropW,
            height: focus.cropH
        )
        XCTAssertEqual(cropped?.width, 4)
        XCTAssertEqual(cropped?.height, 1)
        XCTAssertTrue(isGreen(cropped))
        let root = URL(fileURLWithPath: "/tmp/albumen-data", isDirectory: true)
        let file = FaceThumbStore.file(dataRoot: root, libraryPath: "/Volumes/Original Media target dir", clusterID: cluster.id)
        XCTAssertTrue(file.path.contains("/vision/"))
        XCTAssertTrue(file.path.hasSuffix("/thumbs/c-person-1.v2.jpg"))
        XCTAssertFalse(file.path.contains("Original Media"))
    }

    private func topRowImage(width: Int, height: Int) -> CGImage {
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        for y in 0..<height {
            for x in 0..<width {
                let index = (y * width + x) * 4
                if y == 0 {
                    bytes[index + 1] = 255
                } else {
                    bytes[index] = 255
                }
                bytes[index + 3] = 255
            }
        }
        let provider = CGDataProvider(data: Data(bytes) as CFData)!
        return CGImage(
            width: width,
            height: height,
            bitsPerComponent: 8,
            bitsPerPixel: 32,
            bytesPerRow: width * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: provider,
            decode: nil,
            shouldInterpolate: false,
            intent: .defaultIntent
        )!
    }

    private func isGreen(_ image: CGImage?) -> Bool {
        guard let image, let data = image.dataProvider?.data, let bytes = CFDataGetBytePtr(data) else {
            return false
        }
        return bytes[1] > 200 && bytes[0] < 40
    }

    func testPortraitCropIsSquareCenteredAndPadded() {
        let rect = FaceCrop.squareRect(
            x: 0.4,
            y: 0.4,
            width: 0.2,
            height: 0.1,
            imageWidth: 1000,
            imageHeight: 1000
        )
        XCTAssertEqual(rect.width, rect.height, accuracy: 0.01)
        XCTAssertEqual(rect.width, 0.2 * 1000 * FaceCrop.padding, accuracy: 0.5)
        XCTAssertEqual(rect.midX, 500, accuracy: 0.5)
        // Vision y is bottom-left, so the box center is 1 - 0.4 - 0.05 = 0.55 from the top.
        XCTAssertEqual(rect.midY, 550, accuracy: 0.5)
    }

    func testPortraitCropStaysInsideTheImageNearAnEdge() {
        let rect = FaceCrop.squareRect(
            x: 0.0,
            y: 0.85,
            width: 0.12,
            height: 0.12,
            imageWidth: 800,
            imageHeight: 600
        )
        XCTAssertEqual(rect.width, rect.height, accuracy: 0.01)
        XCTAssertGreaterThanOrEqual(rect.minX, 0)
        XCTAssertGreaterThanOrEqual(rect.minY, 0)
        XCTAssertLessThanOrEqual(rect.maxX, 800)
        XCTAssertLessThanOrEqual(rect.maxY, 600)
    }

    func testPortraitKeepsMorePixelsThanTheTightBox() {
        let image = topRowImage(width: 400, height: 300)
        let tight = FaceCrop.crop(image, x: 0.4, y: 0.4, width: 0.1, height: 0.1)
        let portrait = FaceCrop.portrait(image, x: 0.4, y: 0.4, width: 0.1, height: 0.1)
        XCTAssertEqual(portrait?.width, portrait?.height)
        XCTAssertGreaterThan(portrait?.width ?? 0, tight?.width ?? 0)
    }

    func testGridPreviewReaderLoadsTheSavedPreviewAndNotAnOriginal() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("alb99-grid-\(UUID().uuidString)", isDirectory: true)
        let previews = root.appendingPathComponent("previews", isDirectory: true)
        let folder = previews.appendingPathComponent("grid/ab", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let image = topRowImage(width: 640, height: 480)
        let file = folder.appendingPathComponent("abcdef.jpg")
        let dest = CGImageDestinationCreateWithURL(file as CFURL, "public.jpeg" as CFString, 1, nil)!
        CGImageDestinationAddImage(dest, image, nil)
        XCTAssertTrue(CGImageDestinationFinalize(dest))
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open(previews.appendingPathComponent("grid.sqlite").path, &db), SQLITE_OK)
        XCTAssertEqual(sqlite3_exec(db, "CREATE TABLE grid (path TEXT, hash TEXT); INSERT INTO grid VALUES ('2020/a.jpg', 'abcdef');", nil, nil, nil), SQLITE_OK)
        sqlite3_close(db)
        let loaded = GridPreviewReader.image(dataRoot: root, paths: ["missing.jpg", "2020/a.jpg"])
        XCTAssertEqual(loaded?.width, 640)
        XCTAssertEqual(loaded?.height, 480)
        XCTAssertNil(GridPreviewReader.image(dataRoot: root, paths: ["nope.jpg"]))
    }

}
