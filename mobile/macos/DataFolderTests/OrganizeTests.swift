// SPDX-License-Identifier: Apache-2.0

import XCTest

@testable import AlbumenFolder

final class OrganizeTests: XCTestCase {
    func testMergeKeepsTheEarliestDayAndALaterPhotoJoinsIt() {
        let seeds = [
            LayoutSeed(id: "a.jpg", day: "2020-01-03", sortKey: 0),
            LayoutSeed(id: "b.jpg", day: "2020-01-01", sortKey: 1),
            LayoutSeed(id: "c.jpg", day: "2020-01-02", sortKey: 2),
        ]
        var document = EventDocument.empty
        XCTAssertEqual(EventLayout.merge(&document, sources: ["2020-01-03", "2020-01-01"]), "e1")
        let laid = EventLayout.apply(seeds: seeds, document: document)
        let merged = laid.first { $0.id == "e1" }
        XCTAssertEqual(merged?.day, "2020-01-01")
        XCTAssertEqual(merged?.title, "2020-01-01")
        XCTAssertEqual(merged?.photoIndexes.count, 2)
        XCTAssertTrue(laid.contains { $0.id == "2020-01-02" })

        XCTAssertTrue(EventLayout.rename(&document, id: "e1", title: "Weekend"))
        var grown = seeds
        grown.append(LayoutSeed(id: "d.jpg", day: "2020-01-03", sortKey: 3))
        let again = EventLayout.apply(seeds: grown, document: document)
        let renamed = again.first { $0.id == "e1" }
        XCTAssertEqual(renamed?.title, "Weekend")
        XCTAssertEqual(renamed?.photoIndexes.count, 3)
    }

    func testSplitAndUndoRestoreTheDay() {
        let seeds = [
            LayoutSeed(id: "new.jpg", day: "2020-05-01", sortKey: 0),
            LayoutSeed(id: "mid.jpg", day: "2020-05-01", sortKey: 1),
            LayoutSeed(id: "old.jpg", day: "2020-05-01", sortKey: 2),
        ]
        var document = EventDocument.empty
        XCTAssertEqual(EventLayout.split(&document, from: "2020-05-01", at: "mid.jpg"), "e1")
        let laid = EventLayout.apply(seeds: seeds, document: document)
        XCTAssertEqual(laid.first { $0.id == "2020-05-01" }?.photoIndexes, [0])
        XCTAssertEqual(laid.first { $0.id == "e1" }?.photoIndexes, [1, 2])
        XCTAssertTrue(EventLayout.undo(&document))
        XCTAssertEqual(EventLayout.apply(seeds: seeds, document: document).count, 1)
    }

    func testOverlayAndAlbumsRoundTripBesideThePhotos() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        let library = root.appendingPathComponent("library", isDirectory: true)
        let data = root.appendingPathComponent("data", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: data, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let photo = library.appendingPathComponent("a.jpg")
        try Data("synthetic".utf8).write(to: photo)
        let before = try Data(contentsOf: photo)

        var document = EventDocument.empty
        XCTAssertTrue(EventLayout.move(&document, paths: ["a.jpg"], to: "2020-02-02"))
        try OrganizeStore.saveEvents(document, dataRoot: data, libraryPath: library.path)
        let loaded = OrganizeStore.loadEvents(dataRoot: data, libraryPath: library.path)
        XCTAssertEqual(loaded, document)
        let stored = OrganizeStore.eventsFile(dataRoot: data, libraryPath: library.path)
        XCTAssertTrue(stored.path.hasPrefix(data.path))

        var book = AlbumBook.empty
        XCTAssertEqual(AlbumEdits.create(&book, name: "Picks"), "album-1")
        XCTAssertTrue(AlbumEdits.add(&book, id: "album-1", paths: ["a.jpg", "a.jpg", "b.jpg"]))
        XCTAssertTrue(AlbumEdits.cover(&book, id: "album-1", path: "b.jpg"))
        try OrganizeStore.saveAlbums(book, dataRoot: data, libraryPath: library.path)
        let albums = OrganizeStore.loadAlbums(dataRoot: data, libraryPath: library.path)
        XCTAssertEqual(albums.albums.first?.members, ["a.jpg", "b.jpg"])
        XCTAssertEqual(albums.albums.first?.cover, "b.jpg")
        XCTAssertEqual(try Data(contentsOf: photo), before)
    }

    func testSmartRulesMatchAllAndAny() {
        let items = [
            SmartFact(
                kind: "photo", media: "raw", day: "2020-06-01", place: "Harbor",
                people: "Ada\nBea", text: "sunset.jpg trip", rating: 5, favorite: true, flagged: true
            ),
            SmartFact(
                kind: "video", media: "videos", day: "2019-01-01", place: "",
                people: "", text: "clip.mov", rating: 1, favorite: false, flagged: false
            ),
        ]
        let all = SmartAlbum(
            id: "smart-1",
            name: "Best",
            matchAll: true,
            rules: [
                SmartRule(field: "rating", cmp: "gte", value: "4", from: "", to: ""),
                SmartRule(field: "favorite", cmp: "eq", value: "true", from: "", to: ""),
                SmartRule(field: "flagged", cmp: "eq", value: "true", from: "", to: ""),
                SmartRule(field: "media", cmp: "eq", value: "raw", from: "", to: ""),
                SmartRule(field: "date", cmp: "range", value: "", from: "2020-01-01", to: "2020-12-31"),
                SmartRule(field: "place", cmp: "contains", value: "harbor", from: "", to: ""),
                SmartRule(field: "person", cmp: "eq", value: "Ada", from: "", to: ""),
                SmartRule(field: "text", cmp: "contains", value: "sunset", from: "", to: ""),
            ]
        )
        XCTAssertEqual(SmartRules.matching(items, album: all), [0])
        let any = SmartAlbum(
            id: "smart-2",
            name: "Clips",
            matchAll: false,
            rules: [SmartRule(field: "media", cmp: "eq", value: "videos", from: "", to: "")]
        )
        XCTAssertEqual(SmartRules.matching(items, album: any), [1])
    }

    func testTakeoutReadsTheTitleAndLeavesTheFolder() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        let album = root.appendingPathComponent("trip", isDirectory: true)
        try FileManager.default.createDirectory(at: album, withIntermediateDirectories: true)
        let meta = album.appendingPathComponent("metadata.json")
        try Data(#"{"title":"Summer"}"#.utf8).write(to: meta)
        try Data("synthetic".utf8).write(to: album.appendingPathComponent("a.jpg"))
        try Data("ignore".utf8).write(to: album.appendingPathComponent("note.txt"))
        defer { try? FileManager.default.removeItem(at: root) }
        let before = try Data(contentsOf: meta)
        let albums = TakeoutAlbums.read(root: root)
        XCTAssertEqual(albums.count, 1)
        XCTAssertEqual(albums.first?.name, "Summer")
        XCTAssertEqual(albums.first?.members, ["trip/a.jpg"])
        XCTAssertEqual(try Data(contentsOf: meta), before)
    }

    func testAFlagStaysBesideAFavorite() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        let library = root.appendingPathComponent("library", isDirectory: true)
        let data = root.appendingPathComponent("data", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: data, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let saved = try AnnotationStore.update(
            dataRoot: data,
            libraryPath: library.path,
            relativePath: "2020/a.jpg",
            favorite: true,
            rating: 4,
            flagged: true
        )
        XCTAssertTrue(saved.favorite)
        XCTAssertEqual(saved.rating, 4)
        XCTAssertTrue(saved.flagged)
        let loaded = AnnotationStore.load(dataRoot: data, libraryPath: library.path)
        XCTAssertEqual(loaded["2020/a.jpg"]?.flagged, true)
        XCTAssertEqual(loaded["2020/a.jpg"]?.favorite, true)
    }

    func testLayoutAndRulesStayUnder200msFor300k() {
        var seeds: [LayoutSeed] = []
        seeds.reserveCapacity(300_000)
        for index in 0..<300_000 {
            let month = String(format: "%02d", (index % 12) + 1)
            let day = String(format: "%02d", (index % 28) + 1)
            seeds.append(LayoutSeed(id: "p\(index).jpg", day: "2020-\(month)-\(day)", sortKey: index))
        }
        var document = EventDocument.empty
        _ = EventLayout.merge(&document, sources: ["2020-01-01", "2020-02-02"])
        let started = Date()
        let laid = EventLayout.apply(seeds: seeds, document: document)
        let elapsed = Date().timeIntervalSince(started)
        XCTAssertLessThan(elapsed, 0.2, "layout took \(elapsed) s")
        XCTAssertTrue(laid.contains { $0.id == "e1" })

        var facts: [SmartFact] = []
        facts.reserveCapacity(seeds.count)
        for (index, seed) in seeds.enumerated() {
            facts.append(
                SmartFact(
                    kind: "photo",
                    media: "raw",
                    day: seed.day,
                    place: "Harbor",
                    people: "Ada",
                    text: index % 10 == 0 ? "\(seed.id) sunset" : "\(seed.id) day",
                    rating: index % 5 == 0 ? 5 : 1,
                    favorite: index % 7 == 0,
                    flagged: index % 11 == 0
                )
            )
        }
        let album = SmartAlbum(
            id: "smart-1",
            name: "Best",
            matchAll: true,
            rules: [
                SmartRule(field: "rating", cmp: "gte", value: "4", from: "", to: ""),
                SmartRule(field: "text", cmp: "contains", value: "sunset", from: "", to: ""),
                SmartRule(field: "flagged", cmp: "eq", value: "true", from: "", to: ""),
            ]
        )
        let rulesStarted = Date()
        let hits = SmartRules.matching(facts, album: album)
        let rulesElapsed = Date().timeIntervalSince(rulesStarted)
        XCTAssertLessThan(rulesElapsed, 0.2, "rules took \(rulesElapsed) s")
        XCTAssertFalse(hits.isEmpty)
    }
}
