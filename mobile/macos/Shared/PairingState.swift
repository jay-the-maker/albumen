// SPDX-License-Identifier: Apache-2.0

import Foundation
#if os(macOS)
import Darwin

/// Everything the Mac pairing sheet can show. Each state has one message and
/// one primary action.
enum PairingState: Equatable {
    case noLibrary
    case startingServer
    case ready(String)
    case noNetwork
    case serverFailed(String)

    enum Action: Equatable {
        case chooseFolder
        case close
        case retry
        case retryFolder
    }

    struct Input {
        var hasLibrary = false
        var selectedLibraryNeedsPermission = false
        var selectionFailure: String?
        var serverFailure: String?
        /// nil when the system could not list interfaces.
        var localNetworkAvailable: Bool? = true
        var code: ReadyCode?
    }

    struct ReadyCode: Equatable {
        var link: String
        var addresses: [String]
        /// The short link drawn as the QR code. The full `link` stays for copy and paste.
        var scanLink: String? = nil

        var qrText: String {
            if let scanLink, !scanLink.isEmpty { return scanLink }
            return link
        }
    }

    static func map(_ input: Input) -> PairingState {
        if let failure = input.selectionFailure {
            return .serverFailed(failure)
        }
        if !input.hasLibrary || input.selectedLibraryNeedsPermission {
            return .noLibrary
        }
        if let failure = input.serverFailure {
            return .serverFailed(failure)
        }
        let codeUsable = input.code.map { !$0.link.isEmpty && !$0.addresses.isEmpty } ?? false
        if input.localNetworkAvailable == false {
            // A VPN or another reachable address can still pair a phone.
            if codeUsable, let code = input.code {
                return .ready(code.qrText)
            }
            return .noNetwork
        }
        if codeUsable, let code = input.code {
            return .ready(code.qrText)
        }
        return .startingServer
    }

    var message: String {
        switch self {
        case .noLibrary:
            return "Choose the folder that holds your photos to show a pairing code."
        case .startingServer:
            return "Preparing the pairing code…"
        case .ready:
            return "Open Albumen on your iPhone and scan this code while both devices are on the same local network."
        case .noNetwork:
            return "This Mac is not connected to a local network. Connect it by Wi-Fi or Ethernet and the pairing code will appear."
        case let .serverFailed(reason):
            return "Albumen could not prepare pairing. \(reason)"
        }
    }

    var action: Action {
        switch self {
        case .noLibrary: return .chooseFolder
        case .startingServer, .ready: return .close
        case .noNetwork, .serverFailed: return .retry
        }
    }

    var actionTitle: String {
        switch self {
        case .noLibrary: return "Choose photo folder…"
        case .startingServer: return "Close"
        case .ready: return "Done"
        case .noNetwork, .serverFailed: return "Try again"
        }
    }

    static func serverExitReason(output: String, exitCode: Int32, signal: Bool = false) -> String {
        let lines = output
            .split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty && !$0.hasPrefix("albumen-mcp: library server on port ") }
        let detail = (lines.last ?? "").replacingOccurrences(
            of: #"^albumen-mcp:\s*"#,
            with: "",
            options: .regularExpression
        )
        let lower = detail.lowercased()
        if lower.contains("address already in use") || lower.contains("addrinuse")
            || lower.contains("os error 48") || lower.contains("os error 98")
            || lower.contains("os error 10048") {
            return "The network port is already in use by another process. \(detail)"
        }
        if !detail.isEmpty { return detail }
        if signal { return "The library server was stopped by signal \(exitCode)." }
        return "The library server stopped (exit code \(exitCode))."
    }
}

/// Wired and wireless interfaces both count as a local network.
enum PairingNetwork {
    struct Interface: Equatable {
        var name: String
        var address: String
        var up: Bool
    }

    static func isLocalInterface(_ name: String) -> Bool {
        // en*: Ethernet, Wi-Fi and USB adapters. bridge*: Thunderbolt Bridge.
        name.hasPrefix("en") || name.hasPrefix("bridge") || name.hasPrefix("eth")
            || name.hasPrefix("wlan")
    }

    static func usableAddress(_ address: String) -> Bool {
        let raw = address.split(separator: "%", maxSplits: 1).first.map(String.init) ?? address
        var v4 = in_addr()
        if inet_pton(AF_INET, raw, &v4) == 1 {
            let b = withUnsafeBytes(of: &v4) { Array($0) }
            if b[0] == 0 || b[0] == 127 || b[0] >= 224 { return false }
            if b[0] == 169 && b[1] == 254 { return false }
            return true
        }
        var v6 = in6_addr()
        if inet_pton(AF_INET6, raw, &v6) == 1 {
            let b = withUnsafeBytes(of: &v6) { Array($0) }
            if b.allSatisfy({ $0 == 0 }) { return false }
            if b.prefix(15).allSatisfy({ $0 == 0 }) && b[15] == 1 { return false }
            if b[0] == 0xff { return false }
            if b[0] == 0xfe && (b[1] & 0xc0) == 0x80 { return false }
            return true
        }
        return false
    }

    static func available(_ interfaces: [Interface]) -> Bool {
        interfaces.contains { $0.up && isLocalInterface($0.name) && usableAddress($0.address) }
    }

    /// Addresses a phone can reach, excluding this Mac's own loopback.
    static func reachable(_ urls: [String]) -> [String] {
        urls.filter { text in
            guard let components = URLComponents(string: text),
                  var host = components.host, !host.isEmpty
            else { return false }
            host = host.trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
            if host.lowercased() == "localhost" { return false }
            var v4 = in_addr()
            var v6 = in6_addr()
            if inet_pton(AF_INET, host, &v4) == 1 || inet_pton(AF_INET6, host, &v6) == 1 {
                return usableAddress(host)
            }
            return true
        }
    }

    static func interfaces() -> [Interface]? {
        var head: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&head) == 0 else { return nil }
        defer { freeifaddrs(head) }
        var result: [Interface] = []
        var cursor = head
        while let node = cursor {
            let item = node.pointee
            cursor = item.ifa_next
            guard let addr = item.ifa_addr else { continue }
            let family = Int32(addr.pointee.sa_family)
            guard family == AF_INET || family == AF_INET6 else { continue }
            var buffer = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            guard getnameinfo(addr, socklen_t(addr.pointee.sa_len), &buffer,
                              socklen_t(buffer.count), nil, 0, NI_NUMERICHOST) == 0
            else { continue }
            result.append(Interface(
                name: String(cString: item.ifa_name),
                address: String(cString: buffer),
                up: (item.ifa_flags & UInt32(IFF_UP)) != 0
            ))
        }
        return result
    }

    static func current() -> Bool? {
        if let override = ProcessInfo.processInfo.environment["ALBUMEN_LAN_ADVERTISE"],
           !override.trimmingCharacters(in: .whitespaces).isEmpty {
            return override.split(separator: ",").contains { usableAddress($0.trimmingCharacters(in: .whitespaces)) }
        }
        return interfaces().map(available)
    }
}

/// Bounded record of what one library server wrote to standard error.
final class ServerErrorLog: @unchecked Sendable {
    private let condition = NSCondition()
    private var data = Data()
    private var finished = false

    func read(from pipe: Pipe) {
        let handle = pipe.fileHandleForReading
        DispatchQueue.global(qos: .utility).async {
            while true {
                let chunk = handle.availableData
                if chunk.isEmpty { break }
                self.condition.lock()
                self.data.append(chunk)
                if self.data.count > 8192 {
                    self.data = Data(self.data.suffix(8192))
                }
                self.condition.unlock()
            }
            self.condition.lock()
            self.finished = true
            self.condition.broadcast()
            self.condition.unlock()
        }
    }

    /// Wait briefly for the last error line after the process exits.
    func finish(timeout: TimeInterval = 0.5) -> String {
        condition.lock()
        defer { condition.unlock() }
        let deadline = Date().addingTimeInterval(timeout)
        while !finished {
            if !condition.wait(until: deadline) { break }
        }
        return String(decoding: data, as: UTF8.self)
    }
}

/// Folders chosen on the Devices settings page. They are saved in Albumen's
/// data folder immediately, whether or not the library server is running.
final class MacRoleFolders {
    enum Kind: String, CaseIterable {
        case archive = "archive_directory"
        case source = "source_directory"

        var bookmarkFile: String {
            self == .archive ? "archive-folder.bookmark" : "source-folder.bookmark"
        }
    }

    struct Failure: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    static let shared = MacRoleFolders()
    private var scoped: [Kind: URL] = [:]

    private func withLock<T>(_ directory: URL, _ body: () throws -> T) throws -> T {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let fd = Darwin.open(directory.appendingPathComponent("device-roles.lock").path, O_RDWR | O_CREAT, 0o600)
        guard fd >= 0 else {
            throw Failure(message: "Albumen could not open its device settings. \(String(cString: strerror(errno)))")
        }
        defer { Darwin.close(fd) }
        while flock(fd, LOCK_EX) != 0 {
            if errno != EINTR {
                throw Failure(message: "Albumen could not lock its device settings. \(String(cString: strerror(errno)))")
            }
        }
        defer { _ = flock(fd, LOCK_UN) }
        return try body()
    }

    private func readProfile(_ directory: URL) throws -> DeviceProfile {
        let file = directory.appendingPathComponent(DeviceRoleStore.fileName)
        if FileManager.default.fileExists(atPath: file.path) {
            let data = try Data(contentsOf: file)
            guard (try? JSONSerialization.jsonObject(with: data)) is [String: Any] else {
                throw Failure(message: "Albumen could not read its saved device settings. Nothing was changed.")
            }
        }
        return DeviceRoleStore.loadProfile(directory: directory, fallback: .macLibrary)
    }

    private func bumpVersion(_ directory: URL) throws -> Int {
        let file = directory.appendingPathComponent("device-role-versions.json")
        var versions: [String: Any] = [:]
        if FileManager.default.fileExists(atPath: file.path) {
            let data = try Data(contentsOf: file)
            guard let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                throw Failure(message: "Albumen could not read its saved device settings. Nothing was changed.")
            }
            versions = object
        }
        guard let saved = try? String(contentsOf: directory.appendingPathComponent("device-id"), encoding: .utf8),
              let id = DirectoryChoice.normalize(saved)
        else { return 0 }
        let next = ((versions[id] as? NSNumber)?.intValue ?? 0) + 1
        versions[id] = next
        let data = try JSONSerialization.data(withJSONObject: versions, options: [.prettyPrinted, .sortedKeys])
        try data.write(to: file, options: .atomic)
        return next
    }

    /// True when both paths name the same folder, after resolving symbolic links.
    static func sameFolder(_ a: URL, _ b: URL) -> Bool {
        a.resolvingSymlinksInPath().standardizedFileURL.path == b.resolvingSymlinksInPath().standardizedFileURL.path
    }

    static func overlap(_ a: URL, _ b: URL) -> Bool {
        AlbumenDataFolder.isInside(library: a, data: b) || AlbumenDataFolder.isInside(library: b, data: a)
    }

    /// Save the chosen folder and, in the sandbox, the bookmark that lets
    /// Albumen reopen it after a relaunch. Returns the saved profile.
    @discardableResult
    func save(
        _ url: URL,
        kind: Kind,
        directory: URL,
        sandboxed: Bool,
        library: URL?
    ) throws -> DeviceProfile {
        guard let path = DirectoryChoice.normalize(url.path) else {
            throw AlbumenDataFolder.Failure.unreadable
        }
        let folder = URL(fileURLWithPath: path, isDirectory: true)
        if kind == .archive {
            if let library, Self.overlap(folder, library), !Self.sameFolder(folder, library) {
                throw Failure(message: "Choose the photo folder itself or a folder outside it for backups. A folder inside the photo folder cannot be the backup destination.")
            }
            if Self.overlap(folder, directory) {
                throw Failure(message: "Choose a backup folder outside Albumen's data folder.")
            }
        }
        let bookmark = sandboxed
            ? try url.bookmarkData(options: Self.bookmarkOptions(kind), includingResourceValuesForKeys: nil, relativeTo: nil)
            : nil
        let result: DeviceProfile = try withLock(directory) {
            var profile = try readProfile(directory)
            let previous = profile
            switch kind {
            case .archive: profile.archiveDirectory = path
            case .source: profile.sourceDirectory = path
            }
            let bookmarkURL = directory.appendingPathComponent(kind.bookmarkFile)
            let oldBookmark = try? Data(contentsOf: bookmarkURL)
            let versionFile = directory.appendingPathComponent("device-role-versions.json")
            let oldVersions = try? Data(contentsOf: versionFile)
            do {
                if let bookmark {
                    try bookmark.write(to: bookmarkURL, options: .atomic)
                } else if FileManager.default.fileExists(atPath: bookmarkURL.path) {
                    try FileManager.default.removeItem(at: bookmarkURL)
                }
                profile.rolesVersion = try bumpVersion(directory)
                try DeviceRoleStore.saveProfile(profile, directory: directory)
            } catch {
                Self.restore(oldBookmark, to: bookmarkURL)
                Self.restore(oldVersions, to: versionFile)
                _ = previous
                throw error
            }
            return profile
        }
        if sandboxed, url.startAccessingSecurityScopedResource() {
            let old = scoped[kind]
            scoped[kind] = url
            old?.stopAccessingSecurityScopedResource()
        }
        var saved = result
        saved.isLocal = true
        if let id = try? String(contentsOf: directory.appendingPathComponent("device-id"), encoding: .utf8),
           let normalized = DirectoryChoice.normalize(id) {
            saved.id = normalized
        }
        return saved
    }

    /// Only the Archive directory the person chose is opened for writing.
    /// A source folder is read, and archiving into it needs its own archive bookmark.
    static func bookmarkOptions(_ kind: Kind) -> URL.BookmarkCreationOptions {
        kind == .archive
            ? [.withSecurityScope]
            : [.withSecurityScope, .securityScopeAllowOnlyReadAccess]
    }

    /// Save the other local device settings while the library server is off.
    func saveOfflineProfile(_ edited: DeviceProfile, directory: URL) throws -> DeviceProfile {
        try withLock(directory) {
            var stored = try readProfile(directory)
            stored.roles = edited.roles
            stored.deviceName = edited.deviceName
            stored.deviceType = edited.deviceType
            stored.rolesVersion = try bumpVersion(directory)
            try DeviceRoleStore.saveProfile(stored, directory: directory)
            stored.id = edited.id
            stored.isLocal = true
            return stored
        }
    }

    /// Reopen saved access before the bundled library server starts, because
    /// the helper inherits access from this app.
    @discardableResult
    func restore(directory: URL, sandboxed: Bool) -> [Kind] {
        guard sandboxed else { return [] }
        let profile = DeviceRoleStore.loadProfile(directory: directory, fallback: .macLibrary)
        var missing: [Kind] = []
        for kind in Kind.allCases {
            let path = kind == .archive ? profile.archiveDirectory : profile.sourceDirectory
            guard let path, !path.isEmpty else { continue }
            if let active = scoped[kind], active.path == path { continue }
            let file = directory.appendingPathComponent(kind.bookmarkFile)
            var stale = false
            guard let data = try? Data(contentsOf: file),
                  let url = try? URL(resolvingBookmarkData: data, options: [.withSecurityScope, .withoutUI],
                                     relativeTo: nil, bookmarkDataIsStale: &stale),
                  url.startAccessingSecurityScopedResource()
            else {
                missing.append(kind)
                continue
            }
            scoped[kind]?.stopAccessingSecurityScopedResource()
            scoped[kind] = url
            if stale, let fresh = try? url.bookmarkData(options: Self.bookmarkOptions(kind),
                                                        includingResourceValuesForKeys: nil, relativeTo: nil) {
                try? fresh.write(to: file, options: .atomic)
            }
        }
        return missing
    }

    private static func restore(_ data: Data?, to url: URL) {
        if let data {
            try? data.write(to: url, options: .atomic)
        } else {
            try? FileManager.default.removeItem(at: url)
        }
    }
}
#endif
