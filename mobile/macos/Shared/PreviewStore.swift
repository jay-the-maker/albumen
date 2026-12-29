// SPDX-License-Identifier: Apache-2.0

import Foundation
import ImageIO
import SQLite3
#if canImport(CryptoKit)
import CryptoKit
#endif

struct PreviewStorage: Equatable {
    var available: Int64?
    var total: Int64?
}

/// How much room the previews may take on this device. Previews are small
/// pictures the Mac already made, so dropping one never loses a photo.
enum PreviewCap {
    // The same key and byte units as earlier versions, so a saved choice carries over unchanged.
    static let defaultsKey = "albumen.previews.capBytes"
    static let gigabyte: Int64 = 1_000_000_000
    static let standard: Int64 = 4_000_000_000
    static let minimum: Int64 = 1_000_000_000

    static func current(_ defaults: UserDefaults = .standard) -> Int64 {
        let saved = defaults.object(forKey: defaultsKey) as? NSNumber
        let value = saved?.int64Value ?? standard
        return value > 0 ? value : standard
    }

    static func set(_ bytes: Int64, defaults: UserDefaults = .standard) {
        defaults.set(NSNumber(value: max(bytes, 100_000_000)), forKey: defaultsKey)
    }

    /// Reads the volume that holds the previews. A fresh URL avoids cached capacity values.
    static func storage(at directory: URL? = nil) -> PreviewStorage {
        var path = directory ?? URL(fileURLWithPath: NSHomeDirectory(), isDirectory: true)
        while !FileManager.default.fileExists(atPath: path.path), path.path != "/" {
            path = path.deletingLastPathComponent()
        }
        let url = URL(fileURLWithPath: path.path)
        let attrs = try? FileManager.default.attributesOfFileSystem(forPath: url.path)
        var available = (attrs?[.systemFreeSize] as? NSNumber)?.int64Value
        var total = (attrs?[.systemSize] as? NSNumber)?.int64Value
        #if canImport(Darwin)
        let values = try? url.resourceValues(forKeys: [
            .volumeAvailableCapacityForImportantUsageKey,
            .volumeAvailableCapacityKey,
            .volumeTotalCapacityKey,
        ])
        if let capacity = values?.volumeAvailableCapacity, capacity > 0 {
            available = Int64(capacity)
        }
        // Includes space the system can make available for content the person wants to keep.
        if let important = values?.volumeAvailableCapacityForImportantUsage, important > 0 {
            available = important
        }
        if let capacity = values?.volumeTotalCapacity, capacity > 0 {
            total = Int64(capacity)
        }
        #endif
        return PreviewStorage(available: available, total: total)
    }

    /// Free space plus the space the saved previews already use, rounded down to a tenth of a GB.
    static func maximum(_ storage: PreviewStorage, used: Int64, current: Int64) -> Int64 {
        guard let available = storage.available else {
            // Without a capacity reading, the person's current choice is kept.
            return max(minimum, current)
        }
        let sum = max(0, available).addingReportingOverflow(max(0, used))
        var upper = sum.overflow ? Int64.max : sum.partialValue
        if let total = storage.total, total > 0 { upper = min(upper, total) }
        let tenth: Int64 = 100_000_000
        return max(minimum, (upper / tenth) * tenth)
    }

    static func clamp(_ bytes: Int64, maximum: Int64) -> Int64 {
        min(max(bytes, minimum), max(minimum, maximum))
    }

    /// A typed number of GB. Out-of-range numbers move to the nearest end;
    /// text that is not a number keeps the current choice.
    static func resolve(_ text: String, current: Int64, maximum: Int64, locale: Locale = .current) -> Int64 {
        var cleaned = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if cleaned == inputText(current, locale: locale) { return current }
        if cleaned.uppercased().hasSuffix("GB") {
            cleaned = String(cleaned.dropLast(2)).trimmingCharacters(in: .whitespacesAndNewlines)
        }
        let separator = locale.decimalSeparator ?? "."
        let grouping = locale.groupingSeparator ?? ","
        // Accept grouped numbers such as 1,000 in English and 1.000 in German.
        if !grouping.isEmpty && grouping != separator && cleaned.contains(grouping) {
            let g = NSRegularExpression.escapedPattern(for: grouping)
            let d = NSRegularExpression.escapedPattern(for: separator)
            let pattern = "^([+-]?)([1-9][0-9]{0,2}(?:" + g + "[0-9]{3})+)(" + d + "[0-9]*)?$"
            if cleaned.range(of: pattern, options: .regularExpression) != nil {
                let parts = cleaned.components(separatedBy: separator)
                cleaned = parts[0].replacingOccurrences(of: grouping, with: "")
                if parts.count > 1 { cleaned += separator + parts.dropFirst().joined(separator: separator) }
            } else if (grouping == "," || grouping == ".")
                        && cleaned.components(separatedBy: grouping).count == 2
                        && !cleaned.contains(separator) {
                // A single alternate separator that is not a thousands separator can still mark a decimal.
                let parts = cleaned.components(separatedBy: grouping)
                var whole = parts[0]
                if let first = whole.first, first == "+" || first == "-" || first == "−" {
                    whole.removeFirst()
                }
                let digits = whole.compactMap { asciiDigit($0) }
                let numeric = digits.count == whole.count
                let unambiguous = numeric && (digits.isEmpty || digits[0] == "0" || digits.count > 3)
                if parts[1].count != 3 || unambiguous {
                    cleaned = parts[0] + separator + parts[1]
                } else {
                    return current
                }
            } else {
                return current
            }
        }
        if separator != "." {
            cleaned = cleaned.replacingOccurrences(of: separator, with: ".")
        }
        var normalized = ""
        var dots = 0
        var digits = 0
        for (index, character) in cleaned.enumerated() {
            if index == 0 && (character == "-" || character == "+" || character == "−") {
                normalized.append(character == "−" ? "-" : character)
            } else if character == "." {
                dots += 1
                normalized.append(".")
            } else if let digit = asciiDigit(character) {
                digits += 1
                normalized.append(digit)
            } else {
                return current
            }
        }
        guard digits > 0, dots <= 1, let value = Double(normalized), !value.isNaN else { return current }
        let upper = max(minimum, maximum)
        if value <= 1 { return minimum }
        if !value.isFinite || value >= Double(upper) / Double(gigabyte) { return upper }
        let megabyte: Int64 = 1_000_000
        let rounded = Int64((value * 1_000).rounded()) * megabyte
        return clamp(rounded, maximum: upper)
    }

    private static func asciiDigit(_ character: Character) -> Character? {
        let scalars = character.unicodeScalars
        guard scalars.count == 1, let scalar = scalars.first,
              scalar.properties.numericType == .decimal,
              let number = Character(String(scalar)).wholeNumberValue,
              (0...9).contains(number) else { return nil }
        return Character(String(number))
    }

    /// The slider uses a logarithmic scale so both small and large limits are easy to reach.
    static func sliderPosition(_ bytes: Int64, maximum: Int64) -> Double {
        guard maximum > minimum else { return 0 }
        let value = min(max(bytes, minimum), maximum)
        return log(Double(value) / Double(minimum)) / log(Double(maximum) / Double(minimum))
    }

    static func sliderValue(_ position: Double, maximum: Int64) -> Int64 {
        let upper = max(minimum, maximum)
        guard position.isFinite, upper > minimum, position > 0 else { return minimum }
        if position >= 1 { return upper }
        let value = Double(minimum) * pow(Double(upper) / Double(minimum), position)
        let whole = (value / Double(gigabyte)).rounded() * Double(gigabyte)
        let bounded = min(max(whole, Double(minimum)), Double(upper))
        return Int64(bounded)
    }

    /// The exact number of GB, without a unit or grouping marks.
    static func inputText(_ bytes: Int64, locale: Locale = .current) -> String {
        let whole = bytes / gigabyte
        let fraction = abs(bytes % gigabyte)
        if fraction == 0 { return String(whole) }
        let raw = String(fraction)
        var digits = String(repeating: "0", count: 9 - raw.count) + raw
        while digits.last == "0" { digits.removeLast() }
        return "\(whole)\(locale.decimalSeparator ?? ".")\(digits)"
    }

    static func label(_ bytes: Int64) -> String {
        if bytes >= gigabyte {
            return "\(decimal(bytes, places: 3)) GB"
        }
        return "\(Int((Double(bytes) / 1_000_000).rounded())) MB"
    }

    /// A short description of device space, in the same decimal GB.
    static func spaceText(_ bytes: Int64) -> String {
        "\(decimal(max(0, bytes), places: 1)) GB"
    }

    private static func decimal(_ bytes: Int64, places: Int) -> String {
        let formatter = NumberFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.numberStyle = .decimal
        formatter.usesGroupingSeparator = false
        formatter.minimumFractionDigits = 0
        formatter.maximumFractionDigits = places
        let value = Double(bytes) / Double(gigabyte)
        return formatter.string(from: NSNumber(value: value)) ?? String(value)
    }
}

/// What this launch had to fetch or make again to draw the screens. A phone
/// that has its previews makes none. The counters are for the Settings line
/// and for the UI checks.
enum PreviewMetrics {
    private static let lock = NSLock()
    nonisolated(unsafe) private static var counts: [String: Int] = [:]

    static func note(_ key: String, _ amount: Int = 1) {
        lock.lock()
        counts[key, default: 0] += amount
        lock.unlock()
    }

    static func value(_ key: String) -> Int {
        lock.lock()
        defer { lock.unlock() }
        return counts[key, default: 0]
    }

    static func reset() {
        lock.lock()
        counts = [:]
        lock.unlock()
    }

    /// Previews shown from this phone's own copy.
    static var shown: Int { value("shown") }
    /// Previews a tile wanted that this phone did not have yet.
    static var waiting: Int { value("waiting") }
    /// Previews fetched again one at a time, for example after one was dropped to stay under the size limit.
    static var refetched: Int { value("refetched") }
    /// Previews made on this phone from an original. Always zero: a phone never reads an original for a grid.
    static var builtOnPhone: Int { value("built") }
    /// Previews that arrived from the Mac in the background this launch.
    static var synced: Int { value("synced") }
    /// Previews made or fetched again just to draw a screen.
    static var rebuilds: Int { builtOnPhone + refetched }
}

/// A saved copy belongs to one library. A new library starts over, but a Mac
/// whose id was repaired does not.
enum PreviewIdentity {
    static func sameLibrary(
        savedName: String,
        savedHost: String,
        name: String,
        host: String,
        legacyHosts: [String] = []
    ) -> Bool {
        if savedName.isEmpty && savedHost.isEmpty { return true }
        if !savedName.isEmpty, !name.isEmpty, savedName != name { return false }
        if !savedHost.isEmpty, !host.isEmpty, savedHost != host {
            if legacyHosts.contains(savedHost) { return true }
            return !isUsableHostID(savedHost)
        }
        return true
    }

    static func isUsableHostID(_ id: String) -> Bool {
        id.filter { $0.isLetter || $0.isNumber }.count >= 8
    }
}

struct PreviewPackItem: Equatable {
    var seq: Int64
    var path: String
    var hash: String
    var data: Data
    var width: Int
    var height: Int
}

/// The Mac's answer to "what is new after this": a JSON line per preview, then its bytes, then a newline.
enum PreviewPack {
    struct Parsed {
        var items: [PreviewPackItem] = []
        var rejected = 0
    }

    /// A preview whose bytes do not match its hash is dropped, never saved.
    static func parse(_ body: Data) -> Parsed {
        var parsed = Parsed()
        let bytes = [UInt8](body)
        var index = 0
        while index < bytes.count {
            guard let newline = bytes[index...].firstIndex(of: 10) else {
                parsed.rejected += 1
                break
            }
            let head = Data(bytes[index..<newline])
            guard let object = try? JSONSerialization.jsonObject(with: head) as? [String: Any],
                  let length = (object["bytes"] as? NSNumber)?.intValue, length >= 0,
                  let path = object["path"] as? String,
                  let hash = object["hash"] as? String
            else {
                parsed.rejected += 1
                break
            }
            let start = newline + 1
            let end = start + length
            guard end <= bytes.count else {
                parsed.rejected += 1
                break
            }
            let data = Data(bytes[start..<end])
            index = min(end + 1, bytes.count)
            guard hashOf(data) == hash else {
                parsed.rejected += 1
                continue
            }
            parsed.items.append(PreviewPackItem(
                seq: (object["seq"] as? NSNumber)?.int64Value ?? 0,
                path: path,
                hash: hash,
                data: data,
                width: (object["w"] as? NSNumber)?.intValue ?? 0,
                height: (object["h"] as? NSNumber)?.intValue ?? 0
            ))
        }
        return parsed
    }

    /// 128 bits of SHA-256, as 32 hex characters. The Mac names every preview by this.
    static func hashOf(_ data: Data) -> String {
        #if canImport(CryptoKit)
        return SHA256.hash(data: data).prefix(16).map { String(format: "%02x", $0) }.joined()
        #else
        return String(Sha256Hasher.hex(data).prefix(32))
        #endif
    }
}

struct PreviewBounds: Equatable {
    var minLat: Double
    var maxLat: Double
    var minLon: Double
    var maxLon: Double

    static let world = PreviewBounds(minLat: -90, maxLat: 90, minLon: -180, maxLon: 180)
}

private let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)

/// A small wrapper over SQLite. Every call holds the lock.
final class PreviewDatabase: @unchecked Sendable {
    enum Bind {
        case int(Int64)
        case text(String)
        case real(Double)
        case blob(Data)
    }

    enum Failure: Error {
        case open(String)
        case run(String)
    }

    private var db: OpaquePointer?
    private let lock = NSRecursiveLock()

    init(path: String) throws {
        let flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX
        guard sqlite3_open_v2(path, &db, flags, nil) == SQLITE_OK else {
            let message = db.map { String(cString: sqlite3_errmsg($0)) } ?? "could not open"
            throw Failure.open(message)
        }
        sqlite3_busy_timeout(db, 5000)
        try exec("PRAGMA journal_mode=WAL")
        try exec("PRAGMA synchronous=NORMAL")
    }

    deinit {
        sqlite3_close(db)
    }

    func exec(_ sql: String) throws {
        lock.lock()
        defer { lock.unlock() }
        var error: UnsafeMutablePointer<CChar>?
        guard sqlite3_exec(db, sql, nil, nil, &error) == SQLITE_OK else {
            let message = error.map { String(cString: $0) } ?? "failed"
            sqlite3_free(error)
            throw Failure.run(message)
        }
    }

    @discardableResult
    func run(_ sql: String, _ binds: [Bind] = []) throws -> Int {
        lock.lock()
        defer { lock.unlock() }
        let statement = try prepare(sql, binds)
        defer { sqlite3_finalize(statement) }
        let code = sqlite3_step(statement)
        guard code == SQLITE_DONE || code == SQLITE_ROW else {
            throw Failure.run(String(cString: sqlite3_errmsg(db)))
        }
        return Int(sqlite3_changes(db))
    }

    func rows<T>(_ sql: String, _ binds: [Bind] = [], _ read: (OpaquePointer) -> T) -> [T] {
        lock.lock()
        defer { lock.unlock() }
        guard let statement = try? prepare(sql, binds) else { return [] }
        defer { sqlite3_finalize(statement) }
        var out: [T] = []
        while sqlite3_step(statement) == SQLITE_ROW {
            out.append(read(statement))
        }
        return out
    }

    func int(_ sql: String, _ binds: [Bind] = []) -> Int64? {
        rows(sql, binds) { sqlite3_column_type($0, 0) == SQLITE_NULL ? nil : sqlite3_column_int64($0, 0) }.first ?? nil
    }

    func transaction(_ body: () throws -> Void) throws {
        lock.lock()
        defer { lock.unlock() }
        try exec("BEGIN IMMEDIATE")
        do {
            try body()
            try exec("COMMIT")
        } catch {
            try? exec("ROLLBACK")
            throw error
        }
    }

    /// Runs one prepared statement many times inside one transaction.
    func insertMany(_ sql: String, count: Int, inTransaction: Bool = false, binds: (Int) -> [Bind]) throws {
        lock.lock()
        defer { lock.unlock() }
        if !inTransaction { try exec("BEGIN IMMEDIATE") }
        do {
            var statement: OpaquePointer?
            guard sqlite3_prepare_v2(db, sql, -1, &statement, nil) == SQLITE_OK else {
                throw Failure.run(String(cString: sqlite3_errmsg(db)))
            }
            defer { sqlite3_finalize(statement) }
            for index in 0..<count {
                sqlite3_reset(statement)
                sqlite3_clear_bindings(statement)
                bind(statement, binds(index))
                guard sqlite3_step(statement) == SQLITE_DONE else {
                    throw Failure.run(String(cString: sqlite3_errmsg(db)))
                }
            }
            if !inTransaction { try exec("COMMIT") }
        } catch {
            if !inTransaction { try? exec("ROLLBACK") }
            throw error
        }
    }

    private func prepare(_ sql: String, _ binds: [Bind]) throws -> OpaquePointer? {
        var statement: OpaquePointer?
        guard sqlite3_prepare_v2(db, sql, -1, &statement, nil) == SQLITE_OK else {
            throw Failure.run(String(cString: sqlite3_errmsg(db)))
        }
        bind(statement, binds)
        return statement
    }

    private func bind(_ statement: OpaquePointer?, _ binds: [Bind]) {
        for (offset, value) in binds.enumerated() {
            let slot = Int32(offset + 1)
            switch value {
            case let .int(number):
                sqlite3_bind_int64(statement, slot, number)
            case let .text(text):
                sqlite3_bind_text(statement, slot, text, -1, transient)
            case let .real(number):
                sqlite3_bind_double(statement, slot, number)
            case let .blob(data):
                _ = data.withUnsafeBytes { raw in
                    sqlite3_bind_blob(statement, slot, raw.baseAddress, Int32(data.count), transient)
                }
            }
        }
    }
}

/// This device's own copy of the previews, the places, and the people it needs
/// to browse. Every screen reads only from here. The files live in Albumen's
/// data folder on the device, named by what is in them, and none of it is ever
/// written next to a photo.
final class PreviewStore: @unchecked Sendable {
    static let photoSpace = "g"
    static let faceSpace = "f"
    /// Thumbnails of this iPhone's own photos, saved in Albumen's data folder after Photos supplies them.
    static let phoneSpace = "p"
    /// Screen-resolution previews the server built, saved in Albumen's data folder.
    static let screenSpace = "s"

    let directory: URL
    private let db: PreviewDatabase
    private let usedLock = NSLock()
    private var usedPending: Set<String> = []
    private var usedFlushedAt = Date.distantPast

    nonisolated(unsafe) private static var shared: PreviewStore?
    private static let sharedLock = NSLock()

    /// The store in this app's data folder.
    static func standard() -> PreviewStore? {
        sharedLock.lock()
        defer { sharedLock.unlock() }
        if let shared { return shared }
        guard let root = try? AlbumenDataFolder.root() else { return nil }
        let opened = try? PreviewStore(directory: root.appendingPathComponent("previews", isDirectory: true))
        shared = opened
        return opened
    }

    init(directory: URL) throws {
        self.directory = directory
        try FileManager.default.createDirectory(
            at: directory.appendingPathComponent("grid", isDirectory: true),
            withIntermediateDirectories: true
        )
        #if os(iOS)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        var excluded = directory
        try? excluded.setResourceValues(values)
        #endif
        db = try PreviewDatabase(path: directory.appendingPathComponent("previews.sqlite").path)
        try db.exec("""
        CREATE TABLE IF NOT EXISTS item (
            space TEXT NOT NULL,
            key TEXT NOT NULL,
            hash TEXT NOT NULL,
            bytes INTEGER NOT NULL,
            seq INTEGER NOT NULL DEFAULT 0,
            used_ms INTEGER NOT NULL,
            PRIMARY KEY (space, key)
        );
        CREATE INDEX IF NOT EXISTS item_used ON item (space, used_ms);
        CREATE INDEX IF NOT EXISTS item_hash ON item (hash);
        CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS doc (key TEXT PRIMARY KEY, value BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS geo (path TEXT PRIMARY KEY, lat REAL NOT NULL, lon REAL NOT NULL);
        CREATE INDEX IF NOT EXISTS geo_at ON geo (lat, lon);
        """)
    }

    // MARK: Previews

    func blobURL(_ hash: String) -> URL {
        directory
            .appendingPathComponent("grid", isDirectory: true)
            .appendingPathComponent(String(hash.prefix(2)), isDirectory: true)
            .appendingPathComponent("\(hash).jpg")
    }

    private func nowMs() -> Int64 {
        Int64((Date().timeIntervalSince1970 * 1000).rounded())
    }

    /// The saved preview bytes. Never makes a network call.
    func data(space: String, key: String) -> Data? {
        let rows = db.rows("SELECT hash FROM item WHERE space = ?1 AND key = ?2", [.text(space), .text(key)]) {
            String(cString: sqlite3_column_text($0, 0))
        }
        guard let hash = rows.first,
              let data = try? Data(contentsOf: blobURL(hash), options: .mappedIfSafe)
        else { return nil }
        touch(space: space, key: key)
        return data
    }

    func hasPreview(key: String) -> Bool {
        (db.int("SELECT 1 FROM item WHERE space = ?1 AND key = ?2", [.text(Self.photoSpace), .text(key)]) ?? 0) == 1
    }

    private func touch(space: String, key: String) {
        usedLock.lock()
        usedPending.insert("\(space)\u{1f}\(key)")
        let due = Date().timeIntervalSince(usedFlushedAt) > 5
        usedLock.unlock()
        if due { flushUsed() }
    }

    /// Writes when previews were last looked at, so the oldest go first when space runs out.
    func flushUsed() {
        usedLock.lock()
        let pending = Array(usedPending)
        usedPending = []
        usedFlushedAt = Date()
        usedLock.unlock()
        if pending.isEmpty { return }
        let now = nowMs()
        try? db.insertMany(
            "UPDATE item SET used_ms = ?1 WHERE space = ?2 AND key = ?3",
            count: pending.count
        ) { index in
            let parts = pending[index].split(separator: "\u{1f}", maxSplits: 1, omittingEmptySubsequences: false)
            return [.int(now), .text(String(parts[0])), .text(parts.count > 1 ? String(parts[1]) : "")]
        }
    }

    /// Saves one preview. The file is written first and named by its hash, so
    /// a crash leaves either a whole file or none.
    @discardableResult
    func put(space: String, key: String, data: Data, seq: Int64 = 0) -> Bool {
        let hash = PreviewPack.hashOf(data)
        guard writeBlob(hash: hash, data: data) else { return false }
        return commit(items: [(space, key, hash, data.count, seq)], cursor: nil)
    }

    /// Saves a whole pack and moves the cursor past it in one step, so a
    /// sync that stops half way starts again from the last whole pack.
    func apply(_ items: [PreviewPackItem], cursor: Int64) -> Bool {
        var rows: [(String, String, String, Int, Int64)] = []
        for item in items {
            guard writeBlob(hash: item.hash, data: item.data) else { continue }
            rows.append((Self.photoSpace, item.path, item.hash, item.data.count, item.seq))
        }
        return commit(items: rows, cursor: cursor)
    }

    private func writeBlob(hash: String, data: Data) -> Bool {
        let url = blobURL(hash)
        if FileManager.default.fileExists(atPath: url.path) { return true }
        do {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try data.write(to: url, options: .atomic)
            return true
        } catch {
            return false
        }
    }

    private func commit(items: [(String, String, String, Int, Int64)], cursor: Int64?) -> Bool {
        let now = nowMs()
        var replaced: Set<String> = []
        do {
            try db.transaction {
                for (space, key, hash, bytes, seq) in items {
                    let old = db.rows("SELECT hash FROM item WHERE space = ?1 AND key = ?2", [.text(space), .text(key)]) {
                        String(cString: sqlite3_column_text($0, 0))
                    }.first
                    if let old, old != hash { replaced.insert(old) }
                    try db.run(
                        "INSERT OR REPLACE INTO item (space, key, hash, bytes, seq, used_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        [.text(space), .text(key), .text(hash), .int(Int64(bytes)), .int(seq), .int(now)]
                    )
                }
                if let cursor {
                    try db.run("INSERT OR REPLACE INTO meta (key, value) VALUES ('cursor', ?1)", [.text(String(cursor))])
                }
            }
        } catch {
            return false
        }
        for hash in replaced { removeBlobIfUnused(hash) }
        return true
    }

    private func removeBlobIfUnused(_ hash: String) {
        if (db.int("SELECT COUNT(*) FROM item WHERE hash = ?1", [.text(hash)]) ?? 0) == 0 {
            try? FileManager.default.removeItem(at: blobURL(hash))
        }
    }

    // MARK: Cursor, identity, size

    var cursor: Int64 {
        get { Int64(meta("cursor") ?? "") ?? 0 }
        set { setMeta("cursor", String(newValue)) }
    }

    func meta(_ key: String) -> String? {
        db.rows("SELECT value FROM meta WHERE key = ?1", [.text(key)]) { String(cString: sqlite3_column_text($0, 0)) }.first
    }

    func setMeta(_ key: String, _ value: String) {
        try? db.run("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)", [.text(key), .text(value)])
    }

    /// How many previews of photos are saved, and how many bytes all saved previews take.
    func usage() -> (photos: Int, bytes: Int64) {
        let photos = db.int("SELECT COUNT(*) FROM item WHERE space = ?1", [.text(Self.photoSpace)]) ?? 0
        let bytes = db.int("SELECT SUM(bytes) FROM item") ?? 0
        return (Int(photos), bytes)
    }

    /// Drops the least recently looked-at previews until what is saved fits in the limit.
    @discardableResult
    func evict(toFit limit: Int64) -> Int {
        flushUsed()
        var dropped = 0
        var bytes = usage().bytes
        while bytes > limit {
            let batch = db.rows(
                "SELECT space, key, hash, bytes FROM item WHERE space = ?1 ORDER BY used_ms ASC LIMIT 400",
                [.text(Self.photoSpace)]
            ) { (String(cString: sqlite3_column_text($0, 0)), String(cString: sqlite3_column_text($0, 1)),
                 String(cString: sqlite3_column_text($0, 2)), sqlite3_column_int64($0, 3)) }
            if batch.isEmpty { break }
            var gone: [String] = []
            for (space, key, hash, size) in batch {
                if bytes <= limit { break }
                try? db.run("DELETE FROM item WHERE space = ?1 AND key = ?2", [.text(space), .text(key)])
                bytes -= size
                dropped += 1
                gone.append(hash)
            }
            for hash in Set(gone) { removeBlobIfUnused(hash) }
        }
        return dropped
    }

    /// Forgets every saved preview, place and cursor. Used when a different library is paired.
    func reset() {
        try? db.exec("DELETE FROM item; DELETE FROM geo; DELETE FROM meta WHERE key IN ('cursor', 'geo_etag'); DELETE FROM doc;")
        try? FileManager.default.removeItem(at: directory.appendingPathComponent("grid", isDirectory: true))
        try? FileManager.default.createDirectory(
            at: directory.appendingPathComponent("grid", isDirectory: true),
            withIntermediateDirectories: true
        )
    }

    // MARK: Small saved documents (people, one person's photos)

    func doc(_ key: String) -> Data? {
        db.rows("SELECT value FROM doc WHERE key = ?1", [.text(key)]) { statement in
            let count = Int(sqlite3_column_bytes(statement, 0))
            guard count > 0, let raw = sqlite3_column_blob(statement, 0) else { return Data() }
            return Data(bytes: raw, count: count)
        }.first
    }

    func setDoc(_ key: String, _ data: Data) {
        try? db.run("INSERT OR REPLACE INTO doc (key, value) VALUES (?1, ?2)", [.text(key), .blob(data)])
    }

    // MARK: Places

    var geoETag: String? { meta("geo_etag") }

    var geoCount: Int {
        Int(db.int("SELECT COUNT(*) FROM geo") ?? 0)
    }

    /// Replaces the saved places with the Mac's "latitude, longitude, path" lines.
    @discardableResult
    func replaceGeo(tsv: Data, etag: String) -> Int {
        guard let text = String(data: tsv, encoding: .utf8) else { return 0 }
        var rows: [(String, Double, Double)] = []
        for line in text.split(separator: "\n", omittingEmptySubsequences: true) {
            let parts = line.split(separator: "\t", maxSplits: 2, omittingEmptySubsequences: false)
            guard parts.count == 3, let lat = Double(parts[0]), let lon = Double(parts[1]) else { continue }
            rows.append((String(parts[2]), lat, lon))
        }
        do {
            try db.transaction {
                try db.run("DELETE FROM geo")
                try db.insertMany("INSERT OR REPLACE INTO geo (path, lat, lon) VALUES (?1, ?2, ?3)", count: rows.count, inTransaction: true) { index in
                    [.text(rows[index].0), .real(rows[index].1), .real(rows[index].2)]
                }
                try db.run("INSERT OR REPLACE INTO meta (key, value) VALUES ('geo_etag', ?1)", [.text(etag)])
            }
        } catch {
            return 0
        }
        return rows.count
    }

    /// Pins for the region on screen, in the same shape the Mac sends, so one decoder reads both.
    func placeClusters(view: PreviewBounds, columns: Int) -> Data {
        let columns = min(max(columns, 1), 24)
        let valid = [view.minLat, view.maxLat, view.minLon, view.maxLon].allSatisfy(\.isFinite)
            && view.minLat <= view.maxLat && view.minLon <= view.maxLon
        let area = valid ? view : .world
        let latCell = max((area.maxLat - area.minLat) / Double(columns), 1e-8)
        let lonCell = max((area.maxLon - area.minLon) / Double(columns), 1e-8)
        struct Pin {
            var row: Int64
            var col: Int64
            var count: Int64
            var lat: Double
            var lon: Double
            var minLat: Double
            var maxLat: Double
            var minLon: Double
            var maxLon: Double
        }
        let pins = db.rows(
            """
            SELECT CAST((lat + 90.0) / ?1 AS INTEGER) AS r, CAST((lon + 180.0) / ?2 AS INTEGER) AS c,
                   COUNT(*), AVG(lat), AVG(lon), MIN(lat), MAX(lat), MIN(lon), MAX(lon)
            FROM geo WHERE lat BETWEEN ?3 AND ?4 AND lon BETWEEN ?5 AND ?6 GROUP BY r, c ORDER BY r, c
            """,
            [.real(latCell), .real(lonCell), .real(area.minLat), .real(area.maxLat), .real(area.minLon), .real(area.maxLon)]
        ) { statement in
            Pin(
                row: sqlite3_column_int64(statement, 0), col: sqlite3_column_int64(statement, 1),
                count: sqlite3_column_int64(statement, 2),
                lat: sqlite3_column_double(statement, 3), lon: sqlite3_column_double(statement, 4),
                minLat: sqlite3_column_double(statement, 5), maxLat: sqlite3_column_double(statement, 6),
                minLon: sqlite3_column_double(statement, 7), maxLon: sqlite3_column_double(statement, 8)
            )
        }
        let object: [String: Any] = [
            "total": geoCount,
            "in_view": pins.reduce(0) { $0 + Int($1.count) },
            "clusters": pins.map { pin -> [String: Any] in
                [
                    "id": "\(pin.row):\(pin.col)", "latitude": pin.lat, "longitude": pin.lon, "count": pin.count,
                    "min_lat": pin.minLat, "max_lat": pin.maxLat, "min_lon": pin.minLon, "max_lon": pin.maxLon,
                ]
            },
        ]
        return (try? JSONSerialization.data(withJSONObject: object)) ?? Data("{}".utf8)
    }

    /// The photos inside one pin, as the Mac would list them.
    func placePhotos(in area: PreviewBounds, limit: Int) -> Data {
        let binds: [PreviewDatabase.Bind] = [.real(area.minLat), .real(area.maxLat), .real(area.minLon), .real(area.maxLon)]
        let count = db.int(
            "SELECT COUNT(*) FROM geo WHERE lat BETWEEN ?1 AND ?2 AND lon BETWEEN ?3 AND ?4", binds
        ) ?? 0
        let ids = db.rows(
            "SELECT path FROM geo WHERE lat BETWEEN ?1 AND ?2 AND lon BETWEEN ?3 AND ?4 ORDER BY path LIMIT ?5",
            binds + [.int(Int64(limit))]
        ) { String(cString: sqlite3_column_text($0, 0)) }
        let object: [String: Any] = ["count": count, "truncated": Int(count) > ids.count, "ids": ids]
        return (try? JSONSerialization.data(withJSONObject: object)) ?? Data("{}".utf8)
    }
}

/// Draws a saved preview. It only decodes bytes this phone already has.
enum PreviewImage {
    static func pixelEdge(_ data: Data) -> Int {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        else { return 0 }
        let width = (props[kCGImagePropertyPixelWidth] as? Int) ?? 0
        let height = (props[kCGImagePropertyPixelHeight] as? Int) ?? 0
        return max(width, height)
    }

    static func pixelShort(_ data: Data) -> Int {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        else { return 0 }
        let width = (props[kCGImagePropertyPixelWidth] as? Int) ?? 0
        let height = (props[kCGImagePropertyPixelHeight] as? Int) ?? 0
        return min(width, height)
    }

    static func decode(_ data: Data, maxPixel: Int = 400) -> CGImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixel,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }
}
