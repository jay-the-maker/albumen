// SPDX-License-Identifier: Apache-2.0
import XCTest
@testable import AlbumenFolder

final class AppVersionTextTests: XCTestCase {

    func testLineBothPresent() {
        let info: [String: Any] = ["CFBundleShortVersionString": "0.1.0", "CFBundleVersion": "3"]
        XCTAssertEqual(AppVersionText.line(info: info), "Version 0.1.0 (3)")
    }

    func testLineOnlyVersion() {
        let info: [String: Any] = ["CFBundleShortVersionString": "0.1.0"]
        XCTAssertEqual(AppVersionText.line(info: info), "Version 0.1.0")
    }

    func testLineOnlyBuild() {
        let info: [String: Any] = ["CFBundleVersion": "3"]
        XCTAssertEqual(AppVersionText.line(info: info), "Build 3")
    }

    func testLineNeither() {
        let info: [String: Any] = [:]
        XCTAssertEqual(AppVersionText.line(info: info), "Version unavailable")
    }

    func testLineNilDictionary() {
        XCTAssertEqual(AppVersionText.line(info: nil), "Version unavailable")
    }

    func testLineEmptyStrings() {
        let info: [String: Any] = ["CFBundleShortVersionString": "", "CFBundleVersion": "   "]
        XCTAssertEqual(AppVersionText.line(info: info), "Version unavailable")
    }

    func testLineWhitespaceTrimming() {
        let info: [String: Any] = ["CFBundleShortVersionString": " 0.1.0 \n", "CFBundleVersion": "\t3 "]
        XCTAssertEqual(AppVersionText.line(info: info), "Version 0.1.0 (3)")
    }

    func testLineWrongTypes() {
        let info: [String: Any] = ["CFBundleShortVersionString": 1, "CFBundleVersion": true]
        XCTAssertEqual(AppVersionText.line(info: info), "Version unavailable")
    }

    // Accessibility label tests

    func testAccessibilityBothPresent() {
        let info: [String: Any] = ["CFBundleShortVersionString": "0.1.0", "CFBundleVersion": "3"]
        XCTAssertEqual(AppVersionText.accessibilityLabel(info: info), "App version 0.1.0, build 3")
    }

    func testAccessibilityOnlyVersion() {
        let info: [String: Any] = ["CFBundleShortVersionString": "0.1.0"]
        XCTAssertEqual(AppVersionText.accessibilityLabel(info: info), "App version 0.1.0")
    }

    func testAccessibilityOnlyBuild() {
        let info: [String: Any] = ["CFBundleVersion": "3"]
        XCTAssertEqual(AppVersionText.accessibilityLabel(info: info), "App build 3")
    }

    func testAccessibilityNeither() {
        let info: [String: Any] = [:]
        XCTAssertEqual(AppVersionText.accessibilityLabel(info: info), "App version unavailable")
    }

    func testAccessibilityNilDictionary() {
        XCTAssertEqual(AppVersionText.accessibilityLabel(info: nil), "App version unavailable")
    }

    func testAccessibilityEmptyStrings() {
        let info: [String: Any] = ["CFBundleShortVersionString": "", "CFBundleVersion": "   "]
        XCTAssertEqual(AppVersionText.accessibilityLabel(info: info), "App version unavailable")
    }

    func testAccessibilityWhitespaceTrimming() {
        let info: [String: Any] = ["CFBundleShortVersionString": " 0.1.0 \n", "CFBundleVersion": "\t3 "]
        XCTAssertEqual(AppVersionText.accessibilityLabel(info: info), "App version 0.1.0, build 3")
    }

    func testAccessibilityWrongTypes() {
        let info: [String: Any] = ["CFBundleShortVersionString": 1, "CFBundleVersion": true]
        XCTAssertEqual(AppVersionText.accessibilityLabel(info: info), "App version unavailable")
    }

    func testDevicesFooterShowsAppVersion() throws {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Shared/LibraryViews.swift")
        let views = try String(contentsOf: url, encoding: .utf8)
        let start = try XCTUnwrap(views.range(of: "struct DevicesRolesSheet: View"))
        let rest = views[start.upperBound...]
        let end = try XCTUnwrap(rest.range(of: "private var backupLine: String?"))
        let devices = rest[..<end.lowerBound]
        XCTAssertTrue(devices.contains(".safeAreaInset(edge: .bottom"))
        XCTAssertTrue(devices.contains("AppVersionLabel()"))
        XCTAssertTrue(devices.contains(".background(AlbumenTheme.canvas)"))
    }
}
