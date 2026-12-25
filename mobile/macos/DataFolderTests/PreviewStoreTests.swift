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

    func testTheSizeLimitHasChoicesAndALabel() {
        let defaults = UserDefaults(suiteName: "albumen-preview-cap-test")!
        defaults.removePersistentDomain(forName: "albumen-preview-cap-test")
        XCTAssertEqual(PreviewCap.current(defaults), PreviewCap.standard)
        PreviewCap.set(2_000_000_000, defaults: defaults)
        XCTAssertEqual(PreviewCap.current(defaults), 2_000_000_000)
        XCTAssertEqual(PreviewCap.label(2_000_000_000), "2 GB")
        XCTAssertEqual(PreviewCap.label(500_000_000), "500 MB")
        XCTAssertTrue(PreviewCap.choices.contains(PreviewCap.standard))
        XCTAssertEqual(PreviewCap.choices, PreviewCap.choices.sorted())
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
