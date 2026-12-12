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
            return left.name.localizedStandardCompare(right.name) == .orderedAscending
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
        var builder = LibraryCatalogBuilder()
        builder.add(photos)
        return builder.snapshot()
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

    private static func dayComesBefore(_ left: String, _ right: String) -> Bool {
        if left == right { return false }
        if left.isEmpty { return false }
        if right.isEmpty { return true }
        return left > right
    }

    private static func merge(_ left: [LibraryPhoto], _ right: [LibraryPhoto]) -> [LibraryPhoto] {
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

/// One message from a library walk, already parsed.
enum LibraryScanUpdate: Sendable {
    case photos(LibraryCatalogSnapshot)
    case progress(String)
    case absent
    case finished(LibraryCatalogSnapshot, cached: Bool)
    case incomplete(LibraryCatalogSnapshot)

    var isTerminal: Bool {
        switch self {
        case .absent, .finished, .incomplete:
            return true
        case .photos, .progress:
            return false
        }
    }
}

/// Turns scan JSON into snapshots. Parsing stays with the caller’s task.
/// A snapshot is produced on a time interval or after a large batch, and when
/// the walk finishes.
struct LibraryScanAssembler {
    /// How often a partial list is published while lines are still arriving.
    static let publishInterval: TimeInterval = 0.75
    /// A partial list is also published after this many new photos.
    static let publishBatch = 4_000

    private let root: URL
    private var builder = LibraryCatalogBuilder()
    private var pending: [LibraryPhoto] = []
    private var lastPublish: TimeInterval = 0

    init(root: URL) {
        self.root = root
    }

    mutating func ingest(line: String, now: TimeInterval) -> LibraryScanUpdate? {
        guard let object = Self.object(line), let event = object["event"] as? String else {
            return nil
        }
        switch event {
        case "absent":
            return .absent
        case "photo":
            pending.append(Self.photo(object, root: root))
            return publishIfDue(now: now)
        case "progress":
            return .progress(Self.progressText(object))
        case "done":
            let cached = object["cached"] as? Bool ?? false
            return .finished(flush(), cached: cached)
        default:
            return nil
        }
    }

    func incomplete() -> LibraryScanUpdate {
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

    private static func object(_ line: String) -> [String: Any]? {
        guard let data = line.data(using: .utf8) else { return nil }
        return try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    }

    private static func photo(_ object: [String: Any], root: URL) -> LibraryPhoto {
        let path = object["path"] as? String ?? ""
        let name = object["name"] as? String ?? URL(fileURLWithPath: path).lastPathComponent
        let day = object["day"] as? String ?? ""
        return LibraryPhoto(
            id: path,
            name: name,
            date: dayDate(day),
            day: day,
            fileURL: root.appendingPathComponent(path),
            assetLocalID: nil
        )
    }

    private static func progressText(_ object: [String: Any]) -> String {
        let dir = object["dir"] as? String ?? ""
        let seen = intValue(object["seen"])
        let rate = doubleValue(object["per_second"])
        let whereText = dir.isEmpty ? "the library" : dir
        return "Scanning \(whereText) · \(seen) files · \(Int(rate))/s"
    }

    private static func intValue(_ value: Any?) -> Int {
        if let number = value as? Int { return number }
        if let number = value as? Double { return Int(number) }
        if let number = value as? NSNumber { return number.intValue }
        return 0
    }

    private static func doubleValue(_ value: Any?) -> Double {
        if let number = value as? Double { return number }
        if let number = value as? Int { return Double(number) }
        if let number = value as? NSNumber { return number.doubleValue }
        return 0
    }

    private static func dayDate(_ day: String) -> Date? {
        let parts = day.split(separator: "-")
        guard parts.count == 3,
              let year = Int(parts[0]),
              let month = Int(parts[1]),
              let day = Int(parts[2])
        else { return nil }
        var components = DateComponents()
        components.calendar = Calendar(identifier: .gregorian)
        components.timeZone = TimeZone(identifier: "UTC")
        components.year = year
        components.month = month
        components.day = day
        return components.date
    }
}

/// Reads scan JSON off the drawing actor and yields a snapshot at a steady pace.
enum LibraryScanPump {
    static func updates(from handle: FileHandle, library: URL) -> AsyncStream<LibraryScanUpdate> {
        AsyncStream { continuation in
            let task = Task.detached(priority: .userInitiated) {
                var assembler = LibraryScanAssembler(root: library)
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
                #if os(macOS) || os(iOS)
                do {
                    for try await line in handle.bytes.lines {
                        if Task.isCancelled || terminal { break }
                        consume(line)
                    }
                } catch {
                    if !terminal {
                        continuation.yield(assembler.incomplete())
                        terminal = true
                    }
                }
                #else
                let text = String(data: handle.readDataToEndOfFile(), encoding: .utf8) ?? ""
                for line in text.split(whereSeparator: \.isNewline) {
                    if Task.isCancelled || terminal { break }
                    consume(String(line))
                }
                #endif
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
}
