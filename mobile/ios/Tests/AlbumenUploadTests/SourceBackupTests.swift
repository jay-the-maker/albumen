// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenUpload

final class SourceBackupTests: XCTestCase {
    func testBackupWaitsForAnArchiveDirectoryThenCountsConfirmedOriginals() {
        var backup = SourceBackupController()
        XCTAssertNil(
            backup.configure(source: false, archive: true, macName: "Studio Mac", archiveDirectory: "/archives")
        )
        XCTAssertEqual(
            backup.configure(source: true, archive: true, macName: "Studio Mac", archiveDirectory: nil),
            "Choose an archive directory on Studio Mac to start backing up"
        )
        XCTAssertEqual(backup.phase, .needsArchive(macName: "Studio Mac"))
        XCTAssertEqual(
            backup.configure(source: true, archive: true, macName: "Studio Mac", archiveDirectory: "/archives/photos"),
            "Backed up (0 items)"
        )
        let files = [
            BackupFile(localID: "a", filename: "a.jpg", sha256: "aaa"),
            BackupFile(localID: "b", filename: "b.jpg", sha256: "bbb"),
            BackupFile(localID: "a", filename: "a.jpg.AAE", sha256: "ccc", isAdjustment: true),
        ]
        backup.notePresent(["AAA"])
        let waiting = backup.begin(files)
        XCTAssertEqual(waiting.map(\.sha256), ["bbb", "ccc"])
        XCTAssertEqual(backup.statusLine, "Backing up 1 of 3…")
        XCTAssertFalse(backup.confirm(localSha: "bbb", serverSha: "nope"))
        XCTAssertTrue(backup.confirm(localSha: "BBB", serverSha: "bbb"))
        XCTAssertTrue(backup.confirm(localSha: "ccc", serverSha: "CCC"))
        backup.finish()
        XCTAssertEqual(backup.phase, .ready(backedUp: 3))
        XCTAssertEqual(backup.statusLine, "Backed up (3 items)")
        XCTAssertTrue(backup.pending(files).isEmpty)
        XCTAssertEqual(BackupFile.adjustmentName(for: "IMG_0001.JPG"), "IMG_0001.JPG.AAE")
        let body = OriginalUpload.checkBody(hashes: ["aaa"])
        XCTAssertNotNil(body)
        let present = OriginalUpload.presentHashes(from: Data("{\"present\":[\"aaa\"]}".utf8))
        XCTAssertEqual(present, ["aaa"])
    }
}
