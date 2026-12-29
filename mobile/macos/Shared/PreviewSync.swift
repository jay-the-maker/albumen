// SPDX-License-Identifier: Apache-2.0

import Foundation

/// How a request reaches the Mac. Tests give a stand-in that answers from memory.
typealias PreviewTransport = @Sendable (URLRequest) async -> (Data, HTTPURLResponse)?

enum PreviewNetwork {
    static let live: PreviewTransport = { request in
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse
        else { return nil }
        return (data, http)
    }

    static func get(
        base: String,
        token: String,
        path: String,
        query: [(String, String)] = [],
        timeout: TimeInterval = 30,
        headers: [String: String] = [:]
    ) -> URLRequest? {
        guard let url = RemoteLibraryRequest.endpoint(base: base, path: path, query: query) else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.timeoutInterval = timeout
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        for (name, value) in headers {
            request.setValue(value, forHTTPHeaderField: name)
        }
        return request
    }
}

/// One preview fetched again by itself, for a photo whose preview this phone dropped to stay under its size limit.
/// A preview the Mac has not made yet is not asked for again during this launch.
enum PreviewRefetch {
    nonisolated(unsafe) private static var asked: Set<String> = []
    private static let lock = NSLock()

    static func data(
        path: String,
        base: String,
        token: String,
        store: PreviewStore,
        transport: PreviewTransport = PreviewNetwork.live
    ) async -> Data? {
        guard claim(path),
              let request = PreviewNetwork.get(base: base, token: token, path: "/v1/previews/blob", query: [("path", path)], timeout: 15),
              let (data, http) = await transport(request), http.statusCode == 200, !data.isEmpty,
              PreviewPack.hashOf(data) == (http.value(forHTTPHeaderField: "ETag") ?? "").replacingOccurrences(of: "\"", with: "")
        else { return nil }
        store.put(space: PreviewStore.photoSpace, key: path, data: data)
        PreviewMetrics.note("refetched")
        return data
    }

    private static func claim(_ path: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return asked.insert(path).inserted
    }

    static func forgetAsked() {
        lock.lock()
        asked = []
        lock.unlock()
    }
}

/// Keeps this phone's own copy of the Mac's previews, places and people up to
/// date in the background. It asks for what is new after the last thing it
/// has, a pack at a time, and moves its place forward only after a pack is
/// safely saved. If the phone is closed or the Mac goes away half way, the next
/// run starts from where this one stopped.
@MainActor
final class PreviewSync: ObservableObject {
    enum Phase: Equatable {
        case idle
        case syncing
        case caughtUp
        case paused
        case offline
    }

    struct Identity: Equatable {
        var base: String
        var token: String
        var libraryName: String
        var hostID: String
    }

    @Published private(set) var phase: Phase = .idle
    @Published private(set) var savedPhotos = 0
    @Published private(set) var savedBytes: Int64 = 0
    @Published private(set) var macBuilt = 0
    @Published private(set) var macTarget = 0
    @Published private(set) var macSkipped = 0
    @Published private(set) var capBytes = PreviewCap.current()
    /// Goes up each time new previews are saved. Screens that were waiting can look again.
    @Published private(set) var revision = 0

    var onSaved: (() -> Void)?

    private let store: PreviewStore?
    private let transport: PreviewTransport
    private let defaults: UserDefaults
    private var task: Task<Void, Never>?
    private var identity: Identity?
    private var sleeper: Task<Void, Never>?
    private var lastGeoCheck = Date.distantPast
    private var lastPeopleCheck = Date.distantPast
    private let packSize = 400

    init(
        store: PreviewStore? = PreviewStore.standard(),
        transport: @escaping PreviewTransport = PreviewNetwork.live,
        defaults: UserDefaults = .standard
    ) {
        self.store = store
        self.transport = transport
        self.defaults = defaults
        capBytes = PreviewCap.current(defaults)
        refreshUsage()
    }

    func refreshUsage() {
        guard let store else { return }
        let usage = store.usage()
        savedPhotos = usage.photos
        savedBytes = usage.bytes
    }

    /// Begins (or keeps) syncing with this Mac.
    func start(_ next: Identity) {
        if let current = identity, current == next, task != nil { return }
        if identity?.base != next.base || identity?.token != next.token || task == nil {
            task?.cancel()
            identity = next
            adopt(next)
            task = Task { [weak self] in
                await self?.loop()
            }
        } else {
            identity = next
        }
    }

    func stop() {
        task?.cancel()
        task = nil
        sleeper?.cancel()
        phase = .idle
    }

    /// The Mac just came back or the app came to the front: look now.
    func nudge() {
        sleeper?.cancel()
    }

    func storage() -> PreviewStorage {
        PreviewCap.storage(at: store?.directory)
    }

    private var capTask: Task<Void, Never>?

    func setCap(_ bytes: Int64) {
        PreviewCap.set(bytes, defaults: defaults)
        capBytes = PreviewCap.current(defaults)
        if let store {
            // Run changes in order, and use the latest limit, so a quick series of
            // changes removes only the previews the final choice no longer holds.
            let previous = capTask
            capTask = Task { [weak self] in
                await previous?.value
                guard let self else { return }
                let limit = self.capBytes
                await Task.detached(priority: .utility) { _ = store.evict(toFit: limit) }.value
                self.refreshUsage()
                self.revision += 1
                self.nudge()
            }
        }
    }

    /// A different Mac or library starts over. The same one carries on, even if its id was repaired.
    private func adopt(_ identity: Identity) {
        guard let store else { return }
        let savedName = store.meta("library") ?? ""
        let savedHost = store.meta("host") ?? ""
        if !PreviewIdentity.sameLibrary(savedName: savedName, savedHost: savedHost, name: identity.libraryName, host: identity.hostID) {
            store.reset()
            PreviewRefetch.forgetAsked()
        }
        if !identity.libraryName.isEmpty { store.setMeta("library", identity.libraryName) }
        if !identity.hostID.isEmpty { store.setMeta("host", identity.hostID) }
        refreshUsage()
    }

    private func loop() async {
        while !Task.isCancelled {
            guard let identity else { return }
            let result = await pass(identity)
            phase = result
            let pause: UInt64 = switch result {
            case .offline: 20
            case .paused: 120
            case .caughtUp: 90
            default: 30
            }
            sleeper = Task { try? await Task.sleep(nanoseconds: pause * 1_000_000_000) }
            await sleeper?.value
        }
    }

    /// One trip: new previews until none are left, then places and people.
    func pass(_ identity: Identity) async -> Phase {
        guard let store else { return .idle }
        phase = .syncing
        var reachedMac = false
        while !Task.isCancelled {
            if store.usage().bytes >= capBytes { return .paused }
            let after = store.cursor
            guard let request = PreviewNetwork.get(
                base: identity.base, token: identity.token, path: "/v1/previews/pack",
                query: [("after", String(after)), ("limit", String(packSize))], timeout: 60
            ), let (body, http) = await transport(request), http.statusCode == 200
            else { return reachedMac ? .caughtUp : .offline }
            reachedMac = true
            func header(_ name: String) -> Int64? { Int64(http.value(forHTTPHeaderField: name) ?? "") }
            macBuilt = Int(header("X-Albumen-Built") ?? Int64(macBuilt))
            macTarget = Int(header("X-Albumen-Target") ?? Int64(macTarget))
            macSkipped = Int(header("X-Albumen-Skipped") ?? Int64(macSkipped))
            if let last = header("X-Albumen-Last"), after > last {
                store.cursor = 0
                continue
            }
            let parsed = await Task.detached(priority: .utility) { PreviewPack.parse(body) }.value
            let next = header("X-Albumen-Cursor") ?? after
            let saved = await Task.detached(priority: .utility) { store.apply(parsed.items, cursor: max(next, after)) }.value
            guard saved else { return .paused }
            PreviewMetrics.note("synced", parsed.items.count)
            refreshUsage()
            if !parsed.items.isEmpty {
                revision &+= 1
                onSaved?()
            }
            if http.value(forHTTPHeaderField: "X-Albumen-Done") == "1" { break }
            if next <= after && parsed.items.isEmpty { break }
        }
        if Task.isCancelled { return .idle }
        await refreshGeo(identity)
        await refreshPeople(identity)
        return store.usage().bytes >= capBytes ? .paused : .caughtUp
    }

    private func refreshGeo(_ identity: Identity) async {
        guard let store, Date().timeIntervalSince(lastGeoCheck) > 600 || store.geoCount == 0 else { return }
        var headers: [String: String] = [:]
        if let etag = store.geoETag, store.geoCount > 0 { headers["If-None-Match"] = etag }
        guard let request = PreviewNetwork.get(
            base: identity.base, token: identity.token, path: "/v1/previews/geo", timeout: 120, headers: headers
        ), let (body, http) = await transport(request) else { return }
        lastGeoCheck = Date()
        guard http.statusCode == 200 else { return }
        let etag = http.value(forHTTPHeaderField: "ETag") ?? ""
        let count = await Task.detached(priority: .utility) { store.replaceGeo(tsv: body, etag: etag) }.value
        if count > 0 { revision &+= 1 }
    }

    /// People and their faces, so the People screen opens without the Mac.
    private func refreshPeople(_ identity: Identity) async {
        guard let store, Date().timeIntervalSince(lastPeopleCheck) > 300 else { return }
        guard let request = RemoteLibraryRequest.people(base: identity.base, token: identity.token, summary: true),
              let (body, http) = await transport(request), http.statusCode == 200
        else { return }
        lastPeopleCheck = Date()
        store.setDoc(PreviewDocs.peopleSummary, body)
        let clusters = await Task.detached(priority: .utility) { PeopleStore.decode(body).clusters }.value
        for cluster in clusters.prefix(300) {
            if Task.isCancelled { return }
            if store.data(space: PreviewStore.faceSpace, key: cluster.id) == nil,
               let faceRequest = RemoteLibraryRequest.faceThumb(base: identity.base, token: identity.token, id: cluster.id),
               let (face, reply) = await transport(faceRequest), reply.statusCode == 200, !face.isEmpty {
                store.put(space: PreviewStore.faceSpace, key: cluster.id, data: face)
            }
            if let personRequest = RemoteLibraryRequest.person(base: identity.base, token: identity.token, id: cluster.id),
               let (members, reply) = await transport(personRequest), reply.statusCode == 200 {
                store.setDoc(PreviewDocs.person(cluster.id), members)
            }
        }
        revision &+= 1
    }
}

/// Names of the small saved documents.
enum PreviewDocs {
    static let peopleSummary = "people-summary"
    static func person(_ id: String) -> String { "person:\(id)" }
}

extension PreviewSync.Phase {
    /// One calm sentence for Settings, or nil when there is nothing to say.
    func sentence(saved: Int, target: Int, skipped: Int) -> String? {
        let wanted = max(target - skipped, 0)
        switch self {
        case .idle: return nil
        case .syncing:
            return wanted > 0
                ? "Saving previews on this iPhone: \(PreviewNumbers.grouped(saved)) of \(PreviewNumbers.grouped(wanted))"
                : "Saving previews on this iPhone"
        case .caughtUp:
            return wanted > saved
                ? "\(ConnectionCopy.hostAtStart(LibraryHostName.paired())) is still preparing previews: \(PreviewNumbers.grouped(saved)) of \(PreviewNumbers.grouped(wanted)) saved"
                : "All previews are saved on this iPhone"
        case .paused: return "Paused at the size limit"
        case .offline: return saved > 0 ? "\(ConnectionCopy.hostAtStart(LibraryHostName.paired())) is off. Everything saved here still works." : nil
        }
    }
}

enum PreviewNumbers {
    static func grouped(_ value: Int) -> String {
        let formatter = NumberFormatter()
        formatter.numberStyle = .decimal
        formatter.groupingSeparator = ","
        formatter.usesGroupingSeparator = true
        formatter.locale = Locale(identifier: "en_US")
        return formatter.string(from: NSNumber(value: value)) ?? String(value)
    }
}
