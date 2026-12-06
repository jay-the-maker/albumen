// SPDX-License-Identifier: Apache-2.0

import XCTest

@testable import AlbumenFolder

final class LibraryPathsTests: XCTestCase {
    private var root: URL!

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-paths-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    func testAFirstLaunchAsksUntilTheFolderIsRemembered() throws {
        let home = try directory("home")
        let library = try directory("reunion")
        try writePhoto(named: "contributor-a.txt", in: library)
        let before = try fingerprint(library)

        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .ask)
        XCTAssertFalse(FileManager.default.fileExists(atPath: LibraryPaths.file(in: home).path))

        let saved = try LibraryPaths.remember(library: library, dataDirectory: home)
        XCTAssertEqual(saved, LibraryPaths.canonicalPath(library))
        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .open(saved))
        XCTAssertEqual(try record(in: home).library, saved)
        XCTAssertNil(try record(in: home).dataDir)
        XCTAssertNil(try record(in: home).staging)
        XCTAssertFalse(try rawRecord(in: home).contains("version"))
        XCTAssertEqual(try fingerprint(library), before)
        XCTAssertFalse(FileManager.default.fileExists(atPath: library.appendingPathComponent("paths.json").path))
    }

    func testARelaunchAndAnUpdateOpenTheSameFolder() throws {
        let home = try directory("home")
        let library = try directory("reunion")
        let saved = try LibraryPaths.remember(library: library, dataDirectory: home)

        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .open(saved))
        let again = try LibraryPaths.remember(library: library, dataDirectory: home)
        XCTAssertEqual(again, saved)
        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .open(saved))
        XCTAssertFalse(try rawRecord(in: home).contains("version"))
    }

    func testSettingsReplacesTheFolderAndKeepsStaging() throws {
        let home = try directory("home")
        let first = try directory("reunion")
        let second = try directory("other")
        let staging = try directory("staging")
        try writePhoto(named: "contributor-a.txt", in: first)
        let before = try fingerprint(first)
        _ = try LibraryPaths.remember(library: first, dataDirectory: home)
        try writeRecord(
            library: LibraryPaths.canonicalPath(first),
            dataDir: nil,
            staging: LibraryPaths.canonicalPath(staging),
            in: home
        )

        let saved = try LibraryPaths.remember(library: second, dataDirectory: home)
        let kept = try record(in: home)
        XCTAssertEqual(saved, LibraryPaths.canonicalPath(second))
        XCTAssertEqual(kept.library, saved)
        XCTAssertEqual(kept.staging, LibraryPaths.canonicalPath(staging))
        XCTAssertNil(kept.dataDir)
        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .open(saved))
        XCTAssertEqual(try fingerprint(first), before)
        XCTAssertFalse(FileManager.default.fileExists(atPath: first.appendingPathComponent("paths.json").path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: second.appendingPathComponent("paths.json").path))
    }

    func testALegacyPathIsOpenedWithoutAskingAgain() throws {
        let home = try directory("home")
        let library = try directory("reunion")
        let path = LibraryPaths.canonicalPath(library)
        try Data((path + "\n").utf8).write(to: home.appendingPathComponent("library-path.txt"))

        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .open(path))
        XCTAssertEqual(LibraryPaths.legacyLibraryPath(dataDirectory: home), path)

        let saved = try LibraryPaths.remember(library: library, dataDirectory: home)
        XCTAssertEqual(saved, path)
        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .open(path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: home.appendingPathComponent("library-path.txt").path))
        XCTAssertFalse(try rawRecord(in: home).contains("version"))
    }

    func testPathsJsonWinsOverADifferentLegacyPath() throws {
        let home = try directory("home")
        let library = try directory("reunion")
        let other = try directory("other")
        let saved = try LibraryPaths.remember(library: library, dataDirectory: home)
        try Data((LibraryPaths.canonicalPath(other) + "\n").utf8)
            .write(to: home.appendingPathComponent("library-path.txt"))

        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .open(saved))
    }

    func testAMissingFolderIsNotAFirstLaunch() throws {
        let home = try directory("home")
        let library = try directory("reunion")
        let saved = try LibraryPaths.remember(library: library, dataDirectory: home)
        try FileManager.default.removeItem(at: library)

        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .missing(saved))
    }

    func testAnUnreadableRecordIsLeftInPlace() throws {
        let home = try directory("home")
        let library = try directory("reunion")
        let file = LibraryPaths.file(in: home)
        let original = Data("{".utf8)
        try original.write(to: file)

        XCTAssertEqual(
            LibraryPaths.launchStep(dataDirectory: home),
            .unreadable("paths.json is not a record.")
        )
        XCTAssertThrowsError(try LibraryPaths.remember(library: library, dataDirectory: home))
        XCTAssertEqual(try Data(contentsOf: file), original)
        XCTAssertFalse(FileManager.default.fileExists(atPath: library.appendingPathComponent("paths.json").path))
    }

    func testADataFolderInsideThePhotoFolderIsRefusedBeforeCreate() throws {
        let library = try directory("reunion")
        try writePhoto(named: "contributor-a.txt", in: library)
        let before = try fingerprint(library)
        let inside = library.appendingPathComponent("albumen-data", isDirectory: true)

        XCTAssertThrowsError(try LibraryPaths.remember(library: library, dataDirectory: inside)) { error in
            XCTAssertEqual(error as? AlbumenDataFolder.Failure, .insideLibrary)
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: inside.path))
        XCTAssertEqual(try fingerprint(library), before)
        XCTAssertFalse(FileManager.default.fileExists(atPath: library.appendingPathComponent("paths.json").path))
    }

    func testASymlinkDataFolderInsideThePhotoFolderIsRefused() throws {
        let library = try directory("reunion")
        let nested = try directory("reunion/nested")
        try writePhoto(named: "contributor-a.txt", in: library)
        let before = try fingerprint(library)
        let link = root.appendingPathComponent("link-inside", isDirectory: true)
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: nested)

        XCTAssertThrowsError(try LibraryPaths.remember(library: library, dataDirectory: link)) { error in
            XCTAssertEqual(error as? AlbumenDataFolder.Failure, .insideLibrary)
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: nested.appendingPathComponent("paths.json").path))
        XCTAssertEqual(try fingerprint(library), before)
    }

    func testASiblingNameIsNotInsideThePhotoFolder() throws {
        let library = try directory("photo")
        let home = try directory("photo-backup")
        try writePhoto(named: "contributor-a.txt", in: library)
        let before = try fingerprint(library)

        let saved = try LibraryPaths.remember(library: library, dataDirectory: home)
        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .open(saved))
        XCTAssertEqual(try fingerprint(library), before)
        XCTAssertFalse(AlbumenDataFolder.isInside(library: library, data: home))
    }

    func testRememberingTheParentOfTheDataFolderIsRefused() throws {
        let home = try directory("home")
        let library = try directory("reunion")
        try writePhoto(named: "contributor-a.txt", in: library)
        let before = try fingerprint(library)
        let saved = try LibraryPaths.remember(library: library, dataDirectory: home)

        XCTAssertThrowsError(try LibraryPaths.remember(library: root, dataDirectory: home)) { error in
            XCTAssertEqual(error as? AlbumenDataFolder.Failure, .insideLibrary)
        }
        XCTAssertEqual(LibraryPaths.launchStep(dataDirectory: home), .open(saved))
        XCTAssertEqual(try fingerprint(library), before)
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.appendingPathComponent("paths.json").path))
    }

    private func directory(_ name: String) throws -> URL {
        let url = root.appendingPathComponent(name, isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    private func writePhoto(named name: String, in directory: URL) throws {
        try Data("synthetic-reunion-a\n".utf8).write(to: directory.appendingPathComponent(name))
    }

    private func fingerprint(_ directory: URL) throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: directory.path).sorted().map { name in
            let url = directory.appendingPathComponent(name)
            var isDir: ObjCBool = false
            if FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue {
                return "dir \(name)"
            }
            let data = try Data(contentsOf: url)
            return "\(data.count) \(name)"
        }
    }

    private func rawRecord(in home: URL) throws -> String {
        try String(contentsOf: LibraryPaths.file(in: home), encoding: .utf8)
    }

    private func record(in home: URL) throws -> LibraryPaths.Record {
        guard case let .record(record) = LibraryPaths.load(dataDirectory: home) else {
            XCTFail("paths.json was not a record")
            return LibraryPaths.Record(library: nil, dataDir: nil, staging: nil)
        }
        return record
    }

    private func writeRecord(library: String, dataDir: String?, staging: String?, in home: URL) throws {
        var object: [String: Any] = ["library": library]
        object["data_dir"] = dataDir ?? NSNull()
        object["staging"] = staging ?? NSNull()
        let bytes = try JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted])
        try bytes.write(to: LibraryPaths.file(in: home), options: .atomic)
    }
}
