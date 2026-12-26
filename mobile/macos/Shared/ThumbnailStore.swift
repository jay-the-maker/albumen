// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// At most four thumbnail decodes run at once. A second request for the same
/// photo waits for the one already in flight.
private actor ThumbGate {
    enum Claim {
        case owner
        case duplicate
    }

    private var active = 0
    private let limit = 4
    private var slots: [CheckedContinuation<Void, Never>] = []
    private var owners: Set<String> = []
    private var waiting: [String: [CheckedContinuation<Void, Never>]] = [:]

    func claim(_ id: String) -> Claim {
        if owners.contains(id) {
            return .duplicate
        }
        owners.insert(id)
        return .owner
    }

    func wait(_ id: String) async {
        if !owners.contains(id) { return }
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            if !owners.contains(id) {
                continuation.resume()
                return
            }
            waiting[id, default: []].append(continuation)
        }
    }

    func enter() async {
        if active >= limit {
            await withCheckedContinuation { slots.append($0) }
        }
        active += 1
    }

    func leave(_ id: String) {
        active = max(active - 1, 0)
        owners.remove(id)
        if let next = slots.first {
            slots.removeFirst()
            next.resume()
        }
        let parked = waiting.removeValue(forKey: id) ?? []
        for continuation in parked {
            continuation.resume()
        }
    }
}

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
    private var waiting: Set<String> = []
    private let memoryCap = 300
    private let gate = ThumbGate()
    private var remoteBase: String?
    private var remoteToken: String?

    func useRemote(base: String, token: String, resetMemory: Bool = true) {
        let same = remoteBase == base && remoteToken == token
        remoteBase = base
        remoteToken = token
        if resetMemory && !same {
            images = [:]
            order = []
        }
    }

    func clearRemote() {
        remoteBase = nil
        remoteToken = nil
        images = [:]
        order = []
    }

    /// Where the paired movie of a Live Photo plays from.
    func liveMovieSource(for photo: LibraryPhoto, in photos: [LibraryPhoto]) -> MediaSource? {
        if let localID = photo.assetLocalID, photo.fileURL == nil {
            guard photo.mediaTypes.contains("live_photos") else { return nil }
            return .phoneLive(localID: localID)
        }
        guard let path = MediaPlayback.liveMoviePath(for: photo, in: photos) else { return nil }
        if let url = photo.fileURL {
            let movie = url.deletingLastPathComponent().appendingPathComponent((path as NSString).lastPathComponent)
            if FileManager.default.fileExists(atPath: movie.path) { return .file(movie) }
            let lower = url.deletingLastPathComponent().appendingPathComponent(((path as NSString).lastPathComponent as NSString).deletingPathExtension + ".mov")
            if FileManager.default.fileExists(atPath: lower.path) { return .file(lower) }
            return nil
        }
        guard let base = remoteBase, let token = remoteToken,
              let url = RemoteLibraryRequest.endpoint(
                base: base,
                path: "/v1/media",
                query: [("path", path)]
              )
        else { return nil }
        return .remote(url: url, token: token)
    }

    func mediaSource(for photo: LibraryPhoto) -> MediaSource? {
        if let localID = photo.assetLocalID, photo.fileURL == nil {
            return .phoneAsset(localID: localID)
        }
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

    /// The face picture the Mac already saved for one person, if it has one.
    func macFace(base: String, token: String, id: String) async -> CGImage? {
        await Task.detached(priority: .utility) {
            await Self.fetchFace(base: base, token: token, id: id)?.image
        }.value
    }

    /// A cover photo's preview by path, without looking it up in the catalog.
    func coverThumb(path: String) async -> CGImage? {
        if let cached = images[path] { return cached }
        guard let base = remoteBase, let token = remoteToken, !path.isEmpty else { return nil }
        let claim = await gate.claim(path)
        if claim == .duplicate {
            await gate.wait(path)
            return images[path]
        }
        await gate.enter()
        defer { Task { await gate.leave(path) } }
        let box = await Task.detached(priority: .utility) {
            await Self.fetchRemoteThumb(base: base, token: token, path: path)
        }.value
        if let box {
            remember(path, box.image)
        }
        return box?.image
    }

    /// A face picture saved on this device comes first. Only a face this device has not saved yet is asked for.
    nonisolated private static func fetchFace(base: String, token: String, id: String) async -> ThumbImage? {
        let store = PreviewStore.standard()
        if let data = store?.data(space: PreviewStore.faceSpace, key: id),
           let image = PreviewImage.decode(data, maxPixel: 300) {
            return ThumbImage(image)
        }
        guard let request = RemoteLibraryRequest.faceThumb(base: base, token: token, id: id),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let image = PreviewImage.decode(data, maxPixel: 300)
        else { return nil }
        store?.put(space: PreviewStore.faceSpace, key: id, data: data)
        return ThumbImage(image)
    }

    /// Tiles whose preview is not on this device and could not be fetched.
    @Published private(set) var unavailable: Set<String> = []
    /// Phone thumbnails already asked for again at the sharper size during this launch.
    nonisolated(unsafe) private static var upgradedPhoneThumbs: Set<String> = []

    func isUnavailable(_ id: String) -> Bool {
        unavailable.contains(id)
    }

    func loadThumb(_ photo: LibraryPhoto) async {
        if images[photo.id] != nil { return }
        let id = photo.id
        // Draw a preview this device already saved before any network or decode slot.
        if let cached = await Task.detached(priority: .userInitiated, operation: {
            Self.cachedThumb(photo)
        }).value {
            remember(id, cached.image)
            unavailable.remove(id)
            return
        }
        let claim = await gate.claim(id)
        if claim == .duplicate {
            await gate.wait(id)
            return
        }
        await gate.enter()
        defer { Task { await gate.leave(id) } }
        if images[id] != nil { return }
        let box: ThumbImage?
        if let url = photo.fileURL {
            box = await Task.detached(priority: .userInitiated) {
                Self.loadFileThumb(id: id, url: url)
            }.value
        } else if photo.assetLocalID != nil {
            if let rendered = await assetThumbnail?(photo) {
                box = ThumbImage(rendered)
                await Task.detached(priority: .utility) {
                    Self.savePhoneThumb(id: id, image: rendered)
                    if min(rendered.width, rendered.height) >= 390 {
                        Self.upgradedPhoneThumbs.insert(id)
                    }
                }.value
            } else {
                box = nil
            }
        } else if let base = remoteBase, let token = remoteToken {
            box = await Task.detached(priority: .userInitiated) {
                await Self.fetchRemoteThumb(base: base, token: token, path: id)
            }.value
        } else if let rendered = await assetThumbnail?(photo) {
            box = ThumbImage(rendered)
        } else {
            box = nil
        }
        if let box {
            remember(id, box.image)
            unavailable.remove(id)
        } else {
            if unavailable.count > 4000 { unavailable.removeAll() }
            unavailable.insert(id)
            if remoteBase != nil, photo.fileURL == nil, photo.assetLocalID == nil {
                if waiting.count > 3000 { waiting.removeAll() }
                waiting.insert(id)
            }
        }
    }

    nonisolated private static func cachedThumb(_ photo: LibraryPhoto) -> ThumbImage? {
        guard let store = PreviewStore.standard() else { return nil }
        if photo.assetLocalID != nil || photo.id.hasPrefix("phone:") {
            if let data = store.data(space: PreviewStore.phoneSpace, key: photo.id),
               let image = PreviewImage.decode(data, maxPixel: 1280),
               (PreviewImage.pixelShort(data) >= 390 || upgradedPhoneThumbs.contains(photo.id)) {
                return ThumbImage(image)
            }
            return nil
        }
        if photo.fileURL != nil { return nil }
        if let data = store.data(space: PreviewStore.photoSpace, key: photo.id),
           let image = PreviewImage.decode(data, maxPixel: 1280) {
            PreviewMetrics.note("shown")
            return ThumbImage(image)
        }
        return nil
    }

    nonisolated private static func savePhoneThumb(id: String, image: CGImage) {
        guard let store = PreviewStore.standard() else { return }
        let data = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(data as CFMutableData, UTType.jpeg.identifier as CFString, 1, nil) else { return }
        CGImageDestinationAddImage(dest, image, [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary)
        guard CGImageDestinationFinalize(dest) else { return }
        store.put(space: PreviewStore.phoneSpace, key: id, data: data as Data)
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

    /// A grid tile reads the preview this device saved. It never asks the Mac to
    /// make one and never reads an original. A preview this device dropped to
    /// stay under its size limit comes back one at a time.
    nonisolated private static func fetchRemoteThumb(base: String, token: String, path: String) async -> ThumbImage? {
        guard let store = PreviewStore.standard() else { return nil }
        if let data = store.data(space: PreviewStore.photoSpace, key: path), let image = PreviewImage.decode(data, maxPixel: 1280) {
            PreviewMetrics.note("shown")
            return ThumbImage(image)
        }
        PreviewMetrics.note("waiting")
        if let data = await PreviewRefetch.data(path: path, base: base, token: token, store: store),
           let image = PreviewImage.decode(data, maxPixel: 1280) {
            return ThumbImage(image)
        }
        return nil
    }

    /// Looks again for previews that were not saved yet when their tile first asked.
    func reloadWaiting() async {
        guard !waiting.isEmpty, let store = PreviewStore.standard() else { return }
        let ids = Array(waiting.prefix(400))
        let found = await Task.detached(priority: .utility) { () -> [(String, ThumbImage)] in
            ids.compactMap { id in
                guard let data = store.data(space: PreviewStore.photoSpace, key: id),
                      let image = PreviewImage.decode(data, maxPixel: 1280)
                else { return nil }
                return (id, ThumbImage(image))
            }
        }.value
        for (id, box) in found {
            waiting.remove(id)
            unavailable.remove(id)
            remember(id, box.image)
        }
    }

    /// The viewer shows the saved grid thumbnail first, then this screen preview.
    /// The preview is built on the server and kept in this phone's data folder.
    /// The phone does not open the original to make it.
    nonisolated private static func fetchRemoteFull(base: String, token: String, path: String) async -> CGImage? {
        guard let store = PreviewStore.standard() else { return nil }
        if let data = store.data(space: PreviewStore.screenSpace, key: path), let image = PreviewImage.decode(data, maxPixel: 2796) {
            return image
        }
        guard let request = PreviewNetwork.get(base: base, token: token, path: "/v1/previews/screen", query: [("path", path)], timeout: 30),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let image = PreviewImage.decode(data, maxPixel: 2796)
        else { return nil }
        store.put(space: PreviewStore.screenSpace, key: path, data: data)
        return image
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
        FileThumbnail.make(url: url)?.image
    }

    nonisolated private static func fileFull(url: URL) -> CGImage? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    nonisolated private static func readCache(id: String) -> CGImage? {
        #if os(iOS)
        if id.hasPrefix("lan:") || id.hasPrefix(ThumbnailDiskCache.fullPrefix) {
            return readPhoneCache(id: id)
        }
        #endif
        guard let root = try? AlbumenDataFolder.root() else { return nil }
        return ThumbDiskCache.read(dataRoot: root, id: id)
    }

    nonisolated private static func writeCache(id: String, image: CGImage) {
        #if os(iOS)
        if id.hasPrefix("lan:") || id.hasPrefix(ThumbnailDiskCache.fullPrefix) {
            writePhoneImage(id: id, image: image)
            return
        }
        #endif
        guard let root = try? AlbumenDataFolder.root() else { return }
        ThumbDiskCache.write(image, dataRoot: root, libraryPath: nil, id: id)
    }

    #if os(iOS)
    nonisolated private static func readPhoneCache(id: String) -> CGImage? {
        guard let directory = try? AlbumenDataFolder.cachesDirectory() else { return nil }
        var cache = ThumbnailDiskCache.load(directory: directory)
        let now = Int64((Date().timeIntervalSince1970 * 1000).rounded())
        guard let data = cache.read(id: id, nowMs: now, directory: directory),
              let source = CGImageSourceCreateWithData(data as CFData, nil)
        else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    nonisolated private static func writePhoneImage(id: String, image: CGImage) {
        let data = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(
            data as CFMutableData,
            UTType.jpeg.identifier as CFString,
            1,
            nil
        ) else { return }
        let props = [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary
        CGImageDestinationAddImage(dest, image, props)
        guard CGImageDestinationFinalize(dest) else { return }
        writePhoneBytes(id: id, data: data as Data)
    }

    nonisolated private static func writePhoneBytes(id: String, data: Data) {
        guard let directory = try? AlbumenDataFolder.cachesDirectory() else { return }
        var cache = ThumbnailDiskCache.load(directory: directory)
        let now = Int64((Date().timeIntervalSince1970 * 1000).rounded())
        cache.store(id: id, data: data, nowMs: now, directory: directory)
    }
    #endif
}
