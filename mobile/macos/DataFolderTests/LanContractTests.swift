// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

/// The iPhone reads the same LAN fixtures the library server emits.
final class LanContractTests: XCTestCase {
    private var root: URL {
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("fixtures/lan-contract", isDirectory: true)
    }

    private func data(_ name: String) throws -> Data {
        try Data(contentsOf: root.appendingPathComponent(name))
    }

    private func text(_ name: String) throws -> String {
        String(decoding: try data(name), as: UTF8.self)
    }

    func testPhotoPlacesPeopleAndMediaFixtures() throws {
        let photos = RemoteCatalog.photoPage(from: try data("photos.raw.response.json"))
        XCTAssertEqual(photos.map(\.id), ["shot.dng"])
        XCTAssertEqual(photos.first?.kind, "photo")
        XCTAssertEqual(photos.first?.mediaTypes, ["raw"])

        let places = GeoPoint.places(from: try data("places.response.json"))
        XCTAssertEqual(places.map(\.id), ["2020/a.jpg", "shot.dng"])
        XCTAssertEqual(places[0].latitude, 37.5)
        XCTAssertEqual(places[1].longitude, -115.25)

        let people = PeopleStore.decode(try data("people.response.json"))
        XCTAssertEqual(people.clusters.map(\.id), ["ada"])
        XCTAssertEqual(people.clusters.first?.name, "Ada")
        XCTAssertEqual(people.clusters.first?.favorite, true)
        XCTAssertEqual(people.clusters.first?.members, ["2020/a.jpg", "shot.dng"])
        XCTAssertEqual(people.rejectedPairs, ["ada|sam"])

        let counts = RemoteCatalog.mediaCounts(from: try data("media-types.response.json"))
        XCTAssertEqual(counts["raw"], 1)
        XCTAssertEqual(counts["videos"], 1)
        XCTAssertEqual(counts["panoramas"], 0)
        XCTAssertEqual(counts.count, 8)
    }

    func testAnnotationsOriginalsPairingAndDevices() throws {
        let marks = AnnotationStore.decodeItems(try data("annotations.response.json"))
        XCTAssertEqual(marks["2020/a.jpg"]?.favorite, true)
        XCTAssertEqual(marks["2020/a.jpg"]?.flagged, false)
        XCTAssertEqual(marks["2020/a.jpg"]?.rating, 4)
        XCTAssertEqual(marks["2020/a.jpg"]?.updated, "2026-01-02T03:04:05Z")

        let request = try JSONSerialization.jsonObject(with: data("annotations.request.json")) as? [String: Any]
        XCTAssertEqual(request?["path"] as? String, "clip.mov")
        XCTAssertEqual(request?["favorite"] as? Bool, true)
        XCTAssertEqual(request?["rating"] as? Int, 5)

        let stored = try XCTUnwrap(RemoteCatalog.originalStored(from: data("originals.response.json")))
        XCTAssertEqual(stored.status, "stored")
        XCTAssertEqual(stored.storedPath, "undated/note.bin")
        XCTAssertEqual(stored.bytes, 27)
        XCTAssertEqual(
            stored.sha256,
            Sha256Hasher.hex(try data("original.bin"))
        )
        XCTAssertEqual(
            RemoteCatalog.presentHashes(from: try data("originals-check.response.json")),
            [stored.sha256]
        )

        let paired = try XCTUnwrap(
            RemoteLibraryRequest.pairedMac(json: data("pair.response.json"), baseURL: "http://192.0.2.8:9")
        )
        XCTAssertEqual(paired.libraryName, "Family")
        XCTAssertEqual(paired.deviceID, "dev-contract")
        XCTAssertEqual(paired.token, "bearer-contract")
        XCTAssertEqual(paired.hostID, "studio-mac")

        let devices = try XCTUnwrap(DeviceDirectory.parse(data("devices.response.json")))
        XCTAssertEqual(devices.host.deviceName, "Studio")
        XCTAssertEqual(devices.host.deviceType, "mac")
        XCTAssertTrue(devices.host.roles.archive)
        XCTAssertEqual(devices.paired.map(\.deviceName), ["Pixel Fold"])
        XCTAssertEqual(devices.paired.first?.deviceType, "android")
        XCTAssertEqual(devices.paired.first?.roles.source, true)
    }
}
