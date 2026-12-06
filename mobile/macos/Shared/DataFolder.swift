// SPDX-License-Identifier: Apache-2.0

import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// Albumen's own files. `ALBUMEN_HOME` wins when it is set. Otherwise on a
/// Mac this is Application Support, and on iPhone it is the app's sandbox.
/// It is never a folder of photos.
enum AlbumenDataFolder {
    enum Failure: LocalizedError, Equatable {
        case unavailable
        case unreadable
        case insideLibrary
        case save(String)

        var errorDescription: String? {
            switch self {
            case .unavailable:
                return "Albumen could not open its data folder."
            case .unreadable:
                return "Albumen could not read that folder."
            case let .save(reason):
                return "Albumen could not save the library folder. \(reason)"
            case .insideLibrary:
                return "That folder contains Albumen's data folder. Choose the folder that holds the photos."
            }
        }
    }

    /// `ALBUMEN_HOME` when that variable is set and not empty. Otherwise
    /// `~/Library/Application Support/albumen` on a Mac, or the app sandbox
    /// on iPhone. The bundled `albumen-mcp` is given this same folder.
    static func root() throws -> URL {
        let dir = try resolvedDataURL()
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    /// The data folder path. This does not create a directory, so a refusal
    /// can happen before Albumen writes anything.
    static func resolvedDataURL() throws -> URL {
        if let override = explicitHome(ProcessInfo.processInfo.environment) {
            return override
        }
        let base = try FileManager.default.url(
            for: .applicationSupportDirectory,
            in: .userDomainMask,
            appropriateFor: nil,
            create: false
        )
        return base.appendingPathComponent("albumen", isDirectory: true)
    }

    /// The data folder an explicit `ALBUMEN_HOME` names, or `fallback` when
    /// the variable is missing or blank. This does not create a directory.
    static func resolvedRoot(environment: [String: String], fallback: URL) -> URL {
        explicitHome(environment) ?? fallback
    }

    private static func explicitHome(_ environment: [String: String]) -> URL? {
        guard let raw = environment["ALBUMEN_HOME"] else { return nil }
        let home = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !home.isEmpty else { return nil }
        return URL(fileURLWithPath: home, isDirectory: true)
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
        let lib = stripTrailingSlash(library.resolvingSymlinksInPath().standardizedFileURL.path)
        let dat = stripTrailingSlash(data.resolvingSymlinksInPath().standardizedFileURL.path)
        if lib.isEmpty || dat.isEmpty { return false }
        if lib == dat { return true }
        return dat.hasPrefix(lib + "/")
    }

    static func refuseInsideLibrary(_ library: URL) throws {
        let data = try resolvedDataURL()
        if isInside(library: library, data: data)
            || isInside(library: library, data: data.appendingPathComponent("paths.json"))
        {
            throw Failure.insideLibrary
        }
    }

    private static func stripTrailingSlash(_ path: String) -> String {
        guard path.count > 1, path.hasSuffix("/") else { return path }
        return String(path.dropLast())
    }
}

/// The photo folder remembered in the data folder.
///
/// The record is `paths.json`, the same file the library core reads and
/// writes. It stores `library`, `data_dir`, and `staging`, and it has no
/// version, so an update opens the same folder. A data folder inside the
/// photo folder is refused before any directory is created.
enum LibraryPaths {
    struct Record: Equatable {
        var library: String?
        var dataDir: String?
        var staging: String?
    }

    enum Load: Equatable {
        case missing
        case record(Record)
        case unreadable(String)
    }

    /// What the first window does with the saved record.
    enum Step: Equatable {
        /// Nothing is saved yet. Ask once.
        case ask
        /// Open this folder. A relaunch and an update take this step.
        case open(String)
        /// A folder was saved, and that directory is not there now.
        case missing(String)
        /// The record is there and could not be read. Leave it in place.
        case unreadable(String)
    }

    static func file(in dataDirectory: URL) -> URL {
        dataDirectory.appendingPathComponent("paths.json")
    }

    static func load(dataDirectory: URL) -> Load {
        let file = file(in: dataDirectory)
        guard FileManager.default.fileExists(atPath: file.path) else { return .missing }
        guard let data = try? Data(contentsOf: file) else {
            return .unreadable("Albumen could not read paths.json.")
        }
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return .unreadable("paths.json is not a record.")
        }
        return .record(
            Record(
                library: stringField(object, "library"),
                dataDir: stringField(object, "data_dir"),
                staging: stringField(object, "staging")
            )
        )
    }

    /// Ask only when no folder is saved. A saved path that is missing, and a
    /// record that cannot be read, are not a first launch.
    static func launchStep(dataDirectory: URL) -> Step {
        switch load(dataDirectory: dataDirectory) {
        case let .unreadable(reason):
            return .unreadable(reason)
        case .missing:
            return step(saved: legacyLibraryPath(dataDirectory: dataDirectory))
        case let .record(record):
            if let library = record.library {
                return step(saved: library)
            }
            return step(saved: legacyLibraryPath(dataDirectory: dataDirectory))
        }
    }

    /// Remember `library` in `dataDirectory/paths.json`.
    ///
    /// Creates `dataDirectory` only after the photo folder is known to be
    /// outside it. Keeps `data_dir` and `staging`. Writes no version field.
    static func remember(library: URL, dataDirectory: URL) throws -> String {
        if library.path.isEmpty {
            throw AlbumenDataFolder.Failure.unreadable
        }
        guard isDirectory(library.path) else {
            throw AlbumenDataFolder.Failure.save("That folder is not a directory.")
        }
        let libraryPath = canonicalPath(library)
        let dataURL = URL(fileURLWithPath: canonicalPath(dataDirectory), isDirectory: true)
        let libraryURL = URL(fileURLWithPath: libraryPath, isDirectory: true)
        if AlbumenDataFolder.isInside(library: libraryURL, data: dataURL)
            || AlbumenDataFolder.isInside(library: libraryURL, data: file(in: dataURL))
        {
            throw AlbumenDataFolder.Failure.insideLibrary
        }
        let record: Record
        switch load(dataDirectory: dataURL) {
        case .missing:
            record = Record(library: libraryPath, dataDir: nil, staging: nil)
        case var .record(existing):
            existing.library = libraryPath
            record = existing
        case let .unreadable(reason):
            throw AlbumenDataFolder.Failure.save(reason)
        }
        try write(record, dataDirectory: dataURL)
        return libraryPath
    }

    /// An older Mac build stored one path in `library-path.txt`. `paths.json`
    /// wins when it names a folder. The text file is left in place; the scan
    /// still writes it.
    static func legacyLibraryPath(dataDirectory: URL) -> String? {
        let files = [
            dataDirectory.appendingPathComponent("library-path.txt"),
            dataDirectory.appendingPathComponent("browser", isDirectory: true)
                .appendingPathComponent("library-path.txt"),
        ]
        for file in files {
            guard let text = try? String(contentsOf: file, encoding: .utf8) else { continue }
            let path = text.trimmingCharacters(in: .whitespacesAndNewlines)
            if !path.isEmpty { return path }
        }
        return nil
    }

    static func canonicalPath(_ url: URL) -> String {
        let path = url.standardizedFileURL.resolvingSymlinksInPath().standardizedFileURL.path
        guard path.count > 1, path.hasSuffix("/") else { return path }
        return String(path.dropLast())
    }

    private static func step(saved: String?) -> Step {
        guard let saved, !saved.isEmpty else { return .ask }
        if isDirectory(saved) { return .open(saved) }
        return .missing(saved)
    }

    private static func isDirectory(_ path: String) -> Bool {
        var isDir: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &isDir) && isDir.boolValue
    }

    private static func stringField(_ object: [String: Any], _ key: String) -> String? {
        guard let text = object[key] as? String else { return nil }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    private static func jsonValue(_ text: String?) -> Any {
        guard let text, !text.isEmpty else { return NSNull() }
        return text
    }

    private static func write(_ record: Record, dataDirectory: URL) throws {
        do {
            try FileManager.default.createDirectory(at: dataDirectory, withIntermediateDirectories: true)
            let object: [String: Any] = [
                "library": jsonValue(record.library),
                "data_dir": jsonValue(record.dataDir),
                "staging": jsonValue(record.staging),
            ]
            let bytes = try JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted])
            let dest = file(in: dataDirectory)
            let partial = dataDirectory.appendingPathComponent(
                "paths.json.partial-\(ProcessInfo.processInfo.processIdentifier)"
            )
            try bytes.write(to: partial, options: .atomic)
            try replaceAtomically(partial: partial, dest: dest)
        } catch let error as AlbumenDataFolder.Failure {
            throw error
        } catch {
            throw AlbumenDataFolder.Failure.save(error.localizedDescription)
        }
    }

    /// `rename` replaces an existing record in the same directory.
    private static func replaceAtomically(partial: URL, dest: URL) throws {
        var errorText: String?
        partial.withUnsafeFileSystemRepresentation { source in
            dest.withUnsafeFileSystemRepresentation { target in
                guard let source, let target else {
                    errorText = "Could not replace paths.json."
                    return
                }
                if rename(source, target) != 0 {
                    errorText = String(cString: strerror(errno))
                }
            }
        }
        if let errorText {
            try? FileManager.default.removeItem(at: partial)
            throw AlbumenDataFolder.Failure.save(errorText)
        }
    }
}

/// Remembers the folder the person chose. The record lives in the data folder.
enum LibraryBookmark {
    static func save(_ url: URL) throws {
        try AlbumenDataFolder.refuseInsideLibrary(url)
        #if os(iOS)
        let root = try AlbumenDataFolder.browserRoot()
        let data = try url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
        try data.write(to: root.appendingPathComponent("library.bookmark"), options: .atomic)
        #else
        let data = try AlbumenDataFolder.resolvedDataURL()
        _ = try LibraryPaths.remember(library: url, dataDirectory: data)
        #endif
    }

    /// The saved folder, or nil when there is none. On iPhone this starts
    /// security-scoped access and the caller keeps the URL for the session.
    static func restore() -> URL? {
        #if os(iOS)
        guard let root = try? AlbumenDataFolder.browserRoot() else { return nil }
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
        #else
        guard let data = try? AlbumenDataFolder.resolvedDataURL() else { return nil }
        guard case let .open(path) = LibraryPaths.launchStep(dataDirectory: data) else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
        #endif
    }
}

#if os(macOS)
enum ActivityLog {
    static func append(level: String, message: String) {
        guard let data = try? AlbumenDataFolder.root() else { return }
        let dir = data.appendingPathComponent("diagnostics", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let file = dir.appendingPathComponent("activity.jsonl")
        if let attrs = try? FileManager.default.attributesOfItem(atPath: file.path),
           let size = attrs[.size] as? UInt64,
           size > 256 * 1024 {
            let backup = dir.appendingPathComponent("activity.jsonl.1")
            if FileManager.default.fileExists(atPath: backup.path) {
                _ = try? FileManager.default.replaceItemAt(backup, withItemAt: file)
            } else {
                try? FileManager.default.moveItem(at: file, to: backup)
            }
        }
        let stamp = ISO8601DateFormatter().string(from: Date())
        let line = "{\"at\":\"\(stamp)\",\"level\":\"\(level)\",\"job\":\"mcp\",\"message\":\"\(message)\"}\n"
        guard let bytes = line.data(using: .utf8) else { return }
        if FileManager.default.fileExists(atPath: file.path),
           let handle = try? FileHandle(forWritingTo: file) {
            defer { try? handle.close() }
            handle.seekToEndOfFile()
            try? handle.write(contentsOf: bytes)
            return
        }
        try? bytes.write(to: file)
    }
}
#endif
