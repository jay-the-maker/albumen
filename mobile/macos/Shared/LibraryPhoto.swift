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

    init(
        id: String,
        name: String,
        date: Date?,
        day: String,
        fileURL: URL?,
        assetLocalID: String?,
        latitude: Double? = nil,
        longitude: Double? = nil,
        placeName: String? = nil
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
    var id: String { day }
    let day: String
    let photos: [LibraryPhoto]

    var title: String { day.isEmpty ? "No date" : day }

    var countLabel: String {
        let noun = photos.count == 1 ? "photo" : "photos"
        return "\(photos.count) \(noun)"
    }
}
