// SPDX-License-Identifier: Apache-2.0

import Foundation
#if os(macOS)
import Darwin
#endif

/// Albumen's own files. `ALBUMEN_HOME` wins when it is set. Otherwise on a
/// Mac this is Application Support, and on iPhone it is the app's sandbox.
/// It is never a folder of photos.
enum AlbumenDataFolder {
    enum Failure: LocalizedError {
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
        if let override = explicitHome(ProcessInfo.processInfo.environment) {
            try FileManager.default.createDirectory(at: override, withIntermediateDirectories: true)
            return override
        }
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

    /// Previews the phone keeps in its cache directory, outside the photo folder.
    static func cachesDirectory() throws -> URL {
        let base = try FileManager.default.url(
            for: .cachesDirectory,
            in: .userDomainMask,
            appropriateFor: nil,
            create: true
        )
        let dir = base.appendingPathComponent("albumen-thumbs", isDirectory: true)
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
    #if os(macOS)
    /// True when this process runs inside the macOS App Sandbox.
    static var isSandboxed: Bool {
        ProcessInfo.processInfo.environment["APP_SANDBOX_CONTAINER_ID"] != nil
    }
    #endif

    static func save(_ url: URL) throws {
        if url.path.isEmpty {
            throw AlbumenDataFolder.Failure.unreadable
        }
        #if os(iOS)
        let root = try AlbumenDataFolder.browserRoot()
        let data = try url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
        try data.write(to: root.appendingPathComponent("library.bookmark"), options: .atomic)
        #else
        let root = try AlbumenDataFolder.root()
        if isSandboxed {
            // A sandboxed build (Mac App Store / TestFlight) keeps access to the
            // folder the person chose across launches with an app-scoped,
            // security-scoped bookmark. The entitlement grants read-only access.
            do {
                let data = try url.bookmarkData(
                    options: [.withSecurityScope, .securityScopeAllowOnlyReadAccess],
                    includingResourceValuesForKeys: nil,
                    relativeTo: nil
                )
                try data.write(to: root.appendingPathComponent("library.bookmark"), options: .atomic)
            } catch {
                throw AlbumenDataFolder.Failure.save(error.localizedDescription)
            }
        }
        let text = url.path + "\n"
        do {
            try text.write(
                to: root.appendingPathComponent("library-path.txt"),
                atomically: true,
                encoding: .utf8
            )
        } catch {
            throw AlbumenDataFolder.Failure.save(error.localizedDescription)
        }
        needsReselection = false
        #endif
    }

    #if os(macOS)
    static let reselectionMessage = "Albumen needs permission to read your saved library again. Choose the folder again."
    private(set) static var needsReselection = false

    static func markReselectionNeeded() {
        needsReselection = true
    }

    struct MacRestore {
        let url: URL?
        let needsReselection: Bool
    }

    /// A sandboxed app restores access only through a security-scoped bookmark.
    /// A saved path alone is a record, never a grant to read the folder.
    static func restoreMac(root: URL, legacyRoot: URL?, sandboxed: Bool) -> MacRestore {
        let preferred = root.appendingPathComponent("library-path.txt")
        let legacy = legacyRoot?.appendingPathComponent("library-path.txt")
        let file = FileManager.default.fileExists(atPath: preferred.path) ? preferred : (legacy ?? preferred)
        let savedText = (try? String(contentsOf: file, encoding: .utf8))?
            .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""

        if sandboxed {
            let bookmark = root.appendingPathComponent("library.bookmark")
            let hasBookmark = FileManager.default.fileExists(atPath: bookmark.path)
            if let data = try? Data(contentsOf: bookmark) {
                var stale = false
                if let url = try? URL(
                    resolvingBookmarkData: data,
                    options: [.withSecurityScope, .withoutUI],
                    relativeTo: nil,
                    bookmarkDataIsStale: &stale
                ) {
                    // Kept open for the life of the app so the bundled
                    // albumen-mcp, which inherits this sandbox, can read it.
                    let started = url.startAccessingSecurityScopedResource()
                    var usable = started && canReadDirectory(url)
                    if usable && stale {
                        do {
                            let fresh = try url.bookmarkData(
                                options: [.withSecurityScope, .securityScopeAllowOnlyReadAccess],
                                includingResourceValuesForKeys: nil,
                                relativeTo: nil
                            )
                            try fresh.write(to: bookmark, options: .atomic)
                        } catch {
                            // The existing bookmark still grants read access.
                            // Keep using it and try to renew it on a later launch.
                            ActivityLog.append(level: "warning", message: "could not renew the saved library bookmark")
                        }
                    }
                    if usable {
                        return MacRestore(url: url, needsReselection: false)
                    }
                    if started {
                        url.stopAccessingSecurityScopedResource()
                    }
                }
            }
            return MacRestore(url: nil, needsReselection: hasBookmark || !savedText.isEmpty)
        }

        guard !savedText.isEmpty else { return MacRestore(url: nil, needsReselection: false) }
        return MacRestore(url: URL(fileURLWithPath: savedText, isDirectory: true), needsReselection: false)
    }

    private static func canReadDirectory(_ url: URL) -> Bool {
        guard let directory = opendir(url.path) else { return false }
        closedir(directory)
        return true
    }
    #endif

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
        let root = (try? AlbumenDataFolder.root()) ?? (try? AlbumenDataFolder.browserRoot())
        guard let root else { return nil }
        let result = restoreMac(root: root, legacyRoot: try? AlbumenDataFolder.browserRoot(), sandboxed: isSandboxed)
        needsReselection = result.needsReselection
        return result.url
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

#if os(macOS)
import SQLite3

/// One-time import of previews and pairings from an earlier, unsandboxed
/// Albumen data folder into this app's own data folder.
///
/// The sandboxed Mac app keeps its data in its container, so it started new
/// previews instead of reusing the ones an earlier copy had already built.
/// The sandbox cannot read the earlier folder until the person chooses it, so
/// Settings offers "Bring in earlier previews…". The earlier folder is only
/// read. Files are APFS-cloned into the container when possible, and preview
/// index rows are merged, so previews already built here are kept.
enum PreviousDataImport {
    static let markerName = "previous-data-import.json"

    struct Summary: Equatable {
        var previewFiles = 0
        var previewRows = 0
        var pairedDevices = 0
    }

    struct Failure: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    static func alreadyImported(into data: URL) -> Bool {
        FileManager.default.fileExists(atPath: data.appendingPathComponent(markerName).path)
    }

    /// True when `folder` looks like an Albumen data folder with previews.
    static func looksLikeDataFolder(_ folder: URL) -> Bool {
        FileManager.default.fileExists(atPath: folder.appendingPathComponent("previews/grid.sqlite").path)
    }

    static func run(from source: URL, into data: URL) throws -> Summary {
        let fm = FileManager.default
        let src = source.resolvingSymlinksInPath().standardizedFileURL
        let dst = data.resolvingSymlinksInPath().standardizedFileURL
        guard src.path != dst.path else {
            throw Failure(message: "That is Albumen's current data folder. Choose the earlier Albumen folder, usually Library/Application Support/albumen in your home folder.")
        }
        guard looksLikeDataFolder(src) else {
            throw Failure(message: "That folder has no Albumen previews. Choose the earlier Albumen folder, usually Library/Application Support/albumen in your home folder.")
        }
        var summary = Summary()
        let sourcePreviews = src.appendingPathComponent("previews", isDirectory: true)
        let destPreviews = dst.appendingPathComponent("previews", isDirectory: true)
        try fm.createDirectory(at: destPreviews, withIntermediateDirectories: true)
        for sub in ["grid", "screen"] {
            let from = sourcePreviews.appendingPathComponent(sub, isDirectory: true)
            guard fm.fileExists(atPath: from.path) else { continue }
            summary.previewFiles += try cloneMissing(from: from, to: destPreviews.appendingPathComponent(sub, isDirectory: true))
        }
        let sourceDB = sourcePreviews.appendingPathComponent("grid.sqlite")
        let destDB = destPreviews.appendingPathComponent("grid.sqlite")
        if !fm.fileExists(atPath: destDB.path) {
            try cloneOrCopy(sourceDB, destDB)
        }
        summary.previewRows = try mergeGridIndex(from: sourceDB, into: destDB)

        let destPaired = dst.appendingPathComponent("paired-devices.json")
        let sourcePaired = src.appendingPathComponent("paired-devices.json")
        if fm.fileExists(atPath: sourcePaired.path), deviceCount(destPaired) == 0 {
            if fm.fileExists(atPath: destPaired.path) { try fm.removeItem(at: destPaired) }
            try fm.copyItem(at: sourcePaired, to: destPaired)
            summary.pairedDevices = deviceCount(destPaired)
            let sourceID = src.appendingPathComponent("device-id")
            let destID = dst.appendingPathComponent("device-id")
            if fm.fileExists(atPath: sourceID.path) {
                if fm.fileExists(atPath: destID.path) { try fm.removeItem(at: destID) }
                try fm.copyItem(at: sourceID, to: destID)
            }
        }
        let marker: [String: Any] = [
            "imported_at": ISO8601DateFormatter().string(from: Date()),
            "preview_files": summary.previewFiles,
            "preview_rows": summary.previewRows,
            "paired_devices": summary.pairedDevices,
        ]
        let bytes = try JSONSerialization.data(withJSONObject: marker, options: [.prettyPrinted, .sortedKeys])
        try bytes.write(to: dst.appendingPathComponent(markerName), options: .atomic)
        return summary
    }

    private static func deviceCount(_ file: URL) -> Int {
        guard let bytes = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: bytes) else { return 0 }
        if let list = object as? [Any] { return list.count }
        if let dict = object as? [String: Any], let list = dict["devices"] as? [Any] { return list.count }
        return 0
    }

    private static func cloneOrCopy(_ from: URL, _ to: URL) throws {
        if clonefile(from.path, to.path, 0) == 0 { return }
        try FileManager.default.copyItem(at: from, to: to)
    }

    /// Copies every regular file under `from` that `to` does not have yet.
    private static func cloneMissing(from: URL, to: URL) throws -> Int {
        let fm = FileManager.default
        try fm.createDirectory(at: to, withIntermediateDirectories: true)
        guard let walker = fm.enumerator(at: from, includingPropertiesForKeys: [.isRegularFileKey, .isDirectoryKey], options: []) else { return 0 }
        var copied = 0
        let base = from.standardizedFileURL.path
        for case let item as URL in walker {
            let values = try? item.resourceValues(forKeys: [.isRegularFileKey, .isDirectoryKey])
            let full = item.standardizedFileURL.path
            guard full.hasPrefix(base + "/") else { continue }
            let relative = String(full.dropFirst(base.count + 1))
            let target = to.appendingPathComponent(relative)
            if values?.isDirectory == true {
                try fm.createDirectory(at: target, withIntermediateDirectories: true)
            } else if values?.isRegularFile == true, !fm.fileExists(atPath: target.path) {
                try fm.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
                try cloneOrCopy(item, target)
                copied += 1
            }
        }
        return copied
    }

    private static func mergeGridIndex(from source: URL, into dest: URL) throws -> Int {
        var db: OpaquePointer?
        guard sqlite3_open_v2(dest.path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil) == SQLITE_OK, let db else {
            throw Failure(message: "Albumen could not open its preview index.")
        }
        defer { sqlite3_close(db) }
        sqlite3_busy_timeout(db, 10_000)
        func exec(_ sql: String) throws {
            var error: UnsafeMutablePointer<CChar>?
            if sqlite3_exec(db, sql, nil, nil, &error) != SQLITE_OK {
                let message = error.map { String(cString: $0) } ?? "unknown error"
                sqlite3_free(error)
                throw Failure(message: "Albumen could not merge the earlier preview index. \(message)")
            }
        }
        try exec("""
            CREATE TABLE IF NOT EXISTS grid (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                path TEXT NOT NULL UNIQUE,
                src_mtime INTEGER NOT NULL,
                hash TEXT NOT NULL,
                bytes INTEGER NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                built_short INTEGER NOT NULL DEFAULT 200);
            """)
        let encoded = source.path
            .replacingOccurrences(of: "%", with: "%25")
            .replacingOccurrences(of: "?", with: "%3F")
            .replacingOccurrences(of: "#", with: "%23")
        let uri = "file:" + encoded + "?mode=ro"
        var attach: OpaquePointer?
        guard sqlite3_prepare_v2(db, "ATTACH DATABASE ? AS earlier", -1, &attach, nil) == SQLITE_OK else {
            throw Failure(message: "Albumen could not read the earlier preview index.")
        }
        sqlite3_bind_text(attach, 1, uri, -1, unsafeBitCast(-1, to: sqlite3_destructor_type.self))
        let attached = sqlite3_step(attach) == SQLITE_DONE
        sqlite3_finalize(attach)
        guard attached else {
            throw Failure(message: "Albumen could not read the earlier preview index.")
        }
        defer { sqlite3_exec(db, "DETACH DATABASE earlier", nil, nil, nil) }
        let before = count(db)
        try exec("""
            INSERT OR IGNORE INTO main.grid (path, src_mtime, hash, bytes, width, height, built_short)
            SELECT path, src_mtime, hash, bytes, width, height, built_short FROM earlier.grid ORDER BY seq;
            """)
        return count(db) - before
    }

    private static func count(_ db: OpaquePointer) -> Int {
        var stmt: OpaquePointer?
        defer { sqlite3_finalize(stmt) }
        guard sqlite3_prepare_v2(db, "SELECT count(*) FROM main.grid", -1, &stmt, nil) == SQLITE_OK,
              sqlite3_step(stmt) == SQLITE_ROW else { return 0 }
        return Int(sqlite3_column_int64(stmt, 0))
    }
}
#endif
