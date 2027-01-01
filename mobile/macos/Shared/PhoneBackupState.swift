// SPDX-License-Identifier: Apache-2.0

import Foundation

/// How the phone reads the archive's answer to one original upload.
enum PhoneBackupUploadReply: Equatable {
    /// The archive answered 200 (already present) or 201 (stored) and named
    /// the SHA-256 it verified. The caller still compares it with the SHA-256
    /// of the file it sent before the photo counts as backed up.
    case stored(serverSha: String)
    /// The archive answered 200 or 201 but the reply carried no fingerprint,
    /// for example when a background transfer delivers the status without the
    /// body. That is not a failure: the phone asks the archive whether it
    /// holds this fingerprint before deciding.
    case storedWithoutFingerprint
    case rejected

    static let fingerprintHeader = "X-Albumen-Sha256"

    static func isStoredStatus(_ code: Int) -> Bool {
        code == 200 || code == 201
    }

    static func read(code: Int, body: Data, headerSha: String?) -> PhoneBackupUploadReply {
        guard isStoredStatus(code) else { return .rejected }
        if let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
           let sha = object["sha256"] as? String,
           isFingerprint(sha) {
            return .stored(serverSha: sha.lowercased())
        }
        if let headerSha, isFingerprint(headerSha.trimmingCharacters(in: .whitespaces)) {
            return .stored(serverSha: headerSha.trimmingCharacters(in: .whitespaces).lowercased())
        }
        return .storedWithoutFingerprint
    }

    static func isFingerprint(_ text: String) -> Bool {
        text.count == 64 && text.allSatisfy { $0.isHexDigit }
    }

    /// A failure reason written for a 2xx answer, such as
    /// "Jay's Mac mini answered 201.", from a build that treated a stored
    /// upload as failed. Such an item is checked against the archive again.
    static func failureReasonIsStoredStatus(_ reason: String) -> Bool {
        guard let range = reason.range(of: " answered ") else { return false }
        let digits = reason[range.upperBound...].prefix { $0.isNumber }
        guard let code = Int(digits) else { return false }
        return isStoredStatus(code)
    }
}

/// Keeps the note on each queued photo in step with the current network.
enum BackupQueueNetworkNotes {
    static func isNetworkNote(_ note: String) -> Bool {
        note == BackupNetworkPolicy.waitingNoNetwork
            || note == BackupNetworkPolicy.waitingCellularOff
            || note == BackupNetworkPolicy.waitingLowDataMode
    }

    /// The note a queued photo should carry now.
    ///
    /// While the network holds backup back, every queued photo says why.
    /// Once backup may run again, a note that only described the network is
    /// cleared, so no photo keeps saying "Waiting for Wi-Fi" on Wi-Fi.
    /// Other notes, such as a missing archive folder or a retry delay, stay.
    static func note(current: String?, decision: BackupNetworkDecision) -> String? {
        switch decision {
        case let .waiting(reason):
            if let current, !current.isEmpty, !isNetworkNote(current) { return current }
            return reason
        case .allowed:
            if let current, isNetworkNote(current) { return nil }
            return current
        }
    }

    /// Applies `note(current:decision:)` to every queued photo. Returns how many changed.
    @discardableResult
    static func refresh(_ record: inout PhoneBackupRecord, decision: BackupNetworkDecision) -> Int {
        var changed = 0
        for (id, state) in record.items {
            guard case let .queued(current) = state else { continue }
            let next = note(current: current, decision: decision)
            if next != current {
                record.items[id] = .queued(next)
                changed += 1
            }
        }
        return changed
    }
}

/// Where one phone-only photo stands in the backup to the paired archive.
enum PhoneBackupItemState: Equatable, Sendable {
    /// Waiting for its turn. The note says what it waits for, when it waits for something.
    case queued(String?)
    /// Its original is being sent and checked now.
    case backingUp
    /// The archive stored it and returned the same SHA-256.
    case backedUp
    /// It could not be backed up. The reason is shown to the person.
    case failed(String)

    var encoded: String {
        switch self {
        case let .queued(note):
            if let note, !note.isEmpty { return "queued: " + note }
            return "queued"
        case .backingUp: return "backingUp"
        case .backedUp: return "backedUp"
        case let .failed(reason): return "failed: " + reason
        }
    }

    static func decode(_ text: String) -> PhoneBackupItemState? {
        if text == "queued" { return .queued(nil) }
        if text.hasPrefix("queued: ") { return .queued(String(text.dropFirst(8))) }
        if text == "backingUp" { return .queued(nil) }
        if text == "backedUp" { return .backedUp }
        if text.hasPrefix("failed: ") { return .failed(String(text.dropFirst(8))) }
        return nil
    }
}

/// The words under a photo in the viewer, from the ledger answer and the backup's own state.
enum PhoneBackupLabel {
    static func caption(
        status: BackupStatus,
        item: PhoneBackupItemState?,
        automatic: Bool,
        problem: String?
    ) -> (title: String, detail: String) {
        guard status == .onlyOnPhone else { return (status.title, status.detail) }
        if let item {
            switch item {
            case .backedUp:
                return (BackupStatus.backedUp.title, BackupStatus.backedUp.detail)
            case .backingUp:
                return ("Backing up", "Uploading the original to your archive and verifying its fingerprint.")
            case let .queued(note):
                if let note, !note.isEmpty {
                    let title = note.hasPrefix("Retrying") ? "Retrying backup" : "Queued for backup"
                    return (title, note)
                }
                return ("Queued for backup", "Waiting for its turn to upload on Wi-Fi.")
            case let .failed(reason):
                return ("Backup failed", reason)
            }
        }
        if let problem, !problem.isEmpty {
            return ("Backup failed", problem)
        }
        if !automatic {
            return ("Only on this iPhone", "Automatic backup is off. Turn it on in Devices & Roles, or tap Back up now.")
        }
        return ("Queued for backup", "Waiting for the next Wi-Fi backup pass.")
    }
}

/// The backup's own record, kept in Albumen's data folder on the phone.
struct PhoneBackupRecord: Equatable, Sendable {
    var automatic = true
    /// Opt-in cellular backup (including VPNs such as Tailscale over cellular). Off by default.
    var allowCellular = false
    /// A problem that stops the whole backup, shown on every waiting photo and in Devices & Roles.
    var problem: String?
    var lastRunMs: Int64 = 0
    var lastSuccessMs: Int64 = 0
    var items: [String: PhoneBackupItemState] = [:]
    /// Photos with more than one original (a Live Photo movie, an .AAE sidecar)
    /// whose companions were not all stored yet. They are sent again even when
    /// the archive already holds the still.
    var incompleteCompanions: Set<String> = []
    /// Photos whose Live Photo movie or .AAE sidecar the archive rejected for
    /// good (a bad request, or a name another original already uses). They
    /// keep their failed state even when the archive holds the still.
    var permanentCompanionFailures: Set<String> = []
    /// Background upload task IDs whose result is already saved in this record.
    /// A stored completion whose inflight row is gone is applied again only
    /// when its task ID is not listed here, so a relaunch never loses a
    /// verified result and never applies one twice.
    var appliedUploadTaskIDs: [String] = []
}

/// One candidate original waiting to be sent in a backup pass.
struct PhoneBackupCandidate: Equatable, Sendable {
    var photoID: String
    var localID: String
    var sha: String
    var bytes: Int64
    var modifiedMs: Int64
}

/// One background URLSession upload task persisted so relaunches can finish
/// verifying its result and clean up its temporary export file without
/// deleting files still owned by an active transfer.
struct PhoneBackupInflightUpload: Codable, Equatable, Sendable {
    var taskID: String
    var photoID: String
    var sha: String
    var filename: String
    var filePath: String
    var companionCount: Int
}

enum PhoneBackupInflightStore {
    static let fileName = "phone-backup-inflight.json"

    static func load(directory: URL) -> [PhoneBackupInflightUpload] {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let rows = try? JSONDecoder().decode([PhoneBackupInflightUpload].self, from: data)
        else { return [] }
        return rows
    }

    static func save(_ rows: [PhoneBackupInflightUpload], directory: URL) throws {
        let file = directory.appendingPathComponent(fileName)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(rows)
        try data.write(to: file, options: .atomic)
    }

    static func upsert(_ item: PhoneBackupInflightUpload, directory: URL) {
        var rows = load(directory: directory)
        rows.removeAll { $0.taskID == item.taskID }
        rows.append(item)
        try? save(rows, directory: directory)
    }

    @discardableResult
    static func remove(taskID: String, directory: URL) -> PhoneBackupInflightUpload? {
        var rows = load(directory: directory)
        guard let index = rows.firstIndex(where: { $0.taskID == taskID }) else { return nil }
        let removed = rows.remove(at: index)
        try? save(rows, directory: directory)
        return removed
    }
}

/// A background upload result saved by the session delegate before the app
/// applies it, so a relaunch cannot lose a finished upload.
struct PhoneBackupStoredOutcome: Codable, Equatable, Sendable {
    var kind: String
    var serverSha: String?
    var reason: String?
    var stopsAll: Bool
    var code: Int
}

struct PhoneBackupCompletedUpload: Codable, Equatable, Sendable {
    var taskID: String
    var outcome: PhoneBackupStoredOutcome
    /// The inflight row copied when the result was stored, so the result can
    /// still be applied if the inflight row is gone by the time it is read.
    var inflight: PhoneBackupInflightUpload? = nil
}

enum PhoneBackupCompletedStore {
    static let fileName = "phone-backup-completed.json"
    /// The session delegate records finished uploads on the URLSession queue
    /// while the main actor applies and removes them. Every load, record and
    /// remove runs under this lock so one read-modify-write cannot overwrite
    /// another and drop a finished result.
    private static let lock = NSLock()

    static func load(directory: URL) -> [PhoneBackupCompletedUpload] {
        lock.lock()
        defer { lock.unlock() }
        return loadUnlocked(directory: directory)
    }

    static func save(_ rows: [PhoneBackupCompletedUpload], directory: URL) throws {
        lock.lock()
        defer { lock.unlock() }
        try saveUnlocked(rows, directory: directory)
    }

    static func record(_ item: PhoneBackupCompletedUpload, directory: URL) {
        lock.lock()
        defer { lock.unlock() }
        var rows = loadUnlocked(directory: directory)
        rows.removeAll { $0.taskID == item.taskID }
        rows.append(item)
        try? saveUnlocked(rows, directory: directory)
    }

    static func remove(taskID: String, directory: URL) {
        lock.lock()
        defer { lock.unlock() }
        var rows = loadUnlocked(directory: directory)
        let before = rows.count
        rows.removeAll { $0.taskID == taskID }
        if rows.count != before {
            try? saveUnlocked(rows, directory: directory)
        }
    }

    private static func loadUnlocked(directory: URL) -> [PhoneBackupCompletedUpload] {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let rows = try? JSONDecoder().decode([PhoneBackupCompletedUpload].self, from: data)
        else { return [] }
        return rows
    }

    private static func saveUnlocked(_ rows: [PhoneBackupCompletedUpload], directory: URL) throws {
        let file = directory.appendingPathComponent(fileName)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(rows)
        try data.write(to: file, options: .atomic)
    }
}

enum PhoneBackupRecordStore {
    static let fileName = "phone-backup-state.json"
    static let logName = "phone-backup-log.jsonl"

    static func load(directory: URL) -> PhoneBackupRecord {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return PhoneBackupRecord() }
        var record = PhoneBackupRecord()
        record.automatic = object["automatic"] as? Bool ?? true
        record.allowCellular = object["allow_cellular"] as? Bool ?? false
        record.problem = object["problem"] as? String
        record.lastRunMs = (object["last_run_ms"] as? NSNumber)?.int64Value ?? 0
        record.lastSuccessMs = (object["last_success_ms"] as? NSNumber)?.int64Value ?? 0
        if let rows = object["items"] as? [String: String] {
            for (id, text) in rows {
                if let state = PhoneBackupItemState.decode(text) { record.items[id] = state }
            }
        }
        if let pending = object["incomplete_companions"] as? [String] {
            record.incompleteCompanions = Set(pending)
        }
        if let permanent = object["permanent_companion_failures"] as? [String] {
            record.permanentCompanionFailures = Set(permanent)
        }
        if let applied = object["applied_upload_task_ids"] as? [String] {
            record.appliedUploadTaskIDs = applied
        }
        return record
    }

    static func save(_ record: PhoneBackupRecord, directory: URL) throws {
        var rows: [String: String] = [:]
        for (id, state) in record.items { rows[id] = state.encoded }
        var object: [String: Any] = [
            "v": 1,
            "automatic": record.automatic,
            "allow_cellular": record.allowCellular,
            "last_run_ms": record.lastRunMs,
            "last_success_ms": record.lastSuccessMs,
            "items": rows,
        ]
        object["problem"] = record.problem ?? NSNull()
        object["incomplete_companions"] = record.incompleteCompanions.sorted()
        object["permanent_companion_failures"] = record.permanentCompanionFailures.sorted()
        object["applied_upload_task_ids"] = record.appliedUploadTaskIDs
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        try data.write(to: directory.appendingPathComponent(fileName), options: .atomic)
    }

    /// One line per event, newest last. The log keeps the last stretch only.
    static func log(_ event: String, directory: URL, fields: [String: Any] = [:]) {
        var object = fields
        object["at"] = ISO8601DateFormatter().string(from: Date())
        object["event"] = event
        guard var data = try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys]) else { return }
        data.append(0x0A)
        let file = directory.appendingPathComponent(logName)
        if let handle = try? FileHandle(forWritingTo: file) {
            defer { try? handle.close() }
            let size = (try? handle.seekToEnd()) ?? 0
            if size > 512 * 1024 {
                try? handle.truncate(atOffset: 0)
            }
            try? handle.write(contentsOf: data)
        } else {
            try? data.write(to: file, options: .atomic)
        }
    }
}

/// Decisions the phone backup makes, kept here so they can be tested.
enum PhoneBackupRules {
    static let smallFileCutoffBytes: Int64 = 50 * 1024 * 1024
    static let mediumFileCutoffBytes: Int64 = 250 * 1024 * 1024
    static let consecutiveTransportFailureLimit = 3

    /// Size bucket so multi-GB videos do not starve dozens of smaller photos
    /// and clips behind them. Within each bucket, newest items still go first.
    static func sizeBucket(bytes: Int64) -> Int {
        if bytes < smallFileCutoffBytes { return 0 }
        if bytes < mediumFileCutoffBytes { return 1 }
        return 2
    }

    /// Orders queued candidates by size bucket (small, medium, large), then
    /// newest-first within each bucket.
    static func orderCandidates(_ candidates: [PhoneBackupCandidate]) -> [PhoneBackupCandidate] {
        candidates.sorted { lhs, rhs in
            let leftBucket = sizeBucket(bytes: lhs.bytes)
            let rightBucket = sizeBucket(bytes: rhs.bytes)
            if leftBucket != rightBucket { return leftBucket < rightBucket }
            if lhs.modifiedMs != rhs.modifiedMs { return lhs.modifiedMs > rhs.modifiedMs }
            return lhs.photoID < rhs.photoID
        }
    }

    /// Whether an upload answer stops the whole pass.
    ///
    /// Pairing refused (401), a role that may not send (403), and no archive
    /// chosen (409 "Choose an archive directory ...") stop every photo. A 409
    /// because a different original already uses that name concerns one file,
    /// so only that photo fails and the rest of the pass continues.
    static func uploadStopsAll(code: Int, serverError: String?) -> Bool {
        switch code {
        case 0, 401, 403:
            return true
        case 409:
            guard let serverError else { return true }
            return !serverError.hasPrefix("A different original already uses that name")
        default:
            return false
        }
    }

    /// Whether the pass should move on to the next queued item after one upload
    /// fails. A single interrupted or timed-out transfer (code 0) backs off
    /// that item and continues to the rest of the queue; only repeated
    /// consecutive transport failures (the archive is genuinely unreachable)
    /// or hard stop answers (401, 403, no archive chosen) pause the pass.
    static func shouldContinuePassAfterFailure(
        code: Int,
        stopsAll: Bool,
        consecutiveTransportFailures: Int
    ) -> Bool {
        if code == 0 {
            return consecutiveTransportFailures < consecutiveTransportFailureLimit
        }
        return !stopsAll
    }

    /// Whether a failed upload of a Live Photo or edited photo will fail the
    /// same way on every later pass: a bad request (400), or a 409 because a
    /// different original already uses that name. Such a photo leaves the
    /// missing-companion list, so it is not exported and uploaded again
    /// forever. A 422 is a fingerprint mismatch, which a truncated transfer
    /// causes, so it is sent again on the next pass. Answers that stop the
    /// whole pass (pairing, roles, no archive chosen) and server or network
    /// errors can change later, so those companions stay queued too.
    static func companionFailureIsPermanent(code: Int, stopsAll: Bool) -> Bool {
        if stopsAll { return false }
        switch code {
        case 400, 409:
            return true
        default:
            return false
        }
    }

    /// Whether an upload answer is a client error the archive will most
    /// likely repeat for the same file: 400, 409, 413, or 422.
    static func uploadFailureIsRepeatable4xx(code: Int) -> Bool {
        switch code {
        case 400, 409, 413, 422:
            return true
        default:
            return false
        }
    }

    /// How long a photo waits before it is sent again after the archive
    /// answered with a repeatable 4xx: 1 minute, 2, 4, and so on, up to 6
    /// hours. The photo keeps trying, so a fixed archive still receives it,
    /// but it no longer uploads again on every pass.
    static func retryDelaySeconds(failures: Int) -> TimeInterval {
        let steps = max(0, min(failures - 1, 16))
        return min(6 * 3600, 60 * pow(2, Double(steps)))
    }

    /// How long a photo waits before retrying after a transient transport or
    /// server error: 30 seconds, 1 minute, 2 minutes, and so on, up to 30
    /// minutes, so other queued items get their turn immediately.
    static func transientRetryDelaySeconds(failures: Int) -> TimeInterval {
        let steps = max(0, min(failures - 1, 10))
        return min(30 * 60, 30 * pow(2, Double(steps)))
    }

    /// Plain-language status note for an item waiting out automatic retry backoff.
    static func retryingNote(delaySeconds: TimeInterval) -> String {
        let rounded = max(1, Int(delaySeconds.rounded()))
        if rounded < 60 {
            return "Retrying automatically in \(rounded) seconds."
        }
        let minutes = max(1, Int((delaySeconds / 60).rounded()))
        return minutes == 1 ? "Retrying automatically in 1 minute." : "Retrying automatically in \(minutes) minutes."
    }

    /// Earliest backoff time that is still in the future. Expired entries are
    /// ignored so they cannot clamp the same-Wi-Fi retry timer to 15 seconds.
    static func earliestFutureBackoffMs(_ times: [Int64], nowMs: Int64) -> Int64? {
        times.filter { $0 > nowMs }.min()
    }

    /// Delay until the next automatic retry while staying on the same Wi-Fi.
    /// Returns nil only when no items remain queued or waiting out backoff.
    static func nextRetryDelaySeconds(
        hasPendingItems: Bool,
        earliestBackoffMs: Int64?,
        nowMs: Int64,
        defaultInterval: TimeInterval = 60,
        minInterval: TimeInterval = 15,
        maxInterval: TimeInterval = 300
    ) -> TimeInterval? {
        guard hasPendingItems || earliestBackoffMs != nil else { return nil }
        let backoffDelay: TimeInterval? = earliestBackoffMs.map { nextMs in
            let remaining = TimeInterval(nextMs - nowMs) / 1000.0
            return min(maxInterval, max(minInterval, remaining))
        }
        if hasPendingItems {
            if let backoffDelay {
                return min(defaultInterval, backoffDelay)
            }
            return min(maxInterval, max(minInterval, defaultInterval))
        }
        return backoffDelay
    }

    /// Removes orphaned temporary export files in the backup scratch folder
    /// while preserving any file currently owned by an active background upload.
    @discardableResult
    static func cleanOrphanedExports(in scratch: URL, keeping activeFilePaths: Set<String>) -> Int {
        let fm = FileManager.default
        guard let entries = try? fm.contentsOfDirectory(
            at: scratch,
            includingPropertiesForKeys: nil,
            options: [.skipsHiddenFiles]
        ) else {
            return 0
        }
        let keep = Set(activeFilePaths.map { URL(fileURLWithPath: $0).standardizedFileURL.path })
        var removed = 0
        for entry in entries {
            let path = entry.standardizedFileURL.path
            if keep.contains(path) { continue }
            if (try? fm.removeItem(at: entry)) != nil {
                removed += 1
            }
        }
        return removed
    }

    /// How many applied background task IDs the backup record remembers.
    static let appliedUploadTaskIDLimit = 500

    /// Whether an inflight row may be treated as lost after a session snapshot.
    ///
    /// A row is lost only when it already existed before the snapshot was
    /// taken, this process is not still waiting on it, the session no longer
    /// knows the task, and no result was stored for it. A row added while the
    /// snapshot was in flight belongs to an upload that just started.
    static func inflightRowIsLost(
        taskID: String,
        existedBeforeSnapshot: Bool,
        ownedByThisProcess: Bool,
        knownToSession: Bool,
        hasStoredResult: Bool
    ) -> Bool {
        _ = taskID
        return existedBeforeSnapshot && !ownedByThisProcess && !knownToSession && !hasStoredResult
    }

    /// Whether a stored background result whose inflight row is gone still
    /// belongs to the photo's current attempt.
    ///
    /// If a newer attempt for the same photo is in flight, that attempt owns
    /// the photo. If the photo is already backed up, only a verified success
    /// for a single-file photo may be applied again, because it leaves the
    /// photo backed up; a failure, cancellation or companion result would
    /// undo the newer success.
    static func storedResultStillCurrent(
        newerAttemptInflight: Bool,
        photoBackedUp: Bool,
        verifiedSuccess: Bool,
        singleFile: Bool
    ) -> Bool {
        if newerAttemptInflight { return false }
        if photoBackedUp { return verifiedSuccess && singleFile }
        return true
    }

    /// Records that a background upload result is saved, keeping the list bounded.
    static func rememberAppliedUpload(taskID: String, in applied: [String]) -> [String] {
        var next = applied.filter { $0 != taskID }
        next.append(taskID)
        if next.count > appliedUploadTaskIDLimit {
            next.removeFirst(next.count - appliedUploadTaskIDLimit)
        }
        return next
    }

    /// Whether a photo is waiting out its retry delay. "Back up now" ignores
    /// the delay.
    static func retryDeferred(nextAttemptMs: Int64?, nowMs: Int64, manual: Bool) -> Bool {
        guard !manual, let nextAttemptMs else { return false }
        return nowMs < nextAttemptMs
    }

    /// Whether a photo the archive already holds should be shown as backed up.
    ///
    /// A photo whose companion the archive rejected for good keeps its failed
    /// state, so the person still sees it. Any other photo, such as a
    /// single-file photo whose reply was lost after the archive stored it,
    /// is shown as backed up once the archive holds its fingerprint.
    static func heldPhotoShowsBackedUp(photoID: String, permanentCompanionFailures: Set<String>) -> Bool {
        !permanentCompanionFailures.contains(photoID)
    }

    /// Whether a photo is still waiting for its turn, with or without a note
    /// such as "Waiting for Wi-Fi.".
    static func isQueued(_ state: PhoneBackupItemState?) -> Bool {
        if case .queued = state { return true }
        return false
    }

    /// Whether "Back up now" is used up by this pass. It stays requested while
    /// the phone is not paired, so pairing later still runs it.
    static func manualRequestConsumed(paired: Bool) -> Bool {
        paired
    }

    /// Whether this phone is a Source, from its saved role files.
    ///
    /// An edit made on this phone that has not reached the library computer yet
    /// is the latest explicit choice, so it wins. Otherwise the newer of this
    /// phone's own saved profile and the last record the library computer
    /// returned wins, so a stale cached value never overrides a newer choice.
    static func sourceRole(directory: URL, ownDeviceID: String?) -> Bool? {
        if let ownDeviceID {
            let pending = PendingRoleEdits.load(directory: directory).filter { $0.targetID == ownDeviceID }
            if let edit = pending.last { return edit.roles.source }
        }
        let local = directory.appendingPathComponent(DeviceRoleStore.fileName)
        let cached = directory.appendingPathComponent(PairedPhoneCache.fileName)
        let localSource = sourceValue(in: local)
        let cachedSource = sourceValue(in: cached)
        switch (localSource, cachedSource) {
        case let (localValue?, cachedValue?):
            let localAt = modified(local)
            let cachedAt = modified(cached)
            return localAt >= cachedAt ? localValue : cachedValue
        case let (localValue?, nil):
            return localValue
        case let (nil, cachedValue?):
            return cachedValue
        default:
            return nil
        }
    }

    private static func sourceValue(in file: URL) -> Bool? {
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        if let roles = object["roles"] as? [String: Any], let source = roles["source"] as? Bool { return source }
        return object["source"] as? Bool
    }

    private static func modified(_ file: URL) -> Date {
        ((try? FileManager.default.attributesOfItem(atPath: file.path))?[.modificationDate] as? Date) ?? .distantPast
    }
}
