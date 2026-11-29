// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import CryptoKit
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// Small previews. The memory cache is disposable. The files it keeps live
/// under the data folder, never beside a photo.
@MainActor
final class ThumbnailStore: ObservableObject {
    @Published private(set) var images: [String: CGImage] = [:]
    var assetThumbnail: ((LibraryPhoto) async -> CGImage?)?
    var assetFull: ((LibraryPhoto) async -> CGImage?)?

    private var order: [String] = []
    private let memoryCap = 300

    func image(for id: String) -> CGImage? {
        images[id]
    }

    func loadThumb(_ photo: LibraryPhoto) async {
        if images[photo.id] != nil { return }
        if let cached = readCache(id: photo.id) {
            remember(photo.id, cached)
            return
        }
        let rendered: CGImage?
        if let url = photo.fileURL {
            rendered = Self.fileThumbnail(url: url)
        } else {
            rendered = await assetThumbnail?(photo)
        }
        guard let rendered else { return }
        remember(photo.id, rendered)
        writeCache(id: photo.id, image: rendered)
    }

    func fullImage(_ photo: LibraryPhoto) async -> CGImage? {
        if let url = photo.fileURL {
            return Self.fileFull(url: url)
        }
        return await assetFull?(photo)
    }

    private func remember(_ id: String, _ image: CGImage) {
        images[id] = image
        order.removeAll { $0 == id }
        order.append(id)
        while order.count > memoryCap {
            let oldest = order.removeFirst()
            images[oldest] = nil
        }
    }

    private static func fileThumbnail(url: URL) -> CGImage? {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 480,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    private static func fileFull(url: URL) -> CGImage? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    private func cacheURL(id: String) -> URL? {
        guard let dir = try? AlbumenDataFolder.thumbs() else { return nil }
        return dir.appendingPathComponent(Self.key(id) + ".jpg")
    }

    private func readCache(id: String) -> CGImage? {
        guard let url = cacheURL(id: id),
              let source = CGImageSourceCreateWithURL(url as CFURL, nil)
        else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    private func writeCache(id: String, image: CGImage) {
        guard let url = cacheURL(id: id),
              let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil)
        else { return }
        let props = [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary
        CGImageDestinationAddImage(dest, image, props)
        CGImageDestinationFinalize(dest)
    }

    private static func key(_ id: String) -> String {
        SHA256.hash(data: Data(id.utf8)).map { String(format: "%02x", $0) }.joined()
    }
}
