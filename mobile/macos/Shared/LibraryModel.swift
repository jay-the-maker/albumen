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

    /// Sorted photos and day groups. Replaced as a whole snapshot.
    @Published private(set) var catalog = LibraryCatalogSnapshot.empty
    @Published var status = "Choose a folder of photos. Albumen only reads it."
    @Published var section: Section = .events
    @Published var openDay: String?
    @Published var viewer: LibraryPhoto?
    @Published var sourceLabel = ""
    @Published var busy = false
    let thumbs = ThumbnailStore()
    private var session = LibrarySession(libraryPath: "")

    var photos: [LibraryPhoto] { catalog.photos }
    var events: [LibraryEvent] { catalog.events }

    func photos(on day: String) -> [LibraryPhoto] {
        catalog.photos(on: day)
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
            catalog = .empty
            openDay = nil
            viewer = nil
        }
        _ = remember(url)
        sourceLabel = url.path
        #if os(macOS)
        libraryURL = url
        if !switched {
            catalog = .empty
            openDay = nil
            viewer = nil
        }
        scanGeneration += 1
        let generation = scanGeneration
        HeldProcesses.stopScan()
        busy = true
        let listed = await readLines(
            url,
            arguments: McpArguments.catalog(library: url.path),
            refreshing: false,
            generation: generation
        )
        guard generation == scanGeneration else { return }
        if !LibraryLaunchPlan.choose(hasCatalog: listed == .cached).walksLibrary {
            busy = false
            return
        }
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue else {
            status = "The saved folder is not there. Choose it again."
            ActivityLog.append(level: "error", message: "saved library folder is missing")
            busy = false
            return
        }
        AgentHost.shared.start(library: url)
        guard generation == scanGeneration else { return }
        _ = await readLines(
            url,
            arguments: McpArguments.scan(library: url.path),
            refreshing: false,
            generation: generation
        )
        if generation == scanGeneration {
            busy = false
        }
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
        busy = true
        status = "Refreshing the library…"
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue else {
            status = "The saved folder is not there. Choose it again."
            ActivityLog.append(level: "error", message: "saved library folder is missing")
            busy = false
            return
        }
        _ = await readLines(
            url,
            arguments: McpArguments.scan(library: url.path),
            refreshing: !catalog.photos.isEmpty,
            generation: generation
        )
        if generation == scanGeneration {
            busy = false
        }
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
        let outcome = await Task.detached { () -> Result<LibraryCatalogSnapshot, Error> in
            Result {
                let items = try FolderLibrary.photos(in: url)
                return LibraryCatalogBuilder.snapshot(of: items)
            }
        }.value
        busy = false
        switch outcome {
        case let .failure(error):
            catalog = .empty
            status = error.localizedDescription
        case let .success(snapshot):
            catalog = snapshot
            let count = snapshot.photos.count
            let noun = count == 1 ? "photo" : "photos"
            status = count == 0 ? "No photos in this folder yet." : "\(count) \(noun). Read only."
            openDay = nil
            viewer = nil
        }
    }

    #if os(macOS)
    private var libraryURL: URL?
    private var scanGeneration = 0
    private var scanProcess: Process?

    private enum ImportEnd {
        case cached
        case scanned
        case absent
        case failed
        case cancelled
    }

    /// Read one `albumen-mcp` listing. JSON parsing and sorting happen on the
    /// pump’s background task. This actor only stores the snapshots.
    private func readLines(
        _ url: URL,
        arguments: [String],
        refreshing: Bool,
        generation: Int
    ) async -> ImportEnd {
        let failure = arguments.contains("--catalog") ? "catalog" : "scan"
        guard let launch = startMcp(arguments, failure: failure) else {
            return .failed
        }
        if arguments.contains("--catalog") {
            status = "Opening the saved catalog…"
        } else if !refreshing {
            status = "Reading photos…"
        }
        var end: ImportEnd = .failed
        let stream = LibraryScanPump.updates(from: launch.handle, library: url)
        for await update in stream {
            if generation != scanGeneration || Task.isCancelled {
                end = .cancelled
                break
            }
            switch update {
            case .absent:
                end = .absent
            case .progress(let text):
                status = text
            case .photos(let snapshot):
                guard !refreshing else { continue }
                catalog = snapshot
                if !status.hasPrefix("Scanning") {
                    status = "Reading photos… · \(snapshot.photos.count)"
                }
            case .finished(let snapshot, let cached):
                showSnapshot(snapshot, refreshing: refreshing, cached: cached)
                end = cached ? .cached : .scanned
            case .incomplete(let snapshot):
                if !refreshing, !snapshot.photos.isEmpty {
                    catalog = snapshot
                }
                status = "The library scan stopped."
                ActivityLog.append(level: "error", message: "scan stopped")
                end = .failed
            }
        }
        finish(launch.process)
        return end
    }

    private func showSnapshot(_ snapshot: LibraryCatalogSnapshot, refreshing: Bool, cached: Bool) {
        let previousDay = openDay
        let previousViewer = viewer
        catalog = snapshot
        if refreshing {
            if let previousDay, snapshot.byDay[previousDay] != nil {
                openDay = previousDay
            } else {
                openDay = nil
            }
            if let previousViewer, snapshot.photos(on: previousViewer.day).contains(previousViewer) {
                viewer = previousViewer
            } else {
                viewer = nil
            }
        }
        let ids = snapshot.photos.map(\.id)
        if cached {
            session.showCached(ids)
        } else {
            session.showScanned(ids)
        }
        let count = snapshot.photos.count
        let noun = count == 1 ? "photo" : "photos"
        status = count == 0 ? "No photos in this folder yet." : "\(count) \(noun). Read only."
    }

    private struct McpLaunch {
        let process: Process
        let handle: FileHandle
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

    #endif

    func show(assets: [LibraryPhoto], label: String) {
        catalog = LibraryCatalogBuilder.snapshot(of: assets)
        sourceLabel = label
        let count = catalog.photos.count
        let noun = count == 1 ? "photo" : "photos"
        status = count == 0 ? "No photos to show." : "\(count) \(noun). Read only."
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
