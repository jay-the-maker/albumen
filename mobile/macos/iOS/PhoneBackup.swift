// SPDX-License-Identifier: Apache-2.0

import BackgroundTasks
import CryptoKit
import Foundation
import Network
import Photos
import UIKit

/// Background URLSession bridge for phone original uploads.
///
/// Transfers run through a named background session so iOS keeps uploading
/// large videos after the app moves to the background or suspends, and wakes
/// the app when each file completes.
final class PhoneBackupUploadSession: NSObject, URLSessionDelegate, URLSessionTaskDelegate, URLSessionDataDelegate, @unchecked Sendable {
    static let sessionIdentifier = "photos.albumen.browse.backup.upload"

    private let lock = NSLock()
    private var session: URLSession!
    private var buffers: [Int: Data] = [:]
    private var continuations: [String: CheckedContinuation<PhoneBackupRunner.UploadOutcome, Never>] = [:]
    private var backgroundCompletionHandler: (() -> Void)?
    private var detachedCompletion: ((String, PhoneBackupRunner.UploadOutcome) -> Void)?

    override init() {
        super.init()
        let config = URLSessionConfiguration.background(withIdentifier: Self.sessionIdentifier)
        config.isDiscretionary = false
        config.sessionSendsLaunchEvents = true
        config.allowsCellularAccess = true
        config.allowsExpensiveNetworkAccess = true
        config.timeoutIntervalForRequest = 600
        config.timeoutIntervalForResource = 3600
        session = URLSession(configuration: config, delegate: self, delegateQueue: nil)
    }

    func setDetachedCompletionHandler(_ handler: @escaping (String, PhoneBackupRunner.UploadOutcome) -> Void) {
        lock.lock()
        detachedCompletion = handler
        lock.unlock()
    }

    func setBackgroundCompletionHandler(_ handler: @escaping () -> Void) {
        lock.lock()
        backgroundCompletionHandler = handler
        lock.unlock()
    }

    func activeTaskIDs() async -> Set<String> {
        let tasks = await session.allTasks
        var ids = Set<String>()
        for task in tasks where task.state == .running || task.state == .suspended {
            if let id = task.taskDescription, !id.isEmpty {
                ids.insert(id)
            }
        }
        return ids
    }

    func upload(request: URLRequest, fileURL: URL, taskID: String) async -> PhoneBackupRunner.UploadOutcome {
        await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                lock.lock()
                if Task.isCancelled {
                    lock.unlock()
                    continuation.resume(returning: .cancelled)
                    return
                }
                continuations[taskID] = continuation
                lock.unlock()
                let task = session.uploadTask(with: request, fromFile: fileURL)
                task.taskDescription = taskID
                task.resume()
            }
        } onCancel: {
            // Do not cancel the underlying background URLSessionUploadTask:
            // let nsurlsessiond finish sending the file and deliver the result
            // to the detached completion handler.
            lock.lock()
            let pending = continuations.removeValue(forKey: taskID)
            lock.unlock()
            pending?.resume(returning: .detachedInBackground)
        }
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        lock.lock()
        buffers[dataTask.taskIdentifier, default: Data()].append(data)
        lock.unlock()
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        let taskID = task.taskDescription ?? ""
        lock.lock()
        let data = buffers.removeValue(forKey: task.taskIdentifier) ?? Data()
        let continuation = continuations.removeValue(forKey: taskID)
        let detached = detachedCompletion
        lock.unlock()

        let outcome: PhoneBackupRunner.UploadOutcome
        if let error {
            if PhoneBackupRunner.isCancellation(error) {
                outcome = .cancelled
            } else {
                outcome = .failed(
                    reason: "\(PhoneBackupRunner.hostName()) could not be reached: \(error.localizedDescription)",
                    stopsAll: true,
                    code: 0
                )
            }
        } else {
            let code = (task.response as? HTTPURLResponse)?.statusCode ?? 0
            if code == 200 || code == 201,
               let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
               let server = object["sha256"] as? String {
                outcome = .stored(server)
            } else {
                let server = ((try? JSONSerialization.jsonObject(with: data)) as? [String: Any])?["error"] as? String
                let stops = PhoneBackupRules.uploadStopsAll(code: code, serverError: server)
                outcome = .failed(reason: PhoneBackupRunner.reason(code: code, data: data), stopsAll: stops, code: code)
            }
        }

        if let continuation {
            continuation.resume(returning: outcome)
        } else if !taskID.isEmpty {
            detached?(taskID, outcome)
        }
    }

    func urlSessionDidFinishEvents(forBackgroundURLSession session: URLSession) {
        lock.lock()
        let done = backgroundCompletionHandler
        backgroundCompletionHandler = nil
        lock.unlock()
        if let done {
            DispatchQueue.main.async { done() }
        }
    }
}

/// Sends this iPhone's originals to the paired archive.
///
/// Automatic backup runs at launch, whenever the Photos library changes,
/// whenever the app becomes active, periodically while queued items remain on
/// Wi-Fi, and through a background processing task. Original uploads use a
/// background URLSession so large videos finish even when iOS suspends the
/// app. Every copy goes to the archive's own receive path and counts only when
/// the archive returns the same SHA-256.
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
    private var retryTimer: Task<Void, Never>?
    private var registeredPhotos = false
    private let uploadSession = PhoneBackupUploadSession()
    /// Photos waiting out per-item exponential backoff: failure count and the
    /// earliest time to send them again (milliseconds since 1970).
    private var retryBackoff: [String: (failures: Int, nextAttemptMs: Int64)] = [:]

    override init() {
        super.init()
        if let root = try? AlbumenDataFolder.root() {
            directory = root
            record = PhoneBackupRecordStore.load(directory: root)
        }
        uploadSession.setDetachedCompletionHandler { [weak self] taskID, outcome in
            Task { @MainActor in
                self?.handleDetachedUploadCompletion(taskID: taskID, outcome: outcome)
            }
        }
    }

    // MARK: Lifecycle

    /// Called once, before launch finishes, so iOS knows the background task.
    nonisolated static func registerBackgroundTask() {
        BGTaskScheduler.shared.register(forTaskWithIdentifier: backgroundTaskID, using: nil) { task in
            Task { @MainActor in
                PhoneBackupRunner.shared.handleBackground(task)
            }
        }
    }

    func handleBackgroundSessionEvents(identifier: String, completionHandler: @escaping () -> Void) {
        guard identifier == PhoneBackupUploadSession.sessionIdentifier else {
            completionHandler()
            return
        }
        uploadSession.setBackgroundCompletionHandler(completionHandler)
    }

    func attach(model: LibraryModel) {
        self.model = model
        if directory == nil, let root = try? AlbumenDataFolder.root() {
            directory = root
            record = PhoneBackupRecordStore.load(directory: root)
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
                if changed, !up {
                    self.retryTimer?.cancel()
                    self.retryTimer = nil
                    self.markWaiting("Waiting for Wi-Fi.")
                }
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
        Task { @MainActor in
            await self.reconcileInflightAndCleanScratch()
            self.schedule(reason: "launch", delay: 2)
        }
    }

    private func scratchDirectory() -> URL {
        FileManager.default.temporaryDirectory.appendingPathComponent("albumen-backup", isDirectory: true)
    }

    private func reconcileInflightAndCleanScratch() async {
        guard let directory else { return }
        let activeIDs = await uploadSession.activeTaskIDs()
        let inflight = PhoneBackupInflightStore.load(directory: directory)
        var kept: [PhoneBackupInflightUpload] = []
        var activePhotoIDs = Set<String>()
        var activeFilePaths = Set<String>()
        for entry in inflight {
            if activeIDs.contains(entry.taskID) {
                kept.append(entry)
                activePhotoIDs.insert(entry.photoID)
                activeFilePaths.insert(entry.filePath)
            }
        }
        if kept.count != inflight.count {
            try? PhoneBackupInflightStore.save(kept, directory: directory)
        }
        // Restore "backing up" for active background uploads and reset stale ones.
        var recordChanged = false
        for id in activePhotoIDs where record.items[id] != .backingUp {
            record.items[id] = .backingUp
            recordChanged = true
        }
        for (id, state) in record.items where state == .backingUp && !activePhotoIDs.contains(id) {
            record.items[id] = .queued(nil)
            recordChanged = true
        }
        if recordChanged {
            save()
            publish()
        }
        let removed = PhoneBackupRules.cleanOrphanedExports(in: scratchDirectory(), keeping: activeFilePaths)
        if removed > 0 {
            PhoneBackupRecordStore.log("cleaned-orphans", directory: directory, fields: ["removed": removed])
        }
    }

    private func handleDetachedUploadCompletion(taskID: String, outcome: UploadOutcome) {
        guard let directory,
              let entry = PhoneBackupInflightStore.remove(taskID: taskID, directory: directory)
        else { return }
        try? FileManager.default.removeItem(atPath: entry.filePath)
        switch outcome {
        case let .stored(serverSha):
            if serverSha.lowercased() == entry.sha.lowercased() {
                retryBackoff[entry.photoID] = nil
                if entry.companionCount <= 1 {
                    record.incompleteCompanions.remove(entry.photoID)
                    record.permanentCompanionFailures.remove(entry.photoID)
                    record.items[entry.photoID] = .backedUp
                    record.lastSuccessMs = nowMs()
                    PhoneBackupRecordStore.log("item-backed-up", directory: directory, fields: ["sha256": entry.sha, "detached": true])
                } else {
                    record.items[entry.photoID] = .queued(nil)
                }
            } else {
                record.items[entry.photoID] = .failed("The archive returned a different fingerprint, so the copy was not accepted.")
                PhoneBackupRecordStore.log("item-failed", directory: directory, fields: ["sha256": entry.sha, "reason": "fingerprint mismatch", "detached": true])
            }
        case .cancelled, .detachedInBackground:
            record.items[entry.photoID] = .queued(nil)
        case let .failed(reason, stopsAll, code):
            if code == 0 {
                let failures = (retryBackoff[entry.photoID]?.failures ?? 0) + 1
                let delay = PhoneBackupRules.transientRetryDelaySeconds(failures: failures)
                retryBackoff[entry.photoID] = (failures, nowMs() + Int64(delay * 1000))
                record.items[entry.photoID] = .queued(PhoneBackupRules.retryingNote(delaySeconds: delay))
                PhoneBackupRecordStore.log("item-retry-deferred", directory: directory, fields: ["sha256": entry.sha, "delay_s": Int(delay), "reason": reason, "detached": true])
            } else {
                if !stopsAll, PhoneBackupRules.uploadFailureIsRepeatable4xx(code: code) {
                    let failures = (retryBackoff[entry.photoID]?.failures ?? 0) + 1
                    let delay = PhoneBackupRules.retryDelaySeconds(failures: failures)
                    retryBackoff[entry.photoID] = (failures, nowMs() + Int64(delay * 1000))
                }
                if PhoneBackupRules.companionFailureIsPermanent(code: code, stopsAll: stopsAll) {
                    record.incompleteCompanions.remove(entry.photoID)
                    if entry.companionCount > 1 {
                        record.permanentCompanionFailures.insert(entry.photoID)
                    }
                }
                record.items[entry.photoID] = .failed(reason)
                PhoneBackupRecordStore.log("item-failed", directory: directory, fields: ["sha256": entry.sha, "reason": reason, "detached": true])
            }
        }
        save()
        publish()
        NotificationCenter.default.post(name: Self.changed, object: nil)
        schedule(reason: "background-upload-finished", delay: 1)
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
        if !on {
            retryTimer?.cancel()
            retryTimer = nil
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

    private func scheduleWifiRetryIfNeeded() {
        retryTimer?.cancel()
        retryTimer = nil
        guard record.automatic else { return }
        if pathKnown && !wifiUp { return }
        let now = nowMs()
        let hasPending = record.items.values.contains { state in
            PhoneBackupRules.isQueued(state)
        }
        let earliestBackoff = retryBackoff.values.map { $0.nextAttemptMs }.min()
        guard let delay = PhoneBackupRules.nextRetryDelaySeconds(
            hasPendingItems: hasPending,
            earliestBackoffMs: earliestBackoff,
            nowMs: now
        ) else {
            return
        }
        retryTimer = Task { @MainActor in
            try? await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000))
            guard !Task.isCancelled else { return }
            guard self.record.automatic, !self.pathKnown || self.wifiUp else { return }
            self.schedule(reason: "wifi-retry", delay: 0)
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
            } else {
                scheduleWifiRetryIfNeeded()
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

        let activeInflightPhotoIDs = Set(PhoneBackupInflightStore.load(directory: directory).map { $0.photoID })
        let prints = PhoneBackupStore.loadFingerprints(directory: directory)
        let ledger = PhoneBackupStore.loadLedger(directory: directory)
        var rawCandidates: [PhoneBackupCandidate] = []
        let now = nowMs()
        for (photoID, print) in prints {
            guard print.originalOnPhone, let sha = print.sha256?.lowercased(), sha.count == 64 else { continue }
            if ledger.present.contains(sha), !record.incompleteCompanions.contains(photoID) { continue }
            if activeInflightPhotoIDs.contains(photoID) { continue }
            guard let localID = PhoneAssetInfo.localID(fromPhotoID: photoID) else { continue }
            if PhoneBackupRules.retryDeferred(
                nextAttemptMs: retryBackoff[photoID]?.nextAttemptMs,
                nowMs: now,
                manual: manual
            ) {
                continue
            }
            rawCandidates.append(
                PhoneBackupCandidate(
                    photoID: photoID,
                    localID: localID,
                    sha: sha,
                    bytes: print.bytes,
                    modifiedMs: print.modifiedMs
                )
            )
        }
        var candidates = PhoneBackupRules.orderCandidates(rawCandidates)
        if candidates.isEmpty {
            if record.problem != nil { record.problem = nil }
            save()
            publish()
            PhoneBackupRecordStore.log("pass-nothing-waiting", directory: directory)
            return
        }

        // Ask the archive which of these it already holds.
        let asked = await check(base: paired.baseURL, token: paired.token, hashes: candidates.map { $0.sha })
        switch asked {
        case let .failed(reason, stopsAll):
            if stopsAll {
                stopAll(problem: reason, candidates: candidates)
            } else {
                for item in candidates {
                    record.items[item.photoID] = .queued("Waiting to reconnect to \(Self.hostName()).")
                }
                save()
                publish()
                PhoneBackupRecordStore.log("pass-check-deferred", directory: directory, fields: ["reason": reason])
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

        let scratch = scratchDirectory()
        try? FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        var sent = 0
        var failed = 0
        var consecutiveTransportFailures = 0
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
            var detached = false
            var detachedFileURL: URL?
            var storedCount = 0
            var permanentCompanionFailure = false
            var lastFailure: UploadOutcome?
            if exported.count > 1 {
                // Remember a Live Photo or edited photo until every companion is stored.
                record.incompleteCompanions.insert(item.photoID)
                save()
            }
            for file in exported {
                let taskID = UUID().uuidString
                PhoneBackupInflightStore.upsert(
                    PhoneBackupInflightUpload(
                        taskID: taskID,
                        photoID: item.photoID,
                        sha: file.sha,
                        filename: file.filename,
                        filePath: file.url.path,
                        companionCount: exported.count
                    ),
                    directory: directory
                )
                let outcome = await upload(
                    base: paired.baseURL,
                    token: paired.token,
                    filename: file.filename,
                    sha: file.sha,
                    file: file.url,
                    capturedAt: asset.creationDate,
                    manual: manual,
                    taskID: taskID
                )
                if case .detachedInBackground = outcome {
                    detached = true
                    detachedFileURL = file.url
                    break
                }
                PhoneBackupInflightStore.remove(taskID: taskID, directory: directory)
                switch outcome {
                case let .stored(serverSha):
                    if serverSha.lowercased() != file.sha.lowercased() {
                        itemFailure = "The archive returned a different fingerprint, so the copy was not accepted."
                    } else {
                        storedCount += 1
                    }
                case .cancelled:
                    cancelled = true
                case .detachedInBackground:
                    detached = true
                    detachedFileURL = file.url
                case let .failed(reason, stopsAll, code):
                    itemFailure = reason
                    lastFailure = .failed(reason: reason, stopsAll: stopsAll, code: code)
                    if stopsAll && code != 0 { stopReason = reason }
                    if PhoneBackupRules.companionFailureIsPermanent(code: code, stopsAll: stopsAll) {
                        permanentCompanionFailure = true
                    }
                }
                if itemFailure != nil || cancelled || detached { break }
            }
            // Every exported original leaves the temporary folder, including the
            // ones not sent because an earlier upload failed or was cancelled.
            for file in exported {
                if detached, file.url == detachedFileURL { continue }
                try? FileManager.default.removeItem(at: file.url)
            }
            if detached {
                record.items[item.photoID] = .backingUp
                save()
                publish()
                PhoneBackupRecordStore.log("item-detached-background", directory: directory, fields: ["sha256": item.sha])
                break
            }
            if case let .failed(_, stopsAll, code)? = lastFailure {
                if code == 0 {
                    consecutiveTransportFailures += 1
                    let failures = (retryBackoff[item.photoID]?.failures ?? 0) + 1
                    let delay = PhoneBackupRules.transientRetryDelaySeconds(failures: failures)
                    retryBackoff[item.photoID] = (failures, nowMs() + Int64(delay * 1000))
                } else {
                    consecutiveTransportFailures = 0
                    if !stopsAll, PhoneBackupRules.uploadFailureIsRepeatable4xx(code: code) {
                        let failures = (retryBackoff[item.photoID]?.failures ?? 0) + 1
                        let delay = PhoneBackupRules.retryDelaySeconds(failures: failures)
                        retryBackoff[item.photoID] = (failures, nowMs() + Int64(delay * 1000))
                    } else if !stopsAll, code >= 500 {
                        let failures = (retryBackoff[item.photoID]?.failures ?? 0) + 1
                        let delay = PhoneBackupRules.transientRetryDelaySeconds(failures: failures)
                        retryBackoff[item.photoID] = (failures, nowMs() + Int64(delay * 1000))
                    }
                }
            }
            if storedCount == exported.count {
                consecutiveTransportFailures = 0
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
                if case let .failed(_, _, code)? = lastFailure, code == 0 {
                    let delay = retryBackoff[item.photoID].map {
                        max(1, TimeInterval($0.nextAttemptMs - nowMs()) / 1000.0)
                    } ?? PhoneBackupRules.transientRetryDelaySeconds(failures: 1)
                    record.items[item.photoID] = .queued(PhoneBackupRules.retryingNote(delaySeconds: delay))
                    failed += 1
                    PhoneBackupRecordStore.log("item-retry-deferred", directory: directory, fields: ["sha256": item.sha, "delay_s": Int(delay), "reason": itemFailure])
                } else {
                    record.items[item.photoID] = .failed(itemFailure)
                    failed += 1
                    PhoneBackupRecordStore.log("item-failed", directory: directory, fields: ["sha256": item.sha, "reason": itemFailure])
                }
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
            if case let .failed(_, stopsAll, code)? = lastFailure,
               !PhoneBackupRules.shouldContinuePassAfterFailure(
                   code: code,
                   stopsAll: stopsAll,
                   consecutiveTransportFailures: consecutiveTransportFailures
               ) {
                for other in candidates where PhoneBackupRules.isQueued(record.items[other.photoID]) {
                    if case let .queued(note) = record.items[other.photoID], let note, note.hasPrefix("Retrying") {
                        continue
                    }
                    record.items[other.photoID] = .queued("Waiting to reconnect to \(Self.hostName()).")
                }
                save()
                publish()
                PhoneBackupRecordStore.log("pass-paused-unreachable", directory: directory, fields: ["consecutive": consecutiveTransportFailures])
                break
            }
        }
        if record.items.values.contains(where: { PhoneBackupRules.isQueued($0) }) {
            submitBackgroundTask()
        }
        PhoneBackupRecordStore.log("pass-end", directory: directory, fields: ["sent": sent, "failed": failed, "waiting": candidates.count])
        NotificationCenter.default.post(name: Self.changed, object: nil)
    }

    private func stopAll(problem: String, candidates: [PhoneBackupCandidate] = []) {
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

    enum UploadOutcome: Sendable {
        case stored(String)
        case cancelled
        case detachedInBackground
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
                let stops = PhoneBackupRules.uploadStopsAll(code: code, serverError: nil)
                return .failed(reason: Self.reason(code: code, data: data), stopsAll: stops)
            } catch {
                if Self.isCancellation(error) { return .cancelled }
                return .failed(reason: "\(Self.hostName()) could not be reached: \(error.localizedDescription)", stopsAll: false)
            }
        }
        return .present(held)
    }

    private func upload(
        base: String,
        token: String,
        filename: String,
        sha: String,
        file: URL,
        capturedAt: Date?,
        manual: Bool,
        taskID: String
    ) async -> UploadOutcome {
        guard let url = Self.endpoint(base, "/v1/originals") else {
            return .failed(reason: "The paired Mac's address is not valid.", stopsAll: true, code: 0)
        }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 600
        request.allowsCellularAccess = manual
        request.allowsExpensiveNetworkAccess = manual
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue(sha, forHTTPHeaderField: "X-Albumen-Sha256")
        request.setValue(filename, forHTTPHeaderField: "X-Albumen-Filename")
        // The photo library creation date lets the archive file a photo with no EXIF or QuickTime date by its day.
        if let captured = PhoneCaptureTime.headerValue(for: capturedAt) {
            request.setValue(captured, forHTTPHeaderField: PhoneCaptureTime.headerField)
        }
        return await uploadSession.upload(request: request, fileURL: file, taskID: taskID)
    }

    nonisolated static func reason(code: Int, data: Data) -> String {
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
    nonisolated static func hostName() -> String {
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
        Task { @MainActor in
            _ = PhoneBackupRunner.shared
        }
        return true
    }

    func application(
        _ application: UIApplication,
        handleEventsForBackgroundURLSession identifier: String,
        completionHandler: @escaping () -> Void
    ) {
        Task { @MainActor in
            PhoneBackupRunner.shared.handleBackgroundSessionEvents(
                identifier: identifier,
                completionHandler: completionHandler
            )
        }
    }
}
