// SPDX-License-Identifier: Apache-2.0

import XCTest
import CoreImage
import SQLite3
@testable import AlbumenFolder

final class PairingQRTests: XCTestCase {
    private let jayLikeURLs = [
        "http://10.0.0.156:47821", "http://100.73.147.83:47821",
    ] + (0..<9).map { "http://[2601:602:867e:54e:\($0):1:2:3]:47821" } + [
        "http://[fd7a:115c:a1e0::3730:9354]:47821", "http://jays-mac-mini.tailc1a68b.ts.net:47821",
    ]

    func testScanLinkKeepsTheOldFormatAndOnlyTheUsefulAddresses() {
        let link = PairingScanLink.make(token: "ABCD2345", urls: jayLikeURLs)
        XCTAssertEqual(link, "albumen://pair?v=1&t=ABCD2345&u=http%3A%2F%2F10.0.0.156%3A47821&u=http%3A%2F%2F100.73.147.83%3A47821")
        let parsed = PairingPayload.parse(link)
        XCTAssertEqual(parsed?.token, "ABCD2345")
        XCTAssertEqual(parsed?.urls, ["http://10.0.0.156:47821", "http://100.73.147.83:47821"])
        // The full link format still parses.
        let full = PairingPayload(libraryName: "Family Photos", token: "abc_DEF-123", urls: jayLikeURLs).link()
        XCTAssertEqual(PairingPayload.parse(full)?.urls.count, jayLikeURLs.count)
    }

    func testScanLinkFallsBackToIPv6OrNameWhenNoIPv4Exists() {
        XCTAssertEqual(PairingScanLink.chosenURLs(["http://[fe80::1]:9", "http://[2601:602::5]:9"]), ["http://[2601:602::5]:9"])
        XCTAssertEqual(PairingScanLink.chosenURLs(["http://photos.local:9"]), ["http://photos.local:9"])
    }

    private func decode(_ image: CGImage) -> [String] {
        let detector = CIDetector(ofType: CIDetectorTypeQRCode, context: CIContext(), options: [CIDetectorAccuracy: CIDetectorAccuracyHigh])
        let features = detector?.features(in: CIImage(cgImage: image)) ?? []
        return features.compactMap { ($0 as? CIQRCodeFeature)?.messageString }
    }

    /// Scales the rendered QR down to how it appears on screen and decodes it.
    private func decodeScaled(_ image: CGImage, to side: Int) -> [String] {
        guard let ctx = CGContext(data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: 0,
                                  space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return [] }
        ctx.interpolationQuality = .high
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: side, height: side))
        guard let scaled = ctx.makeImage() else { return [] }
        return decode(scaled)
    }

    func testRenderedPairingQRIsSparseAndDecodes() throws {
        let link = PairingScanLink.make(token: "ABCD2345", urls: jayLikeURLs)
        let modules = try XCTUnwrap(QrCode.moduleCount(link))
        XCTAssertLessThanOrEqual(modules, PairingScanLink.maxModules, "pairing QR is \(modules) modules across")
        let image = try XCTUnwrap(QrCode.image(link))
        XCTAssertEqual(decode(image), [link])
        // 360 pt on a 1x display is the smallest the sheet draws it.
        XCTAssertEqual(decodeScaled(image, to: 360), [link])

        // Quiet zone: the outer 4 modules are white.
        let scale = 8
        XCTAssertEqual(image.width, (modules + 8) * scale)
        let data = try XCTUnwrap(image.dataProvider?.data) as Data
        let bpr = image.bytesPerRow
        for i in 0..<image.width {
            for edge in 0..<(4 * scale) {
                XCTAssertGreaterThan(data[edge * bpr + i * 4], 250)
                XCTAssertGreaterThan(data[(image.height - 1 - edge) * bpr + i * 4], 250)
            }
        }

        // The old full link is far denser, which is why phones could not read it.
        let full = "albumen://pair?v=1&n=Original%20Media%20target%20dir&t=" + String(repeating: "A", count: 43)
            + jayLikeURLs.map { "&u=" + PairingPayload.percentEncode($0) }.joined()
        let fullModules = try XCTUnwrap(QrCode.moduleCount(full))
        XCTAssertGreaterThan(fullModules, PairingScanLink.maxModules)
        print("QR modules: scan link \(modules), old full link \(fullModules), scan link length \(link.count), full length \(full.count)")
    }
}

final class PreviousDataImportTests: XCTestCase {
    private func makeIndex(_ file: URL, paths: [String]) throws {
        try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open(file.path, &db), SQLITE_OK)
        defer { sqlite3_close(db) }
        var sql = "CREATE TABLE grid (seq INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL UNIQUE, src_mtime INTEGER NOT NULL, hash TEXT NOT NULL, bytes INTEGER NOT NULL, width INTEGER NOT NULL, height INTEGER NOT NULL, built_short INTEGER NOT NULL DEFAULT 200);"
        for (i, p) in paths.enumerated() {
            sql += "INSERT INTO grid (path, src_mtime, hash, bytes, width, height) VALUES ('\(p)', 1, 'h\(i)', 1, 1, 1);"
        }
        XCTAssertEqual(sqlite3_exec(db, sql, nil, nil, nil), SQLITE_OK)
    }

    private func rows(_ file: URL) -> [String] {
        var db: OpaquePointer?
        guard sqlite3_open_v2(file.path, &db, SQLITE_OPEN_READONLY, nil) == SQLITE_OK else { return [] }
        defer { sqlite3_close(db) }
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, "SELECT path FROM grid ORDER BY path", -1, &stmt, nil) == SQLITE_OK else { return [] }
        var out: [String] = []
        while sqlite3_step(stmt) == SQLITE_ROW { out.append(String(cString: sqlite3_column_text(stmt, 0))) }
        return out
    }

    func testImportReadsAnIndexFromAFolderWithURICharacters() throws {
        let fm = FileManager.default
        let temp = fm.temporaryDirectory.appendingPathComponent("albumen-import-" + UUID().uuidString)
        defer { try? fm.removeItem(at: temp) }
        let earlier = temp.appendingPathComponent("earlier #1 100%20 ?")
        let current = temp.appendingPathComponent("container")
        try makeIndex(earlier.appendingPathComponent("previews/grid.sqlite"), paths: ["a.jpg"])
        try makeIndex(current.appendingPathComponent("previews/grid.sqlite"), paths: ["b.jpg"])
        let summary = try PreviousDataImport.run(from: earlier, into: current)
        XCTAssertEqual(summary.previewRows, 1)
        XCTAssertEqual(rows(current.appendingPathComponent("previews/grid.sqlite")), ["a.jpg", "b.jpg"])
    }

    func testImportReusesEarlierPreviewsAndPairingsWithoutChangingTheEarlierFolder() throws {
        let fm = FileManager.default
        let temp = fm.temporaryDirectory.appendingPathComponent("albumen-import-\(UUID().uuidString)")
        defer { try? fm.removeItem(at: temp) }
        let earlier = temp.appendingPathComponent("earlier")
        let current = temp.appendingPathComponent("container")
        try makeIndex(earlier.appendingPathComponent("previews/grid.sqlite"), paths: ["a.jpg", "b.jpg", "c.jpg"])
        try makeIndex(current.appendingPathComponent("previews/grid.sqlite"), paths: ["c.jpg", "d.jpg"])
        for (folder, names) in [(earlier, ["aa", "bb", "cc"]), (current, ["cc", "dd"])] {
            for n in names {
                let dir = folder.appendingPathComponent("previews/grid/\(n.prefix(2))")
                try fm.createDirectory(at: dir, withIntermediateDirectories: true)
                try Data(n.utf8).write(to: dir.appendingPathComponent("\(n).jpg"))
            }
        }
        try Data("{\"devices\":[{\"id\":\"1\"}]}".utf8).write(to: earlier.appendingPathComponent("paired-devices.json"))
        let before = try fm.contentsOfDirectory(atPath: earlier.appendingPathComponent("previews").path).sorted()

        let summary = try PreviousDataImport.run(from: earlier, into: current)
        XCTAssertEqual(summary.previewFiles, 2)
        XCTAssertEqual(summary.previewRows, 2)
        XCTAssertEqual(summary.pairedDevices, 1)
        XCTAssertEqual(rows(current.appendingPathComponent("previews/grid.sqlite")), ["a.jpg", "b.jpg", "c.jpg", "d.jpg"])
        XCTAssertEqual(try Data(contentsOf: current.appendingPathComponent("previews/grid/aa/aa.jpg")), Data("aa".utf8))
        XCTAssertTrue(PreviousDataImport.alreadyImported(into: current))
        XCTAssertEqual(try fm.contentsOfDirectory(atPath: earlier.appendingPathComponent("previews").path).sorted(), before)
        XCTAssertEqual(rows(earlier.appendingPathComponent("previews/grid.sqlite")), ["a.jpg", "b.jpg", "c.jpg"])

        XCTAssertThrowsError(try PreviousDataImport.run(from: temp, into: current))
    }
}

final class ConnectionSheetStatusTests: XCTestCase {
    func testConnectionSheetFollowsTheLatestAuthenticatedRequest() {
        XCTAssertEqual(ConnectionSheetStatus.from(linkState: .online, paired: true, lastRequest: .answered), .connected)
        // Saved previews alone never mean connected.
        let initial = ConnectionSheetStatus.from(linkState: .showingCache, paired: true, lastRequest: .pending)
        XCTAssertEqual(initial, .connecting)
        XCTAssertFalse(initial.offersPairAgain)
        XCTAssertEqual(ConnectionSheetStatus.from(linkState: .connecting, paired: true, lastRequest: .pending), .connecting)

        // A failed request is unreachable and offers pairing again, with or without saved previews.
        for presence in [LibraryPresence.showingCache, .connecting] {
            let failed = ConnectionSheetStatus.from(linkState: presence, paired: true, lastRequest: .unreachable)
            XCTAssertEqual(failed, .unreachable)
            XCTAssertTrue(failed.offersPairAgain)
        }
        XCTAssertEqual(ConnectionSheetStatus.from(linkState: .needsPairing, paired: true, lastRequest: .rejected), .needsPairing)
        XCTAssertEqual(ConnectionSheetStatus.from(linkState: .online, paired: false, lastRequest: .answered), .notPaired)

        XCTAssertEqual(ConnectionSheetStatus.unreachable.title("Studio Mac"), "Can't reach Studio Mac")
        XCTAssertEqual(ConnectionSheetStatus.connected.title("Studio Mac"), "Connected to Studio Mac")
        XCTAssertTrue(ConnectionSheetStatus.needsPairing.offersPairAgain)
        XCTAssertFalse(ConnectionSheetStatus.connected.offersPairAgain)
    }

    func testOnlyTheArchiveFolderIsSavedForWriting() {
        XCTAssertTrue(MacRoleFolders.bookmarkOptions(.source).contains(.securityScopeAllowOnlyReadAccess))
        XCTAssertFalse(MacRoleFolders.bookmarkOptions(.archive).contains(.securityScopeAllowOnlyReadAccess))
    }

    func testArchiveHintNamesTheFolderThatReceivesBackups() {
        let hint = DeviceCardText.archiveHint(directory: "/Volumes/Synthetic Photos")
        XCTAssertTrue(hint.contains("/Volumes/Synthetic Photos"), hint)
    }
}
