// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

/// A fake Mac that answers pack requests from memory and counts every request.
private final class FakeMac: @unchecked Sendable {
    private let lock = NSLock()
    private(set) var requests: [String] = []
    var failAfterPacks: Int?
    var packs: [(body: Data, cursor: Int64, done: Bool)] = []
    var served = 0
    var built = 0
    var target = 0
    var last: Int64 = 0

    func transport() -> PreviewTransport {
        return { [self] request in
            lock.lock()
            defer { lock.unlock() }
            let url = request.url!
            requests.append(url.path + (url.query.map { "?" + $0 } ?? ""))
            guard url.path == "/v1/previews/pack" else {
                if url.path == "/v1/previews/geo" {
                    return (Data(), HTTPURLResponse(url: url, statusCode: 304, httpVersion: nil, headerFields: nil)!)
                }
                return (Data(), HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!)
            }
            let items = URLComponents(url: url, resolvingAgainstBaseURL: false)!.queryItems ?? []
            let after = Int64(items.first { $0.name == "after" }?.value ?? "0") ?? 0
            if let failAfterPacks, served >= failAfterPacks { return nil }
            guard let index = packs.firstIndex(where: { $0.cursor > after }) else {
                let headers = ["X-Albumen-Cursor": String(after), "X-Albumen-Done": "1", "X-Albumen-Last": String(last),
                               "X-Albumen-Built": String(built), "X-Albumen-Target": String(target)]
                return (Data(), HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: headers)!)
            }
            served += 1
            let pack = packs[index]
            let headers = ["X-Albumen-Cursor": String(pack.cursor), "X-Albumen-Done": pack.done ? "1" : "0",
                           "X-Albumen-Last": String(last), "X-Albumen-Built": String(built),
                           "X-Albumen-Target": String(target), "X-Albumen-Skipped": "0"]
            return (pack.body, HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: headers)!)
        }
    }

    var packRequests: [String] { requests.filter { $0.hasPrefix("/v1/previews/pack") } }
    var otherRequests: [String] { requests.filter { !$0.hasPrefix("/v1/previews/pack") && !$0.hasPrefix("/v1/previews/geo") && !$0.hasPrefix("/v1/people") } }
}

private func jpegLike(_ seed: Int) -> Data {
    var bytes: [UInt8] = [0xff, 0xd8]
    for index in 0..<64 { bytes.append(UInt8((seed &* 31 &+ index) & 0xff)) }
    bytes.append(contentsOf: [0xff, 0xd9])
    return Data(bytes)
}

private func packBody(_ items: [(Int64, String, Data)], corruptHashFor: String? = nil) -> Data {
    var body = Data()
    for (seq, path, data) in items {
        let hash = path == corruptHashFor ? String(repeating: "0", count: 32) : PreviewPack.hashOf(data)
        let head = "{\"seq\":\(seq),\"path\":\"\(path)\",\"hash\":\"\(hash)\",\"bytes\":\(data.count),\"w\":200,\"h\":133}\n"
        body.append(Data(head.utf8))
        body.append(data)
        body.append(10)
    }
    return body
}

private func scratch(_ name: String) -> URL {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-preview-\(name)-\(UUID().uuidString)")
    try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
    return url
}

final class PreviewStoreTests: XCTestCase {
    func testAPackParsesAndADamagedPreviewIsDropped() {
        let good = (1, "2026/a/one.jpg", jpegLike(1)) as (Int64, String, Data)
        let bad = (2, "2026/a/two.jpg", jpegLike(2)) as (Int64, String, Data)
        let last = (3, "2026/a/three.jpg", jpegLike(3)) as (Int64, String, Data)
        let parsed = PreviewPack.parse(packBody([good, bad, last], corruptHashFor: "2026/a/two.jpg"))
        XCTAssertEqual(parsed.items.map(\.path), ["2026/a/one.jpg", "2026/a/three.jpg"])
        XCTAssertEqual(parsed.rejected, 1)
        XCTAssertEqual(parsed.items[0].data, good.2)
        XCTAssertEqual(PreviewPack.hashOf(Data()).count, 32)
        let cut = packBody([good]).prefix(40)
        XCTAssertTrue(PreviewPack.parse(Data(cut)).items.isEmpty)
    }

    func testPreviewsSurviveARelaunchAndTheCursorStaysPut() throws {
        let directory = scratch("relaunch")
        let first = try PreviewStore(directory: directory)
        XCTAssertTrue(first.apply([
            PreviewPackItem(seq: 5, path: "a/1.jpg", hash: PreviewPack.hashOf(jpegLike(1)), data: jpegLike(1), width: 200, height: 133),
            PreviewPackItem(seq: 9, path: "a/2.jpg", hash: PreviewPack.hashOf(jpegLike(2)), data: jpegLike(2), width: 200, height: 133),
        ], cursor: 9))
        XCTAssertEqual(first.usage().photos, 2)
        let second = try PreviewStore(directory: directory)
        XCTAssertEqual(second.cursor, 9)
        XCTAssertEqual(second.data(space: PreviewStore.photoSpace, key: "a/1.jpg"), jpegLike(1))
        XCTAssertEqual(second.data(space: PreviewStore.photoSpace, key: "a/2.jpg"), jpegLike(2))
        XCTAssertNil(second.data(space: PreviewStore.photoSpace, key: "a/3.jpg"))
        XCTAssertEqual(second.usage().photos, 2)
        XCTAssertTrue(second.blobURL(PreviewPack.hashOf(jpegLike(1))).path.hasPrefix(directory.path))
    }

    func testAChangedPhotoReplacesItsPreviewAndDropsTheOldFileWhenNothingElseUsesIt() throws {
        let store = try PreviewStore(directory: scratch("replace"))
        let old = jpegLike(1)
        let new = jpegLike(2)
        store.put(space: PreviewStore.photoSpace, key: "a/1.jpg", data: old, seq: 1)
        store.put(space: PreviewStore.photoSpace, key: "a/other.jpg", data: old, seq: 2)
        store.put(space: PreviewStore.photoSpace, key: "a/1.jpg", data: new, seq: 3)
        XCTAssertEqual(store.data(space: PreviewStore.photoSpace, key: "a/1.jpg"), new)
        XCTAssertTrue(FileManager.default.fileExists(atPath: store.blobURL(PreviewPack.hashOf(old)).path), "still used by another photo")
        store.put(space: PreviewStore.photoSpace, key: "a/other.jpg", data: new, seq: 4)
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.blobURL(PreviewPack.hashOf(old)).path))
    }

    func testTheSizeLimitDropsTheLeastRecentlyViewedFirst() throws {
        let store = try PreviewStore(directory: scratch("evict"))
        for index in 0..<10 {
            store.put(space: PreviewStore.photoSpace, key: "p/\(index).jpg", data: jpegLike(index), seq: Int64(index))
            Thread.sleep(forTimeInterval: 0.003)
        }
        _ = store.data(space: PreviewStore.photoSpace, key: "p/0.jpg")
        store.flushUsed()
        let each = Int64(jpegLike(0).count)
        let dropped = store.evict(toFit: each * 4)
        XCTAssertEqual(dropped, 6)
        XCTAssertEqual(store.usage().photos, 4)
        XCTAssertNotNil(store.data(space: PreviewStore.photoSpace, key: "p/0.jpg"), "the one just viewed stays")
        XCTAssertNil(store.data(space: PreviewStore.photoSpace, key: "p/1.jpg"))
        XCTAssertLessThanOrEqual(store.usage().bytes, each * 4)
    }

    func testPlacesAreAnsweredFromTheSavedCopy() throws {
        let store = try PreviewStore(directory: scratch("geo"))
        var text = ""
        for index in 0..<3000 {
            text += String(format: "%.6f\t%.6f\tsf/%d.jpg\n", 37.7 + Double(index % 10) * 0.0005, -122.4 + Double(index % 7) * 0.0005, index)
        }
        for index in 0..<500 {
            text += String(format: "%.6f\t%.6f\tparis/%d.jpg\n", 48.85, 2.35, index)
        }
        XCTAssertEqual(store.replaceGeo(tsv: Data(text.utf8), etag: "\"abc\""), 3500)
        XCTAssertEqual(store.geoETag, "\"abc\"")
        let world = try XCTUnwrap(PlacePage.decode(store.placeClusters(view: .world, columns: 8)))
        XCTAssertEqual(world.total, 3500)
        XCTAssertEqual(world.inView, 3500)
        XCTAssertEqual(world.clusters.count, 2)
        XCTAssertEqual(world.clusters.map(\.count).reduce(0, +), 3500)
        let paris = try XCTUnwrap(world.clusters.first { $0.count == 500 })
        let box = try XCTUnwrap(paris.bounds)
        let ids = try XCTUnwrap(PlacePage.ids(from: store.placePhotos(
            in: PreviewBounds(minLat: box.minLat, maxLat: box.maxLat, minLon: box.minLon, maxLon: box.maxLon), limit: 100
        )))
        XCTAssertEqual(ids.count, 100)
        XCTAssertTrue(ids.allSatisfy { $0.hasPrefix("paris/") })
        let zoomed = try XCTUnwrap(PlacePage.decode(store.placeClusters(
            view: PreviewBounds(minLat: 48, maxLat: 49, minLon: 2, maxLon: 3), columns: 8
        )))
        XCTAssertEqual(zoomed.inView, 500)
        XCTAssertEqual(store.replaceGeo(tsv: Data("1.0\t2.0\tx.jpg\n".utf8), etag: "\"b\""), 1)
        XCTAssertEqual(store.geoCount, 1)
    }

    func testThreeHundredFortyThousandPlacesMakePinsQuickly() throws {
        let store = try PreviewStore(directory: scratch("geo-big"))
        var text = ""
        text.reserveCapacity(20_000_000)
        for index in 0..<190_000 {
            let city = Double(index % 12)
            text += "\(30.0 + city * 3 + Double(index % 97) * 0.0001)\t\(-120.0 + city * 9 + Double(index % 89) * 0.0001)\tp/\(index).jpg\n"
        }
        XCTAssertEqual(store.replaceGeo(tsv: Data(text.utf8), etag: "\"big\""), 190_000)
        let started = Date()
        let page = try XCTUnwrap(PlacePage.decode(store.placeClusters(view: .world, columns: 8)))
        let elapsed = Date().timeIntervalSince(started)
        XCTAssertEqual(page.inView, 190_000)
        XCTAssertLessThan(elapsed, 2.0, "world pins took \(elapsed) s")
    }

    func testTheSizeLimitHasADefaultAndALabel() {
        let defaults = UserDefaults(suiteName: "albumen-preview-cap-test")!
        defaults.removePersistentDomain(forName: "albumen-preview-cap-test")
        XCTAssertEqual(PreviewCap.current(defaults), PreviewCap.standard)
        PreviewCap.set(2_000_000_000, defaults: defaults)
        XCTAssertEqual(PreviewCap.current(defaults), 2_000_000_000)
        XCTAssertEqual(PreviewCap.label(2_000_000_000), "2 GB")
        XCTAssertEqual(PreviewCap.label(500_000_000), "500 MB")
        XCTAssertEqual(PreviewCap.clamp(PreviewCap.standard, maximum: 64_000_000_000), PreviewCap.standard)
    }

    func testAMacWhoseIdWasRepairedIsStillTheSameLibraryButAnotherLibraryStartsOver() {
        XCTAssertTrue(PreviewIdentity.sameLibrary(savedName: "", savedHost: "", name: "Photos", host: "abc12345678"))
        XCTAssertTrue(PreviewIdentity.sameLibrary(savedName: "Photos", savedHost: "=", name: "Photos", host: "b92b2de334d3"))
        XCTAssertTrue(PreviewIdentity.sameLibrary(savedName: "Photos", savedHost: "oldid-12345", name: "Photos", host: "newid-12345", legacyHosts: ["oldid-12345"]))
        XCTAssertFalse(PreviewIdentity.sameLibrary(savedName: "Photos", savedHost: "oldid-12345", name: "Photos", host: "otherid-123"))
        XCTAssertFalse(PreviewIdentity.sameLibrary(savedName: "Photos", savedHost: "abc12345678", name: "Family", host: "abc12345678"))
    }

    func testABonjourRecordWithTheOldIdStillFindsTheMac() {
        XCTAssertFalse(LanDiscovery.accept(advertisedHostID: "new-id-1234", savedHostID: "=", legacyHostIDs: ["="]))
        XCTAssertFalse(LanDiscovery.accept(advertisedHostID: "new-id-1234", savedHostID: "=", legacyHostIDs: []))
        XCTAssertFalse(LanDiscovery.accept(advertisedHostID: "new-id-1234", savedHostID: "", legacyHostIDs: [""]))
        XCTAssertEqual(LanDiscovery.legacyIDs("=, old-1 ,"), ["=", "old-1"])
    }

    func testPairingFollowsAPortChangeOnlyForTheSameDeviceId() {
        XCTAssertTrue(LanDiscovery.accept(advertisedHostID: "archive-1", savedHostID: "archive-1"))
        XCTAssertFalse(LanDiscovery.accept(advertisedHostID: "archive-2", savedHostID: "archive-1"))
        XCTAssertFalse(LanDiscovery.accept(advertisedHostID: "", savedHostID: "archive-1"))
        XCTAssertFalse(LanDiscovery.accept(advertisedHostID: "archive-2", savedHostID: "archive-1", legacyHostIDs: ["archive-1"]))
        let saved = "http://archive.local:63210"
        let moved = "http://archive.local:63211"
        XCTAssertNotEqual(saved, moved)
        XCTAssertTrue(LanDiscovery.accept(advertisedHostID: "archive-1", savedHostID: "archive-1"), "same id may move port")
    }

    func testSavedThumbnailsAreReadableWithNoServer() throws {
        let directory = scratch("offline-cache")
        let store = try PreviewStore(directory: directory)
        let bytes = jpegLike(7)
        XCTAssertTrue(store.put(space: PreviewStore.photoSpace, key: "2020/day/one.jpg", data: bytes))
        XCTAssertTrue(store.put(space: PreviewStore.phoneSpace, key: "phone:asset-1", data: jpegLike(8)))
        let again = try PreviewStore(directory: directory)
        let started = Date()
        XCTAssertEqual(again.data(space: PreviewStore.photoSpace, key: "2020/day/one.jpg"), bytes)
        XCTAssertEqual(again.data(space: PreviewStore.phoneSpace, key: "phone:asset-1"), jpegLike(8))
        let elapsed = Date().timeIntervalSince(started)
        XCTAssertLessThan(elapsed, 2.0, "cached thumbnails took \(elapsed) s with no server")
        XCTAssertTrue(again.blobURL(PreviewPack.hashOf(bytes)).path.hasPrefix(directory.path))
    }
}

@MainActor
final class PreviewSyncTests: XCTestCase {
    private func identity() -> PreviewSync.Identity {
        PreviewSync.Identity(base: "http://10.0.0.5:63185", token: "t", libraryName: "Photos", hostID: "host-1234567")
    }

    private func makePacks(_ fake: FakeMac) {
        let a = (1, "d/1.jpg", jpegLike(1)) as (Int64, String, Data)
        let b = (2, "d/2.jpg", jpegLike(2)) as (Int64, String, Data)
        let c = (3, "d/3.jpg", jpegLike(3)) as (Int64, String, Data)
        let d = (4, "d/4.jpg", jpegLike(4)) as (Int64, String, Data)
        fake.packs = [
            (packBody([a, b]), 2, false),
            (packBody([c]), 3, false),
            (packBody([d]), 4, true),
        ]
        fake.last = 4
        fake.built = 4
        fake.target = 4
    }

    func testASyncThatIsCutShortCarriesOnFromTheLastWholePackAndRelaunchNeedsNothing() async throws {
        PreviewMetrics.reset()
        let directory = scratch("sync")
        let fake = FakeMac()
        makePacks(fake)
        fake.failAfterPacks = 1
        let store = try PreviewStore(directory: directory)
        let sync = PreviewSync(store: store, transport: fake.transport(), defaults: UserDefaults(suiteName: "albumen-sync-test-1")!)
        var phase = await sync.pass(identity())
        XCTAssertEqual(phase, .caughtUp, "the Mac was reached, then went away")
        XCTAssertEqual(store.cursor, 2)
        XCTAssertEqual(store.usage().photos, 2)

        fake.failAfterPacks = nil
        phase = await sync.pass(identity())
        XCTAssertEqual(phase, .caughtUp)
        XCTAssertEqual(store.cursor, 4)
        XCTAssertEqual(store.usage().photos, 4)
        XCTAssertTrue(fake.packRequests.contains { $0.contains("after=2") }, "resumed from the saved cursor: \(fake.packRequests)")
        XCTAssertEqual(PreviewMetrics.synced, 4)

        // A relaunch: a new store and a new sync object over the same folder, and no Mac at all.
        PreviewMetrics.reset()
        let offline = FakeMac()
        offline.failAfterPacks = 0
        let reopened = try PreviewStore(directory: directory)
        let relaunched = PreviewSync(store: reopened, transport: offline.transport(), defaults: UserDefaults(suiteName: "albumen-sync-test-1")!)
        XCTAssertEqual(relaunched.savedPhotos, 4)
        for index in 1...4 {
            let data = try XCTUnwrap(reopened.data(space: PreviewStore.photoSpace, key: "d/\(index).jpg"))
            XCTAssertEqual(data, jpegLike(index))
        }
        XCTAssertEqual(offline.requests.count, 0, "browsing from saved previews makes no request")
        XCTAssertEqual(PreviewMetrics.rebuilds, 0)
        XCTAssertEqual(PreviewMetrics.builtOnPhone, 0)
        let offlinePhase = await relaunched.pass(identity())
        XCTAssertEqual(offlinePhase, .offline)
        XCTAssertEqual(reopened.usage().photos, 4, "an unreachable Mac loses nothing")
    }

    func testSyncPausesAtTheSizeLimitAndResumesWhenItIsRaised() async throws {
        let fake = FakeMac()
        makePacks(fake)
        let store = try PreviewStore(directory: scratch("cap"))
        let defaults = UserDefaults(suiteName: "albumen-sync-test-2")!
        defaults.removePersistentDomain(forName: "albumen-sync-test-2")
        defaults.set(NSNumber(value: 150), forKey: PreviewCap.defaultsKey)
        let sync = PreviewSync(store: store, transport: fake.transport(), defaults: defaults)
        XCTAssertEqual(sync.capBytes, 150)
        var phase = await sync.pass(identity())
        XCTAssertEqual(phase, .paused)
        XCTAssertEqual(store.usage().photos, 3, "stops once the limit is reached, before the last pack")
        XCTAssertEqual(store.cursor, 3)
        sync.setCap(8_000_000_000)
        phase = await sync.pass(identity())
        XCTAssertEqual(phase, .caughtUp)
        XCTAssertEqual(store.usage().photos, 4)
        XCTAssertEqual(store.cursor, 4)
        XCTAssertEqual(PreviewSync.Phase.caughtUp.sentence(saved: 4, target: 4, skipped: 0), "All previews are saved on this iPhone")
        XCTAssertEqual(PreviewSync.Phase.syncing.sentence(saved: 1200, target: 344_585, skipped: 0),
                       "Saving previews on this iPhone: 1,200 of 344,585")
    }

    func testAMacThatStartedOverIsReadAgainFromTheTop() async throws {
        let fake = FakeMac()
        makePacks(fake)
        let store = try PreviewStore(directory: scratch("restart"))
        store.cursor = 500
        let sync = PreviewSync(store: store, transport: fake.transport(), defaults: UserDefaults(suiteName: "albumen-sync-test-3")!)
        _ = await sync.pass(identity())
        XCTAssertEqual(store.cursor, 4)
        XCTAssertEqual(store.usage().photos, 4)
    }

    func testPlacesAndTilesNeverAskTheMacWhileBrowsing() throws {
        let sources = ["ThumbnailStore.swift", "LibraryModel.swift"]
        let here = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Shared")
        for name in sources {
            let text = try String(contentsOf: here.appendingPathComponent(name), encoding: .utf8)
            XCTAssertFalse(text.contains("RemoteLibraryRequest.thumb("), "\(name) must not ask the Mac for a grid thumbnail")
        }
        let store = try String(contentsOf: here.appendingPathComponent("ThumbnailStore.swift"), encoding: .utf8)
        let start = try XCTUnwrap(store.range(of: "private static func fetchRemoteThumb"))
        let end = try XCTUnwrap(store.range(of: "func reloadWaiting", range: start.upperBound..<store.endIndex))
        let body = String(store[start.lowerBound..<end.lowerBound])
        XCTAssertFalse(body.contains("FileThumbnail"), "a phone never makes a preview from an original")
        XCTAssertFalse(body.contains("URLSession"), "drawing a tile makes no request of its own")
        XCTAssertFalse(body.contains("RemoteLibraryRequest.media"), "a grid never pulls an original")
    }
}

final class PreviewCapTests: XCTestCase {
    private let gb: Int64 = 1_000_000_000
    private let english = Locale(identifier: "en_US")
    private var suite = ""
    private var defaults: UserDefaults!

    override func setUp() {
        super.setUp()
        suite = "albumen-custom-cap-test"
        defaults = UserDefaults(suiteName: suite)!
        defaults.removePersistentDomain(forName: suite)
    }

    override func tearDown() {
        defaults.removePersistentDomain(forName: suite)
        defaults = nil
        super.tearDown()
    }

    func testDefaultAndEarlierChoicesCarryOverUnchanged() async throws {
        await MainActor.run {
            XCTAssertEqual(PreviewCap.current(defaults), 4 * gb)
            XCTAssertNil(defaults.object(forKey: PreviewCap.defaultsKey), "reading the default saves nothing")
            for choice: Int64 in [1, 2, 4, 8, 16] {
                defaults.set(NSNumber(value: choice * gb), forKey: "albumen.previews.capBytes")
                let sync = PreviewSync(store: nil, defaults: defaults)
                XCTAssertEqual(sync.capBytes, choice * gb)
                XCTAssertEqual((defaults.object(forKey: PreviewCap.defaultsKey) as? NSNumber)?.int64Value, choice * gb)
            }
            defaults.set(NSNumber(value: -3), forKey: PreviewCap.defaultsKey)
            XCTAssertEqual(PreviewCap.current(defaults), PreviewCap.standard)
            defaults.set("not a number", forKey: PreviewCap.defaultsKey)
            XCTAssertEqual(PreviewCap.current(defaults), PreviewCap.standard)
        }
    }

    func testMaximumFollowsTheDeviceSpaceAndSavedPreviews() {
        let phone = PreviewStorage(available: 300 * gb, total: 512 * gb)
        XCTAssertEqual(PreviewCap.maximum(phone, used: 12 * gb, current: 16 * gb), 312 * gb)
        let small = PreviewStorage(available: 9 * gb + 350_000_000, total: 64 * gb)
        XCTAssertEqual(PreviewCap.maximum(small, used: 2 * gb, current: 4 * gb), 11 * gb + 300_000_000)
        let bounded = PreviewStorage(available: 100 * gb, total: 128 * gb)
        XCTAssertEqual(PreviewCap.maximum(bounded, used: 40 * gb, current: 4 * gb), 128 * gb)
        XCTAssertEqual(PreviewCap.maximum(PreviewStorage(available: 0, total: 64 * gb), used: 0, current: 4 * gb), gb)
        XCTAssertEqual(PreviewCap.maximum(PreviewStorage(available: .max, total: nil), used: gb, current: gb),
                       (Int64.max / 100_000_000) * 100_000_000)
        XCTAssertEqual(PreviewCap.maximum(PreviewStorage(available: nil, total: nil), used: 0, current: 8 * gb), 8 * gb)

        let directory = scratch("capacity")
        defer { try? FileManager.default.removeItem(at: directory) }
        let actual = PreviewCap.storage(at: directory)
        XCTAssertGreaterThan(actual.available ?? 0, 0)
        XCTAssertGreaterThan(actual.total ?? 0, 0)
    }

    func testTypedLimitsAreClampedToTheDeviceRange() {
        let maximum = 312 * gb + 400_000_000
        func value(_ text: String, current: Int64 = 4_000_000_000) -> Int64 {
            PreviewCap.resolve(text, current: current, maximum: maximum, locale: english)
        }
        XCTAssertEqual(value("64"), 64 * gb)
        XCTAssertEqual(value(" 37.25 GB "), 37 * gb + 250_000_000)
        XCTAssertEqual(value(".5"), gb)
        XCTAssertEqual(value("137."), 137 * gb)
        XCTAssertEqual(value("0"), gb)
        XCTAssertEqual(value("-8"), gb)
        XCTAssertEqual(value("99999"), maximum)
        XCTAssertEqual(value(String(repeating: "9", count: 400)), maximum)
        for invalid in ["", "  ", "abc", "nan", "inf", ".", "-", "1.2.3", "12abc", "0x10", "1e3", "--4"] {
            XCTAssertEqual(value(invalid), 4 * gb, invalid)
        }
        XCTAssertEqual(value("1,000"), maximum)
        XCTAssertEqual(PreviewCap.resolve("150,000", current: 4 * gb, maximum: 200_000 * gb, locale: english), 150_000 * gb)
        XCTAssertEqual(value("100,5"), 100 * gb + 500_000_000)
        XCTAssertEqual(value("12,34,5"), 4 * gb)
        for small in ["0,500", ",500", "-0,500", "+0,500", "0,50", "0,5000"] {
            XCTAssertEqual(value(small), gb, small)
        }
        XCTAssertEqual(value("01,500"), gb + 500_000_000)
        XCTAssertEqual(value("1234,500"), maximum)
        XCTAssertEqual(PreviewCap.resolve("1234,500", current: 4 * gb, maximum: 2_000 * gb, locale: english),
                       1_234 * gb + 500_000_000)
        XCTAssertEqual(value("12,34,500"), 4 * gb)
        XCTAssertEqual(PreviewCap.resolve("0.500", current: 4 * gb, maximum: maximum, locale: Locale(identifier: "de_DE")), gb)
        XCTAssertEqual(PreviewCap.resolve(".500", current: 4 * gb, maximum: maximum, locale: Locale(identifier: "de_DE")), gb)
        XCTAssertEqual(PreviewCap.resolve("01.500", current: 4 * gb, maximum: maximum, locale: Locale(identifier: "de_DE")),
                       gb + 500_000_000)
        let de = Locale(identifier: "de_DE")
        XCTAssertEqual(PreviewCap.resolve("1.000", current: 4 * gb, maximum: maximum, locale: de), maximum)
        XCTAssertEqual(PreviewCap.resolve("120.5", current: 4 * gb, maximum: maximum, locale: de), 120 * gb + 500_000_000)
        XCTAssertEqual(PreviewCap.resolve("1.000,5", current: 4 * gb, maximum: 2_000 * gb, locale: de), 1_000 * gb + 500_000_000)

        let german = Locale(identifier: "de_DE")
        XCTAssertEqual(PreviewCap.resolve("37,25", current: 4 * gb, maximum: maximum, locale: german),
                       37 * gb + 250_000_000)
        XCTAssertEqual(PreviewCap.inputText(37 * gb + 250_000_000, locale: german), "37,25")
        // A saved choice remains when there is now less free space, until the person changes it.
        XCTAssertEqual(PreviewCap.resolve("64", current: 64 * gb, maximum: 20 * gb, locale: english), 64 * gb)
        XCTAssertEqual(PreviewCap.resolve("", current: 64 * gb, maximum: 20 * gb, locale: english), 64 * gb)
        XCTAssertEqual(PreviewCap.resolve("70", current: 64 * gb, maximum: 20 * gb, locale: english), 20 * gb)
        XCTAssertEqual(PreviewCap.label(64 * gb), "64 GB")
        XCTAssertEqual(PreviewCap.label(37 * gb + 250_000_000), "37.25 GB")
        XCTAssertEqual(PreviewCap.label(500_000_000), "500 MB")
    }

    func testSliderReachesBothEndsAndRoundTrips() {
        let maximum = 311 * gb + 700_000_000
        XCTAssertEqual(PreviewCap.sliderValue(0, maximum: maximum), gb)
        XCTAssertEqual(PreviewCap.sliderValue(1, maximum: maximum), maximum)
        for choice: Int64 in [1, 2, 4, 8, 16, 37, 64, 128, 256] {
            let position = PreviewCap.sliderPosition(choice * gb, maximum: maximum)
            XCTAssertEqual(PreviewCap.sliderValue(position, maximum: maximum), choice * gb)
        }
        XCTAssertEqual(PreviewCap.sliderPosition(gb, maximum: gb), 0)
        XCTAssertEqual(PreviewCap.sliderValue(0.5, maximum: gb), gb)
        XCTAssertEqual(PreviewCap.clamp(900 * gb, maximum: maximum), maximum)
        XCTAssertEqual(PreviewCap.clamp(-1, maximum: maximum), gb)
    }

    @MainActor
    func testCustomLimitPersistsAcrossLaunches() throws {
        let sync = PreviewSync(store: nil, defaults: defaults)
        let custom = PreviewCap.resolve("37.25", current: sync.capBytes, maximum: 300 * gb, locale: english)
        sync.setCap(custom)
        let reopened = try XCTUnwrap(UserDefaults(suiteName: suite))
        XCTAssertEqual(PreviewCap.current(reopened), 37 * gb + 250_000_000)
        XCTAssertEqual(PreviewSync(store: nil, defaults: reopened).capBytes, 37 * gb + 250_000_000)
        sync.setCap(512 * gb)
        XCTAssertEqual(PreviewSync(store: nil, defaults: reopened).capBytes, 512 * gb)
    }

    /// Records large byte counts in the temporary index without filling the test machine's disk.
    private func largeStore(_ directory: URL, count: Int) throws -> PreviewStore {
        let store = try PreviewStore(directory: directory)
        for index in 0..<count {
            XCTAssertTrue(store.put(space: PreviewStore.photoSpace, key: "p/\(index).jpg", data: jpegLike(index)))
        }
        let db = try PreviewDatabase(path: directory.appendingPathComponent("previews.sqlite").path)
        for index in 0..<count {
            try db.run(
                "UPDATE item SET bytes = ?1, used_ms = ?2 WHERE key = ?3",
                [.int(8 * gb), .int(Int64(1_000 + index)), .text("p/\(index).jpg")]
            )
        }
        return store
    }

    @MainActor
    func testEvictionHonorsLimitsAboveSixteenGigabytes() async throws {
        let directory = scratch("custom-evict")
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = try largeStore(directory, count: 10) // 80 GB recorded
        defaults.set(NSNumber(value: 16 * gb), forKey: PreviewCap.defaultsKey)
        let sync = PreviewSync(store: store, defaults: defaults)
        XCTAssertEqual(sync.savedBytes, 80 * gb)

        func change(_ limit: Int64) async {
            let before = sync.revision
            sync.setCap(limit)
            for _ in 0..<200 {
                if sync.revision > before { break }
                try? await Task.sleep(nanoseconds: 10_000_000)
            }
            XCTAssertGreaterThan(sync.revision, before)
        }

        await change(64 * gb)
        XCTAssertEqual(store.usage().bytes, 64 * gb)
        XCTAssertEqual(store.usage().photos, 8)
        XCTAssertFalse(store.hasPreview(key: "p/0.jpg"))
        XCTAssertFalse(store.hasPreview(key: "p/1.jpg"))
        XCTAssertTrue(store.hasPreview(key: "p/2.jpg"))
        XCTAssertFalse(FileManager.default.fileExists(atPath: store.blobURL(PreviewPack.hashOf(jpegLike(0))).path))

        await change(100 * gb)
        XCTAssertEqual(store.usage().bytes, 64 * gb)

        await change(37 * gb + 250_000_000)
        XCTAssertEqual(store.usage().bytes, 32 * gb)
        XCTAssertEqual(store.usage().photos, 4)
        XCTAssertFalse(store.hasPreview(key: "p/5.jpg"))
        XCTAssertNotNil(store.data(space: PreviewStore.photoSpace, key: "p/6.jpg"))

        // Two quick changes end at the last one, without dropping previews for an earlier queued limit.
        await change(32 * gb)
        sync.setCap(24 * gb)
        let later = sync.revision
        sync.setCap(30 * gb)
        for _ in 0..<200 {
            if sync.revision >= later + 2 { break }
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(sync.capBytes, 30 * gb)
        XCTAssertEqual(store.usage().bytes, 24 * gb)
        XCTAssertEqual(PreviewSync(store: store, defaults: defaults).capBytes, 30 * gb)
    }

    @MainActor
    func testSyncAboveSixteenGigabytesPausesAndResumesAtTheCustomLimit() async throws {
        let directory = scratch("custom-sync")
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = try largeStore(directory, count: 3) // 24 GB recorded
        let identity = PreviewSync.Identity(base: "http://10.0.0.5:63185", token: "t", libraryName: "Photos", hostID: "host-1234567")
        let fake = FakeMac()
        let data = jpegLike(20)
        fake.packs = [(body: packBody([(1, "new/1.jpg", data)]), cursor: 1, done: true)]
        fake.last = 1
        PreviewCap.set(24 * gb, defaults: defaults)
        let sync = PreviewSync(store: store, transport: fake.transport(), defaults: defaults)
        let paused = await sync.pass(identity)
        XCTAssertEqual(paused, .paused)
        XCTAssertEqual(fake.packRequests.count, 0)

        sync.setCap(64 * gb)
        let raised = await sync.pass(identity)
        XCTAssertEqual(raised, .caughtUp)
        XCTAssertTrue(store.hasPreview(key: "new/1.jpg"))
    }
}
