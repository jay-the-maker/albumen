// SPDX-License-Identifier: Apache-2.0

import Photos
import SwiftUI
import UniformTypeIdentifiers

@main
struct AlbumenIOSApp: App {
    var body: some Scene {
        WindowGroup {
            IOSRoot()
        }
    }
}

struct IOSRoot: View {
    @StateObject private var model = LibraryModel()
    @State private var picking = false
    @State private var heldFolder: URL?

    var body: some View {
        LibraryScreen(model: model, chooseFolder: { picking = true }, chooseLibrary: showLibrary)
            .task { await restore() }
            .fileImporter(isPresented: $picking, allowedContentTypes: [.folder], allowsMultipleSelection: false) { result in
                guard case let .success(urls) = result, let url = urls.first else { return }
                _ = url.startAccessingSecurityScopedResource()
                heldFolder = url
                Task { await model.openFolder(url) }
            }
    }

    private func restore() async {
        if let url = LibraryBookmark.restore() {
            heldFolder = url
            await model.openFolder(url)
        }
    }

    private func showLibrary() {
        Task {
            let status = await Self.access()
            guard status == .authorized || status == .limited else {
                model.status = "Albumen can show a folder you choose, or the photos this iPhone allows it to read."
                return
            }
            model.busy = true
            model.status = "Reading photos…"
            let photos = Self.loadAssets()
            model.thumbs.assetThumbnail = { photo in
                await Self.image(photo, maxPixel: 480)
            }
            model.thumbs.assetFull = { photo in
                await Self.image(photo, maxPixel: 2400)
            }
            let label = status == .limited ? "Photos this iPhone allows Albumen to read" : "Photos on this iPhone"
            model.show(assets: photos, label: label)
            model.busy = false
        }
    }

    private static func access() async -> PHAuthorizationStatus {
        let current = PHPhotoLibrary.authorizationStatus(for: .readWrite)
        if current == .notDetermined {
            return await PHPhotoLibrary.requestAuthorization(for: .readWrite)
        }
        return current
    }

    private static func loadAssets() -> [LibraryPhoto] {
        let options = PHFetchOptions()
        options.sortDescriptors = [NSSortDescriptor(key: "creationDate", ascending: false)]
        let result = PHAsset.fetchAssets(with: .image, options: options)
        var items: [LibraryPhoto] = []
        items.reserveCapacity(result.count)
        result.enumerateObjects { asset, _, _ in
            let date = asset.creationDate
            let day = date.map(CaptureDate.isoDay) ?? ""
            items.append(
                LibraryPhoto(
                    id: asset.localIdentifier,
                    name: day.isEmpty ? "Photo" : day,
                    date: date,
                    day: day,
                    fileURL: nil,
                    assetLocalID: asset.localIdentifier
                )
            )
        }
        return items
    }

    /// A preview for the grid or the viewer. The asset is not changed.
    private static func image(_ photo: LibraryPhoto, maxPixel: CGFloat) async -> CGImage? {
        guard let id = photo.assetLocalID else { return nil }
        let asset = PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject
        guard let asset else { return nil }
        return await withCheckedContinuation { continuation in
            let options = PHImageRequestOptions()
            options.deliveryMode = .highQualityFormat
            options.resizeMode = .fast
            options.isNetworkAccessAllowed = true
            options.isSynchronous = false
            var resumed = false
            PHImageManager.default().requestImage(
                for: asset,
                targetSize: CGSize(width: maxPixel, height: maxPixel),
                contentMode: .aspectFit,
                options: options
            ) { image, _ in
                guard !resumed else { return }
                resumed = true
                continuation.resume(returning: image?.cgImage)
            }
        }
    }
}
