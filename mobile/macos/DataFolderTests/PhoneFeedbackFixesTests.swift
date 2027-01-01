// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

/// TestFlight feedback fixes: failure reasons on the banner and rows, and a missing archive folder as waiting.
final class PhoneFeedbackFixesTests: XCTestCase {
    private func source(_ relative: String) throws -> String {
        let here = URL(fileURLWithPath: #filePath)
        let file = here.deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent(relative)
        return try String(contentsOf: file, encoding: .utf8)
    }

    // MARK: (a) failure reason

    func testBannerNamesTheCauseWhenEveryFailedPhotoSharesIt() {
        var record = PhoneBackupRecord()
        record.items = [
            "phone:a": .failed("The archive returned a different fingerprint, so the copy was not accepted."),
        ]
        XCTAssertEqual(BackupNotice.make(record: record).text, "1 failed to back up: verification failed")
        record.items["phone:b"] = .failed("The archive returned a different fingerprint, so the copy was not accepted.")
        XCTAssertEqual(BackupNotice.make(record: record).text, "2 failed to back up: verification failed")
    }

    func testBannerKeepsTheCountWhenCausesDiffer() {
        var record = PhoneBackupRecord()
        record.items = [
            "phone:a": .failed("The original could not be read from Photos."),
            "phone:b": .failed("disk full"),
        ]
        XCTAssertEqual(BackupNotice.make(record: record).text, "2 failed to back up")
        XCTAssertNil(BackupNotice.sharedFailureCause(["a", "b"], failed: 2))
        XCTAssertNil(BackupNotice.sharedFailureCause(["same"], failed: 2), "a missing reason means the cause is not shared by all")
    }

    func testShortCauseKeepsUnknownReasonsReadable() {
        XCTAssertEqual(BackupNotice.shortCause("This photo is no longer in the Photos library."), "no longer in Photos")
        let long = BackupNotice.shortCause("The archive answered 500 because its disk reported an error while writing.")
        XCTAssertLessThanOrEqual(long.count, 29)
        XCTAssertTrue(long.hasSuffix("…"))
    }

    func testCopyDetailsHasFileNameTimeAndError() {
        let text = UploadQueue.copyDetails(fileName: "IMG_0042.HEIC", time: "2026-12-31 21:58", error: "The archive refused this file.")
        XCTAssertEqual(text, "File: IMG_0042.HEIC\nTime: 2026-12-31 21:58\nError: The archive refused this file.")
        let entry = UploadQueueEntry(id: "phone:x", group: .failed, photo: nil, title: "Photo", detail: "No longer listed on this iPhone", note: "disk full", date: nil)
        XCTAssertEqual(entry.copyDetails, "File: Photo\nTime: No longer listed on this iPhone\nError: disk full")
    }

    func testQueueRowErrorIsSelectableAndOffersCopyDetails() throws {
        let views = try source("Shared/LibraryViews.swift")
        guard let start = views.range(of: "struct UploadQueueRow: View {"),
              let end = views.range(of: "enum UploadQueuePreview {") else { return XCTFail("UploadQueueRow not found") }
        let row = String(views[start.lowerBound..<end.lowerBound])
        XCTAssertTrue(row.contains(".textSelection(.enabled)"), "the row's error text can be selected")
        XCTAssertTrue(row.contains("Button {\n                copyDetails()"), "the row offers Copy details")
        XCTAssertTrue(row.contains("Label(\"Copy details\""))
        XCTAssertTrue(views.contains("openQueue()"), "tapping the banner still opens the queue")
    }

    // MARK: (c) missing archive folder is waiting

    func testMissingArchiveFailuresMoveBackToQueued() {
        var record = PhoneBackupRecord()
        record.problem = "Choose an archive directory on Studio Mac first."
        record.items = [
            "phone:a": .failed("Choose an archive directory on Studio Mac first."),
            "phone:b": .failed("Choose an archive directory on Studio Mac first."),
            "phone:c": .failed("The archive returned a different fingerprint, so the copy was not accepted."),
            "phone:d": .backedUp,
        ]
        XCTAssertEqual(BackupDestinationWait.requeueMissingDestination(&record), 2)
        XCTAssertEqual(record.items["phone:a"], .queued("Waiting for an archive folder on Studio Mac."))
        XCTAssertEqual(record.items["phone:b"], .queued("Waiting for an archive folder on Studio Mac."))
        XCTAssertEqual(record.items["phone:c"], .failed("The archive returned a different fingerprint, so the copy was not accepted."), "a real failure stays failed")
        XCTAssertEqual(record.items["phone:d"], .backedUp)
        XCTAssertEqual(record.problem, "Waiting for an archive folder on Studio Mac.")
        XCTAssertEqual(BackupDestinationWait.requeueMissingDestination(&record), 0, "running it again changes nothing")

        let snapshot = UploadQueue.snapshot(record: record, photos: [])
        XCTAssertEqual(snapshot.failedCount, 1)
        XCTAssertEqual(snapshot.queuedCount, 2)
        XCTAssertFalse(BackupNotice.make(record: record).text.contains("failed"), "waiting photos are not counted as failed")
    }

    func testWaitingMessageSaysWhatToDo() {
        let message = BackupDestinationWait.queueMessage(problem: "Waiting for an archive folder on Studio Mac.", notes: [])
        XCTAssertEqual(message, "Backup is waiting for an archive folder. On Studio Mac, open Albumen and choose an archive folder in Settings > Devices & Roles. These photos back up on their own once it is chosen.")
        XCTAssertNotNil(BackupDestinationWait.queueMessage(problem: nil, notes: [nil, "Waiting for an archive folder on Studio Mac."]))
        XCTAssertNil(BackupDestinationWait.queueMessage(problem: "Pair again.", notes: ["Waiting for Wi-Fi."]))
        XCTAssertNil(BackupDestinationWait.queueMessage(problem: "Pair again.", notes: ["Waiting for an archive folder on Studio Mac."]), "a later stop reason is shown instead of an earlier wait")
        XCTAssertNotNil(BackupDestinationWait.queueMessage(problem: "Choose an archive directory on Studio Mac first.", notes: []))
        XCTAssertEqual(BackupDestinationWait.hostName(in: "Choose an archive directory on Jay's Mac mini first."), "Jay's Mac mini")
    }

    func testBackupEngineWaitsInsteadOfFailingAndRequeuesOnLaunch() throws {
        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertTrue(backup.contains("waitForArchiveFolder(problem: problem, candidates: candidates)"))
        XCTAssertTrue(backup.contains("record.items[item.photoID] = .queued(note)"), "waiting photos stay queued")
        XCTAssertTrue(backup.contains("BackupDestinationWait.requeueMissingDestination(&record) > 0"), "launch moves old missing-archive failures back to queued")
        let views = try source("Shared/LibraryViews.swift")
        XCTAssertTrue(views.contains("upload-queue-waiting-archive"), "the queue shows one waiting message")
    }

    func testUnreadableOriginalCauseFitsTheBanner() {
        var record = PhoneBackupRecord()
        record.items = ["phone:a": .failed("The original could not be read from Photos.")]
        XCTAssertEqual(BackupNotice.make(record: record).text, "1 failed to back up: unreadable")
    }

    func testArchiveWaitKeepsBackedUpAndOtherFailures() throws {
        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertTrue(backup.contains("case .backedUp:\n                continue"), "backed-up photos are not turned back into waiting")
        XCTAssertTrue(backup.contains("case let .failed(reason) where !BackupDestinationWait.isMissingDestination(reason):"))
    }

    // MARK: (b) Select button

    func testPhoneHasAVisibleSelectButtonAndSelectionTapsToggle() throws {
        let views = try source("Shared/LibraryViews.swift")
        XCTAssertTrue(views.contains(".accessibilityIdentifier(\"phone-select\")"), "a visible Select button")
        XCTAssertTrue(views.contains("Button(phoneSelecting ? \"Done\" : \"Select\")"))
        XCTAssertTrue(views.contains("selecting: phoneSelecting"))
        XCTAssertTrue(views.contains("if selecting {\n                                toggle?(event)"))
        XCTAssertTrue(views.contains("if selecting, let togglePhoto {"))
        XCTAssertTrue(views.contains(".accessibilityIdentifier(\"phone-selection-count\")"), "a count shows")
        for id in ["phone-selection-favorite", "phone-selection-add-album", "phone-selection-back-up"] {
            XCTAssertTrue(views.contains(id), "selection toolbar offers \(id)")
        }
    }

    func testSelectionEndsWhenLeavingTheScreen() throws {
        let views = try source("Shared/LibraryViews.swift")
        for key in ["model.section", "model.openDay", "model.showingPlaces", "model.showingPeople", "showAlbumList"] {
            XCTAssertTrue(views.contains(".onChange(of: \(key)) { _, _ in endPhoneSelection() }"), "selection ends when \(key) changes")
        }
    }

    func testFavoriteReportsPhotosItCannotMark() throws {
        let views = try source("Shared/LibraryViews.swift")
        XCTAssertTrue(views.contains("phoneSelectionMarkablePhotos"))
        XCTAssertTrue(views.contains("These photos can't be marked as favorites here."))
        XCTAssertTrue(views.contains("Still loading this library. Try again in a moment."))
    }
}
