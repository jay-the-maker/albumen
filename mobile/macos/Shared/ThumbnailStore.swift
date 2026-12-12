// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import CryptoKit
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// A decoded preview handed back from a background read.
private final class ThumbImage: @unchecked Sendable {
    let image: CGImage
    init(_ image: CGImage) { self.image = image }
}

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
        if let url = photo.fileURL {
            let id = photo.id
            let box = await Task.detached(priority: .utility) {
                Self.loadFileThumb(id: id, url: url)
            }.value
            guard let box else { return }
            remember(id, box.image)
            return
        }
        guard let rendered = await assetThumbnail?(photo) else { return }
        remember(photo.id, rendered)
    }

    func fullImage(_ photo: LibraryPhoto) async -> CGImage? {
        if let url = photo.fileURL {
            let box = await Task.detached(priority: .utility) {
                Self.fileFull(url: url).map(ThumbImage.init)
            }.value
            return box?.image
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

    nonisolated private static func loadFileThumb(id: String, url: URL) -> ThumbImage? {
        if let cached = readCache(id: id) {
            return ThumbImage(cached)
        }
        guard let made = fileThumbnail(url: url) else { return nil }
        writeCache(id: id, image: made)
        return ThumbImage(made)
    }

    nonisolated private static func fileThumbnail(url: URL) -> CGImage? {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 480,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    nonisolated private static func fileFull(url: URL) -> CGImage? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    nonisolated private static func cacheURL(id: String) -> URL? {
        guard let dir = try? AlbumenDataFolder.thumbs() else { return nil }
        return dir.appendingPathComponent(key(id) + ".jpg")
    }

    nonisolated private static func readCache(id: String) -> CGImage? {
        guard let url = cacheURL(id: id),
              let source = CGImageSourceCreateWithURL(url as CFURL, nil)
        else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    nonisolated private static func writeCache(id: String, image: CGImage) {
        guard let url = cacheURL(id: id),
              let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil)
        else { return }
        let props = [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary
        CGImageDestinationAddImage(dest, image, props)
        CGImageDestinationFinalize(dest)
    }

    nonisolated private static func key(_ id: String) -> String {
        SHA256.hash(data: Data(id.utf8)).map { String(format: "%02x", $0) }.joined()
    }
}
