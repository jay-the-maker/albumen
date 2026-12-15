// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One still in the grid. `fileURL` is a photo in a folder the person chose.
/// `assetLocalID` is an on-device photo. Albumen does not own either file.
struct LibraryPhoto: Identifiable, Hashable, Sendable {
    let id: String
    let name: String
    let date: Date?
    let day: String
    let fileURL: URL?
    let assetLocalID: String?
    var latitude: Double?
    var longitude: Double?
    var placeName: String?
    var kind: String
    var mediaTypes: [String]
    var pixelWidth: Int?
    var pixelHeight: Int?

    init(
        id: String,
        name: String,
        date: Date?,
        day: String,
        fileURL: URL?,
        assetLocalID: String?,
        latitude: Double? = nil,
        longitude: Double? = nil,
        placeName: String? = nil,
        kind: String = "photo",
        mediaTypes: [String] = [],
        pixelWidth: Int? = nil,
        pixelHeight: Int? = nil
    ) {
        self.id = id
        self.name = name
        self.date = date
        self.day = day
        self.fileURL = fileURL
        self.assetLocalID = assetLocalID
        self.latitude = latitude
        self.longitude = longitude
        self.placeName = placeName
        self.kind = kind
        self.mediaTypes = mediaTypes
        self.pixelWidth = pixelWidth
        self.pixelHeight = pixelHeight
    }

    var hasPlace: Bool {
        guard let latitude, let longitude else { return false }
        return latitude != 0 || longitude != 0
    }

    var stamp: String {
        guard let date else { return "No date" }
        return CaptureDate.isoStamp(date)
    }
}

struct LibraryEvent: Identifiable, Hashable, Sendable {
    let id: String
    let day: String
    let title: String
    let photos: [LibraryPhoto]
    /// Set when only the cover photo is loaded. The tile shows the whole day's count.
    var summaryCount: Int? = nil
    var summaryMixed = false

    init(day: String, photos: [LibraryPhoto]) {
        let id = day.isEmpty ? "undated" : day
        self.init(id: id, day: day, title: day.isEmpty ? "No date" : day, photos: photos)
    }

    init(id: String, day: String, title: String, photos: [LibraryPhoto]) {
        self.id = id
        self.day = day
        self.title = title
        self.photos = photos
    }

    /// A day known from the saved summary: the cover photo and the day's count.
    init(day: String, cover: LibraryPhoto, count: Int, mixed: Bool) {
        self.id = day.isEmpty ? "undated" : day
        self.day = day
        self.title = day.isEmpty ? "No date" : day
        self.photos = [cover]
        self.summaryCount = count
        self.summaryMixed = mixed
    }

    var countLabel: String {
        if let summaryCount {
            return PhotoCountText.line(summaryCount, mixed: summaryMixed)
        }
        return PhotoCountText.line(photos.count, mixed: MediaKind.isMixed(photos))
    }
}
