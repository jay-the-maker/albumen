// SPDX-License-Identifier: Apache-2.0

import Foundation
#if os(iOS)
import Darwin
import UIKit
#endif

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
    /// The name is the archive computer, not a photo folder.
    static func backupStatus(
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

    static let viewerOff = "Viewer is off, so this device keeps the library on the devices that browse it."
}

enum DeviceRoleStore {
    static let fileName = "device-roles.json"

    static func load(directory: URL, fallback: DeviceRoles) -> DeviceRoles {
        loadProfile(directory: directory, fallback: fallback).roles
    }

    static func save(_ roles: DeviceRoles, directory: URL) throws {
        var profile = loadProfile(directory: directory, fallback: roles)
        profile.roles = roles
        try saveProfile(profile, directory: directory)
    }

    static func loadProfile(directory: URL, fallback: DeviceRoles) -> DeviceProfile {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else {
            return DeviceProfile(
                id: "this",
                deviceName: DeviceIdentity.machineName,
                deviceType: DeviceIdentity.machineType,
                roles: fallback,
                archiveDirectory: nil,
                sourceDirectory: nil,
                viewerLibrary: nil
            )
        }
        return DeviceProfile.parse(object, id: "this", fallbackType: DeviceIdentity.machineType, fallbackName: DeviceIdentity.machineName, fallbackRoles: fallback)
    }

    static func saveProfile(_ profile: DeviceProfile, directory: URL) throws {
        let object = profile.object()
        let data = try JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted, .sortedKeys])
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

struct DeviceProfile: Equatable, Identifiable {
    var id: String
    var deviceName: String
    var deviceType: String
    var roles: DeviceRoles
    var archiveDirectory: String?
    var sourceDirectory: String?
    var viewerLibrary: String?
    var isLocal: Bool = false
    /// Version of this device's record on the server, for stale-edit checks.
    var rolesVersion: Int = 0
    /// False when the server has no stored record for this device.
    var rolesKnown: Bool = true

    var headline: String {
        DeviceCardText.title(name: deviceName)
    }

    func object() -> [String: Any] {
        var body: [String: Any] = [
            "device_name": deviceName,
            "device_type": deviceType,
            "archive": roles.archive,
            "source": roles.source,
            "viewer": roles.viewer,
            "roles": roles.object,
        ]
        body["archive_directory"] = archiveDirectory ?? NSNull()
        body["source_directory"] = sourceDirectory ?? NSNull()
        return body
    }

    static func parse(
        _ object: [String: Any],
        id: String,
        fallbackType: String,
        fallbackName: String,
        fallbackRoles: DeviceRoles
    ) -> DeviceProfile {
        let nested = object["roles"] as? [String: Any]
        let roles = DeviceDirectory.roles(nested ?? object) ?? fallbackRoles
        let name = DeviceDirectory.text(object, "device_name")
            ?? DeviceDirectory.text(object, "name")
            ?? fallbackName
        let kind = DeviceIdentity.canonical(DeviceDirectory.text(object, "device_type") ?? "") ?? fallbackType
        return DeviceProfile(
            id: id,
            deviceName: name,
            deviceType: kind,
            roles: roles,
            archiveDirectory: DeviceDirectory.text(object, "archive_directory"),
            sourceDirectory: DeviceDirectory.text(object, "source_directory"),
            viewerLibrary: DeviceDirectory.text(object, "viewer_library")
        )
    }
}

struct DeviceDirectory: Equatable {
    var host: DeviceProfile
    var paired: [DeviceProfile]

    static func parse(_ data: Data) -> DeviceDirectory? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let host = object["device"] as? [String: Any]
        else { return nil }
        let hostID = text(host, "device_id").flatMap { $0 == "this" ? nil : $0 } ?? "this"
        var hostProfile = DeviceProfile.parse(
            host,
            id: hostID,
            fallbackType: "mac",
            fallbackName: "This Mac",
            fallbackRoles: .macLibrary
        )
        hostProfile.isLocal = true
        hostProfile.rolesVersion = (host["roles_version"] as? Int) ?? 0
        if let known = host["roles_known"] as? Bool { hostProfile.rolesKnown = known }
        var paired: [DeviceProfile] = []
        if let rows = object["devices"] as? [Any] {
            for row in rows {
                guard let item = row as? [String: Any] else { continue }
                let id = text(item, "device_id") ?? ""
                guard !id.isEmpty else { continue }
                var row = DeviceProfile.parse(
                        item,
                        id: id,
                        fallbackType: "iphone",
                        fallbackName: "iPhone",
                        fallbackRoles: .pairedPhone
                    )
                row.rolesVersion = (item["roles_version"] as? Int) ?? 0
                paired.append(row)
            }
        }
        return DeviceDirectory(host: hostProfile, paired: paired)
    }

    static func roles(_ value: Any?) -> DeviceRoles? {
        guard let object = value as? [String: Any] else { return nil }
        func flag(_ key: String, _ fallback: Bool) -> Bool {
            if let value = object[key] as? Bool { return value }
            if let value = object[key] as? NSNumber { return value.boolValue }
            return fallback
        }
        guard object["archive"] != nil || object["source"] != nil || object["viewer"] != nil else {
            return nil
        }
        return DeviceRoles(
            archive: flag("archive", false),
            source: flag("source", false),
            viewer: flag("viewer", true)
        )
    }

    static func text(_ object: [String: Any], _ key: String) -> String? {
        guard let value = object[key] as? String else { return nil }
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}

enum DeviceIdentity {
    static var machineName: String {
        #if os(iOS)
        return preferredName(reported: UIDevice.current.name, machine: hardwareMachine())
        #elseif os(macOS)
        if let name = Host.current().localizedName?.trimmingCharacters(in: .whitespacesAndNewlines),
           !name.isEmpty {
            return name
        }
        return ProcessInfo.processInfo.hostName
        #else
        return ProcessInfo.processInfo.hostName
        #endif
    }

    static var machineType: String {
        #if os(iOS)
        switch UIDevice.current.userInterfaceIdiom {
        case .pad:
            return "ipad"
        default:
            return "iphone"
        }
        #elseif os(macOS)
        return "mac"
        #else
        return "linux"
        #endif
    }

    static func canonical(_ text: String) -> String? {
        switch text.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "mac", "macos":
            return "mac"
        case "iphone":
            return "iphone"
        case "ipad":
            return "ipad"
        case "windows":
            return "windows"
        case "linux":
            return "linux"
        case "android":
            return "android"
        case "nas":
            return "nas"
        default:
            return nil
        }
    }

    static func preferredName(reported: String, machine: String) -> String {
        DeviceModelName.preferredName(reported: reported, machine: machine)
    }

    static func label(_ type: String) -> String {
        switch type {
        case "mac":
            return "Mac"
        case "iphone":
            return "iPhone"
        case "ipad":
            return "iPad"
        case "windows":
            return "Windows"
        case "linux":
            return "Linux"
        case "android":
            return "Android"
        case "nas":
            return "NAS"
        default:
            return "Device"
        }
    }

    #if os(iOS)
    private static func hardwareMachine() -> String {
        var system = utsname()
        uname(&system)
        return withUnsafePointer(to: &system.machine) {
            $0.withMemoryRebound(to: CChar.self, capacity: 1) {
                String(cString: $0)
            }
        }
    }
    #endif
}

enum DeviceFingerprint {
    /// `ID a1b2c3d4` from the first eight hex digits of a device id.
    static func shortID(_ raw: String) -> String {
        let hex = raw.lowercased().filter(\.isHexDigit)
        let body = if hex.isEmpty {
            String(raw.lowercased().filter { $0.isLetter || $0.isNumber })
        } else {
            hex
        }
        let prefix = String(body.prefix(8))
        guard !prefix.isEmpty else { return "" }
        return "ID \(prefix)"
    }
}

enum DeviceCardText {
    static func title(name: String) -> String {
        name
    }

    /// The archive folder a person chose. An empty value stays unset.
    static func archiveDirectoryLabel(_ directory: String?, library: String? = nil) -> String {
        _ = library
        return DirectoryChoice.normalize(directory ?? "") ?? "Not set"
    }
}

extension DeviceCardText {
    static func isHandheld(_ deviceType: String) -> Bool {
        let type = deviceType.lowercased()
        return type == "iphone" || type == "ipad"
    }

    /// What a Viewer row names. A phone or tablet browses the paired library, so it
    /// says whose library in plain words instead of showing that computer's folder path.
    static func viewerValue(library: String?, deviceType: String, hostName: String?) -> String {
        if isHandheld(deviceType) {
            let name = hostName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            return name.isEmpty ? "Browses the paired library" : "Browses \(name) library"
        }
        if let library, !library.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return library }
        return "Paired library"
    }

    /// The line under the archive directory. Once a directory is chosen it says so,
    /// instead of saying the library stays read-only until one is chosen.
    static func archiveHint(directory: String?, phoneArchive: Bool = false) -> String {
        if phoneArchive {
            return "Originals are saved in year and day folders, YYYY/YYYY-MM-DD, in Albumen's own folder on this device."
        }
        if DirectoryChoice.normalize(directory ?? "") == nil {
            return "Where copies sent by your devices are saved. This can be the photo folder itself. Leave this empty to only browse your photos."
        }
        let folder = DirectoryChoice.normalize(directory ?? "") ?? ""
        return "Backups from your devices are saved in \(folder), in year and day folders, YYYY/YYYY-MM-DD. Existing photos there are never changed."
    }

    /// The line under the Viewer row, matching whether this device keeps an archive.
    static func viewerHint(deviceType: String, archiveDirectory: String?, viewerLibrary: String?, hostName: String?) -> String {
        if isHandheld(deviceType) {
            let name = hostName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let who = name.isEmpty ? "the paired library" : "\(name) library"
            return "Browsing reads thumbnails and sidecars from \(who) and never changes it."
        }
        guard let archive = DirectoryChoice.normalize(archiveDirectory ?? "") else {
            return "This library is read only."
        }
        let viewed = DirectoryChoice.normalize(viewerLibrary ?? "")
        if viewed == nil || viewed == archive {
            return "Browsing never changes this library. Backups from your devices are saved here."
        }
        return "Browsing never changes this library. Backups from your devices are saved in the archive directory."
    }
}

enum DirectoryChoice {
    /// A folder path ready to store. Spaces stay. An empty choice stays unset.
    static func normalize(_ raw: String) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}

enum DeviceModelName {
    static func preferredName(reported: String, machine: String) -> String {
        let trimmed = reported.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty && !isGeneric(trimmed) {
            return trimmed
        }
        return readable(machine: machine) ?? (trimmed.isEmpty ? "iPhone" : trimmed)
    }

    static func isGeneric(_ name: String) -> Bool {
        let lower = name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return lower == "iphone" || lower == "ipad"
    }

    static func readable(machine: String) -> String? {
        switch machine {
        case "iPhone16,1":
            return "iPhone 15 Pro"
        case "iPhone16,2":
            return "iPhone 15 Pro Max"
        case "iPhone15,4":
            return "iPhone 15"
        case "iPhone15,5":
            return "iPhone 15 Plus"
        case "iPhone17,1":
            return "iPhone 16 Pro"
        case "iPhone17,2":
            return "iPhone 16 Pro Max"
        case "iPhone17,3":
            return "iPhone 16"
        case "iPhone17,4":
            return "iPhone 16 Plus"
        case "iPhone14,2":
            return "iPhone 13 Pro"
        case "iPhone14,3":
            return "iPhone 13 Pro Max"
        case "iPhone14,7":
            return "iPhone 14"
        case "iPhone14,8":
            return "iPhone 14 Plus"
        case "iPhone15,2":
            return "iPhone 14 Pro"
        case "iPhone15,3":
            return "iPhone 14 Pro Max"
        case "iPad14,3", "iPad14,4":
            return "iPad Pro"
        case "iPad13,18", "iPad13,19":
            return "iPad"
        default:
            return nil
        }
    }
}

enum ClientIdentity {
    static let defaultsKey = "albumen.client_id"

    static func id(defaults: UserDefaults = .standard) -> String {
        #if os(iOS)
        if let existing = ClientKeychain.load() {
            return existing
        }
        let seeded = UIDevice.current.identifierForVendor?.uuidString ?? UUID().uuidString
        let created = seeded.lowercased()
        ClientKeychain.save(created)
        return created
        #else
        if let existing = defaults.string(forKey: defaultsKey)?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !existing.isEmpty {
            return existing
        }
        let created = UUID().uuidString.lowercased()
        defaults.set(created, forKey: defaultsKey)
        return created
        #endif
    }

    static func seed(vendor: String?) -> String {
        let trimmed = vendor?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if trimmed.isEmpty {
            return UUID().uuidString.lowercased()
        }
        return trimmed.lowercased()
    }
}

#if os(iOS)
enum ClientKeychain {
    static let service = "photos.albumen.client-id"

    static func attributes(account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
    }

    static func load() -> String? {
        var query = attributes(account: "client")
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess,
              let data = item as? Data,
              let text = String(data: data, encoding: .utf8),
              !text.isEmpty
        else { return nil }
        return text
    }

    static func save(_ id: String) {
        let query = attributes(account: "client")
        SecItemDelete(query as CFDictionary)
        var add = query
        add[kSecValueData as String] = Data(id.utf8)
        SecItemAdd(add as CFDictionary, nil)
    }
}
#endif

/// The card a paired phone shows for itself. Its saved profile lives in
/// device-roles.json in Albumen's data folder, so it is there before any
/// network call and survives relaunches and updates.
enum PhoneDeviceCard {
    static let pendingFileName = "device-roles-pending.json"
    static let archiveFolderName = "archive"

    /// The phone's own profile: the saved one, with the real device id.
    static func ownProfile(directory: URL, deviceID: String) -> DeviceProfile {
        var profile = DeviceRoleStore.loadProfile(directory: directory, fallback: .pairedPhone)
        profile.id = deviceID
        profile.isLocal = true
        if profile.deviceType.isEmpty || profile.deviceType == "mac" {
            profile.deviceType = DeviceIdentity.machineType
        }
        if profile.deviceName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            profile.deviceName = DeviceIdentity.machineName
        }
        return profile
    }

    /// Merge the Mac's record of this phone. The roles saved on the phone win,
    /// because they are what the person last chose here.
    static func merge(local: DeviceProfile, remote: DeviceProfile?) -> DeviceProfile {
        var merged = local
        guard let remote else { return merged }
        if merged.deviceName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            merged.deviceName = remote.deviceName
        }
        if merged.sourceDirectory == nil { merged.sourceDirectory = remote.sourceDirectory }
        if !remote.id.isEmpty && remote.id != "this" { merged.id = remote.id }
        merged.isLocal = true
        return merged
    }

    /// The id shown under the name. The sentinel "this" is never shown.
    static func shownID(_ id: String) -> String {
        let trimmed = id.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty || trimmed == "this" { return "" }
        return DeviceFingerprint.shortID(trimmed)
    }

    /// Where a phone keeps archive copies: inside Albumen's own data folder.
    static func archiveFolder(in directory: URL) -> URL {
        directory.appendingPathComponent(archiveFolderName, isDirectory: true)
    }

    static func prepareArchive(in directory: URL) throws -> URL {
        let folder = archiveFolder(in: directory)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder
    }

    static func freeBytes(at url: URL) -> Int64? {
        let values = try? url.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
        if let important = values?.volumeAvailableCapacityForImportantUsage { return important }
        let attrs = try? FileManager.default.attributesOfFileSystem(forPath: url.path)
        return (attrs?[.systemFreeSize] as? NSNumber)?.int64Value
    }

    static func markPending(_ profile: DeviceProfile, directory: URL) throws {
        var body = profile.object()
        body["device_id"] = profile.id
        let data = try JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])
        try data.write(to: directory.appendingPathComponent(pendingFileName), options: .atomic)
    }

    static func pending(directory: URL) -> DeviceProfile? {
        let file = directory.appendingPathComponent(pendingFileName)
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        let id = (object["device_id"] as? String) ?? ""
        return DeviceProfile.parse(
            object,
            id: id,
            fallbackType: DeviceIdentity.machineType,
            fallbackName: DeviceIdentity.machineName,
            fallbackRoles: .pairedPhone
        )
    }

    static func clearPending(directory: URL) {
        let file = directory.appendingPathComponent(pendingFileName)
        if FileManager.default.fileExists(atPath: file.path) {
            try? FileManager.default.removeItem(at: file)
        }
    }
}

/// The paired Mac's last-known device entry, kept on the phone so the Mac's
/// card still shows when the Mac is not reachable.
enum PairedMacCache {
    static let fileName = "paired-mac-device.json"

    static func save(_ profile: DeviceProfile, directory: URL) throws {
        var body = profile.object()
        body["device_id"] = profile.id
        body["viewer_library"] = profile.viewerLibrary ?? NSNull()
        let data = try JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])
        try data.write(to: directory.appendingPathComponent(fileName), options: .atomic)
    }

    static func load(directory: URL) -> DeviceProfile? {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        let id = (object["device_id"] as? String) ?? ""
        var profile = DeviceProfile.parse(
            object,
            id: id,
            fallbackType: "mac",
            fallbackName: "Library computer",
            fallbackRoles: .macLibrary
        )
        profile.viewerLibrary = DeviceDirectory.text(object, "viewer_library") ?? profile.viewerLibrary
        profile.isLocal = false
        return profile
    }

    /// The Mac card to show while the Mac is away: the cached entry, or a
    /// card built from the pairing record when nothing is cached yet.
    static func offlineCard(directory: URL?, hostID: String, libraryName: String, deviceType: String = "mac") -> DeviceProfile {
        if let directory, var cached = load(directory: directory) {
            if cached.id.isEmpty { cached.id = hostID }
            return cached
        }
        let name = libraryName.trimmingCharacters(in: .whitespacesAndNewlines)
        return DeviceProfile(
            id: hostID,
            deviceName: name.isEmpty ? "Library computer" : name,
            deviceType: DeviceIdentity.canonical(deviceType) ?? "mac",
            roles: .macLibrary,
            archiveDirectory: nil,
            sourceDirectory: nil,
            viewerLibrary: nil,
            isLocal: false
        )
    }

    static let offlineNote = "Not reachable right now. Showing its last known roles."
    static let pairingNote = "Not reachable right now. Showing the roles it had when this iPhone paired."
}

/// While this Mac is the archive, its library server stays up: it starts with
/// the app and starts again if it stops on its own.
enum ArchiveServerPolicy {
    static func keepsServerRunning(roles: DeviceRoles) -> Bool {
        roles.archive
    }

    static func shouldRestart(roles: DeviceRoles, stoppedOnPurpose: Bool) -> Bool {
        !stoppedOnPurpose && roles.archive
    }

    /// Seconds to wait before starting the server again, growing with repeats.
    static func restartDelay(attempt: Int) -> Double {
        min(30, pow(2, Double(max(0, attempt - 1))))
    }
}


/// One explicit roles edit made while the server was away.
/// It keeps the target device's real id and the version it was based on.
struct PendingRoleEdit: Equatable {
    var targetID: String
    var baseVersion: Int
    var roles: DeviceRoles
    var deviceName: String
    var deviceType: String
}

enum PendingRoleEdits {
    static let fileName = "device-roles-pending.json"

    static func load(directory: URL) -> [PendingRoleEdit] {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let rows = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]]
        else { return [] }
        return rows.compactMap { row in
            guard let id = row["device_id"] as? String, !id.isEmpty, id != "this",
                  let rolesObject = row["roles"] as? [String: Any],
                  let roles = DeviceDirectory.roles(rolesObject)
            else { return nil }
            return PendingRoleEdit(
                targetID: id,
                baseVersion: (row["base_version"] as? Int) ?? 0,
                roles: roles,
                deviceName: (row["device_name"] as? String) ?? "",
                deviceType: (row["device_type"] as? String) ?? ""
            )
        }
    }

    static func save(_ edits: [PendingRoleEdit], directory: URL) throws {
        let file = directory.appendingPathComponent(fileName)
        if edits.isEmpty {
            if FileManager.default.fileExists(atPath: file.path) {
                try FileManager.default.removeItem(at: file)
            }
            return
        }
        let rows: [[String: Any]] = edits.map { edit in
            [
                "device_id": edit.targetID,
                "base_version": edit.baseVersion,
                "roles": edit.roles.object,
                "device_name": edit.deviceName,
                "device_type": edit.deviceType,
            ]
        }
        let data = try JSONSerialization.data(withJSONObject: rows, options: [.sortedKeys])
        try data.write(to: file, options: .atomic)
    }

    /// A newer edit to the same device replaces the older queued edit for it.
    static func enqueue(_ edit: PendingRoleEdit, directory: URL) throws {
        var edits = load(directory: directory).filter { $0.targetID != edit.targetID }
        edits.append(edit)
        try save(edits, directory: directory)
    }
}

/// The id a roles write may address. "this", empty and blank ids are refused.
enum DeviceRoleTarget {
    static func isReal(_ id: String) -> Bool {
        let trimmed = id.trimmingCharacters(in: .whitespacesAndNewlines)
        return !trimmed.isEmpty && trimmed != "this"
    }
}


/// The last record the server returned for this phone, so the phone's card
/// shows the same roles while the server is away.
enum PairedPhoneCache {
    static let fileName = "paired-phone-device.json"

    static func save(_ profile: DeviceProfile, directory: URL) throws {
        var body = profile.object()
        body["device_id"] = profile.id
        body["roles_version"] = profile.rolesVersion
        let data = try JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])
        try data.write(to: directory.appendingPathComponent(fileName), options: .atomic)
    }

    static func load(directory: URL) -> DeviceProfile? {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let id = object["device_id"] as? String, DeviceRoleTarget.isReal(id)
        else { return nil }
        var profile = DeviceProfile.parse(
            object,
            id: id,
            fallbackType: DeviceIdentity.machineType,
            fallbackName: DeviceIdentity.machineName,
            fallbackRoles: .pairedPhone
        )
        profile.rolesVersion = (object["roles_version"] as? Int) ?? 0
        profile.isLocal = true
        return profile
    }
}
