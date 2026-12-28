// SPDX-License-Identifier: Apache-2.0

import Foundation
import XCTest
@testable import AlbumenFolder

final class PhoneBackupReliabilityTests: XCTestCase {
    private func source(_ relative: String) throws -> String {
        let here = URL(fileURLWithPath: #filePath)
        let root = here.deletingLastPathComponent().deletingLastPathComponent()
        return try String(contentsOf: root.appendingPathComponent(relative), encoding: .utf8)
    }

    /// A failed or interrupted upload backs off that item and lets the rest of
    /// the queue proceed instead of stalling every item behind it.
    func testPassMovesPastFailedItemAndOrdersSmallFilesAheadOfLargeVideos() throws {
        // One or two transient transport failures do not abort the pass.
        XCTAssertTrue(
            PhoneBackupRules.shouldContinuePassAfterFailure(
                code: 0,
                stopsAll: true,
                consecutiveTransportFailures: 1
            )
        )
        XCTAssertTrue(
            PhoneBackupRules.shouldContinuePassAfterFailure(
                code: 0,
                stopsAll: true,
                consecutiveTransportFailures: 2
            )
        )
        // Three consecutive transport failures indicate the archive is unreachable.
        XCTAssertFalse(
            PhoneBackupRules.shouldContinuePassAfterFailure(
                code: 0,
                stopsAll: true,
                consecutiveTransportFailures: 3
            )
        )
        // Auth/config stops still halt immediately; per-item 4xx/5xx continue.
        XCTAssertFalse(
            PhoneBackupRules.shouldContinuePassAfterFailure(
                code: 401,
                stopsAll: true,
                consecutiveTransportFailures: 0
            )
        )
        XCTAssertTrue(
            PhoneBackupRules.shouldContinuePassAfterFailure(
                code: 500,
                stopsAll: false,
                consecutiveTransportFailures: 0
            )
        )

        // A 2.26 GB video never starves smaller photos and clips behind it;
        // within each size bucket, newest items still go first.
        let hugeVideo = PhoneBackupCandidate(
            photoID: "phone:huge",
            localID: "huge",
            sha: String(repeating: "a", count: 64),
            bytes: 2_260_000_000,
            modifiedMs: 3000
        )
        let olderPhoto = PhoneBackupCandidate(
            photoID: "phone:older-photo",
            localID: "older-photo",
            sha: String(repeating: "b", count: 64),
            bytes: 4_500_000,
            modifiedMs: 1000
        )
        let newerPhoto = PhoneBackupCandidate(
            photoID: "phone:newer-photo",
            localID: "newer-photo",
            sha: String(repeating: "c", count: 64),
            bytes: 6_200_000,
            modifiedMs: 2000
        )
        let mediumClip = PhoneBackupCandidate(
            photoID: "phone:medium-clip",
            localID: "medium-clip",
            sha: String(repeating: "d", count: 64),
            bytes: 120_000_000,
            modifiedMs: 2500
        )
        let ordered = PhoneBackupRules.orderCandidates([hugeVideo, olderPhoto, newerPhoto, mediumClip])
        XCTAssertEqual(
            ordered.map(\.photoID),
            ["phone:newer-photo", "phone:older-photo", "phone:medium-clip", "phone:huge"]
        )

        // Transient exponential backoff grows 30s -> 60s -> 120s and caps at 30m.
        XCTAssertEqual(PhoneBackupRules.transientRetryDelaySeconds(failures: 1), 30)
        XCTAssertEqual(PhoneBackupRules.transientRetryDelaySeconds(failures: 2), 60)
        XCTAssertEqual(PhoneBackupRules.transientRetryDelaySeconds(failures: 3), 120)
        XCTAssertEqual(PhoneBackupRules.transientRetryDelaySeconds(failures: 12), 1800)

        // Background URLSession is wired in PhoneBackup.swift.
        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertTrue(backup.contains("URLSessionConfiguration.background(withIdentifier:"))
        XCTAssertTrue(backup.contains("handleEventsForBackgroundURLSession"))
        XCTAssertTrue(backup.contains("PhoneBackupRules.orderCandidates("))
        XCTAssertTrue(backup.contains("PhoneBackupRules.shouldContinuePassAfterFailure("))
    }

    /// Staying on the same Wi-Fi schedules and fires automatic retries whenever
    /// queued or backed-off items remain.
    func testSameWifiRetryDelaySchedulesForQueuedAndBackedOffItems() throws {
        let now: Int64 = 1_700_000_000_000
        // Nothing pending and no backoff -> no retry timer needed.
        XCTAssertNil(
            PhoneBackupRules.nextRetryDelaySeconds(
                hasPendingItems: false,
                earliestBackoffMs: nil,
                nowMs: now
            )
        )
        // Ready queued items remain -> periodic retry at default interval (60s).
        XCTAssertEqual(
            PhoneBackupRules.nextRetryDelaySeconds(
                hasPendingItems: true,
                earliestBackoffMs: nil,
                nowMs: now
            ),
            60
        )
        // Only a backed-off item remains 45s from now -> wake right when backoff ends.
        XCTAssertEqual(
            PhoneBackupRules.nextRetryDelaySeconds(
                hasPendingItems: false,
                earliestBackoffMs: now + 45_000,
                nowMs: now
            ),
            45
        )
        // Very long backoff is clamped to maxInterval so the timer stays responsive.
        XCTAssertEqual(
            PhoneBackupRules.nextRetryDelaySeconds(
                hasPendingItems: false,
                earliestBackoffMs: now + 3_600_000,
                nowMs: now
            ),
            300
        )
        // Immediate/past backoff is clamped to minInterval (15s) to avoid tight loops.
        XCTAssertEqual(
            PhoneBackupRules.nextRetryDelaySeconds(
                hasPendingItems: false,
                earliestBackoffMs: now - 5_000,
                nowMs: now
            ),
            15
        )

        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertTrue(backup.contains("scheduleWifiRetryIfNeeded()"))
        XCTAssertTrue(backup.contains("reason: \"wifi-retry\""))
        let app = try source("iOS/AlbumenIOSApp.swift")
        XCTAssertTrue(app.contains("scenePhase"))
        XCTAssertTrue(app.contains("PhoneBackupRunner.shared.schedule(reason: \"active\""))
    }

    /// Orphaned temp export files are removed on launch while active background
    /// upload files are strictly preserved.
    func testOrphanedTempExportsCleanedWhileActiveBackgroundUploadsPreserved() throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-orphan-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let scratch = dir.appendingPathComponent("albumen-backup", isDirectory: true)
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)

        let activeFile = scratch.appendingPathComponent("active-upload.mov")
        let orphanOne = scratch.appendingPathComponent("orphan-1.mov")
        let orphanTwo = scratch.appendingPathComponent("orphan-2.heic")
        try Data("active".utf8).write(to: activeFile)
        try Data("orphan1".utf8).write(to: orphanOne)
        try Data("orphan2".utf8).write(to: orphanTwo)

        // Persist inflight metadata and verify round-trip.
        let inflight = PhoneBackupInflightUpload(
            taskID: "task-1",
            photoID: "phone:vid",
            sha: String(repeating: "f", count: 64),
            filename: "IMG_0001.MOV",
            filePath: activeFile.path,
            companionCount: 1
        )
        PhoneBackupInflightStore.upsert(inflight, directory: dir)
        XCTAssertEqual(PhoneBackupInflightStore.load(directory: dir), [inflight])

        let removed = PhoneBackupRules.cleanOrphanedExports(
            in: scratch,
            keeping: Set(PhoneBackupInflightStore.load(directory: dir).map(\.filePath))
        )
        XCTAssertEqual(removed, 2)
        XCTAssertTrue(FileManager.default.fileExists(atPath: activeFile.path), "active background upload file must stay")
        XCTAssertFalse(FileManager.default.fileExists(atPath: orphanOne.path), "orphaned export must be removed")
        XCTAssertFalse(FileManager.default.fileExists(atPath: orphanTwo.path), "orphaned export must be removed")

        let popped = PhoneBackupInflightStore.remove(taskID: "task-1", directory: dir)
        XCTAssertEqual(popped, inflight)
        XCTAssertTrue(PhoneBackupInflightStore.load(directory: dir).isEmpty)
    }

    /// Status copy honestly describes queued, uploading, retrying, and waiting
    /// states instead of always promising "shortly".
    func testHonestBackupStatusCopyForQueuedUploadingAndRetryingStates() throws {
        let queued = PhoneBackupLabel.caption(status: .onlyOnPhone, item: .queued(nil), automatic: true, problem: nil)
        XCTAssertEqual(queued.title, "Queued for backup")
        XCTAssertFalse(queued.detail.localizedCaseInsensitiveContains("shortly"))

        let fresh = PhoneBackupLabel.caption(status: .onlyOnPhone, item: nil, automatic: true, problem: nil)
        XCTAssertEqual(fresh.title, "Queued for backup")
        XCTAssertFalse(fresh.detail.localizedCaseInsensitiveContains("shortly"))

        let retryingNote = PhoneBackupRules.retryingNote(delaySeconds: 60)
        XCTAssertEqual(retryingNote, "Retrying automatically in 1 minute.")
        let retrying = PhoneBackupLabel.caption(status: .onlyOnPhone, item: .queued(retryingNote), automatic: true, problem: nil)
        XCTAssertEqual(retrying.title, "Retrying backup")
        XCTAssertEqual(retrying.detail, "Retrying automatically in 1 minute.")

        let uploading = PhoneBackupLabel.caption(status: .onlyOnPhone, item: .backingUp, automatic: true, problem: nil)
        XCTAssertEqual(uploading.title, "Backing up")
        XCTAssertTrue(uploading.detail.contains("Uploading"))

        // Queued notes survive record persistence round-trip.
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-queued-note-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        var record = PhoneBackupRecord()
        record.items["phone:retrying"] = .queued(retryingNote)
        try PhoneBackupRecordStore.save(record, directory: dir)
        let loaded = PhoneBackupRecordStore.load(directory: dir)
        XCTAssertEqual(loaded.items["phone:retrying"], .queued(retryingNote))
    }

    /// Expired backoff entries must not pull the same-Wi-Fi retry down to 15 seconds.
    func testExpiredBackoffDoesNotForceRapidSameWifiRetries() {
        let now: Int64 = 1_700_000_000_000
        XCTAssertNil(PhoneBackupRules.earliestFutureBackoffMs([now - 5_000, now], nowMs: now))
        XCTAssertEqual(PhoneBackupRules.earliestFutureBackoffMs([now - 1_000, now + 90_000, now + 45_000], nowMs: now), now + 45_000)
        XCTAssertEqual(
            PhoneBackupRules.nextRetryDelaySeconds(
                hasPendingItems: true,
                earliestBackoffMs: PhoneBackupRules.earliestFutureBackoffMs([now - 5_000], nowMs: now),
                nowMs: now
            ),
            60
        )
    }

    /// Finished background uploads are stored so launch reconciliation can apply them.
    func testStoredBackgroundCompletionRoundTrip() throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-completed-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let item = PhoneBackupCompletedUpload(
            taskID: "task-finished",
            outcome: PhoneBackupStoredOutcome(kind: "stored", serverSha: String(repeating: "a", count: 64), reason: nil, stopsAll: false, code: 200)
        )
        PhoneBackupCompletedStore.record(item, directory: dir)
        XCTAssertEqual(PhoneBackupCompletedStore.load(directory: dir), [item])
        PhoneBackupCompletedStore.remove(taskID: "task-finished", directory: dir)
        XCTAssertTrue(PhoneBackupCompletedStore.load(directory: dir).isEmpty)
    }

    /// Bugbot follow-ups: background handler is installed synchronously, large
    /// uploads keep the default resource timeout, and launch cleanup keeps
    /// every inflight export and waits before starting a pass.
    func testBackgroundSessionFixesFromReview() throws {
        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertFalse(backup.contains("timeoutIntervalForResource = 3600"))
        XCTAssertTrue(backup.contains("PhoneBackupRunner.shared.prepareForLaunch()"))
        XCTAssertFalse(backup.contains("Task { @MainActor in\n            PhoneBackupRunner.shared.handleBackgroundSessionEvents"))
        XCTAssertTrue(backup.contains("pendingDetached"))
        XCTAssertTrue(backup.contains("finishedEventsPending"))
        XCTAssertTrue(backup.contains("launchCleanupDone"))
        XCTAssertTrue(backup.contains("Keep every inflight row"))
        XCTAssertTrue(backup.contains("code >= 500"))
        XCTAssertTrue(backup.contains("stillInflight"))
        XCTAssertTrue(backup.contains("earliestFutureBackoffMs"))
    }

    private func tempDir(_ prefix: String) throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("\(prefix)-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private func completed(_ id: String) -> PhoneBackupCompletedUpload {
        PhoneBackupCompletedUpload(
            taskID: id,
            outcome: PhoneBackupStoredOutcome(kind: "stored", serverSha: String(repeating: "b", count: 64), reason: nil, stopsAll: false, code: 200)
        )
    }

    /// The session delegate records results while the main actor removes
    /// applied ones. Concurrent read-modify-write cycles must not lose a result.
    func testCompletedStoreKeepsEveryResultUnderConcurrentWrites() throws {
        let dir = try tempDir("albumen-completed-race")
        defer { try? FileManager.default.removeItem(at: dir) }
        let count = 200
        DispatchQueue.concurrentPerform(iterations: count) { index in
            PhoneBackupCompletedStore.record(completed("task-\(index)"), directory: dir)
        }
        let stored = Set(PhoneBackupCompletedStore.load(directory: dir).map(\.taskID))
        XCTAssertEqual(stored.count, count, "every concurrently recorded result must survive")

        // Removals racing with new records: removed IDs disappear, new ones stay.
        DispatchQueue.concurrentPerform(iterations: count) { index in
            if index % 2 == 0 {
                PhoneBackupCompletedStore.remove(taskID: "task-\(index)", directory: dir)
            } else {
                PhoneBackupCompletedStore.record(completed("late-\(index)"), directory: dir)
            }
        }
        let after = Set(PhoneBackupCompletedStore.load(directory: dir).map(\.taskID))
        for index in 0..<count {
            if index % 2 == 0 {
                XCTAssertFalse(after.contains("task-\(index)"))
            } else {
                XCTAssertTrue(after.contains("task-\(index)"), "a removal must not drop another result")
                XCTAssertTrue(after.contains("late-\(index)"))
            }
        }
    }

    /// A stored completion carries its inflight row, and the applied marker
    /// survives a record save, so a result stays recoverable and is applied once.
    func testStoredCompletionKeepsInflightRowAndAppliedMarkerPersists() throws {
        let dir = try tempDir("albumen-completed-durable")
        defer { try? FileManager.default.removeItem(at: dir) }
        let inflight = PhoneBackupInflightUpload(
            taskID: "task-durable",
            photoID: "phone:clip",
            sha: String(repeating: "c", count: 64),
            filename: "IMG_0002.MOV",
            filePath: dir.appendingPathComponent("export").path,
            companionCount: 1
        )
        var item = completed("task-durable")
        item.inflight = inflight
        PhoneBackupCompletedStore.record(item, directory: dir)
        XCTAssertEqual(PhoneBackupCompletedStore.load(directory: dir).first?.inflight, inflight)

        var record = PhoneBackupRecord()
        record.appliedUploadTaskIDs = PhoneBackupRules.rememberAppliedUpload(taskID: "task-durable", in: record.appliedUploadTaskIDs)
        record.items["phone:clip"] = .backedUp
        try PhoneBackupRecordStore.save(record, directory: dir)
        let loaded = PhoneBackupRecordStore.load(directory: dir)
        XCTAssertEqual(loaded.appliedUploadTaskIDs, ["task-durable"])
        XCTAssertEqual(loaded.items["phone:clip"], .backedUp)

        var many: [String] = []
        for index in 0..<(PhoneBackupRules.appliedUploadTaskIDLimit + 10) {
            many = PhoneBackupRules.rememberAppliedUpload(taskID: "t\(index)", in: many)
        }
        XCTAssertEqual(many.count, PhoneBackupRules.appliedUploadTaskIDLimit)
        XCTAssertEqual(many.last, "t\(PhoneBackupRules.appliedUploadTaskIDLimit + 9)")
    }

    /// The lost-inflight sweep never touches an upload that started after the
    /// session snapshot began, or one this process is still waiting on.
    func testLostInflightSweepSparesActiveUploads() {
        XCTAssertFalse(PhoneBackupRules.inflightRowIsLost(taskID: "new", existedBeforeSnapshot: false, ownedByThisProcess: false, knownToSession: false, hasStoredResult: false))
        XCTAssertFalse(PhoneBackupRules.inflightRowIsLost(taskID: "live", existedBeforeSnapshot: true, ownedByThisProcess: true, knownToSession: false, hasStoredResult: false))
        XCTAssertFalse(PhoneBackupRules.inflightRowIsLost(taskID: "known", existedBeforeSnapshot: true, ownedByThisProcess: false, knownToSession: true, hasStoredResult: false))
        XCTAssertFalse(PhoneBackupRules.inflightRowIsLost(taskID: "stored", existedBeforeSnapshot: true, ownedByThisProcess: false, knownToSession: false, hasStoredResult: true))
        XCTAssertTrue(PhoneBackupRules.inflightRowIsLost(taskID: "gone", existedBeforeSnapshot: true, ownedByThisProcess: false, knownToSession: false, hasStoredResult: false))
    }

    /// Durability order and background-task lifetime in the runner source.
    func testDurabilityAndBackgroundTaskInvariants() throws {
        let backup = try source("iOS/PhoneBackup.swift")
        guard let start = backup.range(of: "private func handleDetachedUploadCompletion(") else {
            return XCTFail("handler missing")
        }
        // Skip the already-applied branch, which only finishes cleanup for a
        // result that an earlier save already made durable.
        let body = String(backup[start.lowerBound...])
        let fresh = try XCTUnwrap(body.range(of: "let inflightRow = ")).lowerBound
        let handler = String(body[fresh...])
        let saveAt = try XCTUnwrap(handler.range(of: "guard save() else")).lowerBound
        let inflightAt = try XCTUnwrap(handler.range(of: "PhoneBackupInflightStore.remove(taskID: taskID")).lowerBound
        let fileAt = try XCTUnwrap(handler.range(of: "removeItem(atPath: entry.filePath)")).lowerBound
        let completedAt = try XCTUnwrap(handler.range(of: "PhoneBackupCompletedStore.remove(taskID: taskID")).lowerBound
        XCTAssertLessThan(saveAt, inflightAt, "record is saved before the inflight row is removed")
        XCTAssertLessThan(saveAt, fileAt, "record is saved before the export is deleted")
        XCTAssertLessThan(saveAt, completedAt, "record is saved before the stored completion is removed")
        XCTAssertTrue(backup.contains("await self.waitForLaunchCleanup()"))
        XCTAssertTrue(backup.contains("let before = Set(PhoneBackupInflightStore.load(directory: directory).map { $0.taskID })"))
        XCTAssertTrue(backup.contains("liveUploadTaskIDs.insert(taskID)"))
    }

    /// A stored result whose inflight row is gone is applied only while it
    /// still belongs to the photo's current attempt, and never replaces a
    /// newer verified success with an older failure or companion result.
    func testStaleStoredResultNeverOverwritesNewerState() {
        // A newer attempt for the same photo owns it.
        XCTAssertFalse(PhoneBackupRules.storedResultStillCurrent(newerAttemptInflight: true, photoBackedUp: false, verifiedSuccess: true, singleFile: true))
        XCTAssertFalse(PhoneBackupRules.storedResultStillCurrent(newerAttemptInflight: true, photoBackedUp: false, verifiedSuccess: false, singleFile: true))
        // Already backed up: an old failure, cancellation or companion result is stale.
        XCTAssertFalse(PhoneBackupRules.storedResultStillCurrent(newerAttemptInflight: false, photoBackedUp: true, verifiedSuccess: false, singleFile: true))
        XCTAssertFalse(PhoneBackupRules.storedResultStillCurrent(newerAttemptInflight: false, photoBackedUp: true, verifiedSuccess: true, singleFile: false))
        // Already backed up: repeating a verified single-file success changes nothing.
        XCTAssertTrue(PhoneBackupRules.storedResultStillCurrent(newerAttemptInflight: false, photoBackedUp: true, verifiedSuccess: true, singleFile: true))
        // Not retried and not backed up: the result is the recovery.
        XCTAssertTrue(PhoneBackupRules.storedResultStillCurrent(newerAttemptInflight: false, photoBackedUp: false, verifiedSuccess: false, singleFile: true))
        XCTAssertTrue(PhoneBackupRules.storedResultStillCurrent(newerAttemptInflight: false, photoBackedUp: false, verifiedSuccess: true, singleFile: false))
    }

    /// The runner uses the stored snapshot, checks staleness, and restores
    /// item state and backoff when the record save fails.
    func testDetachedCompletionStalenessAndFailedSaveRollback() throws {
        let backup = try source("iOS/PhoneBackup.swift")
        let start = try XCTUnwrap(backup.range(of: "private func handleDetachedUploadCompletion(")).lowerBound
        let handler = String(backup[start...])
        XCTAssertTrue(handler.contains("?? PhoneBackupCompletedStore.load(directory: directory).first { $0.taskID == taskID }?.inflight"))
        XCTAssertTrue(handler.contains("PhoneBackupRules.storedResultStillCurrent("))
        let snapshotAt = try XCTUnwrap(handler.range(of: "let recordBefore = record")).lowerBound
        let backoffSnapshotAt = try XCTUnwrap(handler.range(of: "let backoffBefore = retryBackoff")).lowerBound
        let switchAt = try XCTUnwrap(handler.range(of: "switch outcome {")).lowerBound
        XCTAssertLessThan(snapshotAt, switchAt)
        XCTAssertLessThan(backoffSnapshotAt, switchAt)
        XCTAssertTrue(handler.contains("record = recordBefore"))
        XCTAssertTrue(handler.contains("retryBackoff = backoffBefore"))
        XCTAssertFalse(handler.contains("record.appliedUploadTaskIDs.removeAll { $0 == taskID }"))
    }
}
