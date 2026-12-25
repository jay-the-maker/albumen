// SPDX-License-Identifier: Apache-2.0

import XCTest

@testable import AlbumenFolder

final class LibraryCatalogTests: XCTestCase {
    func testCatalogCaptionStaysOnTheCaptureDay() {
        var dates = CatalogDates()
        let date = try! XCTUnwrap(dates.date(for: "2019-03-14"))
        XCTAssertTrue(CaptureDate.isoStamp(date).hasPrefix("2019-03-14"), CaptureDate.isoStamp(date))
    }

    func testMergedBatchesMatchAFullSort() {
        let photos = (0..<2_000).map { index in
            Self.sample(index)
        }.reversed()
        let ordered = Array(photos)
        var builder = LibraryCatalogBuilder()
        builder.add(Array(photos.prefix(500)))
        builder.add(Array(photos.dropFirst(500).prefix(700)))
        builder.add(Array(photos.dropFirst(1_200)))
        let snapshot = builder.snapshot()
        XCTAssertEqual(snapshot.photos, LibraryCatalogOrder.sort(ordered))
        let day = snapshot.events[0].day
        XCTAssertEqual(snapshot.photos(on: day), snapshot.events[0].photos)
        XCTAssertFalse(day.isEmpty)
        var previous = snapshot.events[0].day
        for event in snapshot.events.dropFirst() where !event.day.isEmpty {
            XCTAssertGreaterThan(previous, event.day)
            previous = event.day
        }
    }

    func testScanLinesPublishInBatchesInsteadOfPerPhoto() {
        var assembler = LibraryScanAssembler(root: URL(fileURLWithPath: "/library", isDirectory: true))
        var published = 0
        var latest = 0
        for index in 0..<10_000 {
            let now = Double(index) * 0.0001
            guard let update = assembler.ingest(line: photoLine(index), now: now) else { continue }
            if case .photos(let snapshot) = update {
                published += 1
                latest = snapshot.photos.count
            }
        }
        XCTAssertGreaterThan(published, 0)
        XCTAssertLessThan(published, 5, "published \(published) times for 10,000 lines")
        XCTAssertGreaterThan(latest, 4_000)
        let done = assembler.ingest(line: "{\"event\":\"done\",\"count\":10000}", now: 2)
        guard case .finished(let snapshot, let cached) = done else {
            return XCTFail("expected the walk to finish")
        }
        XCTAssertFalse(cached)
        XCTAssertEqual(snapshot.photos.count, 10_000)
        XCTAssertEqual(snapshot.events.reduce(0) { $0 + $1.photos.count }, 10_000)
    }

    func testAMissingCatalogStaysAbsentUntilAWalkFinishes() {
        var assembler = LibraryScanAssembler(root: URL(fileURLWithPath: "/library", isDirectory: true))
        guard case .absent = assembler.ingest(line: "{\"event\":\"absent\"}", now: 0) else {
            return XCTFail("expected an absent catalog")
        }
        _ = assembler.ingest(line: photoLine(1), now: 0)
        let progress = assembler.ingest(
            line: "{\"event\":\"progress\",\"dir\":\"roll\",\"seen\":12,\"per_second\":200.5}",
            now: 0.1
        )
        guard case .progress(let text) = progress else {
            return XCTFail("expected progress")
        }
        XCTAssertTrue(text.contains("roll"))
        XCTAssertTrue(text.contains("12"))
        let done = assembler.ingest(line: "{\"event\":\"done\",\"cached\":true}", now: 0.2)
        guard case .finished(let snapshot, let cached) = done else {
            return XCTFail("expected a cached finish")
        }
        XCTAssertTrue(cached)
        XCTAssertEqual(snapshot.photos.count, 1)
    }

    func testAnIncompleteCatalogLoadsEveryPhotoOnLaunch() {
        var assembler = LibraryScanAssembler(
            root: URL(fileURLWithPath: "/library", isDirectory: true),
            cachedMode: true
        )
        let lines = [
            #"{"event":"photo","path":"roll/one.jpg","name":"one.jpg","day":"2020-01-02","mtime":1}"#,
            #"{"event":"photo","path":"roll/two.jpg","name":"two.jpg","day":"2020-01-02","mtime":2}"#,
            #"{"event":"photo","path":"roll/three.jpg","name":"three.jpg","day":"2020-01-03","mtime":3}"#,
            #"{"event":"done","count":3,"cached":true,"complete":false}"#,
        ]
        var updates: [LibraryScanUpdate] = []
        for line in lines {
            if let update = assembler.ingest(line: line, now: 0) {
                updates.append(update)
            }
        }
        XCTAssertEqual(updates.count, 1, "a saved catalog publishes one snapshot")
        guard case .resumable(let snapshot) = updates[0] else {
            return XCTFail("complete:false opens as the saved library")
        }
        // Newest capture day first, then file name. The saved line order is not the grid order.
        XCTAssertEqual(snapshot.photos.count, 3)
        XCTAssertEqual(
            Set(snapshot.photos.map(\.id)),
            ["roll/one.jpg", "roll/two.jpg", "roll/three.jpg"]
        )
        XCTAssertEqual(snapshot.events.map(\.day), ["2020-01-03", "2020-01-02"])
        XCTAssertEqual(
            snapshot.photos.map(\.id),
            ["roll/three.jpg", "roll/one.jpg", "roll/two.jpg"]
        )
        XCTAssertEqual(snapshot.photos(on: "2020-01-02").map(\.name), ["one.jpg", "two.jpg"])
    }

    func testACatchUpWalkDoesNotPublishASmallerList() {
        let saved = ["roll/one.jpg", "roll/two.jpg", "roll/three.jpg"]
        var visible = saved
        var live = LibraryScanAssembler(
            root: URL(fileURLWithPath: "/library", isDirectory: true),
            cachedMode: false
        )
        var sawPartial = false
        for index in 0..<2 {
            let line = #"{"event":"photo","path":"partial/\#(index).jpg","name":"\#(index).jpg","day":"2020-02-02","mtime":1}"#
            guard let update = live.ingest(line: line, now: Double(index) + 1) else { continue }
            guard case .photos(let snapshot) = update else { continue }
            sawPartial = true
            XCTAssertLessThan(snapshot.photos.count, saved.count)
            if CatalogRefresh.publishesPartialList(refreshing: false) {
                visible = snapshot.photos.map(\.id)
            }
        }
        XCTAssertTrue(sawPartial)
        XCTAssertLessThan(visible.count, saved.count)

        visible = saved
        var catchingUp = LibraryScanAssembler(
            root: URL(fileURLWithPath: "/library", isDirectory: true),
            cachedMode: false
        )
        for index in 0..<2 {
            let line = #"{"event":"photo","path":"partial/\#(index).jpg","name":"\#(index).jpg","day":"2020-02-02","mtime":1}"#
            guard let update = catchingUp.ingest(line: line, now: Double(index) + 1) else { continue }
            if case .photos = update {
                XCTAssertFalse(CatalogRefresh.publishesPartialList(refreshing: true))
                if CatalogRefresh.publishesPartialList(refreshing: true) {
                    visible = []
                }
            }
            XCTAssertEqual(visible, saved)
        }
        guard case .finished(let snapshot, _) = catchingUp.ingest(
            line: #"{"event":"done","count":2}"#,
            now: 10
        ) else {
            return XCTFail("the finished walk replaces the saved list")
        }
        visible = snapshot.photos.map(\.id)
        XCTAssertEqual(visible.count, 2)
        XCTAssertNotEqual(visible, saved)
    }

    func testFiftyThousandPhotosAreGroupedOffTheMainThread() async {
        let started = Date()
        let snapshot = await Task.detached(priority: .userInitiated) { () -> (LibraryCatalogSnapshot, Bool) in
            let offMain = CatalogThreading.offMain()
            var builder = LibraryCatalogBuilder()
            var batch: [LibraryPhoto] = []
            batch.reserveCapacity(2_000)
            for index in 0..<50_000 {
                batch.append(LibraryCatalogTests.sample(index))
                if batch.count == 2_000 {
                    builder.add(batch)
                    batch.removeAll(keepingCapacity: true)
                }
            }
            builder.add(batch)
            return (builder.snapshot(), offMain)
        }.value
        let elapsed = Date().timeIntervalSince(started)
        XCTAssertTrue(snapshot.1)
        XCTAssertEqual(snapshot.0.photos.count, 50_000)
        XCTAssertEqual(snapshot.0.events.reduce(0) { $0 + $1.photos.count }, 50_000)
        XCTAssertLessThan(elapsed, 5, "grouping 50,000 photos took \(elapsed)s")
        let day = "2012-06-15"
        let listed = snapshot.0.photos(on: day)
        XCTAssertFalse(listed.isEmpty)
        XCTAssertTrue(listed.allSatisfy { $0.day == day })
        XCTAssertEqual(listed, snapshot.0.events.first { $0.day == day }?.photos)
    }

    private enum CatalogThreading {
        static func offMain() -> Bool {
            !Thread.isMainThread
        }
    }

    private static func sample(_ index: Int) -> LibraryPhoto {
        let year = 2010 + (index % 5)
        let month = (index % 12) + 1
        let dayNumber = (index % 27) + 1
        let day = String(format: "%04d-%02d-%02d", year, month, dayNumber)
        let name = String(format: "p%05d.jpg", index % 1_000)
        var components = DateComponents()
        components.calendar = Calendar(identifier: .gregorian)
        components.timeZone = TimeZone(identifier: "UTC")
        components.year = year
        components.month = month
        components.day = dayNumber
        components.hour = index % 24
        components.minute = index % 60
        return LibraryPhoto(
            id: "\(day)/\(name)/\(index)",
            name: name,
            date: components.date,
            day: day,
            fileURL: nil,
            assetLocalID: nil
        )
    }

    private func photoLine(_ index: Int) -> String {
        let photo = Self.sample(index)
        let path = photo.id
        let name = photo.name
        let day = photo.day
        return "{\"event\":\"photo\",\"path\":\"\(path)\",\"name\":\"\(name)\",\"day\":\"\(day)\"}"
    }
}
