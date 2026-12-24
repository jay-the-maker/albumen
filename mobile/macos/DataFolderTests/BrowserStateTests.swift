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

    func testACachedLaunchDoesNotWalkWhenTheCatalogIsFinished() {
        XCTAssertFalse(LibraryLaunchPlan.choose(hasCatalog: true).walksLibrary)
        XCTAssertTrue(LibraryLaunchPlan.choose(hasCatalog: false).walksLibrary)
        XCTAssertEqual(McpArguments.serveLan(library: "/photos/library"), ["--library", "/photos/library", "--serve-lan"])
        XCTAssertFalse(McpArguments.serveLan(library: "/photos/library").contains("--scan-stream"))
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
        XCTAssertEqual(SidebarItem.librarySection, [.events, .photos, .places, .people, .favorites])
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
