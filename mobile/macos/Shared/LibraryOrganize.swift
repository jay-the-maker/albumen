// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One stored edit on top of the automatic day grouping.
enum EventOp: Equatable, Sendable {
    case merge(id: String, sources: [String])
    case split(id: String, from: String, at: String)
    case move(paths: [String], to: String)
    case rename(id: String, title: String)
    case order(ids: [String])
}

/// The overlay in `events-overrides/<library-key>.json`.
struct EventDocument: Equatable, Sendable {
    var next: Int
    var ops: [EventOp]

    static let empty = EventDocument(next: 1, ops: [])

    var isEmpty: Bool { ops.isEmpty }
}

struct LayoutSeed: Sendable {
    var id: String
    var day: String
    var sortKey: Int
}

struct LaidGroup: Equatable, Sendable {
    var id: String
    var day: String
    var title: String
    var photoIndexes: [Int]
}

/// Replays event edits without walking the photo folder.
enum EventLayout {
    static func apply(photos: [LibraryPhoto], document: EventDocument) -> [LibraryEvent] {
        let seeds = photos.enumerated().map { index, photo in
            LayoutSeed(id: photo.id, day: photo.day, sortKey: index)
        }
        return apply(seeds: seeds, document: document).map { group in
            let members = group.photoIndexes.map { photos[$0] }
            return LibraryEvent(id: group.id, day: group.day, title: group.title, photos: members)
        }
    }

    static func apply(seeds: [LayoutSeed], document: EventDocument) -> [LaidGroup] {
        struct Group {
            var id: String
            var members: [Int]
            var live: Bool
        }

        var groups: [Group] = []
        var byID: [String: Int] = [:]
        byID.reserveCapacity(min(seeds.count, 4_096))
        var owner = [Int](repeating: Int.max, count: seeds.count)
        for (index, photo) in seeds.enumerated() {
            let key = photo.day.isEmpty ? "undated" : photo.day
            let slot: Int
            if let existing = byID[key] {
                slot = existing
            } else {
                slot = groups.count
                byID[key] = slot
                groups.append(Group(id: key, members: [], live: true))
            }
            groups[slot].members.append(index)
            owner[index] = slot
        }

        var titles: [String: String] = [:]
        var order: [String]?
        var photoAt: [String: Int]?
        let needsIndex = document.ops.contains { op in
            if case .move = op { return true }
            return false
        }

        for op in document.ops {
            switch op {
            case let .merge(id, sources):
                var members: [Int] = []
                for source in sources {
                    guard let slot = byID.removeValue(forKey: source), groups[slot].live else { continue }
                    groups[slot].live = false
                    members.append(contentsOf: groups[slot].members)
                    groups[slot].members = []
                }
                guard !members.isEmpty else { continue }
                let slot = groups.count
                for member in members {
                    owner[member] = slot
                }
                byID[id] = slot
                groups.append(Group(id: id, members: members, live: true))
            case let .split(id, from, at):
                guard let slot = byID[from], groups[slot].live else { continue }
                var members = groups[slot].members
                members.sort { seeds[$0].sortKey < seeds[$1].sortKey }
                guard let cut = members.firstIndex(where: { seeds[$0].id == at }),
                      cut > 0, cut < members.count
                else {
                    groups[slot].members = members
                    continue
                }
                let moved = Array(members[cut...])
                groups[slot].members = Array(members[..<cut])
                let newSlot = groups.count
                for member in moved {
                    owner[member] = newSlot
                }
                byID[id] = newSlot
                groups.append(Group(id: id, members: moved, live: true))
            case let .move(paths, to):
                if photoAt == nil, needsIndex {
                    var map: [String: Int] = [:]
                    map.reserveCapacity(seeds.count)
                    for (index, photo) in seeds.enumerated() where map[photo.id] == nil {
                        map[photo.id] = index
                    }
                    photoAt = map
                }
                guard let map = photoAt else { continue }
                let dest: Int
                if let existing = byID[to], groups[existing].live {
                    dest = existing
                } else if byID[to] == nil {
                    dest = groups.count
                    byID[to] = dest
                    groups.append(Group(id: to, members: [], live: true))
                } else {
                    continue
                }
                for path in paths {
                    guard let photoIndex = map[path] else { continue }
                    let current = owner[photoIndex]
                    if current == Int.max || current == dest { continue }
                    if groups[current].live {
                        groups[current].members.removeAll { $0 == photoIndex }
                    }
                    groups[dest].members.append(photoIndex)
                    owner[photoIndex] = dest
                }
            case let .rename(id, title):
                if title.isEmpty {
                    titles.removeValue(forKey: id)
                } else {
                    titles[id] = title
                }
            case let .order(ids):
                order = ids
            }
        }

        var laid: [LaidGroup] = []
        laid.reserveCapacity(groups.count)
        for group in groups where group.live && !group.members.isEmpty {
            let indexes = group.members.sorted { seeds[$0].sortKey < seeds[$1].sortKey }
            let day = earliestDay(seeds, indexes)
            let title = titles[group.id].flatMap { $0.isEmpty ? nil : $0 } ?? (day.isEmpty ? "No date" : day)
            laid.append(LaidGroup(id: group.id, day: day, title: title, photoIndexes: indexes))
        }
        sortGroups(&laid, order: order)
        return laid
    }

    static func merge(_ document: inout EventDocument, sources: [String]) -> String? {
        let unique = Array(Set(sources))
        guard sources.count >= 2, unique.count == sources.count, document.ops.count < 100_000 else {
            return nil
        }
        let id = "e\(document.next)"
        document.next += 1
        document.ops.append(.merge(id: id, sources: sources))
        return id
    }

    static func split(_ document: inout EventDocument, from: String, at path: String) -> String? {
        guard !from.isEmpty, !OrganizeText.rejected(path), document.ops.count < 100_000 else { return nil }
        let id = "e\(document.next)"
        document.next += 1
        document.ops.append(.split(id: id, from: from, at: path))
        return id
    }

    static func move(_ document: inout EventDocument, paths: [String], to: String) -> Bool {
        let clean = paths.filter { !OrganizeText.rejected($0) }
        guard !clean.isEmpty, OrganizeText.token(to), document.ops.count < 100_000 else { return false }
        document.ops.append(.move(paths: clean, to: to))
        return true
    }

    static func rename(_ document: inout EventDocument, id: String, title: String) -> Bool {
        guard OrganizeText.token(id), OrganizeText.title(title) != nil, document.ops.count < 100_000 else {
            return false
        }
        document.ops.append(.rename(id: id, title: OrganizeText.title(title) ?? ""))
        return true
    }

    static func order(_ document: inout EventDocument, ids: [String]) -> Bool {
        guard ids.allSatisfy(OrganizeText.token), document.ops.count < 100_000 else { return false }
        document.ops.append(.order(ids: ids))
        return true
    }

    static func undo(_ document: inout EventDocument) -> Bool {
        guard !document.ops.isEmpty else { return false }
        document.ops.removeLast()
        return true
    }

    private static func earliestDay(_ seeds: [LayoutSeed], _ indexes: [Int]) -> String {
        var best = ""
        for index in indexes {
            let day = seeds[index].day
            if day.isEmpty { continue }
            if best.isEmpty || day < best { best = day }
        }
        return best
    }

    private static func sortGroups(_ events: inout [LaidGroup], order: [String]?) {
        func natural(_ left: LaidGroup, _ right: LaidGroup) -> Bool {
            switch (left.day.isEmpty, right.day.isEmpty) {
            case (true, false):
                return false
            case (false, true):
                return true
            default:
                if left.day != right.day { return left.day > right.day }
                return left.id < right.id
            }
        }
        guard let order else {
            events.sort(by: natural)
            return
        }
        var rank: [String: Int] = [:]
        for (index, id) in order.enumerated() where rank[id] == nil {
            rank[id] = index
        }
        events.sort { left, right in
            switch (rank[left.id], rank[right.id]) {
            case let (lhs?, rhs?):
                return lhs < rhs
            case (_?, nil):
                return true
            case (nil, _?):
                return false
            case (nil, nil):
                return natural(left, right)
            }
        }
    }
}

struct LibraryAlbum: Identifiable, Equatable, Sendable {
    var id: String
    var name: String
    var source: String
    var origin: String
    var cover: String
    var members: [String]
    var readOnly: Bool

    var sourceTitle: String {
        switch source {
        case "takeout":
            return "Takeout"
        case "photos-library":
            return "Photos Library"
        default:
            return "Albums"
        }
    }
}

struct AlbumBook: Equatable, Sendable {
    var next: Int
    var albums: [LibraryAlbum]

    static let empty = AlbumBook(next: 1, albums: [])

    var userAlbums: [LibraryAlbum] { albums.filter { $0.source == "user" } }

    func imported(from source: String) -> [LibraryAlbum] {
        albums.filter { $0.source == source }
    }
}

struct CollectionQuery: Equatable, Sendable {
    var flaggedOnly: Bool
    var albumFilter: Bool
    var albumMembers: [String]
    var smartFilter: Bool
    var smartIDs: [String]

    var isActive: Bool { flaggedOnly || albumFilter || smartFilter }
}

struct AlbumMatch: Sendable {
    var ids: Set<String>
    var uniqueNames: Set<String>

    init(members: [String]) {
        ids = Set(members)
        var counts: [String: Int] = [:]
        for member in members {
            let name = (member as NSString).lastPathComponent
            counts[name, default: 0] += 1
        }
        uniqueNames = Set(counts.compactMap { name, count in count == 1 ? name : nil })
    }

    func contains(id: String, name: String) -> Bool {
        ids.contains(id) || uniqueNames.contains(name)
    }
}

enum AlbumEdits {
    static func create(_ book: inout AlbumBook, name: String) -> String? {
        guard let title = OrganizeText.title(name), !title.isEmpty else { return nil }
        let id = "album-\(book.next)"
        book.next += 1
        book.albums.append(
            LibraryAlbum(
                id: id,
                name: title,
                source: "user",
                origin: "",
                cover: "",
                members: [],
                readOnly: false
            )
        )
        return id
    }

    static func rename(_ book: inout AlbumBook, id: String, name: String) -> Bool {
        guard let title = OrganizeText.title(name), !title.isEmpty,
              let index = book.albums.firstIndex(where: { $0.id == id }),
              !book.albums[index].readOnly
        else { return false }
        book.albums[index].name = title
        return true
    }

    static func delete(_ book: inout AlbumBook, id: String) {
        book.albums.removeAll { $0.id == id }
    }

    static func add(_ book: inout AlbumBook, id: String, paths: [String]) -> Bool {
        guard let index = book.albums.firstIndex(where: { $0.id == id }),
              !book.albums[index].readOnly
        else { return false }
        for path in paths where !OrganizeText.rejected(path) && !book.albums[index].members.contains(path) {
            book.albums[index].members.append(path)
        }
        return true
    }

    static func remove(_ book: inout AlbumBook, id: String, paths: [String]) -> Bool {
        guard let index = book.albums.firstIndex(where: { $0.id == id }),
              !book.albums[index].readOnly
        else { return false }
        let drop = Set(paths)
        book.albums[index].members.removeAll { drop.contains($0) }
        if !book.albums[index].cover.isEmpty && !book.albums[index].members.contains(book.albums[index].cover) {
            book.albums[index].cover = ""
        }
        return true
    }

    static func cover(_ book: inout AlbumBook, id: String, path: String) -> Bool {
        guard let index = book.albums.firstIndex(where: { $0.id == id }),
              !book.albums[index].readOnly,
              book.albums[index].members.contains(path)
        else { return false }
        book.albums[index].cover = path
        return true
    }

    static func storeImported(
        _ book: inout AlbumBook,
        source: String,
        origin: String,
        albums: [ImportedAlbum]
    ) {
        book.albums.removeAll { $0.source == source && $0.origin == origin }
        for album in albums {
            let id = "album-\(book.next)"
            book.next += 1
            book.albums.append(
                LibraryAlbum(
                    id: id,
                    name: album.name,
                    source: source,
                    origin: origin,
                    cover: album.members.first ?? "",
                    members: album.members,
                    readOnly: true
                )
            )
        }
    }
}

struct ImportedAlbum: Equatable, Sendable {
    var name: String
    var members: [String]
}

enum TakeoutAlbums {
    /// Folders that carry a `metadata.json` title. The folder is only read.
    static func read(root: URL) -> [ImportedAlbum] {
        var albums: [ImportedAlbum] = []
        walk(root: root, dir: root, albums: &albums)
        albums.sort { left, right in
            if left.name != right.name { return left.name < right.name }
            return left.members.lexicographicallyPrecedes(right.members)
        }
        return albums
    }

    private static func walk(root: URL, dir: URL, albums: inout [ImportedAlbum]) {
        guard let entries = try? FileManager.default.contentsOfDirectory(
            at: dir,
            includingPropertiesForKeys: [.isSymbolicLinkKey, .isDirectoryKey],
            options: [.skipsHiddenFiles]
        ) else { return }
        var media: [String] = []
        var children: [URL] = []
        for url in entries {
            let values = try? url.resourceValues(forKeys: [.isSymbolicLinkKey, .isDirectoryKey])
            if values?.isSymbolicLink == true { continue }
            if values?.isDirectory == true {
                children.append(url)
                continue
            }
            if isMedia(url), let relative = relative(root: root, file: url) {
                media.append(relative)
            }
        }
        if dir.standardizedFileURL != root.standardizedFileURL, let title = title(in: dir) {
            media.sort()
            albums.append(ImportedAlbum(name: title, members: media))
        }
        for child in children.sorted(by: { $0.path < $1.path }) {
            walk(root: root, dir: child, albums: &albums)
        }
    }

    private static func title(in dir: URL) -> String? {
        let file = dir.appendingPathComponent("metadata.json")
        guard let data = try? Data(contentsOf: file), data.count <= 256 * 1024,
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let raw = object["title"] as? String
        else { return nil }
        return OrganizeText.title(raw).flatMap { $0.isEmpty ? nil : $0 }
    }

    private static func isMedia(_ url: URL) -> Bool {
        let ext = url.pathExtension.lowercased()
        return [
            "jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "tif", "tiff",
            "dng", "cr2", "cr3", "nef", "arw", "mov", "mp4", "m4v",
        ].contains(ext)
    }

    private static func relative(root: URL, file: URL) -> String? {
        let rootPath = root.standardizedFileURL.path
        let filePath = file.standardizedFileURL.path
        let prefix = rootPath.hasSuffix("/") ? rootPath : rootPath + "/"
        guard filePath.hasPrefix(prefix) else { return nil }
        let text = String(filePath.dropFirst(prefix.count))
        if OrganizeText.rejected(text) { return nil }
        return text
    }
}

enum PhotosLibraryAlbums {
    /// Reads album names from a Photos library package. The database is opened
    /// read-only. An unfamiliar schema is skipped.
    static func read(package: URL) -> (albums: [ImportedAlbum], skipped: Bool, reason: String) {
        guard FileManager.default.fileExists(atPath: "/usr/bin/sqlite3") else {
            return ([], true, "Photos database could not be opened")
        }
        let candidates = [
            "database/Photos.sqlite",
            "Database/Photos.sqlite",
            "Photos.sqlite",
        ].map { package.appendingPathComponent($0) }
        guard let database = candidates.first(where: { FileManager.default.fileExists(atPath: $0.path) }) else {
            return ([], true, "no Photos database")
        }
        let tables = Set(
            rows(database, "SELECT name FROM sqlite_master WHERE type = 'table'")
                .compactMap(\.first)
                .filter(Self.plainName)
        )
        guard let album = ["ZGENERICALBUM", "ZALBUM"].first(where: { tables.contains($0) }),
              let asset = ["ZASSET", "ZGENERICASSET"].first(where: { tables.contains($0) })
        else { return ([], true, "Photos database schema is unknown") }
        let assetColumns = Set(rows(database, "PRAGMA table_info(\(asset))").compactMap { $0.count > 1 ? $0[1] : nil })
        guard assetColumns.contains("Z_PK"), assetColumns.contains("ZFILENAME") else {
            return ([], true, "Photos database schema is unknown")
        }
        let directory = assetColumns.contains("ZDIRECTORY") ? "ZDIRECTORY" : (assetColumns.contains("ZPATH") ? "ZPATH" : "''")
        var joins: [String] = []
        for name in tables where name.hasPrefix("Z_") && name.hasSuffix("ASSETS") && Self.plainName(name) {
            let columns = rows(database, "PRAGMA table_info(\(name))").compactMap { $0.count > 1 ? $0[1] : nil }.filter(Self.plainName)
            guard let albumCol = columns.first(where: { $0.hasSuffix("ALBUMS") }),
                  let assetCol = columns.first(where: { $0.hasSuffix("ASSETS") }),
                  albumCol != assetCol
            else { continue }
            joins.append(
                "SELECT a.ZTITLE FROM \(name) j JOIN \(album) a ON a.Z_PK = j.\(albumCol) WHERE j.\(assetCol) = ?1 AND a.ZTITLE IS NOT NULL AND a.ZTITLE != ''"
            )
        }
        if joins.isEmpty { return ([], true, "Photos database schema is unknown") }
        var grouped: [String: [String]] = [:]
        for assetRow in rows(database, "SELECT Z_PK, ZFILENAME, \(directory) FROM \(asset) ORDER BY Z_PK") {
            guard assetRow.count >= 2, let pk = Int(assetRow[0]) else { continue }
            let filename = assetRow[1]
            if filename.isEmpty || OrganizeText.rejected(filename) { continue }
            let folder = assetRow.count > 2 ? assetRow[2] : ""
            let titles = joins.flatMap { sql in
                rows(database, sql.replacingOccurrences(of: "?1", with: String(pk))).compactMap(\.first)
            }
            guard let relative = locate(package, folder: folder, filename: filename) else { continue }
            for title in Set(titles) where !title.isEmpty {
                grouped[title, default: []].append(relative)
            }
        }
        let albums = grouped.keys.sorted().map { name in
            ImportedAlbum(name: name, members: Array(Set(grouped[name] ?? [])).sorted())
        }
        return (albums, false, "")
    }

    private static func plainName(_ name: String) -> Bool {
        guard let first = name.first, first == "_" || first.isLetter else { return false }
        return name.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "_") }
    }

    private static func locate(_ package: URL, folder: String, filename: String) -> String? {
        var candidates = ["originals/\(filename)", "Masters/\(filename)", filename]
        if !folder.isEmpty && !OrganizeText.rejected(folder) {
            candidates.insert("\(folder)/\(filename)", at: 0)
            candidates.insert("Masters/\(folder)/\(filename)", at: 0)
            candidates.insert("originals/\(folder)/\(filename)", at: 0)
        }
        return candidates.first { candidate in
            !OrganizeText.rejected(candidate)
                && FileManager.default.fileExists(atPath: package.appendingPathComponent(candidate).path)
        }
    }

    private static func rows(_ database: URL, _ sql: String) -> [[String]] {
        #if os(macOS)
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/sqlite3")
        process.arguments = [
            "-readonly",
            "file:\(database.path)?mode=ro&immutable=1",
            "-separator",
            "\t",
            sql,
        ]
        let output = Pipe()
        process.standardOutput = output
        process.standardError = Pipe()
        do {
            try process.run()
            process.waitUntilExit()
        } catch {
            return []
        }
        guard process.terminationStatus == 0,
              let text = String(data: output.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8)
        else { return [] }
        return text.split(whereSeparator: \.isNewline).map { line in
            line.split(separator: "\t", omittingEmptySubsequences: false).map(String.init)
        }
        #else
        return []
        #endif
    }
}

struct SmartRule: Equatable, Sendable {
    var field: String
    var cmp: String
    var value: String
    var from: String
    var to: String

    var summary: String {
        switch field {
        case "rating":
            return "Rating \(cmp == "gte" ? "at least" : "equals") \(value)"
        case "favorite":
            return value == "true" ? "Favorite" : "Not a favorite"
        case "flagged":
            return value == "true" ? "Flagged" : "Not flagged"
        case "media":
            return "Media is \(value)"
        case "date":
            return "Date \(from) – \(to)"
        case "place":
            return "Place contains \(value)"
        case "person":
            return "Person is \(value)"
        case "text":
            return "Text contains \(value)"
        case "semantic":
            return "Looks like \(value)"
        default:
            return field
        }
    }
}

struct SmartAlbum: Identifiable, Equatable, Sendable {
    var id: String
    var name: String
    var matchAll: Bool
    var rules: [SmartRule]
}

struct SmartBook: Equatable, Sendable {
    var next: Int
    var albums: [SmartAlbum]

    static let empty = SmartBook(next: 1, albums: [])
}

struct SmartFact: Sendable {
    var id: String
    var kind: String
    var media: String
    var day: String
    var place: String
    var people: String
    var text: String
    var rating: Int
    var favorite: Bool
    var flagged: Bool

    init(
        id: String = "",
        kind: String,
        media: String,
        day: String,
        place: String,
        people: String,
        text: String,
        rating: Int,
        favorite: Bool,
        flagged: Bool
    ) {
        self.id = id
        self.kind = kind
        self.media = media
        self.day = day
        self.place = place
        self.people = people
        self.text = text
        self.rating = rating
        self.favorite = favorite
        self.flagged = flagged
    }
}

enum SmartRules {
    static let fields = ["rating", "favorite", "flagged", "media", "date", "place", "person", "text"]

    static func create(_ book: inout SmartBook, name: String, matchAll: Bool, rules: [SmartRule]) -> String? {
        guard let title = OrganizeText.title(name), !title.isEmpty, !rules.isEmpty, rules.count <= 32 else {
            return nil
        }
        guard rules.allSatisfy(valid) else { return nil }
        let id = "smart-\(book.next)"
        book.next += 1
        book.albums.append(SmartAlbum(id: id, name: title, matchAll: matchAll, rules: rules))
        return id
    }

    static func update(_ book: inout SmartBook, id: String, name: String, matchAll: Bool, rules: [SmartRule]) -> Bool {
        guard let title = OrganizeText.title(name), !title.isEmpty,
              let index = book.albums.firstIndex(where: { $0.id == id }),
              !rules.isEmpty, rules.allSatisfy(valid)
        else { return false }
        book.albums[index].name = title
        book.albums[index].matchAll = matchAll
        book.albums[index].rules = rules
        return true
    }

    static func delete(_ book: inout SmartBook, id: String) {
        book.albums.removeAll { $0.id == id }
    }

    static func matching(
        _ items: [SmartFact],
        album: SmartAlbum,
        semantic: [String: Set<String>] = [:]
    ) -> [Int] {
        let checks = album.rules.map(compile)
        if checks.isEmpty { return [] }
        var hits: [Int] = []
        hits.reserveCapacity(min(items.count, 4_096))
        let count = items.count
        if album.matchAll {
            for index in 0..<count where passesAll(checks, items[index], semantic) {
                hits.append(index)
            }
        } else {
            for index in 0..<count where passesAny(checks, items[index], semantic) {
                hits.append(index)
            }
        }
        return hits
    }

    static func semanticKey(_ rule: SmartRule) -> String {
        "\(rule.value)\u{0}\(rule.from)"
    }

    static func valid(_ rule: SmartRule) -> Bool {
        switch (rule.field, rule.cmp) {
        case ("rating", "gte"), ("rating", "eq"):
            guard let number = Int(rule.value) else { return false }
            return (0...5).contains(number)
        case ("favorite", "eq"), ("flagged", "eq"):
            return rule.value == "true" || rule.value == "false"
        case ("media", "eq"), ("media", "contains"),
             ("place", "eq"), ("place", "contains"),
             ("person", "eq"), ("person", "contains"),
             ("text", "eq"), ("text", "contains"):
            let trimmed = rule.value.trimmingCharacters(in: .whitespacesAndNewlines)
            return !trimmed.isEmpty && trimmed.count <= 200
        case ("date", "range"):
            return day(rule.from) && day(rule.to) && rule.from <= rule.to
        case ("semantic", "gte"):
            let trimmed = rule.value.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty, trimmed.count <= 200, let number = Double(rule.from) else { return false }
            return number >= 0 && number <= 1
        default:
            return false
        }
    }

    /// A rule with its needle already folded to lowercase ASCII bytes.
    private enum Check {
        case ratingGte(Int)
        case ratingEq(Int)
        case favorite(Bool)
        case flagged(Bool)
        case media([UInt8])
        case date(from: String, to: String)
        case placeContains([UInt8])
        case placeEq([UInt8])
        case personContains([UInt8])
        case personEq([UInt8])
        case textContains([UInt8])
        case textEq([UInt8])
        case semantic(String)
        case never
    }

    private static func compile(_ rule: SmartRule) -> Check {
        switch (rule.field, rule.cmp) {
        case ("rating", "gte"):
            guard let number = Int(rule.value), (0...5).contains(number) else { return .never }
            return .ratingGte(number)
        case ("rating", "eq"):
            guard let number = Int(rule.value), (0...5).contains(number) else { return .never }
            return .ratingEq(number)
        case ("favorite", "eq"):
            return .favorite(rule.value == "true")
        case ("flagged", "eq"):
            return .flagged(rule.value == "true")
        case ("media", _):
            return .media(folded(rule.value))
        case ("date", "range"):
            return .date(from: rule.from, to: rule.to)
        case ("place", "eq"):
            return .placeEq(folded(rule.value))
        case ("place", _):
            return .placeContains(folded(rule.value))
        case ("person", "eq"):
            return .personEq(folded(rule.value))
        case ("person", _):
            return .personContains(folded(rule.value))
        case ("text", "eq"):
            return .textEq(folded(rule.value))
        case ("text", _):
            return .textContains(folded(rule.value))
        case ("semantic", "gte"):
            return .semantic(semanticKey(rule))
        default:
            return .never
        }
    }

    private static func folded(_ text: String) -> [UInt8] {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        var bytes: [UInt8] = []
        bytes.reserveCapacity(trimmed.utf8.count)
        for byte in trimmed.utf8 {
            bytes.append(byte >= 65 && byte <= 90 ? byte &+ 32 : byte)
        }
        return bytes
    }

    @inline(__always)
    private static func passesAll(
        _ checks: [Check],
        _ item: SmartFact,
        _ semantic: [String: Set<String>]
    ) -> Bool {
        for check in checks where !eval(check, item, semantic) {
            return false
        }
        return true
    }

    @inline(__always)
    private static func passesAny(
        _ checks: [Check],
        _ item: SmartFact,
        _ semantic: [String: Set<String>]
    ) -> Bool {
        for check in checks where eval(check, item, semantic) {
            return true
        }
        return false
    }

    @inline(__always)
    private static func eval(
        _ check: Check,
        _ item: SmartFact,
        _ semantic: [String: Set<String>]
    ) -> Bool {
        switch check {
        case let .ratingGte(number):
            return item.rating >= number
        case let .ratingEq(number):
            return item.rating == number
        case let .favorite(flag):
            return item.favorite == flag
        case let .flagged(flag):
            return item.flagged == flag
        case let .media(needle):
            return mediaMatches(item.kind, item.media, needle)
        case let .date(from, to):
            return !item.day.isEmpty && item.day >= from && item.day <= to
        case let .placeContains(needle):
            return textContains(item.place, needle)
        case let .placeEq(needle):
            return textEquals(item.place, needle)
        case let .personContains(needle):
            return personMatches(item.people, needle, equals: false)
        case let .personEq(needle):
            return personMatches(item.people, needle, equals: true)
        case let .textContains(needle):
            return textContains(item.text, needle)
        case let .textEq(needle):
            return textEquals(item.text, needle)
        case let .semantic(key):
            guard !item.id.isEmpty, let paths = semantic[key] else { return false }
            return paths.contains(item.id)
        case .never:
            return false
        }
    }

    private static func textContains(_ haystack: String, _ needle: [UInt8]) -> Bool {
        if needle.isEmpty { return false }
        return needle.withUnsafeBufferPointer { needleBuf in
            var haystack = haystack
            return haystack.withUTF8 { raw in
                let span = trimmed(raw)
                return containsFolded(span, needleBuf)
            }
        }
    }

    private static func textEquals(_ haystack: String, _ needle: [UInt8]) -> Bool {
        needle.withUnsafeBufferPointer { needleBuf in
            var haystack = haystack
            return haystack.withUTF8 { raw in
                let span = trimmed(raw)
                return equalsFolded(span, needleBuf)
            }
        }
    }

    private static func trimmed(_ raw: UnsafeBufferPointer<UInt8>) -> UnsafeBufferPointer<UInt8> {
        var start = 0
        var end = raw.count
        while start < end, raw[start] == 32 || raw[start] == 9 { start += 1 }
        while end > start, raw[end - 1] == 32 || raw[end - 1] == 9 { end -= 1 }
        return UnsafeBufferPointer(rebasing: raw[start..<end])
    }

    private static func containsFolded(
        _ haystack: UnsafeBufferPointer<UInt8>,
        _ needle: UnsafeBufferPointer<UInt8>
    ) -> Bool {
        let needleCount = needle.count
        let haystackCount = haystack.count
        if needleCount == 0 || needleCount > haystackCount { return false }
        var start = 0
        let last = haystackCount - needleCount
        while start <= last {
            var offset = 0
            var matched = true
            while offset < needleCount {
                var left = haystack[start + offset]
                if left >= 65 && left <= 90 { left &+= 32 }
                if left != needle[offset] {
                    matched = false
                    break
                }
                offset += 1
            }
            if matched { return true }
            start += 1
        }
        return false
    }

    private static func equalsFolded(
        _ haystack: UnsafeBufferPointer<UInt8>,
        _ needle: UnsafeBufferPointer<UInt8>
    ) -> Bool {
        if haystack.count != needle.count { return false }
        for index in 0..<haystack.count {
            var left = haystack[index]
            if left >= 65 && left <= 90 { left &+= 32 }
            if left != needle[index] { return false }
        }
        return true
    }

    private static func mediaMatches(_ kind: String, _ media: String, _ needle: [UInt8]) -> Bool {
        if textEquals(kind, needle) { return true }
        return needle.withUnsafeBufferPointer { needleBuf in
            var media = media
            return media.withUTF8 { raw in
                var start = 0
                var index = 0
                while index <= raw.count {
                    let boundary = index == raw.count || raw[index] == 32 || raw[index] == 44
                    if boundary {
                        if start < index {
                            let token = UnsafeBufferPointer(rebasing: raw[start..<index])
                            if equalsFolded(token, needleBuf) { return true }
                        }
                        start = index + 1
                    }
                    index += 1
                }
                return false
            }
        }
    }

    private static func personMatches(_ people: String, _ needle: [UInt8], equals: Bool) -> Bool {
        if needle.isEmpty { return false }
        return needle.withUnsafeBufferPointer { needleBuf in
            var people = people
            return people.withUTF8 { raw in
                var start = 0
                var index = 0
                while index <= raw.count {
                    if index == raw.count || raw[index] == 10 {
                        if start < index {
                            let line = UnsafeBufferPointer(rebasing: raw[start..<index])
                            if equals {
                                if equalsFolded(line, needleBuf) { return true }
                            } else if containsFolded(line, needleBuf) {
                                return true
                            }
                        }
                        start = index + 1
                    }
                    index += 1
                }
                return false
            }
        }
    }

    private static func day(_ text: String) -> Bool {
        guard text.count == 10 else { return false }
        let bytes = Array(text.utf8)
        guard bytes[4] == UInt8(ascii: "-"), bytes[7] == UInt8(ascii: "-") else { return false }
        for (index, byte) in bytes.enumerated() where index != 4 && index != 7 {
            if byte < UInt8(ascii: "0") || byte > UInt8(ascii: "9") { return false }
        }
        return true
    }
}

enum SemanticQuery {
    /// Paths for each visual rule, keyed the same way as `SmartRules.semanticKey`.
    /// On a Mac this asks the bundled `albumen-mcp` off the caller's thread.
    /// The photo folder is not written.
    static func groups(
        binary: String?,
        libraryPath: String,
        home: String?,
        rules: [SmartRule]
    ) -> [String: Set<String>] {
        let specs = rules.filter { $0.field == "semantic" }
        if specs.isEmpty { return [:] }
        #if os(macOS)
        guard let binary, !libraryPath.isEmpty else { return [:] }
        let payload: [[String: String]] = specs.map { rule in
            ["query": rule.value, "threshold": rule.from]
        }
        guard let data = try? JSONSerialization.data(withJSONObject: payload),
              let text = String(data: data, encoding: .utf8)
        else { return [:] }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: binary)
        process.arguments = ["--library", libraryPath, "--semantic-hits", text]
        var env = ProcessInfo.processInfo.environment
        if let home, !home.isEmpty {
            env["ALBUMEN_HOME"] = home
        }
        process.environment = env
        let output = Pipe()
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        do {
            try process.run()
        } catch {
            return [:]
        }
        let bytes = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard process.terminationStatus == 0,
              let object = try? JSONSerialization.jsonObject(with: bytes) as? [String: Any],
              let rows = object["groups"] as? [[String: Any]]
        else { return [:] }
        var map: [String: Set<String>] = [:]
        for row in rows {
            guard let query = row["query"] as? String,
                  let threshold = row["threshold"] as? String,
                  let paths = row["paths"] as? [String]
            else { continue }
            map["\(query)\u{0}\(threshold)"] = Set(paths)
        }
        return map
        #else
        _ = (binary, libraryPath, home)
        return [:]
        #endif
    }
}

enum OrganizeText {
    static func rejected(_ relative: String) -> Bool {
        AnnotationStore.rejected(relative)
    }

    static func token(_ text: String) -> Bool {
        !text.isEmpty && text.count <= 200 && text.allSatisfy { ch in
            ch.isASCII && (ch.isLetter || ch.isNumber || ch == "-" || ch == "_" || ch == ".")
        }
    }

    static func title(_ text: String) -> String? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.count > 200 { return nil }
        if trimmed.contains(where: { $0.isNewline || ($0.asciiValue ?? 32) < 32 }) { return nil }
        return trimmed
    }
}

/// JSON files under the data folder. Writes are atomic and stay out of the photo folder.
enum OrganizeStore {
    static func loadEvents(dataRoot: URL, libraryPath: String) -> EventDocument {
        decodeEvents(read(file: eventsFile(dataRoot: dataRoot, libraryPath: libraryPath)))
    }

    static func loadAlbums(dataRoot: URL, libraryPath: String) -> AlbumBook {
        decodeAlbums(read(file: albumsFile(dataRoot: dataRoot, libraryPath: libraryPath)))
    }

    static func loadSmart(dataRoot: URL, libraryPath: String) -> SmartBook {
        decodeSmart(read(file: smartFile(dataRoot: dataRoot, libraryPath: libraryPath)))
    }

    static func saveEvents(_ document: EventDocument, dataRoot: URL, libraryPath: String) throws {
        try write(eventsValue(document), file: eventsFile(dataRoot: dataRoot, libraryPath: libraryPath), libraryPath: libraryPath, dataRoot: dataRoot)
    }

    static func saveAlbums(_ book: AlbumBook, dataRoot: URL, libraryPath: String) throws {
        try write(albumsValue(book), file: albumsFile(dataRoot: dataRoot, libraryPath: libraryPath), libraryPath: libraryPath, dataRoot: dataRoot)
    }

    static func saveSmart(_ book: SmartBook, dataRoot: URL, libraryPath: String) throws {
        try write(smartValue(book), file: smartFile(dataRoot: dataRoot, libraryPath: libraryPath), libraryPath: libraryPath, dataRoot: dataRoot)
    }

    static func eventsFile(dataRoot: URL, libraryPath: String) -> URL {
        keyed(dataRoot, libraryPath, "events-overrides")
    }

    static func albumsFile(dataRoot: URL, libraryPath: String) -> URL {
        keyed(dataRoot, libraryPath, "library-albums")
    }

    static func smartFile(dataRoot: URL, libraryPath: String) -> URL {
        keyed(dataRoot, libraryPath, "smart-albums")
    }

    static func decodeEvents(_ data: Data?) -> EventDocument {
        guard let data, let object = json(data) else { return .empty }
        let next = max(int(object["next"]) ?? 1, 1)
        let rows = object["ops"] as? [[String: Any]] ?? []
        var ops: [EventOp] = []
        for row in rows {
            if let op = decodeOp(row) { ops.append(op) }
        }
        return EventDocument(next: next, ops: ops)
    }

    static func decodeAlbums(_ data: Data?) -> AlbumBook {
        guard let data, let object = json(data) else { return .empty }
        let next = max(int(object["next"]) ?? 1, 1)
        let rows = object["albums"] as? [[String: Any]] ?? []
        return AlbumBook(next: next, albums: rows.compactMap(decodeAlbum))
    }

    static func decodeSmart(_ data: Data?) -> SmartBook {
        guard let data, let object = json(data) else { return .empty }
        let next = max(int(object["next"]) ?? 1, 1)
        let rows = object["albums"] as? [[String: Any]] ?? []
        return SmartBook(next: next, albums: rows.compactMap(decodeSmartAlbum))
    }

    static func eventsValue(_ document: EventDocument) -> [String: Any] {
        [
            "version": 1,
            "next": document.next,
            "ops": document.ops.map(opValue),
        ]
    }

    static func albumsValue(_ book: AlbumBook) -> [String: Any] {
        [
            "version": 1,
            "next": book.next,
            "albums": book.albums.map { album in
                [
                    "id": album.id,
                    "name": album.name,
                    "source": album.source,
                    "origin": album.origin,
                    "cover": album.cover,
                    "members": album.members,
                    "read_only": album.readOnly,
                ] as [String: Any]
            },
        ]
    }

    static func smartValue(_ book: SmartBook) -> [String: Any] {
        [
            "version": 1,
            "next": book.next,
            "albums": book.albums.map { album in
                [
                    "id": album.id,
                    "name": album.name,
                    "match": album.matchAll ? "all" : "any",
                    "rules": album.rules.map { rule in
                        [
                            "field": rule.field,
                            "cmp": rule.cmp,
                            "value": rule.value,
                            "from": rule.from,
                            "to": rule.to,
                        ]
                    },
                ] as [String: Any]
            },
        ]
    }

    private static func keyed(_ dataRoot: URL, _ libraryPath: String, _ folder: String) -> URL {
        dataRoot
            .appendingPathComponent(folder, isDirectory: true)
            .appendingPathComponent(LibraryIdentity.key(libraryPath) + ".json")
    }

    private static func read(file: URL) -> Data? {
        try? Data(contentsOf: file)
    }

    private static func write(_ object: [String: Any], file: URL, libraryPath: String, dataRoot: URL) throws {
        if insideLibrary(dataRoot: dataRoot, libraryPath: libraryPath) {
            throw AnnotationError.insideLibrary
        }
        let data = try JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted, .sortedKeys])
        let directory = file.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let temporary = directory.appendingPathComponent(".\(file.lastPathComponent).\(UUID().uuidString).tmp")
        try data.write(to: temporary, options: .atomic)
        if FileManager.default.fileExists(atPath: file.path) {
            _ = try FileManager.default.replaceItemAt(file, withItemAt: temporary)
        } else {
            try FileManager.default.moveItem(at: temporary, to: file)
        }
    }

    private static func insideLibrary(dataRoot: URL, libraryPath: String) -> Bool {
        let library = LibraryIdentity.canonical(libraryPath)
        guard library.hasPrefix("/") else { return false }
        let data = LibraryIdentity.canonical(dataRoot.path)
        if data == library { return true }
        return data.hasPrefix(library.hasSuffix("/") ? library : library + "/")
    }

    private static func json(_ data: Data) -> [String: Any]? {
        try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    }

    private static func int(_ value: Any?) -> Int? {
        if let number = value as? Int { return number }
        if let number = value as? NSNumber, !(value is Bool) { return number.intValue }
        return nil
    }

    private static func decodeOp(_ row: [String: Any]) -> EventOp? {
        switch row["op"] as? String {
        case "merge":
            guard let id = row["id"] as? String, OrganizeText.token(id),
                  let sources = stringList(row["sources"]), sources.allSatisfy(OrganizeText.token)
            else { return nil }
            return .merge(id: id, sources: sources)
        case "split":
            guard let id = row["id"] as? String, OrganizeText.token(id),
                  let from = row["from"] as? String, OrganizeText.token(from),
                  let at = row["at"] as? String, !OrganizeText.rejected(at)
            else { return nil }
            return .split(id: id, from: from, at: at)
        case "move":
            guard let to = row["to"] as? String, OrganizeText.token(to),
                  let paths = stringList(row["paths"]), paths.allSatisfy({ !OrganizeText.rejected($0) })
            else { return nil }
            return .move(paths: paths, to: to)
        case "rename":
            guard let id = row["id"] as? String, OrganizeText.token(id),
                  let title = row["title"] as? String, OrganizeText.title(title) != nil
            else { return nil }
            return .rename(id: id, title: OrganizeText.title(title) ?? "")
        case "order":
            guard let ids = stringList(row["ids"]), ids.allSatisfy(OrganizeText.token) else { return nil }
            return .order(ids: ids)
        default:
            return nil
        }
    }

    private static func opValue(_ op: EventOp) -> [String: Any] {
        switch op {
        case let .merge(id, sources):
            return ["op": "merge", "id": id, "sources": sources]
        case let .split(id, from, at):
            return ["op": "split", "id": id, "from": from, "at": at]
        case let .move(paths, to):
            return ["op": "move", "paths": paths, "to": to]
        case let .rename(id, title):
            return ["op": "rename", "id": id, "title": title]
        case let .order(ids):
            return ["op": "order", "ids": ids]
        }
    }

    private static func decodeAlbum(_ row: [String: Any]) -> LibraryAlbum? {
        guard let id = row["id"] as? String, OrganizeText.token(id),
              let name = row["name"] as? String, let title = OrganizeText.title(name)
        else { return nil }
        let source = row["source"] as? String ?? "user"
        guard source == "user" || source == "takeout" || source == "photos-library" else { return nil }
        let members = (stringList(row["members"]) ?? []).filter { !OrganizeText.rejected($0) }
        let cover = row["cover"] as? String ?? ""
        let readOnly = row["read_only"] as? Bool ?? (source != "user")
        return LibraryAlbum(
            id: id,
            name: title,
            source: source,
            origin: row["origin"] as? String ?? "",
            cover: OrganizeText.rejected(cover) ? "" : cover,
            members: members,
            readOnly: readOnly
        )
    }

    private static func decodeSmartAlbum(_ row: [String: Any]) -> SmartAlbum? {
        guard let id = row["id"] as? String, OrganizeText.token(id),
              let name = row["name"] as? String, let title = OrganizeText.title(name)
        else { return nil }
        let matchAll = (row["match"] as? String ?? "all") != "any"
        let rules = (row["rules"] as? [[String: Any]] ?? []).compactMap(decodeRule).filter(SmartRules.valid)
        return SmartAlbum(id: id, name: title, matchAll: matchAll, rules: rules)
    }

    private static func decodeRule(_ row: [String: Any]) -> SmartRule? {
        guard let field = row["field"] as? String, let cmp = row["cmp"] as? String else { return nil }
        return SmartRule(
            field: field,
            cmp: cmp,
            value: row["value"] as? String ?? "",
            from: row["from"] as? String ?? "",
            to: row["to"] as? String ?? ""
        )
    }

    private static func stringList(_ value: Any?) -> [String]? {
        guard let rows = value as? [Any] else { return nil }
        var out: [String] = []
        for row in rows {
            guard let text = row as? String else { return nil }
            out.append(text)
        }
        return out
    }
}
