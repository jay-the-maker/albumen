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
        try? FileManager.default.removeItem(at: directory)
    }
}
