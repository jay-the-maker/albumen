// SPDX-License-Identifier: Apache-2.0

import XCTest

@testable import AlbumenFolder

final class CaptureTimeCatalogTests: XCTestCase {
    private func snapshot(_ lines: [String]) -> LibraryCatalogSnapshot {
        var photos: [LibraryPhoto] = []
        var dates = CatalogDates()
        for line in lines {
            let fields = CatalogFields.parse(line)!
            photos.append(
                LibraryPhoto(
                    id: fields.path,
                    name: fields.name,
                    date: dates.captureDate(day: fields.day, captured: fields.captured, timeKnown: fields.timeKnown),
                    day: fields.day,
                    fileURL: nil,
                    assetLocalID: nil,
                    timeKnown: CatalogDates.timeKnown(day: fields.day, captured: fields.captured, timeKnown: fields.timeKnown)
                )
            )
        }
        return LibraryCatalogBuilder.grouped(photos)
    }

    func testFullCaptureTimeReachesTheCaptionAndOrdersTheDay() {
        let snap = snapshot([
            #"{"path":"a/morning.jpg","name":"morning.jpg","day":"2027-01-01","mtime":1,"time_known":true,"captured":"2027-01-01T09:34:51"}"#,
            #"{"path":"a/evening.jpg","name":"evening.jpg","day":"2027-01-01","mtime":1,"time_known":true,"captured":"2027-01-01T18:05:02+02:00"}"#,
            #"{"path":"a/unknown.jpg","name":"unknown.jpg","day":"2027-01-01","mtime":1,"time_known":false}"#,
        ])
        let byName = Dictionary(uniqueKeysWithValues: snap.photos.map { ($0.name, $0) })
        XCTAssertEqual(byName["morning.jpg"]?.stamp, "2027-01-01 09:34")
        XCTAssertEqual(byName["evening.jpg"]?.stamp, "2027-01-01 18:05")
        XCTAssertEqual(byName["unknown.jpg"]?.stamp, "2027-01-01")
        let order = snap.photos(on: "2027-01-01").map(\.name)
        XCTAssertEqual(Array(order.prefix(2)), ["evening.jpg", "morning.jpg"], "\(order)")
    }

    func testAnOlderCatalogShowsTheDayInsteadOfMidnight() {
        let snap = snapshot([
            #"{"path":"a/old.jpg","name":"old.jpg","day":"2027-01-01","mtime":1}"#,
        ])
        XCTAssertEqual(snap.photos.first?.stamp, "2027-01-01")
    }

    func testAUTCSidecarTimeKeepsTheCatalogClock() {
        let date = try! XCTUnwrap(CaptureDate.parseCatalog("2026-01-02T00:00:00Z"))
        XCTAssertEqual(CaptureDate.isoStamp(date), "2026-01-02 00:00")
    }

    func testViewerShowsAKnownMidnightCapture() throws {
        let snap = snapshot([
            #"{"path":"2027-01-01-09-34-51-midnight.jpg","name":"2027-01-01-09-34-51-midnight.jpg","day":"2027-01-01","time_known":true,"captured":"2027-01-01T00:00:00"}"#,
            #"{"path":"unknown.jpg","name":"unknown.jpg","day":"2027-01-01","time_known":false,"captured":"2027-01-01T08:00:00"}"#,
        ])
        let photos = Dictionary(uniqueKeysWithValues: snap.photos.map { ($0.name, $0) })
        let midnight = try XCTUnwrap(photos["2027-01-01-09-34-51-midnight.jpg"])
        XCTAssertEqual(ViewerCaptureStamp.text(photo: midnight, sidecarDate: nil), "2027-01-01 00:00")
        let unknown = try XCTUnwrap(photos["unknown.jpg"])
        XCTAssertFalse(unknown.timeKnown)
        XCTAssertEqual(ViewerCaptureStamp.text(photo: unknown, sidecarDate: nil), "2027-01-01")
    }

    func testViewerKeepsRecordedClockAndCatalogDayForEveryOffset() throws {
        let values = [
            "2027-01-01T00:15:02+00:00",
            "2027-01-01T00:15:02",
            "2027-01-01T00:15:02Z",
            "2027-01-01T00:15:02-08:00",
            "2027-01-02T00:15:02+14:00",
        ]
        var lines: [String] = []
        for (i, value) in values.enumerated() {
            lines.append("{\"path\":\"p\(i).jpg\",\"name\":\"p\(i).jpg\",\"day\":\"\(value.prefix(10))\",\"time_known\":true,\"captured\":\"\(value)\"}")
        }
        let snap = snapshot(lines)
        for (i, value) in values.enumerated() {
            let photo = try XCTUnwrap(snap.photos.first { $0.name == "p\(i).jpg" })
            XCTAssertEqual(
                ViewerCaptureStamp.text(photo: photo, sidecarDate: nil),
                String(value.prefix(10)) + " 00:15",
                value
            )
            XCTAssertTrue(photo.stamp.hasPrefix(photo.day))
        }
    }
}
