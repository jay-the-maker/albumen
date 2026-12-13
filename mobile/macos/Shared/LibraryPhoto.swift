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

    var countLabel: String {
        PhotoCountText.line(photos.count, mixed: MediaKind.isMixed(photos))
    }
}
