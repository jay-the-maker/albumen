// SPDX-License-Identifier: Apache-2.0

import Foundation

/// A favorite or a star rating. It lives in Albumen's data folder.
struct PhotoMark: Equatable, Sendable {
    var favorite: Bool
    var rating: Int?
    var flagged: Bool = false
    var updated: String

    static let empty = PhotoMark(favorite: false, rating: nil, flagged: false, updated: "")
}

enum AnnotationError: Error, Equatable, Sendable {
    case rating
    case path
    case insideLibrary
    case unreadable
}

/// `annotations/<library-key>.json` under the data folder. The photo folder
/// is never a destination.
enum AnnotationStore {
    static func file(dataRoot: URL, libraryPath: String) -> URL {
        dataRoot
            .appendingPathComponent("annotations", isDirectory: true)
            .appendingPathComponent(LibraryIdentity.key(libraryPath) + ".json")
    }

    static func load(dataRoot: URL, libraryPath: String) -> [String: PhotoMark] {
        let url = file(dataRoot: dataRoot, libraryPath: libraryPath)
        guard let data = try? Data(contentsOf: url) else { return [:] }
        return decodeItems(data)
    }

    static func update(
        dataRoot: URL,
        libraryPath: String,
        relativePath: String,
        favorite: Bool?,
        rating: Int?,
        flagged: Bool? = nil
    ) throws -> PhotoMark {
        if rejected(relativePath) {
            throw AnnotationError.path
        }
        if let rating, rating < 0 || rating > 5 {
            throw AnnotationError.rating
        }
        if insideLibrary(dataRoot: dataRoot, libraryPath: libraryPath) {
            throw AnnotationError.insideLibrary
        }
        var items = load(dataRoot: dataRoot, libraryPath: libraryPath)
        var mark = items[relativePath] ?? .empty
        if let favorite {
            mark.favorite = favorite
        }
        if let rating {
            mark.rating = rating
        }
        if let flagged {
            mark.flagged = flagged
        }
        if favorite != nil || rating != nil || flagged != nil {
            mark.updated = stamp(Date())
            items[relativePath] = mark
            try write(items, dataRoot: dataRoot, libraryPath: libraryPath)
        }
        return mark
    }

    static func rejected(_ relative: String) -> Bool {
        if relative.isEmpty || relative.count > 4096 || relative.contains("\0") {
            return true
        }
        let normalized = relative.replacingOccurrences(of: "\\", with: "/")
        var parts = normalized.split(separator: "/", omittingEmptySubsequences: false).map(String.init)
        if normalized.hasPrefix("/"), parts.first?.isEmpty == true {
            parts.removeFirst()
        }
        if parts.isEmpty { return true }
        return parts.contains { $0.isEmpty || $0 == "." || $0 == ".." }
    }

    static func decodeItems(_ data: Data) -> [String: PhotoMark] {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return [:]
        }
        let rows = object["items"] as? [String: Any] ?? object
        var items: [String: PhotoMark] = [:]
        for (path, value) in rows {
            if rejected(path) { continue }
            guard let record = value as? [String: Any] else { continue }
            let favorite = record["favorite"] as? Bool ?? false
            let rating = intField(record["rating"]).flatMap { $0 >= 0 && $0 <= 5 ? $0 : nil }
            let flagged = record["flagged"] as? Bool ?? false
            let updated = record["updated"] as? String ?? ""
            items[path] = PhotoMark(favorite: favorite, rating: rating, flagged: flagged, updated: updated)
        }
        return items
    }

    static func stamp(_ date: Date) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        return formatter.string(from: date)
    }

    private static func write(_ items: [String: PhotoMark], dataRoot: URL, libraryPath: String) throws {
        if insideLibrary(dataRoot: dataRoot, libraryPath: libraryPath) {
            throw AnnotationError.insideLibrary
        }
        var rows: [String: [String: Any]] = [:]
        for (path, mark) in items {
            var record: [String: Any] = [
                "favorite": mark.favorite,
                "flagged": mark.flagged,
                "updated": mark.updated,
            ]
            if let rating = mark.rating {
                record["rating"] = rating
            } else {
                record["rating"] = NSNull()
            }
            rows[path] = record
        }
        let payload: [String: Any] = ["version": 1, "items": rows]
        let data = try JSONSerialization.data(withJSONObject: payload, options: [.prettyPrinted, .sortedKeys])
        let url = file(dataRoot: dataRoot, libraryPath: libraryPath)
        let directory = url.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let temporary = directory.appendingPathComponent(".\(url.lastPathComponent).\(UUID().uuidString).tmp")
        try data.write(to: temporary, options: .atomic)
        if FileManager.default.fileExists(atPath: url.path) {
            _ = try FileManager.default.replaceItemAt(url, withItemAt: temporary)
        } else {
            try FileManager.default.moveItem(at: temporary, to: url)
        }
    }

    private static func insideLibrary(dataRoot: URL, libraryPath: String) -> Bool {
        let library = LibraryIdentity.canonical(libraryPath)
        guard library.hasPrefix("/") else { return false }
        let data = LibraryIdentity.canonical(dataRoot.path)
        if data == library { return true }
        return data.hasPrefix(library.hasSuffix("/") ? library : library + "/")
    }

    private static func intField(_ value: Any?) -> Int? {
        if let number = value as? Int { return number }
        if let number = value as? NSNumber, !(value is Bool) { return number.intValue }
        return nil
    }
}

/// JSON from `GET /v1/annotations` and `POST /v1/annotations`.
enum AnnotationDecoder {
    static func items(from data: Data) -> [String: PhotoMark] {
        AnnotationStore.decodeItems(data)
    }

    static func record(from data: Data) -> (path: String, mark: PhotoMark)? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return nil
        }
        let path = object["path"] as? String ?? ""
        guard !path.isEmpty else { return nil }
        let favorite = object["favorite"] as? Bool ?? false
        let flagged = object["flagged"] as? Bool ?? false
        let rating: Int?
        if let number = object["rating"] as? Int {
            rating = number
        } else if let number = object["rating"] as? NSNumber, !(object["rating"] is Bool) {
            rating = number.intValue
        } else {
            rating = nil
        }
        let updated = object["updated"] as? String ?? ""
        return (path, PhotoMark(favorite: favorite, rating: rating, flagged: flagged, updated: updated))
    }
}
