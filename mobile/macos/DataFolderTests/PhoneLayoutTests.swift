// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class PhoneLayoutTests: XCTestCase {

    // MARK: - 1. Metrics width & tile size

    func testMetricsWidthAndTileSize() {
        let widths: [CGFloat] = [320, 360, 375, 390, 393, 402, 414, 428, 440, 744]
        for width in widths {
            let photoMetrics = PhoneGridLayout.photos(width: width)
            XCTAssertLessThanOrEqual(
                photoMetrics.inset * 2 + CGFloat(photoMetrics.columns) * photoMetrics.tile
                    + CGFloat(photoMetrics.columns - 1) * photoMetrics.spacing,
                width,
                "Photo metrics exceed width \(width)"
            )
            XCTAssertGreaterThanOrEqual(photoMetrics.tile, 60, "Photo tile too small for width \(width)")

            let eventMetrics = PhoneGridLayout.events(width: width)
            XCTAssertLessThanOrEqual(
                eventMetrics.inset * 2 + CGFloat(eventMetrics.columns) * eventMetrics.tile
                    + CGFloat(eventMetrics.columns - 1) * eventMetrics.spacing,
                width,
                "Event metrics exceed width \(width)"
            )
            XCTAssertGreaterThanOrEqual(eventMetrics.tile, 60, "Event tile too small for width \(width)")
        }
    }

    // MARK: - 2. Frames do not overlap

    func testFramesDoNotOverlap() {
        let widths: [CGFloat] = [320, 360, 375, 390, 393, 402, 414, 428, 440, 744]
        for width in widths {
            let metrics = PhoneGridLayout.photos(width: width)
            let frames = PhoneGridLayout.frames(count: 40, metrics: metrics)
            for (i, f1) in frames.enumerated() {
                XCTAssertGreaterThanOrEqual(f1.minX, 0, "Frame \(i) starts before 0")
                XCTAssertLessThanOrEqual(f1.maxX, width, "Frame \(i) extends beyond width")
                for (j, f2) in frames.enumerated() where j > i {
                    let inset1 = f1.insetBy(dx: 0.01, dy: 0.01)
                    let inset2 = f2.insetBy(dx: 0.01, dy: 0.01)
                    XCTAssertFalse(inset1.intersects(inset2), "Frames \(i) and \(j) overlap")
                }
            }
        }
    }

    // MARK: - 3. Specific metrics

    func testSpecificMetrics() {
        let photoMetrics = PhoneGridLayout.photos(width: 393)
        XCTAssertEqual(photoMetrics.columns, 3, "Photo columns should be 3")
        XCTAssertEqual(photoMetrics.captionHeight, 0, "Photo caption height should be 0")

        let eventMetrics = PhoneGridLayout.events(width: 393)
        XCTAssertEqual(eventMetrics.columns, 2, "Event columns should be 2")
        XCTAssertGreaterThan(eventMetrics.captionHeight, 0, "Event caption height should be > 0")
    }

    // MARK: - 5. Status text line

    func testStatusTextLine() {
        // 5.1 Connection non-empty wins
        let line1 = PhoneStatusText.line(
            connection: "Connected",
            access: .unavailable,
            indexPercent: nil,
            counts: BackupCounts(),
            photoCount: 0
        )
        XCTAssertEqual(line1, "Connected")

        // 5.2 Denied access
        let line2 = PhoneStatusText.line(
            connection: "",
            access: .denied,
            indexPercent: nil,
            counts: BackupCounts(),
            photoCount: 0
        )
        XCTAssertTrue(line2?.contains("Settings") ?? false)

        // 5.3 Index percent
        let line3 = PhoneStatusText.line(
            connection: "",
            access: .allowed,
            indexPercent: 79,
            counts: BackupCounts(),
            photoCount: 0
        )
        XCTAssertEqual(line3, "Checking your library · 79%")

        // 5.4 Allowed with counts
        var counts = BackupCounts()
        counts.backedUp = 2309
        counts.onMacOnly = 344585
        let line4 = PhoneStatusText.line(
            connection: "",
            access: .allowed,
            indexPercent: nil,
            counts: counts,
            photoCount: 0
        )
        XCTAssertEqual(line4, counts.summaryLine)

        // 5.5 Photo count with unavailable access
        let line5 = PhoneStatusText.line(
            connection: "",
            access: .unavailable,
            indexPercent: nil,
            counts: BackupCounts(),
            photoCount: 344585
        )
        XCTAssertEqual(line5, "\(PhotoCountText.grouped(344585)) photos")

        // 5.6 All empty
        let line6 = PhoneStatusText.line(
            connection: "",
            access: .unavailable,
            indexPercent: nil,
            counts: BackupCounts(),
            photoCount: 0
        )
        XCTAssertNil(line6)
    }

    func testEventFramesDoNotOverlapAndCaptionsFit() {
        for width in [320, 360, 375, 390, 393, 402, 414, 428, 440, 744] as [CGFloat] {
            let metrics = PhoneGridLayout.events(width: width)
            let frames = PhoneGridLayout.frames(count: 40, metrics: metrics)
            for (i, a) in frames.enumerated() {
                XCTAssertLessThanOrEqual(a.maxX, width)
                XCTAssertGreaterThanOrEqual(a.minX, 0)
                for b in frames[(i + 1)...] {
                    XCTAssertFalse(a.insetBy(dx: 0.01, dy: 0.01).intersects(b.insetBy(dx: 0.01, dy: 0.01)), "event cards overlap at width \(width)")
                }
            }
        }
    }

    func testOnlyExceptionsGetATileBadge() {
        XCTAssertTrue(BackupStatus.onlyOnPhone.isException)
        XCTAssertTrue(BackupStatus.iCloudOnly.isException)
        XCTAssertFalse(BackupStatus.checking.isException)
        XCTAssertFalse(BackupStatus.backedUp.isException)
        XCTAssertFalse(BackupStatus.onMacOnly.isException)
    }
}

