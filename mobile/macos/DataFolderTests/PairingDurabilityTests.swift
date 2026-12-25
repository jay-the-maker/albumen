// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

private final class MemoryBackup: PairingBackup {
    var stored: Data?
    func read() -> Data? { stored }
    func write(_ data: Data) { stored = data }
    func clear() { stored = nil }
}

final class PairingDurabilityTests: XCTestCase {
    private var saved: PairingBackup?

    override func setUp() { saved = PairingStore.backup }
    override func tearDown() { PairingStore.backup = saved }

    private func folder() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("pairing-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    private let mac = PairedMac(baseURL: "http://mac.local:63185", libraryName: "Library", token: "t0k3n", deviceID: "d1", hostID: "h1")

    func testPairingSurvivesALostDataFolder() throws {
        let memory = MemoryBackup()
        PairingStore.backup = memory
        let first = try folder()
        try PairingStore.save(mac, directory: first)
        let second = try folder()
        XCTAssertEqual(PairingStore.load(directory: second), mac, "a fresh container restores the pairing from the durable copy")
        XCTAssertNotNil(try? Data(contentsOf: second.appendingPathComponent(PairingStore.fileName)))
    }

    func testUnpairForgetsBothCopies() throws {
        let memory = MemoryBackup()
        PairingStore.backup = memory
        let dir = try folder()
        try PairingStore.save(mac, directory: dir)
        PairingStore.unpair(directory: dir)
        XCTAssertNil(PairingStore.load(directory: dir))
        XCTAssertNil(memory.stored)
    }

    func testTheFileWinsWhenBothExist() throws {
        let memory = MemoryBackup()
        PairingStore.backup = memory
        let dir = try folder()
        try PairingStore.save(mac, directory: dir)
        var newer = mac
        newer.baseURL = "http://other.local:1"
        try PairingStore.save(newer, directory: dir)
        XCTAssertEqual(PairingStore.load(directory: dir)?.baseURL, "http://other.local:1")
    }
}

