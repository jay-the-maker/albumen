// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One import destination advertised by `GET /albumen/destinations`.
public struct ImportDestinationInfo: Codable, Equatable, Sendable {
    public let id: String
    public let label: String
    public let layout: String
    public let undatedFolder: String
    public let status: DestinationLiveStatus
    public let freeBytes: UInt64
    public let dedupAcrossNames: Bool

    public init(
        id: String,
        label: String,
        layout: String,
        undatedFolder: String,
        status: DestinationLiveStatus,
        freeBytes: UInt64,
        dedupAcrossNames: Bool
    ) {
        self.id = id
        self.label = label
        self.layout = layout
        self.undatedFolder = undatedFolder
        self.status = status
        self.freeBytes = freeBytes
        self.dedupAcrossNames = dedupAcrossNames
    }
}

public enum DestinationLiveStatus: String, Codable, Equatable, Sendable {
    case online
    case offline
    case volumeMismatch = "volume_mismatch"
    case readOnly = "read_only"
    case lowSpace = "low_space"

    public var badge: String {
        switch self {
        case .online: return "Online"
        case .offline: return "Offline"
        case .volumeMismatch: return "Different volume"
        case .readOnly: return "Read only"
        case .lowSpace: return "Low space"
        }
    }

    /// A sentence shown when an import must wait.
    public var refusal: String? {
        switch self {
        case .online:
            return nil
        case .offline:
            return "The destination is offline, so the import has not started."
        case .volumeMismatch:
            return "The destination volume does not match the one that was saved, so the import has not started."
        case .readOnly:
            return "The destination is read only, so the import has not started."
        case .lowSpace:
            return "The destination is low on free space, so the import has not started."
        }
    }
}

public enum DestinationFreeSpace {
    public static func text(_ bytes: UInt64) -> String {
        if bytes >= 1_000_000_000 {
            return String(format: "%.1f GB free", Double(bytes) / 1_000_000_000)
        }
        if bytes >= 1_000_000 {
            return String(format: "%.1f MB free", Double(bytes) / 1_000_000)
        }
        return "\(bytes) bytes free"
    }
}

public enum DestinationCatalog {
    public static func decode(_ data: Data) throws -> [ImportDestinationInfo] {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let envelope = try decoder.decode(Envelope.self, from: data)
        return envelope.destinations
    }

    private struct Envelope: Decodable {
        let destinations: [ImportDestinationInfo]
    }
}

/// The destination the person chose, plus the latest list from the receiver.
public struct DestinationPickerState: Equatable, Sendable {
    public var destinations: [ImportDestinationInfo]
    public var selectedId: String?

    public init(destinations: [ImportDestinationInfo] = [], selectedId: String? = nil) {
        self.destinations = destinations
        self.selectedId = selectedId
    }

    public var selected: ImportDestinationInfo? {
        guard let selectedId else { return nil }
        return destinations.first { $0.id == selectedId }
    }

    public func startGate() -> DestinationStartGate {
        guard let selectedId, !selectedId.isEmpty else {
            return .refused("Choose a destination before starting the import.")
        }
        guard let selected else {
            return .refused("The chosen destination is no longer listed, so the import has not started.")
        }
        if let reason = selected.status.refusal {
            return .refused(reason)
        }
        return .allowed(selected)
    }
}

public enum DestinationStartGate: Equatable, Sendable {
    case allowed(ImportDestinationInfo)
    case refused(String)
}

/// The chosen destination id, stored in Albumen's data folder on the phone.
public enum DestinationChoiceStore {
    public static let fileName = "albumen-destination.json"
    public static let catalogFileName = "albumen-destinations.json"

    public static func save(id: String?, directory: URL) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appendingPathComponent(fileName)
        let data = try JSONSerialization.data(withJSONObject: ["id": id ?? ""])
        try data.write(to: url, options: .atomic)
    }

    public static func load(directory: URL) -> String? {
        let url = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: url),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let id = object["id"] as? String,
              !id.isEmpty
        else {
            return nil
        }
        return id
    }

    public static func saveCatalog(_ destinations: [ImportDestinationInfo], directory: URL) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(CatalogFile(destinations: destinations))
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try data.write(to: directory.appendingPathComponent(catalogFileName), options: .atomic)
    }

    public static func loadCatalog(directory: URL) -> [ImportDestinationInfo] {
        let url = directory.appendingPathComponent(catalogFileName)
        guard let data = try? Data(contentsOf: url) else { return [] }
        let decoder = JSONDecoder()
        return (try? decoder.decode(CatalogFile.self, from: data))?.destinations ?? []
    }

    /// Headers for an online chosen destination. Nil when nothing is chosen.
    public static func headers(directory: URL, device: String = "iPhone") -> DestinationRequestHeaders? {
        guard let id = load(directory: directory) else { return nil }
        let state = DestinationPickerState(destinations: loadCatalog(directory: directory), selectedId: id)
        guard case .allowed(let destination) = state.startGate() else { return nil }
        return DestinationRequestHeaders(destinationId: destination.id, device: device)
    }

    /// Why a saved choice cannot start. Nil when nothing is chosen or the choice is online.
    public static func refusal(directory: URL) -> String? {
        guard let id = load(directory: directory) else { return nil }
        let state = DestinationPickerState(destinations: loadCatalog(directory: directory), selectedId: id)
        if case .refused(let reason) = state.startGate() {
            return reason
        }
        return nil
    }

    private struct CatalogFile: Codable {
        let destinations: [ImportDestinationInfo]
    }
}

/// `{stem}.AAE` for an adjustment sidecar.
public enum AdjustmentName {
    public static func published(beside filename: String) -> String {
        var base = filename
        if base.lowercased().hasSuffix(".adjustment") {
            base = String(base.dropLast(".adjustment".count))
        }
        let stem: String
        if let dot = base.lastIndex(of: ".") {
            stem = String(base[..<dot])
        } else {
            stem = base
        }
        return stem + ".AAE"
    }
}
