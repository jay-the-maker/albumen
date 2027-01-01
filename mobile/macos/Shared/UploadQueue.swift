// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One photo or video in the iPhone upload queue, ready to show in a row.
struct UploadQueueEntry: Identifiable, Equatable, Sendable {
    enum Group: Int, CaseIterable, Sendable {
        case backingUp
        case failed
        case queued

        var title: String {
            switch self {
            case .backingUp: return "Backing up"
            case .failed: return "Failed"
            case .queued: return "Queued"
            }
        }
    }

    let id: String
    let group: Group
    /// The catalog photo, when this device still lists it. Rows read its saved preview only.
    let photo: LibraryPhoto?
    let title: String
    /// Capture date and media kind, for example "2026-03-04 09:15 · Video".
    let detail: String
    /// Why it failed, or what a queued item is waiting for.
    let note: String?
    let date: Date?

    /// The file name, capture time and error, for "Copy details".
    var copyDetails: String {
        UploadQueue.copyDetails(fileName: photo?.name ?? title, time: photo?.stamp ?? detail, error: note)
    }
}

/// The upload queue grouped for the Upload Queue screen.
struct UploadQueueSnapshot: Equatable, Sendable {
    var backingUp: [UploadQueueEntry] = []
    var failed: [UploadQueueEntry] = []
    var queued: [UploadQueueEntry] = []
    /// A problem that stops the whole backup, from the backup record.
    var problem: String?
    var automatic = true

    var backingUpCount: Int { backingUp.count }
    var failedCount: Int { failed.count }
    var queuedCount: Int { queued.count }
    var isEmpty: Bool { backingUp.isEmpty && failed.isEmpty && queued.isEmpty }

    /// Sections in display order: Backing up, Failed, Queued. Empty sections are left out.
    var sections: [(group: UploadQueueEntry.Group, entries: [UploadQueueEntry])] {
        [(UploadQueueEntry.Group.backingUp, backingUp), (.failed, failed), (.queued, queued)]
            .filter { !$0.1.isEmpty }
    }

    /// "Retry failed" is offered only while something has failed.
    var showsRetryFailed: Bool { failedCount > 0 }

    /// "Back up now" helps while something waits, failed, or automatic backup is off.
    var showsBackUpNow: Bool { !isEmpty || !automatic }
}

/// Builds the upload queue from the phone backup record. Pure, so it is tested without a screen.
enum UploadQueue {
    /// Groups every item that is backing up, failed, or queued. Backed-up items are not in the queue.
    /// Within a section, newer captures come first, items without a date last, then by id.
    static func snapshot(record: PhoneBackupRecord, photos: [LibraryPhoto]) -> UploadQueueSnapshot {
        var byID: [String: LibraryPhoto] = [:]
        byID.reserveCapacity(photos.count)
        for photo in photos where byID[photo.id] == nil { byID[photo.id] = photo }

        var result = UploadQueueSnapshot()
        result.problem = record.problem.flatMap { $0.isEmpty ? nil : $0 }
        result.automatic = record.automatic
        for (id, state) in record.items {
            let group: UploadQueueEntry.Group
            var note: String?
            switch state {
            case .backedUp:
                continue
            case .backingUp:
                group = .backingUp
            case let .failed(reason):
                group = .failed
                note = reason.isEmpty ? "The backup did not finish." : reason
            case let .queued(waiting):
                group = .queued
                note = waiting.flatMap { $0.isEmpty ? nil : $0 }
            }
            let photo = byID[id]
            let entry = UploadQueueEntry(
                id: id,
                group: group,
                photo: photo,
                title: title(for: photo),
                detail: detail(for: photo),
                note: note,
                date: photo?.date
            )
            switch group {
            case .backingUp: result.backingUp.append(entry)
            case .failed: result.failed.append(entry)
            case .queued: result.queued.append(entry)
            }
        }
        result.backingUp.sort(by: newerFirst)
        result.failed.sort(by: newerFirst)
        result.queued.sort(by: newerFirst)
        return result
    }

    static func newerFirst(_ a: UploadQueueEntry, _ b: UploadQueueEntry) -> Bool {
        switch (a.date, b.date) {
        case let (x?, y?) where x != y: return x > y
        case (_?, nil): return true
        case (nil, _?): return false
        default: return a.id < b.id
        }
    }

    /// The media kind in plain words.
    static func kindLabel(for photo: LibraryPhoto?) -> String {
        guard let photo else { return "Photo" }
        if photo.mediaTypes.contains("live_photos") { return "Live Photo" }
        switch MediaKind.kind(of: photo) {
        case "video": return "Video"
        case "model3d": return "3D model"
        default: return "Photo"
        }
    }

    static func title(for photo: LibraryPhoto?) -> String {
        guard let photo else { return "Photo" }
        let name = photo.name.trimmingCharacters(in: .whitespacesAndNewlines)
        // Phone items are named by their kind or capture day; show the kind and keep the date in the detail line.
        if name.isEmpty || name == "Photo" || name == "Video" || name == photo.day { return kindLabel(for: photo) }
        return name
    }

    static func detail(for photo: LibraryPhoto?) -> String {
        guard let photo else { return "No longer listed on this iPhone" }
        let kind = kindLabel(for: photo)
        guard photo.date != nil else { return "No date · \(kind)" }
        return "\(photo.stamp) · \(kind)"
    }

    /// The photos a queue row can be matched to. This iPhone's own list comes first: it holds
    /// every photo on the phone, including copies the merged library view leaves out because
    /// the Mac already indexes them, and it is filled while the saved library is still a summary
    /// (when the merged list is empty). The merged list follows, for anything else it shows.
    static func localCatalog(phonePhotos: [LibraryPhoto], shown: [LibraryPhoto]) -> [LibraryPhoto] {
        guard !phonePhotos.isEmpty else { return shown }
        var seen = Set(phonePhotos.map(\.id))
        var out = phonePhotos
        for photo in shown where seen.insert(photo.id).inserted { out.append(photo) }
        return out
    }

    /// What a row's saved-preview load depends on: the queue item and the photo it matched.
    /// The key changes when the catalog later supplies (or changes) the photo, so the row
    /// reads its saved preview again instead of keeping the miss from its first pass.
    static func previewLoadKey(for entry: UploadQueueEntry) -> String {
        guard let photo = entry.photo else { return entry.id + "|none" }
        let phoneItem = photo.assetLocalID != nil || photo.id.hasPrefix(PhoneAssetInfo.idPrefix)
        return entry.id + "|" + photo.id + (phoneItem ? "|phone" : "|library")
    }

    /// The words on the summary row in Devices & Roles that opens the queue.
    static func summaryRowText(record: PhoneBackupRecord) -> String {
        var queued = 0, sending = 0, failed = 0
        for state in record.items.values {
            switch state {
            case .queued: queued += 1
            case .backingUp: sending += 1
            case .failed: failed += 1
            case .backedUp: break
            }
        }
        if queued + sending + failed == 0 {
            let stopped = !(record.problem ?? "").isEmpty
            return record.automatic && !stopped ? "All backed up · View upload queue" : "View upload queue"
        }
        return "Queued \(queued) · Backing up \(sending) · Failed \(failed)"
    }

    /// The line under "Upload queue is empty". It says "backed up" only when nothing stops the backup.
    static func emptyDetail(_ snapshot: UploadQueueSnapshot) -> String {
        if snapshot.problem != nil { return "Nothing is waiting in the upload queue." }
        if !snapshot.automatic { return "Nothing is waiting. Automatic backup is off; tap Back up now to send new photos." }
        return "All photos on this iPhone are backed up."
    }

    /// The header line on the Upload Queue screen.
    static func headerCounts(_ snapshot: UploadQueueSnapshot) -> String {
        "Backing up \(snapshot.backingUpCount) · Queued \(snapshot.queuedCount) · Failed \(snapshot.failedCount)"
    }

    /// The details a person can copy from a queue row: file name, time and error, one per line.
    static func copyDetails(fileName: String, time: String, error: String?) -> String {
        var lines = ["File: \(fileName)", "Time: \(time)"]
        if let error, !error.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            lines.append("Error: \(error.trimmingCharacters(in: .whitespacesAndNewlines))")
        }
        return lines.joined(separator: "\n")
    }
}

/// A missing archive folder on the library computer is a waiting state, not a failure:
/// nothing is wrong with the photos, and they back up on their own once a folder is chosen.
enum BackupDestinationWait {
    /// The archive's own words when no archive folder is chosen (HTTP 409).
    static let serverPhrase = "Choose an archive directory"

    static func isMissingDestination(_ text: String?) -> Bool {
        guard let text else { return false }
        return text.range(of: serverPhrase, options: .caseInsensitive) != nil
    }

    /// The name of the library computer in "Choose an archive directory on <name> first".
    static func hostName(in text: String?) -> String? {
        guard let text, let start = text.range(of: serverPhrase + " on ", options: .caseInsensitive) else { return nil }
        let rest = text[start.upperBound...]
        guard let end = rest.range(of: " first", options: .caseInsensitive) else { return nil }
        let name = rest[..<end.lowerBound].trimmingCharacters(in: .whitespacesAndNewlines)
        return name.isEmpty ? nil : name
    }

    /// The note stored on each waiting photo.
    static func waitingNote(host: String?) -> String {
        let name = host ?? "your library computer"
        return "Waiting for an archive folder on \(name)."
    }

    /// The one message that says what to do.
    static func message(host: String?) -> String {
        let name = host ?? "your library computer"
        return "Backup is waiting for an archive folder. On \(name), open Albumen and choose an archive folder in Settings > Devices & Roles. These photos back up on their own once it is chosen."
    }

    /// Moves photos that were marked failed only because no archive folder was chosen
    /// back to queued, and turns that problem into a waiting note. Returns how many photos moved.
    @discardableResult
    static func requeueMissingDestination(_ record: inout PhoneBackupRecord) -> Int {
        var moved = 0
        var host: String?
        for (id, state) in record.items {
            if case let .failed(reason) = state, isMissingDestination(reason) {
                host = host ?? hostName(in: reason)
                record.items[id] = .queued(waitingNote(host: hostName(in: reason)))
                moved += 1
            }
        }
        if isMissingDestination(record.problem) {
            record.problem = waitingNote(host: hostName(in: record.problem) ?? host)
        }
        return moved
    }

    /// The waiting note to show once for the whole queue, when the backup waits for an archive folder.
    static func queueMessage(problem: String?, notes: [String?]) -> String? {
        if let problem, problem.hasPrefix("Waiting for an archive folder") || isMissingDestination(problem) {
            let host = hostName(in: problem) ?? hostFromNote(problem)
            return message(host: host)
        }
        // A newer stop reason takes precedence over waiting notes left on individual photos.
        if let problem, !problem.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return nil
        }
        for note in notes {
            if let note, note.hasPrefix("Waiting for an archive folder") {
                return message(host: hostFromNote(note))
            }
        }
        return nil
    }

    private static func hostFromNote(_ note: String) -> String? {
        guard let start = note.range(of: "archive folder on ") else { return nil }
        let name = note[start.upperBound...].trimmingCharacters(in: CharacterSet(charactersIn: ". "))
        return name.isEmpty || name == "your library computer" ? nil : name
    }
}

/// A compact, single-line backup status notice (at most 40 characters) for headers and captions.
struct BackupNotice: Equatable, Sendable {
    let text: String
    let isWarning: Bool
    let symbol: String
}

extension BackupNotice {
    static let maxLength = 40

    private enum WaitingReason: Int, CaseIterable {
        case noWiFi = 0
        case offline = 1
        case lowDataMode = 2
        case retrying = 3

        var notice: BackupNotice {
            switch self {
            case .noWiFi:
                return BackupNotice(text: "Backup paused: no Wi-Fi", isWarning: true, symbol: "wifi.slash")
            case .offline:
                return BackupNotice(text: "Backup paused: offline", isWarning: true, symbol: "wifi.exclamationmark")
            case .lowDataMode:
                return BackupNotice(text: "Backup paused: Low Data Mode", isWarning: true, symbol: "pause.circle")
            case .retrying:
                return BackupNotice(text: "Retrying backup soon", isWarning: false, symbol: "arrow.clockwise")
            }
        }

        static func parse(_ note: String) -> WaitingReason? {
            if note.localizedCaseInsensitiveContains("Wi-Fi") {
                return .noWiFi
            }
            if note.localizedCaseInsensitiveContains("network connection")
                || note.localizedCaseInsensitiveContains("no network")
                || note.localizedCaseInsensitiveContains("reconnect")
                || note.localizedCaseInsensitiveContains("offline")
            {
                return .offline
            }
            if note.localizedCaseInsensitiveContains("Low Data Mode") {
                return .lowDataMode
            }
            if note.localizedCaseInsensitiveContains("Retrying") {
                return .retrying
            }
            return nil
        }
    }

    static func make(record: PhoneBackupRecord) -> BackupNotice {
        var sending = 0
        var failed = 0
        var queued = 0
        var backedUp = 0
        var queuedNotes: [String] = []
        var failedReasons: [String] = []

        for state in record.items.values {
            switch state {
            case .backingUp:
                sending += 1
            case let .failed(reason):
                failed += 1
                failedReasons.append(reason)
            case let .queued(note):
                queued += 1
                if let note {
                    let trimmed = note.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !trimmed.isEmpty { queuedNotes.append(trimmed) }
                }
            case .backedUp:
                backedUp += 1
            }
        }

        return aggregate(
            problem: record.problem,
            automatic: record.automatic,
            sending: sending,
            failed: failed,
            queued: queued,
            queuedNotes: queuedNotes,
            backedUp: backedUp,
            failedReasons: failedReasons
        )
    }

    static func library(record: PhoneBackupRecord, counts: BackupCounts) -> BackupNotice? {
        let hasProblem = !(record.problem?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
        let hasActiveItems = record.items.values.contains { state in
            switch state {
            case .queued, .backingUp, .failed: return true
            case .backedUp: return false
            }
        }
        if hasProblem || hasActiveItems {
            return make(record: record)
        }
        if counts.onlyOnPhone > 0 {
            if !record.automatic {
                return BackupNotice(
                    text: countPhrase(counts.onlyOnPhone) { "\($0) not backed up" },
                    isWarning: false,
                    symbol: BackupStatus.onlyOnPhone.symbol
                )
            }
            return BackupNotice(
                text: countPhrase(counts.onlyOnPhone) { "\($0) waiting to back up" },
                isWarning: false,
                symbol: "clock"
            )
        }
        return nil
    }

    static func viewer(
        status: BackupStatus,
        item: PhoneBackupItemState?,
        record: PhoneBackupRecord
    ) -> BackupNotice {
        switch status {
        case .backedUp:
            return BackupNotice(
                text: "Backed up and verified",
                isWarning: false,
                symbol: BackupStatus.backedUp.symbol
            )
        case .onMacOnly:
            return BackupNotice(
                text: "Saved in archive",
                isWarning: false,
                symbol: BackupStatus.onMacOnly.symbol
            )
        case .checking:
            return BackupNotice(
                text: "Checking backup",
                isWarning: false,
                symbol: BackupStatus.checking.symbol
            )
        case .iCloudOnly:
            return BackupNotice(
                text: "In iCloud",
                isWarning: false,
                symbol: BackupStatus.iCloudOnly.symbol
            )
        case .onlyOnPhone:
            if let item {
                switch item {
                case .backedUp:
                    return BackupNotice(
                        text: "Backed up and verified",
                        isWarning: false,
                        symbol: BackupStatus.backedUp.symbol
                    )
                case .backingUp:
                    return BackupNotice(
                        text: "Backing up",
                        isWarning: false,
                        symbol: "arrow.up.circle"
                    )
                case .failed:
                    return BackupNotice(
                        text: "Backup failed",
                        isWarning: true,
                        symbol: "exclamationmark.triangle"
                    )
                case let .queued(note):
                    if let note {
                        let trimmed = note.trimmingCharacters(in: .whitespacesAndNewlines)
                        if !trimmed.isEmpty, let waiting = WaitingReason.parse(trimmed) {
                            return waiting.notice
                        }
                    }
                    return BackupNotice(
                        text: "Queued for backup",
                        isWarning: false,
                        symbol: "clock"
                    )
                }
            }
            if let problem = record.problem {
                let trimmed = problem.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmed.isEmpty {
                    return shortProblem(trimmed)
                }
            }
            if !record.automatic {
                return BackupNotice(
                    text: "Only on this iPhone",
                    isWarning: false,
                    symbol: BackupStatus.onlyOnPhone.symbol
                )
            }
            return BackupNotice(
                text: "Queued for backup",
                isWarning: false,
                symbol: "clock"
            )
        }
    }

    static func aggregate(
        problem: String?,
        automatic: Bool,
        sending: Int,
        failed: Int,
        queued: Int,
        queuedNotes: [String],
        backedUp: Int,
        failedReasons: [String] = []
    ) -> BackupNotice {
        if let problem {
            let trimmed = problem.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return shortProblem(trimmed)
            }
        }
        if sending > 0 {
            let text = sending == 1
                ? "Backing up 1 item"
                : countPhrase(sending) { "Backing up \($0) items" }
            return BackupNotice(text: text, isWarning: false, symbol: "arrow.up.circle")
        }
        if failed > 0 {
            let text = countPhrase(failed) { "\($0) failed to back up" }
            if let cause = sharedFailureCause(failedReasons, failed: failed), text.count + 2 + cause.count <= maxLength {
                return BackupNotice(
                    text: text + ": " + cause,
                    isWarning: true,
                    symbol: "exclamationmark.triangle"
                )
            }
            return BackupNotice(
                text: text,
                isWarning: true,
                symbol: "exclamationmark.triangle"
            )
        }
        if queued > 0 {
            if let reason = dominantWaitingReason(in: queuedNotes) {
                return reason.notice
            }
            if !automatic {
                return BackupNotice(
                    text: countPhrase(queued) { "\($0) not backed up" },
                    isWarning: false,
                    symbol: BackupStatus.onlyOnPhone.symbol
                )
            }
            return BackupNotice(
                text: countPhrase(queued) { "\($0) waiting to back up" },
                isWarning: false,
                symbol: "clock"
            )
        }
        if !automatic {
            return BackupNotice(
                text: "Automatic backup is off",
                isWarning: false,
                symbol: "pause.circle"
            )
        }
        if backedUp > 0 {
            return BackupNotice(
                text: "All backed up",
                isWarning: false,
                symbol: BackupStatus.backedUp.symbol
            )
        }
        return BackupNotice(
            text: "Upload queue",
            isWarning: false,
            symbol: "arrow.up.circle"
        )
    }

    private static func shortProblem(_ raw: String) -> BackupNotice {
        if raw.hasPrefix("Waiting for an archive folder") {
            return BackupNotice(
                text: "Backup waiting: choose archive",
                isWarning: true,
                symbol: "clock"
            )
        }
        if raw.localizedCaseInsensitiveContains("not a Source") {
            return BackupNotice(
                text: "Backup off: not a Source",
                isWarning: true,
                symbol: "pause.circle"
            )
        }
        if raw.localizedCaseInsensitiveContains("Wi-Fi") {
            return BackupNotice(
                text: "Backup paused: no Wi-Fi",
                isWarning: true,
                symbol: "wifi.slash"
            )
        }
        if raw.localizedCaseInsensitiveContains("network connection")
            || raw.localizedCaseInsensitiveContains("no network")
            || raw.localizedCaseInsensitiveContains("reconnect")
            || raw.localizedCaseInsensitiveContains("offline")
        {
            return BackupNotice(
                text: "Backup paused: offline",
                isWarning: true,
                symbol: "wifi.exclamationmark"
            )
        }
        if raw.localizedCaseInsensitiveContains("Low Data Mode") {
            return BackupNotice(
                text: "Backup paused: Low Data Mode",
                isWarning: true,
                symbol: "pause.circle"
            )
        }
        if raw.localizedCaseInsensitiveContains("Pair again") {
            return BackupNotice(
                text: "Backup paused: pair again",
                isWarning: true,
                symbol: "exclamationmark.triangle"
            )
        }
        if raw.localizedCaseInsensitiveContains("Choose an archive") {
            return BackupNotice(
                text: "Backup paused: choose archive",
                isWarning: true,
                symbol: "exclamationmark.triangle"
            )
        }
        if raw.localizedCaseInsensitiveContains("fingerprint") {
            return BackupNotice(
                text: "Backup failed: verification",
                isWarning: true,
                symbol: "exclamationmark.triangle"
            )
        }
        return BackupNotice(
            text: "Backup paused",
            isWarning: true,
            symbol: "exclamationmark.triangle"
        )
    }

    /// A short cause for the banner when every failed photo failed for the same reason.
    /// Nil when the reasons differ, are unknown, or there are none.
    static func sharedFailureCause(_ reasons: [String], failed: Int) -> String? {
        let cleaned = reasons.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        guard failed > 0, cleaned.count == failed, let first = cleaned.first else { return nil }
        guard cleaned.allSatisfy({ $0 == first }) else { return nil }
        return shortCause(first)
    }

    /// The reason in a few words for the banner. The full text stays on the queue row.
    static func shortCause(_ reason: String) -> String {
        let lower = reason.lowercased()
        if lower.contains("fingerprint") { return "verification failed" }
        if lower.contains("no longer in the photos library") { return "no longer in Photos" }
        if lower.contains("could not be read") { return "unreadable" }
        if lower.contains("already uses that name") { return "name already used" }
        if lower.contains("pair again") || lower.contains("pairing") { return "pair again" }
        if lower.contains("not a source") { return "not a Source" }
        var text = reason.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.hasSuffix(".") { text.removeLast() }
        if text.count > 28 {
            let cut = text.prefix(28)
            if let space = cut.lastIndex(of: " ") {
                text = String(cut[..<space]) + "…"
            } else {
                text = String(cut) + "…"
            }
        }
        return text
    }

    private static func dominantWaitingReason(in notes: [String]) -> WaitingReason? {
        var counts: [WaitingReason: Int] = [:]
        for note in notes {
            if let reason = WaitingReason.parse(note) {
                counts[reason, default: 0] += 1
            }
        }
        var bestReason: WaitingReason?
        var bestCount = 0
        for reason in WaitingReason.allCases {
            let count = counts[reason] ?? 0
            if count > bestCount {
                bestCount = count
                bestReason = reason
            }
        }
        return bestReason
    }

    private static func countPhrase(_ count: Int, format: (String) -> String) -> String {
        let grouped = format(PhotoCountText.grouped(count))
        if grouped.count <= maxLength { return grouped }
        let plain = format(String(count))
        if plain.count <= maxLength { return plain }
        return String(plain.prefix(maxLength))
    }
}
