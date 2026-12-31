// SPDX-License-Identifier: Apache-2.0

import Foundation
import XCTest

@testable import AlbumenFolder

#if os(macOS)
final class MacLibraryBookmarkTests: XCTestCase {
    private var temp: URL!

    override func setUpWithError() throws {
        temp = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-bookmark-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: temp)
    }

    private func savePath(_ url: URL, in directory: URL) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try (url.path + "\n").write(to: directory.appendingPathComponent("library-path.txt"), atomically: true, encoding: .utf8)
    }

    func testFirstLaunchDoesNotAskToRestoreAFolder() {
        let result = LibraryBookmark.restoreMac(root: temp, legacyRoot: nil, sandboxed: true)
        XCTAssertNil(result.url)
        XCTAssertFalse(result.needsReselection)
    }

    func testSandboxWithOnlyASavedPathAsksToChooseAgain() throws {
        let library = temp.appendingPathComponent("Library")
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        let data = temp.appendingPathComponent("Data")
        try savePath(library, in: data)

        let sandboxed = LibraryBookmark.restoreMac(root: data, legacyRoot: nil, sandboxed: true)
        XCTAssertNil(sandboxed.url)
        XCTAssertTrue(sandboxed.needsReselection)

        let local = LibraryBookmark.restoreMac(root: data, legacyRoot: nil, sandboxed: false)
        XCTAssertEqual(local.url?.path, library.path)
        XCTAssertFalse(local.needsReselection)
    }

    func testSandboxWithLegacyPathAsksToChooseAgain() throws {
        let data = temp.appendingPathComponent("Data")
        let legacy = temp.appendingPathComponent("Legacy")
        try FileManager.default.createDirectory(at: data, withIntermediateDirectories: true)
        try savePath(temp, in: legacy)
        let result = LibraryBookmark.restoreMac(root: data, legacyRoot: legacy, sandboxed: true)
        XCTAssertNil(result.url)
        XCTAssertTrue(result.needsReselection)
    }

    func testSandboxWithInvalidOrUnscopedBookmarkAsksToChooseAgain() throws {
        let library = temp.appendingPathComponent("Library")
        let data = temp.appendingPathComponent("Data")
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        try savePath(library, in: data)
        let bookmark = data.appendingPathComponent("library.bookmark")

        try Data("invalid bookmark".utf8).write(to: bookmark)
        var result = LibraryBookmark.restoreMac(root: data, legacyRoot: nil, sandboxed: true)
        XCTAssertNil(result.url)
        XCTAssertTrue(result.needsReselection)

        let unscoped = try library.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
        try unscoped.write(to: bookmark)
        result = LibraryBookmark.restoreMac(root: data, legacyRoot: nil, sandboxed: true)
        XCTAssertNil(result.url)
        XCTAssertTrue(result.needsReselection)
    }
}
#endif
