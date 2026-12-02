// SPDX-License-Identifier: Apache-2.0

import XCTest

@testable import AlbumenFolder

final class DataFolderRootTests: XCTestCase {
    private let fallback = URL(
        fileURLWithPath: "/Users/example/Library/Application Support/albumen",
        isDirectory: true
    )

    func testAlbumenHomeOverridesTheDefault() {
        let home = AlbumenDataFolder.resolvedRoot(
            environment: ["ALBUMEN_HOME": "/tmp/albumen-override"],
            fallback: fallback
        )
        XCTAssertEqual(home.path, "/tmp/albumen-override")
        XCTAssertNotEqual(home.path, fallback.path)
    }

    func testABlankAlbumenHomeUsesTheDefault() {
        let empty = AlbumenDataFolder.resolvedRoot(
            environment: ["ALBUMEN_HOME": ""],
            fallback: fallback
        )
        let blank = AlbumenDataFolder.resolvedRoot(
            environment: ["ALBUMEN_HOME": " \n"],
            fallback: fallback
        )
        let missing = AlbumenDataFolder.resolvedRoot(environment: [:], fallback: fallback)
        XCTAssertEqual(empty.path, fallback.path)
        XCTAssertEqual(blank.path, fallback.path)
        XCTAssertEqual(missing.path, fallback.path)
    }
}
