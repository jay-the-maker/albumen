// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class BackupReplyAndNetworkTests: XCTestCase {
    private let sha = String(repeating: "ab", count: 32)

    private func body(_ text: String) -> Data { Data(text.utf8) }

    func testCreated201WithFingerprintIsStored() {
        let reply = PhoneBackupUploadReply.read(
            code: 201,
            body: body("{\"status\":\"stored\",\"sha256\":\"\(sha)\"}"),
            headerSha: nil
        )
        XCTAssertEqual(reply, .stored(serverSha: sha))
    }

    func testAlreadyPresent200WithFingerprintIsStored() {
        let reply = PhoneBackupUploadReply.read(
            code: 200,
            body: body("{\"status\":\"already_present\",\"sha256\":\"\(sha.uppercased())\"}"),
            headerSha: nil
        )
        XCTAssertEqual(reply, .stored(serverSha: sha))
    }

    func testCreated201WithoutBodyUsesVerifiedHeader() {
        let reply = PhoneBackupUploadReply.read(code: 201, body: Data(), headerSha: sha)
        XCTAssertEqual(reply, .stored(serverSha: sha))
    }

    func testCreated201WithoutAnyFingerprintAwaitsConfirmation() {
        XCTAssertEqual(PhoneBackupUploadReply.read(code: 201, body: Data(), headerSha: nil), .storedWithoutFingerprint)
        XCTAssertEqual(PhoneBackupUploadReply.read(code: 200, body: body("not json"), headerSha: "short"), .storedWithoutFingerprint)
    }

    func testConflict409IsRejected() {
        let reply = PhoneBackupUploadReply.read(
            code: 409,
            body: body("{\"error\":\"A different original already uses that name.\"}"),
            headerSha: sha
        )
        XCTAssertEqual(reply, .rejected)
    }

    func testMismatch422IsRejected() {
        XCTAssertEqual(PhoneBackupUploadReply.read(code: 422, body: Data(), headerSha: nil), .rejected)
    }

    func testOldFailureFrom201IsRecognized() {
        XCTAssertTrue(PhoneBackupUploadReply.failureReasonIsStoredStatus("Jay\u{2019}s Mac mini answered 201."))
        XCTAssertTrue(PhoneBackupUploadReply.failureReasonIsStoredStatus("Mac answered 200: ok"))
        XCTAssertFalse(PhoneBackupUploadReply.failureReasonIsStoredStatus("Mac answered 500."))
        XCTAssertFalse(PhoneBackupUploadReply.failureReasonIsStoredStatus("The network connection was lost."))
    }

    func testQueuedNotesFollowTheNetwork() {
        let wifi = BackupNetworkPath(isSatisfied: true, usesWiFi: true, usesCellular: false, usesWired: false, isExpensive: false, isConstrained: false)
        let cellular = BackupNetworkPath(isSatisfied: true, usesWiFi: false, usesCellular: true, usesWired: false, isExpensive: true, isConstrained: false)
        let onWifi = BackupNetworkPolicy.evaluate(path: wifi, allowCellular: false, manual: false)
        let onCellular = BackupNetworkPolicy.evaluate(path: cellular, allowCellular: false, manual: false)
        XCTAssertEqual(onWifi, .allowed)

        var record = PhoneBackupRecord()
        record.items["a"] = .queued(BackupNetworkPolicy.waitingCellularOff)
        record.items["b"] = .queued(BackupNetworkPolicy.waitingCellularOff)
        record.items["c"] = .queued("Waiting for an archive folder on Mac.")
        record.items["d"] = .backedUp
        record.items["e"] = .failed("answered 201")

        XCTAssertEqual(BackupQueueNetworkNotes.refresh(&record, decision: onWifi), 2)
        XCTAssertEqual(record.items["a"], .queued(nil))
        XCTAssertEqual(record.items["b"], .queued(nil))
        XCTAssertEqual(record.items["c"], .queued("Waiting for an archive folder on Mac."))
        XCTAssertEqual(record.items["d"], .backedUp)
        XCTAssertEqual(record.items["e"], .failed("answered 201"))

        XCTAssertEqual(BackupQueueNetworkNotes.refresh(&record, decision: onCellular), 2)
        XCTAssertEqual(record.items["a"], .queued(BackupNetworkPolicy.waitingCellularOff))
        XCTAssertEqual(record.items["c"], .queued("Waiting for an archive folder on Mac."))

        XCTAssertEqual(BackupQueueNetworkNotes.refresh(&record, decision: onWifi), 2)
        XCTAssertEqual(record.items["a"], .queued(nil))
        XCTAssertEqual(record.items["b"], .queued(nil))
    }
}
