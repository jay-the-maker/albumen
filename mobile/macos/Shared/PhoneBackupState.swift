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
