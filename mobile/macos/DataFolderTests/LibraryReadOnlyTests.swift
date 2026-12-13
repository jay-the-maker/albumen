// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class LibraryReadOnlyTests: XCTestCase {
    func testPeopleIndexingLeavesASyntheticLibraryUnchanged() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-readonly-\(UUID().uuidString)", isDirectory: true)
        let library = directory.appendingPathComponent("library", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let note = library.appendingPathComponent("note.txt")
        try Data("synthetic note".utf8).write(to: note)
        let before = try tree(library)
        _ = PeoplePetsIndexer.detections(at: note, path: "note.txt")
        XCTAssertEqual(try tree(library), before)
    }

    private func tree(_ root: URL) throws -> [String] {
        let keys: Set<URLResourceKey> = [.fileSizeKey, .contentModificationDateKey, .isDirectoryKey]
        guard let enumerator = FileManager.default.enumerator(
            at: root,
            includingPropertiesForKeys: Array(keys)
        ) else { return [] }
        var rows: [String] = []
        for case let url as URL in enumerator {
            let values = try url.resourceValues(forKeys: keys)
            let rel = url.path.replacingOccurrences(of: root.path + "/", with: "")
            if values.isDirectory == true {
                let modified = values.contentModificationDate?.timeIntervalSince1970 ?? 0
                rows.append("dir \(rel) \(modified)")
                continue
            }
            let bytes = try Data(contentsOf: url)
            let size = values.fileSize ?? bytes.count
            let modified = values.contentModificationDate?.timeIntervalSince1970 ?? 0
            rows.append("file \(rel) \(size) \(modified) \(Sha256Hasher.hex(bytes))")
        }
        return rows.sorted()
    }
}
