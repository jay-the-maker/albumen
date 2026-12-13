// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenUpload

final class DeviceRolesTests: XCTestCase {
    func testPresetsGateBackupAndRoundTrip() throws {
        XCTAssertEqual(DeviceRoles.macLibrary, DeviceRoles(archive: true, source: false, viewer: true))
        XCTAssertEqual(DeviceRoles.pairedPhone, DeviceRoles(archive: false, source: true, viewer: true))
        XCTAssertTrue(RoleGate.acceptsOriginals(host: .macLibrary, caller: .pairedPhone))
        XCTAssertFalse(RoleGate.acceptsOriginals(host: DeviceRoles(archive: false, source: false, viewer: true), caller: .pairedPhone))
        XCTAssertFalse(RoleGate.canBrowse(DeviceRoles(archive: false, source: true, viewer: false)))
        XCTAssertEqual(
            RoleGate.backupStatus(
                source: .pairedPhone,
                archive: .macLibrary,
                archiveName: "Studio Mac",
                archiveDirectory: "/archives/photos",
                backedUp: false
            ),
            "Ready to send new photos & videos to Studio Mac"
        )
        XCTAssertEqual(
            RoleGate.backupStatus(
                source: .pairedPhone,
                archive: .macLibrary,
                archiveName: "Studio Mac",
                archiveDirectory: nil,
                backedUp: false
            ),
            "Choose an archive directory on Studio Mac to start backing up"
        )
        XCTAssertNil(
            RoleGate.backupStatus(
                source: DeviceRoles(archive: false, source: false, viewer: true),
                archive: .macLibrary,
                archiveName: "Studio Mac",
                archiveDirectory: "/archives/photos",
                backedUp: false
            )
        )
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let chosen = DeviceRoles(archive: true, source: true, viewer: false)
        try DeviceRoleStore.save(chosen, directory: directory)
        XCTAssertEqual(DeviceRoleStore.load(directory: directory, fallback: .pairedPhone), chosen)
        let again = try JSONDecoder().decode(DeviceRoles.self, from: JSONEncoder().encode(chosen))
        XCTAssertEqual(again, chosen)
        XCTAssertEqual(DeviceCardText.title(name: "Ada's iPhone"), "Ada's iPhone")
        XCTAssertFalse(DeviceCardText.title(name: "Ada's iPhone").contains("·"))
        XCTAssertEqual(
            DeviceCardText.archiveDirectoryLabel(nil, library: "/Volumes/Original Media target dir"),
            "Not set"
        )
        XCTAssertEqual(
            DeviceCardText.archiveDirectoryLabel(
                "/Volumes/Original Media target dir",
                library: "/Volumes/Original Media target dir"
            ),
            "Not set"
        )
        XCTAssertEqual(
            DeviceModelName.preferredName(reported: "iPhone", machine: "iPhone16,2"),
            "iPhone 15 Pro Max"
        )
        XCTAssertEqual(
            DeviceModelName.preferredName(reported: "iPhone", machine: "iPhone17,1"),
            "iPhone 16 Pro"
        )
        let defaults = UserDefaults(suiteName: "albumen-client-\(UUID().uuidString)")!
        let first = ClientIdentity.id(defaults: defaults)
        let second = ClientIdentity.id(defaults: defaults)
        XCTAssertEqual(first, second)
        XCTAssertFalse(first.isEmpty)
        try? FileManager.default.removeItem(at: directory)
    }
}
