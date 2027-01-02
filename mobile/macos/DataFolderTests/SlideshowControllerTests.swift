// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import XCTest

@testable import AlbumenFolder

#if os(macOS)
@MainActor
private final class SlideshowFixture: SlideshowController {
    var missing = Set<String>()
    var delayed = Set<String>()
    var waitingLoads: [String: [CheckedContinuation<CGImage?, Never>]] = [:]
    var sleeps: [CheckedContinuation<Void, Never>] = []
    var opened = 0
    var closed = 0
    var monitors = 0
    var cursorHidden = false
    var decodedSizes: [Int] = []
    var loads: [String] = []
    let image: CGImage

    init(root: URL) {
        image = SlideshowFixture.makeImage()
        super.init()
        dataRoot = { root }
        sleep = { [weak self] _ in
            // Deliberately ignore cancellation: a callback that was already
            // queued must still be rejected by the generation check.
            await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in
                self?.sleeps.append(c)
            }
        }
        loadImage = { [weak self] id, size in
            guard let self else { return nil }
            self.loads.append(id)
            self.decodedSizes.append(size)
            if self.delayed.contains(id) {
                return await withCheckedContinuation { c in
                    self.waitingLoads[id, default: []].append(c)
                }
            }
            return self.missing.contains(id) ? nil : self.image
        }
    }

    static func makeImage(width: Int = 8, height: Int = 8) -> CGImage {
        let context = CGContext(
            data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        )!
        context.setFillColor(CGColor(red: 0.2, green: 0.5, blue: 0.8, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: width, height: height))
        return context.makeImage()!
    }

    override func openPresentation() {
        if !presentation.hasWindow {
            opened += 1
            presentation.attachWindow { [weak self] in self?.closed += 1 }
        }
        if !presentation.hasMonitors {
            for _ in 0..<2 {
                monitors += 1
                presentation.attachMonitor { [weak self] in self?.monitors -= 1 }
            }
        }
    }

    override func hideCursor() {
        presentation.hideCursor(
            { [weak self] in self?.cursorHidden = true },
            restore: { [weak self] in self?.cursorHidden = false }
        )
    }

    override func screenPixelSize() -> Int { 1200 }

    func releaseTimers() {
        let pending = sleeps
        sleeps = []
        for c in pending { c.resume() }
    }

    func releaseLoads(_ id: String) {
        delayed.remove(id)
        let pending = waitingLoads.removeValue(forKey: id) ?? []
        for c in pending { c.resume(returning: missing.contains(id) ? nil : image) }
    }
}

@MainActor
final class SlideshowControllerTests: XCTestCase {
    private var root: URL!
    private var fixtures: [SlideshowFixture] = []

    override func setUp() async throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent("slideshow-controller-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDown() async throws {
        for f in fixtures {
            f.exit()
            f.releaseTimers()
            for id in Array(f.waitingLoads.keys) { f.releaseLoads(id) }
        }
        await settle()
        fixtures = []
        try? FileManager.default.removeItem(at: root)
    }

    private func fixture() -> SlideshowFixture {
        let f = SlideshowFixture(root: root)
        fixtures.append(f)
        return f
    }

    private func photos(_ ids: [String]) -> [LibraryPhoto] {
        ids.map { LibraryPhoto(id: $0, name: $0 + ".jpg", date: nil, day: "2024-01-01", fileURL: nil, assetLocalID: nil) }
    }

    private func settle() async {
        for _ in 0..<30 { await Task.yield() }
        try? await Task.sleep(nanoseconds: 10_000_000)
    }

    private func wait(_ message: String = "", file: StaticString = #filePath, line: UInt = #line, until condition: () -> Bool) async {
        for _ in 0..<200 {
            if condition() { return }
            try? await Task.sleep(nanoseconds: 5_000_000)
        }
        XCTFail("Timed out waiting. " + message, file: file, line: line)
    }

    private func assertClosed(_ f: SlideshowFixture, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertFalse(f.isPresented, file: file, line: line)
        XCTAssertFalse(f.presentation.isOpen, file: file, line: line)
        XCTAssertEqual(f.closed, f.opened, file: file, line: line)
        XCTAssertEqual(f.monitors, 0, file: file, line: line)
        XCTAssertFalse(f.cursorHidden, file: file, line: line)
        XCTAssertFalse(f.hasPendingTimer, file: file, line: line)
        XCTAssertTrue(f.cachedImageIDs.isEmpty, file: file, line: line)
    }

    func testSlideshowWithNoSavedPreviewsClosesAndShowsANote() async {
        let f = fixture()
        f.missing = ["a", "b"]
        f.start(photos: photos(["a", "b"]), origin: .view)
        await wait { !f.isPresented }
        XCTAssertTrue(f.playback.ended)
        assertClosed(f)
        XCTAssertEqual(f.note, "No saved previews to play yet.")

        // Resources left after playback ended are still removed, and Esc
        // closes the screen even when the cursor is hidden.
        f.start(photos: photos(["a"]), origin: .view)
        f.hideCursor()
        await wait { !f.isPresented }
        assertClosed(f)
        f.presentation.attachWindow { f.closed += 1 }
        f.opened += 1
        f.presentation.attachMonitor { f.monitors -= 1 }
        f.monitors += 1
        f.hideCursor()
        XCTAssertFalse(f.isActive)
        f.handle(.exit)
        assertClosed(f)
        f.exit()
        assertClosed(f)
    }

    func testEmptyStartClosesThePreviousSlideshow() async {
        let f = fixture()
        f.start(photos: photos(["a", "b"]), origin: .view)
        await wait { f.hasPendingTimer }
        f.hideCursor()
        f.start(photos: [], origin: .view)
        assertClosed(f)
        XCTAssertEqual(f.note, "Nothing to play here yet.")
        f.releaseTimers()
        await settle()
        assertClosed(f)
    }

    func testManualNextAndPreviousReplaceThePendingAdvance() async {
        let f = fixture()
        f.start(photos: photos(["a", "b", "c", "d", "e"]), origin: .view)
        await wait { f.sleeps.count == 1 }
        let first = f.sleeps.removeFirst()

        f.next()
        XCTAssertFalse(f.hasPendingTimer)
        first.resume()
        await settle()
        XCTAssertEqual(f.playback.currentID, "b")
        await wait { f.hasPendingTimer && f.sleeps.count == 1 }

        let second = f.sleeps.removeFirst()
        f.previous()
        XCTAssertFalse(f.hasPendingTimer)
        await wait { f.hasPendingTimer && f.sleeps.count == 1 }
        second.resume()
        await settle()
        XCTAssertEqual(f.playback.currentID, "a")

        // Only the new timer advances, once.
        f.sleeps.removeFirst().resume()
        await wait { f.playback.currentID == "b" }
        await wait { f.hasPendingTimer }
    }

    func testRestartIgnoresTimersAndLoadsFromThePreviousSlideshow() async {
        let f = fixture()
        f.start(photos: photos(["a", "b", "c"]), origin: .view)
        await wait { f.hasPendingTimer && f.sleeps.count == 1 }
        let oldTimer = f.sleeps.removeFirst()

        f.start(photos: photos(["a", "b", "x"]), origin: .event)
        XCTAssertFalse(f.hasPendingTimer)
        await wait { f.currentImage != nil && f.hasPendingTimer }
        oldTimer.resume()
        await settle()
        XCTAssertEqual(f.playback.currentID, "a")
        XCTAssertEqual(f.origin, .event)

        // An old load of the same photo must not replace the new slideshow's state.
        f.exit()
        f.delayed = ["same"]
        f.start(photos: photos(["same", "old"]), origin: .view)
        await wait { f.waitingLoads["same"]?.count == 1 }
        let stale = f.waitingLoads["same"]!.removeFirst()
        f.delayed = []
        f.start(photos: photos(["same", "new"]), origin: .view)
        await wait { f.currentImage != nil && f.hasPendingTimer }
        let shown = f.currentImage
        f.missing = ["same"]
        stale.resume(returning: nil)
        await settle()
        XCTAssertEqual(f.playback.currentID, "same")
        XCTAssertTrue(f.currentImage === shown)
        XCTAssertTrue(f.isActive)

        f.togglePause()
        XCTAssertFalse(f.hasPendingTimer)
        f.releaseTimers()
        await settle()
        XCTAssertEqual(f.playback.currentID, "same")
    }

    func testLargeSlideshowKeepsOnlyNearbyImages() async {
        let f = fixture()
        let ids = (0..<60).map { "p\($0)" }
        f.start(photos: photos(ids), origin: .view)
        await wait { f.currentImage != nil && f.hasPendingTimer }
        for i in 1..<60 {
            f.next()
            await wait { f.playback.currentID == ids[i] && f.hasPendingTimer }
            await Task.yield()
            XCTAssertLessThanOrEqual(f.cachedImageIDs.count, 3)
            let allowed: Set<String> = [ids[i], ids[(i + 1) % ids.count], ids[i - 1]]
            XCTAssertTrue(f.cachedImageIDs.isSubset(of: allowed), "\(f.cachedImageIDs)")
        }
        XCTAssertEqual(f.playback.currentID, "p59")
        XCTAssertTrue(f.decodedSizes.allSatisfy { $0 == 1200 })
        f.exit()
        assertClosed(f)
    }

    func testSavedImagesAreDecodedDownToScreenSize() throws {
        let image = SlideshowFixture.makeImage(width: 1600, height: 800)
        XCTAssertNotNil(ThumbDiskCache.write(image, dataRoot: root, libraryPath: nil, id: "large"))
        let decoded = try XCTUnwrap(SlideshowImages.thumbnail(dataRoot: root, id: "large", maxPixel: 600))
        XCTAssertEqual(decoded.width, 600)
        XCTAssertEqual(decoded.height, 300)

        let small = SlideshowFixture.makeImage(width: 40, height: 20)
        XCTAssertNotNil(ThumbDiskCache.write(small, dataRoot: root, libraryPath: nil, id: "small"))
        let kept = try XCTUnwrap(SlideshowImages.thumbnail(dataRoot: root, id: "small", maxPixel: 600))
        XCTAssertEqual(kept.width, 40)
        XCTAssertEqual(kept.height, 20)
        XCTAssertNil(SlideshowImages.thumbnail(dataRoot: root, id: "absent", maxPixel: 600))
    }

    private func writeCatalog() throws -> String {
        let library = root.appendingPathComponent("photos").path
        let dir = root.appendingPathComponent("catalog").appendingPathComponent(LibraryIdentity.key(library))
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let lines = [
            #"{"complete":true,"count":5,"v":1}"#,
            #"{"day":"2024-01-01","kind":"photo","name":"a.jpg","path":"a"}"#,
            #"{"day":"2024-01-01","kind":"photo","name":"b.jpg","path":"b"}"#,
            #"{"day":"2024-01-01","kind":"photo","name":"c.jpg","path":"c"}"#,
            #"{"day":"2024-01-02","kind":"photo","name":"d.jpg","path":"d"}"#,
            #"{"day":"2024-01-02","kind":"photo","name":"e.jpg","path":"e"}"#,
        ]
        try (lines.joined(separator: "\n") + "\n").write(to: dir.appendingPathComponent("photos.jsonl"), atomically: true, encoding: .utf8)
        return library
    }

    func testSummarySlideshowReadsEveryPhotoFromTheSavedIndex() async throws {
        let library = try writeCatalog()
        let local = try XCTUnwrap(SlideshowIndex.load(dataRoot: root, libraryPath: library, filters: false))
        var snapshot = SavedLibrarySnapshot.empty
        snapshot.libraryName = "Synthetic"
        snapshot.catalog = try String(
            contentsOf: root.appendingPathComponent("catalog").appendingPathComponent(LibraryIdentity.key(library)).appendingPathComponent("photos.jsonl"),
            encoding: .utf8
        )
        try LibrarySnapshotStore.save(snapshot, directory: root)
        let saved = try XCTUnwrap(SlideshowIndex.load(dataRoot: root, libraryPath: nil, filters: true))

        for index in [local, saved] {
            var all = SlideshowIndexRequest()
            all.eventsView = true
            XCTAssertEqual(Set(index.choose(all).photos.map(\.id)), Set(["a", "b", "c", "d", "e"]))

            var selected = SlideshowIndexRequest()
            selected.eventsView = true
            selected.selectedEventIDs = ["2024-01-02"]
            XCTAssertEqual(index.choose(selected).origin, .selection)
            XCTAssertEqual(Set(index.choose(selected).photos.map(\.id)), Set(["d", "e"]))

            var open = SlideshowIndexRequest()
            open.openDay = "2024-01-01"
            XCTAssertEqual(index.choose(open).origin, .event)
            XCTAssertEqual(Set(index.choose(open).photos.map(\.id)), Set(["a", "b", "c"]))
        }
        XCTAssertNil(SlideshowIndex.load(dataRoot: root, libraryPath: root.appendingPathComponent("other").path, filters: false))

        let f = fixture()
        var continuation: CheckedContinuation<Void, Never>?
        f.prepare {
            await withCheckedContinuation { continuation = $0 }
            var request = SlideshowIndexRequest()
            request.openDay = "2024-01-01"
            return local.choose(request)
        }
        XCTAssertTrue(f.isPresented)
        XCTAssertTrue(f.isLoadingPhotos)
        await wait { continuation != nil }
        continuation?.resume()
        await wait { f.isActive && f.currentImage != nil }
        XCTAssertFalse(f.isLoadingPhotos)
        XCTAssertEqual(f.playback.count, 3)

        // Esc while the list loads cancels the start.
        continuation = nil
        f.prepare {
            await withCheckedContinuation { continuation = $0 }
            return local.choose(SlideshowIndexRequest())
        }
        await wait { continuation != nil }
        f.handle(.exit)
        assertClosed(f)
        continuation?.resume()
        await settle()
        assertClosed(f)
        XCTAssertFalse(f.isActive)

        // With no saved index, nothing plays in its place.
        f.prepare { nil }
        await wait { !f.isPresented }
        assertClosed(f)
        XCTAssertNotNil(f.note)
    }

    func testIntervalIsSavedAndReadIndependentlyOfLocale() throws {
        XCTAssertTrue(SlideshowTiming.save(4.5, dataRoot: root, libraryPath: nil))
        let file = SlideshowTiming.file(in: root)
        XCTAssertEqual(try String(contentsOf: file, encoding: .utf8), "4.5\n")
        XCTAssertEqual(SlideshowTiming.load(dataRoot: root), 4.5)

        // Values written by the earlier format, with a point or a regional comma.
        try "6.5\n".write(to: file, atomically: true, encoding: .utf8)
        XCTAssertEqual(SlideshowTiming.load(dataRoot: root), 6.5)
        try String(format: "%.1f\n", locale: Locale(identifier: "de_DE"), 7.5).write(to: file, atomically: true, encoding: .utf8)
        XCTAssertEqual(try String(contentsOf: file, encoding: .utf8), "7,5\n")
        XCTAssertEqual(SlideshowTiming.load(dataRoot: root), 7.5)

        try "not a number\n".write(to: file, atomically: true, encoding: .utf8)
        XCTAssertEqual(SlideshowTiming.load(dataRoot: root), SlideshowTiming.standard)
    }
}
#endif
