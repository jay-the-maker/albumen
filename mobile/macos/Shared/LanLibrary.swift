// SPDX-License-Identifier: Apache-2.0

import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// One-time pairing payload from the Mac. The link is `albumen://pair?v=1&n=...&t=...&u=...`.
struct PairingPayload: Equatable {
    var libraryName: String
    var token: String
    var urls: [String]

    func link() -> String {
        var text = "albumen://pair?v=1&n=\(Self.percentEncode(libraryName))&t=\(Self.percentEncode(token))"
        for url in urls {
            text += "&u=\(Self.percentEncode(url))"
        }
        return text
    }

    static func parse(_ raw: String) -> PairingPayload? {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        if text.hasPrefix("{") {
            return parseJSON(text)
        }
        guard let query = queryString(text) else { return nil }
        var name = ""
        var token = ""
        var urls: [String] = []
        for part in query.split(separator: "&") {
            let piece = String(part)
            let halves = piece.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
            let key = percentDecode(String(halves.first ?? ""))
            let value = halves.count > 1 ? percentDecode(String(halves[1])) : ""
            switch key {
            case "n", "name":
                name = value
            case "t", "token":
                token = value
            case "u", "url":
                if !value.isEmpty {
                    urls.append(value)
                }
            default:
                break
            }
        }
        guard !token.isEmpty, !urls.isEmpty else { return nil }
        if name.isEmpty {
            name = "Library"
        }
        return PairingPayload(libraryName: name, token: token, urls: urls)
    }

    static func percentEncode(_ text: String) -> String {
        var out = ""
        for byte in text.utf8 {
            if isUnreserved(byte), let scalar = UnicodeScalar(UInt32(byte)) {
                out.unicodeScalars.append(scalar)
            } else {
                out += String(format: "%%%02X", Int(byte))
            }
        }
        return out
    }

    private static func parseJSON(_ text: String) -> PairingPayload? {
        guard let data = text.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        let token = stringField(object, "token")
        guard !token.isEmpty else { return nil }
        var name = stringField(object, "name")
        if name.isEmpty {
            name = stringField(object, "library_name")
        }
        if name.isEmpty {
            name = "Library"
        }
        var urls: [String] = []
        if let list = object["urls"] as? [String] {
            urls.append(contentsOf: list.filter { !$0.isEmpty })
        } else if let list = object["urls"] as? [Any] {
            for item in list {
                if let url = item as? String, !url.isEmpty {
                    urls.append(url)
                }
            }
        }
        if let one = object["url"] as? String, !one.isEmpty {
            urls.append(one)
        }
        guard !urls.isEmpty else { return nil }
        return PairingPayload(libraryName: name, token: token, urls: urls)
    }

    private static func queryString(_ text: String) -> String? {
        let marker = "albumen://pair?"
        if text.hasPrefix(marker) {
            return String(text.dropFirst(marker.count))
        }
        if text.contains("t=") && (text.contains("u=") || text.contains("url=")) {
            if let index = text.firstIndex(of: "?") {
                return String(text[text.index(after: index)...])
            }
            return text
        }
        return nil
    }

    private static func percentDecode(_ text: String) -> String {
        var bytes: [UInt8] = []
        let raw = Array(text.utf8)
        var index = 0
        while index < raw.count {
            if raw[index] == UInt8(ascii: "%"), index + 2 < raw.count,
               let high = hex(raw[index + 1]), let low = hex(raw[index + 2])
            {
                bytes.append((high << 4) | low)
                index += 3
            } else {
                bytes.append(raw[index])
                index += 1
            }
        }
        return String(decoding: bytes, as: UTF8.self)
    }

    private static func isUnreserved(_ byte: UInt8) -> Bool {
        (byte >= UInt8(ascii: "A") && byte <= UInt8(ascii: "Z"))
            || (byte >= UInt8(ascii: "a") && byte <= UInt8(ascii: "z"))
            || (byte >= UInt8(ascii: "0") && byte <= UInt8(ascii: "9"))
            || byte == UInt8(ascii: "-")
            || byte == UInt8(ascii: ".")
            || byte == UInt8(ascii: "_")
            || byte == UInt8(ascii: "~")
    }

    private static func hex(_ byte: UInt8) -> UInt8? {
        switch byte {
        case UInt8(ascii: "0")...UInt8(ascii: "9"):
            return byte - UInt8(ascii: "0")
        case UInt8(ascii: "a")...UInt8(ascii: "f"):
            return byte - UInt8(ascii: "a") + 10
        case UInt8(ascii: "A")...UInt8(ascii: "F"):
            return byte - UInt8(ascii: "A") + 10
        default:
            return nil
        }
    }

    private static func stringField(_ object: [String: Any], _ key: String) -> String {
        object[key] as? String ?? ""
    }
}

/// The Mac this iPhone is paired with. The record lives in Albumen's data folder.
struct PairedMac: Equatable {
    var baseURL: String
    var libraryName: String
    var token: String
    var deviceID: String
    var hostID: String

    init(baseURL: String, libraryName: String, token: String, deviceID: String, hostID: String = "") {
        self.baseURL = baseURL
        self.libraryName = libraryName
        self.token = token
        self.deviceID = deviceID
        self.hostID = hostID
    }
}

/// A second, durable copy of the pairing. The file in the data folder can be lost when the app is
/// replaced or the phone is locked, so the iPhone also keeps the pairing in the Keychain and restores from it.
protocol PairingBackup {
    func read() -> Data?
    func write(_ data: Data)
    func clear()
}

#if os(iOS)
import Security

struct KeychainPairingBackup: PairingBackup {
    private let service = "photos.albumen.pairing"
    private let account = "paired-mac"

    private var query: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
    }

    func read() -> Data? {
        var q = query
        q[kSecReturnData as String] = true
        q[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        guard SecItemCopyMatching(q as CFDictionary, &item) == errSecSuccess else { return nil }
        return item as? Data
    }

    func write(_ data: Data) {
        let attributes: [String: Any] = [
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
        ]
        if SecItemUpdate(query as CFDictionary, attributes as CFDictionary) == errSecItemNotFound {
            var add = query
            add.merge(attributes) { _, new in new }
            SecItemAdd(add as CFDictionary, nil)
        }
    }

    func clear() {
        SecItemDelete(query as CFDictionary)
    }
}
#endif

enum PairingStore {
    static let fileName = "paired-mac.json"

    /// Where the durable copy lives. The iPhone uses the Keychain. Tests swap in their own.
    nonisolated(unsafe) static var backup: PairingBackup? = {
        #if os(iOS) && targetEnvironment(simulator)
        // Speed measurements use a separate data folder and leave the
        // simulator's existing pairing as it was.
        if !(ProcessInfo.processInfo.environment["ALBUMEN_SPEED_LOG"] ?? "").isEmpty {
            return nil
        }
        return KeychainPairingBackup()
        #elseif os(iOS)
        return KeychainPairingBackup()
        #else
        return nil
        #endif
    }()

    static func save(_ paired: PairedMac, directory: URL) throws {
        var object: [String: String] = [
            "base_url": paired.baseURL,
            "library_name": paired.libraryName,
            "token": paired.token,
            "device_id": paired.deviceID,
        ]
        if !paired.hostID.isEmpty {
            object["host_id"] = paired.hostID
        }
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        let file = directory.appendingPathComponent(fileName)
        backup?.write(data)
        #if os(iOS)
        try data.write(to: file, options: [.atomic, .completeFileProtection])
        #else
        try data.write(to: file, options: [.atomic])
        #endif
    }

    static func load(directory: URL) -> PairedMac? {
        let file = directory.appendingPathComponent(fileName)
        if let data = try? Data(contentsOf: file), let paired = decode(data) {
            return paired
        }
        guard let data = backup?.read(), let paired = decode(data) else { return nil }
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try? data.write(to: file, options: [.atomic])
        return paired
    }

    private static func decode(_ data: Data) -> PairedMac? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        let base = object["base_url"] as? String ?? ""
        let token = object["token"] as? String ?? ""
        let device = object["device_id"] as? String ?? ""
        guard !base.isEmpty, !token.isEmpty, !device.isEmpty else { return nil }
        let name = (object["library_name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "Library"
        let host = object["host_id"] as? String ?? ""
        return PairedMac(baseURL: base, libraryName: name, token: token, deviceID: device, hostID: host)
    }

    static func unpair(directory: URL) {
        backup?.clear()
        let file = directory.appendingPathComponent(fileName)
        if FileManager.default.fileExists(atPath: file.path) {
            try? FileManager.default.removeItem(at: file)
        }
    }
}

/// What the Mac wrote in `lan-server.json`. The admin token stays on this Mac.
struct LanServerStatus: Equatable {
    var port: Int
    var urls: [String]
    var adminToken: String
    var libraryName: String
    var status: String
    var pid: Int
    var deviceID: String

    init(
        port: Int,
        urls: [String],
        adminToken: String,
        libraryName: String,
        status: String,
        pid: Int,
        deviceID: String = ""
    ) {
        self.port = port
        self.urls = urls
        self.adminToken = adminToken
        self.libraryName = libraryName
        self.status = status
        self.pid = pid
        self.deviceID = deviceID
    }

    var loopbackBase: String { "http://127.0.0.1:\(port)" }

    static func current() -> LanServerStatus? {
        guard let root = try? AlbumenDataFolder.root(),
              let text = try? String(contentsOf: root.appendingPathComponent("lan-server.json"), encoding: .utf8)
        else { return nil }
        return parse(text)
    }

    static func parse(_ text: String) -> LanServerStatus? {
        guard let data = text.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let port = intField(object, "port"), port > 0,
              let admin = object["admin_token"] as? String, !admin.isEmpty
        else { return nil }
        var urls: [String] = []
        if let list = object["urls"] as? [Any] {
            for item in list {
                if let url = item as? String {
                    urls.append(url)
                }
            }
        }
        let name = (object["library_name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "Library"
        return LanServerStatus(
            port: port,
            urls: urls,
            adminToken: admin,
            libraryName: name,
            status: object["status"] as? String ?? "",
            pid: intField(object, "pid") ?? 0,
            deviceID: object["device_id"] as? String ?? ""
        )
    }

    private static func intField(_ object: [String: Any], _ key: String) -> Int? {
        if let number = object[key] as? Int { return number }
        if let number = object[key] as? NSNumber { return number.intValue }
        if let text = object[key] as? String { return Int(text) }
        return nil
    }
}

/// A phone the Mac has paired. The bearer token itself is not in this record.
struct KnownDevice: Equatable {
    var id: String
    var name: String
    var created: String
}

/// JSON from the Mac's local admin routes.
enum LanAdminDecoder {
    static func devices(from text: String) -> [KnownDevice] {
        guard let data = text.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["devices"] as? [Any]
        else { return [] }
        var devices: [KnownDevice] = []
        for row in rows {
            guard let object = row as? [String: Any] else { continue }
            let id = object["device_id"] as? String ?? ""
            guard !id.isEmpty else { continue }
            let created: String
            if let text = object["created"] as? String {
                created = text
            } else if let number = object["created"] as? NSNumber {
                created = number.stringValue
            } else {
                created = ""
            }
            devices.append(
                KnownDevice(
                    id: id,
                    name: (object["name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "iPhone",
                    created: created
                )
            )
        }
        return devices
    }

    static func minted(from text: String) -> (link: String, payload: PairingPayload, expiresIn: Int)? {
        guard let data = text.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        let token = object["token"] as? String ?? ""
        guard !token.isEmpty else { return nil }
        var urls: [String] = []
        if let list = object["urls"] as? [Any] {
            for item in list {
                if let url = item as? String, !url.isEmpty {
                    urls.append(url)
                }
            }
        }
        let name = (object["library_name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "Library"
        let payload = PairingPayload(libraryName: name, token: token, urls: urls)
        let link = (object["link"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? payload.link()
        let expires: Int
        if let number = object["expires_in"] as? Int {
            expires = number
        } else if let number = object["expires_in"] as? NSNumber {
            expires = number.intValue
        } else {
            expires = 600
        }
        return (link, payload, expires)
    }
}

/// Requests the iPhone sends to the Mac, and the Mac sends to itself.
enum RemoteLibraryRequest {
    static func catalog(base: String, token: String, timeout: TimeInterval = 8) -> URLRequest? {
        authorized(base: base, path: "/v1/catalog", token: token, timeout: timeout)
    }

    /// The first call to the Mac. A Mac that is not there is noticed in seconds.
    static let probeTimeout: TimeInterval = 3

    static func library(base: String, token: String) -> URLRequest? {
        authorized(base: base, path: "/v1/library", token: token, timeout: probeTimeout)
    }

    static func thumb(base: String, token: String, path: String) -> URLRequest? {
        authorized(base: base, path: "/v1/thumb", token: token, query: [("path", path)], timeout: 20)
    }

    static func media(base: String, token: String, path: String) -> URLRequest? {
        authorized(base: base, path: "/v1/media", token: token, query: [("path", path)], timeout: 60)
    }

    static func sidecars(base: String, token: String, path: String) -> URLRequest? {
        authorized(base: base, path: "/v1/sidecars", token: token, query: [("path", path)], timeout: 20)
    }

    /// With summary, the Mac leaves out each album's photo list and sends only
    /// its count, so a phone never downloads the whole index.
    static func people(base: String, token: String, summary: Bool = false) -> URLRequest? {
        authorized(
            base: base,
            path: "/v1/people",
            token: token,
            query: summary ? [("summary", "1")] : [],
            timeout: 30
        )
    }

    static func person(base: String, token: String, id: String) -> URLRequest? {
        authorized(base: base, path: "/v1/people", token: token, query: [("id", id)], timeout: 30)
    }

    static func faceThumb(base: String, token: String, id: String) -> URLRequest? {
        authorized(base: base, path: "/v1/people/thumb", token: token, query: [("id", id)], timeout: 15)
    }

    static func placeClusters(base: String, token: String, region: PlaceBounds, columns: Int = 8) -> URLRequest? {
        authorized(
            base: base,
            path: "/v1/places/clusters",
            token: token,
            query: boundsQuery(region) + [("columns", String(columns))],
            timeout: 15
        )
    }

    static func placePhotos(base: String, token: String, bounds: PlaceBounds, limit: Int = 20_000) -> URLRequest? {
        authorized(
            base: base,
            path: "/v1/places/photos",
            token: token,
            query: boundsQuery(bounds) + [("limit", String(limit))],
            timeout: 30
        )
    }

    private static func boundsQuery(_ box: PlaceBounds) -> [(String, String)] {
        [
            ("min_lat", String(box.minLat)),
            ("max_lat", String(box.maxLat)),
            ("min_lon", String(box.minLon)),
            ("max_lon", String(box.maxLon)),
        ]
    }

    static func updatePeople(base: String, token: String, body: [String: Any]) -> URLRequest? {
        guard let url = endpoint(base: base, path: "/v1/people") else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 20
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        return request
    }

    static func places(base: String, token: String) -> URLRequest? {
        authorized(base: base, path: "/v1/places", token: token, timeout: 30)
    }

    static func annotations(base: String, token: String) -> URLRequest? {
        authorized(base: base, path: "/v1/annotations", token: token, timeout: 20)
    }

    static func transcripts(base: String, token: String, query: String? = nil) -> URLRequest? {
        let params: [(String, String)] = {
            guard let query, !query.isEmpty else { return [] }
            return [("q", query)]
        }()
        return authorized(base: base, path: "/v1/transcripts", token: token, query: params, timeout: 20)
    }

    static func updateAnnotation(
        base: String,
        token: String,
        path: String,
        favorite: Bool?,
        rating: Int?,
        flagged: Bool? = nil
    ) -> URLRequest? {
        guard let url = endpoint(base: base, path: "/v1/annotations") else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 20
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        var body: [String: Any] = ["path": path]
        if let favorite {
            body["favorite"] = favorite
        }
        if let rating {
            body["rating"] = rating
        }
        if let flagged {
            body["flagged"] = flagged
        }
        request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        return request
    }

    static func events(base: String, token: String) -> URLRequest? {
        authorized(base: base, path: "/v1/events", token: token, timeout: 20)
    }

    static func albums(base: String, token: String) -> URLRequest? {
        authorized(base: base, path: "/v1/albums", token: token, timeout: 20)
    }

    static func smartAlbums(base: String, token: String) -> URLRequest? {
        authorized(base: base, path: "/v1/smart-albums", token: token, timeout: 20)
    }

    static func smartMatches(base: String, token: String, id: String) -> URLRequest? {
        authorized(
            base: base,
            path: "/v1/smart-albums/matches",
            token: token,
            query: [("id", id)],
            timeout: 60
        )
    }

    static func postJSON(base: String, token: String, path: String, body: [String: Any]) -> URLRequest? {
        guard let url = endpoint(base: base, path: path) else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 30
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        return request
    }

    static func pair(
        base: String,
        pairingToken: String,
        deviceName: String,
        roles: DeviceRoles? = nil,
        deviceType: String? = nil,
        clientID: String? = nil
    ) -> URLRequest? {
        guard let url = endpoint(base: base, path: "/v1/pair") else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 8
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        if roles != nil || deviceType != nil || clientID != nil {
            var body: [String: Any] = [
                "token": pairingToken,
                "device_name": deviceName,
            ]
            if let roles {
                body["roles"] = roles.object
            }
            if let deviceType {
                body["device_type"] = deviceType
            }
            if let clientID {
                body["client_id"] = clientID
            }
            request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        } else {
            let body: [String: String] = ["token": pairingToken, "device_name": deviceName]
            request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        }
        return request
    }

    static func devices(base: String, token: String) -> URLRequest? {
        authorized(base: base, path: "/v1/devices", token: token, timeout: 8)
    }

    static func updateRoles(base: String, token: String, deviceID: String, roles: DeviceRoles) -> URLRequest? {
        updateDevice(
            base: base,
            token: token,
            profile: DeviceProfile(
                id: deviceID,
                deviceName: "",
                deviceType: "",
                roles: roles,
                archiveDirectory: nil,
                sourceDirectory: nil,
                viewerLibrary: nil
            ),
            includeIdentity: false
        )
    }

    static func updateDevice(base: String, token: String, profile: DeviceProfile, includeIdentity: Bool = true, baseVersion: Int? = nil) -> URLRequest? {
        guard let url = endpoint(base: base, path: "/v1/devices/roles") else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 8
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        var body: [String: Any] = [
            "device_id": profile.id,
            "roles": profile.roles.object,
        ]
        if let baseVersion {
            body["base_version"] = baseVersion
        }
        if includeIdentity {
            body["device_name"] = profile.deviceName
            body["device_type"] = profile.deviceType
            body["archive_directory"] = profile.archiveDirectory ?? NSNull()
            body["source_directory"] = profile.sourceDirectory ?? NSNull()
        }
        request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        return request
    }

    static func removeDevice(base: String, token: String, deviceID: String) -> URLRequest? {
        guard let url = endpoint(base: base, path: "/v1/devices/remove") else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.timeoutInterval = 8
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.httpBody = try? JSONSerialization.data(withJSONObject: ["device_id": deviceID])
        return request
    }

    static func adminMint(base: String, adminToken: String) -> URLRequest? {
        admin(base: base, method: "POST", path: "/v1/admin/pairing", adminToken: adminToken, body: [:])
    }

    static func adminDevices(base: String, adminToken: String) -> URLRequest? {
        admin(base: base, method: "GET", path: "/v1/admin/devices", adminToken: adminToken, body: nil)
    }

    static func adminRevoke(base: String, adminToken: String, deviceID: String) -> URLRequest? {
        admin(
            base: base,
            method: "POST",
            path: "/v1/admin/revoke",
            adminToken: adminToken,
            body: ["device_id": deviceID]
        )
    }

    static func pairedMac(json data: Data, baseURL: String) -> PairedMac? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        let device = object["device_id"] as? String ?? ""
        let token = object["token"] as? String ?? ""
        guard !device.isEmpty, !token.isEmpty else { return nil }
        let name = (object["library_name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "Library"
        let host = object["host_id"] as? String ?? ""
        return PairedMac(baseURL: baseURL, libraryName: name, token: token, deviceID: device, hostID: host)
    }

    static func pairedEndpoints(json data: Data) -> [String] {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let list = object["endpoints"] as? [String]
        else { return [] }
        return list.filter { !$0.isEmpty }
    }

    static func endpoint(base: String, path: String, query: [(String, String)] = []) -> URL? {
        var root = base.trimmingCharacters(in: .whitespacesAndNewlines)
        while root.hasSuffix("/") {
            root.removeLast()
        }
        guard !root.isEmpty, path.hasPrefix("/") else { return nil }
        var text = root + path
        if !query.isEmpty {
            let encoded = query.map { key, value in
                "\(PairingPayload.percentEncode(key))=\(PairingPayload.percentEncode(value))"
            }.joined(separator: "&")
            text += "?" + encoded
        }
        return URL(string: text)
    }

    private static func authorized(
        base: String,
        path: String,
        token: String,
        query: [(String, String)] = [],
        timeout: TimeInterval
    ) -> URLRequest? {
        guard let url = endpoint(base: base, path: path, query: query) else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.timeoutInterval = timeout
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        return request
    }

    private static func admin(
        base: String,
        method: String,
        path: String,
        adminToken: String,
        body: [String: String]?
    ) -> URLRequest? {
        guard let url = endpoint(base: base, path: path) else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.timeoutInterval = 5
        request.setValue("Bearer \(adminToken)", forHTTPHeaderField: "Authorization")
        if let body {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        }
        return request
    }
}

/// What `GET /v1/library` says about the walk on the Mac.
struct RemoteLibraryInfo: Equatable {
    var photoCount: Int
    var scanning: Bool
    var seen: Int
    var catalogStatus: String
    var complete: Bool
    var hostID: String
    var endpoints: [String]

    init(
        photoCount: Int,
        scanning: Bool,
        seen: Int,
        catalogStatus: String,
        complete: Bool,
        hostID: String = "",
        endpoints: [String] = []
    ) {
        self.photoCount = photoCount
        self.scanning = scanning
        self.seen = seen
        self.catalogStatus = catalogStatus
        self.complete = complete
        self.hostID = hostID
        self.endpoints = endpoints
    }

    static func parse(_ data: Data) -> RemoteLibraryInfo? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        let count = intField(object["photo_count"]) ?? 0
        let seen = intField(object["seen"]) ?? count
        let scanning = object["scanning"] as? Bool ?? (object["catalog_status"] as? String == "scanning")
        let complete = object["complete"] as? Bool ?? !scanning
        let endpoints = (object["endpoints"] as? [String] ?? []).filter { !$0.isEmpty }
        return RemoteLibraryInfo(
            photoCount: count,
            scanning: scanning,
            seen: seen,
            catalogStatus: object["catalog_status"] as? String ?? "",
            complete: complete,
            hostID: object["host_id"] as? String ?? "",
            endpoints: endpoints
        )
    }

    private static func intField(_ value: Any?) -> Int? {
        if let number = value as? Int { return number }
        if let number = value as? NSNumber { return number.intValue }
        return nil
    }
}

/// The line under the grid while a paired Mac is open.
enum MacLibraryStatus {
    static func text(libraryName: String, photoCount: Int, scanning: Bool, seen: Int) -> String {
        if scanning {
            let count = max(photoCount, seen)
            return "Indexing on \(ConnectionCopy.host(LibraryHostName.paired()))… (\(count) photos so far)"
        }
        if photoCount == 0 {
            return "No photos in this library yet."
        }
        let noun = photoCount == 1 ? "photo" : "photos"
        return "\(photoCount) \(noun) on \(libraryName). Read only."
    }

    static func saved(libraryName: String, photoCount: Int) -> String {
        MacLibrarySavedStatus.text(libraryName: libraryName, photoCount: photoCount)
    }
}

/// Why a pairing POST did not return a device token.
enum PairingFailureNote {
    static func message(statusCode: Int?, networkDescription: String?) -> String {
        if let statusCode {
            if statusCode == 401 {
                return "That pairing code already expired or was used. On \(ConnectionCopy.host(LibraryHostName.paired())), open Pair iPhone and scan the new code."
            }
            return "Albumen couldn't pair (HTTP \(statusCode)). You can scan the code again."
        }
        let reach = "Couldn't reach \(ConnectionCopy.host(LibraryHostName.paired())) — make sure you're on the same Wi-Fi and Albumen is open on \(ConnectionCopy.host(LibraryHostName.paired()))"
        guard let networkDescription, !networkDescription.isEmpty else { return reach }
        return "\(reach). \(networkDescription)"
    }
}

/// Photos from the saved catalog the Mac serves. `fileURL` stays nil: the bytes
/// are read from the Mac, and the photo folder is not a path on this phone.
enum RemoteCatalog {
    static func photos(from jsonl: String) -> [LibraryPhoto] {
        var text = jsonl
        text.makeContiguousUTF8()
        return text.withUTF8 { photos(in: $0) }
    }

    /// Splits the catalog at line breaks into one slice per core and decodes
    /// the slices at the same time. Splitting walks bytes, never characters.
    private static func photos(in bytes: UnsafeBufferPointer<UInt8>) -> [LibraryPhoto] {
        let total = bytes.count
        guard total > 0, let base = bytes.baseAddress else { return [] }
        let slices = total < 256 * 1024 ? 1 : max(1, min(8, ProcessInfo.processInfo.activeProcessorCount))
        var bounds = [0]
        for index in 1..<max(slices, 1) {
            var at = max(total * index / slices, bounds[bounds.count - 1])
            if let hit = memchr(base + at, 10, total - at) {
                at = base.distance(to: hit.assumingMemoryBound(to: UInt8.self)) + 1
            } else {
                at = total
            }
            bounds.append(max(at, bounds[bounds.count - 1]))
        }
        bounds.append(total)
        var parts = [[LibraryPhoto]](repeating: [], count: slices)
        parts.withUnsafeMutableBufferPointer { out in
            let results = out
            DispatchQueue.concurrentPerform(iterations: slices) { slice in
                results[slice] = photos(inSlice: bytes, from: bounds[slice], to: bounds[slice + 1])
            }
        }
        var photos: [LibraryPhoto] = []
        photos.reserveCapacity(parts.reduce(0) { $0 + $1.count })
        for part in parts {
            photos.append(contentsOf: part)
        }
        return photos
    }

    private static func photos(inSlice bytes: UnsafeBufferPointer<UInt8>, from start: Int, to end: Int) -> [LibraryPhoto] {
        guard let base = bytes.baseAddress, start < end else { return [] }
        var dates = CatalogDates()
        var photos: [LibraryPhoto] = []
        var at = start
        while at < end {
            let length: Int
            if let hit = memchr(base + at, 10, end - at) {
                length = base.distance(to: hit.assumingMemoryBound(to: UInt8.self)) - at
            } else {
                length = end - at
            }
            if length > 0 {
                let line = String(decoding: UnsafeBufferPointer(start: base + at, count: length), as: UTF8.self)
                if let fields = CatalogFields.parse(line), !fields.path.isEmpty {
                    photos.append(photo(from: fields, dates: &dates))
                }
            }
            at += length + 1
        }
        return photos
    }

    /// One page from `GET /v1/photos`. Each row uses the catalog field parser.
    static func photoPage(from data: Data) -> [LibraryPhoto] {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["photos"] as? [Any]
        else { return [] }
        var dates = CatalogDates()
        var photos: [LibraryPhoto] = []
        for row in rows {
            guard JSONSerialization.isValidJSONObject(row),
                  let line = try? JSONSerialization.data(withJSONObject: row),
                  let text = String(data: line, encoding: .utf8),
                  let fields = CatalogFields.parse(text),
                  !fields.path.isEmpty
            else { continue }
            photos.append(photo(from: fields, dates: &dates))
        }
        return photos
    }

    static func mediaCounts(from data: Data) -> [String: Int] {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return [:]
        }
        var counts: [String: Int] = [:]
        for (key, value) in object {
            if let number = value as? Int {
                counts[key] = number
            } else if let number = value as? NSNumber {
                counts[key] = number.intValue
            }
        }
        return counts
    }

    static func originalStored(from data: Data) -> (status: String, sha256: String, storedPath: String, bytes: Int)? {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let status = object["status"] as? String,
              let sha = object["sha256"] as? String,
              let path = object["stored_path"] as? String
        else { return nil }
        let bytes = (object["bytes"] as? Int) ?? (object["bytes"] as? NSNumber)?.intValue ?? 0
        return (status, sha, path, bytes)
    }

    static func presentHashes(from data: Data) -> [String] {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["present"] as? [String]
        else { return [] }
        return rows.map { $0.lowercased() }
    }

    private static func photo(from fields: CatalogFields, dates: inout CatalogDates) -> LibraryPhoto {
        let name = fields.name.isEmpty ? lastComponent(fields.path) : fields.name
        let place = fields.placeName.isEmpty ? nil : fields.placeName
        let resolved = MediaKind.resolved(
            name: name,
            kind: fields.kind,
            types: fields.mediaTypes,
            width: fields.width,
            height: fields.height,
            fps: fields.fps
        )
        return LibraryPhoto(
            id: fields.path,
            name: name,
            date: dates.captureDate(day: fields.day, captured: fields.captured, timeKnown: fields.timeKnown),
            day: fields.day,
            fileURL: nil,
            assetLocalID: nil,
            timeKnown: CatalogDates.timeKnown(day: fields.day, captured: fields.captured, timeKnown: fields.timeKnown),
            latitude: fields.latitude,
            longitude: fields.longitude,
            placeName: place,
            kind: resolved.kind,
            mediaTypes: resolved.types,
            pixelWidth: fields.width,
            pixelHeight: fields.height
        )
    }

    /// The first line of a catalog snapshot. `complete: false` means the Mac
    /// is still walking the library.
    static func isScanning(_ jsonl: String) -> Bool {
        guard let newline = jsonl.firstIndex(of: "\n") ?? (jsonl.isEmpty ? nil : jsonl.endIndex) else {
            return false
        }
        let line = jsonl[..<newline]
        guard let fields = CatalogFields.parse(String(line)) else { return false }
        if fields.scanning { return true }
        if fields.complete == false { return true }
        return false
    }

    private static func lastComponent(_ path: String) -> String {
        guard let slash = path.lastIndex(of: "/") else { return path }
        return String(path[path.index(after: slash)...])
    }
}

#if canImport(CoreImage) && canImport(CoreGraphics)
import CoreImage
import CoreGraphics

/// The link drawn as the pairing QR code.
///
/// The full pairing link lists every address of the Mac, including many IPv6
/// addresses, which made a QR code of about 110 modules across. Shown at
/// 260 points that is near 2 points per module, too dense for a phone camera
/// to read off a monitor. The QR code instead carries the same
/// `albumen://pair?v=1` format with only the addresses a phone is most likely
/// to reach: one local IPv4 address, plus the Tailscale IPv4 address or the
/// .ts.net name for pairing away from home. The full link stays available to
/// copy and paste, and every app version reads both.
enum PairingScanLink {
    /// Largest QR code, in modules across, that a phone reads reliably off a screen.
    static let maxModules = 57

    static func make(token: String, urls: [String]) -> String {
        var link = "albumen://pair?v=1&t=\(PairingPayload.percentEncode(token))"
        for url in chosenURLs(urls) {
            link += "&u=\(PairingPayload.percentEncode(url))"
        }
        return link
    }

    static func chosenURLs(_ urls: [String]) -> [String] {
        let clean = urls.map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        func host(_ url: String) -> String {
            var rest = Substring(url)
            if let range = rest.range(of: "://") { rest = rest[range.upperBound...] }
            if rest.hasPrefix("[") {
                if let end = rest.firstIndex(of: "]") { return String(rest[rest.index(after: rest.startIndex)..<end]) }
            }
            if let colon = rest.lastIndex(of: ":"), !rest.contains("]") { rest = rest[..<colon] }
            return String(rest)
        }
        func ipv4(_ h: String) -> [Int]? {
            let parts = h.split(separator: ".", omittingEmptySubsequences: false)
            guard parts.count == 4 else { return nil }
            let nums = parts.compactMap { Int($0) }
            guard nums.count == 4, nums.allSatisfy({ $0 >= 0 && $0 <= 255 }) else { return nil }
            return nums
        }
        func isTailscale(_ n: [Int]) -> Bool { n[0] == 100 && n[1] >= 64 && n[1] <= 127 }
        func isPrivate(_ n: [Int]) -> Bool {
            n[0] == 10 || (n[0] == 172 && n[1] >= 16 && n[1] <= 31) || (n[0] == 192 && n[1] == 168)
        }
        func isLoopback(_ n: [Int]) -> Bool { n[0] == 127 }
        var lan: String?
        var other4: String?
        var tail: String?
        var tsName: String?
        var six: String?
        for url in clean {
            let h = host(url)
            if let n = ipv4(h) {
                if isLoopback(n) || (n[0] == 169 && n[1] == 254) { continue }
                if isTailscale(n) { if tail == nil { tail = url } }
                else if isPrivate(n) { if lan == nil { lan = url } }
                else if other4 == nil { other4 = url }
            } else if h.lowercased().hasSuffix(".ts.net") {
                if tsName == nil { tsName = url }
            } else if h.contains(":") {
                let lower = h.lowercased()
                if lower.hasPrefix("fe80") || lower.hasPrefix("fd7a:115c:a1e0") { continue }
                if six == nil { six = url }
            } else if !h.isEmpty, h != "localhost" {
                if other4 == nil { other4 = url }
            }
        }
        var chosen: [String] = []
        if let lan { chosen.append(lan) } else if let other4 { chosen.append(other4) } else if let six { chosen.append(six) }
        if let away = tail ?? tsName, !chosen.contains(away) { chosen.append(away) }
        if chosen.isEmpty, let first = clean.first { chosen.append(first) }
        return chosen
    }
}

/// A crisp QR code for the pairing link, with a white quiet zone.
enum QrCode {
    /// Modules across, not counting the quiet zone.
    static func moduleCount(_ text: String) -> Int? {
        guard let filter = CIFilter(name: "CIQRCodeGenerator") else { return nil }
        filter.setValue(Data(text.utf8), forKey: "inputMessage")
        filter.setValue("M", forKey: "inputCorrectionLevel")
        guard let output = filter.outputImage else { return nil }
        let width = Int(output.extent.integral.width)
        return width > 0 ? width : nil
    }

    static func image(_ text: String, pixelsPerModule: Int = 8) -> CGImage? {
        guard let filter = CIFilter(name: "CIQRCodeGenerator") else { return nil }
        filter.setValue(Data(text.utf8), forKey: "inputMessage")
        filter.setValue("M", forKey: "inputCorrectionLevel")
        guard let output = filter.outputImage else { return nil }
        let extent = output.extent.integral
        guard !extent.isInfinite, extent.width >= 1, extent.height >= 1 else { return nil }
        let context = CIContext(options: nil)
        guard let modules = context.createCGImage(output, from: extent) else { return nil }
        let scale = max(pixelsPerModule, 1)
        let quiet = 4 * scale
        let width = modules.width * scale + quiet * 2
        let height = modules.height * scale + quiet * 2
        guard let canvas = CGContext(
            data: nil,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else { return nil }
        canvas.interpolationQuality = .none
        canvas.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
        canvas.fill(CGRect(x: 0, y: 0, width: width, height: height))
        canvas.draw(
            modules,
            in: CGRect(x: quiet, y: quiet, width: modules.width * scale, height: modules.height * scale)
        )
        return canvas.makeImage()
    }
}
#endif
