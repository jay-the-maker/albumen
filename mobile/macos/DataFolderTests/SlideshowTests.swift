// SPDX-License-Identifier: Apache-2.0

import XCTest

@testable import AlbumenFolder

final class SlideshowTests: XCTestCase {
    private func photo(_ id: String, kind: String = "photo") -> LibraryPhoto {
        LibraryPhoto(id: id, name: id + ".jpg", date: nil, day: "2024-01-01", fileURL: nil, assetLocalID: nil, kind: kind)
    }

    private func event(_ id: String, _ ids: [String]) -> LibraryEvent {
        LibraryEvent(id: id, day: id, title: id, photos: ids.map { photo($0) })
    }

    func testStartsPlayingAtTheFirstPhotoInOrder() {
        var show = SlideshowPlayback()
        show.start(["a", "b", "c"])
        XCTAssertEqual(show.currentID, "a")
        XCTAssertTrue(show.playing)
        XCTAssertFalse(show.ended)
        XCTAssertEqual(show.position, 1)
        XCTAssertEqual(show.count, 3)
    }

    func testEmptyStartEndsAtOnce() {
        var show = SlideshowPlayback()
        show.start([])
        XCTAssertTrue(show.ended)
        XCTAssertNil(show.currentID)
    }

    func testTicksAdvanceInOrderAndWrap() {
        var show = SlideshowPlayback()
        show.start(["a", "b", "c"])
        show.tick()
        XCTAssertEqual(show.currentID, "b")
        show.tick()
        XCTAssertEqual(show.currentID, "c")
        show.tick()
        XCTAssertEqual(show.currentID, "a")
    }

    func testPauseStopsTicksAndPlayResumes() {
        var show = SlideshowPlayback()
        show.start(["a", "b", "c"])
        show.togglePause()
        XCTAssertFalse(show.playing)
        show.tick()
        show.tick()
        XCTAssertEqual(show.currentID, "a")
        show.togglePause()
        XCTAssertTrue(show.playing)
        show.tick()
        XCTAssertEqual(show.currentID, "b")
    }

    func testNextAndPreviousMoveAndKeepPause() {
        var show = SlideshowPlayback()
        show.start(["a", "b", "c"])
        show.pause()
        show.next()
        XCTAssertEqual(show.currentID, "b")
        XCTAssertFalse(show.playing)
        show.next()
        show.next()
        XCTAssertEqual(show.currentID, "a")
        show.previous()
        XCTAssertEqual(show.currentID, "c")
        show.previous()
        XCTAssertEqual(show.currentID, "b")
    }

    func testExitEndsAndIgnoresLaterMoves() {
        var show = SlideshowPlayback()
        show.start(["a", "b"])
        show.exit()
        XCTAssertTrue(show.ended)
        XCTAssertFalse(show.playing)
        XCTAssertNil(show.currentID)
        show.next()
        show.tick()
        show.togglePause()
        XCTAssertTrue(show.ended)
        XCTAssertNil(show.currentID)
    }

    func testItemsWithoutASavedImageArePassedOver() {
        var show = SlideshowPlayback()
        show.start(["a", "video", "c"])
        show.next()
        XCTAssertEqual(show.currentID, "video")
        show.markCurrentUnavailable()
        XCTAssertEqual(show.currentID, "c")
        show.next()
        XCTAssertEqual(show.currentID, "a")
        show.next()
        XCTAssertEqual(show.currentID, "c")
        show.previous()
        XCTAssertEqual(show.currentID, "a")
    }

    func testEndsWhenNothingHasASavedImage() {
        var show = SlideshowPlayback()
        show.start(["a", "b"])
        show.markCurrentUnavailable()
        XCTAssertEqual(show.currentID, "b")
        show.markCurrentUnavailable()
        XCTAssertTrue(show.ended)
    }

    func testKeysMapToSpaceArrowsAndEscape() {
        XCTAssertEqual(SlideshowKey.from(keyCode: 49), .togglePause)
        XCTAssertEqual(SlideshowKey.from(keyCode: 124), .next)
        XCTAssertEqual(SlideshowKey.from(keyCode: 123), .previous)
        XCTAssertEqual(SlideshowKey.from(keyCode: 53), .exit)
        XCTAssertNil(SlideshowKey.from(keyCode: 0))
    }

    func testIntervalDefaultsToThreeSecondsAndStaysInRange() {
        XCTAssertEqual(SlideshowTiming.standard, 3)
        XCTAssertEqual(SlideshowTiming.clamp(0.1), SlideshowTiming.minimum)
        XCTAssertEqual(SlideshowTiming.clamp(60), SlideshowTiming.maximum)
        XCTAssertEqual(SlideshowTiming.clamp(.nan), 3)
    }

    func testIntervalIsRememberedInTheDataFolderOnly() throws {
        let base = FileManager.default.temporaryDirectory.appendingPathComponent("slideshow-" + UUID().uuidString)
        let library = base.appendingPathComponent("library", isDirectory: true)
        let data = base.appendingPathComponent("data", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: data, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }
        XCTAssertEqual(SlideshowTiming.load(dataRoot: data), 3)
        XCTAssertTrue(SlideshowTiming.save(5, dataRoot: data, libraryPath: library.path))
        XCTAssertEqual(SlideshowTiming.load(dataRoot: data), 5)
        XCTAssertFalse(SlideshowTiming.save(7, dataRoot: library, libraryPath: library.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: SlideshowTiming.file(in: library).path))
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: library.path), [])
    }

    func testSelectedPhotosPlayInViewOrder() {
        let view = ["a", "b", "c", "d"].map { photo($0) }
        let picked = SlideshowSource.choose(
            view: view, selectedPhotoIDs: ["d", "b"], eventsView: false, events: [],
            selectedEventIDs: [], openEvent: false, albumOpen: false
        )
        XCTAssertEqual(picked.origin, .selection)
        XCTAssertEqual(picked.photos.map(\.id), ["b", "d"])
    }

    func testSelectedEventsPlayTheirPhotosInEventOrder() {
        let events = [event("e1", ["a", "b"]), event("e2", ["c"]), event("e3", ["d", "e"])]
        let picked = SlideshowSource.choose(
            view: [], selectedPhotoIDs: [], eventsView: true, events: events,
            selectedEventIDs: ["e3", "e1"], openEvent: false, albumOpen: false
        )
        XCTAssertEqual(picked.origin, .selection)
        XCTAssertEqual(picked.photos.map(\.id), ["a", "b", "d", "e"])
    }

    func testOpenEventPlaysTheEvent() {
        let view = ["a", "b"].map { photo($0) }
        let picked = SlideshowSource.choose(
            view: view, selectedPhotoIDs: [], eventsView: false, events: [],
            selectedEventIDs: [], openEvent: true, albumOpen: false
        )
        XCTAssertEqual(picked.origin, .event)
        XCTAssertEqual(picked.photos.map(\.id), ["a", "b"])
    }

    func testOpenAlbumPlaysTheAlbum() {
        let view = ["c", "a"].map { photo($0) }
        let picked = SlideshowSource.choose(
            view: view, selectedPhotoIDs: [], eventsView: false, events: [],
            selectedEventIDs: [], openEvent: false, albumOpen: true
        )
        XCTAssertEqual(picked.origin, .album)
        XCTAssertEqual(picked.photos.map(\.id), ["c", "a"])
    }

    func testNothingSelectedPlaysTheWholeView() {
        let events = [event("e1", ["a", "b"]), event("e2", ["c"])]
        let all = SlideshowSource.choose(
            view: [], selectedPhotoIDs: [], eventsView: true, events: events,
            selectedEventIDs: [], openEvent: false, albumOpen: false
        )
        XCTAssertEqual(all.origin, .view)
        XCTAssertEqual(all.photos.map(\.id), ["a", "b", "c"])
        let photos = ["x", "y"].map { photo($0) }
        let grid = SlideshowSource.choose(
            view: photos, selectedPhotoIDs: [], eventsView: false, events: events,
            selectedEventIDs: [], openEvent: false, albumOpen: false
        )
        XCTAssertEqual(grid.origin, .view)
        XCTAssertEqual(grid.photos.map(\.id), ["x", "y"])
    }

    func testRepeatsPlayOnce() {
        XCTAssertEqual(SlideshowSource.unique(["a", "b", "a"].map { photo($0) }).map(\.id), ["a", "b"])
    }
}
