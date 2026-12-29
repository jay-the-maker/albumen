// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class BackupNoticeTests: XCTestCase {
    private func assertNotice(
        _ notice: BackupNotice,
        text: String,
        isWarning: Bool,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        XCTAssertFalse(notice.text.isEmpty, "Notice text must not be empty", file: file, line: line)
        XCTAssertLessThanOrEqual(
            notice.text.count,
            BackupNotice.maxLength,
            "Notice '\(notice.text)' exceeds \(BackupNotice.maxLength) characters",
            file: file,
            line: line
        )
        XCTAssertFalse(notice.symbol.isEmpty, "Notice symbol must not be empty", file: file, line: line)
        XCTAssertEqual(notice.text, text, file: file, line: line)
        XCTAssertEqual(notice.isWarning, isWarning, file: file, line: line)
    }

    func testAggregateKnownAndUnknownProblems() {
        let cases: [(String, String)] = [
            (
                "This iPhone is not a Source in Devices & Roles, so it does not send photos.",
                "Backup off: not a Source"
            ),
            ("Waiting for Wi-Fi to back up.", "Backup paused: no Wi-Fi"),
            ("Waiting for a network connection.", "Backup paused: offline"),
            ("Waiting to reconnect to Studio Mac.", "Backup paused: offline"),
            ("Waiting — Low Data Mode is on.", "Backup paused: Low Data Mode"),
            ("Certificate changed. Pair again in Devices & Roles.", "Backup paused: pair again"),
            ("Choose an archive folder on your Mac to resume.", "Backup paused: choose archive"),
            ("Uploaded original failed SHA-256 fingerprint verification.", "Backup failed: verification"),
            (String(repeating: "Arbitrary long diagnostic failure text ", count: 10), "Backup paused")
        ]

        for (raw, expected) in cases {
            var record = PhoneBackupRecord()
            record.problem = raw
            record.items["a"] = .backingUp
            record.items["b"] = .failed("disk full")
            record.items["c"] = .queued("Waiting for Wi-Fi.")
            assertNotice(BackupNotice.make(record: record), text: expected, isWarning: true)
        }
    }

    func testAggregateSendingFailedQueuedAndEmptyPriorities() {
        var sendingOne = PhoneBackupRecord()
        sendingOne.items["a"] = .backingUp
        sendingOne.items["b"] = .failed("timeout")
        sendingOne.items["c"] = .queued("Waiting for Wi-Fi.")
        assertNotice(BackupNotice.make(record: sendingOne), text: "Backing up 1 item", isWarning: false)

        var sendingMany = PhoneBackupRecord()
        sendingMany.items["a"] = .backingUp
        sendingMany.items["b"] = .backingUp
        sendingMany.items["c"] = .backingUp
        assertNotice(BackupNotice.make(record: sendingMany), text: "Backing up 3 items", isWarning: false)

        var failedOne = PhoneBackupRecord()
        failedOne.items["a"] = .failed("server rejected file")
        failedOne.items["b"] = .queued("Waiting for Wi-Fi.")
        assertNotice(BackupNotice.make(record: failedOne), text: "1 failed to back up", isWarning: true)

        var failedMany = PhoneBackupRecord()
        failedMany.items["a"] = .failed("err 1")
        failedMany.items["b"] = .failed("err 2")
        assertNotice(BackupNotice.make(record: failedMany), text: "2 failed to back up", isWarning: true)

        var queuedDefault = PhoneBackupRecord()
        queuedDefault.items["a"] = .queued(nil)
        queuedDefault.items["b"] = .queued("Waiting for its turn.")
        assertNotice(BackupNotice.make(record: queuedDefault), text: "2 waiting to back up", isWarning: false)

        var automaticOffQueued = PhoneBackupRecord()
        automaticOffQueued.automatic = false
        automaticOffQueued.items["a"] = .queued(nil)
        automaticOffQueued.items["b"] = .queued(nil)
        assertNotice(BackupNotice.make(record: automaticOffQueued), text: "2 not backed up", isWarning: false)

        var automaticOffEmpty = PhoneBackupRecord()
        automaticOffEmpty.automatic = false
        assertNotice(BackupNotice.make(record: automaticOffEmpty), text: "Automatic backup is off", isWarning: false)

        var allBackedUp = PhoneBackupRecord()
        allBackedUp.items["a"] = .backedUp
        assertNotice(BackupNotice.make(record: allBackedUp), text: "All backed up", isWarning: false)

        let emptyDefault = PhoneBackupRecord()
        assertNotice(BackupNotice.make(record: emptyDefault), text: "Upload queue", isWarning: false)
    }

    func testAggregateQueuedWaitingReasonsAndDeterministicMixedResolution() {
        let singleReasons: [(String, String, Bool)] = [
            ("Waiting for Wi-Fi.", "Backup paused: no Wi-Fi", true),
            ("Waiting for a network connection.", "Backup paused: offline", true),
            ("Waiting to reconnect to Mac mini.", "Backup paused: offline", true),
            ("Waiting — Low Data Mode is on.", "Backup paused: Low Data Mode", true),
            ("Retrying in 2 minutes.", "Retrying backup soon", false)
        ]

        for (note, expected, isWarning) in singleReasons {
            var record = PhoneBackupRecord()
            record.items["a"] = .queued(note)
            assertNotice(BackupNotice.make(record: record), text: expected, isWarning: isWarning)
        }

        // Most common reason wins over higher-priority minority reason.
        var majority = PhoneBackupRecord()
        majority.items["a"] = .queued("Waiting for Wi-Fi.")
        majority.items["b"] = .queued("Waiting — Low Data Mode is on.")
        majority.items["c"] = .queued("Waiting — Low Data Mode is on.")
        assertNotice(
            BackupNotice.make(record: majority),
            text: "Backup paused: Low Data Mode",
            isWarning: true
        )

        // Tie resolves deterministically regardless of dictionary order.
        var tie = PhoneBackupRecord()
        tie.items["z"] = .queued("Retrying soon.")
        tie.items["a"] = .queued("Waiting for Wi-Fi.")
        assertNotice(
            BackupNotice.make(record: tie),
            text: "Backup paused: no Wi-Fi",
            isWarning: true
        )
    }

    func testLibraryNoticeVisibility() {
        // No problem and no pending/backing-up/failed items -> nil (no permanent row).
        XCTAssertNil(BackupNotice.library(record: PhoneBackupRecord(), counts: BackupCounts()))

        var backedUpRecord = PhoneBackupRecord()
        backedUpRecord.items["a"] = .backedUp
        var backedUpCounts = BackupCounts()
        backedUpCounts.backedUp = 10
        backedUpCounts.onMacOnly = 25
        XCTAssertNil(BackupNotice.library(record: backedUpRecord, counts: backedUpCounts))

        var automaticOffClean = PhoneBackupRecord()
        automaticOffClean.automatic = false
        XCTAssertNil(BackupNotice.library(record: automaticOffClean, counts: backedUpCounts))

        // Problem -> returns make(record:).
        var problemRecord = PhoneBackupRecord()
        problemRecord.problem = "Waiting for Wi-Fi."
        if let notice = BackupNotice.library(record: problemRecord, counts: BackupCounts()) {
            assertNotice(notice, text: "Backup paused: no Wi-Fi", isWarning: true)
        } else {
            XCTFail("Expected library notice when problem is present")
        }

        // Active items in record -> returns make(record:).
        var activeRecord = PhoneBackupRecord()
        activeRecord.items["a"] = .backingUp
        if let notice = BackupNotice.library(record: activeRecord, counts: BackupCounts()) {
            assertNotice(notice, text: "Backing up 1 item", isWarning: false)
        } else {
            XCTFail("Expected library notice when items are backing up")
        }

        // Unqueued phone-only items in counts -> concise pending notice.
        var pendingCounts = BackupCounts()
        pendingCounts.onlyOnPhone = 4
        if let notice = BackupNotice.library(record: PhoneBackupRecord(), counts: pendingCounts) {
            assertNotice(notice, text: "4 waiting to back up", isWarning: false)
        } else {
            XCTFail("Expected library notice when counts.onlyOnPhone > 0")
        }

        if let notice = BackupNotice.library(record: automaticOffClean, counts: pendingCounts) {
            assertNotice(notice, text: "4 not backed up", isWarning: false)
        } else {
            XCTFail("Expected library notice when automatic is off and counts.onlyOnPhone > 0")
        }
    }

    func testViewerNoticesForAllStatusesAndStates() {
        let base = PhoneBackupRecord()

        assertNotice(
            BackupNotice.viewer(status: .backedUp, item: nil, record: base),
            text: "Backed up and verified",
            isWarning: false
        )
        assertNotice(
            BackupNotice.viewer(status: .onMacOnly, item: nil, record: base),
            text: "Saved in archive",
            isWarning: false
        )
        assertNotice(
            BackupNotice.viewer(status: .checking, item: nil, record: base),
            text: "Checking backup",
            isWarning: false
        )
        assertNotice(
            BackupNotice.viewer(status: .iCloudOnly, item: nil, record: base),
            text: "In iCloud",
            isWarning: false
        )

        // .onlyOnPhone with item states
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: .backedUp, record: base),
            text: "Backed up and verified",
            isWarning: false
        )
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: .backingUp, record: base),
            text: "Backing up",
            isWarning: false
        )
        assertNotice(
            BackupNotice.viewer(
                status: .onlyOnPhone,
                item: .failed(String(repeating: "Long server rejection detail ", count: 5)),
                record: base
            ),
            text: "Backup failed",
            isWarning: true
        )
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: .queued("Waiting for Wi-Fi."), record: base),
            text: "Backup paused: no Wi-Fi",
            isWarning: true
        )
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: .queued("Waiting for a network connection."), record: base),
            text: "Backup paused: offline",
            isWarning: true
        )
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: .queued("Waiting — Low Data Mode is on."), record: base),
            text: "Backup paused: Low Data Mode",
            isWarning: true
        )
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: .queued("Retrying in 45s."), record: base),
            text: "Retrying backup soon",
            isWarning: false
        )
        assertNotice(
            BackupNotice.viewer(
                status: .onlyOnPhone,
                item: .queued(String(repeating: "Arbitrary queued note ", count: 6)),
                record: base
            ),
            text: "Queued for backup",
            isWarning: false
        )
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: .queued(nil), record: base),
            text: "Queued for backup",
            isWarning: false
        )

        // .onlyOnPhone with no item
        var withProblem = PhoneBackupRecord()
        withProblem.problem = "Choose an archive folder on your Mac."
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: nil, record: withProblem),
            text: "Backup paused: choose archive",
            isWarning: true
        )

        var withUnknownProblem = PhoneBackupRecord()
        withUnknownProblem.problem = String(repeating: "Unknown long problem ", count: 10)
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: nil, record: withUnknownProblem),
            text: "Backup paused",
            isWarning: true
        )

        var automaticOff = PhoneBackupRecord()
        automaticOff.automatic = false
        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: nil, record: automaticOff),
            text: "Only on this iPhone",
            isWarning: false
        )

        assertNotice(
            BackupNotice.viewer(status: .onlyOnPhone, item: nil, record: base),
            text: "Queued for backup",
            isWarning: false
        )
    }

    func testHugeCountsStayWithinFortyCharacters() {
        let hugeCounts = [Int(Int32.max), Int.max]
        for count in hugeCounts {
            let sending = BackupNotice.aggregate(
                problem: nil,
                automatic: true,
                sending: count,
                failed: 0,
                queued: 0,
                queuedNotes: [],
                backedUp: 0
            )
            XCTAssertFalse(sending.text.isEmpty)
            XCTAssertLessThanOrEqual(sending.text.count, BackupNotice.maxLength)
            XCTAssertFalse(sending.isWarning)

            let failed = BackupNotice.aggregate(
                problem: nil,
                automatic: true,
                sending: 0,
                failed: count,
                queued: 0,
                queuedNotes: [],
                backedUp: 0
            )
            XCTAssertFalse(failed.text.isEmpty)
            XCTAssertLessThanOrEqual(failed.text.count, BackupNotice.maxLength)
            XCTAssertTrue(failed.isWarning)

            let waiting = BackupNotice.aggregate(
                problem: nil,
                automatic: true,
                sending: 0,
                failed: 0,
                queued: count,
                queuedNotes: [],
                backedUp: 0
            )
            XCTAssertFalse(waiting.text.isEmpty)
            XCTAssertLessThanOrEqual(waiting.text.count, BackupNotice.maxLength)
            XCTAssertFalse(waiting.isWarning)

            let notBackedUp = BackupNotice.aggregate(
                problem: nil,
                automatic: false,
                sending: 0,
                failed: 0,
                queued: count,
                queuedNotes: [],
                backedUp: 0
            )
            XCTAssertFalse(notBackedUp.text.isEmpty)
            XCTAssertLessThanOrEqual(notBackedUp.text.count, BackupNotice.maxLength)
            XCTAssertFalse(notBackedUp.isWarning)

            var backupCounts = BackupCounts()
            backupCounts.onlyOnPhone = count
            let libraryWaiting = BackupNotice.library(record: PhoneBackupRecord(), counts: backupCounts)
            XCTAssertNotNil(libraryWaiting)
            XCTAssertLessThanOrEqual(libraryWaiting?.text.count ?? Int.max, BackupNotice.maxLength)

            var manualRecord = PhoneBackupRecord()
            manualRecord.automatic = false
            let libraryManual = BackupNotice.library(record: manualRecord, counts: backupCounts)
            XCTAssertNotNil(libraryManual)
            XCTAssertLessThanOrEqual(libraryManual?.text.count ?? Int.max, BackupNotice.maxLength)
        }
    }
}
