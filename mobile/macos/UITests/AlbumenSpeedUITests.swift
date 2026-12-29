// SPDX-License-Identifier: Apache-2.0
import XCTest

/// One sample of the iPhone speed baseline. scripts/measure-ios-speed.sh runs it
/// repeatedly against a generated library.
final class AlbumenSpeedUITests: XCTestCase {
    private let app = XCUIApplication(bundleIdentifier: "photos.albumen.browse.ios")
    private var testLog = ""
    private var appLog = ""
    private var enabled = false

    override func setUpWithError() throws {
        continueAfterFailure = false
        let env = ProcessInfo.processInfo.environment
        guard let dir = env["SPEED_DIR"], let run = env["SPEED_RUN"] else {
            throw XCTSkip("Run through scripts/measure-ios-speed.sh")
        }
        enabled = true
        testLog = dir + "/run-\(run).test.jsonl"
        appLog = dir + "/run-\(run).app.jsonl"
        FileManager.default.createFile(atPath: testLog, contents: Data())
    }

    override func tearDown() {
        if enabled { app.terminate() }
        super.tearDown()
    }

    private func record(_ event: String, _ fields: [String: Any] = [:]) {
        var row = fields
        row["event"] = event
        row["t"] = Date().timeIntervalSince1970
        guard var data = try? JSONSerialization.data(withJSONObject: row, options: [.sortedKeys]),
              let handle = FileHandle(forWritingAtPath: testLog) else {
            XCTFail("could not write the speed test log")
            return
        }
        data.append(0x0A)
        handle.seekToEndOfFile()
        handle.write(data)
        handle.closeFile()
    }

    private func count(_ event: String) -> Int {
        guard let data = FileManager.default.contents(atPath: appLog) else { return 0 }
        return data.split(separator: 0x0A).reduce(0) { total, line in
            guard let row = try? JSONSerialization.jsonObject(with: Data(line)) as? [String: Any],
                  row["event"] as? String == event else { return total }
            return total + 1
        }
    }

    private func waitFor(_ event: String, _ wanted: Int, timeout: Double = 60) throws {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if count(event) >= wanted { return }
            usleep(20_000)
        }
        XCTFail("timed out waiting for \(event) \(wanted)")
        throw NSError(domain: "AlbumenSpeed", code: 1)
    }

    private func screenshot(_ name: String) {
        let env = ProcessInfo.processInfo.environment
        guard env["SPEED_RUN"] == "1", let dir = env["SPEED_DIR"] else { return }
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: dir + "/" + name + ".png"))
    }

    private func visibleTiles() -> [XCUIElement] {
        let window = app.windows.firstMatch.frame
        var result: [XCUIElement] = []
        let tiles = app.buttons.matching(identifier: "tile")
        let total = min(tiles.count, 40)
        for i in 0..<total {
            let tile = tiles.element(boundBy: i)
            guard tile.exists else { continue }
            let f = tile.frame
            if f.width > 0, f.minY > window.minY + 100, f.maxY < window.maxY - 40,
               f.minX >= window.minX, f.maxX <= window.maxX, tile.isHittable {
                result.append(tile)
            }
        }
        return result
    }

    func testSpeedBaseline() throws {
        let env = ProcessInfo.processInfo.environment
        let run = Int(env["SPEED_RUN"] ?? "1") ?? 1
        app.terminate()
        app.launchEnvironment["ALBUMEN_HOME"] = env["SPEED_PHONE_HOME"]
        app.launchEnvironment["ALBUMEN_SPEED_LOG"] = appLog
        app.launchEnvironment["ALBUMEN_SPEED_LAUNCH_TIME"] = String(Date().timeIntervalSince1970)
        record("launch")
        app.launch()
        try waitFor("grid", 1)

        let photos = app.segmentedControls.buttons["Photos"]
        XCTAssertTrue(photos.waitForExistence(timeout: 20))
        photos.tap()
        XCTAssertTrue(app.buttons.matching(identifier: "tile").firstMatch.waitForExistence(timeout: 30))

        let tiles = visibleTiles()
        XCTAssertGreaterThanOrEqual(tiles.count, 3, "the photo grid shows too few tiles")
        guard tiles.count >= 3 else { return }
        // Choose by coordinates. Closing the viewer returns to the same grid.
        let offset = ((run - 1) * 3) % (tiles.count - 2)
        let centers = (0..<3).map { i -> CGPoint in
            let f = tiles[offset + i].frame
            return CGPoint(x: f.midX, y: f.midY)
        }
        let origin = app.windows.firstMatch.coordinate(withNormalizedOffset: .zero)
        for i in 0..<4 {
            let center = centers[i < 3 ? i : 0]
            record("tap", ["index": i])
            let start = Date()
            origin.withOffset(CGVector(dx: center.x, dy: center.y)).tap()
            try waitFor("open", i + 1, timeout: 30)
            record("opened", ["index": i, "ms": Date().timeIntervalSince(start) * 1000])
            XCTAssertTrue(app.descendants(matching: .any)["viewer-preview"].waitForExistence(timeout: 10),
                          "the viewer did not show the full photo")
            if i == 0 { screenshot("viewer") }
            let close = app.buttons["Close"]
            XCTAssertTrue(close.waitForExistence(timeout: 10))
            close.tap()
            XCTAssertTrue(close.waitForNonExistence(timeout: 10))
        }

        let options = XCTMeasureOptions()
        options.iterationCount = 1
        var iteration = 0
        // XCTest runs the block once before the measured iterations and discards that pass.
        measure(metrics: [XCTOSSignpostMetric.scrollDecelerationMetric, XCTClockMetric()], options: options) {
            let measured = iteration > 0
            record("scroll_start", ["iteration": iteration, "measured": measured])
            let window = self.app.windows.firstMatch
            for _ in 0..<3 {
                window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.75))
                    .press(forDuration: 0.05,
                           thenDragTo: window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.25)),
                           withVelocity: .fast, thenHoldForDuration: 0)
            }
            usleep(1_000_000)
            record("scroll_end", ["iteration": iteration, "measured": measured])
            iteration += 1
        }
        XCTAssertEqual(app.state, .runningForeground)
        screenshot("scrolled")
        usleep(800_000)
        record("done")
    }
}
