// SPDX-License-Identifier: Apache-2.0

import XCTest
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

@testable import AlbumenFolder

final class OfflineLibraryTests: XCTestCase {
    func testSnapshotRoundTrip() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-snap-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        XCTAssertNil(LibrarySnapshotStore.load(directory: directory))
        let snapshot = SavedLibrarySnapshot(
            savedAtMs: 1_700_000_000_000,
            libraryName: "Raid",
            deviceID: "phone-1",
            hostID: "mac-1",
            baseURL: "http://198.51.100.8:9",
            catalog: "{\"v\":1,\"count\":1}\n{\"path\":\"a.jpg\",\"name\":\"a.jpg\",\"day\":\"2020-01-02\"}\n",
            events: "{\"ops\":[]}",
            albums: "{\"albums\":[{\"id\":\"album-1\",\"name\":\"Trip\"}]}",
            smartAlbums: "{\"albums\":[]}",
            places: "{\"places\":[{\"path\":\"a.jpg\",\"latitude\":37.5,\"longitude\":-122.2}]}",
            people: "{\"clusters\":[{\"id\":\"ada\",\"name\":\"Ada\"}]}",
            annotations: "{\"items\":{\"a.jpg\":{\"favorite\":true,\"rating\":4}}}"
        )
        try LibrarySnapshotStore.save(snapshot, directory: directory)
        XCTAssertEqual(LibrarySnapshotStore.load(directory: directory), snapshot)
        LibrarySnapshotStore.remove(directory: directory)
        XCTAssertNil(LibrarySnapshotStore.load(directory: directory))
    }

    func testEditQueueMergesAndStaysIdempotent() throws {
        var queue = OfflineEditQueue()
        queue.enqueue(OfflineEdit.annotation(path: "a.jpg", favorite: true, updatedAtMs: 10))
        queue.enqueue(OfflineEdit.annotation(path: "a.jpg", favorite: true, updatedAtMs: 10))
        XCTAssertEqual(queue.pending().count, 1)

        queue.enqueue(OfflineEdit.annotation(path: "a.jpg", rating: 4, updatedAtMs: 20))
        let mark = OfflineEdit.object(from: queue.pending()[0].body)
        XCTAssertEqual(mark["favorite"] as? Bool, true)
        XCTAssertEqual(Self.intField(mark["rating"]), 4)
        XCTAssertEqual(queue.pending()[0].updatedAtMs, 20)

        queue.enqueue(OfflineEdit.annotation(path: "a.jpg", rating: 1, updatedAtMs: 5))
        let kept = OfflineEdit.object(from: queue.pending()[0].body)
        XCTAssertEqual(Self.intField(kept["rating"]), 4)
        XCTAssertEqual(kept["favorite"] as? Bool, true)

        queue.enqueue(
            OfflineEdit(
                kind: "albums",
                key: "albums:rename:album-1",
                route: "/v1/albums",
                body: OfflineEdit.jsonText(["op": "rename", "id": "album-1", "name": "First"]),
                updatedAtMs: 30
            )
        )
        queue.enqueue(
            OfflineEdit(
                kind: "albums",
                key: "albums:rename:album-1",
                route: "/v1/albums",
                body: OfflineEdit.jsonText(["op": "rename", "id": "album-1", "name": "Later"]),
                updatedAtMs: 40
            )
        )
        let rename = queue.pending().first { $0.key == "albums:rename:album-1" }
        XCTAssertEqual(OfflineEdit.object(from: rename?.body ?? "")["name"] as? String, "Later")

        queue.enqueue(
            OfflineEdit(
                kind: "albums",
                key: "albums:add:album-1",
                route: "/v1/albums",
                body: OfflineEdit.jsonText(["op": "add", "id": "album-1", "paths": ["a.jpg"]]),
                updatedAtMs: 50
            )
        )
        queue.enqueue(
            OfflineEdit(
                kind: "albums",
                key: "albums:add:album-1",
                route: "/v1/albums",
                body: OfflineEdit.jsonText(["op": "add", "id": "album-1", "paths": ["b.jpg"]]),
                updatedAtMs: 60
            )
        )
        let paths = Self.stringList(OfflineEdit.object(from: queue.pending().first { $0.key == "albums:add:album-1" }?.body ?? "")["paths"])
        XCTAssertEqual(paths, ["b.jpg", "a.jpg"])

        let merged = OfflineEditQueue.merge(queue, queue)
        XCTAssertEqual(merged.pending(), queue.pending())

        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-edits-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        try queue.save(directory: directory)
        XCTAssertEqual(OfflineEditQueue.load(directory: directory).pending(), queue.pending())

        let plan = queue.plan(remoteUpdatedMs: ["a.jpg": 100])
        XCTAssertFalse(plan.send.contains { $0.kind == "annotation" })
        XCTAssertEqual(plan.dropIDs, ["annotation|a.jpg"])
        for id in plan.dropIDs {
            queue.acknowledge(id)
            queue.acknowledge(id)
        }
        XCTAssertFalse(queue.pending().contains { $0.kind == "annotation" })
        XCTAssertTrue(queue.pending().contains { $0.key == "albums:add:album-1" })

        let newer = OfflineEditQueue(edits: [
            OfflineEdit.annotation(path: "a.jpg", flagged: true, updatedAtMs: 150),
        ])
        let sent = newer.plan(remoteUpdatedMs: ["a.jpg": 100]).send
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(OfflineEdit.object(from: sent[0].body)["flagged"] as? Bool, true)
    }

    func testReconnectShowsTheSavedLibraryAndThenComesOnline() {
        var machine = ReconnectMachine()
        let launch = machine.launch(paired: true, hasCache: true)
        XCTAssertFalse(launch.showsBlockingError)
        XCTAssertEqual(launch.presence, .showingCache)
        XCTAssertEqual(launch.pill, ConnectionCopy.connecting(nil))
        XCTAssertEqual(launch.delaySeconds, 0)

        let offline = machine.unreachable()
        XCTAssertFalse(offline.showsBlockingError)
        XCTAssertEqual(offline.presence, .showingCache)
        XCTAssertEqual(offline.pill, ConnectionCopy.offline(nil))
        XCTAssertEqual(offline.delaySeconds, 1)

        let again = machine.unreachable()
        XCTAssertFalse(again.showsBlockingError)
        XCTAssertEqual(again.delaySeconds, 2)

        let wake = machine.wake()
        XCTAssertEqual(wake.delaySeconds, 0)
        XCTAssertFalse(wake.showsBlockingError)
        XCTAssertEqual(wake.presence, .showingCache)

        let online = machine.reached()
        XCTAssertEqual(online.presence, .online)
        XCTAssertFalse(online.showsBlockingError)
        XCTAssertEqual(online.pill, "")

        var first = ReconnectMachine()
        let welcome = first.launch(paired: false, hasCache: false)
        XCTAssertEqual(welcome.presence, .localPhotos)
        XCTAssertFalse(welcome.showsBlockingError)
        XCTAssertEqual(welcome.pill, "")

        var empty = ReconnectMachine()
        _ = empty.launch(paired: true, hasCache: false)
        let looking = empty.unreachable()
        XCTAssertFalse(looking.showsBlockingError)
        XCTAssertEqual(looking.presence, .connecting)
        XCTAssertEqual(looking.pill, ConnectionCopy.looking(nil))
    }

    func testThumbnailCacheEvictsTheLeastRecentlyUsed() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-thumbs-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        var cache = ThumbnailDiskCache(capBytes: 10, items: [])
        cache.store(id: "a", data: Data("aaaa".utf8), nowMs: 1, directory: directory)
        cache.store(id: "b", data: Data("bbbb".utf8), nowMs: 2, directory: directory)
        _ = cache.read(id: "a", nowMs: 3, directory: directory)
        cache.store(id: "c", data: Data("cccc".utf8), nowMs: 4, directory: directory)
        XCTAssertLessThanOrEqual(cache.totalBytes, 10)
        XCTAssertNil(cache.read(id: "b", nowMs: 5, directory: directory))
        XCTAssertNotNil(cache.read(id: "a", nowMs: 6, directory: directory))
        XCTAssertEqual(cache.originalIDs(), [])
        cache.store(id: "full:a.jpg", data: Data("0123456789".utf8), nowMs: 7, directory: directory)
        XCTAssertTrue(cache.originalIDs().contains("a.jpg"))
        let loaded = ThumbnailDiskCache.load(directory: directory, capBytes: 10)
        XCTAssertEqual(loaded.totalBytes, cache.totalBytes)
        XCTAssertEqual(ByteCountText.line(512), "512 B")
        XCTAssertTrue(ByteCountText.line(2048).contains("KB"))
    }

    func testDiscoveryMatchesTheMacAndTheWindowCanStayOpen() throws {
        XCTAssertEqual(LanDiscovery.baseURL(host: "Mac.local.", port: 47821), "http://Mac.local:47821")
        XCTAssertEqual(LanDiscovery.baseURL(host: "", port: 9), "")
        XCTAssertTrue(LanDiscovery.accept(advertisedHostID: "mac-1", savedHostID: "mac-1"))
        XCTAssertFalse(LanDiscovery.accept(advertisedHostID: "other", savedHostID: "mac-1"))
        XCTAssertFalse(LanDiscovery.accept(advertisedHostID: "", savedHostID: "mac-1"))
        XCTAssertEqual(LanDiscovery.serviceName, "_albumen._tcp")

        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-lan-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        XCTAssertTrue(LanAvailability.stayAvailable(in: directory))
        XCTAssertFalse(WindowClose.terminatesApp(stayAvailable: true))
        try LanAvailability.save(stayAvailable: false, directory: directory)
        XCTAssertFalse(LanAvailability.stayAvailable(in: directory))
        XCTAssertTrue(WindowClose.terminatesApp(stayAvailable: false))
        XCTAssertEqual(
            LanAvailability.menuLine(stayAvailable: true),
            "The library connection stays available."
        )
    }

    func testLaunchStartsTheServerWithoutAWindowAndOpensTheWindowOnce() throws {
        let cold = MacLaunchPlan.decide(hasLibrary: true, windowVisible: false, userClosedWindow: false)
        XCTAssertTrue(cold.startServer)
        XCTAssertTrue(cold.openWindow)

        let visible = MacLaunchPlan.decide(hasLibrary: true, windowVisible: true, userClosedWindow: false)
        XCTAssertTrue(visible.startServer)
        XCTAssertFalse(visible.openWindow)

        let dismissed = MacLaunchPlan.decide(hasLibrary: true, windowVisible: false, userClosedWindow: true)
        XCTAssertTrue(dismissed.startServer)
        XCTAssertFalse(dismissed.openWindow)

        let dismissedWhileVisible = MacLaunchPlan.decide(hasLibrary: true, windowVisible: true, userClosedWindow: true)
        XCTAssertTrue(dismissedWhileVisible.startServer)
        XCTAssertFalse(dismissedWhileVisible.openWindow)

        let noLibrary = MacLaunchPlan.decide(hasLibrary: false, windowVisible: false, userClosedWindow: false)
        XCTAssertFalse(noLibrary.startServer)
        XCTAssertTrue(noLibrary.openWindow)

        let noLibraryDismissed = MacLaunchPlan.decide(hasLibrary: false, windowVisible: false, userClosedWindow: true)
        XCTAssertFalse(noLibraryDismissed.startServer)
        XCTAssertFalse(noLibraryDismissed.openWindow)

        XCTAssertEqual(MacLaunchPlan.libraryArgument(["AlbumenMac", "--library", "/photos/library"]), "/photos/library")
        XCTAssertNil(MacLaunchPlan.libraryArgument(["AlbumenMac"]))
        XCTAssertNil(MacLaunchPlan.libraryArgument(["AlbumenMac", "--library"]))
        XCTAssertNil(MacLaunchPlan.libraryArgument(["AlbumenMac", "--library", ""]))
        XCTAssertNil(MacLaunchPlan.libraryArgument(["AlbumenMac", "--library", "--scan"]))

        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-window-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        XCTAssertFalse(WindowDismissal.isDismissed(in: directory))
        WindowDismissal.save(dismissed: true, directory: directory)
        XCTAssertTrue(WindowDismissal.isDismissed(in: directory))
        WindowDismissal.save(dismissed: false, directory: directory)
        XCTAssertFalse(WindowDismissal.isDismissed(in: directory))
    }

    private static func intField(_ value: Any?) -> Int? {
        if let number = value as? Int { return number }
        if let number = value as? NSNumber, !(value is Bool) { return number.intValue }
        return nil
    }

    private static func stringList(_ value: Any?) -> [String] {
        if let list = value as? [String] { return list }
        if let list = value as? [Any] { return list.compactMap { $0 as? String } }
        return []
    }
}
