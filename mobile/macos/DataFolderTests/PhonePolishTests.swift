// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

/// Devices & Roles copy, the previews sheet, and the phone backup labels.
final class PhonePolishTests: XCTestCase {
    func testConnectionCopyUsesTheLibraryComputerNameOrANeutralPhrase() {
        XCTAssertEqual(ConnectionCopy.connected("Studio NAS"), "Connected to Studio NAS")
        XCTAssertEqual(ConnectionCopy.connected(nil), "Connected to your library computer")
        XCTAssertEqual(ConnectionCopy.connected("  "), "Connected to your library computer")
        XCTAssertEqual(ConnectionCopy.offline("Studio NAS"), "Studio NAS offline · showing saved library")
        XCTAssertEqual(ConnectionCopy.offline(nil), "Your library computer offline · showing saved library")
        XCTAssertEqual(ConnectionCopy.connecting("Studio NAS"), "Connecting to Studio NAS · showing saved library")
        XCTAssertEqual(ConnectionCopy.looking(nil), "Looking for your library computer")
        XCTAssertEqual(ConnectionCopy.pairing("Studio NAS"), "Scan the code on Studio NAS to pair this iPhone again.")
        XCTAssertEqual(ConnectionCopy.connectAffordance(nil), "Connect to your library computer")
        XCTAssertTrue(ConnectionCopy.connectedDetail("Studio NAS").contains("open from Studio NAS when you tap them"))
        XCTAssertTrue(ConnectionCopy.connectedDetail(nil).contains("open from your library computer when you tap them"))
        XCTAssertTrue(ConnectionCopy.detail(nil).contains("when your library computer is on the same Wi-Fi"))
        XCTAssertEqual(ConnectionCopy.originalInline("Studio NAS"), "This is the saved preview. The full photo is on Studio NAS.")
        XCTAssertEqual(ConnectionCopy.editSaved(nil), "Saved on this iPhone. It will sync when your library computer is available.")
        for text in [
            ConnectionCopy.connected(nil), ConnectionCopy.offline(nil), ConnectionCopy.connecting(nil),
            ConnectionCopy.looking(nil), ConnectionCopy.pairing(nil), ConnectionCopy.detail(nil),
            ConnectionCopy.originalInline(nil), ConnectionCopy.editSaved(nil), ConnectionCopy.connectAffordance(nil),
            ConnectionCopy.connectedDetail(nil),
        ] {
            XCTAssertFalse(text.lowercased().contains("your " + "mac"), text)
        }
    }


    /// A photo backed up moments ago stays visible in Events, Photos and the day grid
    /// until the Mac's library index actually holds it.
    func testAPhotoBackedUpMomentsAgoStaysVisibleUntilTheMacListsIt() {
        let sha = String(repeating: "ab", count: 32)
        let dinner = PhoneAssetInfo(localID: "dinner", created: CaptureDate.parseExif("2026-12-24 19:00:00"), isVideo: false).libraryPhoto(day: "2026-12-24")
        let macPhoto = LibraryPhoto(id: "2026-12-23/a", name: "a", date: CaptureDate.parseExif("2026-12-23 10:00:00"), day: "2026-12-23", fileURL: nil, assetLocalID: nil)
        let base = LibraryCatalogBuilder.grouped([macPhoto])
        var ledger = BackupLedgerKnowledge()
        ledger.record(asked: [sha], present: [sha], ledger: [sha], indexComplete: true, at: 1)
        ledger.recordLibraryIndex(asked: [sha], indexed: [])
        let prints = [dinner.id: PhoneFingerprint(sha256: sha, bytes: 10, modifiedMs: 1, originalOnPhone: true)]
        XCTAssertEqual(BackupClassifier.status(fingerprint: prints[dinner.id], ledger: ledger), .backedUp)
        let statuses: [String: BackupStatus] = [dinner.id: .backedUp]

        // The ledger holds it, the Mac has not indexed it: the phone copy stays.
        var shownByMac = CatalogMerge.shownByMac(ids: [dinner.id], fingerprints: prints, ledger: ledger)
        XCTAssertTrue(shownByMac.isEmpty)
        for detail in [LibraryDetail.summary, LibraryDetail.full] {
            let shown = CatalogMerge.phoneCopiesNotInArchive([dinner], statuses: statuses, shownByMac: shownByMac)
            let merged = CatalogMerge.adding(shown, to: base, detail: detail)
            XCTAssertTrue(merged.events.contains(where: { $0.day == "2026-12-24" }), "the day stays in Events")
            if detail == .full {
                XCTAssertTrue(merged.photos.contains(where: { $0.id == dinner.id }), "the photo stays in Photos and the day grid")
            } else {
                XCTAssertEqual(merged.events.first(where: { $0.day == "2026-12-24" })?.summaryCount, 1)
            }
        }
        // Before the phone knows what the Mac shows, nothing is dropped either.
        XCTAssertEqual(CatalogMerge.phoneCopiesNotInArchive([dinner], statuses: statuses, shownByMac: nil).map(\.id), [dinner.id])

        // Once the Mac's library index holds it, the Mac copy stands in and the phone copy is left out.
        ledger.recordLibraryIndex(asked: [sha], indexed: [sha])
        shownByMac = CatalogMerge.shownByMac(ids: [dinner.id], fingerprints: prints, ledger: ledger)
        XCTAssertEqual(shownByMac, [dinner.id])
        XCTAssertTrue(CatalogMerge.phoneCopiesNotInArchive([dinner], statuses: statuses, shownByMac: shownByMac).isEmpty)
    }

    func testTheStatusLineUnderThePickerWrapsInsteadOfTruncating() throws {
        let views = try source("Shared/LibraryViews.swift")
        guard let start = views.range(of: "PhoneStatusText.line(") else { return XCTFail("status line missing") }
        let block = String(views[start.lowerBound...].prefix(900))
        XCTAssertFalse(block.contains(".lineLimit(1)"), "the status line must wrap")
    }

    private func source(_ relative: String) throws -> String {
        let here = URL(fileURLWithPath: #filePath)
        let file = here.deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent(relative)
        return try String(contentsOf: file, encoding: .utf8)
    }

    func testPhoneViewerNamesThePairedLibraryInPlainWords() {
        XCTAssertEqual(
            DeviceCardText.viewerValue(library: "/archives/photos", deviceType: "iphone", hostName: "Studio Mac"),
            "Browses Studio Mac library"
        )
        XCTAssertEqual(
            DeviceCardText.viewerValue(library: "/archives/photos", deviceType: "ipad", hostName: nil),
            "Browses the paired library"
        )
        XCTAssertEqual(
            DeviceCardText.viewerValue(library: "/archives/photos", deviceType: "mac", hostName: "Studio Mac"),
            "/archives/photos"
        )
        let hint = DeviceCardText.viewerHint(deviceType: "iphone", archiveDirectory: nil, viewerLibrary: "/archives/photos", hostName: "Studio Mac")
        XCTAssertFalse(hint.contains("/archives"))
        XCTAssertTrue(hint.contains("Studio Mac"))
    }

    func testArchiveCopyMatchesWhetherAnArchiveDirectoryIsSet() {
        let unset = DeviceCardText.archiveHint(directory: nil)
        XCTAssertTrue(unset.contains("until you choose an archive directory"))
        let set = DeviceCardText.archiveHint(directory: "/archives/photos")
        XCTAssertFalse(set.contains("until you choose"))
        XCTAssertFalse(set.contains("read-only"))
        let viewerSet = DeviceCardText.viewerHint(deviceType: "mac", archiveDirectory: "/archives/photos", viewerLibrary: "/archives/photos", hostName: nil)
        XCTAssertNotEqual(viewerSet, "This library is read only.")
        XCTAssertEqual(
            DeviceCardText.viewerHint(deviceType: "mac", archiveDirectory: nil, viewerLibrary: "/libraries/photos", hostName: nil),
            "This library is read only."
        )
    }

    func testPreviewsSheetFitsItsContentAndDoesNotRepeatItself() throws {
        let views = try source("Shared/LibraryViews.swift")
        XCTAssertFalse(views.contains("Previews are small pictures " + "your " + "Mac already made."))
        XCTAssertTrue(views.contains(".presentationDetents(contentHeight > 0 ? [.height(contentHeight)] : [.medium])"))
    }

    func testPhoneOnlyLabelShowsTheRealBackupState() {
        let queued = PhoneBackupLabel.caption(status: .onlyOnPhone, item: .queued(nil), automatic: true, problem: nil)
        XCTAssertEqual(queued.title, "Queued for backup")
        let waiting = PhoneBackupLabel.caption(status: .onlyOnPhone, item: .queued("Waiting for Wi-Fi."), automatic: true, problem: nil)
        XCTAssertEqual(waiting.detail, "Waiting for Wi-Fi.")
        XCTAssertEqual(PhoneBackupLabel.caption(status: .onlyOnPhone, item: .backingUp, automatic: true, problem: nil).title, "Backing up")
        XCTAssertEqual(PhoneBackupLabel.caption(status: .onlyOnPhone, item: .backedUp, automatic: true, problem: nil).title, "Backed up and verified")
        let failed = PhoneBackupLabel.caption(status: .onlyOnPhone, item: .failed("Studio NAS could not be reached."), automatic: true, problem: nil)
        XCTAssertEqual(failed.title, "Backup failed")
        XCTAssertEqual(failed.detail, "Studio NAS could not be reached.")
        let stopped = PhoneBackupLabel.caption(status: .onlyOnPhone, item: nil, automatic: true, problem: "Studio NAS did not accept this iPhone's pairing. Pair again.")
        XCTAssertEqual(stopped.title, "Backup failed")
        let fresh = PhoneBackupLabel.caption(status: .onlyOnPhone, item: nil, automatic: true, problem: nil)
        XCTAssertEqual(fresh.title, "Queued for backup")
        XCTAssertFalse(fresh.detail.contains("Not backed up yet"))
        XCTAssertEqual(PhoneBackupLabel.caption(status: .backedUp, item: nil, automatic: true, problem: nil).title, "Backed up and verified")
    }

    func testBackupRecordRoundTrip() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-backup-record-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var record = PhoneBackupRecord()
        record.automatic = false
        record.problem = "Waiting"
        let items: [String: PhoneBackupItemState] = ["phone:a": .queued(nil), "phone:b": .backedUp, "phone:c": .failed("Nope")]
        record.items = items
        try PhoneBackupRecordStore.save(record, directory: dir)
        XCTAssertEqual(PhoneBackupRecordStore.load(directory: dir), record)
        XCTAssertTrue(PhoneBackupRecordStore.load(directory: dir.appendingPathComponent("none")).automatic, "automatic backup is on by default")
    }

    /// R1/R3: automatic backup is wired to run, and a failure is always shown.
    func testAutomaticBackupRunsAndNeverFailsSilently() throws {
        let backup = try source("iOS/PhoneBackup.swift")
        let library = try source("iOS/PhoneLibrary.swift")
        let plist = try source("iOS/Info.plist")
        XCTAssertTrue(library.contains("PHPhotoLibraryChangeObserver"), "Photos changes while the app is open start a refresh")
        XCTAssertTrue(backup.contains("PHPhotoLibraryChangeObserver"))
        XCTAssertTrue(backup.contains("BGProcessingTaskRequest"), "a background task continues the backup later")
        XCTAssertTrue(plist.contains("photos.albumen.browse.backup"))
        XCTAssertTrue(backup.contains("/v1/originals\""), "originals go to the archive's own receive path")
        XCTAssertTrue(backup.contains("serverSha.lowercased() != file.sha.lowercased()"), "a copy counts only with a matching SHA-256")
        XCTAssertTrue(backup.contains("record.items[item.photoID] = .failed(itemFailure)"), "a failed item records its reason")
        XCTAssertTrue(backup.contains("stopAll(problem:"), "a failure that stops the backup is recorded")
        let views = try source("Shared/LibraryViews.swift")
        XCTAssertTrue(views.contains("Backup stopped: "), "Devices & Roles shows why the backup stopped")
        XCTAssertFalse(views.contains("PhoneBackup.start("), "Back up now uses the runner that records each photo's state")
        XCTAssertTrue(views.contains("PhoneBackupRunner.shared.setAutomatic"))
    }

    // MARK: Review fixes

    /// Bugbot 1: a photo the upload ledger holds is asked about again until the
    /// library computer's index is known to hold it.
    func testABackedUpPhotoIsAskedAboutUntilTheLibraryIndexHoldsIt() {
        let sha = String(repeating: "cd", count: 32)
        let prints = ["phone:a": PhoneFingerprint(sha256: sha, bytes: 10, modifiedMs: 1, originalOnPhone: true)]
        var ledger = BackupLedgerKnowledge()
        ledger.record(asked: [sha], present: [sha], ledger: [sha], indexComplete: true, at: 1)
        ledger.recordLibraryIndex(asked: [sha], indexed: [])
        XCTAssertEqual(BackupClassifier.hashesToAsk(fingerprints: prints, ledger: ledger, includeAbsent: true), [sha])
        ledger.recordLibraryIndex(asked: [sha], indexed: [sha])
        XCTAssertEqual(BackupClassifier.hashesToAsk(fingerprints: prints, ledger: ledger, includeAbsent: true), [])
        let shown = CatalogMerge.shownByMac(ids: ["phone:a"], fingerprints: prints, ledger: ledger)
        XCTAssertEqual(shown, ["phone:a"], "once indexed, the phone copy is hidden beside the library copy")
    }

    /// Bugbot 2: a name collision fails one photo; no archive chosen stops the pass.
    func testANameCollisionFailsOnlyThatPhoto() {
        XCTAssertFalse(PhoneBackupRules.uploadStopsAll(code: 409, serverError: "A different original already uses that name."))
        XCTAssertTrue(PhoneBackupRules.uploadStopsAll(code: 409, serverError: "Choose an archive directory on Studio NAS first"))
        XCTAssertTrue(PhoneBackupRules.uploadStopsAll(code: 409, serverError: nil))
        XCTAssertTrue(PhoneBackupRules.uploadStopsAll(code: 401, serverError: nil))
        XCTAssertTrue(PhoneBackupRules.uploadStopsAll(code: 403, serverError: nil))
        XCTAssertFalse(PhoneBackupRules.uploadStopsAll(code: 422, serverError: nil))
        XCTAssertFalse(PhoneBackupRules.uploadStopsAll(code: 500, serverError: nil))
    }

    /// Bugbot 3: a Live Photo whose companion failed is sent again even though the still is stored.
    func testALivePhotoWithAMissingCompanionIsSentAgain() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-companions-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var record = PhoneBackupRecord()
        record.incompleteCompanions = ["phone:live"]
        record.items["phone:live"] = .failed("The archive refused this file.")
        try PhoneBackupRecordStore.save(record, directory: dir)
        XCTAssertEqual(PhoneBackupRecordStore.load(directory: dir).incompleteCompanions, ["phone:live"])
        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertTrue(backup.contains("!record.incompleteCompanions.contains(photoID)"), "a stored still does not skip a photo whose companion is missing")
        XCTAssertTrue(backup.contains("record.incompleteCompanions.insert(item.photoID)"))
        XCTAssertTrue(backup.contains("record.incompleteCompanions.remove(item.photoID)"))
    }

    /// A companion the archive rejects for good is not retried on every later pass.
    func testAPermanentCompanionFailureIsNotRetriedForever() throws {
        // Permanent per-photo rejections: bad request, name collision, fingerprint mismatch.
        XCTAssertTrue(PhoneBackupRules.companionFailureIsPermanent(code: 400, stopsAll: false))
        XCTAssertTrue(PhoneBackupRules.companionFailureIsPermanent(code: 409, stopsAll: false))
        // A 422 is a fingerprint mismatch, which a truncated transfer causes,
        // so the companion is sent again on the next pass.
        XCTAssertFalse(PhoneBackupRules.companionFailureIsPermanent(code: 422, stopsAll: false))
        // Answers that can change later keep the companion queued for another pass.
        XCTAssertFalse(PhoneBackupRules.companionFailureIsPermanent(code: 409, stopsAll: true))
        XCTAssertFalse(PhoneBackupRules.companionFailureIsPermanent(code: 401, stopsAll: true))
        XCTAssertFalse(PhoneBackupRules.companionFailureIsPermanent(code: 403, stopsAll: true))
        XCTAssertFalse(PhoneBackupRules.companionFailureIsPermanent(code: 500, stopsAll: false))
        XCTAssertFalse(PhoneBackupRules.companionFailureIsPermanent(code: 0, stopsAll: true))

        // After a permanent failure the photo leaves the missing-companion list,
        // so the next pass skips it once its still is in the ledger, while the
        // item keeps its failed state for the person to see.
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-companion-permanent-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        var record = PhoneBackupRecord()
        record.incompleteCompanions = ["phone:live"]
        record.items["phone:live"] = .failed("A different original already uses that name.")
        if PhoneBackupRules.companionFailureIsPermanent(code: 409, stopsAll: false) {
            record.incompleteCompanions.remove("phone:live")
        }
        try PhoneBackupRecordStore.save(record, directory: dir)
        let loaded = PhoneBackupRecordStore.load(directory: dir)
        XCTAssertFalse(loaded.incompleteCompanions.contains("phone:live"), "a permanently rejected companion is not queued for the next pass")
        XCTAssertEqual(loaded.items["phone:live"], .failed("A different original already uses that name."))

        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertTrue(backup.contains("PhoneBackupRules.companionFailureIsPermanent(code: code, stopsAll: stopsAll)"))
        XCTAssertTrue(backup.contains("} else if permanentCompanionFailure {\n                // The archive rejected"), "a permanent companion failure clears the missing-companion entry")
    }

    /// A stored photo whose reply was lost is shown as backed up; a photo whose
    /// companion was rejected for good stays failed.
    func testAStoredPhotoMarkedFailedIsShownBackedUpUnlessItsCompanionWasRejected() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-held-failed-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        var record = PhoneBackupRecord()
        record.items["phone:single"] = .failed("The archive did not answer.")
        record.items["phone:live"] = .failed("A different original already uses that name.")
        record.permanentCompanionFailures = ["phone:live"]
        try PhoneBackupRecordStore.save(record, directory: dir)
        var loaded = PhoneBackupRecordStore.load(directory: dir)
        XCTAssertEqual(loaded.permanentCompanionFailures, ["phone:live"])

        // The archive confirms it holds both fingerprints.
        let held: Set<String> = ["single-sha", "live-sha"]
        let candidates = [(photoID: "phone:single", sha: "single-sha"), (photoID: "phone:live", sha: "live-sha")]
        for item in candidates where held.contains(item.sha) && !loaded.incompleteCompanions.contains(item.photoID) {
            if !PhoneBackupRules.heldPhotoShowsBackedUp(
                photoID: item.photoID,
                permanentCompanionFailures: loaded.permanentCompanionFailures
            ) {
                continue
            }
            loaded.items[item.photoID] = .backedUp
        }
        XCTAssertEqual(loaded.items["phone:single"], .backedUp, "a single-file photo the archive holds is shown as backed up")
        XCTAssertEqual(loaded.items["phone:live"], .failed("A different original already uses that name."), "a companion rejected for good stays failed")

        // The phone backup uses the same decision.
        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertTrue(backup.contains("permanentCompanionFailures: record.permanentCompanionFailures"))
        XCTAssertTrue(backup.contains("record.permanentCompanionFailures.insert(item.photoID)"))
        XCTAssertTrue(backup.contains("record.permanentCompanionFailures.remove(item.photoID)"))
        XCTAssertFalse(backup.contains("if case .failed = record.items[item.photoID] { continue }"))
    }

    /// A photo the phone backup stored shows as backed up before the ledger refresh catches up.
    @MainActor
    func testAPhotoThePhoneBackupStoredShowsBackedUpBeforeTheLedgerRefresh() {
        let board = BackupBoard()
        board.set(showsBadges: true)
        let photo = PhoneAssetInfo(localID: "fresh", created: CaptureDate.parseExif("2026-12-25 10:00:00"), isVideo: false).libraryPhoto(day: "2026-12-25")
        var record = PhoneBackupRecord()
        record.items[photo.id] = .backedUp
        board.setPhoneBackup(record)

        board.set(statuses: [photo.id: .onlyOnPhone], counts: BackupCounts())
        XCTAssertEqual(board.badge(for: photo), .backedUp, "the viewer shows the green backed-up badge")
        XCTAssertNil(board.tileBadge(for: photo), "the grid tile drops the yellow phone badge")

        board.set(statuses: [:], counts: BackupCounts())
        XCTAssertEqual(board.badge(for: photo), .backedUp, "a photo not checked yet is backed up once the phone backup stored it")
        XCTAssertNil(board.tileBadge(for: photo))

        // A photo the phone backup has not stored keeps its own status.
        let waiting = PhoneAssetInfo(localID: "waiting", created: CaptureDate.parseExif("2026-12-25 11:00:00"), isVideo: false).libraryPhoto(day: "2026-12-25")
        board.set(statuses: [waiting.id: .onlyOnPhone], counts: BackupCounts())
        XCTAssertEqual(board.badge(for: waiting), .onlyOnPhone)
        XCTAssertEqual(board.tileBadge(for: waiting), .onlyOnPhone)
    }

    /// Bugbot 4: "Back up now" tapped before pairing is kept.
    func testAManualBackupRequestWaitsForPairing() throws {
        XCTAssertFalse(PhoneBackupRules.manualRequestConsumed(paired: false))
        XCTAssertTrue(PhoneBackupRules.manualRequestConsumed(paired: true))
        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertFalse(backup.contains("let manual = manualRequested\n        manualRequested = false"), "the request is not cleared before the pairing check")
    }

    /// Bugbot 5: photos waiting for Wi-Fi are marked failed when the pass stops.
    func testStoppedPhotosWaitingForWifiAreMarkedFailed() {
        XCTAssertTrue(PhoneBackupRules.isQueued(.queued(nil)))
        XCTAssertTrue(PhoneBackupRules.isQueued(.queued("Waiting for Wi-Fi.")))
        XCTAssertFalse(PhoneBackupRules.isQueued(.backingUp))
        XCTAssertFalse(PhoneBackupRules.isQueued(.backedUp))
        XCTAssertFalse(PhoneBackupRules.isQueued(nil))
    }

    /// Bugbot 8: exported originals are removed when an export or upload fails.
    func testFailedExportsAndUploadsRemoveTemporaryOriginals() throws {
        let backup = try source("iOS/PhoneBackup.swift")
        XCTAssertTrue(backup.contains("Earlier resources of this asset were already written; remove them too."))
        XCTAssertTrue(backup.contains("Every exported original leaves the temporary folder"))
    }

    /// Bugbot 9: the newest explicit Source choice wins over a stale cache.
    func testTheNewestSourceChoiceDecidesWhetherThePhoneSends() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-source-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let cached = dir.appendingPathComponent(PairedPhoneCache.fileName)
        let local = dir.appendingPathComponent(DeviceRoleStore.fileName)
        try Data(#"{"device_id":"PHONE-1","roles":{"source":false,"viewer":true,"archive":false}}"#.utf8).write(to: cached)
        try Data(#"{"roles":{"source":true,"viewer":true,"archive":false}}"#.utf8).write(to: local)
        let old = Date(timeIntervalSince1970: 1_000_000)
        try FileManager.default.setAttributes([.modificationDate: old], ofItemAtPath: cached.path)
        XCTAssertEqual(PhoneBackupRules.sourceRole(directory: dir, ownDeviceID: "PHONE-1"), true, "a stale cached Source-off does not block backup")

        // A newer record from the library computer, changed on another device, wins.
        try FileManager.default.setAttributes([.modificationDate: old], ofItemAtPath: local.path)
        try FileManager.default.setAttributes([.modificationDate: old.addingTimeInterval(60)], ofItemAtPath: cached.path)
        XCTAssertEqual(PhoneBackupRules.sourceRole(directory: dir, ownDeviceID: "PHONE-1"), false)

        // An edit made on this phone that has not synced yet is the latest choice.
        let edit = PendingRoleEdit(targetID: "PHONE-1", baseVersion: 1, roles: DeviceRoles(archive: false, source: true, viewer: true), deviceName: "", deviceType: "iphone")
        try PendingRoleEdits.enqueue(edit, directory: dir)
        XCTAssertEqual(PhoneBackupRules.sourceRole(directory: dir, ownDeviceID: "PHONE-1"), true)
        XCTAssertEqual(PhoneBackupRules.sourceRole(directory: dir, ownDeviceID: "OTHER"), false, "an edit for another device does not apply")
    }

    /// Bugbot 10: messages read the library computer's current name.
    func testUnreachableMessagesFollowTheCurrentLibraryComputerName() throws {
        for file in ["Shared/MediaPlayback.swift", "Shared/PlaceCluster.swift"] {
            let text = try source(file)
            XCTAssertFalse(text.contains("static let macUnreachable"), file)
            XCTAssertFalse(text.contains("static let photosUnreachable"), file)
        }
        XCTAssertTrue(VideoCopy.macUnreachable.contains(ConnectionCopy.host(LibraryHostName.paired())))
    }
}
