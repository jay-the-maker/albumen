// SPDX-License-Identifier: Apache-2.0

import Foundation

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
        case .queued: return "queued"
        case .backingUp: return "backingUp"
        case .backedUp: return "backedUp"
        case let .failed(reason): return "failed: " + reason
        }
    }

    static func decode(_ text: String) -> PhoneBackupItemState? {
        if text == "queued" { return .queued(nil) }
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
                return ("Backing up", "Sending the original to your archive and checking its fingerprint.")
            case let .queued(note):
                return ("Queued for backup", note ?? "It will be sent to your archive shortly.")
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
        return ("Queued for backup", "It will be sent to your archive shortly.")
    }
}

/// The backup's own record, kept in Albumen's data folder on the phone.
struct PhoneBackupRecord: Equatable, Sendable {
    var automatic = true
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
        return record
    }

    static func save(_ record: PhoneBackupRecord, directory: URL) throws {
        var rows: [String: String] = [:]
        for (id, state) in record.items { rows[id] = state.encoded }
        var object: [String: Any] = [
            "v": 1,
            "automatic": record.automatic,
            "last_run_ms": record.lastRunMs,
            "last_success_ms": record.lastSuccessMs,
            "items": rows,
        ]
        object["problem"] = record.problem ?? NSNull()
        object["incomplete_companions"] = record.incompleteCompanions.sorted()
        object["permanent_companion_failures"] = record.permanentCompanionFailures.sorted()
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
