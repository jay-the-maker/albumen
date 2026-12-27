// SPDX-License-Identifier: Apache-2.0

import BackgroundTasks
import CryptoKit
import Foundation
import Network
import Photos
import UIKit

/// Sends this iPhone's originals to the paired archive.
///
/// Automatic backup runs while the app is open: at launch, whenever the Photos
/// library changes, and whenever the app comes back to the foreground. A
/// background processing task asks iOS for time to continue later. Every copy
/// goes to the archive's own receive path and counts only when the archive
/// returns the same SHA-256. Each photo's state is recorded so the viewer can
/// say queued, backing up, backed up, or failed with the reason.
@MainActor
final class PhoneBackupRunner: NSObject, @unchecked Sendable, PHPhotoLibraryChangeObserver {
    static let shared = PhoneBackupRunner()
    nonisolated static let backgroundTaskID = "photos.albumen.browse.backup"
    static let changed = Notification.Name("albumen.phoneBackupChanged")

    private weak var model: LibraryModel?
    private var directory: URL?
    private(set) var record = PhoneBackupRecord()
    private var running = false
    private var rerun = false
    private var manualRequested = false
    private var started = false
    private var wifiUp = false
    private var pathKnown = false
    private let monitor = NWPathMonitor()
    private var debounce: Task<Void, Never>?
    private var registeredPhotos = false
    /// Photos the archive answered with a repeatable 4xx: failure count and
    /// the earliest time to send them again (milliseconds since 1970).
    private var retryBackoff: [String: (failures: Int, nextAttemptMs: Int64)] = [:]

    // MARK: Lifecycle

    /// Called once, before launch finishes, so iOS knows the background task.
    nonisolated static func registerBackgroundTask() {
        BGTaskScheduler.shared.register(forTaskWithIdentifier: backgroundTaskID, using: nil) { task in
            Task { @MainActor in
                PhoneBackupRunner.shared.handleBackground(task)
            }
        }
    }

    func attach(model: LibraryModel) {
        self.model = model
        if directory == nil, let root = try? AlbumenDataFolder.root() {
            directory = root
            record = PhoneBackupRecordStore.load(directory: root)
            // A pass cut short by the app closing leaves items "backing up"; they are queued again.
            for (id, state) in record.items where state == .backingUp { record.items[id] = .queued(nil) }
        }
        guard !started else { publish(); return }
        started = true
        monitor.pathUpdateHandler = { [weak self] path in
            let up = path.status == .satisfied && path.usesInterfaceType(.wifi)
            Task { @MainActor in
                guard let self else { return }
                let changed = !self.pathKnown || up != self.wifiUp
                self.pathKnown = true
                self.wifiUp = up
                if changed, up { self.schedule(reason: "wifi", delay: 1) }
                if changed, !up { self.markWaiting("Waiting for Wi-Fi.") }
            }
        }
        monitor.start(queue: DispatchQueue(label: "albumen.backup.path"))
        NotificationCenter.default.addObserver(
            forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main
        ) { _ in
            Task { @MainActor in PhoneBackupRunner.shared.submitBackgroundTask() }
        }
        NotificationCenter.default.addObserver(
            forName: UIApplication.willEnterForegroundNotification, object: nil, queue: .main
        ) { _ in
            Task { @MainActor in PhoneBackupRunner.shared.schedule(reason: "foreground", delay: 2) }
        }
        publish()
        schedule(reason: "launch", delay: 4)
    }

    nonisolated func photoLibraryDidChange(_ changeInstance: PHChange) {
        Task { @MainActor in self.schedule(reason: "photos changed", delay: 3) }
    }

    private func registerPhotoObserverIfAllowed() {
        guard !registeredPhotos else { return }
        let status = PHPhotoLibrary.authorizationStatus(for: .readWrite)
        guard status == .authorized || status == .limited else { return }
        PHPhotoLibrary.shared().register(self)
        registeredPhotos = true
    }

    // MARK: Settings

    var automatic: Bool { record.automatic }

    func setAutomatic(_ on: Bool) {
        record.automatic = on
        if let directory {
            PhoneBackupRecordStore.log("automatic", directory: directory, fields: ["on": on])
        }
        save()
        publish()
        if on { schedule(reason: "automatic turned on", delay: 0) }
    }

    /// "Back up now": one pass even when automatic backup is off.
    func backUpNow() {
        manualRequested = true
        retryBackoff.removeAll()
        schedule(reason: "back up now", delay: 0)
    }

    // MARK: Scheduling

    func schedule(reason: String, delay: TimeInterval) {
        // A pass runs inside this task, so a new request while it runs waits for it
        // instead of cancelling the upload in flight.
        if running {
            rerun = true
            return
        }
        debounce?.cancel()
        debounce = Task { @MainActor in
            if delay > 0 { try? await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000)) }
            guard !Task.isCancelled else { return }
            await self.run(reason: reason)
        }
    }

    private func submitBackgroundTask() {
        let request = BGProcessingTaskRequest(identifier: Self.backgroundTaskID)
        request.requiresNetworkConnectivity = true
        request.requiresExternalPower = false
        try? BGTaskScheduler.shared.submit(request)
    }

    private func handleBackground(_ task: BGTask) {
        submitBackgroundTask()
        let work = Task { @MainActor in
            await self.run(reason: "background")
            task.setTaskCompleted(success: true)
        }
        task.expirationHandler = {
            work.cancel()
        }
    }

    // MARK: One pass

    private struct Candidate {
        var photoID: String
        var localID: String
        var sha: String
        var modifiedMs: Int64
    }

    private func run(reason: String) async {
        registerPhotoObserverIfAllowed()
        guard let directory else { return }
        if running {
            rerun = true
            return
        }
        let manual = manualRequested
        guard record.automatic || manual else {
            manualRequested = false
            return
        }
        guard let model, let paired = model.pairedDevice else {
            // Not paired yet: keep a "Back up now" request for when pairing is done.
            return
        }
        if PhoneBackupRules.manualRequestConsumed(paired: true) { manualRequested = false }
        running = true
        defer {
            running = false
            if rerun {
                rerun = false
                schedule(reason: "again", delay: 2)
            }
        }
        record.lastRunMs = nowMs()
        PhoneBackupRecordStore.log("pass-start", directory: directory, fields: ["reason": reason, "manual": manual])

        // Roles: only a Source sends, and only to an Archive.
        let own = PhoneBackupRules.sourceRole(directory: directory, ownDeviceID: paired.deviceID)
        if own == false {
            stopAll(problem: "This iPhone is not a Source in Devices & Roles, so it does not send photos.")
            return
        }
        if !manual && pathKnown && !wifiUp {
            markWaiting("Waiting for Wi-Fi.")
            PhoneBackupRecordStore.log("waiting-wifi", directory: directory)
            return
        }

        let prints = PhoneBackupStore.loadFingerprints(directory: directory)
        let ledger = PhoneBackupStore.loadLedger(directory: directory)
        var candidates: [Candidate] = []
        for (photoID, print) in prints {
            guard print.originalOnPhone, let sha = print.sha256?.lowercased(), sha.count == 64 else { continue }
            if ledger.present.contains(sha), !record.incompleteCompanions.contains(photoID) { continue }
            guard let localID = PhoneAssetInfo.localID(fromPhotoID: photoID) else { continue }
            if PhoneBackupRules.retryDeferred(
                nextAttemptMs: retryBackoff[photoID]?.nextAttemptMs,
                nowMs: nowMs(),
                manual: manual
            ) {
                continue
            }
            candidates.append(Candidate(photoID: photoID, localID: localID, sha: sha, modifiedMs: print.modifiedMs))
        }
        candidates.sort { $0.modifiedMs > $1.modifiedMs }
        if candidates.isEmpty {
            if record.problem != nil { record.problem = nil }
            save()
            publish()
            PhoneBackupRecordStore.log("pass-nothing-waiting", directory: directory)
            return
        }

        // Ask the archive which of these it already holds.
        let asked = await check(base: paired.baseURL, token: paired.token, hashes: candidates.map(\.sha))
        switch asked {
        case let .failed(reason, stopsAll):
            if stopsAll {
                stopAll(problem: reason, candidates: candidates)
            }
            return
        case .cancelled:
            PhoneBackupRecordStore.log("pass-cancelled", directory: directory)
            rerun = true
            return
        case let .present(held):
            // A Live Photo whose still is stored but whose movie or .AAE is not
            // stays a candidate, so the missing companion is sent again.
            for item in candidates where held.contains(item.sha) && !record.incompleteCompanions.contains(item.photoID) {
                // A photo whose companion the archive rejected for good keeps
                // its failed state visible instead of being shown as backed up.
                // Any other failed photo the archive holds, such as a
                // single-file photo whose reply was lost, is shown as backed up.
                if !PhoneBackupRules.heldPhotoShowsBackedUp(
                    photoID: item.photoID,
                    permanentCompanionFailures: record.permanentCompanionFailures
                ) {
                    continue
                }
                record.items[item.photoID] = .backedUp
            }
            candidates.removeAll { held.contains($0.sha) && !record.incompleteCompanions.contains($0.photoID) }
        }
        for item in candidates { record.items[item.photoID] = .queued(nil) }
        record.problem = nil
        save()
        publish()

        let scratch = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-backup", isDirectory: true)
        try? FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        var sent = 0
        var failed = 0
        for item in candidates {
            if Task.isCancelled { break }
            record.items[item.photoID] = .backingUp
            publish()
            let fetched = PHAsset.fetchAssets(withLocalIdentifiers: [item.localID], options: nil)
            guard let asset = fetched.firstObject else {
                record.items[item.photoID] = .failed("This photo is no longer in the Photos library.")
                failed += 1
                continue
            }
            let exported = await Self.export(asset, scratch: scratch)
            if exported.isEmpty {
                record.items[item.photoID] = .failed("The original could not be read from Photos.")
                failed += 1
                save()
                publish()
                continue
            }
            var itemFailure: String?
            var stopReason: String?
            var cancelled = false
            var storedCount = 0
            var permanentCompanionFailure = false
            var lastFailure: UploadOutcome?
            if exported.count > 1 {
                // Remember a Live Photo or edited photo until every companion is stored.
                record.incompleteCompanions.insert(item.photoID)
                save()
            }
            for file in exported {
                let outcome = await upload(base: paired.baseURL, token: paired.token, filename: file.filename, sha: file.sha, file: file.url, capturedAt: asset.creationDate)
                switch outcome {
                case let .stored(serverSha):
                    if serverSha.lowercased() != file.sha.lowercased() {
                        itemFailure = "The archive returned a different fingerprint, so the copy was not accepted."
                    } else {
                        storedCount += 1
                    }
                case .cancelled:
                    cancelled = true
                case let .failed(reason, stopsAll, code):
                    itemFailure = reason
                    lastFailure = .failed(reason: reason, stopsAll: stopsAll, code: code)
                    if stopsAll { stopReason = reason }
                    if PhoneBackupRules.companionFailureIsPermanent(code: code, stopsAll: stopsAll) {
                        permanentCompanionFailure = true
                    }
                }
                if itemFailure != nil { break }
            }
            // Every exported original leaves the temporary folder, including the
            // ones not sent because an earlier upload failed or was cancelled.
            for file in exported {
                try? FileManager.default.removeItem(at: file.url)
            }
            if case let .failed(_, stopsAll, code)? = lastFailure,
               !stopsAll, PhoneBackupRules.uploadFailureIsRepeatable4xx(code: code) {
                let failures = (retryBackoff[item.photoID]?.failures ?? 0) + 1
                let delay = PhoneBackupRules.retryDelaySeconds(failures: failures)
                retryBackoff[item.photoID] = (failures, nowMs() + Int64(delay * 1000))
            }
            if storedCount == exported.count {
                retryBackoff[item.photoID] = nil
                record.incompleteCompanions.remove(item.photoID)
                record.permanentCompanionFailures.remove(item.photoID)
            } else if permanentCompanionFailure {
                // The archive rejected a file of this photo for good (a name
                // collision or a bad request), so later passes do not export
                // and upload it again. The item keeps its .failed(reason)
                // state so the person still sees it.
                record.incompleteCompanions.remove(item.photoID)
                if exported.count > 1 {
                    record.permanentCompanionFailures.insert(item.photoID)
                }
            }
            if cancelled {
                record.items[item.photoID] = .queued(nil)
                save()
                publish()
                rerun = true
                break
            }
            if let itemFailure {
                record.items[item.photoID] = .failed(itemFailure)
                failed += 1
                PhoneBackupRecordStore.log("item-failed", directory: directory, fields: ["sha256": item.sha, "reason": itemFailure])
            } else {
                record.items[item.photoID] = .backedUp
                record.lastSuccessMs = nowMs()
                sent += 1
                PhoneBackupRecordStore.log("item-backed-up", directory: directory, fields: ["sha256": item.sha])
            }
            save()
            publish()
            if let stopReason {
                record.problem = stopReason
                for other in candidates where PhoneBackupRules.isQueued(record.items[other.photoID]) {
                    record.items[other.photoID] = .failed(stopReason)
                }
                save()
                publish()
                break
            }
        }
        PhoneBackupRecordStore.log("pass-end", directory: directory, fields: ["sent": sent, "failed": failed, "waiting": candidates.count])
        NotificationCenter.default.post(name: Self.changed, object: nil)
    }

    private func stopAll(problem: String, candidates: [Candidate] = []) {
        record.problem = problem
        for item in candidates { record.items[item.photoID] = .failed(problem) }
        if let directory {
            PhoneBackupRecordStore.log("pass-stopped", directory: directory, fields: ["reason": problem])
        }
        save()
        publish()
    }

    private func markWaiting(_ note: String) {
        var changed = false
        for (id, state) in record.items {
            if case .queued = state { record.items[id] = .queued(note); changed = true }
        }
        if changed { save(); publish() }
    }

    private func save() {
        guard let directory else { return }
        try? PhoneBackupRecordStore.save(record, directory: directory)
    }

    private func publish() {
        model?.backup.setPhoneBackup(record)
    }

    private func nowMs() -> Int64 { Int64(Date().timeIntervalSince1970 * 1000) }

    // MARK: Network

    enum CheckOutcome {
        case present(Set<String>)
        case cancelled
        case failed(reason: String, stopsAll: Bool)
    }

    enum UploadOutcome {
        case stored(String)
        case cancelled
        case failed(reason: String, stopsAll: Bool, code: Int)
    }

    private func check(base: String, token: String, hashes: [String]) async -> CheckOutcome {
        guard let url = Self.endpoint(base, "/v1/originals/check") else { return .failed(reason: "The paired Mac's address is not valid.", stopsAll: true) }
        var held = Set<String>()
        for start in stride(from: 0, to: hashes.count, by: 500) {
            let slice = Array(hashes[start..<min(start + 500, hashes.count)])
            var request = URLRequest(url: url)
            request.httpMethod = "POST"
            request.timeoutInterval = 20
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = try? JSONSerialization.data(withJSONObject: ["sha256": slice])
            do {
                let (data, response) = try await URLSession.shared.data(for: request)
                let code = (response as? HTTPURLResponse)?.statusCode ?? 0
                if code == 200, let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                   let rows = object["present"] as? [String] {
                    held.formUnion(rows.map { $0.lowercased() })
                    continue
                }
                return .failed(reason: Self.reason(code: code, data: data), stopsAll: true)
            } catch {
                if Self.isCancellation(error) { return .cancelled }
                return .failed(reason: "\(Self.hostName()) could not be reached: \(error.localizedDescription)", stopsAll: true)
            }
        }
        return .present(held)
    }

    private func upload(base: String, token: String, filename: String, sha: String, file: URL, capturedAt: Date?) async -> UploadOutcome {
        guard let url = Self.endpoint(base, "/v1/originals") else { return .failed(reason: "The paired Mac's address is not valid.", stopsAll: true, code: 0) }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 600
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue(sha, forHTTPHeaderField: "X-Albumen-Sha256")
        request.setValue(filename, forHTTPHeaderField: "X-Albumen-Filename")
        // The photo library creation date lets the archive file a photo with no EXIF or QuickTime date by its day.
        if let captured = PhoneCaptureTime.headerValue(for: capturedAt) {
            request.setValue(captured, forHTTPHeaderField: PhoneCaptureTime.headerField)
        }
        do {
            let (data, response) = try await URLSession.shared.upload(for: request, fromFile: file)
            let code = (response as? HTTPURLResponse)?.statusCode ?? 0
            if code == 200 || code == 201,
               let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
               let server = object["sha256"] as? String {
                return .stored(server)
            }
            let server = ((try? JSONSerialization.jsonObject(with: data)) as? [String: Any])?["error"] as? String
            let stops = PhoneBackupRules.uploadStopsAll(code: code, serverError: server)
            return .failed(reason: Self.reason(code: code, data: data), stopsAll: stops, code: code)
        } catch {
            if Self.isCancellation(error) { return .cancelled }
                return .failed(reason: "\(Self.hostName()) could not be reached: \(error.localizedDescription)", stopsAll: true, code: 0)
        }
    }

    static func reason(code: Int, data: Data) -> String {
        let server = ((try? JSONSerialization.jsonObject(with: data)) as? [String: Any])?["error"] as? String
        switch code {
        case 401: return "\(hostName()) did not accept this iPhone's pairing. Pair again."
        case 403: return server ?? "\(hostName()) refused the backup."
        case 409:
            if let server, server.hasPrefix("Choose an archive") { return server + "." }
            return server ?? "The archive refused this file."
        case 422: return server ?? "The upload did not match its fingerprint."
        default:
            if let server, !server.isEmpty { return "\(hostName()) answered \(code): \(server)" }
            return "\(hostName()) answered \(code)."
        }
    }

    // MARK: Photos

    nonisolated static func isCancellation(_ error: Error) -> Bool {
        if error is CancellationError { return true }
        let ns = error as NSError
        return ns.domain == NSURLErrorDomain && ns.code == NSURLErrorCancelled
    }

    /// The paired library computer's display name, or a neutral phrase.
    static func hostName() -> String {
        ConnectionCopy.host(LibraryHostName.paired())
    }

    nonisolated private static func export(_ asset: PHAsset, scratch: URL) async -> [(filename: String, sha: String, url: URL)] {
        let resources = PHAssetResource.assetResources(for: asset)
        var wanted: [(PHAssetResource, String)] = []
        let still = resources.first { $0.type == .photo }
            ?? resources.first { $0.type == .fullSizePhoto }
            ?? resources.first { $0.type == .video }
            ?? resources.first { $0.type == .fullSizeVideo }
        if let still { wanted.append((still, still.originalFilename)) }
        if asset.mediaSubtypes.contains(.photoLive),
           let paired = resources.first(where: { $0.type == .pairedVideo }) ?? resources.first(where: { $0.type == .fullSizePairedVideo }) {
            wanted.append((paired, paired.originalFilename))
        }
        if let adjustment = resources.first(where: { $0.type == .adjustmentData }), let still {
            let name = still.originalFilename.lowercased().hasSuffix(".aae") ? still.originalFilename : still.originalFilename + ".AAE"
            wanted.append((adjustment, name))
        }
        var exported: [(filename: String, sha: String, url: URL)] = []
        for (resource, filename) in wanted {
            let url = scratch.appendingPathComponent(UUID().uuidString, isDirectory: false)
            let options = PHAssetResourceRequestOptions()
            options.isNetworkAccessAllowed = true
            let wrote: Bool = await withCheckedContinuation { continuation in
                PHAssetResourceManager.default().writeData(for: resource, toFile: url, options: options) { error in
                    continuation.resume(returning: error == nil)
                }
            }
            guard wrote, let sha = sha256(url) else {
                try? FileManager.default.removeItem(at: url)
                // Earlier resources of this asset were already written; remove them too.
                for file in exported {
                    try? FileManager.default.removeItem(at: file.url)
                }
                return []
            }
            exported.append((filename, sha, url))
        }
        return exported
    }

    nonisolated private static func sha256(_ url: URL) -> String? {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return nil }
        defer { try? handle.close() }
        var hasher = SHA256()
        while true {
            let chunk = (try? handle.read(upToCount: 1024 * 1024)) ?? Data()
            if chunk.isEmpty { break }
            hasher.update(data: chunk)
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }

    nonisolated private static func endpoint(_ base: String, _ path: String) -> URL? {
        var root = base.trimmingCharacters(in: .whitespacesAndNewlines)
        while root.hasSuffix("/") { root.removeLast() }
        return URL(string: root + path)
    }
}

final class AlbumenPhoneAppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        PhoneBackupRunner.registerBackgroundTask()
        return true
    }
}
