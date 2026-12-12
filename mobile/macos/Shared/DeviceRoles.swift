// SPDX-License-Identifier: Apache-2.0

import Foundation

/// What one device is allowed to do. The three choices combine.
struct DeviceRoles: Codable, Equatable, Sendable {
    var archive: Bool
    var source: Bool
    var viewer: Bool

    /// A Mac that already keeps a library.
    static let macLibrary = DeviceRoles(archive: true, source: false, viewer: true)

    /// An iPhone that has just paired.
    static let pairedPhone = DeviceRoles(archive: false, source: true, viewer: true)

    static let archiveTitle = "Archive location"
    static let archiveDetail = "Receives and preserves original-quality photos and videos"
    static let sourceTitle = "Source"
    static let sourceDetail = "Sends new photos and videos to your archive"
    static let viewerTitle = "Viewer"
    static let viewerDetail = "Browses your library with thumbnails and sidecars"

    var object: [String: Bool] {
        ["archive": archive, "source": source, "viewer": viewer]
    }
}

enum RoleGate {
    static func acceptsOriginals(host: DeviceRoles, caller: DeviceRoles) -> Bool {
        host.archive && caller.source
    }

    static func canBrowse(_ caller: DeviceRoles) -> Bool {
        caller.viewer
    }

    /// A line for the backup section, or nil when this device is not sending.
    static func backupStatus(
        source: DeviceRoles,
        archive: DeviceRoles,
        archiveName: String,
        backedUp: Bool
    ) -> String? {
        guard source.source, archive.archive else { return nil }
        if backedUp {
            return "Backed up"
        }
        let name = archiveName.isEmpty ? "your archive" : archiveName
        return "Ready to send new photos & videos to \(name)"
    }

    static let viewerOff = "Viewer is off, so this device keeps the library on the devices that browse it."
}

enum DeviceRoleStore {
    static let fileName = "device-roles.json"

    static func load(directory: URL, fallback: DeviceRoles) -> DeviceRoles {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let roles = try? JSONDecoder().decode(DeviceRoles.self, from: data)
        else { return fallback }
        return roles
    }

    static func save(_ roles: DeviceRoles, directory: URL) throws {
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

struct DeviceDirectory: Equatable {
    var hostName: String
    var host: DeviceRoles
    var phoneID: String
    var phoneName: String
    var phone: DeviceRoles

    static func parse(_ data: Data) -> DeviceDirectory? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let host = object["device"] as? [String: Any]
        else { return nil }
        let hostRoles = roles(host["roles"]) ?? .macLibrary
        let name = (host["name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "This Mac"
        var phoneID = ""
        var phoneName = "iPhone"
        var phone = DeviceRoles.pairedPhone
        if let rows = object["devices"] as? [Any],
           let first = rows.first as? [String: Any] {
            phoneID = first["device_id"] as? String ?? ""
            phoneName = (first["name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "iPhone"
            phone = roles(first["roles"]) ?? .pairedPhone
        }
        return DeviceDirectory(
            hostName: name,
            host: hostRoles,
            phoneID: phoneID,
            phoneName: phoneName,
            phone: phone
        )
    }

    private static func roles(_ value: Any?) -> DeviceRoles? {
        guard let object = value as? [String: Any] else { return nil }
        func flag(_ key: String, _ fallback: Bool) -> Bool {
            if let value = object[key] as? Bool { return value }
            if let value = object[key] as? NSNumber { return value.boolValue }
            return fallback
        }
        return DeviceRoles(
            archive: flag("archive", false),
            source: flag("source", false),
            viewer: flag("viewer", true)
        )
    }
}
