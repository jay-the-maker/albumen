// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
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
        XCTAssertTrue(file.path.hasSuffix("/thumbs/c-person-1.jpg"))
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
}
