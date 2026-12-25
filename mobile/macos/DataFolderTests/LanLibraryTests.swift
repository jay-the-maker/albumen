// SPDX-License-Identifier: Apache-2.0

import XCTest
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

@testable import AlbumenFolder

final class LanLibraryTests: XCTestCase {
    func testPairingLinkRoundTrips() {
        let payload = PairingPayload(
            libraryName: "Family Photos",
            token: "abc_DEF-123",
            urls: ["http://192.168.1.5:9", "http://10.0.0.4:9"]
        )
        let link = payload.link()
        XCTAssertEqual(
            link,
            "albumen://pair?v=1&n=Family%20Photos&t=abc_DEF-123&u=http%3A%2F%2F192.168.1.5%3A9&u=http%3A%2F%2F10.0.0.4%3A9"
        )
        XCTAssertEqual(PairingPayload.parse(link), payload)
        let json = """
        {"name":"Family Photos","token":"abc_DEF-123","urls":["http://192.168.1.5:9","http://10.0.0.4:9"]}
        """
        XCTAssertEqual(PairingPayload.parse(json), payload)
    }

    func testAPartialPairingLinkIsRefused() {
        XCTAssertNil(PairingPayload.parse("albumen://pair?v=1&t=only-a-token"))
        XCTAssertNil(PairingPayload.parse(""))
        XCTAssertNil(PairingPayload.parse("not a code"))
    }

    func testPairingStoreRemembersAndForgets() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-pair-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        XCTAssertNil(PairingStore.load(directory: directory))
        let paired = PairedMac(
            baseURL: "http://198.51.100.8:9",
            libraryName: "Raid",
            token: "device-token",
            deviceID: "device-1"
        )
        try PairingStore.save(paired, directory: directory)
        XCTAssertEqual(PairingStore.load(directory: directory), paired)
        PairingStore.unpair(directory: directory)
        XCTAssertNil(PairingStore.load(directory: directory))
        PairingStore.unpair(directory: directory)
    }

    func testRemoteCatalogDecodesWithoutLocalFiles() {
        let jsonl = """
        {"v":1,"library":"/photos","count":2}
        {"path":"2020/a.jpg","name":"a.jpg","day":"2020-01-02","mtime":1}
        {"path":"2019/b.jpg","name":"b.jpg","day":"2019-05-01","mtime":2}
        """
        let photos = RemoteCatalog.photos(from: jsonl)
        XCTAssertEqual(photos.map(\.id), ["2020/a.jpg", "2019/b.jpg"])
        XCTAssertTrue(photos.allSatisfy { $0.fileURL == nil && $0.assetLocalID == nil })
        let snapshot = LibraryCatalogBuilder.snapshot(of: photos)
        XCTAssertEqual(snapshot.events.map(\.day), ["2020-01-02", "2019-05-01"])
        XCTAssertEqual(snapshot.photos(on: "2020-01-02").map(\.name), ["a.jpg"])
    }

    func testRemoteRequestsCarryTheBearerAndEncodeThePath() throws {
        let thumb = try XCTUnwrap(
            RemoteLibraryRequest.thumb(base: "http://198.51.100.8:9/", token: "device-token", path: "2020/a.jpg")
        )
        XCTAssertEqual(thumb.url?.absoluteString, "http://198.51.100.8:9/v1/thumb?path=2020%2Fa.jpg")
        XCTAssertEqual(thumb.value(forHTTPHeaderField: "Authorization"), "Bearer device-token")
        XCTAssertEqual(thumb.httpMethod, "GET")
        let pair = try XCTUnwrap(
            RemoteLibraryRequest.pair(base: "http://198.51.100.8:9", pairingToken: "once", deviceName: "iPhone")
        )
        XCTAssertEqual(pair.httpMethod, "POST")
        XCTAssertEqual(pair.url?.absoluteString, "http://198.51.100.8:9/v1/pair")
        let body = try XCTUnwrap(pair.httpBody)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: body) as? [String: String])
        XCTAssertEqual(object["token"], "once")
        XCTAssertEqual(object["device_name"], "iPhone")
        let saved = try XCTUnwrap(
            RemoteLibraryRequest.pairedMac(
                json: Data("{\"device_id\":\"d1\",\"token\":\"secret\",\"library_name\":\"Raid\"}".utf8),
                baseURL: "http://198.51.100.8:9"
            )
        )
        XCTAssertEqual(
            saved,
            PairedMac(baseURL: "http://198.51.100.8:9", libraryName: "Raid", token: "secret", deviceID: "d1")
        )
    }

    func testLanStatusAndDeviceListDecode() throws {
        let status = LanServerStatus.parse(
            """
            {"status":"running","pid":42,"port":9,"urls":["http://198.51.100.8:9"],"library_name":"Raid","admin_token":"admin"}
            """
        )
        XCTAssertEqual(
            status,
            LanServerStatus(
                port: 9,
                urls: ["http://198.51.100.8:9"],
                adminToken: "admin",
                libraryName: "Raid",
                status: "running",
                pid: 42
            )
        )
        XCTAssertEqual(status?.loopbackBase, "http://127.0.0.1:9")
        XCTAssertNil(LanServerStatus.parse("{\"port\":0}"))
        let minted = LanAdminDecoder.minted(
            from: """
            {"token":"abc_DEF-123","expires_in":600,"library_name":"Family Photos","urls":["http://192.168.1.5:9","http://10.0.0.4:9"],"link":"albumen://pair?v=1&n=Family%20Photos&t=abc_DEF-123&u=http%3A%2F%2F192.168.1.5%3A9&u=http%3A%2F%2F10.0.0.4%3A9"}
            """
        )
        XCTAssertEqual(minted?.expiresIn, 600)
        XCTAssertEqual(minted?.payload.token, "abc_DEF-123")
        XCTAssertEqual(PairingPayload.parse(minted?.link ?? ""), minted?.payload)
        let devices = LanAdminDecoder.devices(
            from: """
            {"devices":[{"device_id":"d1","name":"iPhone","created":"2026-12-12T00:00:00Z"}]}
            """
        )
        XCTAssertEqual(devices, [KnownDevice(id: "d1", name: "iPhone", created: "2026-12-12T00:00:00Z")])
        let revoke = RemoteLibraryRequest.adminRevoke(base: "http://127.0.0.1:9", adminToken: "admin", deviceID: "d1")
        XCTAssertEqual(revoke?.httpMethod, "POST")
        XCTAssertEqual(revoke?.url?.path, "/v1/admin/revoke")
        XCTAssertEqual(revoke?.value(forHTTPHeaderField: "Authorization"), "Bearer admin")
        let sidecars = try XCTUnwrap(
            RemoteLibraryRequest.sidecars(base: "http://198.51.100.8:9", token: "device-token", path: "a.jpg")
        )
        XCTAssertEqual(sidecars.url?.absoluteString, "http://198.51.100.8:9/v1/sidecars?path=a.jpg")
        let marks = try XCTUnwrap(
            RemoteLibraryRequest.annotations(base: "http://198.51.100.8:9", token: "device-token")
        )
        XCTAssertEqual(marks.url?.path, "/v1/annotations")
        XCTAssertEqual(marks.httpMethod, "GET")
    }

    func testIndexingStatusReplacesAnEmptyLibraryWhileTheMacIsScanning() {
        XCTAssertEqual(
            MacLibraryStatus.text(libraryName: "Raid", photoCount: 0, scanning: true, seen: 0),
            "Indexing on \(ConnectionCopy.host(LibraryHostName.paired()))… (0 photos so far)"
        )
        XCTAssertEqual(
            MacLibraryStatus.text(libraryName: "Raid", photoCount: 12, scanning: true, seen: 40),
            "Indexing on \(ConnectionCopy.host(LibraryHostName.paired()))… (40 photos so far)"
        )
        XCTAssertEqual(
            MacLibraryStatus.text(libraryName: "Raid", photoCount: 0, scanning: false, seen: 0),
            "No photos in this library yet."
        )
        XCTAssertEqual(
            MacLibraryStatus.text(libraryName: "Raid", photoCount: 2, scanning: false, seen: 2),
            "2 photos on Raid. Read only."
        )
        let info = RemoteLibraryInfo.parse(Data(
            #"{"photo_count":3,"catalog_status":"scanning","scanning":true,"seen":3,"complete":false}"#.utf8
        ))
        XCTAssertEqual(
            info,
            RemoteLibraryInfo(photoCount: 3, scanning: true, seen: 3, catalogStatus: "scanning", complete: false)
        )
        let jsonl = """
        {"v":1,"count":1,"complete":false,"scanning":true,"seen":1}
        {"path":"a.jpg","name":"a.jpg","day":"2020-01-02","mtime":1}
        """
        XCTAssertTrue(RemoteCatalog.isScanning(jsonl))
        XCTAssertFalse(RemoteCatalog.isScanning("{\"v\":1,\"count\":1,\"complete\":true}\n"))
    }

    func testPairingFailuresNameTheStatusOrTheNetwork() {
        XCTAssertEqual(
            PairingFailureNote.message(statusCode: 401, networkDescription: nil),
            "That pairing code already expired or was used. On \(ConnectionCopy.host(LibraryHostName.paired())), open Pair iPhone and scan the new code."
        )
        XCTAssertEqual(
            PairingFailureNote.message(statusCode: 500, networkDescription: nil),
            "Albumen couldn't pair (HTTP 500). You can scan the code again."
        )
        let offline = PairingFailureNote.message(statusCode: nil, networkDescription: "The local network connection was denied.")
        XCTAssertTrue(offline.contains("Couldn't reach \(ConnectionCopy.host(LibraryHostName.paired()))"))
        XCTAssertTrue(offline.contains("The local network connection was denied."))
    }
}
