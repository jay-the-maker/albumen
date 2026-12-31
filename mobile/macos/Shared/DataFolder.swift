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
                    options: [.withSecurityScope],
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
                                options: [.withSecurityScope],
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
