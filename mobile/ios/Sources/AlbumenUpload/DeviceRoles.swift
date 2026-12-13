// SPDX-License-Identifier: Apache-2.0

import Foundation

/// What one device is allowed to do. The three choices combine.
public struct DeviceRoles: Codable, Equatable, Sendable {
    public var archive: Bool
    public var source: Bool
    public var viewer: Bool

    public init(archive: Bool, source: Bool, viewer: Bool) {
        self.archive = archive
        self.source = source
        self.viewer = viewer
    }

    /// A Mac that already keeps a library.
    public static let macLibrary = DeviceRoles(archive: true, source: false, viewer: true)

    /// An iPhone that has just paired.
    public static let pairedPhone = DeviceRoles(archive: false, source: true, viewer: true)

    public static let archiveTitle = "Archive location"
    public static let archiveDetail = "Receives and preserves original-quality photos and videos"
    public static let sourceTitle = "Source"
    public static let sourceDetail = "Sends new photos and videos to your archive"
    public static let viewerTitle = "Viewer"
    public static let viewerDetail = "Browses your library with thumbnails and sidecars"
}

public enum RoleGate {
    public static func acceptsOriginals(host: DeviceRoles, caller: DeviceRoles) -> Bool {
        host.archive && caller.source
    }

    public static func canBrowse(_ caller: DeviceRoles) -> Bool {
        caller.viewer
    }

    /// A line for the backup section, or nil when this device is not sending.
    public static func backupStatus(
        source: DeviceRoles,
        archive: DeviceRoles,
        archiveName: String,
        archiveDirectory: String?,
        backedUp: Bool
    ) -> String? {
        guard source.source, archive.archive else { return nil }
        let name = archiveName.isEmpty ? "your archive" : archiveName
        let directory = archiveDirectory?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if directory.isEmpty {
            return "Choose an archive directory on \(name) to start backing up"
        }
        if backedUp {
            return "Backed up"
        }
        return "Ready to send new photos & videos to \(name)"
    }

    public static let viewerOff = "Viewer is off, so this device keeps the library on the devices that browse it."
}

public enum DeviceRoleStore {
    public static let fileName = "device-roles.json"

    public static func load(directory: URL, fallback: DeviceRoles) -> DeviceRoles {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let roles = try? JSONDecoder().decode(DeviceRoles.self, from: data)
        else { return fallback }
        return roles
    }

    public static func save(_ roles: DeviceRoles, directory: URL) throws {
        let data = try JSONEncoder().encode(roles)
        let file = directory.appendingPathComponent(fileName)
        let temporary = directory.appendingPathComponent(".\(fileName).\(UUID().uuidString).tmp")
        try data.write(to: temporary, options: .atomic)
        if FileManager.default.fileExists(atPath: file.path) {
            _ = try FileManager.default.replaceItemAt(file, withItemAt: temporary)
        } else {
            try FileManager.default.moveItem(at: temporary, to: file)
        }
    }
}

public enum DeviceCardText {
    public static func title(name: String) -> String {
        name
    }

    public static func archiveDirectoryLabel(_ directory: String?, library: String?) -> String {
        let value = directory?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if value.isEmpty {
            return "Not set"
        }
        if let library {
            let browsed = library.trimmingCharacters(in: .whitespacesAndNewlines)
            if !browsed.isEmpty && value == browsed {
                return "Not set"
            }
        }
        return value
    }
}

public enum DeviceModelName {
    public static func preferredName(reported: String, machine: String) -> String {
        let trimmed = reported.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty && !isGeneric(trimmed) {
            return trimmed
        }
        return readable(machine: machine) ?? (trimmed.isEmpty ? "iPhone" : trimmed)
    }

    public static func isGeneric(_ name: String) -> Bool {
        let lower = name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return lower == "iphone" || lower == "ipad"
    }

    public static func readable(machine: String) -> String? {
        switch machine {
        case "iPhone16,2":
            return "iPhone 15 Pro Max"
        case "iPhone17,1":
            return "iPhone 16 Pro"
        case "iPhone17,2":
            return "iPhone 16 Pro Max"
        default:
            return nil
        }
    }
}

public enum ClientIdentity {
    public static let defaultsKey = "albumen.client_id"

    public static func id(defaults: UserDefaults = .standard) -> String {
        if let existing = defaults.string(forKey: defaultsKey)?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !existing.isEmpty {
            return existing
        }
        let created = UUID().uuidString.lowercased()
        defaults.set(created, forKey: defaultsKey)
        return created
    }
}
