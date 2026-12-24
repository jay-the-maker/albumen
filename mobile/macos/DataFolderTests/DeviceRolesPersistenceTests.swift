import XCTest
@testable import AlbumenFolder

final class DeviceRolesPersistenceTests: XCTestCase {
    private func tempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("roles-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private func chosen() -> DeviceProfile {
        DeviceProfile(
            id: "phone-1",
            deviceName: "My phone",
            deviceType: "iphone",
            roles: DeviceRoles(archive: false, source: true, viewer: true),
            archiveDirectory: nil,
            sourceDirectory: nil,
            viewerLibrary: nil,
            isLocal: true
        )
    }

    func testRolesSurviveSaveAndRelaunchStyleReload() throws {
        let dir = try tempDir()
        try DeviceRoleStore.saveProfile(chosen(), directory: dir)
        let again = PhoneDeviceCard.ownProfile(directory: dir, deviceID: "phone-1")
        XCTAssertEqual(again.roles, DeviceRoles(archive: false, source: true, viewer: true))
        XCTAssertEqual(again.id, "phone-1")
        XCTAssertEqual(again.deviceName, "My phone")
    }

    func testRolesSurviveUpdateStyleReload() throws {
        let dir = try tempDir()
        try DeviceRoleStore.saveProfile(chosen(), directory: dir)
        // An update replaces the app bundle and leaves the data folder as it was.
        let bundle = try tempDir()
        try "old".write(to: bundle.appendingPathComponent("app"), atomically: true, encoding: .utf8)
        try "new".write(to: bundle.appendingPathComponent("app"), atomically: true, encoding: .utf8)
        let afterUpdate = PhoneDeviceCard.ownProfile(directory: dir, deviceID: "phone-1")
        XCTAssertEqual(afterUpdate.roles, DeviceRoles(archive: false, source: true, viewer: true))
        XCTAssertFalse(afterUpdate.roles.archive)
        XCTAssertTrue(afterUpdate.roles.source)
    }

    func testFailedMacRequestStillShowsSavedRoles() throws {
        let dir = try tempDir()
        try DeviceRoleStore.saveProfile(chosen(), directory: dir)
        // The Mac did not answer, so there is no remote entry to merge.
        let shown = PhoneDeviceCard.merge(
            local: PhoneDeviceCard.ownProfile(directory: dir, deviceID: "phone-1"),
            remote: nil
        )
        XCTAssertEqual(shown.roles, DeviceRoles(archive: false, source: true, viewer: true))
        XCTAssertNotEqual(shown.roles, .macLibrary)
    }

    func testMacRecordDoesNotOverrideRolesSavedOnThePhone() throws {
        let dir = try tempDir()
        try DeviceRoleStore.saveProfile(chosen(), directory: dir)
        var remote = chosen()
        remote.roles = DeviceRoles(archive: true, source: false, viewer: true)
        remote.deviceName = "iPhone"
        let merged = PhoneDeviceCard.merge(
            local: PhoneDeviceCard.ownProfile(directory: dir, deviceID: "phone-1"),
            remote: remote
        )
        XCTAssertEqual(merged.roles, DeviceRoles(archive: false, source: true, viewer: true))
        XCTAssertEqual(merged.deviceName, "My phone")
    }

    func testSentinelIsNeverShown() {
        XCTAssertEqual(PhoneDeviceCard.shownID("this"), "")
        XCTAssertEqual(PhoneDeviceCard.shownID(""), "")
        XCTAssertFalse(PhoneDeviceCard.shownID("b92b2de334d30ae4").contains("this"))
        XCTAssertTrue(PhoneDeviceCard.shownID("b92b2de334d30ae4").hasPrefix("ID "))
    }

    func testFreshPhoneUsesPhoneDefaultsNotMacDefaults() throws {
        let dir = try tempDir()
        let fresh = PhoneDeviceCard.ownProfile(directory: dir, deviceID: "phone-2")
        XCTAssertEqual(fresh.roles, .pairedPhone)
        XCTAssertFalse(fresh.roles.archive)
        XCTAssertTrue(fresh.roles.source)
    }

    func testPendingChangeIsQueuedAndCleared() throws {
        let dir = try tempDir()
        XCTAssertNil(PhoneDeviceCard.pending(directory: dir))
        try PhoneDeviceCard.markPending(chosen(), directory: dir)
        let pending = try XCTUnwrap(PhoneDeviceCard.pending(directory: dir))
        XCTAssertEqual(pending.roles, chosen().roles)
        XCTAssertEqual(pending.id, "phone-1")
        PhoneDeviceCard.clearPending(directory: dir)
        XCTAssertNil(PhoneDeviceCard.pending(directory: dir))
    }

    func testPhoneArchiveLivesInTheDataFolder() throws {
        let dir = try tempDir()
        let folder = try PhoneDeviceCard.prepareArchive(in: dir)
        XCTAssertEqual(folder.deletingLastPathComponent().standardizedFileURL, dir.standardizedFileURL)
        XCTAssertEqual(folder.lastPathComponent, "archive")
        var isDir: ObjCBool = false
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path, isDirectory: &isDir))
        XCTAssertTrue(isDir.boolValue)
        XCTAssertNotNil(PhoneDeviceCard.freeBytes(at: dir))
    }
}
