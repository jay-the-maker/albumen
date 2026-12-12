// SPDX-License-Identifier: Apache-2.0

import Foundation
#if os(macOS)
import Darwin
#endif

@MainActor
final class LibraryModel: ObservableObject {
    enum Section: String, Hashable {
        case events
        case photos
    }

    @Published var photos: [LibraryPhoto] = []
    @Published var status = "Choose a folder of photos. Albumen only reads it."
    @Published var section: Section = .events
    @Published var openDay: String?
    @Published var viewer: LibraryPhoto?
    @Published var sourceLabel = ""
    @Published var busy = false
    let thumbs = ThumbnailStore()
    private var session = LibrarySession(libraryPath: "")

    var events: [LibraryEvent] {
        let groups = Dictionary(grouping: photos, by: \.day)
        return groups.keys.sorted { left, right in
            if left.isEmpty { return false }
            if right.isEmpty { return true }
            return left > right
        }.map { day in
            LibraryEvent(day: day, photos: groups[day] ?? [])
        }
    }

    func photos(on day: String) -> [LibraryPhoto] {
        photos.filter { $0.day == day }
    }

    var viewerList: [LibraryPhoto] {
        if let openDay {
            return photos(on: openDay)
        }
        return photos
    }

    /// Saves the folder before any scan. A failure is shown and logged.
    func remember(_ url: URL) -> Bool {
        do {
            try LibraryBookmark.save(url)
            sourceLabel = url.path
            return true
        } catch {
            status = error.localizedDescription
            sourceLabel = url.path
            #if os(macOS)
            ActivityLog.append(level: "error", message: "could not save the library folder")
            #endif
            return false
        }
    }

    func openFolder(_ url: URL) async {
        if url.path.isEmpty {
            status = "Choose a folder first."
            return
        }
        let switched = url.path != session.libraryPath
        if switched {
            session.switchLibrary(to: url.path)
            photos = []
            openDay = nil
            viewer = nil
        }
        _ = remember(url)
        sourceLabel = url.path
        #if os(macOS)
        libraryURL = url
        if !switched {
            photos = []
            openDay = nil
            viewer = nil
        }
        scanGeneration += 1
        let generation = scanGeneration
        HeldProcesses.stopScan()
        let hasCatalog = await catalogStream(url, generation: generation)
        guard generation == scanGeneration else { return }
        if !LibraryLaunchPlan.choose(hasCatalog: hasCatalog).walksLibrary {
            return
        }
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue else {
            status = "The saved folder is not there. Choose it again."
            ActivityLog.append(level: "error", message: "saved library folder is missing")
            return
        }
        AgentHost.shared.start(library: url)
        guard generation == scanGeneration else { return }
        await scanStream(url, generation: generation, refreshing: false)
        #else
        await scanAll(url)
        #endif
    }

    #if os(macOS)
    /// Walk the current folder again and replace the saved catalog when the walk finishes.
    func rescan() async {
        guard let url = libraryURL else {
            status = "Choose a folder first."
            return
        }
        guard LibraryLaunchPlan.rescan().walksLibrary else { return }
        scanGeneration += 1
        let generation = scanGeneration
        HeldProcesses.stopScan()
        await scanStream(url, generation: generation, refreshing: !photos.isEmpty)
    }

    /// Start the local server for the folder on screen. A cached launch waits
    /// until this runs, so opening the grid does not stat the library.
    func attachAgents() {
        guard let url = libraryURL else { return }
        AgentHost.shared.start(library: url)
    }
    #endif

    func restoreFolder() async {
        guard let url = LibraryBookmark.restore() else { return }
        await openFolder(url)
    }

    private func scanAll(_ url: URL) async {
        busy = true
        status = "Reading photos…"
        let outcome = await Task.detached { () -> Result<[LibraryPhoto], Error> in
            Result { try FolderLibrary.photos(in: url) }
        }.value
        busy = false
        switch outcome {
        case let .failure(error):
            photos = []
            status = error.localizedDescription
        case let .success(items):
            photos = items
            let noun = items.count == 1 ? "photo" : "photos"
            status = items.isEmpty ? "No photos in this folder yet." : "\(items.count) \(noun). Read only."
            openDay = nil
            viewer = nil
        }
    }

    #if os(macOS)
    private var libraryURL: URL?
    private var scanGeneration = 0
    private var scanProcess: Process?

    /// Read the saved catalog. Returns true when this folder already has one.
    /// The library folder is not walked.
    private func catalogStream(_ url: URL, generation: Int) async -> Bool {
        guard let launch = startMcp(McpArguments.catalog(library: url.path), failure: "catalog") else {
            return false
        }
        busy = true
        status = "Opening the saved catalog…"
        var incoming: [LibraryPhoto] = []
        var sawCached = false
        var sawAbsent = false
        do {
            for try await line in launch.handle.bytes.lines {
                if generation != scanGeneration { break }
                guard let event = Self.event(line) else { continue }
                if event.name == "absent" {
                    sawAbsent = true
                } else if event.name == "photo" {
                    incoming.append(Self.photo(event.object, library: url))
                    if incoming.count >= 40 {
                        photos = FolderLibrary.sortNewestFirst(incoming)
                    }
                } else if event.name == "done", event.object["cached"] as? Bool == true {
                    sawCached = true
                    photos = FolderLibrary.sortNewestFirst(incoming)
                    session.showCached(photos.map(\.id))
                    busy = false
                    let noun = photos.count == 1 ? "photo" : "photos"
                    status = photos.isEmpty ? "No photos in this folder yet." : "\(photos.count) \(noun). Read only."
                }
            }
        } catch {
            sawCached = false
        }
        busy = false
        finish(launch.process)
        return sawCached && !sawAbsent
    }

    private func scanStream(_ url: URL, generation: Int, refreshing: Bool) async {
        guard let launch = startMcp(McpArguments.scan(library: url.path), failure: "scan") else {
            return
        }
        busy = true
        if !refreshing {
            photos = []
            openDay = nil
            viewer = nil
        }
        status = refreshing ? "Refreshing the library…" : "Reading photos…"
        var pending: [LibraryPhoto] = []
        var incoming: [LibraryPhoto] = []
        var lastPublish = Date()
        var finished = false
        var failed = false
        func publish() {
            guard generation == self.scanGeneration else { return }
            if pending.isEmpty { return }
            if refreshing {
                incoming.append(contentsOf: pending)
            } else {
                self.photos.append(contentsOf: pending)
                self.photos = FolderLibrary.sortNewestFirst(self.photos)
            }
            pending.removeAll(keepingCapacity: true)
        }
        do {
            for try await line in launch.handle.bytes.lines {
                if generation != scanGeneration { break }
                guard let event = Self.event(line) else { continue }
                if event.name == "photo" {
                    pending.append(Self.photo(event.object, library: url))
                    if pending.count >= 40 || Date().timeIntervalSince(lastPublish) > 0.3 {
                        publish()
                        lastPublish = Date()
                    }
                } else if event.name == "progress" {
                    let dir = event.object["dir"] as? String ?? ""
                    let seen = event.object["seen"] as? Int ?? Int(event.object["seen"] as? Double ?? 0)
                    let rate = event.object["per_second"] as? Double ?? 0
                    let whereText = dir.isEmpty ? "the library" : dir
                    status = "Scanning \(whereText) · \(seen) files · \(Int(rate))/s"
                    publish()
                } else if event.name == "done" {
                    publish()
                    finished = true
                    if refreshing {
                        let previousDay = openDay
                        let previousViewer = viewer
                        photos = FolderLibrary.sortNewestFirst(incoming)
                        if let previousDay, photos.contains(where: { $0.day == previousDay }) {
                            openDay = previousDay
                        } else {
                            openDay = nil
                        }
                        if let previousViewer, photos.contains(previousViewer) {
                            viewer = previousViewer
                        } else {
                            viewer = nil
                        }
                    }
                    session.showScanned(photos.map(\.id))
                    busy = false
                    let noun = photos.count == 1 ? "photo" : "photos"
                    status = photos.isEmpty ? "No photos in this folder yet." : "\(photos.count) \(noun). Read only."
                }
            }
        } catch {
            failed = true
            status = "The library scan stopped. \(error.localizedDescription)"
            ActivityLog.append(level: "error", message: "scan stopped")
        }
        if !finished {
            publish()
            if !failed && generation == scanGeneration {
                status = "The library scan stopped."
                ActivityLog.append(level: "error", message: "scan stopped")
            }
        }
        busy = false
        finish(launch.process)
    }

    private struct McpLaunch {
        let process: Process
        let handle: FileHandle
    }

    private struct ScanEvent {
        let name: String
        let object: [String: Any]
    }

    private func startMcp(_ arguments: [String], failure: String) -> McpLaunch? {
        guard let binary = Bundle.main.url(forAuxiliaryExecutable: "albumen-mcp"),
              FileManager.default.isExecutableFile(atPath: binary.path)
        else {
            status = "albumen-mcp is not inside this app. Rebuild with scripts/build-apple.sh."
            ActivityLog.append(level: "error", message: "\(failure) failed, bundled albumen-mcp is missing")
            busy = false
            return nil
        }
        guard let data = try? AlbumenDataFolder.root() else {
            status = "Albumen could not open its data folder."
            return nil
        }
        let proc = Process()
        proc.executableURL = binary
        proc.arguments = arguments
        var env = ProcessInfo.processInfo.environment
        // The same folder the app resolved, including an `ALBUMEN_HOME` override.
        env["ALBUMEN_HOME"] = data.path
        proc.environment = env
        let pipe = Pipe()
        let input = Pipe()
        proc.standardInput = input
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        do {
            try proc.run()
        } catch {
            status = "The library \(failure) did not start. \(error.localizedDescription)"
            ActivityLog.append(level: "error", message: "\(failure) failed to start")
            busy = false
            return nil
        }
        scanProcess = proc
        HeldProcesses.trackScan(proc, input: input)
        return McpLaunch(process: proc, handle: pipe.fileHandleForReading)
    }

    private func finish(_ proc: Process) {
        if scanProcess === proc {
            scanProcess = nil
        }
        HeldProcesses.stopScanIfCurrent(proc)
    }

    private static func event(_ line: String) -> ScanEvent? {
        guard let row = line.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: row) as? [String: Any],
              let name = object["event"] as? String
        else { return nil }
        return ScanEvent(name: name, object: object)
    }

    private static func photo(_ object: [String: Any], library: URL) -> LibraryPhoto {
        let path = object["path"] as? String ?? ""
        let name = object["name"] as? String ?? URL(fileURLWithPath: path).lastPathComponent
        let day = object["day"] as? String ?? ""
        return LibraryPhoto(
            id: path,
            name: name,
            date: dayDate(day),
            day: day,
            fileURL: library.appendingPathComponent(path),
            assetLocalID: nil
        )
    }

    private static func dayDate(_ day: String) -> Date? {
        let parts = day.split(separator: "-")
        guard parts.count == 3,
              let year = Int(parts[0]),
              let month = Int(parts[1]),
              let day = Int(parts[2])
        else { return nil }
        var components = DateComponents()
        components.calendar = Calendar(identifier: .gregorian)
        components.timeZone = TimeZone(identifier: "UTC")
        components.year = year
        components.month = month
        components.day = day
        return components.date
    }
    #endif

    func show(assets: [LibraryPhoto], label: String) {
        photos = FolderLibrary.sortNewestFirst(assets)
        sourceLabel = label
        let noun = photos.count == 1 ? "photo" : "photos"
        status = photos.isEmpty ? "No photos to show." : "\(photos.count) \(noun). Read only."
        openDay = nil
        viewer = nil
    }
}

#if os(macOS)
struct HeldProcess {
    let process: Process
    let input: Pipe
}

enum ProcessStop {
    /// Close the child's stdin, ask it to exit, and wait. A child that is
    /// still running after a short wait is stopped so the scan lock is released.
    static func stop(_ held: HeldProcess) {
        try? held.input.fileHandleForWriting.close()
        let proc = held.process
        if proc.isRunning {
            proc.terminate()
            let deadline = Date().addingTimeInterval(2)
            while proc.isRunning, Date() < deadline {
                Thread.sleep(forTimeInterval: 0.05)
            }
            if proc.isRunning {
                kill(proc.processIdentifier, SIGKILL)
            }
        }
        if proc.processIdentifier > 0 {
            proc.waitUntilExit()
        }
    }
}

/// The MCP server and the scan child. Quit and the last window close stop both.
enum HeldProcesses {
    private static let gate = NSLock()
    private static var server: HeldProcess?
    private static var serverPidFile: String?
    private static var attachedPid: Int32 = 0
    private static var scan: HeldProcess?

    static func trackServer(_ process: Process, input: Pipe, pidFile: String) {
        let previous = swapServer(HeldProcess(process: process, input: input), pidFile: pidFile)
        if let previous {
            ProcessStop.stop(previous)
        }
    }

    static func noteAttachedServer(pid: Int32, pidFile: String) {
        gate.lock()
        attachedPid = pid
        serverPidFile = pidFile
        gate.unlock()
    }

    static func trackScan(_ process: Process, input: Pipe) {
        let previous = swapScan(HeldProcess(process: process, input: input))
        if let previous {
            ProcessStop.stop(previous)
        }
    }

    static func stopScan() {
        if let held = swapScan(nil) {
            ProcessStop.stop(held)
        }
    }

    static func stopScanIfCurrent(_ process: Process) {
        gate.lock()
        let held: HeldProcess?
        if scan?.process === process {
            held = scan
            scan = nil
        } else {
            held = nil
        }
        gate.unlock()
        if let held {
            ProcessStop.stop(held)
        }
    }

    static func stopAll() {
        gate.lock()
        let heldServer = server
        server = nil
        let pidFile = serverPidFile
        serverPidFile = nil
        let pid = attachedPid
        attachedPid = 0
        let heldScan = scan
        scan = nil
        gate.unlock()
        if let heldServer {
            ProcessStop.stop(heldServer)
        }
        stopPid(pid)
        if let pidFile {
            try? FileManager.default.removeItem(atPath: pidFile)
        }
        if let heldScan {
            ProcessStop.stop(heldScan)
        }
    }

    private static func swapServer(_ next: HeldProcess?, pidFile: String?) -> HeldProcess? {
        gate.lock()
        let previous = server
        server = next
        if let pidFile {
            serverPidFile = pidFile
        } else if next == nil {
            serverPidFile = nil
        }
        if next != nil {
            attachedPid = 0
        }
        gate.unlock()
        return previous
    }

    private static func swapScan(_ next: HeldProcess?) -> HeldProcess? {
        gate.lock()
        let previous = scan
        scan = next
        gate.unlock()
        return previous
    }

    private static func stopPid(_ pid: Int32) {
        guard pid > 1, pid != getpid() else { return }
        guard kill(pid, 0) == 0 else { return }
        kill(pid, SIGTERM)
        let deadline = Date().addingTimeInterval(2)
        while kill(pid, 0) == 0, Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
        }
        if kill(pid, 0) == 0 {
            kill(pid, SIGKILL)
        }
    }
}
#endif
