// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One sidecar beside a photo. The preview is at most 64 KiB of UTF-8 text.
struct SidecarFile: Equatable, Sendable {
    var filename: String
    var relativePath: String
    var kind: String
    var sizeBytes: Int
    var sha256: String
    var preview: String
}

/// Merged fields from `.albumen.json` and `.xmp`, plus the sidecars themselves.
struct SidecarReport: Equatable, Sendable {
    var relativePath: String
    var size: Int
    var sha256: String?
    var caption: String?
    var keywords: [String]
    var rating: Int?
    var restoredDate: String?
    var latitude: Double?
    var longitude: Double?
    var sidecars: [SidecarFile]

    static let previewCap = 64 * 1024

    static func decode(_ data: Data) -> SidecarReport? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return nil
        }
        let path = object["relative_path"] as? String ?? ""
        guard !path.isEmpty else { return nil }
        return SidecarReport(
            relativePath: path,
            size: intField(object["size"]) ?? 0,
            sha256: object["sha256"] as? String,
            caption: stringField(object["caption"]),
            keywords: stringList(object["keywords"]),
            rating: intField(object["rating"]).flatMap { (0...5).contains($0) ? $0 : nil },
            restoredDate: stringField(object["restored_date"]),
            latitude: object["gps"].flatMap { pair($0, "lat") },
            longitude: object["gps"].flatMap { pair($0, "lon") },
            sidecars: sidecarList(object["sidecars"])
        )
    }

    /// Read sidecars beside `relativePath` inside `libraryRoot`. The folder is
    /// only read. A path that climbs out returns nil.
    static func read(libraryRoot: URL, relativePath: String) -> SidecarReport? {
        if AnnotationStore.rejected(relativePath) && !relativePath.hasPrefix("/") {
            return nil
        }
        if relativePath.contains("..") { return nil }
        let root = libraryRoot.standardizedFileURL
        let photo = root.appendingPathComponent(relativePath).standardizedFileURL
        let prefix = root.path.hasSuffix("/") ? root.path : root.path + "/"
        guard photo.path == root.path || photo.path.hasPrefix(prefix) else { return nil }
        return inspect(photo: photo, relativePath: relativePath, libraryRoot: root)
    }

    /// Sidecars in the same directory as `file`. Symbolic links are skipped.
    static func readBeside(_ file: URL) -> SidecarReport? {
        let photo = file.standardizedFileURL
        let root = photo.deletingLastPathComponent()
        return inspect(photo: photo, relativePath: photo.lastPathComponent, libraryRoot: root)
    }

    private static func inspect(photo: URL, relativePath: String, libraryRoot: URL) -> SidecarReport? {
        guard let values = try? photo.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey]),
              values.isSymbolicLink != true,
              values.isRegularFile == true
        else { return nil }
        let size = values.fileSize ?? 0
        let cheap = size <= 8 * 1024 * 1024
        let sha = cheap ? hashFile(photo) : nil
        let found = discover(photo: photo, relativePath: relativePath, libraryRoot: libraryRoot)
        var merged = Merged()
        for item in found where item.kind == "xmp" {
            applyXMP(item.preview, into: &merged)
        }
        for item in found where item.kind == "albumen_json" {
            if let data = item.preview.data(using: .utf8),
               let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
            {
                applyAlbumen(object, into: &merged)
            }
        }
        if merged.latitude == 0.0, merged.longitude == 0.0 {
            merged.latitude = nil
            merged.longitude = nil
        }
        return SidecarReport(
            relativePath: relativePath,
            size: size,
            sha256: sha,
            caption: merged.caption,
            keywords: merged.keywords,
            rating: merged.rating,
            restoredDate: merged.restoredDate,
            latitude: merged.latitude,
            longitude: merged.longitude,
            sidecars: found.map {
                SidecarFile(
                    filename: $0.filename,
                    relativePath: $0.relativePath,
                    kind: $0.kind,
                    sizeBytes: $0.sizeBytes,
                    sha256: $0.sha256,
                    preview: $0.preview
                )
            }
        )
    }

    private struct Found {
        var filename: String
        var relativePath: String
        var kind: String
        var sizeBytes: Int
        var sha256: String
        var preview: String
    }

    private struct Merged {
        var caption: String?
        var keywords: [String] = []
        var rating: Int?
        var restoredDate: String?
        var latitude: Double?
        var longitude: Double?
    }

    private static func discover(photo: URL, relativePath: String, libraryRoot: URL) -> [Found] {
        let directory = photo.deletingLastPathComponent()
        let photoName = photo.lastPathComponent
        guard let urls = try? FileManager.default.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey],
            options: [.skipsHiddenFiles]
        ) else { return [] }
        let parent = parentPath(relativePath)
        var found: [Found] = []
        for url in urls {
            let name = url.lastPathComponent
            if name == photoName { continue }
            guard let kind = sidecarKind(photoName: photoName, candidate: name) else { continue }
            guard let values = try? url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey]),
                  values.isSymbolicLink != true,
                  values.isRegularFile == true
            else { continue }
            let resolved = url.standardizedFileURL
            let prefix = libraryRoot.standardizedFileURL.path
            let rootPrefix = prefix.hasSuffix("/") ? prefix : prefix + "/"
            guard resolved.path == prefix || resolved.path.hasPrefix(rootPrefix) else { continue }
            guard let hashed = hashAndPreview(resolved) else { continue }
            let relative = parent.isEmpty ? name : parent + "/" + name
            let resolvedKind = kind == "json_beside" ? classifyJSON(hashed.preview) : kind
            found.append(
                Found(
                    filename: name,
                    relativePath: relative,
                    kind: resolvedKind,
                    sizeBytes: values.fileSize ?? hashed.size,
                    sha256: hashed.sha,
                    preview: hashed.preview
                )
            )
        }
        return found.sorted {
            kindOrder($0.kind) == kindOrder($1.kind) ? $0.filename < $1.filename : kindOrder($0.kind) < kindOrder($1.kind)
        }
    }

    private static func kindOrder(_ kind: String) -> Int {
        switch kind {
        case "albumen_json": return 0
        case "xmp": return 1
        case "aae": return 2
        case "takeout_json": return 3
        default: return 4
        }
    }

    private static func sidecarKind(photoName: String, candidate: String) -> String? {
        let photo = photoName.lowercased()
        let name = candidate.lowercased()
        let stem = photoName.split(separator: ".").dropLast().joined(separator: ".").lowercased()
        let stemName = stem.isEmpty ? photo : stem
        if name == photo + ".albumen.json" || name == stemName + ".albumen.json" {
            return "albumen_json"
        }
        if let base = name.dropSuffix(".xmp"), base == photo || base == stemName {
            return "xmp"
        }
        if let base = name.dropSuffix(".aae"), base == photo || base == stemName {
            return "aae"
        }
        if name == photo + ".json" || name == photo + ".supplemental-metadata.json" {
            return "json_beside"
        }
        return nil
    }

    private static func classifyJSON(_ preview: String) -> String {
        guard let data = preview.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return "other" }
        if object["photoTakenTime"] != nil || object["geoData"] != nil {
            return "takeout_json"
        }
        return "other"
    }

    private static func applyAlbumen(_ object: [String: Any], into merged: inout Merged) {
        if let caption = stringField(object["caption"]) ?? stringField(object["description"]) {
            merged.caption = caption
        }
        for word in stringList(object["keywords"]) + stringList(object["tags"]) {
            pushUnique(&merged.keywords, word)
        }
        if let rating = intField(object["rating"]), (0...5).contains(rating) {
            merged.rating = rating
        }
        if let date = stringField(object["restored_date"]) ?? stringField(object["photoTakenTimeUtc"]) {
            merged.restoredDate = date
        }
        if let lat = pair(object["gps"] ?? object, "lat") ?? pair(object, "latitude"),
           let lon = pair(object["gps"] ?? object, "lon") ?? pair(object, "longitude")
        {
            merged.latitude = lat
            merged.longitude = lon
        }
    }

    private static func applyXMP(_ text: String, into merged: inout Merged) {
        if merged.caption == nil {
            merged.caption = firstText(text, local: "description") ?? firstText(text, local: "title")
        }
        for word in texts(text, local: "subject") {
            pushUnique(&merged.keywords, word)
        }
        if merged.rating == nil, let raw = field(text, local: "Rating"), let rating = Int(raw), (0...5).contains(rating) {
            merged.rating = rating
        }
        if merged.restoredDate == nil {
            merged.restoredDate = field(text, local: "DateCreated") ?? field(text, local: "DateTimeOriginal")
        }
        if merged.latitude == nil || merged.longitude == nil {
            if let lat = field(text, local: "GPSLatitude").flatMap(parseCoord),
               let lon = field(text, local: "GPSLongitude").flatMap(parseCoord)
            {
                merged.latitude = lat
                merged.longitude = lon
            }
        }
    }

    private static func hashAndPreview(_ url: URL) -> (sha: String, size: Int, preview: String)? {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return nil }
        defer { try? handle.close() }
        var hasher = Sha256Hasher()
        var preview = Data()
        var size = 0
        while true {
            let chunk = handle.readData(ofLength: 64 * 1024)
            if chunk.isEmpty { break }
            size += chunk.count
            hasher.update(chunk)
            if preview.count < previewCap {
                let need = previewCap - preview.count
                preview.append(chunk.prefix(need))
            }
        }
        return (hasher.hex(), size, String(decoding: preview, as: UTF8.self))
    }

    private static func hashFile(_ url: URL) -> String? {
        hashAndPreview(url)?.sha
    }

    private static func parentPath(_ relative: String) -> String {
        guard let index = relative.lastIndex(of: "/") else { return "" }
        return String(relative[..<index])
    }

    private static func pushUnique(_ list: inout [String], _ word: String) {
        let word = word.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !word.isEmpty, !list.contains(word) else { return }
        list.append(word)
    }

    private static func stringField(_ value: Any?) -> String? {
        guard let text = value as? String else { return nil }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    private static func stringList(_ value: Any?) -> [String] {
        if let list = value as? [String] {
            return list.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        }
        if let text = value as? String {
            return text.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        }
        return []
    }

    private static func intField(_ value: Any?) -> Int? {
        if value is NSNull || value == nil { return nil }
        if let number = value as? Int { return number }
        if let number = value as? NSNumber, !(value is Bool) { return number.intValue }
        return nil
    }

    private static func pair(_ value: Any?, _ key: String) -> Double? {
        guard let object = value as? [String: Any] else { return nil }
        if let number = object[key] as? Double { return number }
        if let number = object[key] as? NSNumber, !(object[key] is Bool) { return number.doubleValue }
        if let text = object[key] as? String { return Double(text) }
        return nil
    }

    private static func sidecarList(_ value: Any?) -> [SidecarFile] {
        guard let rows = value as? [Any] else { return [] }
        var files: [SidecarFile] = []
        for row in rows {
            guard let object = row as? [String: Any] else { continue }
            let filename = object["filename"] as? String ?? ""
            guard !filename.isEmpty else { continue }
            files.append(
                SidecarFile(
                    filename: filename,
                    relativePath: object["relative_path"] as? String ?? filename,
                    kind: object["kind"] as? String ?? "other",
                    sizeBytes: intField(object["size_bytes"]) ?? 0,
                    sha256: object["sha256"] as? String ?? "",
                    preview: object["preview"] as? String ?? ""
                )
            )
        }
        return files
    }

    private static func field(_ xml: String, local: String) -> String? {
        if let attribute = attributes(xml).first(where: { localName($0.name) == local && !$0.value.isEmpty }) {
            return attribute.value
        }
        return firstText(xml, local: local)
    }

    private static func firstText(_ xml: String, local: String) -> String? {
        texts(xml, local: local).first
    }

    private static func texts(_ xml: String, local: String) -> [String] {
        var out: [String] = []
        for inner in elementBodies(xml, local: local) {
            for text in visibleText(inner) {
                pushUnique(&out, decodeEntities(text))
            }
        }
        return out
    }

    private static func elementBodies(_ xml: String, local: String) -> [String] {
        var out: [String] = []
        var rest = xml[...]
        while let open = rest.firstIndex(of: "<") {
            rest = rest[rest.index(after: open)...]
            if rest.hasPrefix("/") || rest.hasPrefix("?") || rest.hasPrefix("!") { continue }
            let head = rest.prefix { !$0.isWhitespace && $0 != ">" && $0 != "/" }
            let tag = String(head)
            guard localName(tag) == local else { continue }
            guard let gt = rest.firstIndex(of: ">") else { break }
            if rest[rest.index(before: gt)] == "/" {
                rest = rest[rest.index(after: gt)...]
                continue
            }
            let innerStart = rest.index(after: gt)
            let close = "</\(tag)>"
            guard let range = rest[innerStart...].range(of: close) else { continue }
            out.append(String(rest[innerStart..<range.lowerBound]))
            rest = rest[range.upperBound...]
        }
        return out
    }

    private static func visibleText(_ inner: String) -> [String] {
        var out: [String] = []
        var rest = inner[...]
        while let start = rest.firstIndex(of: "<") {
            let chunk = rest[..<start].trimmingCharacters(in: .whitespacesAndNewlines)
            if !chunk.isEmpty { out.append(String(chunk)) }
            guard let end = rest[start...].firstIndex(of: ">") else { break }
            rest = rest[rest.index(after: end)...]
        }
        let tail = rest.trimmingCharacters(in: .whitespacesAndNewlines)
        if !tail.isEmpty { out.append(String(tail)) }
        return out
    }

    private static func attributes(_ xml: String) -> [(name: String, value: String)] {
        var out: [(String, String)] = []
        var rest = xml[...]
        while let equal = rest.firstIndex(of: "=") {
            let quoteIndex = rest.index(after: equal)
            guard quoteIndex < rest.endIndex else { break }
            let quote = rest[quoteIndex]
            guard quote == "\"" || quote == "'" else {
                rest = rest[quoteIndex...]
                continue
            }
            var nameEnd = equal
            var nameStart = equal
            while nameStart > rest.startIndex {
                let previous = rest.index(before: nameStart)
                let ch = rest[previous]
                if ch.isLetter || ch.isNumber || ch == ":" || ch == "_" || ch == "-" {
                    nameStart = previous
                } else {
                    break
                }
            }
            let name = String(rest[nameStart..<nameEnd])
            let valueStart = rest.index(after: quoteIndex)
            guard let valueEnd = rest[valueStart...].firstIndex(of: quote) else { break }
            if !name.isEmpty {
                out.append((name, decodeEntities(String(rest[valueStart..<valueEnd]))))
            }
            rest = rest[rest.index(after: valueEnd)...]
        }
        return out
    }

    private static func localName(_ tag: String) -> String {
        guard let index = tag.lastIndex(of: ":") else { return tag }
        return String(tag[tag.index(after: index)...])
    }

    private static func decodeEntities(_ text: String) -> String {
        text.replacingOccurrences(of: "&amp;", with: "&")
            .replacingOccurrences(of: "&lt;", with: "<")
            .replacingOccurrences(of: "&gt;", with: ">")
            .replacingOccurrences(of: "&quot;", with: "\"")
            .replacingOccurrences(of: "&apos;", with: "'")
    }

    private static func parseCoord(_ text: String) -> Double? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let last = trimmed.last
        let hemi = last.flatMap { "NSEWnsew".contains($0) ? $0 : nil }
        let core = hemi == nil ? trimmed : String(trimmed.dropLast()).trimmingCharacters(in: .whitespaces)
        let parts = core.split { $0 == "," || $0 == ";" }.map { $0.trimmingCharacters(in: .whitespaces) }
        guard let first = parts.first, var value = Double(first) else { return nil }
        if parts.count > 1, let minutes = Double(parts[1]) {
            value = abs(value) + abs(minutes) / 60
        }
        if parts.count > 2, let seconds = Double(parts[2]) {
            value += abs(seconds) / 3600
        }
        switch hemi {
        case "S", "s", "W", "w":
            value = -abs(value)
        case "N", "n", "E", "e":
            value = abs(value)
        default:
            break
        }
        return value.isFinite ? value : nil
    }
}

private extension String {
    func dropSuffix(_ suffix: String) -> String? {
        guard lowercased().hasSuffix(suffix) else { return nil }
        return String(dropLast(suffix.count))
    }
}
