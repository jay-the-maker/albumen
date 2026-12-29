// SPDX-License-Identifier: Apache-2.0

import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// Snapshot of the active network path used by backup policy decisions.
/// Pure value type so the full policy matrix can be unit-tested without NWPathMonitor.
struct BackupNetworkPath: Equatable, Sendable {
    var isSatisfied: Bool
    var usesWiFi: Bool
    var usesCellular: Bool
    var usesWired: Bool
    var isExpensive: Bool
    var isConstrained: Bool

    /// VPN over cellular counts as cellular (iOS reports cellular or a non-Wi-Fi expensive path).
    var countsAsCellular: Bool {
        usesCellular || (!usesWiFi && !usesWired && isExpensive)
    }
}

/// Whether a backup pass may run on the current network, or why it is waiting.
enum BackupNetworkDecision: Equatable, Sendable {
    case allowed
    case waiting(String)

    var isAllowed: Bool {
        if case .allowed = self { return true }
        return false
    }

    var waitingReason: String? {
        if case let .waiting(reason) = self { return reason }
        return nil
    }
}

/// Pure policy for cellular, expensive (e.g. Personal Hotspot / VPN over cellular),
/// and constrained (iOS Low Data Mode) networks.
enum BackupNetworkPolicy {
    static let waitingNoNetwork = "Waiting for a network connection."
    static let waitingCellularOff = "Waiting for Wi-Fi — cellular backup is off."
    static let waitingLowDataMode = "Waiting — Low Data Mode is on."

    struct RequestFlags: Equatable, Sendable {
        var allowsCellularAccess: Bool
        var allowsExpensiveNetworkAccess: Bool
        var allowsConstrainedNetworkAccess: Bool
    }

    static func evaluate(
        path: BackupNetworkPath?,
        allowCellular: Bool,
        manual: Bool
    ) -> BackupNetworkDecision {
        guard let path else { return .allowed }
        guard path.isSatisfied else { return .waiting(waitingNoNetwork) }
        if path.isConstrained && !manual {
            return .waiting(waitingLowDataMode)
        }
        if path.countsAsCellular || path.isExpensive {
            if allowCellular || manual {
                return .allowed
            }
            return .waiting(waitingCellularOff)
        }
        return .allowed
    }

    static func requestFlags(allowCellular: Bool, manual: Bool) -> RequestFlags {
        let permitCellular = allowCellular || manual
        return RequestFlags(
            allowsCellularAccess: permitCellular,
            allowsExpensiveNetworkAccess: permitCellular,
            allowsConstrainedNetworkAccess: manual
        )
    }

    static func apply(to request: inout URLRequest, allowCellular: Bool, manual: Bool) {
        let flags = requestFlags(allowCellular: allowCellular, manual: manual)
        request.allowsCellularAccess = flags.allowsCellularAccess
        request.allowsExpensiveNetworkAccess = flags.allowsExpensiveNetworkAccess
        request.allowsConstrainedNetworkAccess = flags.allowsConstrainedNetworkAccess
    }
}

/// Remembered reachable addresses for one paired library computer.
/// Stored strictly in Albumen's own data folder (never in user photo folders).
struct EndpointBook: Equatable, Sendable {
    static let maxDiscovered = 32
    static let maxManual = 16

    var hostID: String = ""
    var discovered: [String] = []
    var manual: [String] = []
    var lastWorking: String?

    /// Normalizes a user-entered or server-advertised endpoint into a canonical base URL.
    static func normalize(_ raw: String, defaultPort: Int? = nil) -> String? {
        var text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        while text.hasSuffix("/") {
            text.removeLast()
        }
        guard !text.isEmpty else { return nil }
        if !text.contains("://") {
            text = "http://" + text
        }
        guard var components = URLComponents(string: text),
              let scheme = components.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              let host = components.host, !host.isEmpty
        else { return nil }
        components.scheme = scheme
        components.host = host.lowercased()
        components.path = ""
        components.query = nil
        components.fragment = nil
        if components.port == nil, let defaultPort, defaultPort > 0 {
            components.port = defaultPort
        }
        guard let result = components.string else { return nil }
        return result.hasSuffix("/") ? String(result.dropLast()) : result
    }

    static func port(of baseURL: String) -> Int? {
        URLComponents(string: baseURL)?.port
    }

    /// Merges freshly discovered endpoints for the paired host.
    /// If the paired host ID changed, previous host endpoints are cleared so hosts never mix.
    mutating func merge(discovered fresh: [String], hostID newHostID: String, workingURL: String? = nil) {
        if !newHostID.isEmpty, !hostID.isEmpty, hostID != newHostID {
            discovered = []
            manual = []
            lastWorking = nil
        }
        if !newHostID.isEmpty {
            hostID = newHostID
        }
        let fallbackPort = workingURL.flatMap(Self.port(of:)) ?? lastWorking.flatMap(Self.port(of:))
        var seen = Set<String>()
        var merged: [String] = []
        // Put freshest endpoints first, then retain earlier discovered ones up to cap.
        for raw in fresh + discovered {
            guard let clean = Self.normalize(raw, defaultPort: fallbackPort) else { continue }
            if seen.insert(clean).inserted {
                merged.append(clean)
            }
            if merged.count >= Self.maxDiscovered { break }
        }
        discovered = merged
        if let workingURL, let clean = Self.normalize(workingURL, defaultPort: fallbackPort) {
            lastWorking = clean
            if !discovered.contains(clean) && !manual.contains(clean) {
                discovered.insert(clean, at: 0)
                if discovered.count > Self.maxDiscovered {
                    discovered = Array(discovered.prefix(Self.maxDiscovered))
                }
            }
        }
    }

    @discardableResult
    mutating func addManual(_ raw: String, defaultPort: Int? = nil) -> String? {
        let port = defaultPort ?? lastWorking.flatMap(Self.port(of:)) ?? discovered.first.flatMap(Self.port(of:))
        guard let clean = Self.normalize(raw, defaultPort: port) else { return nil }
        manual.removeAll { $0 == clean }
        manual.insert(clean, at: 0)
        if manual.count > Self.maxManual {
            manual = Array(manual.prefix(Self.maxManual))
        }
        return clean
    }

    mutating func removeManual(_ url: String) {
        manual.removeAll { $0 == url }
    }

    /// Orders candidate endpoints for reconnect:
    /// 1. Bonjour LAN addresses (fastest on home Wi-Fi)
    /// 2. Last working and current base URL
    /// 3. User-added manual addresses
    /// 4. Remembered discovered addresses: LAN IPv4 -> VPN/CGNAT IPv4 -> other IPv4 -> IPv6 -> hostnames
    func orderedCandidates(bonjour: [String], currentBase: String) -> [String] {
        let defaultPort = Self.port(of: currentBase) ?? lastWorking.flatMap(Self.port(of:))
        var out: [String] = []
        var seen = Set<String>()
        func add(_ raw: String) {
            guard let clean = Self.normalize(raw, defaultPort: defaultPort) else { return }
            if seen.insert(clean).inserted {
                out.append(clean)
            }
        }
        for item in bonjour { add(item) }
        if let lastWorking { add(lastWorking) }
        if !currentBase.isEmpty { add(currentBase) }
        for item in manual { add(item) }
        let sortedDiscovered = discovered.sorted { lhs, rhs in
            let lRank = Self.addressRank(lhs)
            let rRank = Self.addressRank(rhs)
            if lRank != rRank { return lRank < rRank }
            return lhs < rhs
        }
        for item in sortedDiscovered { add(item) }
        return out
    }

    private static func addressRank(_ urlString: String) -> Int {
        guard let host = URLComponents(string: urlString)?.host else { return 5 }
        if let octets = ipv4Octets(host) {
            // RFC1918 private LAN IPv4 first.
            if octets[0] == 10
                || (octets[0] == 172 && (16...31).contains(octets[1]))
                || (octets[0] == 192 && octets[1] == 168)
            {
                return 0
            }
            // RFC 6598 CGNAT (100.64.0.0/10), used by Tailscale and mesh VPNs.
            if octets[0] == 100 && (octets[1] & 0b1100_0000) == 64 {
                return 1
            }
            return 2
        }
        if host.contains(":") {
            return 3
        }
        return 4
    }

    private static func ipv4Octets(_ host: String) -> [UInt8]? {
        let parts = host.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 4 else { return nil }
        var out: [UInt8] = []
        out.reserveCapacity(4)
        for part in parts {
            guard let value = UInt8(part) else { return nil }
            out.append(value)
        }
        return out
    }
}

enum EndpointBookStore {
    static let fileName = "endpoint-book.json"

    static func load(directory: URL) -> EndpointBook {
        let file = directory.appendingPathComponent(fileName)
        guard let data = try? Data(contentsOf: file),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return EndpointBook() }
        var book = EndpointBook()
        book.hostID = object["host_id"] as? String ?? ""
        book.discovered = (object["discovered"] as? [String] ?? []).filter { !$0.isEmpty }
        book.manual = (object["manual"] as? [String] ?? []).filter { !$0.isEmpty }
        let last = object["last_working"] as? String ?? ""
        book.lastWorking = last.isEmpty ? nil : last
        return book
    }

    static func save(_ book: EndpointBook, directory: URL) throws {
        var object: [String: Any] = [
            "host_id": book.hostID,
            "discovered": book.discovered,
            "manual": book.manual,
        ]
        if let lastWorking = book.lastWorking, !lastWorking.isEmpty {
            object["last_working"] = lastWorking
        }
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        let file = directory.appendingPathComponent(fileName)
        try data.write(to: file, options: [.atomic])
    }

    static func clear(directory: URL) {
        let file = directory.appendingPathComponent(fileName)
        if FileManager.default.fileExists(atPath: file.path) {
            try? FileManager.default.removeItem(at: file)
        }
    }
}

/// Outcome of probing a single candidate endpoint.
enum EndpointProbeResult: Equatable, Sendable {
    /// Answered HTTP 200 with a host_id.
    case matched(hostID: String, endpoints: [String])
    /// Answered HTTP 200 with a different or missing host_id (rejected).
    case identityMismatch(foundHostID: String)
    /// Answered HTTP 401 (paired device token was revoked).
    case unauthorized
    /// Timed out, refused, or network error.
    case unreachable
}

/// Winning verified endpoint from racing candidates.
struct EndpointResolution: Equatable, Sendable {
    var baseURL: String
    var endpoints: [String]
}

enum EndpointResolutionOutcome: Equatable, Sendable {
    case resolved(EndpointResolution)
    case unauthorized
    case unreachable
}

/// Happy-eyeballs candidate racer with strict pairing host_id verification.
enum EndpointResolver {
    typealias Probe = @Sendable (String) async -> EndpointProbeResult

    static func resolve(
        candidates: [String],
        savedHostID: String,
        staggerNanoseconds: UInt64 = 250_000_000,
        maxConcurrent: Int = 4,
        probe: @escaping Probe
    ) async -> EndpointResolutionOutcome {
        guard !savedHostID.isEmpty, !candidates.isEmpty else { return .unreachable }
        let limit = max(1, maxConcurrent)
        return await withTaskGroup(of: (String, EndpointProbeResult).self) { group in
            var nextIndex = 0
            var inFlight = 0
            var sawUnauthorized = false

            func launch(candidate: String, delay: UInt64) {
                inFlight += 1
                group.addTask {
                    if delay > 0 {
                        try? await Task.sleep(nanoseconds: delay)
                        if Task.isCancelled { return (candidate, .unreachable) }
                    }
                    let result = await probe(candidate)
                    return (candidate, result)
                }
            }

            // Happy-eyeballs initial wave: candidate 0 starts immediately,
            // subsequent candidates up to limit start staggered so a fast LAN
            // answer wins without waiting while a dead LAN IP quickly falls over to VPN.
            while nextIndex < candidates.count && inFlight < limit {
                let delay = staggerNanoseconds * UInt64(nextIndex)
                let candidate = candidates[nextIndex]
                nextIndex += 1
                launch(candidate: candidate, delay: delay)
            }

            while let (candidate, result) = await group.next() {
                inFlight -= 1
                switch result {
                case let .matched(hostID, endpoints):
                    if hostID == savedHostID {
                        group.cancelAll()
                        return .resolved(EndpointResolution(baseURL: candidate, endpoints: endpoints))
                    }
                case .identityMismatch:
                    break
                case .unauthorized:
                    // A stale or reassigned IP can return 401 from a different host.
                    // Keep racing remaining candidates so the real paired host can still win.
                    sawUnauthorized = true
                case .unreachable:
                    break
                }
                if nextIndex < candidates.count && inFlight < limit {
                    let nextCandidate = candidates[nextIndex]
                    nextIndex += 1
                    launch(candidate: nextCandidate, delay: 0)
                }
            }

            return sawUnauthorized ? .unauthorized : .unreachable
        }
    }

    static func makeProbeRequest(
        baseURL: String,
        token: String,
        allowCellular: Bool = true,
        allowConstrained: Bool = true,
        timeout: TimeInterval = 3
    ) -> URLRequest? {
        guard let url = RemoteLibraryRequest.endpoint(base: baseURL, path: "/v1/library") else {
            return nil
        }
        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.timeoutInterval = timeout
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.allowsCellularAccess = allowCellular
        request.allowsExpensiveNetworkAccess = allowCellular
        request.allowsConstrainedNetworkAccess = allowConstrained
        return request
    }

    static func httpProbe(
        baseURL: String,
        token: String,
        savedHostID: String,
        allowCellular: Bool = true,
        allowConstrained: Bool = true,
        timeout: TimeInterval = 3
    ) async -> EndpointProbeResult {
        guard !savedHostID.isEmpty,
              let request = makeProbeRequest(
                  baseURL: baseURL,
                  token: token,
                  allowCellular: allowCellular,
                  allowConstrained: allowConstrained,
                  timeout: timeout
              )
        else { return .unreachable }
        do {
            let (data, response) = try await URLSession.shared.data(for: request)
            guard let http = response as? HTTPURLResponse else { return .unreachable }
            if http.statusCode == 401 { return .unauthorized }
            guard http.statusCode == 200,
                  let info = RemoteLibraryInfo.parse(data)
            else { return .unreachable }
            if info.hostID == savedHostID {
                return .matched(hostID: info.hostID, endpoints: info.endpoints)
            }
            return .identityMismatch(foundHostID: info.hostID)
        } catch {
            return .unreachable
        }
    }
}
