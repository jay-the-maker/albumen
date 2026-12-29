// SPDX-License-Identifier: Apache-2.0

import Foundation
import XCTest
@testable import AlbumenFolder

final class RemoteSyncTests: XCTestCase {
    private func tempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-remote-sync-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: dir) }
        return dir
    }

    func testEndpointBookPersistenceNormalizationAndMerge() throws {
        let dir = try tempDir()
        var book = EndpointBook()
        book.merge(
            discovered: [
                "http://192.168.1.20:47821/",
                "http://100.64.12.34:47821",
                "http://[fd7a:115c:a1e0::42]:47821",
                "http://studio-box.example-mesh.ts.net:47821",
                "http://100.64.12.34:47821/",
            ],
            hostID: "host-alpha",
            workingURL: "http://192.168.1.20:47821"
        )
        let manual = book.addManual("custom-host.example.net")
        XCTAssertEqual(manual, "http://custom-host.example.net:47821")
        XCTAssertNil(book.addManual("ftp://not-http.example.net:21"))

        try EndpointBookStore.save(book, directory: dir)
        let loaded = EndpointBookStore.load(directory: dir)
        XCTAssertEqual(loaded, book)
        XCTAssertEqual(loaded.hostID, "host-alpha")
        XCTAssertEqual(loaded.lastWorking, "http://192.168.1.20:47821")
        XCTAssertEqual(loaded.discovered.count, 4)
        XCTAssertEqual(loaded.manual, ["http://custom-host.example.net:47821"])

        // Switching to a different paired host clears old endpoints so hosts never mix.
        var switched = loaded
        switched.merge(discovered: ["http://10.0.0.9:47821"], hostID: "host-beta", workingURL: "http://10.0.0.9:47821")
        XCTAssertEqual(switched.hostID, "host-beta")
        XCTAssertEqual(switched.discovered, ["http://10.0.0.9:47821"])
        XCTAssertTrue(switched.manual.isEmpty)
        XCTAssertEqual(switched.lastWorking, "http://10.0.0.9:47821")
    }

    func testCandidateOrderingPrefersBonjourThenLastWorkingThenManualThenLanThenVpn() {
        var book = EndpointBook()
        book.merge(
            discovered: [
                "http://studio-box.example-mesh.ts.net:47821",
                "http://[fd7a:115c:a1e0::42]:47821",
                "http://100.64.12.34:47821",
                "http://192.168.1.20:47821",
            ],
            hostID: "host-alpha",
            workingURL: "http://100.64.12.34:47821"
        )
        book.addManual("100.64.55.66:47821")

        let ordered = book.orderedCandidates(
            bonjour: ["http://studio-box.local:47821"],
            currentBase: "http://192.168.1.20:47821"
        )
        XCTAssertEqual(
            ordered,
            [
                "http://studio-box.local:47821",
                "http://100.64.12.34:47821",
                "http://192.168.1.20:47821",
                "http://100.64.55.66:47821",
                "http://[fd7a:115c:a1e0::42]:47821",
                "http://studio-box.example-mesh.ts.net:47821",
            ]
        )
    }

    func testResolverRacesCandidatesAndFallsOverFromDeadLanToVpn() async {
        let candidates = [
            "http://192.168.1.20:47821",
            "http://100.64.12.34:47821",
        ]
        let outcome = await EndpointResolver.resolve(
            candidates: candidates,
            savedHostID: "host-alpha",
            staggerNanoseconds: 20_000_000
        ) { candidate in
            if candidate == "http://192.168.1.20:47821" {
                try? await Task.sleep(nanoseconds: 200_000_000)
                return .unreachable
            }
            return .matched(
                hostID: "host-alpha",
                endpoints: ["http://192.168.1.20:47821", "http://100.64.12.34:47821"]
            )
        }
        XCTAssertEqual(
            outcome,
            .resolved(EndpointResolution(
                baseURL: "http://100.64.12.34:47821",
                endpoints: ["http://192.168.1.20:47821", "http://100.64.12.34:47821"]
            ))
        )
    }

    func testResolverRejectsIdentityMismatchEvenWhenEndpointAnswers200() async {
        let candidates = [
            "http://100.64.99.99:47821",
            "http://100.64.12.34:47821",
        ]
        // First candidate returns a different host_id (impostor or reassigned IP).
        let outcome = await EndpointResolver.resolve(
            candidates: candidates,
            savedHostID: "host-alpha",
            staggerNanoseconds: 10_000_000
        ) { candidate in
            if candidate == "http://100.64.99.99:47821" {
                return .matched(hostID: "host-impostor", endpoints: [])
            }
            return .matched(hostID: "host-alpha", endpoints: ["http://100.64.12.34:47821"])
        }
        XCTAssertEqual(
            outcome,
            .resolved(EndpointResolution(
                baseURL: "http://100.64.12.34:47821",
                endpoints: ["http://100.64.12.34:47821"]
            ))
        )

        // When only a mismatched host answers, resolve returns .unreachable.
        let rejected = await EndpointResolver.resolve(
            candidates: ["http://100.64.99.99:47821"],
            savedHostID: "host-alpha",
            staggerNanoseconds: 0
        ) { _ in
            .identityMismatch(foundHostID: "host-impostor")
        }
        XCTAssertEqual(rejected, .unreachable)

        // Empty savedHostID never trusts any endpoint.
        let unpinned = await EndpointResolver.resolve(
            candidates: ["http://100.64.12.34:47821"],
            savedHostID: "",
            staggerNanoseconds: 0
        ) { _ in
            .matched(hostID: "host-alpha", endpoints: [])
        }
        XCTAssertEqual(unpinned, .unreachable)
    }

    func testResolverDoesNotLetForeign401AbortVerifiedMatch() async {
        let outcome = await EndpointResolver.resolve(
            candidates: ["http://192.168.1.99:47821", "http://100.64.12.34:47821"],
            savedHostID: "host-alpha",
            staggerNanoseconds: 10_000_000
        ) { candidate in
            if candidate == "http://192.168.1.99:47821" {
                return .unauthorized
            }
            try? await Task.sleep(nanoseconds: 25_000_000)
            return .matched(hostID: "host-alpha", endpoints: ["http://100.64.12.34:47821"])
        }
        XCTAssertEqual(
            outcome,
            .resolved(EndpointResolution(
                baseURL: "http://100.64.12.34:47821",
                endpoints: ["http://100.64.12.34:47821"]
            ))
        )

        // When every candidate rejects with 401 and none match, report .unauthorized.
        let allUnauth = await EndpointResolver.resolve(
            candidates: ["http://100.64.12.34:47821"],
            savedHostID: "host-alpha",
            staggerNanoseconds: 0
        ) { _ in .unauthorized }
        XCTAssertEqual(allUnauth, .unauthorized)
    }

    func testHttpProbeRequestInterpolatesBearerTokenAndFlags() throws {
        let req = try XCTUnwrap(EndpointResolver.makeProbeRequest(
            baseURL: "http://100.64.12.34:47821",
            token: "device-secret-token-123",
            allowCellular: false,
            allowConstrained: false
        ))
        XCTAssertEqual(req.url?.absoluteString, "http://100.64.12.34:47821/v1/library")
        XCTAssertEqual(req.value(forHTTPHeaderField: "Authorization"), "Bearer device-secret-token-123")
        XCTAssertFalse(req.allowsCellularAccess)
        XCTAssertFalse(req.allowsExpensiveNetworkAccess)
        XCTAssertFalse(req.allowsConstrainedNetworkAccess)
    }

    func testCellularAndConstrainedPolicyMatrix() {
        let wifi = BackupNetworkPath(
            isSatisfied: true, usesWiFi: true, usesCellular: false, usesWired: false,
            isExpensive: false, isConstrained: false
        )
        let cellular = BackupNetworkPath(
            isSatisfied: true, usesWiFi: false, usesCellular: true, usesWired: false,
            isExpensive: true, isConstrained: false
        )
        let vpnOverCellular = BackupNetworkPath(
            isSatisfied: true, usesWiFi: false, usesCellular: false, usesWired: false,
            isExpensive: true, isConstrained: false
        )
        let lowDataWifi = BackupNetworkPath(
            isSatisfied: true, usesWiFi: true, usesCellular: false, usesWired: false,
            isExpensive: false, isConstrained: true
        )
        let offline = BackupNetworkPath(
            isSatisfied: false, usesWiFi: false, usesCellular: false, usesWired: false,
            isExpensive: false, isConstrained: false
        )

        // Wi-Fi allowed even with cellular off.
        XCTAssertEqual(BackupNetworkPolicy.evaluate(path: wifi, allowCellular: false, manual: false), .allowed)

        // Cellular off -> waiting with clear calm reason.
        XCTAssertEqual(
            BackupNetworkPolicy.evaluate(path: cellular, allowCellular: false, manual: false),
            .waiting(BackupNetworkPolicy.waitingCellularOff)
        )
        // VPN over cellular counts as cellular.
        XCTAssertTrue(vpnOverCellular.countsAsCellular)
        XCTAssertEqual(
            BackupNetworkPolicy.evaluate(path: vpnOverCellular, allowCellular: false, manual: false),
            .waiting(BackupNetworkPolicy.waitingCellularOff)
        )

        // Cellular on -> both cellular and VPN over cellular allowed.
        XCTAssertEqual(BackupNetworkPolicy.evaluate(path: cellular, allowCellular: true, manual: false), .allowed)
        XCTAssertEqual(BackupNetworkPolicy.evaluate(path: vpnOverCellular, allowCellular: true, manual: false), .allowed)

        // Manual "Back up now" overrides cellular-off and Low Data Mode.
        XCTAssertEqual(BackupNetworkPolicy.evaluate(path: cellular, allowCellular: false, manual: true), .allowed)
        XCTAssertEqual(BackupNetworkPolicy.evaluate(path: lowDataWifi, allowCellular: false, manual: true), .allowed)

        // Automatic honors Low Data Mode even on Wi-Fi.
        XCTAssertEqual(
            BackupNetworkPolicy.evaluate(path: lowDataWifi, allowCellular: true, manual: false),
            .waiting(BackupNetworkPolicy.waitingLowDataMode)
        )

        // Offline always waits.
        XCTAssertEqual(
            BackupNetworkPolicy.evaluate(path: offline, allowCellular: true, manual: true),
            .waiting(BackupNetworkPolicy.waitingNoNetwork)
        )

        // Request flags matrix.
        XCTAssertEqual(
            BackupNetworkPolicy.requestFlags(allowCellular: false, manual: false),
            .init(allowsCellularAccess: false, allowsExpensiveNetworkAccess: false, allowsConstrainedNetworkAccess: false)
        )
        XCTAssertEqual(
            BackupNetworkPolicy.requestFlags(allowCellular: true, manual: false),
            .init(allowsCellularAccess: true, allowsExpensiveNetworkAccess: true, allowsConstrainedNetworkAccess: false)
        )
        XCTAssertEqual(
            BackupNetworkPolicy.requestFlags(allowCellular: false, manual: true),
            .init(allowsCellularAccess: true, allowsExpensiveNetworkAccess: true, allowsConstrainedNetworkAccess: true)
        )
    }

    func testAllowCellularDefaultsOffAndPersistsAcrossNetworkSwitches() throws {
        let dir = try tempDir()
        let fresh = PhoneBackupRecordStore.load(directory: dir)
        XCTAssertFalse(fresh.allowCellular)

        var record = fresh
        record.allowCellular = true
        record.items["phone:asset-1"] = .queued(BackupNetworkPolicy.waitingCellularOff)
        try PhoneBackupRecordStore.save(record, directory: dir)

        let reloaded = PhoneBackupRecordStore.load(directory: dir)
        XCTAssertTrue(reloaded.allowCellular)
        XCTAssertTrue(PhoneBackupRules.isQueued(reloaded.items["phone:asset-1"]))
    }

    func testRemoteLibraryInfoAndPairDecodeEndpoints() {
        let infoJSON = """
        {"name":"Library","photo_count":10,"scanning":false,"seen":10,"catalog_status":"ready","complete":true,"host_id":"host-alpha","endpoints":["http://192.168.1.20:47821","http://100.64.12.34:47821"]}
        """.data(using: .utf8)!
        let info = RemoteLibraryInfo.parse(infoJSON)
        XCTAssertEqual(info?.hostID, "host-alpha")
        XCTAssertEqual(info?.endpoints, ["http://192.168.1.20:47821", "http://100.64.12.34:47821"])

        let pairJSON = """
        {"device_id":"dev-1","token":"tok-1","library_name":"Library","host_id":"host-alpha","endpoints":["http://100.64.12.34:47821"]}
        """.data(using: .utf8)!
        XCTAssertEqual(RemoteLibraryRequest.pairedEndpoints(json: pairJSON), ["http://100.64.12.34:47821"])
    }
}
