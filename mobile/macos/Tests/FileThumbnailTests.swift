// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import ImageIO
import XCTest
@testable import AlbumenFolder

final class FileThumbnailTests: XCTestCase {
    func testImageWithoutEmbeddedThumbnailUsesFullDecode() throws {
        let image = syntheticImage(width: 80, height: 40, red: 20, green: 40, blue: 200)
        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(data, "public.png" as CFString, 1, nil) else {
            return XCTFail("could not build a png")
        }
        CGImageDestinationAddImage(destination, image, nil)
        XCTAssertTrue(CGImageDestinationFinalize(destination))
        guard let source = CGImageSourceCreateWithData(
            data as CFData,
            [kCGImageSourceShouldCache: false] as CFDictionary
        ) else {
            return XCTFail("could not read the png")
        }
        let made = try XCTUnwrap(FileThumbnail.make(from: source, maxPixelSize: 32))
        XCTAssertTrue(made.usedFullDecode)
        XCTAssertGreaterThan(made.image.width, 0)
        XCTAssertGreaterThan(made.image.height, 0)
        XCTAssertLessThanOrEqual(made.image.width, 32)
        XCTAssertLessThanOrEqual(made.image.height, 32)
    }

    func testThumbnailCacheStaysInTheDataFolder() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-thumbs-\(UUID().uuidString)", isDirectory: true)
        let library = directory.appendingPathComponent("library", isDirectory: true)
        let dataRoot = directory.appendingPathComponent("data", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: dataRoot, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let photo = library.appendingPathComponent("frame.png")
        try Data("synthetic-frame".utf8).write(to: photo)
        let before = try directorySnapshot(library)
        let image = syntheticImage(width: 8, height: 8, red: 10, green: 180, blue: 30)
        let saved = try XCTUnwrap(
            ThumbDiskCache.write(image, dataRoot: dataRoot, libraryPath: library.path, id: "frame.png")
        )
        XCTAssertTrue(saved.path.hasPrefix(dataRoot.path))
        XCTAssertTrue(saved.path.contains("/browser/thumbs/"))
        XCTAssertTrue(saved.path.hasSuffix(".jpg"))
        XCTAssertFalse(AlbumenDataFolder.isInside(library: library, data: saved))
        XCTAssertNotNil(ThumbDiskCache.read(dataRoot: dataRoot, id: "frame.png"))
        XCTAssertEqual(try directorySnapshot(library), before)
        XCTAssertNil(ThumbDiskCache.write(image, dataRoot: library, libraryPath: library.path, id: "frame.png"))
        XCTAssertEqual(try directorySnapshot(library), before)
    }

    private func syntheticImage(width: Int, height: Int, red: UInt8, green: UInt8, blue: UInt8) -> CGImage {
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        for index in stride(from: 0, to: bytes.count, by: 4) {
            bytes[index] = red
            bytes[index + 1] = green
            bytes[index + 2] = blue
            bytes[index + 3] = 255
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
