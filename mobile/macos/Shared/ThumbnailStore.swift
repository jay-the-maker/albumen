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
    private var remoteBase: String?
    private var remoteToken: String?

    func useRemote(base: String, token: String) {
        remoteBase = base
        remoteToken = token
        images = [:]
        order = []
    }

    func clearRemote() {
        remoteBase = nil
        remoteToken = nil
        images = [:]
        order = []
    }

    func mediaSource(for photo: LibraryPhoto) -> MediaSource? {
        if let url = photo.fileURL {
            return .file(url)
        }
        guard let base = remoteBase, let token = remoteToken,
              let url = RemoteLibraryRequest.endpoint(
                base: base,
                path: "/v1/media",
                query: [("path", photo.id)]
              )
        else { return nil }
        return .remote(url: url, token: token)
    }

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
        if let base = remoteBase, let token = remoteToken, photo.assetLocalID == nil {
            let path = photo.id
            let box = await Task.detached(priority: .utility) {
                await Self.fetchRemoteThumb(base: base, token: token, path: path)
            }.value
            guard let box else { return }
            remember(photo.id, box.image)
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
        if let base = remoteBase, let token = remoteToken, photo.assetLocalID == nil {
            let path = photo.id
            return await Task.detached(priority: .utility) {
                await Self.fetchRemoteFull(base: base, token: token, path: path)
            }.value
        }
        return await assetFull?(photo)
    }

    nonisolated private static func fetchRemoteThumb(base: String, token: String, path: String) async -> ThumbImage? {
        let cacheID = "lan:\(base)\n\(path)"
        if let cached = readCache(id: cacheID) {
            return ThumbImage(cached)
        }
        guard let request = RemoteLibraryRequest.thumb(base: base, token: token, path: path),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let source = CGImageSourceCreateWithData(data as CFData, nil),
              let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
        else { return nil }
        writeCache(id: cacheID, image: image)
        return ThumbImage(image)
    }

    nonisolated private static func fetchRemoteFull(base: String, token: String, path: String) async -> CGImage? {
        guard let request = RemoteLibraryRequest.media(base: base, token: token, path: path),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let source = CGImageSourceCreateWithData(data as CFData, nil)
        else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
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
