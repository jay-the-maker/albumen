// SPDX-License-Identifier: Apache-2.0

import CryptoKit
import Foundation
import ImageIO
import Photos
import UniformTypeIdentifiers

/// Brings this iPhone's own Photos library into the library view.
///
/// Read only. This type never creates a Photos change request and never
/// uploads anything. It reads each original once, in the background, to make
/// a SHA-256, and asks the Mac's ledger which fingerprints it already holds.
@MainActor
final class PhoneLibrary: NSObject, @unchecked Sendable, PHPhotoLibraryChangeObserver {
    private var watchingPhotos = false
    private var changeDebounce: Task<Void, Never>?

    /// A new photo or video, while the app is open, is read and fingerprinted soon after it appears.
    nonisolated func photoLibraryDidChange(_ changeInstance: PHChange) {
        Task { @MainActor in
            self.changeDebounce?.cancel()
            self.changeDebounce = Task { @MainActor in
                try? await Task.sleep(nanoseconds: 1_500_000_000)
                guard !Task.isCancelled else { return }
                await self.refresh(force: true)
            }
        }
    }

    private func watchPhotosIfAllowed() {
        guard !watchingPhotos else { return }
        let status = PHPhotoLibrary.authorizationStatus(for: .readWrite)
        guard status == .authorized || status == .limited else { return }
        PHPhotoLibrary.shared().register(self)
        watchingPhotos = true
    }
    private weak var model: LibraryModel?
    private var photos: [LibraryPhoto] = []
    private var entries: [Entry] = []
    private var fingerprints: [String: PhoneFingerprint] = [:]
    private var ledger = BackupLedgerKnowledge()
    private var enumeratedAt = Date.distantPast
    private var enumerating = false
    private var hashing: Task<Void, Never>?
    private var hashingRunning = false
    private var unreadable: Set<String> = []
    private var asking = false
    private var lastAsked = Date.distantPast
    private var lastSaved = Date.distantPast
    private var directory: URL?

    struct Entry: Sendable {
        var photoID: String
        var localID: String
        var modifiedMs: Int64
    }

    func attach(_ model: LibraryModel) {
        self.model = model
        directory = try? AlbumenDataFolder.root()
        model.requestPhoneAccess = { [weak self] in
            Task { @MainActor in await self?.askForAccess() }
        }
        model.onMacShown = { [weak self] in
            Task { @MainActor in await self?.refresh(force: false) }
        }
        model.onMacOnline = { [weak self] in
            Task { @MainActor in await self?.askLedger(includeAbsent: true, minimumGap: 20) }
        }
        model.thumbs.assetThumbnail = { photo in
            await Self.image(photo, maxPixel: 1920, sharp: true)
        }
        model.thumbs.assetFull = { photo in
            await Self.image(photo, maxPixel: 2400, sharp: true)
        }
    }

    /// Called once the first frame is up. Reading Photos never blocks launch.
    func start() async {
        guard let model else { return }
        watchPhotosIfAllowed()
        switch PHPhotoLibrary.authorizationStatus(for: .readWrite) {
        case .authorized, .limited:
            model.setPhoneAccess(.allowed)
            await refresh(force: true)
        case .notDetermined:
            model.setPhoneAccess(.askable)
        default:
            model.setPhoneAccess(.denied)
        }
    }

    private func askForAccess() async {
        let status = await PHPhotoLibrary.requestAuthorization(for: .readWrite)
        if status == .authorized || status == .limited {
            model?.setPhoneAccess(.allowed)
            await refresh(force: true)
        } else {
            model?.setPhoneAccess(.denied)
        }
    }

    func refresh(force: Bool) async {
        guard let model, !model.browsingPhonePhotos, !enumerating else { return }
        guard model.phoneAccess == .allowed else { return }
        if !force, !photos.isEmpty, Date().timeIntervalSince(enumeratedAt) < 30 {
            if !model.hasPhonePhotos { model.setPhonePhotos(photos) }
            return
        }
        enumerating = true
        defer { enumerating = false }
        let found = await Task.detached(priority: .utility) { Self.enumerate() }.value
        photos = found.photos
        entries = found.entries
        enumeratedAt = Date()
        if force { unreadable = [] }
        if fingerprints.isEmpty, let directory {
            let loaded = await Task.detached(priority: .utility) { () -> ([String: PhoneFingerprint], BackupLedgerKnowledge) in
                (PhoneBackupStore.loadFingerprints(directory: directory), PhoneBackupStore.loadLedger(directory: directory))
            }.value
            fingerprints = loaded.0.filter { $0.value.originalOnPhone }
            ledger = loaded.1
        }
        let live = Set(entries.map(\.photoID))
        if fingerprints.keys.contains(where: { !live.contains($0) }) {
            fingerprints = fingerprints.filter { live.contains($0.key) }
        }
        model.setPhonePhotos(photos)
        let upgrade = photos
        Task.detached(priority: .utility) {
            await Self.upgradeSmallPhoneThumbs(upgrade)
        }
        publishStatuses()
        startHashing()
        await askLedger(includeAbsent: true, minimumGap: 20)
    }

    private func publishStatuses() {
        let ids = photos.map(\.id)
        let known = fingerprints
        let answers = ledger
        model?.setPhoneStatuses(BackupClassifier.statuses(ids: ids, fingerprints: known, ledger: answers))
        model?.setPhoneShownByMac(CatalogMerge.shownByMac(ids: ids, fingerprints: known, ledger: answers))
    }

    private func startHashing() {
        let todo = entries.filter { entry in
            if unreadable.contains(entry.photoID) { return false }
            guard let known = fingerprints[entry.photoID] else { return true }
            return !known.isCurrent(modifiedMs: entry.modifiedMs)
        }
        guard !todo.isEmpty, !hashingRunning else { return }
        hashingRunning = true
        hashing = Task.detached(priority: .utility) { [weak self] in
            var index = 0
            while index < todo.count, !Task.isCancelled {
                let chunk = Array(todo[index..<min(index + 40, todo.count)])
                index += chunk.count
                let batch = await Self.fingerprint(chunk)
                if Task.isCancelled { return }
                await self?.absorb(batch, asked: chunk.map(\.photoID))
            }
            await self?.finishedHashing()
        }
    }

    private func absorb(_ batch: [String: PhoneFingerprint], asked: [String]) async {
        for id in asked where batch[id] == nil {
            unreadable.insert(id)
        }
        for (id, value) in batch {
            fingerprints[id] = value
        }
        publishStatuses()
        if Date().timeIntervalSince(lastSaved) > 5 {
            await save()
        }
        await askLedger(includeAbsent: false, minimumGap: 8)
    }

    private func finishedHashing() async {
        hashingRunning = false
        await save()
        await askLedger(includeAbsent: false, minimumGap: 0)
        startHashing()
    }

    private func save() async {
        lastSaved = Date()
        guard let directory else { return }
        let prints = fingerprints
        let known = ledger
        await Task.detached(priority: .utility) {
            try? PhoneBackupStore.saveFingerprints(prints, directory: directory)
            try? PhoneBackupStore.saveLedger(known, directory: directory)
        }.value
    }

    /// Asks the Mac which fingerprints its upload ledger or its library index
    /// holds. The question is read only: fingerprints in, the ones it holds out.
    private func askLedger(includeAbsent: Bool, minimumGap: TimeInterval) async {
        guard let model, !asking, model.linkState == .online, let paired = model.pairedDevice else { return }
        let indexDone = model.backup.index?.complete ?? false
        let gap = indexDone ? minimumGap : max(minimumGap, 10)
        guard Date().timeIntervalSince(lastAsked) >= gap else { return }
        let wanted = BackupClassifier.hashesToAsk(fingerprints: fingerprints, ledger: ledger, includeAbsent: includeAbsent)
        if wanted.isEmpty, indexDone { return }
        asking = true
        defer {
            asking = false
            lastAsked = Date()
        }
        var changed = false
        let slices: [[String]] = wanted.isEmpty
            ? [[]]
            : stride(from: 0, to: wanted.count, by: 500).map { Array(wanted[$0..<min($0 + 500, wanted.count)]) }
        for slice in slices {
            switch await Self.ask(base: paired.baseURL, token: paired.token, hashes: slice) {
            case let .answered(answer):
                model.setIndexProgress(answer.index)
                ledger.record(
                    asked: slice,
                    present: answer.present,
                    ledger: answer.ledger,
                    indexComplete: answer.index?.complete ?? false,
                    at: Int64(Date().timeIntervalSince1970 * 1000)
                )
                if let indexed = answer.indexed {
                    ledger.recordLibraryIndex(asked: slice, indexed: indexed)
                }
                changed = true
                model.setBackupNote("")
            case let .refused(note):
                model.setBackupNote(note)
                if changed { publishStatuses() }
                return
            case .unreachable:
                if changed { publishStatuses() }
                return
            }
        }
        if changed {
            publishStatuses()
            await save()
        }
        PhoneBackupRunner.shared.schedule(reason: "ledger checked", delay: 1)
    }

    // MARK: Photos reads

    nonisolated private static func enumerate() -> (photos: [LibraryPhoto], entries: [Entry]) {
        let options = PHFetchOptions()
        options.sortDescriptors = [NSSortDescriptor(key: "creationDate", ascending: false)]
        options.includeHiddenAssets = false
        let result = PHAsset.fetchAssets(with: options)
        var photos: [LibraryPhoto] = []
        var entries: [Entry] = []
        photos.reserveCapacity(result.count)
        entries.reserveCapacity(result.count)
        result.enumerateObjects { asset, _, _ in
            guard asset.mediaType == .image || asset.mediaType == .video else { return }
            let date = asset.creationDate
            let info = PhoneAssetInfo(
                localID: asset.localIdentifier,
                created: date,
                isVideo: asset.mediaType == .video,
                panorama: asset.mediaSubtypes.contains(.photoPanorama),
                screenshot: asset.mediaSubtypes.contains(.photoScreenshot),
                livePhoto: asset.mediaSubtypes.contains(.photoLive),
                slowMotion: asset.mediaSubtypes.contains(.videoHighFrameRate),
                spatial: asset.mediaSubtypes.contains(.spatialMedia)
            )
            let photo = info.libraryPhoto(day: date.map(CaptureDate.isoDay) ?? "")
            photos.append(photo)
            let modified = asset.modificationDate ?? date ?? Date(timeIntervalSince1970: 0)
            entries.append(Entry(photoID: photo.id, localID: asset.localIdentifier, modifiedMs: Int64(modified.timeIntervalSince1970 * 1000)))
        }
        return (photos, entries)
    }

    nonisolated private static func fingerprint(_ chunk: [Entry]) async -> [String: PhoneFingerprint] {
        let found = PHAsset.fetchAssets(withLocalIdentifiers: chunk.map(\.localID), options: nil)
        var byID: [String: PHAsset] = [:]
        found.enumerateObjects { asset, _, _ in
            byID[asset.localIdentifier] = asset
        }
        var out: [String: PhoneFingerprint] = [:]
        for entry in chunk {
            if Task.isCancelled { break }
            guard let asset = byID[entry.localID] else { continue }
            if let value = await hash(asset, modifiedMs: entry.modifiedMs) {
                out[entry.photoID] = value
            }
        }
        return out
    }

    private final class Digest: @unchecked Sendable {
        var hasher = SHA256()
        var bytes: Int64 = 0
    }

    /// The same resource PhoneBackup would send: the original still or video.
    nonisolated private static func hash(_ asset: PHAsset, modifiedMs: Int64) async -> PhoneFingerprint? {
        let resources = PHAssetResource.assetResources(for: asset)
        let original = resources.first { $0.type == .photo || $0.type == .video }
            ?? resources.first { $0.type == .fullSizePhoto || $0.type == .fullSizeVideo }
        guard let original else {
            return PhoneFingerprint(sha256: nil, bytes: 0, modifiedMs: modifiedMs, originalOnPhone: false)
        }
        let options = PHAssetResourceRequestOptions()
        options.isNetworkAccessAllowed = false
        let digest = Digest()
        let failure: Error? = await withCheckedContinuation { continuation in
            PHAssetResourceManager.default().requestData(
                for: original,
                options: options,
                dataReceivedHandler: { data in
                    digest.hasher.update(data: data)
                    digest.bytes += Int64(data.count)
                },
                completionHandler: { error in continuation.resume(returning: error) }
            )
        }
        if let failure {
            let error = failure as NSError
            if error.domain == PHPhotosErrorDomain, error.code == PHPhotosError.networkAccessRequired.rawValue {
                return PhoneFingerprint(sha256: nil, bytes: 0, modifiedMs: modifiedMs, originalOnPhone: false)
            }
            return nil
        }
        let sha = digest.hasher.finalize().map { String(format: "%02x", $0) }.joined()
        return PhoneFingerprint(sha256: sha, bytes: digest.bytes, modifiedMs: modifiedMs, originalOnPhone: true)
    }

    struct Answer: Sendable {
        var present: Set<String>
        /// The subset the upload ledger holds. Nil when the Mac does not say.
        var ledger: Set<String>?
        var index: FingerprintProgress?
        /// The subset the Mac's library index holds. Nil when the Mac does not say.
        var indexed: Set<String>?
    }

    enum LedgerAnswer {
        case answered(Answer)
        case refused(String)
        case unreachable
    }

    nonisolated private static func ask(base: String, token: String, hashes: [String]) async -> LedgerAnswer {
        var root = base.trimmingCharacters(in: .whitespacesAndNewlines)
        while root.hasSuffix("/") { root.removeLast() }
        guard let url = URL(string: root + "/v1/originals/check") else { return .unreachable }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 15
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try? JSONSerialization.data(withJSONObject: ["sha256": hashes])
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse
        else { return .unreachable }
        switch http.statusCode {
        case 200:
            guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                  let rows = object["present"] as? [String]
            else { return .unreachable }
            var ledgerHeld: Set<String>?
            if let sources = object["sources"] as? [String: [String]] {
                ledgerHeld = Set(sources.filter { $0.value.contains("ledger") }.keys.map { $0.lowercased() })
            }
            var indexedHeld: Set<String>?
            if let sources = object["sources"] as? [String: [String]] {
                indexedHeld = Set(sources.filter { $0.value.contains("index") }.keys.map { $0.lowercased() })
            }
            return .answered(Answer(
                present: Set(rows.map { $0.lowercased() }),
                ledger: ledgerHeld,
                index: FingerprintProgress(json: object["index"] as? [String: Any]),
                indexed: indexedHeld
            ))
        case 403:
            return .refused("This iPhone is not a Source in Devices & Roles, so it cannot ask \(ConnectionCopy.host(LibraryHostName.paired())) what is backed up.")
        default:
            return .refused("The archive on \(ConnectionCopy.host(LibraryHostName.paired())) is not available right now, so backup status is not checked yet.")
        }
    }

    /// A preview for the grid or the viewer. The asset is not changed.

    /// Rewrite saved phone tiles whose shorter side is below a 3x grid tile.
    /// Photos supplies the thumbnail at the requested size. Originals are not decoded in a loop.
    nonisolated private static func upgradeSmallPhoneThumbs(_ photos: [LibraryPhoto]) async {
        guard let store = PreviewStore.standard() else { return }
        for photo in photos {
            if Task.isCancelled { return }
            guard photo.assetLocalID != nil else { continue }
            guard let data = store.data(space: PreviewStore.phoneSpace, key: photo.id) else { continue }
            if PreviewImage.pixelShort(data) >= 390 { continue }
            guard let image = await image(photo, maxPixel: 1920, sharp: true) else { continue }
            if min(image.width, image.height) < 390, let data = store.data(space: PreviewStore.phoneSpace, key: photo.id), PreviewImage.pixelShort(data) >= min(image.width, image.height) {
                continue
            }
            let encoded = NSMutableData()
            guard let dest = CGImageDestinationCreateWithData(encoded as CFMutableData, UTType.jpeg.identifier as CFString, 1, nil) else { continue }
            CGImageDestinationAddImage(dest, image, [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary)
            guard CGImageDestinationFinalize(dest) else { continue }
            store.put(space: PreviewStore.phoneSpace, key: photo.id, data: encoded as Data)
        }
    }

    nonisolated static func image(_ photo: LibraryPhoto, maxPixel: CGFloat, sharp: Bool = false) async -> CGImage? {
        guard let id = photo.assetLocalID,
              let asset = PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject
        else { return nil }
        let image: CGImage? = await withCheckedContinuation { continuation in
            let options = PHImageRequestOptions()
            options.deliveryMode = sharp ? .highQualityFormat : .opportunistic
            options.resizeMode = sharp ? .exact : .fast
            options.isNetworkAccessAllowed = true
            options.isSynchronous = false
            var resumed = false
            PHImageManager.default().requestImage(
                for: asset,
                targetSize: Self.targetSize(for: asset, shortEdge: max(maxPixel, 640)),
                contentMode: .aspectFit,
                options: options
            ) { image, info in
                guard !resumed else { return }
                let degraded = (info?[PHImageResultIsDegradedKey] as? Bool) ?? false
                if sharp, degraded {
                    return
                }
                if let image, let cg = image.cgImage {
                    resumed = true
                    continuation.resume(returning: cg)
                    return
                }
                if !degraded {
                    resumed = true
                    continuation.resume(returning: image?.cgImage)
                }
            }
        }
        guard let image else { return nil }
        if min(image.width, image.height) < 390 {
            return Self.scaleShortEdge(image, to: 390) ?? image
        }
        return image
    }

    /// Ask Photos for a size whose shorter side is shortEdge, so a wide or tall photo is not limited by its long edge.
    nonisolated private static func targetSize(for asset: PHAsset, shortEdge: CGFloat) -> CGSize {
        let width = CGFloat(max(asset.pixelWidth, 1))
        let height = CGFloat(max(asset.pixelHeight, 1))
        let short = min(width, height)
        let scale = shortEdge / short
        if scale >= 1 { return CGSize(width: width, height: height) }
        return CGSize(width: (width * scale).rounded(), height: (height * scale).rounded())
    }

    nonisolated private static func scaleShortEdge(_ image: CGImage, to shortEdge: Int) -> CGImage? {
        let short = min(image.width, image.height)
        guard short > 0, short < shortEdge else { return image }
        let scale = CGFloat(shortEdge) / CGFloat(short)
        let width = Int((CGFloat(image.width) * scale).rounded())
        let height = Int((CGFloat(image.height) * scale).rounded())
        guard let space = image.colorSpace ?? CGColorSpace(name: CGColorSpace.sRGB),
              let ctx = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { return nil }
        ctx.interpolationQuality = .high
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        return ctx.makeImage()
    }
}

