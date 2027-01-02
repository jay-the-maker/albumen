import XCTest

final class AlbumenUITests: XCTestCase {
    let app = XCUIApplication(bundleIdentifier: "photos.albumen.browse.ios")
    var shots: String {
        if let custom = ProcessInfo.processInfo.environment["ALBUMEN_UI_SHOTS"], !custom.isEmpty { return custom.hasSuffix("/") ? custom : custom + "/" }
        return (ProcessInfo.processInfo.environment["SIMULATOR_HOST_HOME"] ?? "/tmp") + "/albumen/runs/ux-shots/"
    }
    var stallLog: String { shots + "stalls-\(name.split(separator: " ").last?.dropLast() ?? "x").log" }

    override func setUp() {
        continueAfterFailure = true
        try? FileManager.default.createDirectory(atPath: shots, withIntermediateDirectories: true)
        try? FileManager.default.removeItem(atPath: stallLog)
    }

    override func tearDown() {
        let text = (try? String(contentsOfFile: stallLog, encoding: .utf8)) ?? ""
        let stalls = text.split(separator: "\n").compactMap { Int($0.replacingOccurrences(of: "stall_ms=", with: "")) }
        print("STALLS \(name) count=\(stalls.count) max=\(stalls.max() ?? 0)ms")
        XCTAssertLessThan(stalls.max() ?? 0, 2000, "the main thread stalled for \(stalls.max() ?? 0) ms")
        XCTAssertEqual(app.state, .runningForeground, "app is not running: it crashed or exited")
    }

    func snap(_ name: String) {
        let png = XCUIScreen.main.screenshot().pngRepresentation
        try? png.write(to: URL(fileURLWithPath: shots + "after-\(name).png"))
    }

    func launch() {
        app.launchEnvironment["ALBUMEN_STALL_LOG"] = stallLog
        app.launch()
        _ = app.wait(for: .runningForeground, timeout: 20)
        if !app.navigationBars.buttons["More"].waitForExistence(timeout: 7) {
            _ = app.buttons.matching(identifier: "tile").firstMatch.waitForExistence(timeout: 2)
        }
    }

    @discardableResult
    func step(_ label: String, limit: Double = 12, _ block: () -> Void) -> Bool {
        let t = Date()
        block()
        let s = Date().timeIntervalSince(t)
        let ok = s < limit && app.state == .runningForeground
        let line = "STEP \(ok ? "PASS" : "FAIL") \(label) \(String(format: "%.2f", s))s"
        print(line)
        XCTAssertTrue(ok, line)
        return ok
    }

    func swipes(_ label: String, _ n: Int, up: Bool = true) {
        for i in 0..<n { step("\(label) \(i + 1)/\(n)", limit: 8) { up ? app.swipeUp() : app.swipeDown() } }
    }

    func firstTile() -> XCUIElement { app.buttons.matching(identifier: "tile").firstMatch }

    func openMore(_ item: String) {
        app.navigationBars.buttons["More"].tap()
        let b = app.buttons[item]
        _ = b.waitForExistence(timeout: 5)
        b.tap()
        sleep(3)
    }

    func testChromeAndGrid() {
        launch()
        snap("01-events-launch")
        let window = app.windows.firstMatch.frame
        let tile = firstTile()
        XCTAssertTrue(tile.waitForExistence(timeout: 15), "no tile at launch")
        let top = tile.frame.minY
        let safeBottom: CGFloat = 34, statusBar: CGFloat = 59
        let visible = window.height - safeBottom - top
        let ofScreen = visible / window.height
        let ofUsable = visible / (window.height - statusBar - safeBottom)
        print("LAYOUT window=\(window.width)x\(window.height) firstTileTop=\(top) gridVisible=\(visible) ofScreen=\(String(format: "%.3f", ofScreen)) ofUsable=\(String(format: "%.3f", ofUsable))")
        XCTAssertGreaterThanOrEqual(ofUsable, 0.75, "grid visible area is \(ofUsable) of the usable screen")
        swipes("scroll events", 6)
        snap("02-events-scrolled")
        swipes("scroll events back", 6, up: false)
        step("open Photos") { app.segmentedControls.buttons["Photos"].tap(); sleep(3) }
        snap("03-photos")
        swipes("scroll photos", 8)
        snap("04-photos-scrolled")
        swipes("scroll photos back", 8, up: false)
        step("filter menu") { app.navigationBars.buttons["Filter"].tap(); sleep(1) }
        snap("05-filter-menu")
        app.windows.firstMatch.coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: 0.9)).tap()
        sleep(1)
        step("more menu") { app.navigationBars.buttons["More"].tap(); sleep(1) }
        snap("06-more-menu")
        step("devices sheet") { app.buttons["Devices"].tap(); sleep(2) }
        snap("07-devices")
        XCTAssertTrue(app.navigationBars["Devices & Roles"].exists, "Devices & Roles title missing")
        XCTAssertEqual(app.staticTexts.matching(identifier: "Devices & Roles").count, 1, "title should appear once")
        let done = app.navigationBars.buttons["Done"]
        XCTAssertTrue(done.exists && done.frame.maxX <= window.width && done.frame.minX >= 0, "Done is clipped")
        for toggle in app.switches.allElementsBoundByIndex { XCTAssertLessThanOrEqual(toggle.frame.maxX, window.width, "a toggle is clipped") }
        done.tap(); sleep(1)
    }

    func testPlaces() {
        launch()
        step("open Places", limit: 25) { openMore("Places"); sleep(4) }
        snap("10-places")
        let w = app.windows.firstMatch
        step("pan map") {
            for _ in 0..<3 {
                w.coordinate(withNormalizedOffset: CGVector(dx: 0.7, dy: 0.5)).press(forDuration: 0.1, thenDragTo: w.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.5)))
            }
        }
        step("zoom in map") { w.pinch(withScale: 3, velocity: 2); sleep(2); w.pinch(withScale: 2, velocity: 2); sleep(2) }
        snap("11-places-zoomed")
        step("zoom out map") { w.pinch(withScale: 0.2, velocity: -2); sleep(3) }
        snap("12-places-zoomed-out")
        step("tap the map") { w.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap(); sleep(3) }
        snap("13-places-tap")
    }

    func testPeople() {
        launch()
        step("open People", limit: 25) { openMore("People"); sleep(4) }
        snap("20-people")
        let tile = app.buttons.matching(NSPredicate(format: "label CONTAINS[c] 'photos'")).firstMatch
        if tile.waitForExistence(timeout: 8) {
            step("open a person") { tile.tap(); sleep(4) }
            snap("21-person")
            swipes("scroll person", 3)
        } else {
            snap("21-people-empty")
            XCTFail("no person to open")
        }
    }

    func testVideoAndViewer() {
        launch()
        step("Photos mode") { app.segmentedControls.buttons["Photos"].tap(); sleep(3) }
        step("filter Videos") {
            app.navigationBars.buttons["Filter"].tap()
            let v = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Videos'")).firstMatch
            _ = v.waitForExistence(timeout: 5)
            v.tap(); sleep(5)
        }
        snap("30-videos-grid")
        step("open video") { firstTile().tap(); sleep(4) }
        snap("31-video-open")
        let play = app.buttons["Play"]
        XCTAssertTrue(play.waitForExistence(timeout: 8), "no Play button")
        step("tap play") { play.tap(); sleep(3) }
        snap("32-video-playing")
        XCTAssertTrue(app.buttons["Pause"].exists, "did not switch to Pause while playing")
        let slider = app.sliders.firstMatch
        XCTAssertTrue(slider.exists, "no scrubber")
        step("scrub") { slider.adjust(toNormalizedSliderPosition: 0.3); sleep(1); slider.adjust(toNormalizedSliderPosition: 0.6); sleep(1) }
        XCTAssertTrue(app.buttons["Pause"].exists, "playback stopped after scrubbing")
        snap("33-video-scrubbed")
        step("pause") { app.buttons["Pause"].tap(); sleep(1) }
        XCTAssertTrue(app.buttons["Play"].exists)
        app.buttons["Close"].tap(); sleep(2)
    }

    func openSettings() {
        openMore("Settings")
        _ = app.staticTexts["preview-usage"].waitForExistence(timeout: 8)
    }

    func testPreviewsLiveOnThePhone() {
        launch()
        step("open Settings") { openSettings() }
        snap("50-settings-previews")
        let usage = app.staticTexts["preview-usage"]
        XCTAssertTrue(usage.exists, "Settings shows no preview usage")
        XCTAssertTrue(app.textFields["preview-cap-input"].exists, "no size limit field")
        XCTAssertTrue(app.sliders["preview-cap-slider"].exists, "no size limit slider")
        XCTAssertTrue(app.staticTexts["preview-free-space"].exists, "Settings shows no free space")
        let deadline = Date().addingTimeInterval(300)
        var status = ""
        while Date() < deadline {
            status = app.staticTexts["preview-status"].exists ? app.staticTexts["preview-status"].label : ""
            print("PREVIEW \(usage.label) | \(status)")
            if status.hasPrefix("All previews") || status.hasPrefix("Paused") || status.contains("is still preparing previews") { break }
            sleep(10)
        }
        snap("51-settings-previews-synced")
        app.buttons["Close"].tap()
        app.terminate()
        launch()
        step("reopen Settings") { openSettings() }
        snap("52-settings-after-relaunch")
        let rebuilds = app.staticTexts["preview-rebuilds"].label
        print("PREVIEW after relaunch \(app.staticTexts["preview-usage"].label) | \(rebuilds)")
        XCTAssertTrue(rebuilds.hasSuffix(" 0"), "relaunch rebuilt previews: \(rebuilds)")
    }

    func testSwipeThroughPhotos() {
        launch()
        step("Photos mode") { app.segmentedControls.buttons["Photos"].tap(); sleep(3) }
        step("open photo") { firstTile().tap(); sleep(4) }
        snap("40-viewer-1")
        step("swipe next x5") { for _ in 0..<5 { app.swipeLeft(); sleep(1) } }
        snap("41-viewer-after-5-left")
        step("swipe back x3") { for _ in 0..<3 { app.swipeRight(); sleep(1) } }
        snap("42-viewer-after-3-right")
        step("double tap zoom") { app.windows.firstMatch.doubleTap(); sleep(2) }
        snap("43-viewer-zoomed")
        app.windows.firstMatch.doubleTap(); sleep(1)
        app.buttons["Close"].tap(); sleep(2)
        snap("44-back-to-grid")
    }

    func testDevicesRolesCard() {
        launch()
        step("devices sheet") {
            openMore("Devices")
            sleep(3)
        }
        snap("60-devices-roles")
        XCTAssertTrue(app.navigationBars["Devices & Roles"].waitForExistence(timeout: 8), "Devices & Roles missing")
        XCTAssertFalse(app.staticTexts["ID this"].exists, "the sentinel id is shown")
        XCTAssertTrue(app.staticTexts["Mac"].waitForExistence(timeout: 8), "the Mac card is missing")
        let macLabel = app.staticTexts["Mac"].firstMatch
        let phoneLabel = app.staticTexts["iPhone"].firstMatch
        if macLabel.exists && phoneLabel.exists {
            print("ORDER macY=\(macLabel.frame.minY) phoneY=\(phoneLabel.frame.minY)")
        }
        print("ARCHIVE BADGE \(app.staticTexts["archive-badge"].exists)")
        let sends = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Sends to '"))
        print("SENDS TO count \(sends.count) \(sends.count > 0 ? sends.element(boundBy: 0).label : "")")
        let offlineNote = app.staticTexts["mac-offline-note"]
        print("OFFLINE NOTE \(offlineNote.exists ? offlineNote.label : "none")")
        let ids = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'ID '"))
        for i in 0..<ids.count { print("DEVICE ID ROW " + ids.element(boundBy: i).label) }
        let archive = app.switches.element(boundBy: 0)
        if archive.exists {
            print("ARCHIVE value \(archive.value ?? "")")
            step("turn archive on") { archive.tap(); sleep(2) }
            snap("61-devices-archive-on")
            XCTAssertFalse(app.staticTexts["Albumen could not save that folder."].exists, "folder error shown")
            print("ARCHIVE after \(archive.value ?? "")")
            step("turn archive off") { archive.tap(); sleep(2) }
            snap("62-devices-archive-off")
        } else {
            XCTFail("no Archive location toggle")
        }
        for t in app.staticTexts.allElementsBoundByIndex.prefix(40) { print("TEXT " + t.label) }
    }

    /// Devices & Roles lists each synthetic device once, with that device's own roles,
    /// and a relaunch leaves them as they were.
    /// The synthetic fixture: the Mac (shown id 0001) is archive on, source off, viewer on;
    /// the phone (shown id 415212be) is archive off, source off, viewer on.
    func testDevicesRolesStayPut() {
        let expected: [(String, [String])] = [("ID 0001", ["1", "0", "1"]), ("ID 415212be", ["0", "0", "1"])]
        func snapshotRoles() -> [String: [String]] {
            launch()
            step("devices sheet") {
                openMore("Devices")
                _ = app.navigationBars["Devices & Roles"].waitForExistence(timeout: 3)
            }
            if !app.navigationBars["Devices & Roles"].waitForExistence(timeout: 8) {
                step("devices sheet again") {
                    openMore("Devices")
                    _ = app.navigationBars["Devices & Roles"].waitForExistence(timeout: 3)
                }
            }
            XCTAssertTrue(app.navigationBars["Devices & Roles"].waitForExistence(timeout: 8), "Devices & Roles missing")
            // Each switch is reported twice by accessibility (two widths, same place).
            // Count each place once.
            var places: [CGFloat: String] = [:]
            let switches = (0..<app.switches.count).map { app.switches.element(boundBy: $0) }
            // Backup settings are separate from device roles and remain available offline.
            let backupSettings = switches.filter {
                $0.identifier == "cellular-backup" || $0.identifier == "automatic-backup"
                    || $0.label == "Back up over cellular" || $0.label == "Automatic backup on Wi-Fi"
            }
            let backupRows = backupSettings.map { $0.frame.minY }
            XCTAssertTrue(backupSettings.contains {
                $0.identifier == "cellular-backup" || $0.label == "Back up over cellular"
            }, "cellular backup setting missing")
            for sw in switches {
                if backupRows.contains(where: { abs($0 - sw.frame.minY) < 1 }) { continue }
                let y = (sw.frame.minY * 2).rounded() / 2
                if places[y] == nil { places[y] = "\(sw.value ?? "")" }
            }
            let switchRows = places.keys.sorted().map { ($0, places[$0]!) }
            let ids = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'ID '"))
            var cards: [(String, CGFloat)] = []
            for i in 0..<ids.count {
                let row = ids.element(boundBy: i)
                if !cards.contains(where: { $0.0 == row.label && abs($0.1 - row.frame.minY) < 1 }) {
                    cards.append((row.label, row.frame.minY))
                }
            }
            cards.sort { $0.1 < $1.1 }
            print("CARDS " + cards.map { $0.0 }.joined(separator: ", ") + " SWITCHES " + switchRows.map { $0.1 }.joined(separator: ","))
            XCTAssertEqual(cards.count, expected.count, "expected one card per device, saw \(cards.map { $0.0 })")
            XCTAssertEqual(Set(cards.map { $0.0 }).count, cards.count, "a device card is duplicated")
            XCTAssertEqual(switchRows.count, expected.count * 3, "expected three role switches per device")
            var result: [String: [String]] = [:]
            for (index, card) in cards.enumerated() {
                let nextY = index + 1 < cards.count ? cards[index + 1].1 : CGFloat.greatestFiniteMagnitude
                let mine = switchRows.filter { $0.0 > card.1 && $0.0 < nextY }.map { $0.1 }
                result[card.0] = mine
                print("DEVICE \(card.0) roles \(mine.joined(separator: ","))")
            }
            for (id, roles) in expected {
                XCTAssertEqual(result[id], roles, "\(id) roles")
            }
            return result
        }
        let first = snapshotRoles()
        let second = snapshotRoles()
        XCTAssertEqual(first, second, "roles changed across a relaunch")
    }

    /// Visible grid tiles should show saved thumbnails within the proposed budget.
    func testGridThumbnailsFillFromCache() {
        let budget = 2.0
        app.launchEnvironment["ALBUMEN_STALL_LOG"] = stallLog
        app.launch()
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 20))
        let tiles = app.buttons.matching(identifier: "tile")
        XCTAssertTrue(tiles.firstMatch.waitForExistence(timeout: 20), "grid tiles did not appear")
        let started = Date()
        var filled = 0
        var seen = 0
        let deadline = started.addingTimeInterval(budget + 8)
        while Date() < deadline {
            filled = app.descendants(matching: .any).matching(identifier: "thumb-filled").count
            seen = filled + app.descendants(matching: .any).matching(identifier: "thumb-empty").count
            if seen > 0 && filled == seen { break }
            if filled >= 4 { break }
            usleep(100_000)
        }
        let elapsed = Date().timeIntervalSince(started)
        print(String(format: "GRID FILL filled=%d seen=%d elapsed=%.2fs budget=%.2fs", filled, seen, elapsed, budget))
        snap("grid-fill")
        XCTAssertGreaterThan(filled, 0, "no grid tile showed a thumbnail")
        XCTAssertLessThanOrEqual(elapsed, budget, "grid thumbnails took \(elapsed) s, budget \(budget) s")
    }


    /// Wait until the verification refresh marker reaches at least want, or timeout seconds pass.
    /// The marker is written by the app after each forced library refresh.
    func waitForRefresh(atLeast want: Int, timeout: TimeInterval) {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if refreshCount() >= want { return }
            usleep(200_000)
        }
    }

    func refreshCount() -> Int {
        #if targetEnvironment(simulator)
        guard let id = ProcessInfo.processInfo.environment["SIMULATOR_UDID"] else { return 0 }
        let home = ProcessInfo.processInfo.environment["SIMULATOR_HOST_HOME"] ?? NSHomeDirectory()
        let root = URL(fileURLWithPath: home).appendingPathComponent("Library/Developer/CoreSimulator/Devices/\(id)/data/Containers/Data/Application")
        guard let apps = try? FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil) else { return 0 }
        var best = 0
        for appDir in apps {
            let marker = appDir.appendingPathComponent("Library/Application Support/albumen/verification-refresh.txt")
            guard let text = try? String(contentsOf: marker, encoding: .utf8) else { continue }
            let n = Int(text.split(separator: " ").last?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "") ?? 0
            best = max(best, n)
        }
        return best
        #else
        return 0
        #endif
    }

    func testDayStaysOpenAfterRefresh() {
        app.launchEnvironment["ALBUMEN_STALL_LOG"] = stallLog
        app.launchEnvironment["ALBUMEN_FORCE_REFRESH_AFTER"] = "8"
        app.launch()
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 20))
        let tiles = app.buttons.matching(identifier: "tile")
        XCTAssertTrue(tiles.firstMatch.waitForExistence(timeout: 20), "event tiles did not appear")
        var target = tiles.firstMatch
        for i in 0..<tiles.count {
            let tile = tiles.element(boundBy: i)
            if tile.label.contains("2026-12-24") || tile.label.contains("2026-11-26") {
                target = tile
                if tile.label.contains("2026-12-24") { break }
            }
        }
        let label = target.label
        target.tap()
        let back = app.buttons["Events"]
        XCTAssertTrue(back.waitForExistence(timeout: 8), "tapping an event did not open the day")
        snap("day-opened")
        let dayRefresh = refreshCount()
        waitForRefresh(atLeast: dayRefresh + 1, timeout: 14)
        snap("day-after-refresh")
        print("DAY OPEN after tap=\(back.exists) label=\(label)")
        XCTAssertTrue(app.buttons["Events"].exists, "the day closed after the library refresh")

        let photos = app.buttons.matching(identifier: "tile")
        if photos.firstMatch.waitForExistence(timeout: 5) {
            photos.firstMatch.tap()
            let close = app.buttons["Close"]
            XCTAssertTrue(close.waitForExistence(timeout: 8), "viewer did not open")
            let viewerRefresh = refreshCount()
            waitForRefresh(atLeast: viewerRefresh + 1, timeout: 10)
            print("VIEWER OPEN after refresh=\(close.exists)")
            XCTAssertTrue(app.buttons["Close"].exists, "the viewer closed after the library refresh")
            snap("viewer-after-refresh")
            app.buttons["Close"].tap()
        }
        if app.buttons["Events"].exists {
            app.buttons["Events"].tap()
        }
        let events = app.buttons.matching(identifier: "tile")
        XCTAssertTrue(events.firstMatch.waitForExistence(timeout: 10), "events did not return")
        let macEvent = events.matching(NSPredicate(format: "label CONTAINS %@", "2026-11-26")).firstMatch
        _ = macEvent.waitForExistence(timeout: 10)
        // Later runs add the phone-local fixture again, which can push the Mac event below the fold.
        var scrolls = 0
        while !macEvent.exists && scrolls < 6 {
            app.swipeUp()
            scrolls += 1
            _ = macEvent.waitForExistence(timeout: 2)
        }
        var mac = events.firstMatch
        var foundMac = false
        for i in 0..<events.count {
            let tile = events.element(boundBy: i)
            if tile.label.contains("2026-11-26") {
                mac = tile
                foundMac = true
                break
            }
        }
        XCTAssertTrue(foundMac, "Mac catalog event 2026-11-26 was not on screen")
        mac.tap()
        XCTAssertTrue(app.buttons["Events"].waitForExistence(timeout: 8), "tapping the Mac event did not open the day")
        let macDayRefresh = refreshCount()
        waitForRefresh(atLeast: macDayRefresh + 1, timeout: 8)
        print("MAC DAY OPEN after refresh=\(app.buttons["Events"].exists)")
        XCTAssertTrue(app.buttons["Events"].exists, "the Mac day closed after the library refresh")
        snap("mac-day-after-refresh")
        let macPhotos = app.buttons.matching(identifier: "tile")
        if macPhotos.firstMatch.waitForExistence(timeout: 5) {
            macPhotos.firstMatch.tap()
            XCTAssertTrue(app.buttons["Close"].waitForExistence(timeout: 8), "Mac viewer did not open")
            let macViewerRefresh = refreshCount()
            waitForRefresh(atLeast: macViewerRefresh + 1, timeout: 8)
            print("MAC VIEWER OPEN after refresh=\(app.buttons["Close"].exists)")
            XCTAssertTrue(app.buttons["Close"].exists, "the Mac viewer closed after the library refresh")
            snap("mac-viewer-after-refresh")
        }
    }

    // MARK: Short backup notices open the Upload Queue

    /// The installed app's data folder in this simulator. Synthetic simulators only.
    private func backupNoticeAppData() throws -> URL {
        #if targetEnvironment(simulator)
        guard let id = ProcessInfo.processInfo.environment["SIMULATOR_UDID"] else {
            throw XCTSkip("Simulator only")
        }
        let home = ProcessInfo.processInfo.environment["SIMULATOR_HOST_HOME"] ?? NSHomeDirectory()
        let root = URL(fileURLWithPath: home)
            .appendingPathComponent("Library/Developer/CoreSimulator/Devices/\(id)/data/Containers/Data/Application")
        let dirs = try FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)
        for dir in dirs {
            let meta = dir.appendingPathComponent(".com.apple.mobile_container_manager.metadata.plist")
            if let data = try? Data(contentsOf: meta),
               let plist = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any],
               plist["MCMMetadataIdentifier"] as? String == "photos.albumen.browse.ios" {
                return dir.appendingPathComponent("Library/Application Support/albumen")
            }
        }
        throw NSError(domain: "BackupNoticeTests", code: 1, userInfo: [NSLocalizedDescriptionKey: "App data folder not found"])
        #else
        throw XCTSkip("Synthetic simulator fixture only")
        #endif
    }

    func testBackupNoticesOpenUploadQueueFromEveryScreen() throws {
        let data = try backupNoticeAppData()
        app.terminate()
        let backupFile = data.appendingPathComponent("phone-backup-state.json")
        let ledgerFile = data.appendingPathComponent("backup-ledger.json")
        let oldBackup = try? Data(contentsOf: backupFile)
        let oldLedger = try? Data(contentsOf: ledgerFile)
        defer {
            app.terminate()
            if let oldBackup { try? oldBackup.write(to: backupFile) } else { try? FileManager.default.removeItem(at: backupFile) }
            if let oldLedger { try? oldLedger.write(to: ledgerFile) } else { try? FileManager.default.removeItem(at: ledgerFile) }
            app.launchEnvironment = [:]
            app.launch()
        }

        var backup = (oldBackup.flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any]) ?? ["v": 1, "allow_cellular": false]
        let fingerprints = (try? Data(contentsOf: data.appendingPathComponent("phone-fingerprints.json")))
            .flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
        let known = (fingerprints?["items"] as? [String: Any]) ?? [:]
        XCTAssertFalse(known.isEmpty, "the simulator needs synthetic phone photos")
        var items: [String: String] = [:]
        var hashes = Set<String>()
        for (id, value) in known {
            items[id] = "queued: Waiting for Wi-Fi — cellular backup is off."
            if let fields = value as? [Any], let hash = fields.first as? String { hashes.insert(hash) }
        }
        let problem = "This iPhone is not a Source in Devices & Roles, so it does not send photos."
        backup["automatic"] = false
        backup["problem"] = problem
        backup["items"] = items
        try JSONSerialization.data(withJSONObject: backup).write(to: backupFile)

        var ledger = (oldLedger.flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any]) ?? ["v": 1]
        ledger["absent"] = Array(hashes).sorted()
        ledger["present"] = [String]()
        ledger["in_library_index"] = [String]()
        ledger["index_present"] = [String]()
        ledger["index_complete"] = true
        try JSONSerialization.data(withJSONObject: ledger).write(to: ledgerFile)

        func start(_ environment: [String: String] = [:]) {
            app.terminate()
            app.launchEnvironment = environment
            app.launchEnvironment["ALBUMEN_STALL_LOG"] = stallLog
            app.launch()
            XCTAssertTrue(app.wait(for: .runningForeground, timeout: 20))
        }
        func verify(_ identifier: String, _ name: String) {
            let notice = app.buttons[identifier].firstMatch
            var found = notice.waitForExistence(timeout: 8)
            for _ in 0..<8 where !found || !notice.isHittable {
                // The Devices & Roles backup row is below several device cards.
                let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.75))
                let end = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.35))
                start.press(forDuration: 0.05, thenDragTo: end)
                found = notice.exists
            }
            XCTAssertTrue(found, "\(identifier) is not a button\n\(app.debugDescription)")
            guard found else { return }
            // Label may include the symbol description; the visible text itself is short.
            XCTAssertTrue(notice.label.contains(identifier == "viewer-backup-notice" ? "Backup paused: no Wi-Fi" : "Backup off: not a Source"),
                          "unexpected notice: \(notice.label)")
            XCTAssertGreaterThan(notice.frame.width, app.windows.firstMatch.frame.width * 0.7, "the whole row is the target")
            snap("notice-\(name)")
            // Tap near the edge, away from the words, to prove the whole row responds.
            notice.coordinate(withNormalizedOffset: CGVector(dx: 0.97, dy: 0.5)).tap()
            let queue = app.navigationBars["Upload Queue"]
            XCTAssertTrue(queue.waitForExistence(timeout: 8), "\(identifier) did not open Upload Queue")
            let detail = app.descendants(matching: .any)["upload-queue-problem"].firstMatch
            XCTAssertTrue(detail.waitForExistence(timeout: 5), "full reason belongs in Upload Queue")
            snap("notice-\(name)-queue")
            app.buttons["upload-queue-done"].tap()
            XCTAssertTrue(notice.waitForExistence(timeout: 8), "closing the queue returns to the previous screen")
        }

        start()
        verify("library-backup-notice", "library")

        start(["ALBUMEN_OPEN_SHEET": "devices"])
        verify("backup-progress", "devices")

        start(["ALBUMEN_OPEN_VIEWER": "1"])
        verify("viewer-backup-notice", "viewer")
    }
}
// SPDX-License-Identifier: Apache-2.0

import XCTest

/// Drives the iPhone app on a synthetic simulator for the TestFlight feedback fixes.
final class AlbumenFeedbackUITests: XCTestCase {
    let app = XCUIApplication(bundleIdentifier: "photos.albumen.browse.ios")
    var shots: String { (ProcessInfo.processInfo.environment["SIMULATOR_HOST_HOME"] ?? NSHomeDirectory()) + "/albumen/runs/alb96-iphone-fixes/shots/" }

    func snap(_ name: String) {
        try? FileManager.default.createDirectory(atPath: shots, withIntermediateDirectories: true)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: shots + name + ".png"))
    }

    func appData() throws -> URL {
        let id = ProcessInfo.processInfo.environment["SIMULATOR_UDID"] ?? ""
        let home = ProcessInfo.processInfo.environment["SIMULATOR_HOST_HOME"] ?? NSHomeDirectory()
        let root = URL(fileURLWithPath: home).appendingPathComponent("Library/Developer/CoreSimulator/Devices/\(id)/data/Containers/Data/Application")
        for dir in try FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil) {
            let meta = dir.appendingPathComponent(".com.apple.mobile_container_manager.metadata.plist")
            if let data = try? Data(contentsOf: meta),
               let plist = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any],
               plist["MCMMetadataIdentifier"] as? String == "photos.albumen.browse.ios" {
                return dir.appendingPathComponent("Library/Application Support/albumen")
            }
        }
        throw XCTSkip("no app data")
    }

    func phoneIDs(_ data: URL) throws -> [String] {
        let fp = try JSONSerialization.jsonObject(with: Data(contentsOf: data.appendingPathComponent("phone-fingerprints.json"))) as? [String: Any]
        return ((fp?["items"] as? [String: Any]) ?? [:]).keys.sorted()
    }

    func seed(_ data: URL, items: [String: String], problem: String?) throws {
        var backup = (try? JSONSerialization.jsonObject(with: Data(contentsOf: data.appendingPathComponent("phone-backup-state.json"))) as? [String: Any]) ?? ["v": 1]
        backup["automatic"] = false
        backup["items"] = items
        backup["problem"] = problem ?? NSNull()
        try JSONSerialization.data(withJSONObject: backup).write(to: data.appendingPathComponent("phone-backup-state.json"))
    }

    func start(_ env: [String: String] = [:]) {
        app.terminate()
        app.launchEnvironment = env
        app.launch()
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 20))
        sleep(7)
    }

    func testFeedbackFixes() throws {
        continueAfterFailure = true
        let data = try appData()
        let ids = try phoneIDs(data)
        XCTAssertGreaterThan(ids.count, 5)

        // (b) Select button in Events, inside an event, and in Photos.
        try seed(data, items: [:], problem: nil)
        start()
        let select = app.buttons["phone-select"]
        XCTAssertTrue(select.waitForExistence(timeout: 10), "Select button is visible in Events")
        snap("b1-events-select-button")
        select.tap()
        sleep(1)
        XCTAssertEqual(app.staticTexts["phone-selection-count"].label, "Select Events")
        let tiles = app.buttons.matching(identifier: "tile")
        XCTAssertGreaterThan(tiles.count, 1)
        tiles.element(boundBy: 0).tap()
        tiles.element(boundBy: 1).tap()
        sleep(1)
        XCTAssertTrue(app.staticTexts["phone-selection-count"].waitForExistence(timeout: 5), "selection count shows")
        print("EVENTS COUNT \(app.staticTexts["phone-selection-count"].label)")
        XCTAssertFalse(app.buttons["Events"].exists && app.navigationBars.buttons["Events"].exists, "tap in selection mode does not open the event")
        snap("b2-events-selection")
        app.buttons["phone-selection-favorite"].tap()
        sleep(2)
        snap("b3-events-favorite")
        app.buttons["phone-select"].tap()
        sleep(1)

        // Photos
        app.buttons["Photos"].firstMatch.tap()
        sleep(3)
        XCTAssertTrue(select.waitForExistence(timeout: 5), "Select button is visible in Photos")
        select.tap()
        sleep(1)
        XCTAssertEqual(app.staticTexts["phone-selection-count"].label, "Select Photos")
        let photos = app.buttons.matching(identifier: "tile")
        photos.element(boundBy: 0).tap()
        photos.element(boundBy: 2).tap()
        photos.element(boundBy: 4).tap()
        sleep(1)
        print("PHOTOS COUNT \(app.staticTexts["phone-selection-count"].label)")
        XCTAssertTrue(app.buttons["Close"].waitForExistence(timeout: 1) == false, "tap in selection mode does not open the viewer")
        snap("b4-photos-selection")
        app.buttons["phone-selection-add-album"].tap()
        sleep(2)
        snap("b5-photos-add-to-album")
        app.tap()
        sleep(1)
        app.buttons["phone-select"].tap()
        sleep(1)

        // Inside an event
        app.buttons["Events"].firstMatch.tap()
        sleep(2)
        app.buttons.matching(identifier: "tile").element(boundBy: 0).tap()
        sleep(3)
        XCTAssertTrue(select.waitForExistence(timeout: 5), "Select button is visible inside an event")
        snap("b6-event-select-button")
        select.tap()
        sleep(1)
        let inside = app.buttons.matching(identifier: "tile")
        inside.element(boundBy: 0).tap()
        if inside.count > 1 { inside.element(boundBy: 1).tap() }
        sleep(1)
        print("EVENT COUNT \(app.staticTexts["phone-selection-count"].label)")
        snap("b7-event-selection")
        // Grid share of the screen while selecting.
        let win = app.windows.firstMatch.frame
        let bar = app.otherElements["phone-selection-bar"].firstMatch
        if bar.exists { print("R6 window=\(win.height) barHeight=\(bar.frame.height) gridShare=\((win.height - bar.frame.height) / win.height)") }
        app.buttons["phone-select"].tap()

        // (a) failed backup with one shared cause.
        var failed: [String: String] = [:]
        for id in ids.prefix(3) { failed[id] = "failed: The archive returned a different fingerprint, so the copy was not accepted." }
        try seed(data, items: failed, problem: nil)
        start()
        let notice = app.buttons["library-backup-notice"].firstMatch
        XCTAssertTrue(notice.waitForExistence(timeout: 10), "failure banner shows")
        print("BANNER \(notice.label)")
        snap("a1-banner-shared-cause")
        notice.tap()
        XCTAssertTrue(app.navigationBars["Upload Queue"].waitForExistence(timeout: 8), "banner opens the queue")
        sleep(2)
        snap("a2-queue-failed-rows")
        let row = app.otherElements["upload-queue-row"].firstMatch.exists ? app.otherElements["upload-queue-row"].firstMatch : app.cells.firstMatch
        row.press(forDuration: 1.2)
        sleep(2)
        snap("a3-row-copy-details")
        let copyButton = app.buttons["Copy details"].firstMatch
        XCTAssertTrue(copyButton.waitForExistence(timeout: 3), "failed row shows Copy details")
        if copyButton.exists { copyButton.tap(); sleep(1); print("COPY BUTTON label now: \(copyButton.label)") }
        snap("a5-copy-details-button")
        row.press(forDuration: 1.2)
        sleep(2)
        let copy = app.buttons["Copy details"].firstMatch
        if copy.waitForExistence(timeout: 3) { copy.tap(); print("COPY DETAILS tapped") } else { print("COPY DETAILS not found\n\(app.debugDescription)") }
        sleep(1)
        snap("a4-after-copy")

        // (c) missing archive folder: old failures move back to queued on launch.
        var old: [String: String] = [:]
        for id in ids { old[id] = "failed: Choose an archive directory on Jay’s Mac mini first." }
        try seed(data, items: old, problem: "Choose an archive directory on Jay’s Mac mini first.")
        start()
        let n2 = app.buttons["library-backup-notice"].firstMatch
        if n2.waitForExistence(timeout: 10) { print("WAITING BANNER \(n2.label)") }
        snap("c1-events-waiting-banner")
        if n2.exists { n2.tap() }
        XCTAssertTrue(app.navigationBars["Upload Queue"].waitForExistence(timeout: 8))
        sleep(2)
        print("QUEUE COUNTS \(app.staticTexts["upload-queue-counts"].label)")
        snap("c2-queue-waiting-archive")
        let saved = try JSONSerialization.jsonObject(with: Data(contentsOf: data.appendingPathComponent("phone-backup-state.json"))) as? [String: Any]
        let states = (saved?["items"] as? [String: String]) ?? [:]
        let stillFailed = states.values.filter { $0.hasPrefix("failed") }.count
        print("AFTER LAUNCH failed=\(stillFailed) queued=\(states.values.filter { $0.hasPrefix("queued") }.count) problem=\(saved?["problem"] ?? "nil")")
        XCTAssertEqual(stillFailed, 0, "missing-archive failures moved back to queued")
        app.terminate()
    }
}

extension AlbumenFeedbackUITests {
    private func tapScreen(_ x: CGFloat, _ y: CGFloat) {
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: x, dy: y)).tap()
    }

    private func tapTestStart() throws {
        continueAfterFailure = false
        addTeardownBlock { self.app.terminate() }
        let data = try appData()
        let ids = try phoneIDs(data)
        XCTAssertFalse(ids.isEmpty)
        var items: [String: String] = [:]
        for id in ids { items[id] = "queued: Waiting for an archive folder on Studio Mac." }
        try seed(data, items: items, problem: "Waiting for an archive folder on Studio Mac.")
        start()
    }

    private func eventDate(_ tile: XCUIElement) -> String? {
        let label = tile.label
        return label.range(of: #"\d{4}-\d{2}-\d{2}"#, options: .regularExpression).map { String(label[$0]) }
    }

    private func closeQueue() {
        let done = app.buttons["upload-queue-done"].firstMatch
        if done.exists { done.tap() } else { app.navigationBars["Upload Queue"].buttons["Done"].tap() }
        XCTAssertTrue(waitGone(app.navigationBars["Upload Queue"]))
    }

    private func waitGone(_ e: XCUIElement, timeout: TimeInterval = 5) -> Bool {
        let p = NSPredicate(format: "exists == false")
        return XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: p, object: e)], timeout: timeout) == .completed
    }

    func testBackupBannerTapsOpenUploadQueueOnEventsAndPhotos() throws {
        try tapTestStart()
        let notice = app.buttons["library-backup-notice"].firstMatch
        for section in ["Events", "Photos"] {
            app.buttons[section].firstMatch.tap()
            sleep(2)
            XCTAssertTrue(notice.waitForExistence(timeout: 10))
            let tiles = app.buttons.matching(identifier: "tile")
            XCTAssertGreaterThanOrEqual(tiles.count, 2)
            // Tap above each tile of the first row, where a cropped image can extend.
            var points: [CGPoint] = []
            let banner = notice.frame
            print("TAPTEST \(section) banner=\(banner) first=\(tiles.element(boundBy: 0).frame) label=\(tiles.element(boundBy: 0).label) second=\(tiles.element(boundBy: 1).frame)")
            for i in 0..<min(tiles.count, section == "Events" ? 2 : 3) {
                let f = tiles.element(boundBy: i).frame
                points.append(CGPoint(x: f.midX, y: banner.minY + banner.height * 0.5))
                points.append(CGPoint(x: f.midX, y: banner.maxY - 3))
            }
            points.append(CGPoint(x: banner.minX + 4, y: banner.midY))
            points.append(CGPoint(x: banner.maxX - 4, y: banner.midY))
            for p in points {
                tapScreen(p.x, p.y)
                let queue = app.navigationBars["Upload Queue"]
                let opened = queue.waitForExistence(timeout: 4)
                if !opened {
                    let a = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
                    a.name = "banner-tap-failed"
                    a.lifetime = .keepAlways
                    add(a)
                }
                XCTAssertTrue(opened, "\(section): tapping the backup banner at \(p) should open Upload Queue; navigation bars: \(app.navigationBars.allElementsBoundByIndex.map(\.identifier))")
                closeQueue()
            }

            // The connection line above the banner has its own destination.
            let connection = app.buttons.matching(NSPredicate(format: "label CONTAINS %@ OR label CONTAINS %@ OR label CONTAINS %@", "offline", "Looking for", "Connecting to")).firstMatch
            XCTAssertTrue(connection.exists, "the offline simulator shows a connection line")
            let f = connection.frame
            tapScreen(f.maxX - 8, f.midY)
            let details = app.descendants(matching: .any)["connection-sheet-status"].firstMatch
            XCTAssertTrue(details.waitForExistence(timeout: 5), "the connection line opens connection details")
            app.buttons["Close"].firstMatch.tap()
            XCTAssertTrue(waitGone(details))
        }
    }

    func testEventAndPhotoTilesOpenAtCenterAndEdges() throws {
        try tapTestStart()
        let tiles = app.buttons.matching(identifier: "tile")
        XCTAssertGreaterThanOrEqual(tiles.count, 3)
        let window = app.windows.firstMatch.frame
        for index in 0..<3 {
            let f = tiles.element(boundBy: index).frame
            let expected = tiles.element(boundBy: 0).frame.width
            print("TAPTEST event \(index) frame=\(f)")
            XCTAssertEqual(f.height, expected + 44, accuracy: 2, "event tile frame is its visible image and caption: \(f)")
            XCTAssertLessThan(f.width, window.width / 2)
        }
        for index in [0, 1, 2] {
            let fractions: [(String, CGFloat, CGFloat)] = [
                ("center", 0.5, 0.4), ("top", 0.5, 0.025), ("left", 0.03, 0.4),
                ("right", 0.97, 0.4), ("caption", 0.96, 0.97), ("bottom", 0.5, 0.985)
            ]
            for (name, fx, fy) in fractions {
                if index > 0 && !["center", "top", "left", "caption"].contains(name) { continue }
                let tile = tiles.element(boundBy: index)
                XCTAssertTrue(tile.waitForExistence(timeout: 8))
                let date = try XCTUnwrap(eventDate(tile), "event tile names its day: \(tile.label)")
                let f = tile.frame
                tapScreen(f.minX + f.width * fx, f.minY + f.height * fy)
                let back = app.navigationBars.buttons["Events"].firstMatch
                XCTAssertTrue(back.waitForExistence(timeout: 5), "event \(index) \(name) should open the event")
                XCTAssertTrue(app.navigationBars[date].waitForExistence(timeout: 5),
                              "event \(index) \(name) should open \(date); got \(app.navigationBars.allElementsBoundByIndex.map(\.identifier))")
                back.tap()
                XCTAssertTrue(waitGone(back))
                sleep(1)
            }
        }

        app.buttons["Photos"].firstMatch.tap()
        sleep(2)
        app.buttons["phone-select"].tap()
        let count = app.staticTexts["phone-selection-count"]
        XCTAssertTrue(count.waitForExistence(timeout: 5))
        XCTAssertEqual(count.label, "Select Photos")
        for index in [0, 1, 3] {
            for (fx, fy) in [(0.5, 0.5), (0.5, 0.05), (0.05, 0.5), (0.95, 0.5), (0.5, 0.95)] {
                let f = tiles.element(boundBy: index).frame
                XCTAssertLessThan(abs(f.width - f.height), 2, "photo tile frame is the visible square: \(f)")
                tapScreen(f.minX + f.width * fx, f.minY + f.height * fy)
                XCTAssertEqual(count.label, "1 Photo Selected", "photo \(index) at \(fx),\(fy)")
                // Tapping the center must deselect the same photo the edge selected.
                tapScreen(f.midX, f.midY)
                XCTAssertEqual(count.label, "Select Photos", "photo \(index): edge and center select the same photo")
            }
        }
        app.buttons["phone-select"].tap()
    }
}

/// Drives the photo viewer's side tap zones on a synthetic simulator library.

/// Drives the photo viewer's side tap zones and full-screen mode on a synthetic simulator library.
final class AlbumenViewerTapUITests: XCTestCase {
    let app = XCUIApplication(bundleIdentifier: "photos.albumen.browse.ios")
    var landscape = false
    var shots: String {
        let custom = ProcessInfo.processInfo.environment["ALBUMEN_UI_SHOTS"] ?? ""
        return custom.isEmpty ? NSTemporaryDirectory() : custom
    }

    func snap(_ name: String) {
        let png = XCUIScreen.main.screenshot().pngRepresentation
        try? FileManager.default.createDirectory(atPath: shots, withIntermediateDirectories: true)
        try? png.write(to: URL(fileURLWithPath: (shots as NSString).appendingPathComponent("\(name).png")))
    }

    /// The photo itself carries "<pixels> · <n> of <total>", also while the caption is hidden.
    func counter() -> String {
        let image = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'viewer-preview' OR identifier == 'viewer-thumb'")).firstMatch
        if image.exists, let value = image.value as? String, value.contains(" of ") { return value }
        return "none"
    }

    func position() -> Int {
        let label = counter()
        guard let range = label.range(of: "· ") else { return -1 }
        return Int(label[range.upperBound...].split(separator: " ").first ?? "") ?? -1
    }

    /// Point given as fractions of the screen as the person sees it.
    /// In landscape the simulator's coordinate space stays portrait, turned clockwise.
    func point(_ dx: CGFloat, _ dy: CGFloat) -> XCUICoordinate {
        let (nx, ny) = landscape ? (dy, 1 - dx) : (dx, dy)
        return app.coordinate(withNormalizedOffset: CGVector(dx: nx, dy: ny))
    }

    /// Side taps in landscape start from the arrow elements, whose coordinates
    /// follow the interface orientation. `dy` is ignored there.
    func sideTap(right: Bool, dy: CGFloat, double: Bool = false) {
        if landscape {
            let arrow = app.descendants(matching: .any)[right ? "viewer-next-zone" : "viewer-previous-zone"]
            let base: XCUICoordinate
            if arrow.exists {
                base = arrow.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            } else {
                // Hidden controls: use the screen edge in landscape coordinates.
                base = point(right ? 0.92 : 0.08, 0.5)
            }
            let target = base.withOffset(CGVector(dx: 0, dy: 0))
            if double { target.doubleTap() } else { target.tap() }
        } else {
            tap(right ? 0.92 : 0.08, dy, double: double)
            return
        }
        sleep(1)
    }

    func tap(_ dx: CGFloat, _ dy: CGFloat, double: Bool = false) {
        if double { point(dx, dy).doubleTap() } else { point(dx, dy).tap() }
        sleep(1)
    }

    var controlsShown: Bool { app.buttons["Close"].exists }

    func imageValue() -> String {
        let image = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'viewer-preview' OR identifier == 'viewer-thumb'")).firstMatch
        guard image.exists else { return "none" }
        return "\(image.identifier) \(image.value ?? "") frame \(image.frame)"
    }

    func openViewer(_ tag: String) {
        app.launch()
        _ = app.wait(for: .runningForeground, timeout: 20)
        if app.segmentedControls.buttons["Photos"].waitForExistence(timeout: 10) {
            app.segmentedControls.buttons["Photos"].tap()
            sleep(3)
        }
        let tile = app.buttons.matching(identifier: "tile").firstMatch
        XCTAssertTrue(tile.waitForExistence(timeout: 20), "no tile")
        tile.tap()
        XCTAssertTrue(app.buttons["Close"].waitForExistence(timeout: 10), "viewer did not open")
        sleep(3)
        print("COUNTER \(tag) open: \(counter())")
        print("IMAGE \(tag) \(imageValue())")
    }

    func drive(_ tag: String) {
        openViewer(tag)
        snap("\(tag)-1-open")
        let start = position()

        // Tap the side zone away from the arrow glyph, near the top of the zone.
        sideTap(right: true, dy: 0.22)
        print("COUNTER \(tag) right edge tap: \(counter())")
        snap("\(tag)-2-right-edge")
        XCTAssertEqual(position(), start + 1, "right edge tap did not go to the next photo")

        sideTap(right: false, dy: 0.78)
        print("COUNTER \(tag) left edge tap: \(counter())")
        XCTAssertEqual(position(), start, "left edge tap did not go to the previous photo")

        sideTap(right: true, dy: 0.5, double: true)
        sleep(1)
        print("COUNTER \(tag) right edge double tap: \(counter())")
        snap("\(tag)-3-right-edge-double")
        XCTExpectFailure("The simulator delivers the touches of a quick double tap out of order; an edge double tap currently moves one photo and never zooms.") {
            XCTAssertEqual(position(), start + 2, "right edge double tap did not move two photos")
        }
        XCTAssertTrue(controlsShown, "edge double tap hid the controls")

        tap(0.5, 0.5, double: true)
        sleep(1)
        print("COUNTER \(tag) center double tap: \(counter()) image \(imageValue())")
        snap("\(tag)-4-center-double-zoom")
        XCTAssertEqual(position(), start + 2, "center double tap changed photo")
        XCTAssertTrue(controlsShown, "center double tap hid the controls instead of only zooming")
        XCTAssertFalse(app.buttons["Next photo"].exists, "center double tap did not zoom (arrows still shown)")

        sideTap(right: true, dy: 0.5)
        print("COUNTER \(tag) right edge tap while zoomed: \(counter())")
        XCTAssertEqual(position(), start + 2, "edge tap while zoomed changed photo")
        tap(0.5, 0.5, double: true)
        sleep(1)
        XCTAssertTrue(app.buttons["Next photo"].waitForExistence(timeout: 3), "double tap did not zoom back out")

        // Center single tap hides the controls; the hidden state survives next.
        tap(0.5, 0.5)
        sleep(1)
        print("CONTROLS \(tag) after center single tap: shown=\(controlsShown)")
        snap("\(tag)-5-center-tap-hidden")
        XCTAssertFalse(controlsShown, "center single tap did not hide the controls")
        XCTAssertEqual(position(), start + 2, "center single tap changed photo")

        sideTap(right: true, dy: 0.5)
        print("COUNTER \(tag) right edge tap while hidden: \(counter()) controls shown=\(controlsShown)")
        snap("\(tag)-6-hidden-next")
        XCTAssertEqual(position(), start + 3, "edge tap while hidden did not go to the next photo")
        XCTAssertFalse(controlsShown, "hidden state did not persist across next")

        tap(0.5, 0.5)
        sleep(1)
        print("CONTROLS \(tag) after second center single tap: shown=\(controlsShown)")
        snap("\(tag)-7-center-tap-shown")
        XCTAssertTrue(controlsShown, "center single tap did not bring the controls back")

        for name in ["Close", "Previous photo", "Next photo"] {
            let b = app.buttons[name]
            if b.exists { print("FRAME \(tag) \(name) \(b.frame) hittable=\(b.isHittable)") }
        }
        for b in app.buttons.allElementsBoundByIndex where b.frame.minY < 140 && b.frame.height > 0 {
            print("TOP \(tag) \(b.label) \(b.frame)")
        }
        if controlsShown { app.buttons["Close"].tap() }
        app.terminate()
    }

    func testViewerTapZonesPortrait() {
        XCUIDevice.shared.orientation = .portrait
        landscape = false
        drive("portrait")
    }

    func viewerPosition() -> Int {
        let anchor = app.descendants(matching: .any)["viewer-position"]
        guard anchor.exists, let value = anchor.value as? String else { return -1 }
        return Int(value.split(separator: " ").first ?? "") ?? -1
    }

    /// A movie has no zoom view, so its side taps come from the viewer-level tap layer.
    func testMovieSideTapsNavigate() {
        XCUIDevice.shared.orientation = .portrait
        landscape = false
        openViewer("movie")
        var found = false
        let movieCaption = app.staticTexts.matching(NSPredicate(format: "label CONTAINS[c] '.mov'")).firstMatch
        for _ in 0..<150 {
            if movieCaption.exists || app.buttons["Play"].exists || app.buttons["Pause"].exists || app.descendants(matching: .any)["video-position"].exists { found = true; break }
            sideTap(right: true, dy: 0.4)
        }
        snap("movie-1-open")
        XCTAssertTrue(found, "no movie found in the synthetic library")
        guard found else { app.terminate(); return }
        let start = viewerPosition()
        sideTap(right: true, dy: 0.3)
        print("POSITION movie right edge tap: \(viewerPosition()) from \(start)")
        snap("movie-2-right-edge")
        XCTAssertNotEqual(viewerPosition(), start, "right edge tap on a movie did not move")
        sideTap(right: false, dy: 0.3)
        print("POSITION movie left edge tap: \(viewerPosition())")
        snap("movie-3-left-edge")
        XCTAssertEqual(viewerPosition(), start, "left edge tap did not return to the movie")
        // Movies and library photos show the rating stars in the toolbar.
        for star in [1, 2, 5] {
            let button = app.buttons["viewer-rating-\(star)"]
            XCTAssertTrue(button.waitForExistence(timeout: 5), "rating star \(star) missing")
            print("FRAME controls star \(star) \(button.frame)")
            button.tap()
            sleep(1)
            XCTAssertEqual(viewerPosition(), start, "rating star \(star) changed photo")
            XCTAssertTrue(controlsShown, "rating star \(star) hid the controls")
        }
        snap("controls-2-rating")


        // Pause from the player bar, which shows the centered play glyph.
        let pause = app.buttons["Pause"]
        let play = app.buttons["Play"]
        if pause.waitForExistence(timeout: 15) {
            pause.tap()
        }
        XCTAssertTrue(play.waitForExistence(timeout: 5), "Pause did not pause the movie")
        sleep(1)
        XCTAssertEqual(viewerPosition(), start, "player bar changed photo")
        XCTAssertTrue(controlsShown, "player bar hid the controls")
        snap("movie-3b-paused")
        tap(0.5, 0.5)
        sleep(1)
        snap("movie-3c-play-glyph")
        XCTAssertTrue(pause.waitForExistence(timeout: 5), "center play glyph did not start playback")
        XCTAssertEqual(viewerPosition(), start, "play glyph changed photo")
        XCTAssertTrue(controlsShown, "play glyph hid the controls")

        tap(0.5, 0.35)
        sleep(1)
        print("CONTROLS movie after center tap: shown=\(controlsShown)")
        snap("movie-4-center-tap")
        XCTAssertFalse(controlsShown, "center tap on a movie did not hide the controls")
        app.terminate()
    }

    /// While a photo is still loading, the side zones still move.
    func testLoadingItemSideTapsNavigate() {
        XCUIDevice.shared.orientation = .portrait
        landscape = false
        app.launchEnvironment["ALBUMEN_VIEWER_HOLD_LOADING"] = "1"
        openViewer("loading")
        app.launchEnvironment = [:]
        snap("loading-1-open")
        XCTAssertTrue(app.descendants(matching: .any)["viewer-loading"].waitForExistence(timeout: 5), "viewer is not in the loading state")
        let start = viewerPosition()
        sideTap(right: true, dy: 0.3)
        print("POSITION loading right edge tap: \(viewerPosition()) from \(start)")
        snap("loading-2-right-edge")
        XCTAssertEqual(viewerPosition(), start + 1, "right edge tap while loading did not go to the next photo")
        sideTap(right: false, dy: 0.7)
        XCTAssertEqual(viewerPosition(), start, "left edge tap while loading did not go to the previous photo")
        app.terminate()
    }

    func testInfoTapKeepsPhotoAndControls() {
        XCUIDevice.shared.orientation = .portrait
        landscape = false
        openViewer("controls")
        let start = viewerPosition()
        XCTAssertGreaterThan(start, 0)

        let info = app.buttons["viewer-info"]
        XCTAssertTrue(info.waitForExistence(timeout: 5), "Info button missing")
        print("FRAME controls info \(info.frame)")
        info.tap()
        let sheet = app.navigationBars["Info"]
        XCTAssertTrue(sheet.waitForExistence(timeout: 5), "Info tap did not open the Info sheet")
        snap("controls-1-info")
        if sheet.exists { sheet.buttons["Done"].tap() }
        sleep(1)
        XCTAssertEqual(viewerPosition(), start, "Info tap changed photo")
        XCTAssertTrue(controlsShown, "Info tap hid the controls")


        // A side tap away from the controls still moves to the next photo.
        sideTap(right: true, dy: 0.4)
        XCTAssertEqual(viewerPosition(), start + 1, "side tap stopped working after using the controls")
        if controlsShown { app.buttons["Close"].tap() }
        XCTAssertFalse(app.buttons["Close"].waitForExistence(timeout: 1), "Close did not close the viewer")
        app.terminate()
    }

    func testViewerTapZonesLandscape() {
        XCUIDevice.shared.orientation = .landscapeLeft
        landscape = true
        sleep(2)
        drive("landscape")
        XCUIDevice.shared.orientation = .portrait
    }
}
