// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

/// Events must draw from a small summary, and a library that is still loading
/// must never read as an empty one.
final class SavedEventsTests: XCTestCase {
    private func catalog(rows: Int) -> String {
        var text = "{\"complete\":true,\"count\":\(rows),\"scanning\":false,\"seen\":\(rows),\"v\":1}\n"
        for index in 0..<rows {
            let day = index % 11 == 0 ? "" : "2021-0\(index % 9 + 1)-\(String(format: "%02d", index % 27 + 1))"
            let video = index % 7 == 0
            let name = index % 13 == 0 ? "caf\\u00e9 \(index).jpg" : "IMG_\(index).\(video ? "mov" : "jpg")"
            let types = video ? "[\"videos\"]" : (index % 5 == 0 ? "[\"panoramas\"]" : "[]")
            text += "{\"day\":\"\(day)\",\"height\":1200,\"kind\":\"\(video ? "video" : "photo")\",\"media_types\":\(types),\"mtime\":1,\"name\":\"\(name)\",\"path\":\"f\(index % 40)/\(name)\",\"width\":1600}\n"
        }
        return text
    }

    private func directory() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-events-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    func testScanMatchesTheFullCatalog() {
        let text = catalog(rows: 4000)
        let full = SavedEventsSummary.make(
            libraryName: "Raid",
            catalog: LibraryCatalogBuilder.snapshot(of: RemoteCatalog.photos(from: text))
        )
        let scanned = SavedEventsSummary.scan(catalog: text, libraryName: "Raid", savedAtMs: 1)
        XCTAssertEqual(scanned.photoCount, 4000)
        XCTAssertEqual(scanned.photoCount, full.photoCount)
        XCTAssertEqual(scanned.mediaCounts, full.mediaCounts)
        XCTAssertEqual(scanned.mediaMixed, full.mediaMixed)
        XCTAssertEqual(scanned.rows.map(\.day), full.rows.map(\.day))
        XCTAssertEqual(scanned.rows.map(\.count), full.rows.map(\.count))
        XCTAssertEqual(scanned.rows.map(\.mixed), full.rows.map(\.mixed))
    }

    func testParallelDecodeKeepsEveryRowInOrder() {
        let text = catalog(rows: 6000)
        XCTAssertGreaterThan(text.utf8.count, 256 * 1024)
        let photos = RemoteCatalog.photos(from: text)
        XCTAssertEqual(photos.count, 6000)
        XCTAssertEqual(photos.first?.id, "f0/caf\u{e9} 0.jpg")
        XCTAssertEqual(photos.last?.id, "f39/IMG_5999.mov")
        XCTAssertEqual(photos[42].id, "f2/IMG_42.mov")
        XCTAssertEqual(photos[42].kind, "video")
    }

    func testSummaryRoundTripShowsTheWholeDayCount() throws {
        let folder = try directory()
        defer { try? FileManager.default.removeItem(at: folder) }
        let summary = SavedEventsSummary.scan(catalog: catalog(rows: 500), libraryName: "Raid", savedAtMs: 7)
        try SavedEventsStore.save(summary, directory: folder)
        XCTAssertTrue(SavedEventsStore.exists(directory: folder))
        let loaded = try XCTUnwrap(SavedEventsStore.load(directory: folder))
        XCTAssertEqual(loaded, summary)
        let events = loaded.events()
        XCTAssertEqual(events.count, summary.rows.count)
        let first = try XCTUnwrap(events.first)
        XCTAssertEqual(first.photos.count, 1)
        XCTAssertEqual(first.countLabel, PhotoCountText.line(summary.rows[0].count, mixed: summary.rows[0].mixed))
    }

    func testLargeSummaryLoadsQuickly() throws {
        let folder = try directory()
        defer { try? FileManager.default.removeItem(at: folder) }
        let rows = (0..<12_000).map { index in
            SavedEventsSummary.Row(day: "20\(index / 366 + 10)-01-\(index % 28 + 1)", count: index, mixed: false, coverID: "f/\(index).jpg", coverName: "\(index).jpg", coverKind: "photo")
        }
        let summary = SavedEventsSummary(libraryName: "Raid", photoCount: 1, savedAtMs: 1, mediaCounts: [:], mediaMixed: false, rows: rows)
        try SavedEventsStore.save(summary, directory: folder)
        let started = Date()
        let loaded = try XCTUnwrap(SavedEventsStore.load(directory: folder))
        _ = loaded.events()
        XCTAssertLessThan(Date().timeIntervalSince(started), 1.0)
    }

    func testLoadingIsNeverEmpty() {
        XCTAssertEqual(LibraryContent.decide(itemCount: 0, needsFullCatalog: false, detail: .full, loadPending: true), .loading)
        XCTAssertEqual(LibraryContent.decide(itemCount: 0, needsFullCatalog: false, detail: .full, loadPending: false), .empty)
        XCTAssertEqual(LibraryContent.decide(itemCount: 5, needsFullCatalog: false, detail: .summary, loadPending: true), .ready)
        XCTAssertEqual(LibraryContent.decide(itemCount: 0, needsFullCatalog: true, detail: .summary, loadPending: true), .loading)
        XCTAssertEqual(LibraryContent.decide(itemCount: 0, needsFullCatalog: true, detail: .summary, loadPending: false), .loading)
        XCTAssertEqual(LibraryContent.decide(itemCount: 9, needsFullCatalog: true, detail: .full, loadPending: false), .ready)
    }

    func testLoadingTextUsesTheSavedCount() {
        XCTAssertEqual(LibraryContent.loadingText(libraryName: "Raid", photoCount: 344_585), "Loading Raid… 344,585 photos")
        XCTAssertEqual(LibraryContent.loadingText(libraryName: "", photoCount: nil), "Loading your library…")
    }
}

