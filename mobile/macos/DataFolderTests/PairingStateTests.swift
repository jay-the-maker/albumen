// SPDX-License-Identifier: Apache-2.0

import Foundation
import XCTest

@testable import AlbumenFolder

#if os(macOS)
final class PairingStateTests: XCTestCase {
    private let qr = PairingState.ReadyCode(
        link: "albumen://pair?v=1&n=Synthetic&t=test&u=http%3A%2F%2F192.0.2.10%3A47821",
        addresses: ["http://192.0.2.10:47821"]
    )

    func testEveryPairingStateHasOneClearMessageAndAction() {
        var input = PairingState.Input()
        var seen: [PairingState] = []

        // First run: no folder was chosen, while the Mac is on Wi-Fi.
        input.localNetworkAvailable = true
        seen.append(PairingState.map(input))
        XCTAssertEqual(seen.last, .noLibrary)
        XCTAssertEqual(seen.last?.action, .chooseFolder)
        XCTAssertEqual(seen.last?.actionTitle, "Choose photo folder…")

        input.localNetworkAvailable = false
        XCTAssertEqual(PairingState.map(input), .noLibrary)

        input.hasLibrary = true
        input.localNetworkAvailable = true
        seen.append(PairingState.map(input))
        XCTAssertEqual(seen.last, .startingServer)

        input.code = qr
        seen.append(PairingState.map(input))
        XCTAssertEqual(seen.last, .ready(qr.link))

        input.code = nil
        input.localNetworkAvailable = false
        seen.append(PairingState.map(input))
        XCTAssertEqual(seen.last, .noNetwork)

        input.serverFailure = "The network port is already in use by another process."
        seen.append(PairingState.map(input))
        XCTAssertEqual(seen.last, .serverFailed(input.serverFailure!))
        XCTAssertTrue(seen.last!.message.contains("port is already in use"))
        XCTAssertEqual(seen.last?.action, .retry)

        XCTAssertEqual(Set(seen.map(\.message)).count, 5)
        for state in seen {
            XCTAssertFalse(state.message.isEmpty)
            XCTAssertFalse(state.actionTitle.isEmpty)
            if state != .noNetwork {
                XCTAssertFalse(state.message.contains("Wi-Fi"), state.message)
                XCTAssertFalse(state.message.lowercased().contains("local network address"), state.message)
            }
        }
    }

    func testConnectedInterfacesNeverProduceNoNetwork() {
        let wifi = PairingNetwork.Interface(name: "en1", address: "10.0.0.156", up: true)
        let wired = PairingNetwork.Interface(name: "en0", address: "192.168.1.20", up: true)
        let thunderbolt = PairingNetwork.Interface(name: "bridge0", address: "192.168.2.2", up: true)
        let ipv6 = PairingNetwork.Interface(name: "en0", address: "fd00::1234", up: true)
        let v6wifi = PairingNetwork.Interface(name: "en1", address: "2001:db8::1", up: true)
        for interface in [wifi, wired, thunderbolt, ipv6, v6wifi] {
            XCTAssertTrue(PairingNetwork.available([interface]), interface.name)
            var input = PairingState.Input()
            input.hasLibrary = true
            input.localNetworkAvailable = PairingNetwork.available([interface])
            // Before the server starts there are no advertised URLs yet.
            XCTAssertEqual(PairingState.map(input), .startingServer)
            input.code = qr
            XCTAssertEqual(PairingState.map(input), .ready(qr.link))
        }

        var unknown = PairingState.Input()
        unknown.hasLibrary = true
        unknown.localNetworkAvailable = nil
        XCTAssertEqual(PairingState.map(unknown), .startingServer)
    }

    func testOnlyUnusableInterfacesMeanNoNetwork() {
        let unusable: [PairingNetwork.Interface] = [
            .init(name: "lo0", address: "127.0.0.1", up: true),
            .init(name: "lo0", address: "::1", up: true),
            .init(name: "en0", address: "192.168.1.2", up: false),
            .init(name: "en1", address: "169.254.3.4", up: true),
            .init(name: "en1", address: "fe80::1%en1", up: true),
            .init(name: "utun0", address: "100.64.0.2", up: true),
            .init(name: "awdl0", address: "fe80::2", up: true),
        ]
        XCTAssertFalse(PairingNetwork.available(unusable))
        XCTAssertFalse(PairingNetwork.available([]))
        XCTAssertEqual(
            PairingNetwork.reachable(["http://127.0.0.1:1", "http://localhost:1", "http://[::1]:1",
                                      "http://10.0.0.2:1", "http://[fd00::1]:1"]),
            ["http://10.0.0.2:1", "http://[fd00::1]:1"]
        )
    }

    func testSelectionFailureAndPermissionTakePriority() {
        var input = PairingState.Input()
        input.hasLibrary = true
        input.code = qr
        input.selectionFailure = "Albumen could not save the library folder. Permission denied."
        XCTAssertEqual(PairingState.map(input), .serverFailed(input.selectionFailure!))

        input.selectionFailure = nil
        input.selectedLibraryNeedsPermission = true
        XCTAssertEqual(PairingState.map(input), .noLibrary)

        input.selectedLibraryNeedsPermission = false
        input.code = .init(link: "", addresses: [])
        XCTAssertEqual(PairingState.map(input), .startingServer)
    }

    func testServerExitReportsTheActualReason() {
        let port = PairingState.serverExitReason(
            output: "Address already in use (os error 48)\n",
            exitCode: 1
        )
        XCTAssertTrue(port.contains("port is already in use"))

        XCTAssertEqual(
            PairingState.serverExitReason(output: "albumen-mcp: library is not a directory: /Volumes/Synthetic\n", exitCode: 1),
            "library is not a directory: /Volumes/Synthetic"
        )
        XCTAssertEqual(
            PairingState.serverExitReason(output: "albumen-mcp: library server on port 47821\n", exitCode: 9, signal: true),
            "The library server was stopped by signal 9."
        )
        XCTAssertEqual(
            PairingState.serverExitReason(output: "", exitCode: 2),
            "The library server stopped (exit code 2)."
        )
    }
}

final class MacRoleFolderPersistenceTests: XCTestCase {
    private var temp: URL!
    private var data: URL!
    private var library: URL!
    private var external: URL!

    override func setUpWithError() throws {
        temp = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-role-folders-" + UUID().uuidString)
        data = temp.appendingPathComponent("Data")
        library = temp.appendingPathComponent("External Volume/Photos")
        external = temp.appendingPathComponent("External Volume/Backups")
        for dir in [data!, library!, external!] {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        }
    }

    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: temp)
    }

    private func shown() -> DeviceProfile {
        DeviceRoleStore.loadProfile(directory: data, fallback: .macLibrary)
    }

    func testFolderChosenBeforeAnyLibraryServerExistsSurvivesReload() throws {
        // First run: no library, no device id and no server.
        XCTAssertFalse(FileManager.default.fileExists(atPath: data.appendingPathComponent("lan-server.json").path))
        let store = MacRoleFolders()
        let saved = try store.save(external, kind: .archive, directory: data, sandboxed: false, library: nil)
        XCTAssertEqual(saved.archiveDirectory, external.path)

        // Reopening Settings and relaunching read the saved record.
        _ = MacRoleFolders().restore(directory: data, sandboxed: false)
        XCTAssertEqual(
            DeviceCardText.archiveDirectoryLabel(shown().archiveDirectory),
            external.path
        )
        let onDisk = try Data(contentsOf: data.appendingPathComponent(DeviceRoleStore.fileName))
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: onDisk) as? [String: Any])
        XCTAssertEqual(object["archive_directory"] as? String, external.path)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: external.path), [])
    }

    func testSourceAndArchiveChoicesAndLaterOfflineEditsKeepEachOther() throws {
        try "synthetic-device-0001\n".write(to: data.appendingPathComponent("device-id"), atomically: true, encoding: .utf8)
        let store = MacRoleFolders()
        _ = try store.save(external, kind: .archive, directory: data, sandboxed: false, library: library)
        let second = try store.save(library, kind: .source, directory: data, sandboxed: false, library: library)
        XCTAssertEqual(second.archiveDirectory, external.path)
        XCTAssertEqual(second.sourceDirectory, library.path)
        XCTAssertEqual(second.rolesVersion, 2)

        var staleEdit = DeviceRoleStore.loadProfile(directory: data, fallback: .macLibrary)
        staleEdit.archiveDirectory = nil
        staleEdit.sourceDirectory = nil
        staleEdit.deviceName = "Synthetic Mac"
        let edited = try store.saveOfflineProfile(staleEdit, directory: data)
        XCTAssertEqual(edited.deviceName, "Synthetic Mac")
        XCTAssertEqual(shown().archiveDirectory, external.path)
        XCTAssertEqual(shown().sourceDirectory, library.path)
    }

    func testRejectedOrFailedChoiceLeavesThePreviousFolderSaved() throws {
        let store = MacRoleFolders()
        _ = try store.save(external, kind: .archive, directory: data, sandboxed: false, library: library)
        let inside = library.appendingPathComponent("inside")
        try FileManager.default.createDirectory(at: inside, withIntermediateDirectories: true)
        XCTAssertThrowsError(try store.save(inside, kind: .archive, directory: data, sandboxed: false, library: library))
        XCTAssertThrowsError(try store.save(data, kind: .archive, directory: data, sandboxed: false, library: library))
        XCTAssertEqual(shown().archiveDirectory, external.path)

        // The photo folder itself can be the backup destination.
        let same = try store.save(library, kind: .archive, directory: data, sandboxed: false, library: library)
        XCTAssertEqual(same.archiveDirectory, library.path)
        XCTAssertEqual(shown().archiveDirectory, library.path)

        let missing = temp.appendingPathComponent("Disconnected Volume")
        XCTAssertThrowsError(try store.save(missing, kind: .source, directory: data, sandboxed: true, library: library))
        XCTAssertNil(shown().sourceDirectory)
        XCTAssertEqual(shown().archiveDirectory, library.path)

        let damaged = Data("damaged".utf8)
        try damaged.write(to: data.appendingPathComponent(DeviceRoleStore.fileName))
        XCTAssertThrowsError(try store.save(external, kind: .source, directory: data, sandboxed: false, library: library))
        XCTAssertEqual(try Data(contentsOf: data.appendingPathComponent(DeviceRoleStore.fileName)), damaged)
    }
}
#endif
