// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import CryptoKit
import Foundation
import ImageIO

/// A grid preview. The embedded preview is used when the file has one, so a
/// RAW file does not have to be decoded in full. A file with no embedded
/// preview falls back to a decode bounded by the max pixel size.
enum FileThumbnail {
    struct Made: Sendable {
        let image: CGImage
        /// True when the file had no embedded preview and the image was decoded.
        let usedFullDecode: Bool
    }

    static let defaultMaxPixelSize = 480

    static func make(url: URL, maxPixelSize: Int = defaultMaxPixelSize) -> Made? {
        let opened = [kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithURL(url as CFURL, opened) else { return nil }
        return make(from: source, maxPixelSize: maxPixelSize)
    }

    static func make(from source: CGImageSource, maxPixelSize: Int = defaultMaxPixelSize) -> Made? {
        let cap = max(maxPixelSize, 1)
        if let embedded = CGImageSourceCreateThumbnailAtIndex(source, 0, embeddedOptions(cap)) {
            return Made(image: embedded, usedFullDecode: false)
        }
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, fallbackOptions(cap)) else {
            return nil
        }
        return Made(image: image, usedFullDecode: true)
    }

    /// Embedded preview only. `kCGImageSourceCreateThumbnailFromImageAlways` stays
    /// off so ImageIO does not decode a RAW file to build this preview.
    private static func embeddedOptions(_ maxPixel: Int) -> CFDictionary {
        [
            kCGImageSourceCreateThumbnailFromImageIfAbsent: false,
            kCGImageSourceCreateThumbnailFromImageAlways: false,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixel,
            kCGImageSourceShouldCacheImmediately: true,
        ] as CFDictionary
    }

    /// Full decode, used only when the file has no embedded preview. The max
    /// pixel size still bounds the bitmap.
    private static func fallbackOptions(_ maxPixel: Int) -> CFDictionary {
        [
            kCGImageSourceCreateThumbnailFromImageIfAbsent: true,
            kCGImageSourceCreateThumbnailFromImageAlways: false,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixel,
            kCGImageSourceShouldCacheImmediately: true,
        ] as CFDictionary
    }
}

/// JPEG previews under the data folder's `browser/thumbs`. Nothing here is
/// written beside a photo.
enum ThumbDiskCache {
    static func file(dataRoot: URL, id: String) -> URL {
        dataRoot
            .appendingPathComponent("browser", isDirectory: true)
            .appendingPathComponent("thumbs", isDirectory: true)
            .appendingPathComponent(key(id) + ".jpg")
    }

    static func read(dataRoot: URL, id: String) -> CGImage? {
        let url = file(dataRoot: dataRoot, id: id)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    /// Writes one preview and returns its URL. Returns nil when `dataRoot`
    /// is the photo library or a folder inside it, and writes nothing then.
    @discardableResult
    static func write(
        _ image: CGImage,
        dataRoot: URL,
        libraryPath: String?,
        id: String
    ) -> URL? {
        if let libraryPath, !libraryPath.isEmpty {
            let library = URL(fileURLWithPath: libraryPath, isDirectory: true)
            if AlbumenDataFolder.isInside(library: library, data: dataRoot) {
                return nil
            }
        }
        let url = file(dataRoot: dataRoot, id: id)
        let root = LibraryIdentity.canonical(dataRoot.path)
        let dest = LibraryIdentity.canonical(url.path)
        let prefix = root.hasSuffix("/") ? root : root + "/"
        guard dest.hasPrefix(prefix) else { return nil }
        let directory = url.deletingLastPathComponent()
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        } catch {
            return nil
        }
        guard let stream = CGImageDestinationCreateWithURL(
            url as CFURL,
            "public.jpeg" as CFString,
            1,
            nil
        ) else { return nil }
        CGImageDestinationAddImage(
            stream,
            image,
            [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary
        )
        guard CGImageDestinationFinalize(stream) else { return nil }
        return url
    }

    static func key(_ id: String) -> String {
        SHA256.hash(data: Data(id.utf8)).map { String(format: "%02x", $0) }.joined()
    }
}
