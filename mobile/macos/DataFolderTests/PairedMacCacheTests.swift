import XCTest
@testable import AlbumenFolder


final class PairedMacCacheTests: XCTestCase {
    private func tempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("maccache-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private func mac() -> DeviceProfile {
        DeviceProfile(
            id: "mac-abc123",
            deviceName: "Library Mac",
            deviceType: "mac",
            roles: DeviceRoles(archive: true, source: false, viewer: true),
            archiveDirectory: nil,
            sourceDirectory: nil,
            viewerLibrary: "Library",
            isLocal: false
        )
    }

    func testCacheRoundTripsTheMacEntry() throws {
        let dir = try tempDir()
        XCTAssertNil(PairedMacCache.load(directory: dir))
        try PairedMacCache.save(mac(), directory: dir)
        let loaded = try XCTUnwrap(PairedMacCache.load(directory: dir))
        XCTAssertEqual(loaded.id, "mac-abc123")
        XCTAssertEqual(loaded.deviceName, "Library Mac")
        XCTAssertEqual(loaded.deviceType, "mac")
        XCTAssertEqual(loaded.roles, DeviceRoles(archive: true, source: false, viewer: true))
    }

    func testOfflineCardUsesTheCacheWhenThereIsOne() throws {
        let dir = try tempDir()
        try PairedMacCache.save(mac(), directory: dir)
        let card = PairedMacCache.offlineCard(directory: dir, hostID: "other", libraryName: "Library")
        XCTAssertEqual(card.deviceName, "Library Mac")
        XCTAssertTrue(card.roles.archive)
    }

    func testOfflineCardFallsBackToThePairingRecord() throws {
        let dir = try tempDir()
        let card = PairedMacCache.offlineCard(directory: dir, hostID: "mac-abc123", libraryName: "Library")
        XCTAssertEqual(card.id, "mac-abc123")
        XCTAssertEqual(card.deviceName, "Library")
        XCTAssertEqual(card.deviceType, "mac")
        XCTAssertEqual(PhoneDeviceCard.shownID("this"), "")
    }

    func testOfflineNotesSayTheMacIsNotReachable() {
        XCTAssertTrue(PairedMacCache.offlineNote.hasPrefix("Not reachable right now"))
        XCTAssertTrue(PairedMacCache.pairingNote.hasPrefix("Not reachable right now"))
    }

    func testArchiveMacKeepsItsServerRunningAndRestartsIt() {
        let archive = DeviceRoles(archive: true, source: false, viewer: true)
        let notArchive = DeviceRoles(archive: false, source: true, viewer: true)
        XCTAssertTrue(ArchiveServerPolicy.keepsServerRunning(roles: archive))
        XCTAssertFalse(ArchiveServerPolicy.keepsServerRunning(roles: notArchive))
        XCTAssertTrue(ArchiveServerPolicy.shouldRestart(roles: archive, stoppedOnPurpose: false))
        XCTAssertFalse(ArchiveServerPolicy.shouldRestart(roles: archive, stoppedOnPurpose: true))
        XCTAssertFalse(ArchiveServerPolicy.shouldRestart(roles: notArchive, stoppedOnPurpose: false))
        XCTAssertGreaterThan(ArchiveServerPolicy.restartDelay(attempt: 3), ArchiveServerPolicy.restartDelay(attempt: 1))
    }
}
