// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class BackupStatusTests: XCTestCase {
    private let sha = String(repeating: "ab", count: 32)
    private let other = String(repeating: "cd", count: 32)

    private func fp(_ sha: String?, onPhone: Bool = true) -> PhoneFingerprint {
        PhoneFingerprint(sha256: sha, bytes: 10, modifiedMs: 1, originalOnPhone: onPhone)
    }

    func testBackedUpNeedsAFullHashMatchWithTheLedger() {
        let ledger = BackupLedgerKnowledge(present: [sha], absent: [other], checkedAtMs: 1)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(sha), ledger: ledger), .backedUp)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(sha.uppercased()), ledger: ledger), .backedUp)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(other), ledger: ledger), .onlyOnPhone)
    }

    func testNoFingerprintOrNoAnswerIsCheckingNeverBackedUp() {
        let empty = BackupLedgerKnowledge()
        XCTAssertEqual(BackupClassifier.status(fingerprint: nil, ledger: empty), .checking)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(nil), ledger: empty), .checking)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(sha), ledger: empty), .checking)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp("abc"), ledger: BackupLedgerKnowledge(present: ["abc"])), .checking)
    }

    func testOriginalNotOnPhoneIsNamedHonestly() {
        let ledger = BackupLedgerKnowledge(present: [sha])
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(nil, onPhone: false), ledger: ledger), .iCloudOnly)
    }

    func testLedgerRecordKeepsAPresentAnswerSticky() {
        var ledger = BackupLedgerKnowledge()
        ledger.record(asked: [sha, other], present: [sha], at: 5)
        XCTAssertEqual(ledger.present, [sha])
        XCTAssertEqual(ledger.absent, [other])
        ledger.record(asked: [sha, other], present: [other], at: 6)
        XCTAssertEqual(ledger.present, [sha, other])
        XCTAssertTrue(ledger.absent.isEmpty)
        XCTAssertEqual(ledger.checkedAtMs, 6)
    }

    func testHashesToAskSkipsWhatTheArchiveAlreadyHas() {
        let prints = ["a": fp(sha), "b": fp(other), "c": fp(nil), "d": fp(nil, onPhone: false)]
        let ledger = BackupLedgerKnowledge(present: [sha], absent: [other])
        XCTAssertEqual(BackupClassifier.hashesToAsk(fingerprints: prints, ledger: ledger, includeAbsent: false), [])
        // The periodic check asks again about a ledger copy until the library index holds it.
        XCTAssertEqual(Set(BackupClassifier.hashesToAsk(fingerprints: prints, ledger: ledger, includeAbsent: true)), [sha, other])
        var indexed = ledger
        indexed.recordLibraryIndex(asked: [sha], indexed: [sha])
        XCTAssertEqual(BackupClassifier.hashesToAsk(fingerprints: prints, ledger: indexed, includeAbsent: true), [other])
    }

    func testCountsAndSummaryLine() {
        let counts = BackupCounts.make(
            phone: [.onlyOnPhone, .onlyOnPhone, .backedUp, .checking, .iCloudOnly],
            onMacOnly: 340_000
        )
        XCTAssertEqual(counts.onlyOnPhone, 2)
        XCTAssertEqual(counts.phoneTotal, 5)
        XCTAssertEqual(
            counts.summaryLine,
            "2 on this iPhone, not yet backed up · 1 backed up and verified · 340,000 on the Mac only · 1 not checked yet · 1 in iCloud only"
        )
        XCTAssertEqual(BackupCounts().summaryLine, "")
    }

    func testStoresRoundTrip() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("backup-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let prints = ["x": fp(sha), "y": fp(nil, onPhone: false), "z": fp(nil)]
        try PhoneBackupStore.saveFingerprints(prints, directory: dir)
        XCTAssertEqual(PhoneBackupStore.loadFingerprints(directory: dir), prints)
        let ledger = BackupLedgerKnowledge(present: [sha], indexPresent: [sha], absent: [other], indexComplete: true, checkedAtMs: 9)
        try PhoneBackupStore.saveLedger(ledger, directory: dir)
        XCTAssertEqual(PhoneBackupStore.loadLedger(directory: dir), ledger)
        XCTAssertTrue(PhoneBackupStore.loadFingerprints(directory: dir.appendingPathComponent("none")).isEmpty)
    }

    func testPhoneIDsNeverCollideWithMacPaths() {
        let id = PhoneAssetInfo.photoID(localID: "ABC/L0/001")
        XCTAssertEqual(PhoneAssetInfo.localID(fromPhotoID: id), "ABC/L0/001")
        XCTAssertNil(PhoneAssetInfo.localID(fromPhotoID: "2026/2026-12-08/IMG_1.HEIC"))
    }

    private func mac(_ day: String, _ name: String) -> LibraryPhoto {
        LibraryPhoto(id: "\(day)/\(name)", name: name, date: CaptureDate.parseExif("\(day) 10:00:00"), day: day, fileURL: nil, assetLocalID: nil)
    }

    private func phone(_ day: String, _ id: String, video: Bool = false) -> LibraryPhoto {
        PhoneAssetInfo(localID: id, created: CaptureDate.parseExif("\(day) 12:00:00"), isVideo: video).libraryPhoto(day: day)
    }

    func testMergeFullCatalogJoinsSameDayAndInsertsNewDaysInOrder() {
        let base = LibraryCatalogBuilder.grouped([mac("2026-12-08", "a"), mac("2026-12-06", "b")])
        let merged = CatalogMerge.adding(
            [phone("2026-12-08", "p1"), phone("2026-12-12", "p2"), phone("2026-12-07", "p3", video: true)],
            to: base,
            detail: .full
        )
        XCTAssertEqual(merged.events.map(\.day), ["2026-12-12", "2026-12-08", "2026-12-07", "2026-12-06"])
        XCTAssertEqual(merged.photos.count, 5)
        XCTAssertEqual(merged.byDay["2026-12-08"]?.count, 2)
        XCTAssertEqual(merged.byDay["2026-12-08"]?.first?.assetLocalID, "p1")
        XCTAssertEqual(merged.photos.map(\.id), merged.events.flatMap { $0.photos.map(\.id) })
        XCTAssertEqual(merged.byDay["2026-12-07"]?.first?.mediaTypes, ["videos"])
        XCTAssertEqual(base.photos.count, 2, "the Mac's own catalog is not changed")
    }

    func testMergeSummaryAddsCountsWithoutPhotos() {
        let base = LibraryCatalogSnapshot(
            photos: [],
            events: [LibraryEvent(day: "2026-12-08", cover: mac("2026-12-08", "a"), count: 10, mixed: false)],
            byDay: [:]
        )
        let merged = CatalogMerge.adding([phone("2026-12-08", "p1"), phone("2026-12-09", "p2")], to: base, detail: .summary)
        XCTAssertEqual(merged.events.map(\.day), ["2026-12-09", "2026-12-08"])
        XCTAssertEqual(merged.events[1].summaryCount, 11)
        XCTAssertEqual(merged.events[1].photos.first?.assetLocalID, nil, "the Mac cover stays")
        XCTAssertEqual(merged.events[0].summaryCount, 1)
        XCTAssertTrue(merged.photos.isEmpty)
    }


    func testCombinedLibraryShowsAnArchivedPhonePhotoOnce() {
        let base = LibraryCatalogBuilder.grouped([mac("2026-12-08", "a")])
        let archived = phone("2026-12-08", "p1")
        let onlyPhone = phone("2026-12-09", "p2")
        let statuses: [String: BackupStatus] = [archived.id: .backedUp, onlyPhone.id: .onlyOnPhone]
        // The Mac's library index holds the archived copy, so the Mac copy stands in for it.
        let shown = CatalogMerge.phoneCopiesNotInArchive([archived, onlyPhone], statuses: statuses, shownByMac: [archived.id])
        XCTAssertEqual(shown.map(\.id), [onlyPhone.id])
        let merged = CatalogMerge.adding(shown, to: base, detail: .full)
        XCTAssertEqual(merged.photos.count, 2)
        XCTAssertFalse(merged.photos.contains(where: { $0.id == archived.id }))
        XCTAssertTrue(merged.photos.contains(where: { $0.id == onlyPhone.id }))
        XCTAssertEqual(base.photos.count, 1, "the Mac copy stays")
    }

    func testMergeWithNoPhonePhotosReturnsTheBase() {
        let base = LibraryCatalogBuilder.grouped([mac("2026-12-08", "a")])
        XCTAssertEqual(CatalogMerge.adding([], to: base, detail: .full).photos.count, 1)
    }

    @MainActor
    func testBoardGivesEveryItemOneBadgeOnlyWhileThePhoneIsMerged() {
        let board = BackupBoard()
        let macItem = mac("2026-12-08", "a")
        let phoneItem = phone("2026-12-08", "p1")
        XCTAssertNil(board.badge(for: macItem), "no badges before the iPhone's photos are in the view")
        board.set(showsBadges: true)
        XCTAssertEqual(board.badge(for: macItem), .onMacOnly)
        XCTAssertEqual(board.badge(for: phoneItem), .checking, "never backed up until the ledger says so")
        board.set(statuses: [phoneItem.id: .backedUp], counts: BackupCounts(backedUp: 1))
        XCTAssertEqual(board.badge(for: phoneItem), .backedUp)
        XCTAssertEqual(board.counts.backedUp, 1)
        board.clear()
        XCTAssertNil(board.badge(for: phoneItem))
    }

    func testAnUnfinishedLibraryIndexNeverSaysNotBackedUp() {
        var ledger = BackupLedgerKnowledge()
        ledger.record(asked: [sha], present: [], indexComplete: false, at: 1)
        XCTAssertTrue(ledger.absent.isEmpty)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(sha), ledger: ledger), .checking)
        XCTAssertEqual(BackupClassifier.hashesToAsk(fingerprints: ["a": fp(sha)], ledger: ledger, includeAbsent: false), [sha])
        ledger.record(asked: [sha], present: [], indexComplete: true, at: 2)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(sha), ledger: ledger), .onlyOnPhone)
    }

    func testALibraryIndexMatchIsBackedUpAndIsAskedAboutAgain() {
        var ledger = BackupLedgerKnowledge()
        ledger.record(asked: [sha], present: [sha], ledger: [], indexComplete: true, at: 1)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(sha), ledger: ledger), .backedUp)
        XCTAssertTrue(ledger.indexPresent.contains(sha))
        let prints = ["a": fp(sha)]
        XCTAssertEqual(BackupClassifier.hashesToAsk(fingerprints: prints, ledger: ledger, includeAbsent: false), [])
        XCTAssertEqual(BackupClassifier.hashesToAsk(fingerprints: prints, ledger: ledger, includeAbsent: true), [sha])
        ledger.record(asked: [sha], present: [], indexComplete: true, at: 2)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(sha), ledger: ledger), .onlyOnPhone, "a file that left the library is no longer a copy")
    }

    func testAnUploadLedgerAnswerStaysEvenWhenTheIndexLaterLosesIt() {
        var ledger = BackupLedgerKnowledge()
        ledger.record(asked: [sha], present: [sha], ledger: [sha], indexComplete: true, at: 1)
        ledger.record(asked: [sha], present: [], indexComplete: true, at: 2)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(sha), ledger: ledger), .backedUp)
        XCTAssertTrue(ledger.indexPresent.isEmpty)
    }

    func testAnOldAnswerThatPredatesAFinishedIndexIsNotTrustedForNotBackedUp() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("backup-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let old = ["v": 1, "checked_at_ms": 3, "present": [sha], "absent": [other]] as [String: Any]
        try JSONSerialization.data(withJSONObject: old).write(to: dir.appendingPathComponent(PhoneBackupStore.ledgerFile))
        let loaded = PhoneBackupStore.loadLedger(directory: dir)
        XCTAssertEqual(loaded.present, [sha])
        XCTAssertTrue(loaded.absent.isEmpty)
        XCTAssertEqual(BackupClassifier.status(fingerprint: fp(other), ledger: loaded), .checking)
    }

    func testIndexProgressWordsForThePhoneAndTheMac() {
        let object: [String: Any] = ["total": 344_585, "fingerprinted": 141_280, "complete": false, "running": true, "index_bytes": 1000]
        let progress = FingerprintProgress(json: object)
        XCTAssertEqual(progress?.percent, 41)
        XCTAssertEqual(progress?.phoneLine, "Checking your library: 41% fingerprinted")
        XCTAssertEqual(progress?.macLine, "Checking your library: 41% fingerprinted · 141,280 of 344,585 files")
        let done = FingerprintProgress(total: 344_585, fingerprinted: 344_585, complete: true, running: false, indexBytes: 33_000_000)
        XCTAssertNil(done.phoneLine)
        XCTAssertEqual(done.percent, 100)
        XCTAssertTrue(done.macLine.hasPrefix("Library fingerprinted: 344,585 files · index "), done.macLine)
        XCTAssertEqual(FingerprintProgress(total: 10, fingerprinted: 10, complete: false).percent, 99, "100% is only for a finished index")
        XCTAssertNil(FingerprintProgress(json: ["unrelated": 1]))
    }

    @MainActor
    func testTheMacReadsTheStatusFileFromTheDataFolder() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("backup-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        XCTAssertNil(FingerprintWatch.read(directory: dir))
        let folder = dir.appendingPathComponent("fingerprints")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let text = "{\"v\":1,\"total\":10,\"fingerprinted\":4,\"complete\":false,\"running\":true,\"index_bytes\":2048}"
        try Data(text.utf8).write(to: folder.appendingPathComponent("status.json"))
        let progress = FingerprintWatch.read(directory: dir)
        XCTAssertEqual(progress, FingerprintProgress(total: 10, fingerprinted: 4, complete: false, running: true, indexBytes: 2048))
    }
}
