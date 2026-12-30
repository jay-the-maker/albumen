// SPDX-License-Identifier: Apache-2.0

import XCTest

@testable import AlbumenFolder

final class BrowserStateTests: XCTestCase {
    func testLaunchLoadsTheCacheWithoutWalking() {
        let plan = LibraryLaunchPlan.choose(hasCatalog: true)
        XCTAssertEqual(plan, .loadCache)
        XCTAssertFalse(plan.walksLibrary)
        XCTAssertEqual(McpArguments.catalog(library: "/photos/library"), ["--library", "/photos/library", "--catalog"])
        XCTAssertFalse(McpArguments.catalog(library: "/photos/library").contains("--scan-stream"))
    }

    func testLaunchScansOnlyWhenTheCacheIsMissing() {
        let plan = LibraryLaunchPlan.choose(hasCatalog: false)
        XCTAssertEqual(plan, .scan)
        XCTAssertTrue(plan.walksLibrary)
        XCTAssertEqual(McpArguments.scan(library: "/photos/library"), ["--library", "/photos/library", "--scan-stream"])
        XCTAssertFalse(McpArguments.scan(library: "/photos/library").contains("--catalog"))
    }

    func testServeLanDoesNotScan() {
        let args = McpArguments.serveLan(library: "/photos/library")
        XCTAssertEqual(args, ["--library", "/photos/library", "--serve-lan"])
        XCTAssertFalse(args.contains("--scan-stream"))
        XCTAssertFalse(args.contains("--catalog"))
    }

    func testRescanWalksTheLibrary() {
        let plan = LibraryLaunchPlan.rescan()
        XCTAssertEqual(plan, .scan)
        XCTAssertTrue(plan.walksLibrary)
    }

    func testSwitchingLibrariesDropsThePreviousList() {
        var session = LibrarySession(libraryPath: "/volumes/raid/a")
        session.showCached(["a/one.jpg", "a/two.jpg"])
        XCTAssertEqual(session.photoIDs, ["a/one.jpg", "a/two.jpg"])
        XCTAssertTrue(session.loadedFromCache)

        session.switchLibrary(to: "/volumes/raid/b")
        XCTAssertEqual(session.libraryPath, "/volumes/raid/b")
        XCTAssertTrue(session.photoIDs.isEmpty)
        XCTAssertFalse(session.loadedFromCache)

        session.showCached(["b/three.jpg"])
        XCTAssertEqual(session.photoIDs, ["b/three.jpg"])
        XCTAssertFalse(session.photoIDs.contains("a/one.jpg"))
    }

    func testTheSameLibraryKeepsItsListUntilReplaced() {
        var session = LibrarySession(libraryPath: "/volumes/raid/a")
        session.showCached(["a/one.jpg"])
        session.switchLibrary(to: "/volumes/raid/a")
        XCTAssertEqual(session.photoIDs, ["a/one.jpg"])
        session.showScanned(["a/one.jpg", "a/new.jpg"])
        XCTAssertEqual(session.photoIDs, ["a/one.jpg", "a/new.jpg"])
        XCTAssertFalse(session.loadedFromCache)
    }

    func testOnlyTheActiveSidebarItemIsHighlighted() {
        for item in SidebarItem.allCases {
            let selection = SidebarSelection(item: item)
            let highlighted = SidebarItem.allCases.filter { selection.isHighlighted($0) }
            XCTAssertEqual(highlighted, [item])
        }
    }

    func testDiagnosticsDoesNotKeepPhotosHighlighted() {
        var selection = SidebarSelection(item: .photos)
        XCTAssertTrue(selection.isHighlighted(.photos))
        selection.select(.diagnostics)
        XCTAssertTrue(selection.isHighlighted(.diagnostics))
        XCTAssertFalse(selection.isHighlighted(.photos))
        XCTAssertFalse(selection.isHighlighted(.events))
        XCTAssertFalse(selection.isHighlighted(.agents))
        selection.select(.agents)
        XCTAssertTrue(selection.isHighlighted(.agents))
        XCTAssertFalse(selection.isHighlighted(.events))
        XCTAssertFalse(selection.isHighlighted(.photos))
        XCTAssertFalse(selection.isHighlighted(.diagnostics))
    }

    func testPairingSitsWithTheLibraryAndToolsSitInAdvanced() {
        XCTAssertEqual(
            SidebarItem.librarySection,
            [.events, .photos, .places, .people, .favorites, .flagged]
        )
        XCTAssertEqual(SidebarItem.advancedSection, [.agents, .diagnostics])
        XCTAssertEqual(SettingsTab.order.map(\.title), ["Devices", "Library", "Advanced"])
        XCTAssertEqual(PhotoCountText.line(266_903), "266,903 photos")
        XCTAssertEqual(PhotoCountText.line(1), "1 photo")
        var selection = SidebarSelection(item: .photos)
        selection.select(.pair)
        XCTAssertTrue(selection.isHighlighted(.pair))
        XCTAssertFalse(selection.isHighlighted(.photos))
        XCTAssertFalse(selection.isHighlighted(.events))
        XCTAssertFalse(selection.isHighlighted(.agents))
        selection.select(.agents)
        XCTAssertTrue(selection.isHighlighted(.agents))
        XCTAssertFalse(selection.isHighlighted(.pair))
        XCTAssertFalse(selection.isHighlighted(.diagnostics))
    }

    func testDiagnosticsAreNewestFirstAndReadable() {
        let status = """
        {"job":"scan","state":"finished","files_scanned":12,"files_read":4,"files_per_second":2.5}
        """
        let log = """
        {"at":"2024-01-01T00:00:00Z","level":"info","job":"scan","message":"older entry"}
        {"at":"2024-06-02T01:02:03Z","level":"error","job":"mcp","message":"newer entry"}
        {"at":"2024-06-02T01:02:04Z","job":"scan","message":"missing level"}
        """
        let entries = DiagnosticsText.entries(jsonl: log)
        XCTAssertEqual(entries.map(\.message), ["newer entry", "older entry"])
        XCTAssertEqual(entries.first?.level, "error")
        XCTAssertEqual(entries.first?.job, "mcp")
        let page = DiagnosticsText.page(statusJSON: status, activityJSONL: log)
        XCTAssertTrue(page.contains("Job: scan (finished)"))
        XCTAssertTrue(page.contains("Files scanned: 12"))
        XCTAssertTrue(page.contains("newer entry"))
        XCTAssertFalse(page.contains("{\"at\""))
        XCTAssertFalse(page.contains("missing level"))
        let newer = page.range(of: "newer entry")
        let older = page.range(of: "older entry")
        XCTAssertNotNil(newer)
        XCTAssertNotNil(older)
        XCTAssertLessThan(newer!.lowerBound, older!.lowerBound)
    }

    func testASavedReportRedactsTheDataFolder() {
        let log = #"{"at":"2024-01-01T00:00:00Z","level":"info","job":"scan","message":"/tmp/albumen-data/note"}"#
        let report = DiagnosticsText.reportJSON(statusJSON: "{}", activityJSONL: log, dataPath: "/tmp/albumen-data")
        XCTAssertTrue(report.contains("<data>"), report)
        XCTAssertFalse(report.contains("/tmp/albumen-data"), report)
        XCTAssertTrue(report.contains("\"entries\""), report)
    }
}

final class ThumbnailSizeTests: XCTestCase {
    private func scratch() throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-thumb-size-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    func testSizeIsClampedAndStepped() {
        XCTAssertEqual(ThumbnailSize.clamp(10), ThumbnailSize.minimum)
        XCTAssertEqual(ThumbnailSize.clamp(900), ThumbnailSize.maximum)
        XCTAssertEqual(ThumbnailSize.clamp(.nan), ThumbnailSize.standard)
        XCTAssertEqual(ThumbnailSize.larger(ThumbnailSize.standard), ThumbnailSize.standard + ThumbnailSize.step)
        XCTAssertEqual(ThumbnailSize.smaller(ThumbnailSize.minimum), ThumbnailSize.minimum)
        XCTAssertEqual(ThumbnailSize.larger(ThumbnailSize.maximum), ThumbnailSize.maximum)
    }

    func testSavedSizeComesBackAndMissingSizeIsStandard() throws {
        let root = try scratch()
        XCTAssertEqual(ThumbnailSize.load(dataRoot: root), ThumbnailSize.standard)
        XCTAssertTrue(ThumbnailSize.save(240, dataRoot: root, libraryPath: nil))
        XCTAssertEqual(ThumbnailSize.load(dataRoot: root), 240)
    }

    func testSizeIsNotWrittenInsideTheLibrary() throws {
        let library = try scratch()
        let inside = library.appendingPathComponent("albumen-data", isDirectory: true)
        XCTAssertFalse(ThumbnailSize.save(240, dataRoot: inside, libraryPath: library.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: ThumbnailSize.file(in: inside).path))
    }
}

final class EventSkimPlanTests: XCTestCase {
    func testShortEventKeepsEveryPhotoInOrder() {
        let ids = (0..<5).map { "p\($0)" }
        XCTAssertEqual(EventSkimPlan.frames(ids), ids)
    }

    func testLongEventIsCappedAndKeepsEndsAndOrder() {
        let ids = (0..<5000).map { "p\($0)" }
        let frames = EventSkimPlan.frames(ids)
        XCTAssertEqual(frames.count, EventSkimPlan.cap)
        XCTAssertEqual(frames.first, "p0")
        XCTAssertEqual(frames.last, "p4999")
        let numbers = frames.map { Int($0.dropFirst())! }
        XCTAssertEqual(numbers, numbers.sorted())
    }

    func testPointerPositionPicksTheFrameUnderIt() {
        XCTAssertEqual(EventSkimPlan.index(fraction: 0, count: 4), 0)
        XCTAssertEqual(EventSkimPlan.index(fraction: 0.3, count: 4), 1)
        XCTAssertEqual(EventSkimPlan.index(fraction: 0.99, count: 4), 3)
        XCTAssertEqual(EventSkimPlan.index(fraction: 1, count: 4), 3)
        XCTAssertEqual(EventSkimPlan.index(fraction: -2, count: 4), 0)
        XCTAssertEqual(EventSkimPlan.index(fraction: 0.5, count: 0), 0)
    }
}
