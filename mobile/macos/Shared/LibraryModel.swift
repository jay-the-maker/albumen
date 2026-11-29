// SPDX-License-Identifier: Apache-2.0

import Foundation

@MainActor
final class LibraryModel: ObservableObject {
    enum Section: String, Hashable {
        case events
        case photos
    }

    @Published var photos: [LibraryPhoto] = []
    @Published var status = "Choose a folder of photos. Albumen only reads it."
    @Published var section: Section = .events
    @Published var openDay: String?
    @Published var viewer: LibraryPhoto?
    @Published var sourceLabel = ""
    @Published var busy = false
    let thumbs = ThumbnailStore()

    var events: [LibraryEvent] {
        let groups = Dictionary(grouping: photos, by: \.day)
        return groups.keys.sorted { left, right in
            if left.isEmpty { return false }
            if right.isEmpty { return true }
            return left > right
        }.map { day in
            LibraryEvent(day: day, photos: groups[day] ?? [])
        }
    }

    func photos(on day: String) -> [LibraryPhoto] {
        photos.filter { $0.day == day }
    }

    var viewerList: [LibraryPhoto] {
        if let openDay {
            return photos(on: openDay)
        }
        return photos
    }

    func openFolder(_ url: URL) async {
        busy = true
        status = "Reading photos…"
        let outcome = await Task.detached { () -> Result<[LibraryPhoto], Error> in
            Result { try FolderLibrary.photos(in: url) }
        }.value
        busy = false
        switch outcome {
        case let .failure(error):
            photos = []
            sourceLabel = ""
            status = error.localizedDescription
        case let .success(items):
            photos = items
            sourceLabel = url.path
            let noun = items.count == 1 ? "photo" : "photos"
            status = items.isEmpty ? "No photos in this folder yet." : "\(items.count) \(noun). Read only."
            openDay = nil
            viewer = nil
            try? LibraryBookmark.save(url)
        }
    }

    func restoreFolder() async {
        guard let url = LibraryBookmark.restore() else { return }
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue else {
            status = "The saved folder is not there. Choose it again."
            return
        }
        await openFolder(url)
    }

    func show(assets: [LibraryPhoto], label: String) {
        photos = FolderLibrary.sortNewestFirst(assets)
        sourceLabel = label
        let noun = photos.count == 1 ? "photo" : "photos"
        status = photos.isEmpty ? "No photos to show." : "\(photos.count) \(noun). Read only."
        openDay = nil
        viewer = nil
    }
}
