// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

/// The iPhone Upload Queue: grouping, ordering, notes, and the summary row words.
final class UploadQueueTests: XCTestCase {
    private func photo(_ id: String, name: String = "Photo", day: String, date: Date?, kind: String = "photo", types: [String] = []) -> LibraryPhoto {
        LibraryPhoto(
            id: id,
            name: name,
            date: date,
            day: day,
            fileURL: nil,
            assetLocalID: String(id.dropFirst("phone:".count)),
            kind: kind,
            mediaTypes: types
        )
    }

    private let t0 = Date(timeIntervalSince1970: 1_700_000_000)

    func testGroupsInPriorityOrderAndLeavesOutBackedUpItems() {
        var record = PhoneBackupRecord()
        record.items = [
            "phone:a": .queued(nil),
            "phone:b": .backedUp,
            "phone:c": .failed("The archive could not be reached."),
            "phone:d": .backingUp,
            "phone:e": .queued("Waiting for Wi-Fi."),
        ]
        let snap = UploadQueue.snapshot(record: record, photos: [])
        XCTAssertEqual(snap.sections.map(\.group), [.backingUp, .failed, .queued])
        XCTAssertEqual(snap.backingUp.map(\.id), ["phone:d"])
        XCTAssertEqual(snap.failed.map(\.id), ["phone:c"])
        XCTAssertEqual(Set(snap.queued.map(\.id)), ["phone:a", "phone:e"])
        XCTAssertEqual(snap.backingUpCount, 1)
        XCTAssertEqual(snap.failedCount, 1)
        XCTAssertEqual(snap.queuedCount, 2)
        XCTAssertFalse(snap.isEmpty)
    }

    func testEmptySectionsAreLeftOutAndEmptyQueueIsEmpty() {
        var record = PhoneBackupRecord()
        record.items = ["phone:a": .queued(nil), "phone:b": .backedUp]
        let snap = UploadQueue.snapshot(record: record, photos: [])
        XCTAssertEqual(snap.sections.map(\.group), [.queued])

        var done = PhoneBackupRecord()
        done.items = ["phone:b": .backedUp]
        let empty = UploadQueue.snapshot(record: done, photos: [])
        XCTAssertTrue(empty.isEmpty)
        XCTAssertTrue(empty.sections.isEmpty)
    }

    func testNewestCaptureFirstAndUndatedLast() {
        var record = PhoneBackupRecord()
        record.items = [
            "phone:old": .queued(nil),
            "phone:new": .queued(nil),
            "phone:undated": .queued(nil),
            "phone:mid": .queued(nil),
        ]
        let photos = [
            photo("phone:old", day: "2023-01-01", date: t0),
            photo("phone:new", day: "2025-01-01", date: t0.addingTimeInterval(86_400 * 700)),
            photo("phone:undated", day: "", date: nil),
            photo("phone:mid", day: "2024-01-01", date: t0.addingTimeInterval(86_400 * 300)),
        ]
        let snap = UploadQueue.snapshot(record: record, photos: photos)
        XCTAssertEqual(snap.queued.map(\.id), ["phone:new", "phone:mid", "phone:old", "phone:undated"])
    }

    func testFailedRowsCarryTheirReasonAndQueuedRowsTheirWaitingNote() {
        var record = PhoneBackupRecord()
        record.problem = "This iPhone is not paired with your library computer."
        record.items = [
            "phone:f": .failed("The original could not be read from Photos."),
            "phone:g": .failed(""),
            "phone:w": .queued("Waiting for Wi-Fi."),
            "phone:q": .queued(nil),
        ]
        let snap = UploadQueue.snapshot(record: record, photos: [])
        let failed = Dictionary(uniqueKeysWithValues: snap.failed.map { ($0.id, $0.note) })
        XCTAssertEqual(failed["phone:f"], "The original could not be read from Photos.")
        XCTAssertEqual(failed["phone:g"], "The backup did not finish.")
        let queued = Dictionary(uniqueKeysWithValues: snap.queued.map { ($0.id, $0.note) })
        XCTAssertEqual(queued["phone:w"], "Waiting for Wi-Fi.")
        XCTAssertEqual(queued["phone:q"], .some(nil))
        XCTAssertEqual(snap.problem, "This iPhone is not paired with your library computer.")
    }

    func testRowsShowFilenameOrKindWithCaptureDateAndMediaKind() {
        var record = PhoneBackupRecord()
        record.items = [
            "phone:p": .queued(nil),
            "phone:v": .backingUp,
            "phone:l": .failed("x"),
            "phone:n": .queued(nil),
            "lib:file": .queued(nil),
        ]
        let photos = [
            photo("phone:p", day: "2023-11-14", date: t0),
            photo("phone:v", name: "Video", day: "2023-11-14", date: t0, kind: "video"),
            photo("phone:l", day: "2023-11-14", date: t0, types: ["live_photos"]),
            LibraryPhoto(id: "lib:file", name: "scan-0001.jpg", date: t0, day: "2023-11-14", fileURL: nil, assetLocalID: nil),
        ]
        let snap = UploadQueue.snapshot(record: record, photos: photos)
        let all = Dictionary(uniqueKeysWithValues: (snap.queued + snap.backingUp + snap.failed).map { ($0.id, $0) })
        XCTAssertEqual(all["phone:p"]?.title, "Photo")
        XCTAssertEqual(all["phone:v"]?.title, "Video")
        XCTAssertTrue(all["phone:v"]?.detail.hasSuffix(" · Video") ?? false, all["phone:v"]?.detail ?? "")
        XCTAssertEqual(all["phone:l"]?.title, "Live Photo")
        XCTAssertEqual(all["lib:file"]?.title, "scan-0001.jpg")
        XCTAssertEqual(all["phone:n"]?.title, "Photo")
        XCTAssertEqual(all["phone:n"]?.detail, "No longer listed on this iPhone")
        XCTAssertNil(all["phone:n"]?.photo)
        XCTAssertNotNil(all["phone:p"]?.photo)
    }

    func testRetryActionsFollowTheQueueState() {
        var record = PhoneBackupRecord()
        record.items = ["phone:a": .queued(nil)]
        var snap = UploadQueue.snapshot(record: record, photos: [])
        XCTAssertFalse(snap.showsRetryFailed)
        XCTAssertTrue(snap.showsBackUpNow)

        record.items["phone:b"] = .failed("no")
        snap = UploadQueue.snapshot(record: record, photos: [])
        XCTAssertTrue(snap.showsRetryFailed)

        var idle = PhoneBackupRecord()
        idle.items = ["phone:z": .backedUp]
        snap = UploadQueue.snapshot(record: idle, photos: [])
        XCTAssertFalse(snap.showsBackUpNow)
        idle.automatic = false
        snap = UploadQueue.snapshot(record: idle, photos: [])
        XCTAssertTrue(snap.showsBackUpNow, "with automatic backup off, Back up now stays available")
    }

    func testSummaryRowStaysReachableWhenNothingIsWaiting() {
        var record = PhoneBackupRecord()
        record.items = ["phone:z": .backedUp]
        XCTAssertEqual(UploadQueue.summaryRowText(record: record), "All backed up · View upload queue")
        record.automatic = false
        XCTAssertEqual(UploadQueue.summaryRowText(record: record), "View upload queue")
        record.automatic = true
        record.problem = "This iPhone is not paired with your library computer."
        XCTAssertEqual(UploadQueue.summaryRowText(record: record), "View upload queue")
        var stopped = UploadQueue.snapshot(record: record, photos: [])
        XCTAssertEqual(UploadQueue.emptyDetail(stopped), "Nothing is waiting in the upload queue.")
        record.problem = nil
        stopped = UploadQueue.snapshot(record: record, photos: [])
        XCTAssertEqual(UploadQueue.emptyDetail(stopped), "All photos on this iPhone are backed up.")

        record.items = [
            "phone:a": .queued(nil),
            "phone:b": .queued("Waiting for Wi-Fi."),
            "phone:c": .backingUp,
            "phone:d": .failed("no"),
            "phone:e": .backedUp,
        ]
        XCTAssertEqual(UploadQueue.summaryRowText(record: record), "Queued 2 · Backing up 1 · Failed 1")
        let snap = UploadQueue.snapshot(record: record, photos: [])
        XCTAssertEqual(UploadQueue.headerCounts(snap), "Backing up 1 · Queued 2 · Failed 1")
    }

    // MARK: Rows match this iPhone's own list, not the merged library view

    func testRowsFindPhoneCopiesTheMergedViewLeavesOut() {
        // The Mac already indexes the still of this Live Photo, so the merged view drops the phone copy.
        let live = photo("phone:live", day: "2023-11-14", date: t0, types: ["live_photos"])
        let edit = photo("phone:edit", name: "IMG_0002.HEIC", day: "2023-11-14", date: t0)
        let macStill = LibraryPhoto(id: "mac:live", name: "IMG_0001.HEIC", date: t0, day: "2023-11-14", fileURL: nil, assetLocalID: nil)
        let phonePhotos = [live, edit]
        let mergedShown = CatalogMerge.phoneCopiesNotInArchive(phonePhotos, statuses: [:], shownByMac: ["phone:live", "phone:edit"]) + [macStill]
        XCTAssertFalse(mergedShown.contains { $0.id == "phone:live" }, "the merged view leaves out phone copies the Mac indexes")

        var record = PhoneBackupRecord()
        record.items = [
            "phone:live": .queued("Waiting for Wi-Fi."),
            "phone:edit": .failed("The library computer could not be reached."),
        ]
        let before = UploadQueue.snapshot(record: record, photos: mergedShown)
        XCTAssertEqual(before.queued.first?.detail, "No longer listed on this iPhone")

        let catalog = UploadQueue.localCatalog(phonePhotos: phonePhotos, shown: mergedShown)
        let snap = UploadQueue.snapshot(record: record, photos: catalog)
        XCTAssertEqual(snap.queued.map(\.id), ["phone:live"])
        XCTAssertEqual(snap.queued.first?.photo?.id, "phone:live")
        XCTAssertEqual(snap.queued.first?.title, "Live Photo")
        XCTAssertNotEqual(snap.queued.first?.detail, "No longer listed on this iPhone")
        XCTAssertEqual(snap.failed.first?.photo?.id, "phone:edit")
        XCTAssertEqual(snap.failed.first?.title, "IMG_0002.HEIC")
    }

    func testRowsFindPhonePhotosWhileTheSavedLibraryIsASummary() {
        // In summary mode the merged list is empty, but this iPhone's own list is filled.
        let phonePhotos = [
            photo("phone:a", day: "2023-11-14", date: t0),
            photo("phone:v", name: "Video", day: "2023-11-14", date: t0, kind: "video"),
        ]
        var record = PhoneBackupRecord()
        record.items = ["phone:a": .backingUp, "phone:v": .queued(nil), "phone:gone": .failed("x")]

        let summary = UploadQueue.snapshot(record: record, photos: [])
        XCTAssertTrue((summary.backingUp + summary.queued).allSatisfy { $0.photo == nil })

        let catalog = UploadQueue.localCatalog(phonePhotos: phonePhotos, shown: [])
        let snap = UploadQueue.snapshot(record: record, photos: catalog)
        XCTAssertEqual(snap.backingUp.first?.photo?.id, "phone:a")
        XCTAssertEqual(snap.queued.first?.photo?.id, "phone:v")
        XCTAssertTrue(snap.queued.first?.detail.hasSuffix(" · Video") ?? false)
        // A photo really gone from this iPhone still falls back cleanly.
        XCTAssertNil(snap.failed.first?.photo)
        XCTAssertEqual(snap.failed.first?.detail, "No longer listed on this iPhone")
    }

    func testLocalCatalogKeepsPhoneListFirstAndAddsOtherShownPhotosOnce() {
        let a = photo("phone:a", day: "2023-11-14", date: t0)
        let lib = LibraryPhoto(id: "lib:file", name: "scan-0001.jpg", date: t0, day: "2023-11-14", fileURL: nil, assetLocalID: nil)
        XCTAssertEqual(UploadQueue.localCatalog(phonePhotos: [a], shown: [a, lib]).map(\.id), ["phone:a", "lib:file"])
        // Browsing this iPhone's photos directly: its own list is not merged, the shown list is the phone's.
        XCTAssertEqual(UploadQueue.localCatalog(phonePhotos: [], shown: [a, lib]).map(\.id), ["phone:a", "lib:file"])
    }

    // MARK: Saved preview loads again when the photo arrives

    func testPreviewLoadKeyChangesWhenTheCatalogSuppliesThePhoto() {
        var record = PhoneBackupRecord()
        record.items = ["phone:a": .queued(nil)]
        let missing = UploadQueue.snapshot(record: record, photos: []).queued[0]
        let a = photo("phone:a", day: "2023-11-14", date: t0)
        let found = UploadQueue.snapshot(record: record, photos: [a]).queued[0]
        XCTAssertEqual(missing.id, found.id, "same row, so a key of only the id would not reload")
        XCTAssertNotEqual(UploadQueue.previewLoadKey(for: missing), UploadQueue.previewLoadKey(for: found))
        // The same photo gives the same key, so the row does not reload on unrelated redraws.
        let again = UploadQueue.snapshot(record: record, photos: [a]).queued[0]
        XCTAssertEqual(UploadQueue.previewLoadKey(for: found), UploadQueue.previewLoadKey(for: again))
    }

    func testPreviewLoadKeyFollowsWhichSavedPreviewThePhotoReads() {
        var record = PhoneBackupRecord()
        record.items = ["phone:a": .queued(nil), "lib:file": .queued(nil)]
        let phoneCopy = photo("phone:a", day: "2023-11-14", date: t0)
        let libraryFile = LibraryPhoto(id: "lib:file", name: "scan-0001.jpg", date: t0, day: "2023-11-14", fileURL: nil, assetLocalID: nil)
        let snap = UploadQueue.snapshot(record: record, photos: [phoneCopy, libraryFile])
        let keys = Dictionary(uniqueKeysWithValues: snap.queued.map { ($0.id, UploadQueue.previewLoadKey(for: $0)) })
        XCTAssertEqual(keys["phone:a"], "phone:a|phone:a|phone")
        XCTAssertEqual(keys["lib:file"], "lib:file|lib:file|library")

        // A different queue item never shares a key.
        record.items = ["phone:b": .queued(nil)]
        let other = UploadQueue.snapshot(record: record, photos: []).queued[0]
        record.items = ["phone:a": .queued(nil)]
        let missing = UploadQueue.snapshot(record: record, photos: []).queued[0]
        XCTAssertNotEqual(UploadQueue.previewLoadKey(for: other), UploadQueue.previewLoadKey(for: missing))
    }
}
