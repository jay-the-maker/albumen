// SPDX-License-Identifier: Apache-2.0

import Foundation

/// Albumen's own files. On a Mac this is Application Support. On iPhone it
/// is the app's sandbox. It is never a folder of photos.
enum AlbumenDataFolder {
    enum Failure: LocalizedError {
        case unavailable
        case unreadable
        case insideLibrary

        var errorDescription: String? {
            switch self {
            case .unavailable:
                return "Albumen could not open its data folder."
            case .unreadable:
                return "Albumen could not read that folder."
            case .insideLibrary:
                return "That folder contains Albumen's data folder. Choose the folder that holds the photos."
            }
        }
    }

    /// `~/Library/Application Support/albumen` on a Mac. `albumen-mcp` uses this
    /// same folder as `ALBUMEN_HOME`.
    static func root() throws -> URL {
        let base = try FileManager.default.url(
            for: .applicationSupportDirectory,
            in: .userDomainMask,
            appropriateFor: nil,
            create: true
        )
        let dir = base.appendingPathComponent("albumen", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    static func browserRoot() throws -> URL {
        let dir = try root().appendingPathComponent("browser", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    static func thumbs() throws -> URL {
        let dir = try browserRoot().appendingPathComponent("thumbs", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    /// True when `data` is `library` or a directory inside it.
    static func isInside(library: URL, data: URL) -> Bool {
        let lib = library.resolvingSymlinksInPath().standardizedFileURL.path
        let dat = data.resolvingSymlinksInPath().standardizedFileURL.path
        if lib == dat { return true }
        let prefix = lib.hasSuffix("/") ? lib : lib + "/"
        return dat.hasPrefix(prefix)
    }

    static func refuseInsideLibrary(_ library: URL) throws {
        let data = try browserRoot()
        if isInside(library: library, data: data) {
            throw Failure.insideLibrary
        }
    }
}

/// Remembers the folder the person chose. The record lives in the data folder.
enum LibraryBookmark {
    static func save(_ url: URL) throws {
        let root = try AlbumenDataFolder.browserRoot()
        #if os(macOS)
        let text = url.path + "\n"
        try text.write(
            to: root.appendingPathComponent("library-path.txt"),
            atomically: true,
            encoding: .utf8
        )
        #else
        let data = try url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
        try data.write(to: root.appendingPathComponent("library.bookmark"), options: .atomic)
        #endif
    }

    /// The saved folder, or nil when there is none. On iPhone this starts
    /// security-scoped access and the caller keeps the URL for the session.
    static func restore() -> URL? {
        guard let root = try? AlbumenDataFolder.browserRoot() else { return nil }
        #if os(macOS)
        let file = root.appendingPathComponent("library-path.txt")
        guard let text = try? String(contentsOf: file, encoding: .utf8) else { return nil }
        let path = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !path.isEmpty else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
        #else
        let file = root.appendingPathComponent("library.bookmark")
        guard let data = try? Data(contentsOf: file) else { return nil }
        var stale = false
        guard let url = try? URL(
            resolvingBookmarkData: data,
            options: [],
            relativeTo: nil,
            bookmarkDataIsStale: &stale
        ) else { return nil }
        _ = url.startAccessingSecurityScopedResource()
        return url
        #endif
    }
}
