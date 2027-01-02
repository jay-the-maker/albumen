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

    func testAUTCSidecarTimeIsShownInTheLocalZone() {
        let date = try! XCTUnwrap(CaptureDate.parseCatalog("2026-01-02T00:00:00Z"))
        let parts = Calendar.current.dateComponents([.hour, .minute], from: date)
        let expected = Calendar.current.dateComponents(
            [.hour, .minute],
            from: Date(timeIntervalSince1970: 1_767_312_000)
        )
        XCTAssertEqual(parts.hour, expected.hour)
        XCTAssertEqual(parts.minute, expected.minute)
    }
}
