// SPDX-License-Identifier: Apache-2.0

import Foundation

/// Where one item stands. Every item in the library view has exactly one.
enum BackupStatus: String, Equatable, Sendable, CaseIterable {
    /// The original is in the archive and its SHA-256 matches the ledger.
    case backedUp
    /// On this iPhone, and the ledger does not have it yet.
    case onlyOnPhone
    /// The archive has it. This iPhone has a preview or a sidecar, not the original.
    case onMacOnly
    /// The fingerprint or the ledger answer is not in yet.
    case checking
    /// Photos lists it, but the original is not stored on this iPhone.
    case iCloudOnly

    /// Whether a tile should say so. Everything else is the calm default and shows nothing.
    var isException: Bool { self == .onlyOnPhone || self == .iCloudOnly }

    var title: String {
        switch self {
        case .backedUp: return "Backed up and verified"
        case .onlyOnPhone: return "Only on this iPhone"
        case .onMacOnly: return "On the Mac only"
        case .checking: return "Not checked yet"
        case .iCloudOnly: return "In iCloud, not on this iPhone"
        }
    }

    var detail: String {
        switch self {
        case .backedUp: return "The original is in your archive and its fingerprint matches."
        case .onlyOnPhone: return "Not backed up yet."
        case .onMacOnly: return "This iPhone shows a preview. The original is on \(ConnectionCopy.host(LibraryHostName.paired()))."
        case .checking: return "Albumen is checking this against your archive."
        case .iCloudOnly: return "Photos keeps the original in iCloud."
        }
    }

    /// A short label for a filter chip.
    var chipTitle: String {
        switch self {
        case .backedUp: return "Backed up"
        case .onlyOnPhone: return "Not backed up"
        case .onMacOnly: return "On the Mac only"
        case .checking: return "Not checked yet"
        case .iCloudOnly: return "iCloud only"
        }
    }

    var symbol: String {
        switch self {
        case .backedUp: return "checkmark.shield.fill"
        case .onlyOnPhone: return "iphone"
        case .onMacOnly: return "desktopcomputer"
        case .checking: return "clock"
        case .iCloudOnly: return "icloud"
        }
    }
}

/// What the phone knows about one Photos asset's original. The hash is made
/// in the background, from the original's own bytes.
struct PhoneFingerprint: Equatable, Sendable {
    var sha256: String?
    var bytes: Int64
    var modifiedMs: Int64
    var originalOnPhone: Bool

    func isCurrent(modifiedMs other: Int64) -> Bool {
        modifiedMs == other && (sha256 != nil || !originalOnPhone)
    }
}

/// The archive's answers, kept on the phone. A fingerprint is "present" only
/// when the archive's own ledger listed it.
struct BackupLedgerKnowledge: Equatable, Sendable {
    var present: Set<String> = []
    /// Fingerprints present only because the Mac's library index holds them.
    /// They are asked about again, because a file can leave the library.
    var indexPresent: Set<String> = []
    var absent: Set<String> = []
    /// True when the Mac's library index was complete at the last answer. A
    /// fingerprint is "not backed up" only when this was true.
    var indexComplete = false
    var checkedAtMs: Int64 = 0
    /// Fingerprints the Mac's library index holds, even when the upload ledger
    /// also holds them. Only these are in the Mac's library view.
    var inLibraryIndex: Set<String> = []

    /// Record one answer from the Mac.
    ///
    /// `ledger` is the subset of `found` the upload ledger holds. A Mac that does
    /// not say (nil) is treated as answering from the ledger alone. A
    /// fingerprint that is not found is "absent" only when the library index
    /// was complete, so an unfinished index never says "not backed up".
    mutating func record(
        asked: [String],
        present found: Set<String>,
        ledger: Set<String>? = nil,
        indexComplete complete: Bool = true,
        at ms: Int64
    ) {
        for sha in asked {
            let key = sha.lowercased()
            if found.contains(key) {
                let fromLedger = ledger?.contains(key) ?? true
                let heldByLedger = present.contains(key) && !indexPresent.contains(key)
                present.insert(key)
                absent.remove(key)
                if fromLedger || heldByLedger {
                    indexPresent.remove(key)
                } else {
                    indexPresent.insert(key)
                }
            } else {
                if indexPresent.contains(key) {
                    present.remove(key)
                    indexPresent.remove(key)
                }
                if !present.contains(key), complete {
                    absent.insert(key)
                }
            }
        }
        indexComplete = complete
        checkedAtMs = ms
    }

    /// Record which asked fingerprints the Mac's library index holds.
    mutating func recordLibraryIndex(asked: [String], indexed: Set<String>) {
        for sha in asked {
            let key = sha.lowercased()
            if indexed.contains(key) {
                inLibraryIndex.insert(key)
            } else {
                inLibraryIndex.remove(key)
            }
        }
    }
}

/// How far the Mac's read-only fingerprint index of the library has come.
struct FingerprintProgress: Equatable, Sendable {
    var total: Int = 0
    var fingerprinted: Int = 0
    var complete = false
    var running = false
    var indexBytes: Int64 = 0

    var percent: Int {
        if complete { return 100 }
        guard total > 0 else { return 0 }
        return min(99, fingerprinted * 100 / total)
    }

    init(total: Int = 0, fingerprinted: Int = 0, complete: Bool = false, running: Bool = false, indexBytes: Int64 = 0) {
        self.total = total
        self.fingerprinted = fingerprinted
        self.complete = complete
        self.running = running
        self.indexBytes = indexBytes
    }

    init?(json object: [String: Any]?) {
        guard let object, object["total"] != nil || object["complete"] != nil else { return nil }
        total = (object["total"] as? NSNumber)?.intValue ?? 0
        fingerprinted = (object["fingerprinted"] as? NSNumber)?.intValue ?? 0
        complete = object["complete"] as? Bool ?? false
        running = object["running"] as? Bool ?? false
        indexBytes = (object["index_bytes"] as? NSNumber)?.int64Value ?? 0
    }

    /// For the phone: one plain line, only while the index is unfinished.
    var phoneLine: String? {
        complete ? nil : "Checking your library: \(percent)% fingerprinted"
    }

    /// For the Mac: progress while it runs, the size of the index when it is done.
    var macLine: String {
        if complete {
            let size = ByteCountFormatter.string(fromByteCount: indexBytes, countStyle: .file)
            return "Library fingerprinted: \(PhotoCountText.grouped(total)) files · index \(size)"
        }
        if total == 0 { return "Getting ready to check your library" }
        let counts = "\(PhotoCountText.grouped(fingerprinted)) of \(PhotoCountText.grouped(total)) files"
        return "Checking your library: \(percent)% fingerprinted · \(counts)\(running ? "" : " · paused")"
    }
}

/// Reads the status file the Mac's library server keeps in the data folder.
@MainActor
final class FingerprintWatch: ObservableObject {
    @Published private(set) var progress: FingerprintProgress?
    private var task: Task<Void, Never>?

    nonisolated static func read(directory: URL) -> FingerprintProgress? {
        let file = directory.appendingPathComponent("fingerprints").appendingPathComponent("status.json")
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        return FingerprintProgress(json: object)
    }

    /// Looks every few seconds. Nothing happens on a phone, which has no such file.
    func start(directory: URL) {
        guard task == nil else { return }
        task = Task { [weak self] in
            while !Task.isCancelled {
                let value = await Task.detached(priority: .utility) { Self.read(directory: directory) }.value
                if let self, value != self.progress { self.progress = value }
                try? await Task.sleep(nanoseconds: 3_000_000_000)
            }
        }
    }

    func stop() {
        task?.cancel()
        task = nil
    }
}

enum BackupClassifier {
    /// Backed up only at a full SHA-256 match with the ledger. No fingerprint,
    /// or no answer from the ledger yet, is "checking", never "backed up".
    static func status(fingerprint: PhoneFingerprint?, ledger: BackupLedgerKnowledge) -> BackupStatus {
        guard let fingerprint else { return .checking }
        guard fingerprint.originalOnPhone else { return .iCloudOnly }
        guard let sha = fingerprint.sha256?.lowercased(), sha.count == 64 else { return .checking }
        if ledger.present.contains(sha) { return .backedUp }
        if ledger.absent.contains(sha) { return .onlyOnPhone }
        return .checking
    }

    static func statuses(
        ids: [String],
        fingerprints: [String: PhoneFingerprint],
        ledger: BackupLedgerKnowledge
    ) -> [String: BackupStatus] {
        var out: [String: BackupStatus] = [:]
        out.reserveCapacity(ids.count)
        for id in ids {
            out[id] = status(fingerprint: fingerprints[id], ledger: ledger)
        }
        return out
    }

    /// Fingerprints the archive has not been asked about, newest asset first.
    static func hashesToAsk(fingerprints: [String: PhoneFingerprint], ledger: BackupLedgerKnowledge, includeAbsent: Bool) -> [String] {
        var seen = Set<String>()
        var out: [String] = []
        for fingerprint in fingerprints.values {
            guard fingerprint.originalOnPhone, let sha = fingerprint.sha256?.lowercased(), sha.count == 64 else { continue }
            // A fingerprint the upload ledger holds is asked about again on the
            // periodic check until the Mac's library index is known to hold it,
            // so the phone copy is hidden once the Mac shows the same photo.
            let awaitingIndex = !ledger.inLibraryIndex.contains(sha)
            if ledger.present.contains(sha), !(includeAbsent && (ledger.indexPresent.contains(sha) || awaitingIndex)) { continue }
            if !includeAbsent, ledger.absent.contains(sha) { continue }
            if seen.insert(sha).inserted { out.append(sha) }
        }
        return out
    }
}

struct BackupCounts: Equatable, Sendable {
    var onlyOnPhone = 0
    var backedUp = 0
    var onMacOnly = 0
    var checking = 0
    var iCloudOnly = 0

    var phoneTotal: Int { onlyOnPhone + backedUp + checking + iCloudOnly }

    static func make(phone: [BackupStatus], onMacOnly: Int) -> BackupCounts {
        var counts = BackupCounts(onMacOnly: onMacOnly)
        for status in phone {
            switch status {
            case .onlyOnPhone: counts.onlyOnPhone += 1
            case .backedUp: counts.backedUp += 1
            case .checking: counts.checking += 1
            case .iCloudOnly: counts.iCloudOnly += 1
            case .onMacOnly: counts.onMacOnly += 1
            }
        }
        return counts
    }

    func count(_ status: BackupStatus) -> Int {
        switch status {
        case .onlyOnPhone: return onlyOnPhone
        case .backedUp: return backedUp
        case .onMacOnly: return onMacOnly
        case .checking: return checking
        case .iCloudOnly: return iCloudOnly
        }
    }

    /// One plain line, for example "1,204 on this iPhone, not yet backed up · 340,000 on the Mac only".
    var summaryLine: String {
        var parts: [String] = []
        if onlyOnPhone > 0 { parts.append("\(PhotoCountText.grouped(onlyOnPhone)) on this iPhone, not yet backed up") }
        if backedUp > 0 { parts.append("\(PhotoCountText.grouped(backedUp)) backed up and verified") }
        if onMacOnly > 0 { parts.append("\(PhotoCountText.grouped(onMacOnly)) on the Mac only") }
        if checking > 0 { parts.append("\(PhotoCountText.grouped(checking)) not checked yet") }
        if iCloudOnly > 0 { parts.append("\(PhotoCountText.grouped(iCloudOnly)) in iCloud only") }
        return parts.joined(separator: " · ")
    }
}

/// One asset as Photos describes it, before anything is read from its bytes.
struct PhoneAssetInfo: Equatable, Sendable {
    var localID: String
    var created: Date?
    var isVideo: Bool
    var panorama = false
    var screenshot = false
    var livePhoto = false
    var slowMotion = false
    /// Photos marks spatial photos and spatial videos with this subtype.
    var spatial = false

    static let idPrefix = "phone:"

    static func photoID(localID: String) -> String { idPrefix + localID }

    static func localID(fromPhotoID id: String) -> String? {
        id.hasPrefix(idPrefix) ? String(id.dropFirst(idPrefix.count)) : nil
    }

    func libraryPhoto(day: String) -> LibraryPhoto {
        var types: [String] = []
        if isVideo { types.append("videos") }
        if slowMotion { types.append("slomo") }
        if panorama { types.append("panoramas") }
        if screenshot { types.append("screenshots") }
        if livePhoto { types.append("live_photos") }
        if spatial { types.append("spatial") }
        return LibraryPhoto(
            id: Self.photoID(localID: localID),
            name: isVideo ? "Video" : "Photo",
            date: created,
            day: day,
            fileURL: nil,
            assetLocalID: localID,
            kind: isVideo ? "video" : "photo",
            mediaTypes: types
        )
    }
}

enum PhoneBackupStore {
    static let fingerprintsFile = "phone-fingerprints.json"
    static let ledgerFile = "backup-ledger.json"

    static func saveFingerprints(_ items: [String: PhoneFingerprint], directory: URL) throws {
        var rows: [String: [Any]] = [:]
        rows.reserveCapacity(items.count)
        for (id, fingerprint) in items {
            rows[id] = [fingerprint.sha256 ?? "", fingerprint.bytes, fingerprint.modifiedMs, fingerprint.originalOnPhone ? 1 : 0]
        }
        let data = try JSONSerialization.data(withJSONObject: ["v": 1, "items": rows] as [String: Any])
        try data.write(to: directory.appendingPathComponent(fingerprintsFile), options: .atomic)
    }

    static func loadFingerprints(directory: URL) -> [String: PhoneFingerprint] {
        let file = directory.appendingPathComponent(fingerprintsFile)
        guard let data = try? Data(contentsOf: file, options: .mappedIfSafe),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["items"] as? [String: [Any]]
        else { return [:] }
        var out: [String: PhoneFingerprint] = [:]
        out.reserveCapacity(rows.count)
        for (id, row) in rows where row.count >= 4 {
            guard let sha = row[0] as? String,
                  let bytes = row[1] as? NSNumber,
                  let modified = row[2] as? NSNumber,
                  let onPhone = row[3] as? NSNumber
            else { continue }
            out[id] = PhoneFingerprint(
                sha256: sha.isEmpty ? nil : sha,
                bytes: bytes.int64Value,
                modifiedMs: modified.int64Value,
                originalOnPhone: onPhone.intValue != 0
            )
        }
        return out
    }

    static func saveLedger(_ ledger: BackupLedgerKnowledge, directory: URL) throws {
        let object: [String: Any] = [
            "v": 1,
            "checked_at_ms": ledger.checkedAtMs,
            "present": ledger.present.sorted(),
            "index_present": ledger.indexPresent.sorted(),
            "in_library_index": ledger.inLibraryIndex.sorted(),
            "absent": ledger.absent.sorted(),
            "index_complete": ledger.indexComplete,
        ]
        let data = try JSONSerialization.data(withJSONObject: object)
        try data.write(to: directory.appendingPathComponent(ledgerFile), options: .atomic)
    }

    static func loadLedger(directory: URL) -> BackupLedgerKnowledge {
        let file = directory.appendingPathComponent(ledgerFile)
        guard let data = try? Data(contentsOf: file, options: .mappedIfSafe),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return BackupLedgerKnowledge() }
        let complete = object["index_complete"] as? Bool ?? false
        var loaded = BackupLedgerKnowledge(
            present: Set((object["present"] as? [String]) ?? []),
            indexPresent: Set((object["index_present"] as? [String]) ?? []),
            // An answer given before the library index was complete cannot say "not backed up".
            absent: complete ? Set((object["absent"] as? [String]) ?? []) : [],
            indexComplete: complete,
            checkedAtMs: (object["checked_at_ms"] as? NSNumber)?.int64Value ?? 0
        )
        let storedIndex = (object["in_library_index"] as? [String]) ?? (object["index_present"] as? [String]) ?? []
        loaded.inLibraryIndex = Set(storedIndex)
        return loaded
    }
}

/// Puts this iPhone's own photos into the Mac's library view, day by day.
enum CatalogMerge {
    /// Phone copies the Mac's library view already shows are left out of the combined view.
    /// A copy the upload ledger holds but the Mac has not indexed yet stays, so a photo
    /// just backed up does not disappear until the Mac lists it.
    /// The phone list itself is not changed, so Source still sees every photo on this iPhone.
    static func phoneCopiesNotInArchive(
        _ phone: [LibraryPhoto],
        statuses: [String: BackupStatus],
        shownByMac: Set<String>? = nil
    ) -> [LibraryPhoto] {
        if let shownByMac {
            return phone.filter { !shownByMac.contains($0.id) }
        }
        // Not known yet which copies the Mac shows: keep every phone copy, so none disappears.
        return phone
    }

    /// Phone photo ids whose fingerprint the Mac's library index holds.
    static func shownByMac(
        ids: [String],
        fingerprints: [String: PhoneFingerprint],
        ledger: BackupLedgerKnowledge
    ) -> Set<String> {
        var out = Set<String>()
        for id in ids {
            guard let sha = fingerprints[id]?.sha256?.lowercased() else { continue }
            if ledger.inLibraryIndex.contains(sha) { out.insert(id) }
        }
        return out
    }

    static func adding(_ phone: [LibraryPhoto], to base: LibraryCatalogSnapshot, detail: LibraryDetail) -> LibraryCatalogSnapshot {
        guard !phone.isEmpty else { return base }
        var groups: [String: [LibraryPhoto]] = [:]
        for photo in phone {
            groups[photo.day, default: []].append(photo)
        }
        var events = base.events
        var byDay = base.byDay
        var position: [String: Int] = [:]
        position.reserveCapacity(events.count)
        for (index, event) in events.enumerated() {
            position[event.day] = index
        }
        var fresh: [LibraryEvent] = []
        for day in groups.keys.sorted(by: { LibraryCatalogBuilder.dayComesBefore($0, $1) }) {
            let sorted = LibraryCatalogOrder.sort(groups[day] ?? [])
            guard let first = sorted.first else { continue }
            let mixed = MediaKind.isMixed(sorted)
            if let index = position[day] {
                let existing = events[index]
                if existing.summaryCount == nil {
                    let merged = LibraryCatalogBuilder.merge(existing.photos, sorted)
                    events[index] = LibraryEvent(day: day, photos: merged)
                    byDay[day] = merged
                } else {
                    events[index] = LibraryEvent(
                        day: day,
                        cover: existing.photos.first ?? first,
                        count: (existing.summaryCount ?? 0) + sorted.count,
                        mixed: existing.summaryMixed || mixed
                    )
                }
            } else if detail == .full {
                fresh.append(LibraryEvent(day: day, photos: sorted))
                byDay[day] = sorted
            } else {
                fresh.append(LibraryEvent(day: day, cover: first, count: sorted.count, mixed: mixed))
            }
        }
        if !fresh.isEmpty {
            var merged: [LibraryEvent] = []
            merged.reserveCapacity(events.count + fresh.count)
            var i = 0
            var j = 0
            while i < events.count, j < fresh.count {
                if LibraryCatalogBuilder.dayComesBefore(fresh[j].day, events[i].day) {
                    merged.append(fresh[j])
                    j += 1
                } else {
                    merged.append(events[i])
                    i += 1
                }
            }
            if i < events.count { merged.append(contentsOf: events[i...]) }
            if j < fresh.count { merged.append(contentsOf: fresh[j...]) }
            events = merged
        }
        var flat: [LibraryPhoto] = []
        if detail == .full {
            flat.reserveCapacity(base.photos.count + phone.count)
            for event in events {
                flat.append(contentsOf: event.photos)
            }
        }
        return LibraryCatalogSnapshot(photos: flat, events: events, byDay: byDay)
    }
}


enum PhoneAccess: Equatable, Sendable {
    /// Not an iPhone, or the iPhone's own library is not part of this view.
    case unavailable
    case askable
    case allowed
    case denied
}

/// What the grid and the summary line read. It is its own object, so a hash
/// finishing redraws the badges and the summary line, not the whole screen.
@MainActor
final class BackupBoard: ObservableObject {
    @Published private(set) var statuses: [String: BackupStatus] = [:]
    /// The phone backup's own record: automatic setting, a problem that stops it, and each photo's state.
    @Published private(set) var phoneBackup = PhoneBackupRecord()

    func setPhoneBackup(_ record: PhoneBackupRecord) {
        if record != phoneBackup {
            phoneBackup = record
            revision += 1
        }
    }
    @Published private(set) var counts = BackupCounts()
    @Published private(set) var note = ""
    @Published private(set) var access: PhoneAccess = .unavailable
    @Published private(set) var showsBadges = false
    /// The Mac's library index. Nil until the Mac has answered once.
    @Published private(set) var index: FingerprintProgress?
    private(set) var revision = 0

    /// The small badge on a grid tile. Only exceptions get one: a photo that is not backed up yet, or whose original is in iCloud.
    func tileBadge(for photo: LibraryPhoto) -> BackupStatus? {
        guard let status = badge(for: photo), status.isException else { return nil }
        return status
    }

    func badge(for photo: LibraryPhoto) -> BackupStatus? {
        guard showsBadges else { return nil }
        if photo.assetLocalID != nil {
            let status = statuses[photo.id] ?? .checking
            // The phone backup recorded this photo as stored and verified, but
            // the ledger refresh has not caught up yet. Show it as backed up,
            // so the tile and the viewer do not keep the yellow phone badge.
            if status == .onlyOnPhone || status == .checking,
               phoneBackup.items[photo.id] == .backedUp {
                return .backedUp
            }
            return status
        }
        return .onMacOnly
    }

    func set(statuses new: [String: BackupStatus], counts newCounts: BackupCounts) {
        if new != statuses {
            statuses = new
            revision += 1
        }
        if newCounts != counts { counts = newCounts }
    }

    func set(counts newCounts: BackupCounts) {
        if newCounts != counts { counts = newCounts }
    }

    func set(note text: String) {
        if text != note { note = text }
    }

    func set(access value: PhoneAccess) {
        if value != access { access = value }
    }

    func set(index value: FingerprintProgress?) {
        if value != index { index = value }
    }

    func set(showsBadges value: Bool) {
        if value != showsBadges { showsBadges = value }
    }

    func clear() {
        statuses = [:]
        counts = BackupCounts()
        note = ""
        showsBadges = false
        index = nil
        revision += 1
    }
}
