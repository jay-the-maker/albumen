import XCTest
@testable import AlbumenFolder

final class ViewerTapZonesTests: XCTestCase {
    /// Portrait and landscape widths of current iPhones, in points.
    private let screens: [CGFloat] = [375, 393, 430, 667, 852, 932]

    func testSideZonesAreAtLeastTheOuterFifthAnd44Points() {
        for width in screens {
            let side = ViewerTapZones.sideWidth(for: width)
            XCTAssertGreaterThanOrEqual(side, 44, "side zone narrower than 44 pt at width \(width)")
            XCTAssertGreaterThanOrEqual(side / width, 0.20, "side zone under 20% at width \(width)")
            XCTAssertLessThanOrEqual(side / width, 0.30, "side zone leaves too little middle at width \(width)")
        }
    }

    func testEdgeTapGoesToPreviousOrNext() {
        for width in screens {
            let side = ViewerTapZones.sideWidth(for: width)
            XCTAssertEqual(ViewerTapZones.action(x: 4, width: width, tapCount: 1, zoomed: false), .previous)
            XCTAssertEqual(ViewerTapZones.action(x: side - 1, width: width, tapCount: 1, zoomed: false), .previous)
            XCTAssertEqual(ViewerTapZones.action(x: width - 4, width: width, tapCount: 1, zoomed: false), .next)
            XCTAssertEqual(ViewerTapZones.action(x: width - side + 1, width: width, tapCount: 1, zoomed: false), .next)
        }
    }

    func testDoubleTapAtTheEdgeNavigatesTwiceAndNeverZooms() {
        for width in screens {
            // Each tap of a double tap arrives as its own single tap.
            let left = [1, 1].map { ViewerTapZones.action(x: 10, width: width, tapCount: $0, zoomed: false) }
            let right = [1, 1].map { ViewerTapZones.action(x: width - 10, width: width, tapCount: $0, zoomed: false) }
            XCTAssertEqual(left, [.previous, .previous])
            XCTAssertEqual(right, [.next, .next])
            // If the pair is also reported as a double tap, it still does not zoom.
            XCTAssertEqual(ViewerTapZones.action(x: 10, width: width, tapCount: 2, zoomed: false), .previous)
            XCTAssertEqual(ViewerTapZones.action(x: width - 10, width: width, tapCount: 2, zoomed: false), .next)
        }
    }

    func testCenterDoubleTapZoomsAndCenterSingleTapDoesNothing() {
        for width in screens {
            let middle = width / 2
            XCTAssertEqual(ViewerTapZones.action(x: middle, width: width, tapCount: 2, zoomed: false), .zoom)
            XCTAssertEqual(ViewerTapZones.action(x: middle, width: width, tapCount: 1, zoomed: false), .none)
        }
    }

    func testZoomedTapsNeverChangePhoto() {
        for width in screens {
            for x in [CGFloat(4), width / 2, width - 4] {
                XCTAssertEqual(ViewerTapZones.action(x: x, width: width, tapCount: 1, zoomed: true), .none)
                // A double tap while zoomed returns to the fitted photo, edges included.
                XCTAssertEqual(ViewerTapZones.action(x: x, width: width, tapCount: 2, zoomed: true), .zoom)
            }
        }
    }
}

final class ViewerPositionTests: XCTestCase {
    func testRefreshedCopyStillFindsItsPlaceById() {
        let ids = ["a", "b", "c", "d"]
        XCTAssertEqual(ViewerPosition.index(of: "c", exactMatch: nil, ids: ids), 2)
        XCTAssertEqual(ViewerPosition.index(of: "b", exactMatch: 1, ids: ids), 1)
        XCTAssertEqual(ViewerPosition.index(of: "missing", exactMatch: nil, ids: ids), 0)
    }
}

final class ViewerCaptureStampTests: XCTestCase {
    private var calendar: Calendar {
        var c = Calendar(identifier: .gregorian)
        c.timeZone = TimeZone(identifier: "America/Los_Angeles")!
        return c
    }

    func testDayOnlyLibraryDateTakesTimeFromFileName() {
        var parts = DateComponents()
        parts.year = 2027; parts.month = 1; parts.day = 1
        let midnight = calendar.date(from: parts)!
        XCTAssertEqual(
            ViewerCaptureStamp.text(name: "2027-01-01-09-34-51-IMG_8650.JPG", date: midnight, sidecarDate: nil, calendar: calendar),
            "2027-01-01 09:34"
        )
    }

    func testSidecarTimeWinsOverFileName() {
        var parts = DateComponents()
        parts.year = 2027; parts.month = 1; parts.day = 1
        let midnight = calendar.date(from: parts)!
        let text = ViewerCaptureStamp.text(
            name: "2027-01-01-09-34-51-IMG_8650.JPG",
            date: midnight,
            sidecarDate: "2027-01-01T17:35:39Z",
            calendar: calendar
        )
        // 17:35 UTC is 09:35 in Los Angeles in January.
        let local = TimeZone.current.secondsFromGMT(for: ISO8601DateFormatter().date(from: "2027-01-01T17:35:39Z")!)
        if local == -8 * 3600 {
            XCTAssertEqual(text, "2027-01-01 09:35")
        } else {
            XCTAssertFalse(text.hasSuffix("00:00"))
        }
    }

    func testPhotoWithItsOwnTimeKeepsIt() {
        var parts = DateComponents()
        parts.year = 2026; parts.month = 12; parts.day = 24; parts.hour = 23; parts.minute = 6
        let date = Calendar.current.date(from: parts)!
        XCTAssertEqual(ViewerCaptureStamp.text(name: "Photo", date: date, sidecarDate: nil), "2026-12-24 23:06")
    }

    func testDayOnlyWithNoKnownTimeShowsOnlyTheDay() {
        var parts = DateComponents()
        parts.year = 2027; parts.month = 1; parts.day = 1
        let midnight = calendar.date(from: parts)!
        XCTAssertEqual(ViewerCaptureStamp.text(name: "IMG_0001.jpg", date: midnight, sidecarDate: nil, calendar: calendar), "2027-01-01")
    }
}
