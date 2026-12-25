// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One original waiting to be sent. The bytes stay on the phone until the archive confirms the fingerprint.
public struct BackupFile: Equatable, Sendable {
    public var localID: String
    public var filename: String
    public var sha256: String
    public var isAdjustment: Bool

    public init(localID: String, filename: String, sha256: String, isAdjustment: Bool = false) {
        self.localID = localID
        self.filename = filename
        self.sha256 = sha256
        self.isAdjustment = isAdjustment
    }

    public static func adjustmentName(for original: String) -> String {
        if original.lowercased().hasSuffix(".aae") {
            return original
        }
        return original + ".AAE"
    }
}

public enum BackupPhase: Equatable, Sendable {
    case hidden
    case needsArchive(macName: String)
    case ready(backedUp: Int)
    case running(done: Int, total: Int)
}

/// Quiet backup progress. Already verified fingerprints are not sent again.
public struct SourceBackupController: Equatable, Sendable {
    public var automaticOnWifi: Bool
    public private(set) var phase: BackupPhase
    public private(set) var backedUp: Set<String>

    public init(automaticOnWifi: Bool = true) {
        self.automaticOnWifi = automaticOnWifi
        self.phase = .hidden
        self.backedUp = []
    }

    /// The line to show, or nil when this phone is not sending to an archive.
    public mutating func configure(
        source: Bool,
        archive: Bool,
        macName: String,
        archiveDirectory: String?
    ) -> String? {
        guard source, archive else {
            phase = .hidden
            return nil
        }
        let name = macName.isEmpty ? "your library computer" : macName
        let directory = archiveDirectory?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if directory.isEmpty {
            phase = .needsArchive(macName: name)
            return "Choose an archive directory on \(name) to start backing up"
        }
        if case .running = phase {
            return statusLine
        }
        phase = .ready(backedUp: backedUp.count)
        return "Backed up (\(backedUp.count) items)"
    }

    public var statusLine: String {
        switch phase {
        case .hidden:
            return ""
        case let .needsArchive(macName):
            return "Choose an archive directory on \(macName) to start backing up"
        case let .ready(count):
            return "Backed up (\(count) items)"
        case let .running(done, total):
            return "Backing up \(done) of \(total)…"
        }
    }

    /// Files whose fingerprint is not already confirmed.
    public func pending(_ files: [BackupFile]) -> [BackupFile] {
        files.filter { !backedUp.contains($0.sha256.lowercased()) }
    }

    public mutating func notePresent(_ hashes: Set<String>) {
        for hash in hashes {
            backedUp.insert(hash.lowercased())
        }
        if case .needsArchive = phase {
            return
        }
        if case .running = phase {
            return
        }
        if phase != .hidden {
            phase = .ready(backedUp: backedUp.count)
        }
    }

    /// Start a pass. Returns the files that still need to be sent, in order.
    public mutating func begin(_ files: [BackupFile]) -> [BackupFile] {
        let waiting = pending(files)
        phase = .running(done: backedUp.count, total: backedUp.count + waiting.count)
        return waiting
    }

    /// Mark one file backed up only when the archive repeats its fingerprint.
    public mutating func confirm(localSha: String, serverSha: String) -> Bool {
        guard localSha.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            == serverSha.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        else { return false }
        backedUp.insert(localSha.lowercased())
        if case let .running(done, total) = phase {
            phase = .running(done: min(done + 1, total), total: total)
        }
        return true
    }

    public mutating func finish() {
        if case .needsArchive = phase {
            return
        }
        if phase == .hidden {
            return
        }
        phase = .ready(backedUp: backedUp.count)
    }
}

public enum OriginalUpload {
    public static func checkBody(hashes: [String]) -> Data? {
        let object: [String: Any] = ["sha256": hashes]
        return try? JSONSerialization.data(withJSONObject: object)
    }

    public static func presentHashes(from data: Data) -> Set<String> {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["present"] as? [Any]
        else { return [] }
        var found = Set<String>()
        for row in rows {
            if let text = row as? String {
                found.insert(text.lowercased())
            }
        }
        return found
    }
}
