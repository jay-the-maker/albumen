// SPDX-License-Identifier: Apache-2.0

import Foundation

/// The library the phone last read from a paired Mac. It lives in Albumen's
/// data folder. The photo folder is not a destination.
struct SavedLibrarySnapshot: Equatable {
    var savedAtMs: Int64
    var libraryName: String
    var deviceID: String
    var hostID: String
    var baseURL: String
    var catalog: String
    var events: String
    var albums: String
    var smartAlbums: String
    var places: String
    var people: String
    var annotations: String
    var transcripts: String = ""

    static let empty = SavedLibrarySnapshot(
        savedAtMs: 0,
        libraryName: "",
        deviceID: "",
        hostID: "",
        baseURL: "",
        catalog: "",
        events: "",
        albums: "",
        smartAlbums: "",
        places: "",
        people: "",
        annotations: ""
    )
}

enum LibrarySnapshotStore {
    static let fileName = "saved-library.json"

    static func save(_ snapshot: SavedLibrarySnapshot, directory: URL) throws {
        let object: [String: Any] = [
            "v": 1,
            "saved_at_ms": snapshot.savedAtMs,
            "library_name": snapshot.libraryName,
            "device_id": snapshot.deviceID,
            "host_id": snapshot.hostID,
            "base_url": snapshot.baseURL,
            "catalog": snapshot.catalog,
            "events": snapshot.events,
            "albums": snapshot.albums,
            "smart_albums": snapshot.smartAlbums,
            "places": snapshot.places,
            "people": snapshot.people,
            "annotations": snapshot.annotations,
            "transcripts": snapshot.transcripts,
        ]
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        try data.write(to: directory.appendingPathComponent(fileName), options: .atomic)
    }

    static func load(directory: URL) -> SavedLibrarySnapshot? {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file, options: .mappedIfSafe),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        let catalog = object["catalog"] as? String ?? ""
        if catalog.isEmpty && (object["library_name"] as? String ?? "").isEmpty {
            return nil
        }
        return SavedLibrarySnapshot(
            savedAtMs: int64Field(object["saved_at_ms"]),
            libraryName: object["library_name"] as? String ?? "",
            deviceID: object["device_id"] as? String ?? "",
            hostID: object["host_id"] as? String ?? "",
            baseURL: object["base_url"] as? String ?? "",
            catalog: catalog,
            events: object["events"] as? String ?? "",
            albums: object["albums"] as? String ?? "",
            smartAlbums: object["smart_albums"] as? String ?? "",
            places: object["places"] as? String ?? "",
            people: object["people"] as? String ?? "",
            annotations: object["annotations"] as? String ?? "",
            transcripts: object["transcripts"] as? String ?? ""
        )
    }

    /// True when a saved library is on disk. Reads the file size only, never the
    /// contents, so it is safe to ask before the first frame.
    static func exists(directory: URL) -> Bool {
        let path = directory.appendingPathComponent(fileName).path
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: path),
              let size = attributes[.size] as? NSNumber
        else { return false }
        return size.int64Value > 0
    }

    static func remove(directory: URL) {
        let file = directory.appendingPathComponent(fileName)
        if FileManager.default.fileExists(atPath: file.path) {
            try? FileManager.default.removeItem(at: file)
        }
    }

    private static func int64Field(_ value: Any?) -> Int64 {
        if let number = value as? Int64 { return number }
        if let number = value as? Int { return Int64(number) }
        if let number = value as? NSNumber { return number.int64Value }
        if let text = value as? String, let number = Int64(text) { return number }
        return 0
    }
}

/// How much of the library is on screen. A summary has every day with its
/// cover photo and count. The full catalog has every photo.
enum LibraryDetail: Equatable, Sendable {
    case summary
    case full
}

/// What a grid shows before it has anything to draw. A library that is still
/// loading is never shown as an empty one.
enum LibraryContent: Equatable {
    case loading
    case empty
    case ready

    static func decide(itemCount: Int, needsFullCatalog: Bool, detail: LibraryDetail, loadPending: Bool) -> LibraryContent {
        let haveItems = itemCount > 0 && !(needsFullCatalog && detail == .summary)
        if haveItems { return .ready }
        if needsFullCatalog && detail == .summary { return .loading }
        return loadPending ? .loading : .empty
    }

    static func loadingText(libraryName: String, photoCount: Int?) -> String {
        guard let photoCount, photoCount > 0 else { return "Loading your library…" }
        let name = libraryName.isEmpty ? "your library" : libraryName
        return "Loading \(name)… \(PhotoCountText.line(photoCount))"
    }
}

/// The days of the saved library with a cover photo and a count each. It is a
/// small file next to the saved catalog, so Events can draw in a moment.
struct SavedEventsSummary: Equatable, Sendable {
    struct Row: Equatable, Sendable {
        var day: String
        var count: Int
        var mixed: Bool
        var coverID: String
        var coverName: String
        var coverKind: String
    }

    var libraryName: String
    var photoCount: Int
    var savedAtMs: Int64
    var mediaCounts: [String: Int]
    var mediaMixed: Bool
    var rows: [Row]

    static func make(libraryName: String, catalog: LibraryCatalogSnapshot) -> SavedEventsSummary {
        let rows = catalog.events.compactMap { event -> Row? in
            guard let cover = event.photos.first else { return nil }
            return Row(
                day: event.day,
                count: event.summaryCount ?? event.photos.count,
                mixed: event.summaryCount == nil ? MediaKind.isMixed(event.photos) : event.summaryMixed,
                coverID: cover.id,
                coverName: cover.name,
                coverKind: cover.kind
            )
        }
        return SavedEventsSummary(
            libraryName: libraryName,
            photoCount: catalog.photos.count,
            savedAtMs: OfflineEditQueue.nowMs(),
            mediaCounts: MediaKind.counts(catalog.photos),
            mediaMixed: MediaKind.isMixed(catalog.photos),
            rows: rows
        )
    }

    func events() -> [LibraryEvent] {
        var dates = CatalogDates()
        return rows.map { row in
            let cover = LibraryPhoto(
                id: row.coverID,
                name: row.coverName,
                date: dates.date(for: row.day),
                day: row.day,
                fileURL: nil,
                assetLocalID: PhoneAssetInfo.localID(fromPhotoID: row.coverID),
                kind: row.coverKind
            )
            return LibraryEvent(day: row.day, cover: cover, count: row.count, mixed: row.mixed)
        }
    }

    /// Days and counts read straight from the saved catalog text, one pass over
    /// the bytes with no photo built. A phone that saved only the full catalog
    /// gets its summary this way once.
    static func scan(catalog: String, libraryName: String, savedAtMs: Int64) -> SavedEventsSummary {
        var text = catalog
        text.makeContiguousUTF8()
        return text.withUTF8 { scan(bytes: $0, libraryName: libraryName, savedAtMs: savedAtMs) }
    }

    private static let dayKey = Array("\"day\":\"".utf8)
    private static let pathKey = Array("\"path\":\"".utf8)
    private static let nameKey = Array("\"name\":\"".utf8)
    private static let kindKey = Array("\"kind\":\"".utf8)
    private static let typesKey = Array("\"media_types\":[".utf8)

    private static func scan(bytes: UnsafeBufferPointer<UInt8>, libraryName: String, savedAtMs: Int64) -> SavedEventsSummary {
        var rowsByDay: [String: Row] = [:]
        var counts: [String: Int] = [:]
        var mixedAll = false
        var total = 0
        guard let base = bytes.baseAddress else {
            return SavedEventsSummary(libraryName: libraryName, photoCount: 0, savedAtMs: savedAtMs, mediaCounts: [:], mediaMixed: false, rows: [])
        }
        var at = 0
        while at < bytes.count {
            let length: Int
            if let hit = memchr(base + at, 10, bytes.count - at) {
                length = base.distance(to: hit.assumingMemoryBound(to: UInt8.self)) - at
            } else {
                length = bytes.count - at
            }
            defer { at += length + 1 }
            guard length > 2 else { continue }
            let line = UnsafeRawBufferPointer(start: base + at, count: length)
            var escaped = false
            let path = value(after: pathKey, in: line, escaped: &escaped)
            if escaped {
                guard let fields = CatalogFields.parse(String(decoding: line, as: UTF8.self)), !fields.path.isEmpty else { continue }
                add(fields: fields, to: &rowsByDay, counts: &counts, mixedAll: &mixedAll, total: &total)
                continue
            }
            guard let path, !path.isEmpty else { continue }
            let day = value(after: dayKey, in: line, escaped: &escaped) ?? ""
            let kind = value(after: kindKey, in: line, escaped: &escaped) ?? ""
            if escaped {
                guard let fields = CatalogFields.parse(String(decoding: line, as: UTF8.self)), !fields.path.isEmpty else { continue }
                add(fields: fields, to: &rowsByDay, counts: &counts, mixedAll: &mixedAll, total: &total)
                continue
            }
            total += 1
            var name = ""
            if kind.isEmpty || rowsByDay[day] == nil {
                name = value(after: nameKey, in: line, escaped: &escaped) ?? ""
                if name.isEmpty, let slash = path.lastIndex(of: "/") {
                    name = String(path[path.index(after: slash)...])
                } else if name.isEmpty {
                    name = path
                }
            }
            let resolvedKind = kind.isEmpty ? MediaKind.kind(forName: name) : kind
            let mixed = resolvedKind != "photo"
            if mixed { mixedAll = true }
            if var row = rowsByDay[day] {
                row.count += 1
                row.mixed = row.mixed || mixed
                rowsByDay[day] = row
            } else {
                rowsByDay[day] = Row(day: day, count: 1, mixed: mixed, coverID: path, coverName: name, coverKind: kind)
            }
            tally(types: line, into: &counts)
        }
        let days = rowsByDay.keys.sorted { LibraryCatalogBuilder.dayComesBefore($0, $1) }
        return SavedEventsSummary(
            libraryName: libraryName,
            photoCount: total,
            savedAtMs: savedAtMs,
            mediaCounts: counts,
            mediaMixed: mixedAll,
            rows: days.compactMap { rowsByDay[$0] }
        )
    }

    private static func add(
        fields: CatalogFields,
        to rows: inout [String: Row],
        counts: inout [String: Int],
        mixedAll: inout Bool,
        total: inout Int
    ) {
        total += 1
        let name = fields.name.isEmpty ? (fields.path.split(separator: "/").last.map(String.init) ?? fields.path) : fields.name
        let kind = fields.kind.isEmpty ? MediaKind.kind(forName: name) : fields.kind
        let mixed = kind != "photo"
        if mixed { mixedAll = true }
        if var row = rows[fields.day] {
            row.count += 1
            row.mixed = row.mixed || mixed
            rows[fields.day] = row
        } else {
            rows[fields.day] = Row(day: fields.day, count: 1, mixed: mixed, coverID: fields.path, coverName: name, coverKind: fields.kind)
        }
        for tag in fields.mediaTypes where MediaKind.order.contains(tag) {
            counts[tag, default: 0] += 1
        }
    }

    private static func tally(types line: UnsafeRawBufferPointer, into counts: inout [String: Int]) {
        guard let start = find(typesKey, in: line) else { return }
        var index = start
        while index < line.count, line[index] != UInt8(ascii: "]") {
            if line[index] == UInt8(ascii: "\"") {
                var end = index + 1
                while end < line.count, line[end] != UInt8(ascii: "\"") { end += 1 }
                if end < line.count {
                    let tag = String(decoding: UnsafeRawBufferPointer(rebasing: line[(index + 1)..<end]), as: UTF8.self)
                    if MediaKind.order.contains(tag) {
                        counts[tag, default: 0] += 1
                    }
                }
                index = end + 1
            } else {
                index += 1
            }
        }
    }

    private static func find(_ needle: [UInt8], in line: UnsafeRawBufferPointer) -> Int? {
        needle.withUnsafeBytes { key in
            guard let base = line.baseAddress,
                  let hit = memmem(base, line.count, key.baseAddress, key.count)
            else { return nil }
            return base.distance(to: UnsafeRawPointer(hit)) + key.count
        }
    }

    /// The string after a key, or nil. Sets escaped when the value has a
    /// backslash, so the caller reads that line with the full parser instead.
    private static func value(after key: [UInt8], in line: UnsafeRawBufferPointer, escaped: inout Bool) -> String? {
        guard let start = find(key, in: line) else { return nil }
        var end = start
        while end < line.count, line[end] != UInt8(ascii: "\"") {
            if line[end] == UInt8(ascii: "\\") {
                escaped = true
                return nil
            }
            end += 1
        }
        guard end < line.count else { return nil }
        return String(decoding: UnsafeRawBufferPointer(rebasing: line[start..<end]), as: UTF8.self)
    }
}

enum SavedEventsStore {
    static let fileName = "saved-events.json"

    static func exists(directory: URL) -> Bool {
        let path = directory.appendingPathComponent(fileName).path
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: path),
              let size = attributes[.size] as? NSNumber
        else { return false }
        return size.int64Value > 0
    }

    static func save(_ summary: SavedEventsSummary, directory: URL) throws {
        let rows: [[Any]] = summary.rows.map { row in
            [row.day, row.count, row.mixed ? 1 : 0, row.coverID, row.coverName, row.coverKind]
        }
        let object: [String: Any] = [
            "v": 1,
            "library_name": summary.libraryName,
            "photo_count": summary.photoCount,
            "saved_at_ms": summary.savedAtMs,
            "media_counts": summary.mediaCounts,
            "media_mixed": summary.mediaMixed,
            "events": rows,
        ]
        let data = try JSONSerialization.data(withJSONObject: object)
        try data.write(to: directory.appendingPathComponent(fileName), options: .atomic)
    }

    static func load(directory: URL) -> SavedEventsSummary? {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file, options: .mappedIfSafe),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["events"] as? [[Any]]
        else { return nil }
        let parsed = rows.compactMap { row -> SavedEventsSummary.Row? in
            guard row.count >= 6,
                  let day = row[0] as? String,
                  let count = (row[1] as? NSNumber)?.intValue,
                  let mixed = row[2] as? NSNumber,
                  let id = row[3] as? String,
                  let name = row[4] as? String,
                  let kind = row[5] as? String
            else { return nil }
            return SavedEventsSummary.Row(day: day, count: count, mixed: mixed.intValue != 0, coverID: id, coverName: name, coverKind: kind)
        }
        guard !parsed.isEmpty else { return nil }
        var counts: [String: Int] = [:]
        for (key, value) in (object["media_counts"] as? [String: Any]) ?? [:] {
            if let number = value as? NSNumber { counts[key] = number.intValue }
        }
        return SavedEventsSummary(
            libraryName: object["library_name"] as? String ?? "",
            photoCount: (object["photo_count"] as? NSNumber)?.intValue ?? parsed.reduce(0) { $0 + $1.count },
            savedAtMs: (object["saved_at_ms"] as? NSNumber)?.int64Value ?? 0,
            mediaCounts: counts,
            mediaMixed: (object["media_mixed"] as? Bool) ?? false,
            rows: parsed
        )
    }

    static func remove(directory: URL) {
        try? FileManager.default.removeItem(at: directory.appendingPathComponent(fileName))
    }
}


/// What the phone decides at launch, before anything is drawn. It looks at two
/// small things, the pairing file and the size of the saved library, and never
/// waits on the network or parses the saved library.
struct PhoneLaunchPlan: Equatable {
    var paired: PairedMac?
    var hasSavedLibrary: Bool

    static func begin(directory: URL?) -> PhoneLaunchPlan {
        guard let directory, let paired = PairingStore.load(directory: directory) else {
            return PhoneLaunchPlan(paired: nil, hasSavedLibrary: false)
        }
        return PhoneLaunchPlan(
            paired: paired,
            hasSavedLibrary: LibrarySnapshotStore.exists(directory: directory)
        )
    }

    /// The first thing the phone shows. A paired phone with a saved library shows
    /// it at once with a small note, and a Mac that cannot be reached never covers it.
    func firstStep() -> ReconnectStep {
        var machine = ReconnectMachine()
        return machine.launch(paired: paired != nil, hasCache: hasSavedLibrary)
    }
}

/// A saved library decoded and ready to draw. Build it off the main thread; the
/// catalog of a large library is hundreds of thousands of rows.
struct PreparedSavedLibrary: @unchecked Sendable {
    var libraryName: String
    var catalogText: String
    var catalog: LibraryCatalogSnapshot
    var events: EventDocument
    var albums: AlbumBook
    var smart: SmartBook
    var places: [GeoPoint]
    var people: PeopleStore.File
    var marks: [String: PhotoMark]
    var transcripts: [String: VideoTranscriptSummary] = [:]
    var transcriptionStatus: String = ""

    /// An older snapshot kept every located photo and every album's photo list,
    /// tens of megabytes of text. Reading that again on launch is what a phone
    /// cannot afford, so such a copy is skipped and the next visit to the Mac
    /// replaces it with the small one.
    static let oversizedPlaces = 8_000_000
    static let oversizedPeople = 8_000_000

    static func load(directory: URL) -> PreparedSavedLibrary? {
        guard let snapshot = LibrarySnapshotStore.load(directory: directory) else { return nil }
        return prepare(snapshot)
    }

    static func prepare(_ snapshot: SavedLibrarySnapshot) -> PreparedSavedLibrary {
        let photos = RemoteCatalog.photos(from: snapshot.catalog)
        return PreparedSavedLibrary(
            libraryName: snapshot.libraryName,
            catalogText: snapshot.catalog,
            catalog: LibraryCatalogBuilder.snapshot(of: photos),
            events: OrganizeStore.decodeEvents(snapshot.events.data(using: .utf8)),
            albums: OrganizeStore.decodeAlbums(snapshot.albums.data(using: .utf8)),
            smart: OrganizeStore.decodeSmart(snapshot.smartAlbums.data(using: .utf8)),
            places: snapshot.places.utf8.count > oversizedPlaces
                ? []
                : GeoPoint.places(from: snapshot.places.data(using: .utf8) ?? Data()),
            people: snapshot.people.utf8.count > oversizedPeople
                ? PeopleStore.File(processed: [], clusters: [])
                : PeopleStore.decode(snapshot.people.data(using: .utf8) ?? Data()),
            marks: AnnotationDecoder.items(from: snapshot.annotations.data(using: .utf8) ?? Data()),
            transcripts: VideoTranscriptStore.parseRemoteResponse(snapshot.transcripts.data(using: .utf8) ?? Data()),
            transcriptionStatus: VideoTranscriptStore.parseRemoteStatus(snapshot.transcripts.data(using: .utf8) ?? Data())
        )
    }
}

/// Prints how long each launch step took after the process started, to stderr,
/// when the ALBUMEN_LAUNCH_TRACE environment variable is set.
enum LaunchTrace {
    private static let enabled = ProcessInfo.processInfo.environment["ALBUMEN_LAUNCH_TRACE"] != nil

    static func mark(_ name: String) {
        #if canImport(Darwin)
        guard enabled else { return }
        var info = kinfo_proc()
        var size = MemoryLayout<kinfo_proc>.stride
        var mib: [Int32] = [CTL_KERN, KERN_PROC, KERN_PROC_PID, getpid()]
        guard sysctl(&mib, 4, &info, &size, nil, 0) == 0 else { return }
        let start = info.kp_proc.p_un.__p_starttime
        let began = Double(start.tv_sec) + Double(start.tv_usec) / 1_000_000
        let ms = Int((Date().timeIntervalSince1970 - began) * 1000)
        FileHandle.standardError.write(Data("albumen-launch +\(ms)ms \(name)\n".utf8))
        #endif
    }
}

/// When ALBUMEN_STALL_LOG names a file, a background thread asks the main queue to run a tiny block
/// every 50 ms and appends a line for each wait longer than 250 ms. It is how a hang is measured, not guessed.
enum MainStallMonitor {
    static func startIfRequested() {
        guard let path = ProcessInfo.processInfo.environment["ALBUMEN_STALL_LOG"], !path.isEmpty else { return }
        let thread = Thread {
            while true {
                let semaphore = DispatchSemaphore(value: 0)
                let sent = DispatchTime.now().uptimeNanoseconds
                DispatchQueue.main.async { semaphore.signal() }
                semaphore.wait()
                let ms = Int((DispatchTime.now().uptimeNanoseconds - sent) / 1_000_000)
                if ms > 250, let data = "stall_ms=\(ms)\n".data(using: .utf8) {
                    if let handle = FileHandle(forWritingAtPath: path) {
                        handle.seekToEndOfFile()
                        handle.write(data)
                        try? handle.close()
                    } else {
                        FileManager.default.createFile(atPath: path, contents: data)
                    }
                }
                Thread.sleep(forTimeInterval: 0.05)
            }
        }
        thread.qualityOfService = .utility
        thread.start()
    }
}


/// One edit made while the Mac was away. Sending it again is the same edit.
struct OfflineEdit: Equatable {
    var kind: String
    var key: String
    var route: String
    var body: String
    var updatedAtMs: Int64

    var id: String { "\(kind)|\(key)" }

    static func annotation(
        path: String,
        favorite: Bool? = nil,
        rating: Int? = nil,
        flagged: Bool? = nil,
        updatedAtMs: Int64
    ) -> OfflineEdit {
        var object: [String: Any] = ["path": path]
        if let favorite { object["favorite"] = favorite }
        if let rating { object["rating"] = rating }
        if let flagged { object["flagged"] = flagged }
        return OfflineEdit(
            kind: "annotation",
            key: path,
            route: "/v1/annotations",
            body: jsonText(object),
            updatedAtMs: updatedAtMs
        )
    }

    static func jsonText(_ object: [String: Any]) -> String {
        guard JSONSerialization.isValidJSONObject(object),
              let data = try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys]),
              let text = String(data: data, encoding: .utf8)
        else { return "{}" }
        return text
    }

    static func object(from text: String) -> [String: Any] {
        guard let data = text.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return [:] }
        return object
    }
}

/// Edits waiting for the Mac. The same edit stored twice is one edit.
/// A later timestamp wins. An older edit still contributes a field the later
/// edit did not set, so nothing the person did is dropped.
struct OfflineEditQueue: Equatable {
    private(set) var edits: [OfflineEdit]
    static let fileName = "offline-edits.json"

    init(edits: [OfflineEdit] = []) {
        self.edits = edits
    }

    static func nowMs(_ date: Date = Date()) -> Int64 {
        Int64((date.timeIntervalSince1970 * 1000).rounded())
    }

    static func millis(fromISO text: String) -> Int64? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        guard let date = formatter.date(from: trimmed) else { return nil }
        return nowMs(date)
    }

    mutating func enqueue(_ edit: OfflineEdit) {
        if let index = edits.firstIndex(where: { $0.id == edit.id }) {
            edits[index] = Self.combined(edits[index], edit)
        } else {
            edits.append(edit)
        }
    }

    func pending() -> [OfflineEdit] {
        edits.sorted { lhs, rhs in
            if lhs.updatedAtMs != rhs.updatedAtMs { return lhs.updatedAtMs < rhs.updatedAtMs }
            return lhs.key < rhs.key
        }
    }

    mutating func acknowledge(_ id: String) {
        edits.removeAll { $0.id == id }
    }

    /// The edits to send, and the ids a newer Mac copy has already superseded.
    func plan(remoteUpdatedMs: [String: Int64]) -> (send: [OfflineEdit], dropIDs: [String]) {
        var send: [OfflineEdit] = []
        var drop: [String] = []
        for edit in pending() {
            if edit.kind == "annotation",
               let remote = remoteUpdatedMs[edit.key],
               edit.updatedAtMs < remote
            {
                drop.append(edit.id)
            } else {
                send.append(edit)
            }
        }
        return (send, drop)
    }

    static func merge(_ left: OfflineEditQueue, _ right: OfflineEditQueue) -> OfflineEditQueue {
        var out = left
        for edit in right.edits {
            out.enqueue(edit)
        }
        return out
    }

    static func load(directory: URL) -> OfflineEditQueue {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["edits"] as? [Any]
        else { return OfflineEditQueue() }
        var edits: [OfflineEdit] = []
        for row in rows {
            guard let item = row as? [String: Any] else { continue }
            let kind = item["kind"] as? String ?? ""
            let key = item["key"] as? String ?? ""
            guard !kind.isEmpty, !key.isEmpty else { continue }
            edits.append(
                OfflineEdit(
                    kind: kind,
                    key: key,
                    route: item["route"] as? String ?? "",
                    body: item["body"] as? String ?? "{}",
                    updatedAtMs: int64Field(item["updated_at_ms"])
                )
            )
        }
        return OfflineEditQueue(edits: edits)
    }

    func save(directory: URL) throws {
        let rows: [[String: Any]] = edits.map { edit in
            [
                "kind": edit.kind,
                "key": edit.key,
                "route": edit.route,
                "body": edit.body,
                "updated_at_ms": edit.updatedAtMs,
            ]
        }
        let data = try JSONSerialization.data(withJSONObject: ["v": 1, "edits": rows], options: [.sortedKeys])
        try data.write(to: directory.appendingPathComponent(Self.fileName), options: .atomic)
    }

    static func remove(directory: URL) {
        let file = directory.appendingPathComponent(fileName)
        if FileManager.default.fileExists(atPath: file.path) {
            try? FileManager.default.removeItem(at: file)
        }
    }

    private static func combined(_ existing: OfflineEdit, _ incoming: OfflineEdit) -> OfflineEdit {
        if incoming.updatedAtMs == existing.updatedAtMs && incoming.body == existing.body {
            return existing
        }
        if incoming.updatedAtMs < existing.updatedAtMs {
            return overlay(base: existing, fill: incoming)
        }
        return overlay(base: incoming, fill: existing)
    }

    /// `base` wins where both set a field. `fill` keeps a field `base` left unset.
    private static func overlay(base: OfflineEdit, fill: OfflineEdit) -> OfflineEdit {
        let body: String
        if base.kind == "annotation" {
            body = mergeObjects(primary: base.body, secondary: fill.body)
        } else if base.key.contains(":add:") || base.key.contains(":remove:") {
            body = mergePaths(primary: base.body, secondary: fill.body)
        } else {
            body = base.body
        }
        return OfflineEdit(
            kind: base.kind,
            key: base.key,
            route: base.route.isEmpty ? fill.route : base.route,
            body: body,
            updatedAtMs: max(base.updatedAtMs, fill.updatedAtMs)
        )
    }

    private static func mergeObjects(primary: String, secondary: String) -> String {
        var merged = OfflineEdit.object(from: secondary)
        for (key, value) in OfflineEdit.object(from: primary) {
            merged[key] = value
        }
        return OfflineEdit.jsonText(merged)
    }

    private static func mergePaths(primary: String, secondary: String) -> String {
        var merged = OfflineEdit.object(from: primary)
        let first = stringList(OfflineEdit.object(from: primary)["paths"])
        let second = stringList(OfflineEdit.object(from: secondary)["paths"])
        var paths = first
        for path in second where !paths.contains(path) {
            paths.append(path)
        }
        merged["paths"] = paths
        return OfflineEdit.jsonText(merged)
    }

    private static func stringList(_ value: Any?) -> [String] {
        if let list = value as? [String] { return list }
        if let list = value as? [Any] {
            return list.compactMap { $0 as? String }
        }
        return []
    }

    private static func int64Field(_ value: Any?) -> Int64 {
        if let number = value as? Int64 { return number }
        if let number = value as? Int { return Int64(number) }
        if let number = value as? NSNumber { return number.int64Value }
        return 0
    }
}

/// What the phone is showing. A saved library is never covered by an error.
enum LibraryPresence: String, Equatable {
    case starting
    case localPhotos
    case showingCache
    case connecting
    case online
    case needsPairing
}

struct ReconnectStep: Equatable {
    var presence: LibraryPresence
    var showsBlockingError: Bool
    var pill: String
    var delaySeconds: Double
}

/// Offline, then online, without a full-screen error when a saved library exists.
struct ReconnectMachine: Equatable {
    /// The library computer's display name, for the connection lines.
    var hostName: String?
    var presence: LibraryPresence = .starting
    var hasCache = false
    var paired = false
    private(set) var failures = 0
    var delaySeconds: Double = 0

    mutating func launch(paired: Bool, hasCache: Bool) -> ReconnectStep {
        self.paired = paired
        self.hasCache = hasCache
        failures = 0
        delaySeconds = 0
        if !paired && !hasCache {
            presence = .localPhotos
            return step(pill: "")
        }
        if hasCache {
            presence = .showingCache
            return step(pill: ConnectionCopy.connecting(hostName))
        }
        presence = .connecting
        return step(pill: ConnectionCopy.looking(hostName))
    }

    mutating func unreachable() -> ReconnectStep {
        failures += 1
        let exponent = min(failures - 1, 5)
        delaySeconds = min(pow(2.0, Double(exponent)), 30)
        if hasCache {
            presence = .showingCache
            return step(pill: ConnectionCopy.offline(hostName))
        }
        presence = paired ? .connecting : .localPhotos
        return step(pill: paired ? ConnectionCopy.looking(hostName) : "")
    }

    mutating func reached() -> ReconnectStep {
        failures = 0
        delaySeconds = 15
        hasCache = true
        presence = .online
        return step(pill: "")
    }

    mutating func unauthorized() -> ReconnectStep {
        failures = 0
        delaySeconds = 30
        presence = .needsPairing
        return step(pill: ConnectionCopy.pairing(hostName))
    }

    /// The app came forward, or the network changed. The next try is immediate.
    mutating func wake() -> ReconnectStep {
        failures = 0
        delaySeconds = 0
        let pill: String
        switch presence {
        case .online:
            pill = ""
        case .showingCache:
            pill = ConnectionCopy.connecting(hostName)
        case .needsPairing:
            pill = ConnectionCopy.pairing(hostName)
        case .localPhotos:
            pill = ""
        case .starting, .connecting:
            pill = hasCache ? ConnectionCopy.connecting(hostName) : (paired ? ConnectionCopy.looking(hostName) : "")
        }
        return step(pill: pill)
    }

    private func step(pill: String) -> ReconnectStep {
        ReconnectStep(
            presence: presence,
            showsBlockingError: false,
            pill: pill,
            delaySeconds: delaySeconds
        )
    }
}

/// The line the phone shows while it reconnects on its own.
/// The paired library computer's display name, as Devices & Roles shows it.
enum LibraryHostName {
    /// The placeholder older versions saved when the computer had no name.
    static let legacyMacFallback = "Your " + "Mac"
    static func paired() -> String? {
        guard let directory = try? AlbumenDataFolder.root(),
              let cached = PairedMacCache.load(directory: directory)
        else { return nil }
        let name = cached.deviceName.trimmingCharacters(in: .whitespacesAndNewlines)
        if name.isEmpty || name == LibraryHostName.legacyMacFallback { return nil }
        return name
    }
}

/// The lines the phone shows about its connection to the library computer.
/// Each takes the library computer's display name, because the library can live
/// on any computer. An unknown name reads "your library computer".
enum ConnectionCopy {
    static func host(_ name: String?) -> String {
        let trimmed = name?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if trimmed.isEmpty || trimmed == LibraryHostName.legacyMacFallback { return "your library computer" }
        return trimmed
    }

    /// Starts a sentence with the host phrase when the name is unknown.
    static func hostAtStart(_ name: String?) -> String {
        let text = host(name)
        return text == "your library computer" ? "Your library computer" : text
    }

    static func offline(_ name: String?) -> String { "\(hostAtStart(name)) offline · showing saved library" }
    static func connecting(_ name: String?) -> String { "Connecting to \(host(name)) · showing saved library" }
    static func looking(_ name: String?) -> String { "Looking for \(host(name))" }
    static func pairing(_ name: String?) -> String { "Scan the code on \(host(name)) to pair this iPhone again." }
    static func detail(_ name: String?) -> String {
        "Albumen is showing the library it last saved on this iPhone. It reconnects when \(host(name)) is on the same Wi-Fi with Albumen open. Favorites, flags, ratings, and album edits wait here and sync when the connection returns."
    }
    static func originalInline(_ name: String?) -> String { "This is the saved preview. The full photo is on \(host(name))." }
    static func editSaved(_ name: String?) -> String { "Saved on this iPhone. It will sync when \(host(name)) is available." }
    static func connectAffordance(_ name: String?) -> String { "Connect to \(host(name))" }
    static func connected(_ name: String?) -> String { "Connected to \(host(name))" }
    static func connectedDetail(_ name: String?) -> String {
        "Browsing reads from previews saved on this iPhone, so it stays quick and works offline. Photos and videos open from \(host(name)) when you tap them."
    }
    static let cacheSizeTitle = "Saved previews"
}

/// What the iPhone connection sheet says, based on the latest authenticated
/// request to the paired library computer (tracked by `linkState`), never on
/// how many previews were saved earlier.
/// The result of the latest authenticated request to the paired library computer.
enum ConnectionRequestResult: Equatable {
    case pending
    case answered
    case unreachable
    case rejected
}

enum ConnectionSheetStatus: Equatable {
    case connected
    case connecting
    case unreachable
    case needsPairing
    case notPaired

    static func from(
        linkState: LibraryPresence,
        paired: Bool,
        lastRequest: ConnectionRequestResult
    ) -> ConnectionSheetStatus {
        guard paired else { return .notPaired }
        if linkState == .needsPairing { return .needsPairing }
        if linkState == .online { return .connected }
        // Saved previews can be shown both before the first request and after
        // a failed one, so only the latest request decides between them.
        switch lastRequest {
        case .unreachable: return .unreachable
        case .rejected: return .needsPairing
        case .pending, .answered: return .connecting
        }
    }

    func title(_ host: String?) -> String {
        switch self {
        case .connected: return ConnectionCopy.connected(host)
        case .connecting: return ConnectionCopy.connecting(host)
        case .unreachable: return "Can't reach \(ConnectionCopy.host(host))"
        case .needsPairing: return "\(ConnectionCopy.hostAtStart(host)) needs this iPhone to pair again"
        case .notPaired: return ConnectionCopy.connectAffordance(host)
        }
    }

    /// Offer pairing again when the pairing was rejected, or when the saved
    /// address no longer answers and Bonjour has not found the computer.
    var offersPairAgain: Bool {
        self == .needsPairing || self == .unreachable || self == .notPaired
    }
}

enum ByteCountText {
    static func line(_ bytes: Int) -> String {
        if bytes < 1024 { return "\(max(bytes, 0)) B" }
        if bytes < 1024 * 1024 {
            return String(format: "%.1f KB", Double(bytes) / 1024)
        }
        if bytes < 1024 * 1024 * 1024 {
            return String(format: "%.1f MB", Double(bytes) / 1024 / 1024)
        }
        return String(format: "%.2f GB", Double(bytes) / 1024 / 1024 / 1024)
    }
}

/// Previews kept in the app cache. The cap is how much of that cache Albumen
/// uses. Dropping a preview leaves the original on the Mac.
struct ThumbnailDiskCache: Equatable {
    struct Item: Equatable {
        var id: String
        var bytes: Int
        var usedAtMs: Int64
    }

    /// Soft default for the phone preview cache. A caller can pass another cap.
    static let defaultCap = 512 * 1024 * 1024
    static let fullPrefix = "full:"

    var capBytes: Int
    var items: [Item]

    var totalBytes: Int { items.reduce(0) { $0 + $1.bytes } }

    static func load(directory: URL, capBytes: Int = defaultCap) -> ThumbnailDiskCache {
        let file = directory.appendingPathComponent("index.json")
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["items"] as? [Any]
        else { return ThumbnailDiskCache(capBytes: capBytes, items: []) }
        var items: [Item] = []
        for row in rows {
            guard let item = row as? [String: Any],
                  let id = item["id"] as? String, !id.isEmpty
            else { continue }
            let bytes = (item["bytes"] as? NSNumber)?.intValue ?? (item["bytes"] as? Int ?? 0)
            let used = (item["used"] as? NSNumber)?.int64Value ?? Int64(item["used"] as? Int ?? 0)
            items.append(Item(id: id, bytes: bytes, usedAtMs: used))
        }
        let savedCap = (object["cap"] as? NSNumber)?.intValue ?? capBytes
        return ThumbnailDiskCache(capBytes: savedCap > 0 ? savedCap : capBytes, items: items)
    }

    func save(directory: URL) {
        let rows: [[String: Any]] = items.map { item in
            ["id": item.id, "bytes": item.bytes, "used": item.usedAtMs]
        }
        let object: [String: Any] = ["v": 1, "cap": capBytes, "items": rows]
        guard let data = try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys]) else { return }
        try? data.write(to: directory.appendingPathComponent("index.json"), options: .atomic)
    }

    mutating func store(id: String, data: Data, nowMs: Int64, directory: URL) {
        guard !id.isEmpty, !data.isEmpty, data.count <= capBytes else { return }
        let name = Self.fileName(id)
        let url = directory.appendingPathComponent(name)
        do {
            try data.write(to: url, options: .atomic)
        } catch {
            return
        }
        items.removeAll { $0.id == id }
        items.append(Item(id: id, bytes: data.count, usedAtMs: nowMs))
        evict(directory: directory, keeping: id)
        save(directory: directory)
    }

    mutating func read(id: String, nowMs: Int64, directory: URL) -> Data? {
        guard let index = items.firstIndex(where: { $0.id == id }) else { return nil }
        let url = directory.appendingPathComponent(Self.fileName(id))
        guard let data = try? Data(contentsOf: url) else {
            items.remove(at: index)
            save(directory: directory)
            return nil
        }
        items[index].usedAtMs = nowMs
        items[index].bytes = data.count
        save(directory: directory)
        return data
    }

    func originalIDs() -> Set<String> {
        Set(items.map(\.id).filter { $0.hasPrefix(Self.fullPrefix) }.map { String($0.dropFirst(Self.fullPrefix.count)) })
    }

    private mutating func evict(directory: URL, keeping: String) {
        while totalBytes > capBytes {
            let ordered = items.enumerated().sorted { lhs, rhs in
                if lhs.element.usedAtMs != rhs.element.usedAtMs {
                    return lhs.element.usedAtMs < rhs.element.usedAtMs
                }
                return lhs.element.id < rhs.element.id
            }
            guard let victim = ordered.first(where: { $0.element.id != keeping }) ?? ordered.first else { return }
            let url = directory.appendingPathComponent(Self.fileName(victim.element.id))
            try? FileManager.default.removeItem(at: url)
            items.removeAll { $0.id == victim.element.id }
            if items.isEmpty { return }
        }
    }

    static func fileName(_ id: String) -> String {
        var hasher = Sha256Hasher()
        hasher.update(Data(id.utf8))
        return hasher.hex() + ".bin"
    }
}

/// Bonjour service the Mac publishes and the phone browses.
enum LanDiscovery {
    static let serviceType = "_albumen._tcp."
    static let serviceName = "_albumen._tcp"

    static func baseURL(host: String, port: Int) -> String {
        var name = host.trimmingCharacters(in: .whitespacesAndNewlines)
        while name.hasSuffix(".") { name.removeLast() }
        guard !name.isEmpty, port > 0 else { return "" }
        return "http://\(name):\(port)"
    }

    /// A discovered Mac is this phone's Mac when both ids are present and equal,
    /// or when the Mac says the id this phone saved is one it used before.
    static func accept(advertisedHostID: String, savedHostID: String, legacyHostIDs: [String] = []) -> Bool {
        // Follow a Bonjour record only when its device id is the paired archive's id.
        // A different id, or a record with no id, is never followed, even if it lists an older id.
        _ = legacyHostIDs
        guard !savedHostID.isEmpty, !advertisedHostID.isEmpty else { return false }
        return advertisedHostID == savedHostID
    }

    /// True when this address answers as the paired archive. A dead port, or a different device, returns false.
    static func answersAsArchive(base: String, token: String, hostID: String) async -> Bool {
        guard !hostID.isEmpty,
              let url = URL(string: base.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + "/v1/library")
        else { return false }
        var request = URLRequest(url: url)
        request.timeoutInterval = 3
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let answered = object["host_id"] as? String
        else { return false }
        return answered == hostID
    }

    /// The ids a Mac lists under "legacy" in its Bonjour record, separated by commas.
    static func legacyIDs(_ text: String) -> [String] {
        text.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }
}

/// The Mac keeps the phone connection after the window closes unless this is off.
enum LanAvailability {
    static let fileName = "lan-availability.json"

    static func stayAvailable(in directory: URL) -> Bool {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let value = object["stay_available"] as? Bool
        else { return true }
        return value
    }

    static func save(stayAvailable: Bool, directory: URL) throws {
        let object: [String: Any] = ["stay_available": stayAvailable]
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        try data.write(to: directory.appendingPathComponent(fileName), options: .atomic)
    }

    static func menuLine(stayAvailable: Bool) -> String {
        if stayAvailable {
            return "The library connection stays available."
        }
        return "The library connection stops when Albumen quits."
    }
}

enum WindowClose {
    static func terminatesApp(stayAvailable: Bool) -> Bool {
        !stayAvailable
    }
}

/// Whether this launch serves the library and whether it shows the window.
/// A saved library starts the server even when no window is open. The window
/// opens when none is on screen, and stays closed when the person closed it
/// while the library connection stays available.
struct MacLaunchDecision: Equatable {
    var startServer: Bool
    var openWindow: Bool
}

enum MacLaunchPlan {
    static func decide(hasLibrary: Bool, windowVisible: Bool, userClosedWindow: Bool) -> MacLaunchDecision {
        MacLaunchDecision(
            startServer: hasLibrary,
            openWindow: !windowVisible && !userClosedWindow
        )
    }

    /// `--library <path>` from launch or from an agent. An empty value is ignored.
    static func libraryArgument(_ arguments: [String]) -> String? {
        guard let index = arguments.firstIndex(of: "--library"), index + 1 < arguments.count else { return nil }
        let path = arguments[index + 1]
        guard !path.isEmpty, !path.hasPrefix("-") else { return nil }
        return path
    }
}

/// The person closed the library window while the phone connection stays up.
/// The next launch leaves that window closed and still starts the server.
enum WindowDismissal {
    static let fileName = "window-dismissed"

    static func isDismissed(in directory: URL) -> Bool {
        FileManager.default.fileExists(atPath: directory.appendingPathComponent(fileName).path)
    }

    static func save(dismissed: Bool, directory: URL) {
        let file = directory.appendingPathComponent(fileName)
        if dismissed {
            try? Data("1\n".utf8).write(to: file, options: .atomic)
            return
        }
        if FileManager.default.fileExists(atPath: file.path) {
            try? FileManager.default.removeItem(at: file)
        }
    }
}

enum MacLibrarySavedStatus {
    static func text(libraryName: String, photoCount: Int) -> String {
        if photoCount == 0 {
            return "Saved library from \(libraryName)."
        }
        let noun = photoCount == 1 ? "photo" : "photos"
        return "\(photoCount) \(noun) on \(libraryName). Saved on this iPhone."
    }
}
