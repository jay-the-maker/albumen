// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

/// The phone must draw its first screen without the Mac and without reading the
/// saved library. A library of hundreds of thousands of photos made the first
/// frame wait for a 114 MB file to be parsed on the main thread.
final class PhoneLaunchTests: XCTestCase {
    private func tempDirectory() throws -> URL {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-launch-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        return directory
    }

    private let paired = PairedMac(
        baseURL: "http://198.51.100.8:9",
        libraryName: "Raid",
        token: "t",
        deviceID: "phone-1"
    )

    func testPlanDoesNotReadTheSavedLibrary() throws {
        let directory = try tempDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        try PairingStore.save(paired, directory: directory)
        let junk = Data(repeating: 0x78, count: 8 * 1024 * 1024)
        try junk.write(to: directory.appendingPathComponent(LibrarySnapshotStore.fileName))

        let plan = PhoneLaunchPlan.begin(directory: directory)

        XCTAssertEqual(plan.paired, paired)
        XCTAssertTrue(plan.hasSavedLibrary)
        XCTAssertNil(PreparedSavedLibrary.load(directory: directory))
    }

    func testPlanWithoutPairingNeedsNothing() throws {
        let directory = try tempDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let plan = PhoneLaunchPlan.begin(directory: directory)
        XCTAssertNil(plan.paired)
        XCTAssertFalse(plan.hasSavedLibrary)
        XCTAssertEqual(PhoneLaunchPlan.begin(directory: nil), plan)
    }

    func testFirstStepShowsTheSavedLibraryAndNeverAnError() throws {
        let directory = try tempDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        try PairingStore.save(paired, directory: directory)
        try Data("{}".utf8).write(to: directory.appendingPathComponent(LibrarySnapshotStore.fileName))

        var machine = ReconnectMachine()
        let first = PhoneLaunchPlan.begin(directory: directory).firstStep()
        XCTAssertEqual(first.presence, .showingCache)
        XCTAssertFalse(first.showsBlockingError)

        _ = machine.launch(paired: true, hasCache: true)
        let offline = machine.unreachable()
        XCTAssertEqual(offline.presence, .showingCache)
        XCTAssertFalse(offline.showsBlockingError)
    }

    func testPairedPhoneWithoutSavedLibraryStillAvoidsAFullScreenError() throws {
        let directory = try tempDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        try PairingStore.save(paired, directory: directory)
        let plan = PhoneLaunchPlan.begin(directory: directory)
        XCTAssertFalse(plan.hasSavedLibrary)
        XCTAssertFalse(plan.firstStep().showsBlockingError)
    }

    func testSavedLibraryDecodesOffTheLaunchPath() throws {
        let directory = try tempDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        var catalog = "{\"v\":1,\"count\":3000}\n"
        for index in 0..<3000 {
            catalog += "{\"path\":\"p\(index).jpg\",\"name\":\"p\(index).jpg\",\"day\":\"2020-01-\(String(format: "%02d", index % 28 + 1))\"}\n"
        }
        let snapshot = SavedLibrarySnapshot(
            savedAtMs: 1,
            libraryName: "Raid",
            deviceID: "phone-1",
            hostID: "mac-1",
            baseURL: paired.baseURL,
            catalog: catalog,
            events: "{\"ops\":[]}",
            albums: "{\"albums\":[]}",
            smartAlbums: "{\"albums\":[]}",
            places: "{\"places\":[{\"path\":\"p1.jpg\",\"latitude\":37.5,\"longitude\":-122.2}]}",
            people: "{\"clusters\":[]}",
            annotations: "{\"items\":{\"p1.jpg\":{\"favorite\":true,\"rating\":4}}}"
        )
        try LibrarySnapshotStore.save(snapshot, directory: directory)

        let prepared = try XCTUnwrap(PreparedSavedLibrary.load(directory: directory))

        XCTAssertEqual(prepared.catalog.photos.count, 3000)
        XCTAssertEqual(prepared.places.count, 1)
        XCTAssertEqual(prepared.marks["p1.jpg"]?.favorite, true)
        XCTAssertEqual(prepared.libraryName, "Raid")
    }

    func testTheFirstCallToTheMacGivesUpInSeconds() throws {
        let request = try XCTUnwrap(RemoteLibraryRequest.library(base: "http://198.51.100.8:9", token: "t"))
        XCTAssertLessThanOrEqual(request.timeoutInterval, 3)
        XCTAssertEqual(RemoteLibraryRequest.probeTimeout, 3)
    }
}

