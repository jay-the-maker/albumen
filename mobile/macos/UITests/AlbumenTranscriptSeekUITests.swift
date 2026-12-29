import XCTest

/// Taps an iPhone search result that matched spoken words and checks that the
/// video starts playing near the matched segment's start.
///
/// Needs a simulator paired with a synthetic library that holds a generated
/// spoken video and its transcript (scripts/check-transcript-seek.sh).
final class AlbumenTranscriptSeekUITests: XCTestCase {
    let app = XCUIApplication(bundleIdentifier: "photos.albumen.browse.ios")

    var shots: String {
        (ProcessInfo.processInfo.environment["SIMULATOR_HOST_HOME"] ?? NSHomeDirectory())
            + "/albumen/runs/transcript-seek/shots/"
    }

    func snap(_ name: String) {
        let png = XCUIScreen.main.screenshot().pngRepresentation
        try? png.write(to: URL(fileURLWithPath: shots + name + ".png"))
    }

    func testTranscriptHitOpensVideoAtMatchedSegment() throws {
        continueAfterFailure = false
        let env = ProcessInfo.processInfo.environment
        guard let home = env["ALBUMEN_SEEK_HOME"], !home.isEmpty else {
            throw XCTSkip("ALBUMEN_SEEK_HOME is not set; run scripts/check-transcript-seek.sh")
        }
        let query = env["ALBUMEN_SEEK_QUERY"] ?? "orange kayak"
        let segmentStart = Double(env["ALBUMEN_SEEK_SEGMENT_START"] ?? "") ?? 0
        XCTAssertGreaterThan(segmentStart, 3, "the fixture's matched segment should start well after 0")
        try? FileManager.default.createDirectory(atPath: shots, withIntermediateDirectories: true)

        app.launchEnvironment["ALBUMEN_HOME"] = home
        app.launch()
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 20))
        sleep(6)

        let photos = app.segmentedControls.buttons["Photos"]
        if photos.waitForExistence(timeout: 8) {
            photos.tap()
            sleep(2)
        }

        // Pull down to reveal the search field if it is hidden.
        var search = app.searchFields.firstMatch
        if !search.waitForExistence(timeout: 4) {
            app.swipeDown()
            search = app.searchFields.firstMatch
        }
        XCTAssertTrue(search.waitForExistence(timeout: 8), "no search field")
        search.tap()
        search.typeText(query)
        sleep(3)
        snap("01-search-hit")

        // The snippet sits inside the tile button, which merges its children
        // into one accessibility element, so look for the identifier on any
        // element and fall back to the tile's combined label.
        let snippet = app.descendants(matching: .any).matching(identifier: "transcript-snippet").firstMatch
        var snippetShown = snippet.waitForExistence(timeout: 10)
        if !snippetShown {
            let tile = app.buttons.matching(identifier: "tile").firstMatch
            snippetShown = tile.exists && tile.label.localizedCaseInsensitiveContains(query)
            print("SEEK snippet element missing; tile label=\(tile.exists ? tile.label : "<none>")")
        }
        if !snippetShown {
            print("SEEK hierarchy:\n\(app.debugDescription)")
        }
        XCTAssertTrue(snippetShown, "no transcript snippet on the search hit")
        let tiles = app.buttons.matching(identifier: "tile")
        XCTAssertEqual(tiles.count, 1, "the spoken phrase should match exactly the spoken video")
        tiles.firstMatch.tap()

        let position = app.staticTexts["video-position"].firstMatch
        XCTAssertTrue(position.waitForExistence(timeout: 15), "video player did not appear")
        let phrase = app.staticTexts["transcript-match-phrase"].firstMatch
        let phraseShown = phrase.waitForExistence(timeout: 4)
        snap("02-opened-at-match")
        XCTAssertTrue(phraseShown, "matched phrase was not shown")

        // Let playback settle, then read the player's current time.
        sleep(2)
        let value = (position.value as? String) ?? ""
        let current = Double(value) ?? -1
        print("SEEK segment_start=\(segmentStart) player_time=\(current) label=\(position.label)")
        snap("03-playing-near-match")
        // Playback starts about one second before the matched words and keeps
        // playing, so allow the lead-in plus a few seconds of playback.
        XCTAssertGreaterThanOrEqual(current, segmentStart - 2.0, "player started too early: \(current) vs segment \(segmentStart)")
        XCTAssertLessThanOrEqual(current, segmentStart + 6.0, "player is past the matched segment: \(current)")
        XCTAssertTrue(app.buttons["Pause"].exists, "video is not playing")

        // The search field's clear button is also labelled "Close", so close
        // the viewer through its own button, the first match on screen.
        let close = app.buttons.matching(identifier: "Close").firstMatch
        if close.exists && close.isHittable { close.tap() }
        app.terminate()
    }
}
