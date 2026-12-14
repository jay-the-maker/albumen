// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import ImageIO
import XCTest
@testable import AlbumenFolder

final class DevelopRenderTests: XCTestCase {
    func testCropKeepsTheLeftHalfAndOrientationTurnsClockwise() throws {
        let wide = image(width: 4, height: 4) { x, _ in
            x < 2 ? (0, 220, 0) : (220, 0, 0)
        }
        var crop = DevelopAdjustments()
        crop.crop = DevelopCrop(x: 0, y: 0, width: 0.5, height: 1, normalized: true)
        let cropped = try XCTUnwrap(DevelopRender.image(wide, adjustments: crop))
        XCTAssertEqual(cropped.width, 2)
        XCTAssertEqual(cropped.height, 4)
        XCTAssertTrue(isGreen(pixel(cropped, x: 0, y: 0)))
        XCTAssertTrue(isGreen(pixel(cropped, x: 1, y: 0)))

        let strip = image(width: 2, height: 1) { x, _ in
            x == 0 ? (0, 220, 0) : (220, 0, 0)
        }
        var turned = DevelopAdjustments()
        turned.orientation = 6
        let upright = try XCTUnwrap(DevelopRender.image(strip, adjustments: turned))
        XCTAssertEqual(upright.width, 1)
        XCTAssertEqual(upright.height, 2)
        XCTAssertTrue(isGreen(pixel(upright, x: 0, y: 0)))
        XCTAssertTrue(isRed(pixel(upright, x: 0, y: 1)))
    }

    func testScaledPreviewKeepsTheTopRow() throws {
        // Half the height, not one row. A 8-by-4 to 4-by-2 nearest sample
        // reads source rows 1 and 3, so a single top row is skipped.
        let tall = image(width: 8, height: 4) { _, y in
            y < 2 ? (220, 0, 0) : (0, 220, 0)
        }
        let scaled = try XCTUnwrap(DevelopRender.image(tall, adjustments: DevelopAdjustments(), maxPixel: 4))
        XCTAssertEqual(scaled.width, 4)
        XCTAssertEqual(scaled.height, 2)
        XCTAssertTrue(isRed(pixel(scaled, x: 0, y: 0)))
        XCTAssertTrue(isGreen(pixel(scaled, x: 0, y: 1)))
    }

    func testAAEAndXMPCropAndRotationParseWithoutWriting() throws {
        let xmp = """
        <rdf:Description crs:CropLeft="0.25" crs:CropTop="0" crs:CropRight="0.75" \
        crs:CropBottom="1" crs:CropAngle="90" tiff:Orientation="6"/>
        """
        let xmpFile = SidecarFile(
            filename: "frame.xmp",
            relativePath: "frame.xmp",
            kind: "xmp",
            sizeBytes: xmp.utf8.count,
            sha256: "abc",
            preview: xmp
        )
        let fromXMP = DevelopAdjustments.combining([xmpFile])
        XCTAssertEqual(fromXMP.orientation, 6)
        XCTAssertEqual(fromXMP.rotationDegrees, 90, accuracy: 0.001)
        XCTAssertEqual(fromXMP.crop?.x ?? -1, 0.25, accuracy: 0.001)
        XCTAssertEqual(fromXMP.crop?.width ?? 0, 0.5, accuracy: 0.001)
        XCTAssertTrue(fromXMP.reproducible)

        let contrast = """
        <?xml version="1.0" encoding="UTF-8"?>
        <plist version="1.0"><dict><key>adjustments</key><array><dict>
        <key>identifier</key><string>com.apple.photo.adjustment.contrast</string>
        <key>settings</key><dict><key>inputContrast</key><real>0.35</real></dict>
        </dict></array></dict></plist>
        """
        let contrastFile = SidecarFile(
            filename: "frame.AAE",
            relativePath: "frame.AAE",
            kind: "aae",
            sizeBytes: contrast.utf8.count,
            sha256: "def",
            preview: contrast
        )
        XCTAssertFalse(DevelopAdjustments.combining([contrastFile]).reproducible)

        let aae = """
        <?xml version="1.0" encoding="UTF-8"?>
        <plist version="1.0"><dict><key>adjustments</key><array><dict>
        <key>identifier</key><string>com.apple.photo.adjustment.crop</string>
        <key>settings</key><dict>
        <key>angle</key><real>1.5707963267948966</real>
        <key>xOrigin</key><real>0</real>
        <key>yOrigin</key><real>0</real>
        <key>width</key><real>1</real>
        <key>height</key><real>1</real>
        </dict></dict>
        <dict>
        <key>identifier</key><string>com.apple.photo.adjustment.orientation</string>
        <key>settings</key><dict><key>inputOrientation</key><integer>1</integer></dict>
        </dict>
        </array></dict></plist>
        """
        let aaeFile = SidecarFile(
            filename: "frame.AAE",
            relativePath: "frame.AAE",
            kind: "aae",
            sizeBytes: aae.utf8.count,
            sha256: "eee",
            preview: aae
        )
        let fromAAE = DevelopAdjustments.combining([aaeFile])
        XCTAssertEqual(fromAAE.rotationDegrees, 90, accuracy: 0.01)
        XCTAssertTrue(fromAAE.reproducible)
        let strip = image(width: 2, height: 1) { x, _ in
            x == 0 ? (0, 220, 0) : (220, 0, 0)
        }
        let turned = try XCTUnwrap(DevelopRender.image(strip, adjustments: fromAAE))
        XCTAssertEqual(turned.width, 1)
        XCTAssertEqual(turned.height, 2)
        XCTAssertTrue(isGreen(pixel(turned, x: 0, y: 0)))
    }

    func testRenderedEditCacheStaysInTheDataFolder() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-edits-\(UUID().uuidString)", isDirectory: true)
        let library = directory.appendingPathComponent("library", isDirectory: true)
        let dataRoot = directory.appendingPathComponent("data", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: dataRoot, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let photo = library.appendingPathComponent("frame.jpg")
        let bytes = Data("synthetic-frame".utf8)
        try bytes.write(to: photo)
        let before = try directorySnapshot(library)
        var adjustments = DevelopAdjustments()
        adjustments.crop = DevelopCrop(x: 0, y: 0, width: 0.5, height: 1, normalized: true)
        let image = image(width: 4, height: 2) { x, _ in
            x < 2 ? (0, 200, 0) : (200, 0, 0)
        }
        let rendered = try XCTUnwrap(DevelopRender.image(image, adjustments: adjustments))
        let saved = try XCTUnwrap(
            DevelopCache.write(
                rendered,
                dataRoot: dataRoot,
                libraryPath: library.path,
                photoID: "frame.jpg",
                digest: "abc"
            )
        )
        XCTAssertTrue(saved.path.hasPrefix(dataRoot.path))
        XCTAssertTrue(saved.path.contains("/browser/edits/"))
        XCTAssertTrue(saved.path.hasSuffix(".jpg"))
        XCTAssertFalse(AlbumenDataFolder.isInside(library: library, data: saved))
        XCTAssertNotNil(
            DevelopCache.read(dataRoot: dataRoot, libraryPath: library.path, photoID: "frame.jpg", digest: "abc")
        )
        XCTAssertNil(
            DevelopCache.write(
                rendered,
                dataRoot: library,
                libraryPath: library.path,
                photoID: "frame.jpg",
                digest: "abc"
            )
        )
        XCTAssertEqual(try Data(contentsOf: photo), bytes)
        XCTAssertEqual(try directorySnapshot(library), before)
    }

    private func image(width: Int, height: Int, fill: (Int, Int) -> (UInt8, UInt8, UInt8)) -> CGImage {
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        for y in 0..<height {
            for x in 0..<width {
                let color = fill(x, y)
                let index = (y * width + x) * 4
                bytes[index] = color.0
                bytes[index + 1] = color.1
                bytes[index + 2] = color.2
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

    private func pixel(_ image: CGImage, x: Int, y: Int) -> (UInt8, UInt8, UInt8)? {
        guard let data = image.dataProvider?.data, let bytes = CFDataGetBytePtr(data) else { return nil }
        guard y >= 0, x >= 0, y < image.height, x < image.width else { return nil }
        let offset = (y * image.bytesPerRow) + (x * 4)
        guard offset + 2 < CFDataGetLength(data) else { return nil }
        return (bytes[offset], bytes[offset + 1], bytes[offset + 2])
    }

    private func isGreen(_ pixel: (UInt8, UInt8, UInt8)?) -> Bool {
        guard let pixel else { return false }
        return pixel.1 > 180 && pixel.0 < 40
    }

    private func isRed(_ pixel: (UInt8, UInt8, UInt8)?) -> Bool {
        guard let pixel else { return false }
        return pixel.0 > 180 && pixel.1 < 40
    }

    private func directorySnapshot(_ root: URL) throws -> [String: Data] {
        guard let enumerator = FileManager.default.enumerator(
            at: root,
            includingPropertiesForKeys: [.isRegularFileKey],
            options: [.skipsHiddenFiles]
        ) else { return [:] }
        var files: [String: Data] = [:]
        for case let url as URL in enumerator {
            let values = try url.resourceValues(forKeys: [.isRegularFileKey])
            guard values.isRegularFile == true else { continue }
            let relative = url.path.replacingOccurrences(of: root.path, with: "")
            files[relative] = try Data(contentsOf: url)
        }
        return files
    }
}
