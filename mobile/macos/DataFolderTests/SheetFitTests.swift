// SPDX-License-Identifier: Apache-2.0

import XCTest

/// A phone sheet must never ask for more width than the screen has (320 to 440 points).
/// A fixed minimum width pushes the content past the left edge and clips the toggles and the Done button.
/// This reads the view source, so it fails the day someone adds such a width back.
final class SheetFitTests: XCTestCase {
    private func source(_ name: String) throws -> String {
        let here = URL(fileURLWithPath: #filePath)
        let file = here.deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("Shared/\(name)")
        return try String(contentsOf: file, encoding: .utf8)
    }

    func testNoPanelDemandsAMinimumWidthOnThePhone() throws {
        let text = try source("LibraryViews.swift")
        var offenders: [String] = []
        for (index, line) in text.split(separator: "\n", omittingEmptySubsequences: false).enumerated() {
            let code = line.trimmingCharacters(in: .whitespaces)
            if code.contains(".frame(minWidth:") && !code.contains("idealWidth") {
                offenders.append("LibraryViews.swift:\(index + 1): \(code)")
            }
        }
        XCTAssertEqual(offenders, [], "Use .desktopMinSize(width:height:), which does nothing on iOS: \(offenders)")
    }

    func testNoFixedWidthWiderThanASmallPhone() throws {
        let text = try source("LibraryViews.swift")
        let pattern = try NSRegularExpression(pattern: #"\.frame\(width: (\d+)"#)
        var offenders: [String] = []
        for (index, line) in text.split(separator: "\n", omittingEmptySubsequences: false).enumerated() {
            let value = String(line)
            let range = NSRange(value.startIndex..., in: value)
            for match in pattern.matches(in: value, range: range) {
                if let r = Range(match.range(at: 1), in: value), let width = Int(value[r]), width > 300 {
                    offenders.append("LibraryViews.swift:\(index + 1): \(value.trimmingCharacters(in: .whitespaces))")
                }
            }
        }
        XCTAssertEqual(offenders, [], "A fixed width over 300 points cannot fit a 320 point screen: \(offenders)")
    }

    func testDevicesSheetShowsOneTitle() throws {
        let text = try source("LibraryViews.swift")
        XCTAssertEqual(text.components(separatedBy: ".navigationTitle(\"Devices & Roles\")").count - 1, 1)
        XCTAssertFalse(text.contains("Text(\"Devices & Roles\")"), "The title is already in the navigation bar")
    }
}

