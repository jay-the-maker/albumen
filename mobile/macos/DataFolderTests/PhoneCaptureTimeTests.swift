// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class PhoneCaptureTimeTests: XCTestCase {
    /// The upload carries the photo library creation date, with the phone's UTC offset.
    func testUploadCarriesTheCreationDate() throws {
        // 2026-12-25 04:05:29 UTC is 2026-12-24 20:05:29 in UTC-8.
        let created = Date(timeIntervalSince1970: 1_798_171_529)
        let pacific = try XCTUnwrap(TimeZone(secondsFromGMT: -8 * 3600))
        XCTAssertEqual(PhoneCaptureTime.headerValue(for: created, timeZone: pacific), "2026-12-24T20:05:29-08:00")
        let utc = try XCTUnwrap(TimeZone(secondsFromGMT: 0))
        XCTAssertEqual(PhoneCaptureTime.headerValue(for: created, timeZone: utc), "2026-12-25T04:05:29Z")
        XCTAssertNil(PhoneCaptureTime.headerValue(for: nil))
        XCTAssertEqual(PhoneCaptureTime.headerField, "X-Albumen-Capture-Time")

        let here = URL(fileURLWithPath: #filePath)
        let backup = try String(
            contentsOf: here.deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("iOS/PhoneBackup.swift"),
            encoding: .utf8
        )
        XCTAssertTrue(backup.contains("capturedAt: asset.creationDate"), "each upload gets its asset's creationDate")
        XCTAssertTrue(
            backup.contains("request.setValue(captured, forHTTPHeaderField: PhoneCaptureTime.headerField)"),
            "the upload request carries the capture time header"
        )
    }
}
