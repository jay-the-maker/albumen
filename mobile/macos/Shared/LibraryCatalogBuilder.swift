// SPDX-License-Identifier: Apache-2.0

import Foundation

/// Newest-first order for the grid. Dates win, then the file name.
enum LibraryCatalogOrder {
    static func isBefore(_ left: LibraryPhoto, _ right: LibraryPhoto) -> Bool {
        switch (left.date, right.date) {
        case let (l?, r?) where l != r:
            return l > r
        case (_?, nil):
            return true
        case (nil, _?):
            return false
        default:
            return left.name < right.name
        }
    }

    static func sort(_ items: [LibraryPhoto]) -> [LibraryPhoto] {
        items.sorted(by: isBefore)
    }
}

/// A library list that is already sorted and grouped by day.
///
/// SwiftUI assigns this whole value. It does not sort or scan the photo array
/// while drawing.
struct LibraryCatalogSnapshot: Sendable {
    var photos: [LibraryPhoto]
    var events: [LibraryEvent]
    var byDay: [String: [LibraryPhoto]]

    static let empty = LibraryCatalogSnapshot(photos: [], events: [], byDay: [:])

    func photos(on day: String) -> [LibraryPhoto] {
        byDay[day] ?? []
    }
}

/// Groups photos by day off the actor that draws the grid.
///
/// Each `add` sorts only the new batch and merges it into the day that already
/// has a sorted list. `snapshot` is the view the grid keeps.
struct LibraryCatalogBuilder {
    private var byDay: [String: [LibraryPhoto]] = [:]
    private var days: [String] = []
    private var total = 0

    mutating func add(_ incoming: [LibraryPhoto]) {
        guard !incoming.isEmpty else { return }
        var groups: [String: [LibraryPhoto]] = [:]
        for photo in incoming {
            groups[photo.day, default: []].append(photo)
        }
        for (day, photos) in groups {
            let sorted = LibraryCatalogOrder.sort(photos)
            if let existing = byDay[day] {
                byDay[day] = Self.merge(existing, sorted)
            } else {
                byDay[day] = sorted
                remember(day)
            }
            total += photos.count
        }
    }

    func snapshot() -> LibraryCatalogSnapshot {
        var photos: [LibraryPhoto] = []
        var events: [LibraryEvent] = []
        var lookup: [String: [LibraryPhoto]] = [:]
        photos.reserveCapacity(total)
        events.reserveCapacity(days.count)
        lookup.reserveCapacity(days.count)
        for day in days {
            let dayPhotos = byDay[day] ?? []
            photos.append(contentsOf: dayPhotos)
            events.append(LibraryEvent(day: day, photos: dayPhotos))
            lookup[day] = dayPhotos
        }
        return LibraryCatalogSnapshot(photos: photos, events: events, byDay: lookup)
    }

    static func snapshot(of photos: [LibraryPhoto]) -> LibraryCatalogSnapshot {
        grouped(photos)
    }

    /// One pass over a finished catalog: group by day, sort each day once.
    static func grouped(_ photos: [LibraryPhoto]) -> LibraryCatalogSnapshot {
        guard !photos.isEmpty else { return .empty }
        var photos = photos
        MediaKind.noteLivePairs(&photos)
        var groups: [String: [LibraryPhoto]] = [:]
        groups.reserveCapacity(min(photos.count, 4_096))
        for photo in photos {
            groups[photo.day, default: []].append(photo)
        }
        var dayList = Array(groups.keys)
        dayList.sort { dayComesBefore($0, $1) }
        var flat: [LibraryPhoto] = []
        var events: [LibraryEvent] = []
        var lookup: [String: [LibraryPhoto]] = [:]
        flat.reserveCapacity(photos.count)
        events.reserveCapacity(dayList.count)
        lookup.reserveCapacity(dayList.count)
        for day in dayList {
            var dayPhotos = groups[day] ?? []
            dayPhotos.sort(by: LibraryCatalogOrder.isBefore)
            flat.append(contentsOf: dayPhotos)
            events.append(LibraryEvent(day: day, photos: dayPhotos))
            lookup[day] = dayPhotos
        }
        return LibraryCatalogSnapshot(photos: flat, events: events, byDay: lookup)
    }

    private mutating func remember(_ day: String) {
        var low = 0
        var high = days.count
        while low < high {
            let mid = (low + high) / 2
            if Self.dayComesBefore(days[mid], day) {
                low = mid + 1
            } else {
                high = mid
            }
        }
        if low < days.count, days[low] == day { return }
        days.insert(day, at: low)
    }

    static func dayComesBefore(_ left: String, _ right: String) -> Bool {
        if left == right { return false }
        if left.isEmpty { return false }
        if right.isEmpty { return true }
        return left > right
    }

    static func merge(_ left: [LibraryPhoto], _ right: [LibraryPhoto]) -> [LibraryPhoto] {
        var merged: [LibraryPhoto] = []
        merged.reserveCapacity(left.count + right.count)
        var i = 0
        var j = 0
        while i < left.count && j < right.count {
            if LibraryCatalogOrder.isBefore(right[j], left[i]) {
                merged.append(right[j])
                j += 1
            } else {
                merged.append(left[i])
                i += 1
            }
        }
        if i < left.count { merged.append(contentsOf: left[i...]) }
        if j < right.count { merged.append(contentsOf: right[j...]) }
        return merged
    }
}

/// Whether a walk may replace the grid before it finishes.
enum CatalogRefresh {
    /// A catch-up walk keeps the saved list until the finished snapshot arrives.
    /// Partial batches stay off the grid, so the list does not shrink.
    static func publishesPartialList(refreshing: Bool) -> Bool {
        !refreshing
    }
}

/// One message from a library walk, already parsed.
enum LibraryScanUpdate: Sendable {
    case photos(LibraryCatalogSnapshot)
    case progress(String)
    case absent
    case finished(LibraryCatalogSnapshot, cached: Bool)
    case resumable(LibraryCatalogSnapshot)
    case incomplete(LibraryCatalogSnapshot)

    var isTerminal: Bool {
        switch self {
        case .absent, .finished, .resumable, .incomplete:
            return true
        case .photos, .progress:
            return false
        }
    }
}

/// Turns scan JSON into snapshots. Parsing stays with the caller’s task.
///
/// A live walk publishes a partial list on a time interval or after a large
/// batch. A saved catalog (`cachedMode`) keeps every photo until the closing
/// line, then publishes one finished snapshot.
struct LibraryScanAssembler {
    /// How often a partial list is published while a walk is still running.
    static let publishInterval: TimeInterval = 0.75
    /// A partial list is also published after this many new photos.
    static let publishBatch = 4_000

    private let root: URL
    private let cachedMode: Bool
    private var builder = LibraryCatalogBuilder()
    private var pending: [LibraryPhoto] = []
    private var dates = CatalogDates()
    private var lastPublish: TimeInterval = 0

    init(root: URL, cachedMode: Bool = false) {
        if root.hasDirectoryPath {
            self.root = root
        } else {
            self.root = URL(fileURLWithPath: root.path, isDirectory: true)
        }
        self.cachedMode = cachedMode
        if cachedMode {
            pending.reserveCapacity(8_192)
        }
    }

    mutating func ingest(line: String, now: TimeInterval) -> LibraryScanUpdate? {
        guard let fields = CatalogFields.parse(line) else { return nil }
        switch fields.event {
        case "absent":
            return .absent
        case "photo":
            pending.append(photo(fields))
            if cachedMode { return nil }
            return publishIfDue(now: now)
        case "progress":
            if cachedMode { return nil }
            return .progress(Self.progressText(fields))
        case "done":
            let cached = fields.cached || cachedMode
            if cachedMode {
                let snapshot = LibraryCatalogBuilder.grouped(pending)
                pending.removeAll()
                if fields.complete == false {
                    return .resumable(snapshot)
                }
                return .finished(snapshot, cached: true)
            }
            return .finished(flush(), cached: cached)
        default:
            return nil
        }
    }

    func incomplete() -> LibraryScanUpdate {
        if cachedMode {
            return .incomplete(LibraryCatalogBuilder.grouped(pending))
        }
        var copy = self
        return .incomplete(copy.flush())
    }

    private mutating func publishIfDue(now: TimeInterval) -> LibraryScanUpdate? {
        let due = pending.count >= Self.publishBatch || now - lastPublish >= Self.publishInterval
        guard due, !pending.isEmpty else { return nil }
        lastPublish = now
        return .photos(flush())
    }

    private mutating func flush() -> LibraryCatalogSnapshot {
        if !pending.isEmpty {
            builder.add(pending)
            pending.removeAll(keepingCapacity: true)
        }
        return builder.snapshot()
    }

    private mutating func photo(_ fields: CatalogFields) -> LibraryPhoto {
        let path = fields.path
        let name = fields.name.isEmpty ? Self.lastComponent(path) : fields.name
        let place = fields.placeName.isEmpty ? nil : fields.placeName
        let resolved = MediaKind.resolved(
            name: name,
            kind: fields.kind,
            types: fields.mediaTypes,
            width: fields.width,
            height: fields.height,
            fps: fields.fps
        )
        return LibraryPhoto(
            id: path,
            name: name,
            date: dates.captureDate(day: fields.day, captured: fields.captured, timeKnown: fields.timeKnown),
            day: fields.day,
            fileURL: URL(fileURLWithPath: path, isDirectory: false, relativeTo: root),
            assetLocalID: nil,
            timeKnown: CatalogDates.timeKnown(day: fields.day, captured: fields.captured, timeKnown: fields.timeKnown),
            latitude: fields.latitude,
            longitude: fields.longitude,
            placeName: place,
            kind: resolved.kind,
            mediaTypes: resolved.types,
            pixelWidth: fields.width,
            pixelHeight: fields.height
        )
    }

    private static func lastComponent(_ path: String) -> String {
        guard let slash = path.lastIndex(of: "/") else { return path }
        return String(path[path.index(after: slash)...])
    }

    private static func progressText(_ fields: CatalogFields) -> String {
        let whereText = fields.dir.isEmpty ? "the library" : fields.dir
        return "Scanning \(whereText) · \(fields.seen) files · \(Int(fields.perSecond))/s"
    }
}

/// One catalog or scan line. The fields we keep are flat, so this walks the
/// JSON text instead of building a dictionary for every photo.
struct CatalogFields {
    var event = ""
    var path = ""
    var name = ""
    var day = ""
    /// Full capture time from the catalog, empty when the catalog has none.
    var captured = ""
    /// Nil for a catalog written before the full time was kept.
    var timeKnown: Bool? = nil
    var dir = ""
    var seen = 0
    var perSecond = 0.0
    var cached = false
    var scanning = false
    var complete: Bool?
    var count = 0
    var latitude: Double?
    var longitude: Double?
    var placeName = ""
    var kind = ""
    var mediaTypes: [String] = []
    var width: Int?
    var height: Int?
    var fps: Double?

    static func parse(_ line: String) -> CatalogFields? {
        let utf8 = line.utf8
        var index = utf8.startIndex
        let end = utf8.endIndex
        while index < end, utf8[index] == 0x20 || utf8[index] == 0x09 {
            index = utf8.index(after: index)
        }
        guard index < end, utf8[index] == UInt8(ascii: "{") else { return nil }
        var fields = CatalogFields()
        while index < end {
            guard let keyQuote = utf8[index...].firstIndex(of: UInt8(ascii: "\"")) else { break }
            let keyStart = utf8.index(after: keyQuote)
            guard let keyEnd = utf8[keyStart...].firstIndex(of: UInt8(ascii: "\"")) else { return nil }
            let key = String(line[keyStart..<keyEnd])
            index = utf8.index(after: keyEnd)
            while index < end, utf8[index] != UInt8(ascii: ":") {
                index = utf8.index(after: index)
            }
            guard index < end else { return nil }
            index = utf8.index(after: index)
            while index < end, utf8[index] == 0x20 || utf8[index] == 0x09 {
                index = utf8.index(after: index)
            }
            guard index < end else { return nil }
            let byte = utf8[index]
            if byte == UInt8(ascii: "\"") {
                guard let (value, next) = readString(line, utf8: utf8, from: utf8.index(after: index)) else {
                    return nil
                }
                switch key {
                case "event": fields.event = value
                case "path": fields.path = value
                case "name": fields.name = value
                case "day": fields.day = value
                case "captured": fields.captured = value
                case "dir": fields.dir = value
                case "place", "place_name": fields.placeName = value
                case "kind": fields.kind = value
                default: break
                }
                index = next
            } else if byte == UInt8(ascii: "t") || byte == UInt8(ascii: "f") {
                let flag = byte == UInt8(ascii: "t")
                index = utf8.index(index, offsetBy: flag ? 4 : 5, limitedBy: end) ?? end
                switch key {
                case "cached": fields.cached = flag
                case "time_known": fields.timeKnown = flag
                case "scanning": fields.scanning = flag
                case "complete": fields.complete = flag
                default: break
                }
            } else if byte == UInt8(ascii: "n") {
                index = utf8.index(index, offsetBy: 4, limitedBy: end) ?? end
            } else if byte == UInt8(ascii: "[") {
                if key == "media_types" {
                    guard let (values, next) = readStringArray(line, utf8: utf8, from: index) else { return nil }
                    fields.mediaTypes = values
                    index = next
                } else {
                    guard let next = skipContainer(utf8, from: index, open: UInt8(ascii: "["), close: UInt8(ascii: "]")) else {
                        return nil
                    }
                    index = next
                }
            } else if byte == UInt8(ascii: "{") {
                guard let next = skipContainer(utf8, from: index, open: UInt8(ascii: "{"), close: UInt8(ascii: "}")) else {
                    return nil
                }
                index = next
            } else {
                let numberStart = index
                while index < end {
                    let mark = utf8[index]
                    if mark == UInt8(ascii: ",") || mark == UInt8(ascii: "}") || mark == 0x20 || mark == 0x09 {
                        break
                    }
                    index = utf8.index(after: index)
                }
                let token = String(line[numberStart..<index])
                let whole = Int(token) ?? Int(Double(token) ?? 0)
                let real = Double(token) ?? 0
                switch key {
                case "seen": fields.seen = whole
                case "count": fields.count = whole
                case "per_second": fields.perSecond = real
                case "latitude", "lat": fields.latitude = real
                case "longitude", "lon": fields.longitude = real
                case "width": fields.width = whole
                case "height": fields.height = whole
                case "fps": fields.fps = real
                default: break
                }
            }
        }
        return fields
    }

    private static func readStringArray(
        _ line: String,
        utf8: String.UTF8View,
        from start: String.Index
    ) -> ([String], String.Index)? {
        var index = utf8.index(after: start)
        let end = utf8.endIndex
        var values: [String] = []
        while index < end {
            let byte = utf8[index]
            if byte == UInt8(ascii: "]") {
                return (values, utf8.index(after: index))
            }
            if byte == UInt8(ascii: "\"") {
                guard let (value, next) = readString(line, utf8: utf8, from: utf8.index(after: index)) else {
                    return nil
                }
                values.append(value)
                index = next
                continue
            }
            index = utf8.index(after: index)
        }
        return nil
    }

    private static func skipContainer(
        _ utf8: String.UTF8View,
        from start: String.Index,
        open: UInt8,
        close: UInt8
    ) -> String.Index? {
        var depth = 0
        var index = start
        let end = utf8.endIndex
        var inString = false
        var escaped = false
        while index < end {
            let byte = utf8[index]
            if inString {
                if escaped {
                    escaped = false
                } else if byte == UInt8(ascii: "\\") {
                    escaped = true
                } else if byte == UInt8(ascii: "\"") {
                    inString = false
                }
            } else if byte == UInt8(ascii: "\"") {
                inString = true
            } else if byte == open {
                depth += 1
            } else if byte == close {
                depth -= 1
                if depth == 0 {
                    return utf8.index(after: index)
                }
            }
            index = utf8.index(after: index)
        }
        return nil
    }

    private static func readString(
        _ line: String,
        utf8: String.UTF8View,
        from start: String.Index
    ) -> (String, String.Index)? {
        var index = start
        let end = utf8.endIndex
        var plain = true
        while index < end {
            let byte = utf8[index]
            if byte == UInt8(ascii: "\\") {
                plain = false
                let next = utf8.index(after: index)
                guard next < end else { return nil }
                index = utf8.index(after: next)
                continue
            }
            if byte == UInt8(ascii: "\"") {
                if plain {
                    return (String(line[start..<index]), utf8.index(after: index))
                }
                return (unescape(String(line[start..<index])), utf8.index(after: index))
            }
            index = utf8.index(after: index)
        }
        return nil
    }

    private static func unescape(_ text: String) -> String {
        var out = ""
        out.reserveCapacity(text.count)
        var escaping = false
        var hex = ""
        var unicode = false
        for character in text {
            if unicode {
                hex.append(character)
                if hex.count == 4 {
                    if let value = UInt32(hex, radix: 16), let scalar = UnicodeScalar(value) {
                        out.append(Character(scalar))
                    }
                    unicode = false
                    hex = ""
                }
                continue
            }
            if escaping {
                switch character {
                case "\"": out.append("\"")
                case "\\": out.append("\\")
                case "/": out.append("/")
                case "n": out.append("\n")
                case "r": out.append("\r")
                case "t": out.append("\t")
                case "u": unicode = true
                default: out.append(character)
                }
                escaping = false
                continue
            }
            if character == "\\" {
                escaping = true
                continue
            }
            out.append(character)
        }
        return out
    }
}

/// Capture days already seen. A large library repeats a few thousand days.
struct CatalogDates {
    private var cache: [String: Date] = [:]
    private var missing: Set<String> = []
    private var calendar: Calendar = {
        // The catalog only knows the capture day. Local midnight keeps the
        // caption on that day, where UTC midnight shows the evening before.
        Calendar(identifier: .gregorian)
    }()

    /// The capture moment for sorting and the caption.
    ///
    /// The full time wins when the catalog has one. A catalog written before
    /// the full time was kept gives local midnight, as before.
    mutating func captureDate(day: String, captured: String, timeKnown: Bool?) -> Date? {
        if !captured.isEmpty, let full = CaptureDate.parseCatalog(captured) {
            return full
        }
        return date(for: day)
    }

    /// False when the photo has a day but no known time, so the caption shows
    /// the day alone. An older catalog has no marker; there a missing full
    /// time means the time is unknown.
    static func timeKnown(day: String, captured: String, timeKnown: Bool?) -> Bool {
        if let timeKnown { return timeKnown && !captured.isEmpty }
        return !captured.isEmpty
    }

    mutating func date(for day: String) -> Date? {
        if day.isEmpty || missing.contains(day) { return nil }
        if let found = cache[day] { return found }
        let parts = day.split(separator: "-")
        guard parts.count == 3,
              let year = Int(parts[0]),
              let month = Int(parts[1]),
              let dayNumber = Int(parts[2])
        else {
            missing.insert(day)
            return nil
        }
        var components = DateComponents()
        components.year = year
        components.month = month
        components.day = dayNumber
        guard let date = calendar.date(from: components) else {
            missing.insert(day)
            return nil
        }
        cache[day] = date
        return date
    }
}

/// Reads scan JSON off the drawing actor and yields a snapshot at a steady pace.
enum LibraryScanPump {
    /// Bytes read from the pipe before the buffer is split on newlines.
    static let chunkBytes = 256 * 1024

    static func updates(
        from handle: FileHandle,
        library: URL,
        cachedMode: Bool = false
    ) -> AsyncStream<LibraryScanUpdate> {
        AsyncStream { continuation in
            let task = Task.detached(priority: .userInitiated) {
                var assembler = LibraryScanAssembler(root: library, cachedMode: cachedMode)
                let started = Date()
                var terminal = false
                func consume(_ line: String) {
                    if terminal || Task.isCancelled { return }
                    let now = Date().timeIntervalSince(started)
                    guard let update = assembler.ingest(line: line, now: now) else { return }
                    continuation.yield(update)
                    if update.isTerminal {
                        terminal = true
                    }
                }
                var buffer = Data()
                buffer.reserveCapacity(chunkBytes)
                while !Task.isCancelled && !terminal {
                    let piece: Data
                    do {
                        piece = try LibraryScanPump.readChunk(handle)
                    } catch {
                        if !terminal {
                            continuation.yield(assembler.incomplete())
                            terminal = true
                        }
                        break
                    }
                    if piece.isEmpty {
                        if !buffer.isEmpty {
                            consume(String(decoding: buffer, as: UTF8.self))
                        }
                        break
                    }
                    buffer.append(piece)
                    var start = buffer.startIndex
                    while let newline = buffer[start...].firstIndex(of: 0x0A) {
                        var end = newline
                        if end > start, buffer[buffer.index(before: end)] == 0x0D {
                            end = buffer.index(before: end)
                        }
                        if end > start {
                            consume(String(decoding: buffer[start..<end], as: UTF8.self))
                            if terminal || Task.isCancelled { break }
                        }
                        start = buffer.index(after: newline)
                    }
                    if start > buffer.startIndex {
                        buffer.removeSubrange(..<start)
                    }
                }
                if !terminal, !Task.isCancelled {
                    continuation.yield(assembler.incomplete())
                }
                continuation.finish()
            }
            continuation.onTermination = { _ in
                task.cancel()
            }
        }
    }

    private static func readChunk(_ handle: FileHandle) throws -> Data {
        #if os(macOS) || os(iOS)
        return try handle.read(upToCount: chunkBytes) ?? Data()
        #else
        return handle.readData(ofLength: chunkBytes)
        #endif
    }
}
